// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own path's exclusive board ownership, command state and power cleanup.

use super::*;
use crate::mho::{lock::Lock, tpu::Slope};

#[derive(Debug)]
enum Phase {
    Unconfigured,
    Configured,
    // The full stop sequence was issued, not a drain or a physical fence.
    QuiesceRequested,
    Armed(CaptureRange, PerLanePoints),
    Playback,
    Invalid,
}

#[derive(Debug, PartialEq, Eq)]
enum Power {
    BeforeSupplyRequest,
    CleanupRequired,
    HandedOver,
    ShutdownRequested,
    ShutdownFailed,
}

/// Exclusive owner of an own acquisition. The register snapshot does not confer write access.
///
/// The register snapshot is copyable:
///
/// ```
/// use oos_hal::mho::first_frame::Scope;
/// fn requires_copy<T: Copy>() {}
/// requires_copy::<Scope>();
/// ```
///
/// The session that holds the lock is not copyable:
///
/// ```compile_fail
/// use oos_hal::mho::first_frame::Session;
/// fn requires_copy<T: Copy>() {}
/// requires_copy::<Session>();
/// ```
#[derive(Debug)]
pub struct Session {
    _lock: Lock,
    scope: Scope,
    view: Option<View>,
    phase: Phase,
    power: Power,
}

impl Session {
    pub fn new(lock: Lock) -> Self {
        Self {
            _lock: lock,
            scope: Scope::default(),
            view: None,
            phase: Phase::Unconfigured,
            power: Power::BeforeSupplyRequest,
        }
    }

