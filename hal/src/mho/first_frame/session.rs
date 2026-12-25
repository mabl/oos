// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own path's exclusive board ownership, command state and power cleanup.

use super::*;
use crate::mho::{lock::Lock, tpu::Slope};

#[cfg(any(test, feature = "sim"))]
pub(super) mod transition;

/// Differences from a fresh start in fields that the target leaves alone. Their effect on active
/// samples is unknown. Matching these fields establishes neither settling nor first-frame freshness.
#[cfg(any(test, feature = "sim"))]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CarriedDifferences {
    pub delay_low: bool,
    pub delay_second: bool,
    pub omitted_gain: bool,
}

#[cfg(any(test, feature = "sim"))]
impl CarriedDifferences {
    pub fn between(old: Scope, target: AcquisitionShape) -> Self {
        let gain = old.fpga.s105c.to_le_bytes();
        Self {
            delay_low: target.lanes() == 1 && old.s1080 & 0xffff != 0,
            delay_second: target.lanes() < 4 && old.s1084 != 0,
            omitted_gain: target.lanes() == 4 && (0..4).any(|i| target.mask() & (1 << i) == 0 && gain[i] != 0x55),
        }
    }
}

#[cfg(any(test, feature = "sim"))]
impl Session {
    /// Check both record geometries without consuming the session or granting write access.
    pub fn check_layout(
        &self,
        channels: usize,
        limits: &crate::model::Limits,
        shape: AcquisitionShape,
        view: View,
    ) -> Result<(), String> {
        // Bit 4 survives a return to a lower rate. A pending edge restore can still have Pulse on the board.
        if self.trigger_load.is_some() || self.stray_dirty || self.scope.fpga.adjust & 0x110 != 0 {
            return Err("pending trigger or high-rate correction state".into());
        }
        for (layout, v) in [(self.scope.shape, self.view.ok_or("no current view")?), (shape, view)] {
            crate::mho::start_inputs::fitted(layout, channels)?;
            let rate = limits.srate(layout.lanes() as usize);
            if v.rate > RATE_MAX
                || !rate.is_finite()
                || v.rate as f64 > rate
                || layout.view_within(&v.h, Processing::Normal, RateCells::STANDARD, layout.depth_ceiling(limits))? != v
            {
                return Err("expected a Normal view within the layout's rate and depth limits".into());
            }
        }
        Ok(())
    }
}

impl<I: Io> Seq<'_, I> {
    pub(super) fn prepare_capture(
        &mut self,
        range: CaptureRange,
        load: Option<(TriggerLoad, i64)>,
        require_fresh: bool,
    ) -> Result<(), &'static str> {
        self.w(acq::scu::STATUS, self.s.s4034 | STATUS_CLEAR);
        self.w(acq::scu::STATUS, self.s.s4034);
        self.stop();
        if let Some((load, timebase_fs)) = load {
            self.load_trigger(load, timebase_fs);
        }
        if require_fresh && self.rd(PLAY_CONTROL) & GATE != 0 {
            return Err("Average Single: the readable gate did not clear before dispatch");
        }
        self.dispatch(|s| {
            s.w(SCU_TIMEOUT, 0);
            s.w(SCU_INTERVAL, 0);
            s.range(range.base(), range.base(), range.end(), RECORD_SEQUENCE | RANGE_SELECT, 0);
        });
        Ok(())
    }
}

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
    /// A partial layout change must keep the supply cleanup obligation even if retirement is requested.
    #[cfg(any(test, feature = "sim"))]
    ShutdownRequired,
    HandedOver,
    ShutdownRequested,
    ShutdownFailed,
    /// Retired in order: the supplies stay on for the separate power-off operation.
    LeftOn,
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
    trigger_load: Option<TriggerLoad>,
    edge_slope: Slope,
    stray_dirty: bool,
    phase: Phase,
    power: Power,
}