    /// Call before attempting either supply, or before trying to take an already-powered hand-over.
    pub fn require_power_cleanup(&mut self) -> Result<(), &'static str> {
        if self.power != Power::BeforeSupplyRequest {
            return Err("this session already has a power disposition");
        }
        self.power = Power::CleanupRequired;
        Ok(())
    }

    /// Start using a snapshot already checked by the hand-over reader. This establishes only the requested state.
    pub fn accept_handover(&mut self, snapshot: Scope, horizontal: &Horizontal) -> Result<(), String> {
        self.check_initial()?;
        snapshot.check_handover()?;
        if horizontal.delay_fs != 0 {
            return Err("the horizontal position is not the start's 0".into());
        }
        self.view = Some(snapshot.shape.view(horizontal, Processing::Normal)?);
        self.scope = snapshot;
        self.phase = Phase::QuiesceRequested;
        Ok(())
    }

    pub fn snapshot(&self) -> Scope {
        self.scope
    }

    fn check_initial(&self) -> Result<(), &'static str> {
        if !matches!(self.phase, Phase::Unconfigured) || self.power != Power::CleanupRequired {
            return Err("the session is not ready to configure its first target");
        }
        Ok(())
    }

    pub fn start_single(
        &mut self,
        io: &mut impl Io,
        (cal, settings, h): (&Cal, &Settings, &Horizontal),
        (shadows, fpga): (&mut Shadows, &mut Fpga),
        afe: &AfeShadow,
    ) -> (Report, Result<View, String>) {
        if let Err(e) = self.check_initial() {
            return (Report::default(), Err(e.into()));
        }
        if afe.channel.index() != cal.selection.channel {
            return (Report::default(), Err("the AFE shadow is not of the selected input".into()));
        }
        let words = crate::mho::handover::AFE_REGS.map(|reg| (reg, afe.words[reg as usize]));
        let (report, result) = start(io, cal, settings, h, shadows, fpga, &words, &Overrides::default(), false);
        (report, self.first_target(result))
    }

    pub fn start_pair(
        &mut self,
        io: &mut impl Io,
        pair: (AnalogChannel, [(&Cal, &Settings); 2]),
        h: &Horizontal,
        adc: (&mut Shadows, &mut Fpga),
        afe: &mut [AfeShadow; 2],
        mode: &PairMode,
    ) -> Result<View, String> {
        self.check_initial()?;
        self.first_target(start_pair(io, pair, h, adc, afe, mode))
    }

    pub fn start_group(
        &mut self,
        io: &mut impl Io,
        shape: AcquisitionShape,
        channels: [Option<(&Cal, &Settings)>; 4],
        h: &Horizontal,
        adc: (&mut Shadows, &mut Fpga),
        afe: &mut [Option<AfeShadow>; 4],
    ) -> Result<View, String> {
        self.check_initial()?;
        self.first_target(grouped::start_group(io, shape, channels, h, adc, afe))
    }

    fn first_target(&mut self, result: Result<(Scope, View), String>) -> Result<View, String> {
        self.phase = Phase::Invalid;
        let (scope, view) = result?;
        self.scope = scope;
        self.view = Some(view);
        self.phase = Phase::Configured;
        Ok(view)
    }

    pub fn configured(&mut self) -> Result<Configured<'_>, &'static str> {
        match self.phase {
            Phase::Configured | Phase::QuiesceRequested => Ok(Configured(self)),
            _ => Err("the session does not allow settings changes"),
        }
    }

    /// Rearming from playback includes the same full stop as an arm from the configured state.
    pub fn arm(&mut self, io: &mut impl Io, range: CaptureRange) -> Result<(), &'static str> {
        if !matches!(self.phase, Phase::Configured | Phase::QuiesceRequested | Phase::Playback) {
            return Err("the session does not allow an arm");
        }
        let view = self.view.ok_or("the session has no prepared view")?;
        if range.bank_size() != view.cap {
            return Err("the capture range does not match the prepared view");
        }
        self.scope.capture(io, range);
        self.phase = Phase::Armed(range, PerLanePoints(view.points));
        Ok(())
    }

    pub fn armed(&mut self) -> Result<Armed<'_>, &'static str> {
        match self.phase {
            Phase::Armed(range, points) => Ok(Armed { session: self, range, points }),
            _ => Err("the session is not armed"),
        }
    }

    pub fn request_stop(&mut self, io: &mut impl Io) -> Result<(), &'static str> {
        if matches!(self.phase, Phase::Unconfigured | Phase::Invalid) {
            return Err("the session has no configured acquisition to stop");
        }
        self.stop(io);
        Ok(())
    }

    fn stop(&mut self, io: &mut impl Io) {
        self.scope.stop(io);
        if !matches!(self.phase, Phase::Invalid) {
            self.phase = Phase::QuiesceRequested;
        }
    }

    pub fn idle(&mut self, io: &mut impl Io) {
        if self.has_capture_or_playback() {
            self.stop(io);
        }
    }

    pub fn has_capture_or_playback(&self) -> bool {
        matches!(self.phase, Phase::Armed(..) | Phase::Playback)
    }

    pub fn read_retained(
        &mut self,
        io: &mut impl Io,
        view: &View,
        slot: u32,
        page: std::ops::Range<u32>,
    ) -> Result<Frame, String> {
        if !matches!(self.phase, Phase::QuiesceRequested) || self.view.as_ref() != Some(view) {
            return Err("the session has not requested a stop for retained playback".into());
        }
        self.phase = Phase::Playback;
        let result = self.scope.read_retained(io, view, slot, page);
        self.phase = if result.is_ok() { Phase::QuiesceRequested } else { Phase::Invalid };
        result
    }

    /// Keep ownership of the cleanup until the publisher has installed the checked, stopped snapshot.
    pub fn publish(&mut self, write: impl FnOnce(Scope) -> Result<(), String>) -> Result<(), String> {
        if !matches!(self.phase, Phase::QuiesceRequested) || self.power != Power::CleanupRequired {
            return Err("the session is not ready to publish a hand-over".into());
        }
        self.scope.check_handover()?;
        write(self.scope)?;
        self.power = Power::HandedOver;
        self.phase = Phase::Invalid;
        Ok(())
    }

    /// Explicit failure cleanup with the lock still held. `off` must issue both supply requests and return every error.
    /// A failed request is not evidence that a rail is either off or on.
    pub fn shutdown<I: Io>(
        &mut self,
        io: Option<&mut I>,
        off: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        self.shutdown_after(
            |session| {
                if let Some(io) = io {
                    session.stop(io);
                }
            },
            off,
        )
    }

    /// Startup releases its I/O handles after the stop and before the power-off delay.
    pub fn shutdown_releasing<I: Io>(
        &mut self,
        io: Option<I>,
        off: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        self.shutdown_after(
            move |session| {
                if let Some(mut io) = io {
                    session.stop(&mut io);
                }
            },
            off,
        )
    }

    fn shutdown_after(
        &mut self,
        stop: impl FnOnce(&mut Self),
        off: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        match self.power {
            Power::CleanupRequired => {}
            Power::BeforeSupplyRequest => return Ok("nothing was switched on".into()),
            Power::HandedOver => return Err("the board's cleanup was handed over".into()),
            Power::ShutdownRequested => return Err("the supplies already received a shutdown request".into()),
            Power::ShutdownFailed => return Err("an earlier request to shut the supplies down failed".into()),
        }
        if self.view.is_some() {
            stop(self);
        } else {
            drop(stop);
        }
        self.phase = Phase::Invalid;
        let result = off();
        self.power = if result.is_ok() { Power::ShutdownRequested } else { Power::ShutdownFailed };
        result
    }
}

/// Settings may be written only with this exclusive borrow of an unarmed, configured session.
pub struct Configured<'a>(&'a mut Session);