impl Session {
    pub fn new(lock: Lock) -> Self {
        Self {
            _lock: lock,
            scope: Scope::default(),
            view: None,
            trigger_load: None,
            edge_slope: Slope::Rising,
            stray_dirty: false,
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
        let view = snapshot.shape.view(horizontal, Processing::Normal, snapshot.start_cells())?;
        let view = view.full_batch(snapshot.shape.lane_mode())?;
        if view.rate == SINGLE_HIGH_RATE
            && (!start::stray::high_control(snapshot.fpga.adjust)
                || snapshot.s1004 & spu::FILTER_FLAGS != spu::FILTER_FLAGS
                || snapshot.s1098 & spu::FIR_BYPASS == 0)
        {
            return Err("the hand-over has no 1 GSa/s correction and bandwidth request".into());
        }
        self.stray_dirty = view.rate == SINGLE_HIGH_RATE;
        self.view = Some(view);
        self.scope = snapshot;
        self.phase = Phase::QuiesceRequested;
        Ok(())
    }

    pub fn snapshot(&self) -> Scope {
        self.scope
    }

    pub fn pulse_active(&self) -> bool {
        self.trigger_load.is_some_and(|load| load.trigger.is_pulse())
    }

    pub fn trigger(&self) -> Trigger {
        self.trigger_load
            .map_or(Trigger::Edge { slope: self.edge_slope, filter: self.scope.edge_filter }, |load| load.trigger)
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
        self.start_single_calibrated(io, (cal, settings, h, None), (shadows, fpga), afe)
    }

    pub fn start_single_calibrated(
        &mut self,
        io: &mut impl Io,
        (cal, settings, h, stray): (&Cal, &Settings, &Horizontal, Option<&StrayTable>),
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
        let (report, result) =
            start_with_stray(io, cal, settings, (h, stray), shadows, fpga, &words, &Overrides::default(), false);
        (report, self.first_target(result))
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
        self.arm_inner(io, range, false)
    }

    /// Begin a counted shot with an actual clear even if the accumulator was not previously active.
    pub fn begin_average_single(&mut self, io: &mut impl Io) -> Result<(), &'static str> {
        let was_average = self.view.is_some_and(|v| v.processing.average_count().is_some());
        self.request_stop(io)?;
        if !was_average {
            self.configured()?.clear_average(io);
        }
        Ok(())
    }

    /// Arm one Average record at bank zero. A gate that survived the internal stop is not a new record.
    pub fn arm_average_single(&mut self, io: &mut impl Io) -> Result<(), &'static str> {
        let v = self.view.ok_or("the session has no prepared view")?;
        if v.processing.average_count().is_none() || self.trigger().is_pulse() {
            return Err("counted Single requires FPGA Average and an edge trigger");
        }
        let range = CaptureRange::new(v.cap, 0, std::num::NonZeroU32::MIN)?;
        self.arm_inner(io, range, true)
    }

    fn arm_inner(&mut self, io: &mut impl Io, range: CaptureRange, fresh: bool) -> Result<(), &'static str> {
        if !matches!(self.phase, Phase::Configured | Phase::QuiesceRequested | Phase::Playback) {
            return Err("the session does not allow an arm");
        }
        let view = self.view.ok_or("the session has no prepared view")?;
        if self.stray_dirty {
            return Err("the 1 GSa/s Stray corrections need to be reapplied before arming");
        }
        if range.bank_size() != view.cap {
            return Err("the capture range does not match the prepared view");
        }
        if let Some(load) = self.trigger_load {
            if load.trigger.is_pulse() && view.rate > 500_000_000 {
                return Err("pulse trigger is not covered above 500 MSa/s");
            }
            self.scope.with(io, |q| q.prepare_capture(range, Some((load, view.h.timebase_fs)), fresh))?;
            // The first edge arm after pulse restores the whole edge profile. Subsequent
            // edge-only captures take the same path as an acquisition started in Edge.
            if !load.trigger.is_pulse() {
                self.trigger_load = None;
            }
        } else if fresh {
            self.scope.with(io, |q| q.prepare_capture(range, None, true))?;
        } else {
            self.scope.capture(io, range);
        }
        self.phase = Phase::Armed(range, PerLanePoints(view.points));
        Ok(())
    }

    pub fn armed(&mut self) -> Result<Armed<'_>, &'static str> {
        match self.phase {
            Phase::Armed(range, points) => Ok(Armed { session: self, range, points }),
            _ => Err("the session is not armed"),
        }
    }

    /// A failed transfer invalidates the session. Leave only the mandatory shutdown
    /// sequence to run in that case, without auxiliary register accesses.
    pub fn can_request_stop(&self) -> bool {
        !matches!(self.phase, Phase::Unconfigured | Phase::Invalid)
    }

    pub fn request_stop(&mut self, io: &mut impl Io) -> Result<(), &'static str> {
        if !self.can_request_stop() {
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
        if !matches!(self.phase, Phase::QuiesceRequested) || self.view.as_ref() != Some(view) || self.stray_dirty {
            return Err("the session has not requested a stop for retained playback".into());
        }
        self.phase = Phase::Playback;
        let result = self.scope.read_retained(io, view, slot, page);
        self.phase = if result.is_ok() { Phase::QuiesceRequested } else { Phase::Invalid };
        result
    }

    /// Keep ownership of the cleanup until the publisher has installed the checked, stopped snapshot.
    pub fn publish(&mut self, write: impl FnOnce(Scope) -> Result<(), String>) -> Result<(), String> {
        if !matches!(self.phase, Phase::QuiesceRequested)
            || self.power != Power::CleanupRequired
            || self.trigger_load.is_some()
            || self.stray_dirty
        {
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

    /// Orderly end without a supply request, with the lock still held: the stop sequence when an acquisition is
    /// configured, then no further command. The supplies stay on; switching them off is the separate power-off
    /// operation's. The stop is requested, not a drain or a physical fence. Refused when the session already has a
    /// power disposition.
    pub fn retire(&mut self, io: &mut impl Io) -> Result<&'static str, &'static str> {
        match self.power {
            Power::CleanupRequired => {}
            #[cfg(any(test, feature = "sim"))]
            Power::ShutdownRequired => return Err("a partial layout change requires power-off"),
            Power::BeforeSupplyRequest => {
                self.phase = Phase::Invalid;
                return Ok("nothing was switched on");
            }
            Power::HandedOver => return Err("the board's cleanup was handed over"),
            Power::ShutdownRequested | Power::ShutdownFailed | Power::LeftOn => {
                return Err("this session already has a power disposition")
            }
        }
        let stopped = if self.view.is_some() {
            self.stop(io);
            "the stop sequence was requested"
        } else {
            "no acquisition was configured"
        };
        self.phase = Phase::Invalid;
        self.power = Power::LeftOn;
        Ok(stopped)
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
            #[cfg(any(test, feature = "sim"))]
            Power::ShutdownRequired => {}
            Power::BeforeSupplyRequest => return Ok("nothing was switched on".into()),
            Power::HandedOver => return Err("the board's cleanup was handed over".into()),
            Power::ShutdownRequested => return Err("the supplies already received a shutdown request".into()),
            Power::ShutdownFailed => return Err("an earlier request to shut the supplies down failed".into()),
            Power::LeftOn => return Err("the session was retired with the supplies left on".into()),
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
        if self.0.view.is_some_and(|view| view.rate == SINGLE_HIGH_RATE) && to.0.vertical.band != Band::Limit20 {
            return Err("1 GSa/s requires the analogue 20 MHz limit".into());
        }
        let result = self.0.scope.change_input(io, afe, from, to);
        if result.is_err() {
            self.0.phase = Phase::Invalid;
        } else if afe.channel == self.0.scope.channel() {
            if self.0.view.is_some_and(|view| view.rate == SINGLE_HIGH_RATE)
                && from.0.vertical.scale_nv != to.0.vertical.scale_nv
            {
                self.0.stray_dirty = true;
            }
            if let Some(load) = self.0.trigger_load.as_mut() {
                let (s, cal, _) = to;
                let v = s.vertical;
                let gain = wpu_of(cal.record.gain, v.coupling, s.offset_nv, v.scale_nv).effective;
                load.levels = load.trigger.filter().levels(s, gain).words();
            }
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
        self.0.stray_dirty = false;
        Ok(view)
    }

    pub fn horizontal_single_calibrated(
        &mut self,
        io: &mut impl Io,
        request: (&Horizontal, Processing),
        wave: Wave,
        sweep: Sweep,
        calibration: (&StrayTable, Vertical),
    ) -> Result<View, String> {
        let view = self.0.scope.horizontal_with_stray(io, request, wave, None, sweep, Some(calibration))?;
        self.0.view = Some(view);
        self.0.stray_dirty = false;
        Ok(view)
    }

    pub fn group_trigger(
        &mut self,
        io: &mut impl Io,
        (source, trigger): (AnalogChannel, Trigger),
        request: (&Horizontal, Processing),
        waves: GroupWaves,
        sweep: Sweep,
    ) -> Result<View, String> {
        let edge = match trigger {
            Trigger::Edge { slope, filter } if self.0.trigger_load.is_none() => Some((slope, filter)),
            _ => None,
        };
        let view = self.0.scope.group_trigger(io, (source, edge), request, waves, sweep)?;
        self.0.view = Some(view);
        if let Some((slope, _)) = edge {
            self.0.edge_slope = slope;
        } else {
            let lane = self.0.scope.shape.wire_lane(source).expect("checked active comparator");
            let wave = waves[lane].expect("checked active waveform");
            self.stage_trigger(trigger, &wave.settings, wave.wave.0.effective);
        }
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

    fn stage_trigger(&mut self, trigger: Trigger, settings: &Settings, gain: f64) {
        let filter = trigger.filter();
        self.0.trigger_load = Some(TriggerLoad { trigger, levels: filter.levels(settings, gain).words() });
        self.0.scope.edge_filter = filter;
        if let Trigger::Edge { slope, .. } = trigger {
            self.0.edge_slope = slope;
        }
    }

    /// Stage a checked pulse or edge restore for after the arm's last stop. A pulse
    /// must be loaded on each arm until retention across stop is established.
    /// An ordinary edge adjustment still follows the existing edge-only sequence.
    pub fn set_trigger(&mut self, io: &mut impl Io, trigger: Trigger, (settings, gain): (&Settings, f64)) {
        let filter = trigger.filter();
        if trigger.is_pulse() || self.0.trigger_load.is_some() {
            self.stage_trigger(trigger, settings, gain);
        } else if let Trigger::Edge { slope, .. } = trigger {
            self.0.scope.set_edge_filter(io, filter, settings, gain);
            if self.0.edge_slope != slope {
                self.0.scope.slope(io, slope);
                self.0.edge_slope = slope;
            }
        }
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
/// use oos_hal::mho::first_frame::{Configured, Io, Settings, Trigger};
/// fn change(scope: &mut Configured<'_>, io: &mut impl Io, trigger: Trigger, settings: &Settings) {
///     scope.set_trigger(io, trigger, (settings, 1.0));
/// }
/// ```
///
/// An armed handle has no such operation:
///
/// ```compile_fail
/// use oos_hal::mho::first_frame::{Armed, Io, Settings, Trigger};
/// fn change(scope: &mut Armed<'_>, io: &mut impl Io, trigger: Trigger, settings: &Settings) {
///     scope.set_trigger(io, trigger, (settings, 1.0));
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