impl Configured<'_> {
    pub fn change_input(
        self,
        io: &mut impl Io,
        afe: &mut AfeShadow,
        from: (&Settings, &Cal),
        to: (&Settings, &Cal, EdgeFilter),
    ) -> Result<(), String> {
        let result = self.0.scope.change_input(io, afe, from, to);
        if result.is_err() {
            self.0.phase = Phase::Invalid;
        }
        result
    }

    pub fn horizontal(
        &mut self,
        io: &mut impl Io,
        request: (&Horizontal, Processing),
        first: Wave,
        second: Option<Wave>,
        sweep: Sweep,
    ) -> Result<View, String> {
        let view = self.0.scope.horizontal_for_mode(io, request, first, second, sweep)?;
        self.0.view = Some(view);
        Ok(view)
    }

    pub fn pair_trigger(
        &mut self,
        io: &mut impl Io,
        (source, slope, filter, settings): (AnalogChannel, Slope, EdgeFilter, [&Settings; 2]),
        request: (&Horizontal, Processing),
        waves: [Wave; 2],
        sweep: Sweep,
    ) -> Result<View, String> {
        if self.0.scope.shape.pair_inputs() != Some(PairInputs::Ch1Ch4) {
            return Err("this trigger selection requires CH1 and CH4".into());
        }
        let wave = |i: usize| Some(GroupWave { settings: *settings[i], wave: waves[i] });
        self.group_trigger(io, (source, slope, filter), request, [wave(0), wave(1), None, None], sweep)
    }

    pub fn group_trigger(
        &mut self,
        io: &mut impl Io,
        edge: (AnalogChannel, Slope, EdgeFilter),
        request: (&Horizontal, Processing),
        waves: GroupWaves,
        sweep: Sweep,
    ) -> Result<View, String> {
        let view = self.0.scope.group_trigger(io, edge, request, waves, sweep)?;
        self.0.view = Some(view);
        Ok(view)
    }

    pub fn group_horizontal(
        &mut self,
        io: &mut impl Io,
        request: (&Horizontal, Processing),
        waves: GroupWaves,
        sweep: Sweep,
    ) -> Result<View, String> {
        let view = self.0.scope.group_horizontal(io, request, waves, sweep)?;
        self.0.view = Some(view);
        Ok(view)
    }

    pub fn slope(&mut self, io: &mut impl Io, slope: Slope) {
        self.0.scope.slope(io, slope);
    }

    pub fn set_edge_filter(&mut self, io: &mut impl Io, filter: EdgeFilter, settings: &Settings, gain: f64) {
        self.0.scope.set_edge_filter(io, filter, settings, gain);
    }

    pub fn set_holdoff(&mut self, io: &mut impl Io, time: i64, sweep: Sweep, view: &View) -> Result<(), &'static str> {
        self.0.scope.set_holdoff(io, time, sweep, view)
    }

    pub fn sweep(&mut self, io: &mut impl Io, sweep: Sweep, view: &View) {
        self.0.scope.sweep(io, sweep, view);
    }

    pub fn clear_average(&mut self, io: &mut impl Io) {
        self.0.scope.clear_average(io);
    }
}

/// A capture command and its address range. It can be forced, polled or read, not configured.
///
/// A configured handle can change the slope:
///
/// ```
/// use oos_hal::mho::{first_frame::{Configured, Io}, tpu::Slope};
/// fn change(scope: &mut Configured<'_>, io: &mut impl Io) {
///     scope.slope(io, Slope::Rising);
/// }
/// ```
///
/// An armed handle has no such operation:
///
/// ```compile_fail
/// use oos_hal::mho::{first_frame::{Armed, Io}, tpu::Slope};
/// fn change(scope: &mut Armed<'_>, io: &mut impl Io) {
///     scope.slope(io, Slope::Rising);
/// }
/// ```
pub struct Armed<'a> {
    session: &'a mut Session,
    range: CaptureRange,
    points: PerLanePoints,
}

impl Armed<'_> {
    pub fn force(&mut self, io: &mut impl Io) {
        self.session.scope.force(io);
    }

    pub fn gate(&mut self, io: &mut impl Io) -> Result<Option<u32>, String> {
        self.session.scope.gate(io, self.range)
    }

    pub fn poll(&mut self, io: &mut impl Io) -> Result<(u32, u64), String> {
        self.session.scope.poll(io, self.range)
    }

    pub fn read(self, io: &mut impl Io, n: u32) -> Result<Vec<Frame>, String> {
        let range = self.range.prefix(n)?;
        let result = self.session.scope.read(io, range, self.points.0);
        self.session.phase = if result.is_ok() { Phase::Playback } else { Phase::Invalid };
        result
    }
}
