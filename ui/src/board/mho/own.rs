// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's acquisition behind the screen from OOS's own start (docs/mho.md, "OOS's own start"):
//! `oos-fpgad mho-start --own` started the board, configured the requested inputs at 1 MOhm, DC, with an analog edge,
//! and handed its state over
//! (`oos_hal::mho::handover`); this
//! thread takes it, with the board's lock for its life (`oos_hal::mho::lock`), and goes on with the capture
//! cycle from those shadows (`first_frame::Scope`): a capture of `View::run_frames` frames, the banks alternating at
//! the frame cap, the gate looked at every 10 ms, the frames read in one read of the card-to-host stream and handed to
//! the screen in volts at each selected input.
//!
//! What the screen may change at this stage: RUN and STOP (STOP stops the board once and arms nothing), the sweep,
//! AUTO, NORMAL or SINGLE (SINGLE is NORMAL and one frame, the board stopped after it),
//! Each input's vertical setting (its scale on the 1 MOhm grid, 1 mV/div to 10 V/div, its offset, DC, AC or GND
//! coupling, full bandwidth or the 20 MHz limit; the probe ratio is the screen's factor), the edge trigger's
//! level, slope, coupling, noise rejection and holdoff, and the
//! horizontal setting (a time base, depth and position `first_frame::view` covers: with 10k points 2 us/div to
//! 20 ms/div, Auto or supported explicit depths, up to 500 MSa/s, the trigger inside the record; the position in whole
//! sample periods; the record within the unit's memory limit for the layout, `Own::unit_limits`), each applied
//! with no capture armed, before the next one: the sweep (0x226c and AUTO's interval and timeout),
//! the vertical setting and the level (`Scope::change`: the record of the scale and bandwidth from the unit's
//! calibration files the start read, read again here once, `first_frame::Book`; its range, gear code, zero and
//! bandwidth corrections, offset DAC code, waveform gain and level words), the horizontal setting as a configuration
//! pass (`Scope::horizontal`: the acquisition and horizontal words of the new view, the waveform gain, the mask unit,
//! the system words, AUTO's timers; the next capture from bank 0 with the new view's frames), within the setting's
//! limits, which `Mho::hold_to` keeps the screen in (a setting outside them or not covered reaching the thread is not
//! applied, the last one stays and the status line says so). The screen starts from the start's scale, offset, level,
//! time base and depth (`seed`), and the thread arms nothing, on one input or a group, a Single neither, until the
//! screen holds them (`Want::own_seeded`). Only an acquired input can trigger.
//! `Mho::hold_to` restores unsupported settings and says so. The FPGA's
//! thermal zone is looked at once a second (`board::check_fpga_zone`: there, enabled, the fan bound, below its hot
//! trip). Where the transfer fails, this thread stops: a read of another size, a gate outside the armed range,
//! no frame within 2 s with the sweep AUTO (which triggers by itself), the FPGA's zone failing its check, a front-end
//! write or gear line that fails, or a hand-over that cannot be taken (another boot or start, taken before: an oos-ui
//! started again after a crash, or calibration files that no longer give the start's inputs) end with the acquisition
//! stopped and the ADCs' and front ends' supplies switched off, as after a failed start, the reason in the status line
//! and in System info. An orderly exit of oos-ui ends the thread in order instead (`retire`, `release`): the stop
//! requested and the hand-over released, the supplies left on for the separate power-off; one started again after it
//! takes nothing (`released_before`). oos-ui runs this thread only when started with `--mho-own` (`oos-mho-live` after
//! the own start). At the first target's 200 us/div and 10k
//! points the capture cycle ran on an MHO984 (hardware code 3) with the sweeps AUTO, NORMAL and SINGLE, STOP, the
//! offset and level, and the scales from 5 mV/div to 5 V/div, AC, GND and the 20 MHz limit from the screen; the other
//! time bases, depths and positions and the failure paths are not yet verified on hardware.

use super::retained;
use crate::board::{lock, BasicStats, Frame, HwShared};
use crate::model::Model;
use oos_hal::mho::first_frame::{self as ff, Sweep};
use oos_hal::mho::handover;
use oos_hal::mho::tpu::Slope;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod average_single;
#[cfg(test)]
mod candidate;
mod counter;
mod overload;

/// Whether this thread drives the board: the screen's settings are then held to what it covers (`Mho::hold_to`).
pub(super) static ACTIVE: AtomicBool = AtomicBool::new(false);
pub(super) static COUNTER: AtomicBool = AtomicBool::new(false);
pub(super) static FAST_1K: AtomicBool = AtomicBool::new(false);
pub(super) static STRAY_READY: AtomicBool = AtomicBool::new(false);
pub(super) static STRAY_UNCORRECTED: AtomicBool = AtomicBool::new(false);
/// Published together only after a successful hand-over. The last setup flush can follow retirement.
pub(super) static STARTED: Mutex<Option<ff::AcquisitionShape>> = Mutex::new(None);
/// The start's setting (`Start`), for the screen to start from (`seed`), and whether it has: from then on
/// `Want::own_seeded` lets the thread take the screen's.
pub(super) static START: Mutex<Option<Start>> = Mutex::new(None);
pub(super) static SEEDED: AtomicBool = AtomicBool::new(false);
/// The offset limit of every scale of the grid at full bandwidth and with the 20 MHz limit (`Book::offset_limits`:
/// None where the scale's record is refused), from the calibration this thread read, for `Mho::hold_to`.
pub(super) static LIMITS: Mutex<[Option<super::OffsetLimits>; 4]> = Mutex::new([None, None, None, None]);
/// The pause of the loop while the screen holds it (STOP, or the frame of a SINGLE taken).
const PERIOD_US: u64 = 20_000;

/// The start's mask, comparator, shared initial vertical values and horizontal setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Start {
    pub channel: ff::SingleChannel,
    pub mask: u32,
    pub scale_nv: i64,
    pub offset_nv: i64,
    pub level_nv: i64,
    pub horizontal: ff::Horizontal,
}

/// Seed the screen once with the started inputs, each at the startup scale and offset. Seed the trigger and vertical
/// volts at the probe tip using their respective probe ratios, and apply the time base, depth and position
/// (`super::set_horizontal`). Whether it was seeded now.
pub(super) fn seed(start: &Mutex<Option<Start>>, m: &mut Model) -> bool {
    let Some(s) = lock(start).take() else { return false };
    let channel = s.channel.index();
    for (i, c) in m.ch.iter_mut().enumerate() {
        c.on = s.mask & (1 << i) != 0;
        if c.on || c.coupling == crate::model::Coupling::Dc50 {
            c.coupling = crate::model::Coupling::Dc;
        }
        if c.on {
            super::set_scale(c, s.scale_nv);
            c.offset = (s.offset_nv as f64 / 1e9 * c.probe as f64) as f32;
            if s.mask.count_ones() > 1 {
                c.bw = crate::model::BW_AUTO;
            }
        }
    }
    m.trig_src = channel;
    m.trig_type = crate::model::TrigType::Edge;
    let k = &mut m.ch[channel];
    m.trig_level = (s.level_nv as f64 / 1e9 * k.probe as f64) as f32;
    m.slope = crate::model::Slope::Rise;
    m.trig_coup = crate::model::TrigCoup::Dc;
    m.trig_nrej = false;
    m.holdoff = 0.0;
    let cells = ff::RateCells::when(STRAY_READY.load(Ordering::Relaxed), true, ff::Processing::Normal);
    super::set_horizontal(m, &s.horizontal, super::own_shape(s.mask, channel), cells);
    true
}

/// CH4's vertical setting, the trigger level and the horizontal setting the screen asks for, at CH4's input: the
/// scale's grid key (None off the grid), the offset and level in nV, the coupling (None for 50 Ohm, not covered), the
/// bandwidth (None for a limit other than 20 MHz), the probe ratio (the bits of its binary64: the frames are volts at
/// the probe tip), the time base's step of the grid (None off it), the depth (None for Auto), the position in fs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wanted {
    high_rate: bool,
    processing: ff::Processing,
    slope: Slope,
    filter: ff::EdgeFilter,
    pulse: Option<Result<ff::Pulse, &'static str>>,
    scale_nv: Option<i64>,
    offset_nv: i64,
    level_nv: i64,
    coupling: Option<ff::Coupling>,
    band: Option<ff::Band>,
    probe: u64,
    timebase_fs: Option<i64>,
    depth: Option<u32>,
    delay_fs: i64,
}

impl Wanted {
    fn probe(&self) -> f64 {
        f64::from_bits(self.probe)
    }

    fn trigger(self) -> Result<ff::Trigger, &'static str> {
        match self.pulse {
            Some(pulse) => Ok(ff::Trigger::Pulse { pulse: pulse?, noise_reject: self.filter.noise_reject }),
            None => Ok(ff::Trigger::Edge { slope: self.slope, filter: self.filter }),
        }
    }
}

/// What the screen asks of the thread now: STOP, the sweep AUTO, SINGLE, and each started input's setting (`Wanted`;
/// None only with STOP), with the generation of the request (`sync`). `asked` gives None while the screen does not hold
/// the start's settings yet (`seed`), a started input is off, or the screen has published no settings since the thread
/// entered STOP (`Shared::want` emptied there): the screen releases STOP and publishes what changed in STOP under one
/// lock (`Source::hw_hold`), and nothing is armed on the settings from before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Asked {
    hold: bool,
    auto: bool,
    single: bool,
    holdoff: Result<i64, &'static str>,
    average_clear: u64,
    stamp: u64,
    revision: u64,
    software_trigger: bool,
    vertical: Option<Wanted>,
    others: [Option<Wanted>; 4],
    shape: ff::AcquisitionShape,
    /// The ordinary Single's candidates the screen consumed without ending the Single (`Retained::single_trials`).
    trial: u64,
}

/// What a published ordinary Single candidate was taken for: its stamp, Average request, generation and trial. A
/// frame of it that a later generation took out of the queue (`sync`) completes nothing, so the owner arms that Single
/// again; a candidate the screen consumed and did not accept (a zone miss, a segment of several) asks for the next
/// trial of the same stamp.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SingleArm {
    stamp: u64,
    average: Option<(u32, u64)>,
    revision: u64,
    trial: u64,
}

impl SingleArm {
    /// Whether this published candidate still answers `now`: the same Single and no later trial asked for (a trial
    /// withdrawn at STOP asks for none).
    fn answers(&self, now: &SingleArm) -> bool {
        SingleArm { trial: now.trial, ..*self } == *now && now.trial <= self.trial
    }
}

impl Asked {
    fn average_request(&self) -> Option<(u32, u64)> {
        self.vertical?.processing.average_count().map(|count| (count, self.average_clear))
    }

    fn single_arm(&self) -> Option<SingleArm> {
        self.single.then(|| SingleArm {
            stamp: self.stamp,
            average: self.average_request(),
            revision: self.revision,
            trial: self.trial,
        })
    }
}

/// The capture mask with the comparator the owner started on: what the owner and the screen both derive the effective
/// request from (`Retained::shape`).
fn request_shape(scope: ff::Scope, primary: ff::AnalogChannel) -> ff::AcquisitionShape {
    scope.shape.with_trigger(primary).unwrap_or(scope.shape)
}

/// What the screen asks now, its generation brought up to date first (`sync`).
fn asked(out: &HwShared, scope: ff::Scope, primary: ff::AnalogChannel) -> Option<Asked> {
    let mut g = lock(out);
    g.mho_raw.shape = Some(request_shape(scope, primary));
    sync(&mut g);
    asked_locked(&g, scope, primary)
}

fn asked_locked(g: &crate::board::Shared, scope: ff::Scope, primary: ff::AnalogChannel) -> Option<Asked> {
    let shape = request_shape(scope, primary);
    let revision = g.mho_raw.revision;
    if g.hold {
        return Some(Asked { hold: true, revision, ..unasked(shape, g.mho_raw.average_software_trigger) });
    }
    // A next trial is no new request: it neither advances the generation (`sync`) nor stops a waiting capture.
    requested(g, shape).map(|a| {
        let trial = g.mho_raw.single_trials.filter(|&(stamp, _)| a.single && stamp == a.stamp).map_or(0, |(_, n)| n);
        Asked { revision, trial, ..a }
    })
}

fn unasked(shape: ff::AcquisitionShape, software_trigger: bool) -> Asked {
    Asked {
        hold: false,
        auto: false,
        single: false,
        holdoff: Ok(ff::HOLDOFF_FS),
        average_clear: 0,
        stamp: 0,
        revision: 0,
        software_trigger,
        vertical: None,
        others: [None; 4],
        shape,
        trial: 0,
    }
}

/// The request as the owner takes it, without STOP and the generation: each input's position in whole samples of its
/// view (`requested_horizontal`), so that a position within the same sample is the same request.
fn requested(g: &crate::board::Shared, shape: ff::AcquisitionShape) -> Option<Asked> {
    effective(shape, g.want.as_ref()?, g.stamp, g.mho_raw.average_software_trigger)
}

/// Normalize either a published request or a proposed edit without changing the shared request.
fn effective(shape: ff::AcquisitionShape, w: &crate::board::Want, stamp: u64, software_trigger: bool) -> Option<Asked> {
    effective_at(shape, w, stamp, software_trigger, super::stray_ready())
}

fn effective_at(
    shape: ff::AcquisitionShape,
    w: &crate::board::Want,
    stamp: u64,
    software_trigger: bool,
    ready: bool,
) -> Option<Asked> {
    let primary = shape.trigger();
    let channel = primary.index();
    let grouped = shape.lanes() != 1;
    let mut a = unasked(shape, software_trigger);
    // Nothing is armed, a Single neither, before the screen holds the start's settings (`seed`): its earlier request
    // is its restored setup, not what it shows once the hand-over is seeded.
    if !w.own_seeded {
        return None;
    }
    if w.trig.pulse.is_some() && ((!grouped && w.trig.ch != channel + 1) || w.la.is_some()) {
        return None;
    }
    let want = |channel: usize| {
        w.chans.iter().find(|c| c.ch == channel + 1).map(|c| {
            let source = !grouped || c.ch == w.trig.ch;
            let pulse = if source { w.trig.pulse } else { None };
            let offset_nv = super::screen_nv(c.vertical.offset);
            let level_nv = if source {
                super::screen_nv(w.trig.level / c.probe)
            } else if let Some(level) = c.counter_level {
                let (lo, hi) = ff::EdgeFilter::default().coupling.level_limits(offset_nv, super::screen_nv(c.scale));
                super::screen_nv(f64::from(level) / c.probe).clamp(lo, hi)
            } else {
                -offset_nv
            };
            let wanted = Wanted {
                high_rate: w.high_rate && !grouped && w.trig.ch == channel + 1 && w.la.is_none(),
                processing: w.processing,
                // The edge slope is not part of a pulse trigger (`Wanted::trigger`).
                slope: if pulse.is_some() { Slope::Rising } else { w.trig.slope },
                filter: if source { w.trig.filter } else { ff::EdgeFilter::default() },
                pulse,
                scale_nv: ff::grid_key(c.scale),
                offset_nv,
                level_nv,
                coupling: match (c.fifty, c.gnd, c.vertical.ac) {
                    (true, _, _) => None,
                    (_, true, _) => Some(ff::Coupling::Gnd),
                    (_, _, true) => Some(ff::Coupling::Ac),
                    _ => Some(ff::Coupling::Dc),
                },
                band: match c.vertical.bw_mhz {
                    0 => Some(ff::Band::Full),
                    20 => Some(ff::Band::Limit20),
                    _ => None,
                },
                probe: c.probe.to_bits(),
                timebase_fs: ff::timebase_key(w.tdiv),
                depth: w.depth.map(|d| d.1),
                delay_fs: (w.delay * 1e15).round() as i64,
            };
            let cells = cells_of(ready, &wanted);
            let delay_fs = requested_horizontal(shape, &wanted, cells).map_or(wanted.delay_fs, |h| h.delay_fs);
            Wanted { delay_fs, ..wanted }
        })
    };
    (a.auto, a.single, a.vertical) = (w.auto, w.single, Some(want(channel)?));
    if w.single {
        a.stamp = stamp;
    }
    a.holdoff = super::own_holdoff(w.holdoff);
    if w.processing.average_count().is_some() {
        a.average_clear = w.average_clear;
    }
    if grouped {
        a.shape = shape.with_trigger(ff::AnalogChannel::from_index(w.trig.ch.checked_sub(1)?).ok()?).ok()?;
        if w.chans.len() != shape.mask().count_ones() as usize || w.la.is_some() {
            return None;
        }
        for (_, c) in shape.active().filter(|(_, c)| *c != primary) {
            a.others[c.index()] = Some(want(c.index())?);
        }
    }
    Some(a)
}

/// The rate cells of the request `w` (`RateCells::when`): the 1 GSa/s cell where the input's Stray table is ready
/// (`stray_ready`, the owner's `Own::stray`), the trigger is an edge and the mode Normal. Readiness alone
/// cannot promote an earlier publication. The screen must also have selected that cell.
fn cells_of(stray_ready: bool, w: &Wanted) -> ff::RateCells {
    ff::RateCells::when(stray_ready && w.high_rate, w.pulse.is_none(), w.processing)
}

/// The horizontal setting `w` asks for, with the position in whole sample periods of its view with `cells` (the
/// screen's binary32 seconds are not exact), which `view` covers. A shortened batch (`View::short_batch`) is refused
/// here too unless it is switched on (`fast_1k`), whatever the screen published.
fn requested_horizontal(
    shape: ff::AcquisitionShape,
    w: &Wanted,
    cells: ff::RateCells,
) -> Result<ff::Horizontal, String> {
    let timebase_fs = w.timebase_fs.ok_or("the time base is not a step of the 1-2-5 grid")?;
    let depth = w.depth.unwrap_or(ff::AUTO_DEPTH);
    let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
    let mut v = shape.view(&h, w.processing, cells)?;
    if !super::fast_1k() {
        v = v.full_batch(shape.lane_mode())?;
    }
    let dt = v.dt;
    let h = ff::Horizontal { delay_fs: super::whole_samples(w.delay_fs, dt), ..h };
    shape.view(&h, w.processing, cells)?;
    Ok(h)
}

/// The view the owner takes for the request `w` (`effective`, `requested_horizontal`) with the Stray table ready or
/// not (`stray_ready`, `cells_of`), refused above `ceiling` as `Own::requested_horizontal` refuses it; None where it
/// arms nothing for `w` or refuses it.
pub(super) fn preview(
    shape: ff::AcquisitionShape,
    w: &crate::board::Want,
    ceiling: ff::DepthCeiling,
    stray_ready: bool,
) -> Option<ff::View> {
    // Round the position and validate it with the same rate cells.
    let a = effective_at(shape, w, 0, false, stray_ready)?;
    let wanted = a.vertical?;
    let cells = cells_of(stray_ready, &wanted);
    let h = requested_horizontal(a.shape, &wanted, cells).ok()?;
    a.shape.view_within(&h, wanted.processing, cells, ceiling).ok()
}

/// Hands the frames of a capture armed in generation `revision` to the screen, numbered on from `seq`: each converted
/// outside the lock (`frames`) and published under the lock in which its generation is checked (`sync`), so a request
/// changed during the read or between two frames of a batch takes that frame and the rest of the batch out. The last
/// frame's lock also sets the stopped record behind it (`Own::retained`, for its number). Whether every frame was
/// published; Err when a frame cannot be converted, with the frames before it published.
fn commit(
    out: &HwShared,
    seq: &mut u64,
    (revision, stamp): (u64, u64),
    frames: impl ExactSizeIterator<Item = Result<Frame, String>>,
    record: Option<retained::Record>,
) -> Result<bool, String> {
    let last = *seq + frames.len() as u64;
    let mut record = Some(record);
    for frame in frames {
        let frame = frame?;
        let mut g = lock(out);
        sync(&mut g);
        if g.mho_raw.revision != revision || g.mho_raw.owner.ended() {
            return Ok(false);
        }
        *seq += 1;
        super::frames::publish_locked(&mut g, frame, *seq, stamp);
        if *seq == last {
            g.mho_raw.record = record.take().flatten();
        }
    }
    Ok(true)
}

/// Advances the generation of the request (`Retained::revision`, `advance`) when what the owner would acquire changed
/// since the last look (`requested`). The owner and the screen call it under the lock in which they read or wrote the
/// request, so both see one generation. Nothing changes while the screen holds STOP: arming is suspended, and the
/// release publishes the request first. Before the owner's first look
/// (`Retained::shape`) there is nothing to compare, and no frame.
pub(super) fn sync(g: &mut crate::board::Shared) {
    let Some(shape) = g.mho_raw.shape else { return };
    if g.hold {
        return;
    }
    let request = requested(g, shape);
    if request == g.mho_raw.request {
        return;
    }
    g.mho_raw.request = request;
    advance(g);
}

/// Whether the screen's `want`, with its software trigger flag, asks for the request the owner takes now
/// (`requested`): a position within the same sample, or a band request the 1 GSa/s hold resolves to the same band, is
/// no new request. The screen asks it with its request after its holds (`own_held_want`). False before the owner's
/// first look, in STOP, and while no input's setting is asked for.
pub(super) fn same_request(g: &crate::board::Shared, want: &crate::board::Want, software_trigger: bool) -> bool {
    let Some(shape) = g.mho_raw.shape.filter(|_| !g.hold && !g.mho_raw.owner.ended()) else { return false };
    let Some(current) = &g.want else { return false };
    let ready = super::stray_ready();
    let now = effective_at(shape, current, g.stamp, g.mho_raw.average_software_trigger, ready);
    now.is_some() && now == effective_at(shape, want, g.stamp, software_trigger, ready)
}

/// A new generation of the request whatever it asks: a changed request (`sync`), the release of STOP (a new
/// acquisition also with the settings unchanged), CLEAR and an explicit STOP with nothing shown
/// (`Source::mho_stop_empty`). Takes the frames of the old one out of the queue, counted as dropped; a counted Average
/// result of the current stamp among them ends its shot as its consumer would (`Retained::average_abort`). A capture
/// armed before it publishes nothing (`commit`).
pub(super) fn advance(g: &mut crate::board::Shared) {
    g.mho_raw.revision += 1;
    g.counter = None;
    g.mho_raw.counter_status = None;
    let stamp = g.stamp;
    if g.queue.iter().any(|f| f.stamp == stamp && f.own_average.is_some_and(|(_, _, updates)| updates.is_some())) {
        g.mho_raw.average_abort = Some(stamp);
    }
    g.discard_queue(crate::board::pipe::Cause::ObsoleteView, crate::board::pipe::counters());
}

/// What one pass of the loop did.
#[derive(Debug, PartialEq, Eq)]
enum Pass {
    /// nothing armed: STOP, or a SINGLE's candidate published and the screen has neither stopped nor asked for the
    /// next one
    Held,
    /// a capture read, its frames handed to the screen
    Published(u32),
    /// the screen changed what it asks while a capture waited: stopped, armed anew in the next pass
    Rearm,
    /// the owner is ending (`retained::withdraw`): nothing armed, no further pass
    End,
}

/// A scale for the status line: mV/div below 1 V/div, else V/div.
fn scale_text(nv: i64) -> String {
    if nv < 1_000_000_000 {
        format!("{} mV/div", nv as f64 / 1e6)
    } else {
        format!("{} V/div", nv as f64 / 1e9)
    }
}

/// The loop's state: the board's shadows and the view, the setting on the board (`Settings`, the sweep among it) with
/// its calibration inputs (`Cal`), CH4's calibration (`Book`) and front-end shadows, the probe ratio of the frames, the
/// bank of the next capture, the frames handed over so far, whether a SINGLE's frame was taken.
struct Own {
    counter: counter::Counter,
    session: ff::Session,
    view: ff::View,
    settings: ff::Settings,
    cal: ff::Cal,
    book: ff::Book,
    afe: ff::AfeShadow,
    probe: f64,
    primary: ff::AnalogChannel,
    stray: Result<oos_hal::mho::calfiles::StrayTable, String>,
    others: [Option<Other>; 4],
    /// the screen's setting last refused (outside the limits or not covered), said once in the status line
    refused: Option<Wanted>,
    bank: u32,
    seq: u64,
    single_done: Option<SingleArm>,
    waiting: bool,
    average_clear: u64,
    counted_consumed: Option<u64>,
    bench_average: average_single::Bench,
    /// the unit as the hand-over names it, for the qualified counted cells (`average_single::Unit`)
    average_unit: average_single::Unit,
    /// the unit's limits as the hand-over was taken: the record ceiling of the layout (`DepthCeiling`)
    unit_limits: oos_hal::model::Limits,
}

struct Other {
    settings: ff::Settings,
    cal: ff::Cal,
    book: ff::Book,
    afe: ff::AfeShadow,
    probe: f64,
}

type Prepared = (ff::Cal, ff::View, [Option<Other>; 4], oos_hal::model::Limits);

fn afe_shadow(s: &handover::State, channel: ff::AnalogChannel) -> ff::AfeShadow {
    let mut afe = [0; 0x40];
    for (i, &r) in handover::AFE_REGS.iter().enumerate() {
        afe[r as usize] = s.afe[channel.index()][i];
    }
    ff::AfeShadow::new(channel, afe)
}

fn wave(s: &ff::Settings, cal: &ff::Cal) -> ff::Wave {
    let v = s.vertical;
    (ff::wpu_of(cal.record.gain, v.coupling, s.offset_nv, v.scale_nv), v.band)
}

impl Own {
    fn new(
        s: &handover::State,
        book: ff::Book,
        (cal, view, others, unit_limits): Prepared,
        session: ff::Session,
    ) -> Own {
        Own {
            counter: counter::Counter::default(),
            session,
            average_unit: average_single::Unit::of(s),
            view,
            settings: s.settings,
            cal,
            book,
            afe: afe_shadow(s, s.scope.channel()),
            probe: 1.0,
            primary: s.scope.channel(),
            stray: Err("1 GSa/s requires this input's Stray calibration state".into()),
            others,
            refused: None,
            bank: 0,
            seq: 0,
            single_done: None,
            waiting: false,
            average_clear: 0,
            counted_consumed: None,
            bench_average: average_single::Bench::Off,
            unit_limits,
        }
    }

    /// Refuse a hand-over of an input the model does not have, or if the current calibration does not reproduce the
    /// startup DAC and gain, or whose record is above the unit's memory limit for its layout (`unit_limits`).
    fn check_handover(
        s: &handover::State,
        book: &ff::Book,
        books: [Option<ff::Book>; 4],
        unit_limits: &oos_hal::model::Limits,
    ) -> Result<Prepared, String> {
        oos_hal::mho::start_inputs::fitted(s.scope.shape, crate::model::n_ch())?;
        let cal = book.cal(&s.settings.vertical)?;
        let w = ff::wpu(cal.record.gain);
        let shape = s.scope.shape;
        if ff::OffsetDac::of(&cal) != s.dac || w.effective != s.gain {
            return Err("the calibration files do not give the start's offset DAC inputs and gain".into());
        }
        let mut others = [None, None, None, None];
        for (c, book) in books.into_iter().enumerate() {
            let ch = ff::AnalogChannel::from_index(c)?;
            let expected = s.extra_cal[c];
            if let (Some(book), Some((gain, dac))) = (book, expected) {
                let cal = book.cal(&s.settings.vertical)?;
                if ff::OffsetDac::of(&cal) != dac || ff::wpu(cal.record.gain).effective != gain {
                    return Err(format!("the calibration files do not give CH{}'s startup gain and DAC", c + 1));
                }
                others[c] = Some(Other { settings: s.settings, cal, book, afe: afe_shadow(s, ch), probe: 1.0 });
            } else if shape.wire_lane(ch).is_some() && ch != shape.trigger() {
                return Err("the calibration does not match the capture mask".into());
            }
        }
        for (lane, ch) in shape.active() {
            let code = others[ch.index()].as_ref().map_or(w.code, |o| ff::wpu(o.cal.record.gain).code);
            let mask = match shape.lane_mode() {
                ff::LaneMode::Single => u32::MAX,
                ff::LaneMode::Pair => 0xffff << (16 * lane),
                ff::LaneMode::Quad => 0xff << (8 * lane),
            };
            if (ff::coarse_gain_word(code) ^ s.scope.fpga.s105c) & mask != 0 {
                return Err(format!("CH{}'s startup coarse gain does not match its calibration", ch.index() + 1));
            }
        }
        let ceiling = shape.depth_ceiling(unit_limits);
        let view = shape.view_within(&s.horizontal, ff::Processing::Normal, s.scope.start_cells(), ceiling)?;
        if view.rate == ff::SINGLE_HIGH_RATE && s.settings.vertical.band != ff::Band::Limit20 {
            return Err("the 1 GSa/s start is not using 20 MHz".into());
        }
        Ok((cal, view, others, unit_limits.clone()))
    }

    fn scope(&self) -> ff::Scope {
        self.session.snapshot()
    }

    /// The status line while the thread acquires.
    fn status(&self) -> String {
        let kind = if self.session.pulse_active() { "pulse" } else { "edge" };
        let mode = self.view.processing.average_count().map_or_else(String::new, |count| {
            format!("; FPGA Average {count} requested, contributor count not reported")
        });
        if self.scope().lanes() != 1 {
            let inputs = self
                .scope()
                .shape
                .active()
                .map(|(_, ch)| format!("CH{}", ch.index() + 1))
                .collect::<Vec<_>>()
                .join("+");
            return format!(
                "MHO900 (OOS's own start): {inputs}, 1 MOhm, {}, {} points/channel, {kind} trigger on CH{}{mode}",
                ff::timebase_text(self.view.h.timebase_fs),
                ff::depth_text(self.view.depth),
                self.scope().channel().index() + 1
            );
        }
        let s = &self.settings;
        let v = s.vertical;
        let h = self.view.h;
        let ch = self.scope().channel().index() + 1;
        // where the setting is the 1 GSa/s cell's and the Stray table refused, the rate it is taken at instead
        let high_rate_warning = |stray: &String| {
            let high = self.scope().shape.view(&h, self.view.processing, ff::RateCells::HIGH);
            (self.view.rate == ff::RATE_MAX && kind == "edge" && high.is_ok_and(|v| v.rate == ff::SINGLE_HIGH_RATE))
                .then(|| format!("; 1 GSa/s not applied ({stray}): 500 MSa/s"))
        };
        let mode = mode + &self.stray.as_ref().err().and_then(high_rate_warning).unwrap_or_default();
        format!(
            "MHO900 (OOS's own start): CH{ch}, 1 MOhm, {}, {}{}, offset {} mV, {}, {} points{}, {kind} trigger on CH{ch} at {} mV{mode}",
            match v.coupling {
                ff::Coupling::Dc => "DC",
                ff::Coupling::Ac => "AC",
                ff::Coupling::Gnd => "GND",
            },
            scale_text(v.scale_nv),
            if v.band == ff::Band::Limit20 { ", 20 MHz limit" } else { "" },
            s.offset_nv as f64 / 1e6,
            ff::timebase_text(h.timebase_fs),
            ff::depth_text(self.view.depth),
            if h.delay_fs != 0 { format!(", position {} us", h.delay_fs as f64 / 1e9) } else { String::new() },
            s.level_nv as f64 / 1e6
        )
    }

    /// The setting the screen asks for, Err with why it is not covered: a scale off the grid, 50 Ohm, a bandwidth
    /// limit other than 20 MHz, or a time base the requested depth does not support; its calibration inputs
    /// (`Book::cal`, the board's when the vertical setting is unchanged) and its limits (`check_settings`); the
    /// horizontal setting with the position in whole sample periods of its view (the screen's binary32 seconds are not
    /// exact), which `view` covers.
    fn target(&self, w: &Wanted) -> Result<(ff::Settings, ff::Cal, ff::Horizontal), String> {
        let h = self.requested_horizontal(w);
        let high = h.as_ref().is_ok_and(|h| {
            self.scope().shape.view(h, w.processing, self.cells(w)).is_ok_and(|v| v.rate == ff::SINGLE_HIGH_RATE)
        });
        if high {
            if w.pulse.is_some() {
                return Err("1 GSa/s requires an edge trigger".into());
            }
            self.stray.as_ref().map_err(Clone::clone)?;
        }
        let effective = if high { Wanted { band: Some(ff::Band::Limit20), ..*w } } else { *w };
        let (to, cal) = vertical(&effective, self.settings, &self.cal, &self.book)?;
        Ok((to, cal, h?))
    }

    fn interleave_uncorrected(&self) -> bool {
        self.view.rate == ff::SINGLE_HIGH_RATE
            && self.stray.as_ref().is_ok_and(oos_hal::mho::calfiles::StrayTable::uncorrected)
    }

    /// The rate cells of `w` with this owner's Stray table (`cells_of`).
    fn cells(&self, w: &Wanted) -> ff::RateCells {
        cells_of(self.stray.is_ok(), w)
    }

    /// `requested_horizontal`, refused where its record (Auto's prepared one too) is above the unit's memory limit.
    fn requested_horizontal(&self, w: &Wanted) -> Result<ff::Horizontal, String> {
        let shape = self.scope().shape;
        let cells = self.cells(w);
        let h = requested_horizontal(shape, w, cells)?;
        shape.view_within(&h, w.processing, cells, shape.depth_ceiling(&self.unit_limits))?;
        Ok(h)
    }

    fn follow_group(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        request: &Asked,
        cleared: bool,
    ) -> Result<(), String> {
        let a = request.vertical.expect("group request checked");
        let (first, cal, h) = self.target(&a)?;
        let source = request.shape.trigger();
        let trigger = request.others[source.index()].unwrap_or(a).trigger()?;
        let mut targets = [None, None, None, None];
        for (c, (other, wanted)) in self.others.iter().zip(request.others).enumerate() {
            if let (Some(other), Some(w)) = (other, wanted) {
                let (s, cal) = vertical(&w, other.settings, &other.cal, &other.book)?;
                targets[c] = Some((w, s, cal));
            }
        }
        let source_changed = self.scope().shape != request.shape;
        let trigger_changed = self.session.trigger() != trigger;
        let horizontal_changed = h != self.view.h || a.processing != self.view.processing;
        let changed = first != self.settings
            || targets
                .iter()
                .zip(&self.others)
                .any(|(t, o)| t.as_ref().zip(o.as_ref()).is_some_and(|((_, s, _), o)| *s != o.settings))
            || horizontal_changed
            || source_changed
            || trigger_changed;
        if changed {
            self.idle(io);
        }
        self.enter_average(io, a.processing, cleared)?;
        self.probe = a.probe();
        if first != self.settings {
            self.session.configured()?.change_input(
                io,
                &mut self.afe,
                (&self.settings, &self.cal),
                (&first, &cal, a.filter),
            )?;
            (self.settings, self.cal) = (first, cal);
        }
        for (other, target) in self.others.iter_mut().zip(targets) {
            if let (Some(other), Some((w, to, cal))) = (other, target) {
                other.probe = w.probe();
                if to != other.settings {
                    self.session.configured()?.change_input(
                        io,
                        &mut other.afe,
                        (&other.settings, &other.cal),
                        (&to, &cal, w.filter),
                    )?;
                    (other.settings, other.cal) = (to, cal);
                }
            }
        }
        let waves = self.group_waves();
        let sweep = self.settings.sweep;
        let selected = waves[request.shape.wire_lane(source).expect("active trigger")].expect("active waveform");
        if source_changed {
            self.view =
                self.session.configured()?.group_trigger(io, (source, trigger), (&h, a.processing), waves, sweep)?;
            self.bank = 0;
        } else if changed {
            let mut configured = self.session.configured()?;
            configured.set_trigger(io, trigger, (&selected.settings, selected.wave.0.effective));
        }
        if horizontal_changed && !source_changed {
            self.view = self.session.configured()?.group_horizontal(io, (&h, a.processing), waves, sweep)?;
            self.bank = 0;
        }
        if changed {
            self.waiting = false;
            lock(out).status = self.status();
        }
        Ok(())
    }

    fn group_waves(&self) -> ff::GroupWaves {
        let mut waves = [None; 4];
        for (lane, ch) in self.scope().shape.active() {
            let (s, c) =
                self.others[ch.index()].as_ref().map_or((&self.settings, &self.cal), |o| (&o.settings, &o.cal));
            waves[lane] = Some(ff::GroupWave { settings: *s, wave: wave(s, c) });
        }
        waves
    }

    fn channel_state(&self, ch: usize) -> (ff::Settings, f64) {
        self.others[ch].as_ref().map_or((self.settings, self.probe), |o| (o.settings, o.probe))
    }

    /// The present path's conversion of a capture of the current shape and view: every input read directly with its
    /// own settings and probe ratio. A pass builds it once for its frames and the stopped record behind them.
    fn conversion(&self) -> ff::Conversion {
        ff::Conversion::direct(self.scope().shape, self.view, |ch| self.channel_state(ch.index()))
    }

    fn frame_settings(&self) -> [Option<(ff::Settings, f64)>; 4] {
        let mut settings = [None; 4];
        for (_, ch) in self.scope().shape.active() {
            settings[ch.index()] = Some(self.channel_state(ch.index()));
        }
        settings
    }

    /// The screen's setting on the board when it differs from the board's, with nothing armed or playing back (the
    /// stop sequence first when a capture or its playback ran since the last): `Scope::change` from the board's
    /// vertical setting, then the volts' ground and increment follow; `Scope::horizontal` for another horizontal
    /// setting, whose view the next capture takes, from bank 0. A setting outside its limits or not covered is not
    /// applied and the status line says so, once, until the screen asks for one that is applied or on the board again.
    /// A status line it writes replaces a NORMAL capture's waiting note, which the next capture says again. Err (a
    /// front-end write or gear line that failed) stops the thread.
    fn follow(&mut self, io: &mut impl ff::Io, out: &HwShared, w: Wanted) -> Result<(), String> {
        self.follow_after_boundary(io, out, w, false)
    }

    fn follow_after_boundary(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        w: Wanted,
        cleared: bool,
    ) -> Result<(), String> {
        self.probe = w.probe();
        let (to, cal, h) = match self.target(&w) {
            Ok(t) => t,
            Err(e) => {
                if self.refused.replace(w) != Some(w) {
                    self.waiting = false;
                    lock(out).status = format!("{}; not applied: {}", self.status(), e);
                }
                return Ok(());
            }
        };
        let trigger = w.trigger()?;
        let high = self.scope().shape.view(&h, w.processing, self.cells(&w))?.rate == ff::SINGLE_HIGH_RATE;
        // the same setting at another rate (the 1 GSa/s cell or 500 MSa/s) is a change too
        let horizontal_changed = h != self.view.h
            || w.processing != self.view.processing
            || high != (self.view.rate == ff::SINGLE_HIGH_RATE);
        let scale_changed = to.vertical.scale_nv != self.settings.vertical.scale_nv;
        if to == self.settings && !horizontal_changed && trigger == self.session.trigger() {
            if self.refused.take().is_some() {
                self.waiting = false;
                lock(out).status = self.status();
            }
            return Ok(());
        }
        self.refused = None;
        self.idle(io);
        self.enter_average(io, w.processing, cleared)?;
        let before_wide = self.view.rate == ff::SINGLE_HIGH_RATE && !high && to.vertical.band != ff::Band::Limit20;
        if before_wide {
            self.view = self.session.configured()?.horizontal(
                io,
                (&h, w.processing),
                wave(&self.settings, &self.cal),
                None,
                self.settings.sweep,
            )?;
            self.bank = 0;
        }
        if to != self.settings {
            self.session.configured()?.change_input(
                io,
                &mut self.afe,
                (&self.settings, &self.cal),
                (&to, &cal, w.filter),
            )?;
            (self.settings, self.cal) = (to, cal);
        }
        let (wpu, band) = wave(&self.settings, &self.cal);
        let mut configured = self.session.configured()?;
        configured.set_trigger(io, trigger, (&self.settings, wpu.effective));
        if high && (horizontal_changed || scale_changed) {
            let table = self.stray.as_ref().expect("checked in target");
            self.view = configured.horizontal_single_calibrated(
                io,
                (&h, w.processing),
                (wpu, band),
                self.settings.sweep,
                (table, self.settings.vertical),
            )?;
            self.bank = 0;
        } else if horizontal_changed && !before_wide {
            self.view = configured.horizontal(io, (&h, w.processing), (wpu, band), None, self.settings.sweep)?;
            self.bank = 0;
        }
        self.waiting = false;
        lock(out).status = self.status();
        Ok(())
    }

    /// Whether what the screen asks now (`a`) differs from `now`, the request the capture was armed for: STOP, or
    /// another generation of the request (`sync`: the sweep, SINGLE, the probe ratio, a setting the board would take
    /// otherwise, a refused one included). A position within the same sample is the same request, so it does not stop
    /// a capture that waits for its trigger.
    fn changed(&self, a: Option<Asked>, now: &Asked) -> bool {
        a.is_none_or(|a| (a.hold, a.revision) != (now.hold, now.revision))
    }

    /// The stop sequence, once, when a capture or its playback was started since the last.
    fn idle(&mut self, io: &mut impl ff::Io) {
        self.session.idle(io);
    }

    fn enter_average(&mut self, io: &mut impl ff::Io, next: ff::Processing, cleared: bool) -> Result<(), &'static str> {
        if !cleared && self.view.processing.average_count().is_none() && next.average_count().is_some() {
            self.session.configured()?.clear_average(io);
        }
        Ok(())
    }

    fn follow_timers(&mut self, io: &mut impl ff::Io, sweep: Sweep, holdoff: i64) -> Result<(), &'static str> {
        let changed = holdoff != self.scope().holdoff.unwrap_or(ff::HOLDOFF_FS);
        if changed || sweep != self.settings.sweep {
            self.idle(io);
            let mut configured = self.session.configured()?;
            if changed {
                configured.set_holdoff(io, holdoff, sweep, &self.view)?;
            } else {
                configured.sweep(io, sweep, &self.view);
            }
            self.settings.sweep = sweep;
        }
        Ok(())
    }

    /// The native record of the capture whose last frame is `seq`, ending at `slot`, with the capture's view and input
    /// settings. A whole frame needs no playback; other Normal frames and every Peak frame need this slot for RAW
    /// pages while stopped. Average and HighRes have no covered playback
    /// (`Scope::read_retained`), so a window or compression of theirs has no native record to read.
    fn retained(&self, seq: u64, slot: u32, conversion: ff::Conversion) -> Option<retained::Record> {
        let v = conversion.view();
        let playback = !whole_record(&v) && matches!(v.processing, ff::Processing::Normal | ff::Processing::Peak);
        playback.then_some(retained::Record { seq, slot, conversion })
    }

    /// STOP: nothing armed, a stopped page served, the final request answered and the request withdrawn. A page read
    /// blocks: the screen may have released STOP, published its request or asked for another final frame meanwhile, so
    /// only the hold and final request seen before it are answered.
    fn held(&mut self, io: &mut impl ff::Io, out: &HwShared) -> Result<Pass, String> {
        self.idle(io);
        let final_req = lock(out).final_req;
        self.serve_page(io, out)?;
        let mut g = lock(out);
        if g.hold && g.final_req == final_req && !g.mho_raw.owner.ended() {
            g.final_ack = final_req;
            crate::board::request::withdraw_hw(&mut g);
        }
        self.single_done = None;
        Ok(Pass::Held)
    }

    /// A requested page of the stopped record, if one is waiting. The transfer is no longer pending when its reply
    /// arrives: a client may ask for the next page at once. A failed transfer is replied to and stops the thread.
    fn serve_page(&mut self, io: &mut impl ff::Io, out: &HwShared) -> Result<(), String> {
        let (page, record) = {
            let mut g = lock(out);
            let page = g.mho_raw.page.take();
            g.mho_raw.inflight = page.is_some();
            (page, g.mho_raw.record.filter(|_| g.hold))
        };
        let page = page.filter(|p| std::time::Instant::now() < p.expires);
        let reply = page.as_ref().map(|p| self.page_reply(io, p, record));
        // Commit the reply and retire the transfer together. Never hold the request lock over a channel send:
        // the reader can hold it while taking the committed reply.
        let ended = {
            let mut g = lock(out);
            g.mho_raw.inflight = false;
            g.mho_raw.owner.ended()
        };
        let (Some(p), Some(reply)) = (page, reply) else { return Ok(()) };
        let (sent, fault) = match reply {
            Ok(sent) => (sent, Ok(())),
            Err(why) => (Err(why.clone()), Err(why)),
        };
        let _ = p.reply.send(if ended { Err(retained::ENDED.into()) } else { sent });
        fault
    }

    /// The page `p` of `record`, or why it is refused; Err for a failed transfer.
    fn page_reply(
        &mut self,
        io: &mut impl ff::Io,
        p: &retained::Page,
        record: Option<retained::Record>,
    ) -> Result<Result<Vec<f32>, String>, String> {
        let shape = self.scope().shape;
        let record = record.filter(|r| r.seq == p.seq && r.shape() == shape && r.input(p.channel).is_some());
        let Some(r) = record else { return Ok(Err("the stopped record has changed".into())) };
        let ch = ff::AnalogChannel::from_index(p.channel)?;
        if let Err(why) = ff::check_retained_page_for(r.depth(), r.shape(), &p.range) {
            return Ok(Err(why.into()));
        }
        let f = self.session.read_retained(io, &r.view(), r.slot, p.range.clone())?;
        Ok(r.conversion.volts(ch, &f.codes).map_err(|e| e.to_string()))
    }

    fn check_request(&self, now: &Asked) -> Result<(), String> {
        if let Some(w) = now.vertical {
            self.target(&w)?;
            w.trigger()?;
        }
        for (w, other) in now.others.into_iter().zip(&self.others) {
            match (w, other) {
                (Some(w), Some(other)) => {
                    vertical(&w, other.settings, &other.cal, &other.book)?;
                    w.trigger()?;
                }
                (None, None) => {}
                _ => return Err("the requested settings do not cover the started inputs".into()),
            }
        }
        Ok(())
    }

    /// One pass: nothing armed while held (the board stopped once on entering it); else the sweep and CH4's setting the
    /// screen asks for, a capture (one frame from frame 0 for a SINGLE, else `run_frames` from the bank's base), then
    /// every `POLL_WAIT_US` the FPGA's zone (`watch`), what the screen asks (another request stops the capture and arms
    /// anew), AUTO's limit, a queued FORCE and the gate, until frames are readable; the read and the frames handed to
    /// the screen with the screen's stamp of the arm; after a SINGLE's frame the stop. Err stops the thread.
    fn pass(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        watch: &mut impl FnMut() -> Result<(), String>,
    ) -> Result<Pass, String> {
        let result = self.capture_pass(io, out, watch);
        if result.is_err() && self.session.can_request_stop() {
            self.counter.stop(io, out);
        }
        result
    }

    fn capture_pass(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        watch: &mut impl FnMut() -> Result<(), String>,
    ) -> Result<Pass, String> {
        if lock(out).mho_raw.owner.ended() {
            return Ok(Pass::End);
        }
        watch()?;
        let Some(now) = asked(out, self.scope(), self.primary) else {
            self.counter.stop(io, out);
            self.idle(io);
            return Ok(Pass::Held);
        };
        if now.hold || now.single {
            self.counter.stop(io, out);
        }
        if now.hold {
            return self.held(io, out);
        }
        let single_arm = now.single_arm();
        if now.single && self.counted_consumed.is_some_and(|generation| now.stamp <= generation) {
            return Ok(Pass::Held);
        }
        if single_arm.is_some_and(|arm| self.single_done.is_some_and(|done| done.answers(&arm))) {
            return Ok(Pass::Held);
        }
        self.single_done = None;
        let holdoff = match now.holdoff {
            Ok(holdoff) => holdoff,
            Err(why) => {
                self.counter.stop(io, out);
                self.idle(io);
                lock(out).status = format!("{}; not applied: {}", self.status(), why);
                return Ok(Pass::Held);
            }
        };
        let sweep = if now.auto { Sweep::Auto } else { Sweep::Normal };
        if let Err(why) = self.check_request(&now) {
            self.counter.stop(io, out);
            // A successful continuous read leaves playback requested even though its frame has been published.
            self.idle(io);
            if self.scope().lanes() != 1 || now.vertical.is_some_and(|w| self.refused.replace(w) != Some(w)) {
                self.waiting = false;
                lock(out).status = format!("{}; not applied: {}", self.status(), why);
            }
            return Ok(Pass::Held);
        }
        if let Some(admission) = self.admit_average_single(now, sweep)? {
            if let Some(pass) = self.counted_single(io, out, watch, now, admission)? {
                return Ok(pass);
            }
        }
        let capture_settings = |s: &Self| (s.session.trigger(), s.scope(), s.view, s.frame_settings());
        let before = capture_settings(self);
        if now.average_clear != self.average_clear {
            self.average_clear = now.average_clear;
            if now.vertical.is_some_and(|w| w.processing.average_count().is_some()) {
                self.idle(io);
            }
        }
        self.follow_timers(io, sweep, holdoff)?;
        if self.scope().lanes() != 1 {
            self.follow_group(io, out, &now, false)?;
        } else if let Some(v) = now.vertical {
            self.follow(io, out, v)?;
        }
        let v = self.view;
        let average = v.processing.average_count().is_some();
        if average && now.single {
            self.idle(io);
        }
        let (base, frames) = match (now.single, average, self.bank) {
            (true, _, _) => (0, 1),
            (false, true, _) | (false, false, 0) => (0, v.run_frames),
            (false, false, _) => (v.cap, v.run_frames),
        };
        let range = ff::CaptureRange::new(v.cap, base, std::num::NonZeroU32::new(frames).ok_or("empty capture")?)?;
        let after = capture_settings(self);
        let Some(stamp) = self.claim(out, &now, before != after, range) else { return Ok(Pass::Rearm) };
        self.session.arm(io, range)?;
        let t0 = io.now_us();
        let n = loop {
            watch()?;
            if self.changed(asked(out, self.scope(), self.primary), &now) {
                self.idle(io);
                return Ok(Pass::Rearm);
            }
            if !now.single && super::counter_supported() {
                self.serve_counter(io, out, now.revision);
            }
            let us = io.now_us().saturating_sub(t0);
            if !average && sweep == Sweep::Auto && us > ff::TRIGGER_LIMIT_US {
                return Err(format!(
                    "no frame readable within {} s of the arm with the sweep AUTO, which triggers by itself",
                    ff::TRIGGER_LIMIT_US / 1_000_000
                ));
            }
            if std::mem::take(&mut lock(out).force) {
                self.session.armed()?.force(io);
            }
            if let Some(n) = self.session.armed()?.gate(io)? {
                // This gate accepts output records, not input contributors.
                break n;
            }
            if average && !self.waiting {
                self.waiting = true;
                lock(out).status = format!("{}; waiting for a readable Average record", self.status());
            } else if sweep == Sweep::Normal && !self.waiting {
                self.waiting = true;
                lock(out).status = format!("{}; waiting for the trigger (NORMAL)", self.status());
            }
            io.sleep_us(ff::POLL_WAIT_US);
        };
        if std::mem::take(&mut self.waiting) {
            lock(out).status = self.status();
        }
        let range = range.prefix(n)?;
        let got = self.session.armed()?.read(io, n)?;
        // STOP during the read takes an Average or pulse capture out; another request takes any capture out (`commit`).
        if (average || self.session.pulse_active()) && self.changed(asked(out, self.scope(), self.primary), &now) {
            self.idle(io);
            return Ok(Pass::Rearm);
        }
        let mut seq = self.seq;
        let conversion = self.conversion();
        let record = self.retained(seq + got.len() as u64, range.end(), conversion);
        let frames = got.iter().map(|f| {
            let mut frame = self.frame_of(f, &conversion).map_err(|e| e.to_string())?;
            frame.own_average = v.processing.average_count().map(|count| (count, now.average_clear, None));
            Ok(frame)
        });
        let published = commit(out, &mut seq, (now.revision, stamp), frames, record)?;
        self.seq = seq;
        if !published {
            self.idle(io);
            return Ok(Pass::Rearm);
        }
        if now.single {
            self.single_done = single_arm;
            self.idle(io);
        } else if !average {
            self.bank ^= 1;
        }
        Ok(Pass::Published(n))
    }

    /// Under the lock in which the owner arms: the screen's stamp for the capture, or None when `now`, this pass's
    /// look, is no longer what the screen asks. STOP keeps the generation, and a STOP the screen saw withdraws a
    /// Single's next trial: either arms nothing and keeps the stopped record of the accepted candidate, which the
    /// capture would overwrite (unless the settings it was taken with are no longer on the board, `changed`).
    fn claim(&self, out: &HwShared, now: &Asked, changed: bool, range: ff::CaptureRange) -> Option<u64> {
        let mut g = lock(out);
        sync(&mut g);
        let current = asked_locked(&g, self.scope(), self.primary)
            .is_some_and(|a| (a.hold, a.revision, a.trial) == (false, now.revision, now.trial));
        if changed || (current && g.mho_raw.record.is_some_and(|r| range.contains(r.slot))) {
            g.mho_raw.record = None;
        }
        current.then_some(g.stamp)
    }

    /// The present path's frame of one capture (a counted Average's result): every input read directly.
    fn screen_frame(&self, f: &ff::Frame) -> Result<Frame, String> {
        self.frame_of(f, &self.conversion()).map_err(|e| e.to_string())
    }

    /// The frame of `f` through `conversion`, which must be the current capture's (its shape and view); no frame when
    /// it refuses a word of any input.
    fn frame_of(&self, f: &ff::Frame, conversion: &ff::Conversion) -> Result<Frame, ff::ConversionError> {
        conversion.check(self.scope().shape, &self.view)?;
        let mut out = empty_frame(&self.view);
        for (_, ch) in conversion.shape().active() {
            store_channel(&mut out, conversion, ch, &f.codes)?;
        }
        Ok(out)
    }
}

fn vertical(
    w: &Wanted,
    from: ff::Settings,
    current: &ff::Cal,
    book: &ff::Book,
) -> Result<(ff::Settings, ff::Cal), String> {
    calibrated(w, from.sweep, |vertical| {
        let key = |v: ff::Vertical| (v.scale_nv, v.band);
        if key(vertical) == key(from.vertical) {
            Ok(current.clone())
        } else {
            book.cal(&vertical)
        }
    })
}

fn calibrated(
    w: &Wanted,
    sweep: Sweep,
    select: impl FnOnce(ff::Vertical) -> Result<ff::Cal, String>,
) -> Result<(ff::Settings, ff::Cal), String> {
    let scale_nv = w.scale_nv.ok_or("the scale is not one of the 1 MOhm grid (1 mV/div to 10 V/div)")?;
    let coupling = w.coupling.ok_or("50 Ohm is not covered yet")?;
    let band = w.band.ok_or("of the bandwidth limits only 20 MHz is covered")?;
    let vertical = ff::Vertical { scale_nv, coupling, band };
    let to = ff::Settings { offset_nv: w.offset_nv, level_nv: w.level_nv, vertical, sweep };
    let cal = select(vertical)?;
    cal.check_gain(coupling)?;
    w.filter.coupling.check(&to, cal.offset_limit_nv())?;
    Ok((to, cal))
}

/// A frame of CH4 for the screen: volts (`first_frame::volts`), times the probe
/// ratio (volts at the probe tip), the sample interval, the trigger point at its sample in the frame (the frame is the
/// view's memory range, the part of the record where the screen is: the screen, or wider where a pixel holds a
/// fraction of a sample), the rate and the record's depth behind it, the range of codes 0 to 65535 in those volts.
fn empty_frame(v: &ff::View) -> Frame {
    let trigger = v.transfer_trigger();
    Frame {
        dt: v.transfer_dt() as f64 / 1e15,
        envelope: v.peak(),
        hw_peak: Some(v.peak()),
        hw_avg: v.processing.average_count().is_some(),
        pre: v.trigger_index() as usize,
        nominal_ti: (v.peak() || v.compression > 1 || !(0.0..v.points as f64).contains(&trigger)).then_some(trigger),
        acq: (v.rate as f64, v.depth as usize),
        ..Frame::default()
    }
}

/// Whether a frame of `v` is the whole native record: the view's window starts at the record's first sample, spans
/// its depth and is uncompressed, and holds samples rather than Peak pairs. The screen tells it from the frame
/// (`retained::whole`).
fn whole_record(v: &ff::View) -> bool {
    !v.peak() && v.memory_start == 0 && v.memory_length == v.depth && v.compression == 1
}

/// Input `ch` of the wire words `wire` into `out`: its volts, its scale and offset at the probe tip, the volts of the
/// output word's ends and the basic statistics, all from `conversion`.
fn store_channel(
    out: &mut Frame,
    conversion: &ff::Conversion,
    ch: ff::AnalogChannel,
    wire: &[u16],
) -> Result<(), ff::ConversionError> {
    let c = ch.index();
    let (s, probe) = conversion.input(c).ok_or(ff::ConversionError::NotSampled(ch))?;
    out.own_scale[c] = Some((s.vertical.scale_nv as f64 * probe / 1e9, s.offset_nv as f64 * probe / 1e9));
    out.ch[c] = conversion.volts(ch, wire)?;
    out.range[c] = conversion.limits(ch);
    out.basic[c] = BasicStats::of(&out.ch[c]);
    Ok(())
}

/// Retire the board under its lock: withdraw what the screen could still take (`retained::withdraw`), discard the
/// hand-over, request a stop when there is a configured mapping, then attempt both supplies. Keep the original error
/// and cleanup failures in System info's result file; the owner ends with them (`Owner::Ended`).
fn fail<I: ff::Io>(
    session: &mut ff::Session,
    io: Option<&mut I>,
    out: &HwShared,
    why: &str,
    result: &std::path::Path,
    invalidate: impl FnOnce() -> Result<(), String>,
    off: impl FnOnce() -> Result<String, String>,
) {
    retained::withdraw(&mut lock(out));
    let invalidation = invalidate();
    let cleanup = session.shutdown(io, off).unwrap_or_else(|e| e);
    ACTIVE.store(false, Ordering::Relaxed);
    let mut line = format!("RESULT: the screen's acquisition stopped: {}; {}", why, cleanup);
    if let Err(e) = invalidation {
        line += &format!("; the hand-over could not be removed: {}", e);
    }
    eprintln!("oos-ui mho: {}", line);
    if let Err(e) = write_result(result, &line) {
        eprintln!("oos-ui mho: {}", e);
        line += &format!("; {}", e);
    }
    let mut g = lock(out);
    g.status = format!("MHO900: the acquisition stopped: {}", why);
    g.mho_raw.owner = retained::Owner::Ended(Err(line));
}

/// `line` as the last line of System info's result file, after the start's warnings; why it could not be written.
fn write_result(result: &std::path::Path, line: &str) -> Result<(), String> {
    let before = std::fs::read_to_string(result).unwrap_or_default();
    let mut text: String = oos_hal::mho::acq::start_warnings(&before).iter().map(|w| format!("{}\n", w)).collect();
    text += line;
    text.push('\n');
    let tmp = result.with_extension("new");
    std::fs::write(&tmp, text)
        .and_then(|_| std::fs::rename(&tmp, result))
        .map_err(|e| format!("System info's result file {}: {}", result.display(), e))
}

/// The ADCs' and front ends' supplies switched off (`bringup::power_down`); what it did, or what failed.
fn supplies_off() -> Result<String, String> {
    use oos_hal::mho::afe_bus::Line;
    oos_hal::mho::bringup::power_down(
        &mut |n, on| Line::output(n, on).map(drop).map_err(|e| format!("{}: {}", n, e)),
        &mut |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
    )
}

/// The zone the fan follows looked at once a second at most (`board::fan_zone`, `board::check_zone`): Err when the fan
/// no longer follows it or it reaches its limit.
fn zone_watch() -> impl FnMut() -> Result<(), String> {
    use oos_hal::mho::board;
    let mut last: Option<std::time::Instant> = None;
    move || {
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1)) {
            return Ok(());
        }
        last = Some(std::time::Instant::now());
        let (name, z) = board::fan_zone(std::path::Path::new("/sys/class/thermal"), board::fpga_zone_described());
        board::check_zone(name, &z).map(drop)
    }
}

/// Starts the thread; its state is the board's `Shared`.
pub(super) fn spawn() -> crate::board::HwShared {
    let out: HwShared = std::sync::Arc::new(std::sync::Mutex::new(crate::board::Shared::default()));
    {
        let mut g = lock(&out);
        g.status = "MHO900: taking the board from OOS's own start".into();
        g.mho_raw.own = true;
    }
    let shared = out.clone();
    let thread = std::thread::spawn(move || run(&shared, super::take_board_lock));
    lock(&out).mho_raw.thread = Some(thread);
    out
}

/// The screen ends the owner in order (`Board::retire`): under the shared lock everything it published is withdrawn
/// and it is asked to end (`retained::withdraw`, which also ends a gate wait), then its thread is joined with no lock
/// held, then its acknowledgement read (`release`). Ok only with the disposition of an orderly release; an owner that
/// failed before, a cleanup error, or a thread that ended without an acknowledgement is an Err.
pub(super) fn retire(out: &HwShared) -> Result<String, String> {
    let thread = {
        let mut g = lock(out);
        if !g.mho_raw.owner.ended() {
            retained::withdraw(&mut g);
        }
        g.mho_raw.thread.take()
    };
    if thread.map(std::thread::JoinHandle::join).is_some_and(|joined| joined.is_err()) {
        return Err("the acquisition thread panicked: its board lock is released, its cleanup unknown".into());
    }
    match &lock(out).mho_raw.owner {
        retained::Owner::Ended(outcome) => outcome.clone(),
        _ => Err("the acquisition thread ended without acknowledging its release".into()),
    }
}

/// Board access for the loop: register window, monotonic clock, selected front ends and gear lines, and C2H stream.
struct OwnIo {
    shape: ff::AcquisitionShape,
    bar: oos_hal::mho::bus::Bar1,
    t0: std::time::Instant,
    afe: oos_hal::mho::afe_init::GpioBus,
    /// Each selected input's gear lines a, b, c and the last code, from the hand-over until changed.
    gear: [Option<[oos_hal::mho::afe_bus::Line; 3]>; 4],
    gear_now: [Option<ff::Gear>; 4],
}

/// The front-end writes the screen makes: registers 6, 7 and 0x20 to 0x37 of each selected input (range, coupling,
/// corrections and offset DAC; `first_frame::check_before` keeps the efuse read's
/// fields out of them), nothing on another chip.
fn screen_afe(mask: u32, chip: usize, reg: u8) -> Result<(), String> {
    if chip < 4 && mask & (1 << chip) != 0 && matches!(reg, 6 | 7 | 0x20..=0x37) {
        Ok(())
    } else {
        Err(format!(
            "the screen writes only vertical registers of selected inputs, not register {:#04x} of CH{}",
            reg,
            chip + 1
        ))
    }
}

impl oos_hal::mho::bus::Bus for OwnIo {
    fn wr(&mut self, off: u32, v: u32) {
        self.bar.wr(off, v)
    }
    fn rd(&mut self, off: u32) -> u32 {
        self.bar.rd(off)
    }
}

impl oos_hal::mho::adc_start::Io for OwnIo {
    fn sleep_us(&mut self, us: u64) {
        std::thread::sleep(std::time::Duration::from_micros(us))
    }
    fn now_us(&mut self) -> u64 {
        self.t0.elapsed().as_micros() as u64
    }
}

impl ff::Io for OwnIo {
    fn afe_write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
        screen_afe(self.shape.mask(), chip, reg)?;
        oos_hal::mho::afe_init::Bus::write(&mut self.afe, chip, reg, value)
    }
    /// The selected channel's gear code on its select lines a, b, c: requested
    /// once, each at the level the start left (the hand-over's code), so that the request changes nothing; then the
    /// lines deassert before other lines assert.
    fn gear(&mut self, chip: usize, code: u8) -> Result<(), String> {
        use oos_hal::mho::acq::afe::{select_name, SELECT_A, SELECT_B, SELECT_C};
        use oos_hal::mho::afe_bus::Line;
        let gear = ff::Gear::try_from(code);
        if chip >= 4 || self.shape.mask() & (1 << chip) == 0 || gear.is_err() {
            return Err(format!(
                "the screen sets selected inputs' gear lines to valid codes only, not code {} of CH{}",
                code,
                chip + 1
            ));
        }
        let gear = gear?;
        let names: Vec<String> = [SELECT_A[chip], SELECT_B[chip], SELECT_C[chip]]
            .iter()
            .map(|&g| select_name(g).unwrap_or_default())
            .collect();
        let steps = gear.steps(self.gear_now[chip]);
        if self.gear[chip].is_none() {
            let request = self.gear_now[chip].unwrap_or(gear).steps(None);
            let mut held: [Option<Line>; 3] = [None, None, None];
            for (k, level) in request {
                held[k] = Some(Line::output(&names[k], level).map_err(|e| format!("{}: {}", names[k], e))?);
            }
            let [Some(a), Some(b), Some(c)] = held else { return Err("a gear line was not requested".into()) };
            self.gear[chip] = Some([a, b, c]);
            if self.gear_now[chip].is_none() {
                self.gear_now[chip] = Some(gear);
                return Ok(());
            }
        }
        if let Some(lines) = &self.gear[chip] {
            for (k, level) in steps {
                lines[k].set(level).map_err(|e| format!("{}: {}", names[k], e))?;
            }
        }
        self.gear_now[chip] = Some(gear);
        Ok(())
    }
    fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String> {
        use oos_hal::mho::acq::C2H_DEVICE;
        let f = std::fs::File::open(C2H_DEVICE).map_err(|e| format!("{}: {}", C2H_DEVICE, e))?;
        ff::read_once(f, bytes).map_err(|e| format!("{}: {}", C2H_DEVICE, e))
    }
}

/// The hand-over is of this unit's analog identity, resolved as the start resolves it (`identity::resolve`): its model,
/// that model's full-bandwidth selector and only inputs the unit has. Checked before the calibration is read or
/// anything is armed; a refusal takes the failure's cleanup.
fn bind_identity(p: &oos_hal::model::Platform, s: &handover::State) -> Result<(), String> {
    use oos_hal::mho::identity;
    let analog = identity::resolve(p, identity::Purpose::Acquire).map_err(|e| format!("the unit's identity: {e}"))?;
    analog
        .check_handover(&s.model, s.selector, s.scope.shape)
        .map_err(|e| format!("the own start's state is not this unit's: {e}"))
}

/// CH4's calibration (`first_frame::book`) from the files the start read (`handover::State::cal`: one path a file,
/// each checked again, `calfiles::check`), for the model selector the start used.
fn read_books(s: &handover::State) -> Result<(ff::Book, [Option<ff::Book>; 4]), String> {
    use oos_hal::mho::calfiles;
    let load = |name: &str| -> Result<Vec<u8>, String> {
        let f = calfiles::FILES.iter().find(|f| f.name == name).ok_or_else(|| format!("{}: not a known file", name))?;
        let path = s
            .cal
            .iter()
            .find(|p| std::path::Path::new(p).file_name().is_some_and(|n| n == name))
            .ok_or_else(|| format!("the start read no {}", name))?;
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {}", path, e))?;
        calfiles::check(f, &bytes).map(|c| c.payload.to_vec()).map_err(|e| format!("{}: {}", path, e))
    };
    let p = ["cal_vertical.hex", "cal_lsb.hex", "cal_afe_zero.hex", "cal_afe_bandwidth.hex", "cal_adc.hex"].map(load);
    let [v, l, z, b, a] = p;
    let (v, l, z, b, a) = (v?, l?, z?, b?, a?);
    let shape = s.scope.shape;
    let mut books = ff::layout_books([&v, &l, &z, &b, &a], s.selector, shape)?;
    let lane = shape.wire_lane(shape.trigger()).expect("active trigger");
    let primary = books[lane].take().ok_or("no calibration for the starting comparator")?;
    let mut others = [None, None, None, None];
    for (lane, ch) in shape.active() {
        others[ch.index()] = books[lane].take();
    }
    Ok((primary, others))
}

/// The thread: the lock, the hand-over (`handover::take`: this boot, the last start's serial, not taken before), CH4's
/// calibration from the start's files (`read_book`), the register window and the front ends' bus, the start's setting
/// and the offset limits for the screen (`START`, `LIMITS`), then the loop until a failure. Every failure after the
/// lock is taken requests that both supplies be switched off (`fail`); a failed request is reported, not assumed off.
/// The owner is ready (`Owner::Ready`) only once all of that is done; a refused lock ends it with nothing touched.
/// Opted in, the overload inputs are observed from then until before the release or failure (`overload`).
fn run(out: &HwShared, take_lock: impl FnOnce() -> Result<oos_hal::mho::lock::Lock, String>) {
    use oos_hal::mho::acq;
    use std::path::Path;
    let status = |s: String| {
        eprintln!("oos-ui mho: {}", s);
        lock(out).status = s;
    };
    let board_lock = match take_lock() {
        Ok(l) => l,
        Err(e) => return refused_lock(out, e),
    };
    let state_path = Path::new(handover::STATE);
    // rcS starts oos-ui again with the same arguments after an orderly exit: the board was released, nothing to take
    if handover::boot_id().and_then(|boot| handover::released(state_path, &boot)) == Ok(true) {
        return released_before(out);
    }
    let mut session = ff::Session::new(board_lock);
    session.require_power_cleanup().expect("new session");
    let result = Path::new(acq::START_RESULT);
    let invalidate = || handover::remove(state_path);
    // the supervisor's launch, for the caller's confirmation with its exit status (`oos-mho-live`, G-ACQ-63)
    let generation = handover::generation(std::env::var(handover::GENERATION_ENV).ok().as_deref());
    let mark_released =
        || handover::boot_id().and_then(|boot| handover::release(state_path, &boot, std::process::id(), &generation));
    let refused = |session: &mut ff::Session, e: &str| {
        fail(session, None::<&mut OwnIo>, out, e, result, invalidate, supplies_off)
    };
    let text = std::fs::read_to_string(result).unwrap_or_default();
    let taken = handover::boot_id()
        .and_then(|boot| handover::take(Path::new(handover::STATE), &boot, &text, std::process::id()));
    let state = match taken {
        Ok(s) => s,
        Err(e) => return refused(&mut session, &format!("the own start's state is not taken: {}", e)),
    };
    if let Err(e) = bind_identity(oos_hal::model::platform(), &state) {
        return refused(&mut session, &e);
    }
    let (book, others) = match read_books(&state) {
        Ok(b) => b,
        Err(e) => return refused(&mut session, &format!("the selected inputs' calibration: {}", e)),
    };
    let bar = match oos_hal::mho::bus::Bar1::open_len(acq::WINDOW_USED) {
        Ok(b) => b,
        Err(e) => return refused(&mut session, &format!("{}: {}", acq::BAR_DEVICE, e)),
    };
    let afe = match oos_hal::mho::afe_init::GpioBus::open() {
        Ok(a) => a,
        Err(e) => return refused(&mut session, &format!("the front ends' bus: {}", e)),
    };
    let mut io = OwnIo {
        shape: state.scope.shape,
        bar,
        t0: std::time::Instant::now(),
        afe,
        gear: std::array::from_fn(|_| None),
        gear_now: state.gear,
    };
    // A refused calibration never enters live acquisition. The checked hand-over already carries
    // the startup stop request; do not emit a second stop on this refusal.
    let prepared = match Own::check_handover(&state, &book, others, &oos_hal::model::platform().limits) {
        Ok(c) => c,
        Err(e) => return refused(&mut session, &e),
    };
    if let Err(e) = session.accept_handover(state.scope, &state.horizontal) {
        return refused(&mut session, &e);
    }
    let mut own = Own::new(&state, book, prepared, session);
    if own.scope().lanes() == 1 {
        use oos_hal::mho::calfiles::{StrayTable, DATA_DIR};
        own.stray =
            StrayTable::read(own.primary, Path::new(DATA_DIR)).map_err(|error| format!("1 GSa/s refused: {error}"));
        if own.view.rate == ff::SINGLE_HIGH_RATE {
            if let Err(error) = &own.stray {
                return refused(&mut own.session, error);
            }
            // The hand-over describes requests, not the current contents of
            // the calibration file. Reapply the checked table before any UI arm.
            let result = own.session.configured().map_err(str::to_owned).and_then(|mut configured| {
                configured.horizontal_single_calibrated(
                    &mut io,
                    (&own.view.h, ff::Processing::Normal),
                    wave(&own.settings, &own.cal),
                    own.settings.sweep,
                    (own.stray.as_ref().expect("checked above"), own.settings.vertical),
                )
            });
            if let Err(error) = result {
                return refused(&mut own.session, &error);
            }
        }
    }
    let mut limits = lock(&LIMITS);
    for (_, c) in state.scope.shape.active() {
        let book = own.others[c.index()].as_ref().map_or(&own.book, |o| &o.book);
        limits[c.index()] = Some([book.offset_limits(ff::Band::Full), book.offset_limits(ff::Band::Limit20)]);
    }
    drop(limits);
    let s = own.settings;
    *lock(&START) = Some(Start {
        channel: state.scope.channel(),
        mask: state.scope.mask(),
        scale_nv: s.vertical.scale_nv,
        offset_nv: s.offset_nv,
        level_nv: s.level_nv,
        horizontal: own.view.h,
    });
    STRAY_READY.store(own.stray.is_ok(), Ordering::Relaxed);
    STRAY_UNCORRECTED.store(own.interleave_uncorrected(), Ordering::Relaxed);
    let observer = overload::Observer::start();
    let rt688 = counter::supported(&own.average_unit);
    FAST_1K.store(std::env::var("OOS_MHO_FAST_1K").as_deref() == Ok("1"), Ordering::Release);
    COUNTER.store(rt688 && std::env::var("OOS_MHO_COUNTER").as_deref() == Ok("1"), Ordering::Release);
    if !ready(out) {
        observer.end();
        return release(&mut own.session, &mut io, out, result, mark_released);
    }
    *lock(&STARTED) = Some(state.scope.shape);
    ACTIVE.store(true, Ordering::Release);
    status(own.status());
    let mut watch = zone_watch();
    loop {
        let pass = own.pass(&mut io, out, &mut watch);
        STRAY_UNCORRECTED.store(own.interleave_uncorrected(), Ordering::Relaxed);
        match pass {
            Ok(Pass::Held) => io_sleep(PERIOD_US),
            Ok(Pass::End) => {
                own.counter.stop(&mut io, out);
                observer.end();
                return release(&mut own.session, &mut io, out, result, mark_released);
            }
            Ok(_) => {}
            Err(e) => {
                withdraw_observed(out, observer);
                return fail(&mut own.session, Some(&mut io), out, &e, result, invalidate, supplies_off);
            }
        }
    }
}

/// Before a failure's clean-up (`fail`, which withdraws again): what the screen could take withdrawn under the shared
/// lock, the lock released, then the overload observer joined, which a held read can delay.
fn withdraw_observed(out: &HwShared, observer: overload::Observer) {
    retained::withdraw(&mut lock(out));
    observer.end();
}

/// The owner ready (`Owner::Ready`), unless the screen asked it to end while it started.
fn ready(out: &HwShared) -> bool {
    let mut g = lock(out);
    if g.mho_raw.owner.ended() {
        return false;
    }
    g.mho_raw.owner = retained::Owner::Ready;
    true
}

/// What an orderly release leaves on, and what switches it off.
const SUPPLIES_ON: &str =
    "the ADCs' and front ends' supplies stay on until `oos-fpgad mho-start --own --power-off --yes` or a power-off";

/// The screen asked the owner to end (`retire`): with the board lock still held, the stop sequence when an
/// acquisition is configured (`Session::retire`, no supply request) and the hand-over replaced by the record of the
/// release (`handover::release`, `released`). The outcome goes to System info's result file, then, as the owner's
/// acknowledgement, to the shared state (`Owner::Ended`); a result file it could not write makes it an error. The
/// board lock goes with the session when the thread ends. The stop is requested, not a drained board.
fn release<I: ff::Io>(
    session: &mut ff::Session,
    io: &mut I,
    out: &HwShared,
    result: &std::path::Path,
    mark_released: impl FnOnce() -> Result<(), String>,
) {
    // A session that already handed off or disposed of its supplies cannot certify an orderly release.
    let outcome = match session.retire(io) {
        Err(e) => Err(format!("the stop: {e}; supply state not confirmed")),
        Ok(stop) => match mark_released() {
            Ok(()) => Ok(format!("{stop}; the hand-over released; {SUPPLIES_ON}")),
            Err(e) => Err(format!("the hand-over could not be released: {e}; {SUPPLIES_ON}")),
        },
    };
    ACTIVE.store(false, Ordering::Relaxed);
    let line = match &outcome {
        Ok(report) => format!("RESULT: {}{report}", oos_hal::mho::acq::RELEASED),
        Err(errors) => format!("RESULT: the screen's acquisition ended with errors: {errors}"),
    };
    eprintln!("oos-ui mho: {}", line);
    let outcome = match (outcome, write_result(result, &line)) {
        (outcome, Ok(())) => outcome,
        (Ok(report), Err(e)) | (Err(report), Err(e)) => {
            eprintln!("oos-ui mho: {}", e);
            Err(format!("{report}; {e}"))
        }
    };
    let mut g = lock(out);
    g.status = format!("MHO900: the acquisition ended: {}", outcome.as_ref().unwrap_or_else(|e| e));
    g.mho_raw.owner = retained::Owner::Ended(outcome);
}

/// rcS started oos-ui again after an orderly release (`handover::released`): the owner ends with nothing taken, no
/// board I/O, no change to the record and no supply request; no automatic reuse of the board.
fn released_before(out: &HwShared) {
    let report = format!("nothing taken: an earlier oos-ui released the board in order; {SUPPLIES_ON}");
    eprintln!("oos-ui mho: {}", report);
    let mut g = lock(out);
    retained::withdraw(&mut g);
    g.status = format!("MHO900: {report}");
    g.mho_raw.owner = retained::Owner::Ended(Ok(report));
}

/// The board's lock refused: the owner ends without having touched the board, its hand-over or its supplies, which
/// belong to the holder of the lock.
fn refused_lock(out: &HwShared, why: String) {
    eprintln!("oos-ui mho: {}", why);
    let mut g = lock(out);
    retained::withdraw(&mut g);
    g.status = why.clone();
    g.mho_raw.owner = retained::Owner::Ended(Err(why));
}

fn io_sleep(us: u64) {
    std::thread::sleep(std::time::Duration::from_micros(us))
}

#[cfg(test)]
mod tests {
    mod candidates;
    mod counter;
    mod depth_ceiling;
    mod effective;
    mod evaluation;
    mod layouts;
    mod lifecycle;
    mod native_record;
    mod position;
    mod qualified;
    mod remote_holds;
    mod requests;
    mod stop;
    mod window;

    const FIXTURE_CHANNEL: usize = 3;
    const FIXTURE_MASK: u32 = 1 << FIXTURE_CHANNEL;
    const PAIR_MASK: u32 = 1 | FIXTURE_MASK;
    use super::*;

    #[test]
    fn a_hand_over_only_supplies_missing_requests_on_every_layout() {
        use crate::ui::requests::{Field, Requests};
        for (mask, source, shape) in window::layouts() {
            let start = || {
                Mutex::new(Some(Start {
                    channel: shape.trigger(),
                    mask,
                    scale_nv: ff::SCALE_NV,
                    offset_nv: 500_000_000,
                    level_nv: 250_000_000,
                    horizontal: ff::FIRST_HORIZONTAL,
                }))
            };
            let mut legacy = Model::default();
            assert!(seed(&start(), &mut legacy));
            let mut first = legacy.clone();
            Requests::default().seed(&mut first);
            assert_eq!(first, legacy);

            let mut m = Model::default();
            m.ch[source].on = false;
            m.ch[source].offset = 0.0;
            m.trig_level = 0.0;
            m.mdepth = 0;
            let mut requests = Requests::default();
            requests.edit(&m, [Field::Enabled(source), Field::Offset(source), Field::Level, Field::Depth]);
            for _ in 0..2 {
                assert!(seed(&start(), &mut m));
                requests.seed(&mut m);
                assert!(!m.ch[source].on);
                assert_eq!((m.ch[source].offset, m.trig_level, m.mdepth), (0.0, 0.0, 0));
                assert_eq!((m.trig_src, m.tscale), (legacy.trig_src, legacy.tscale));
                assert_eq!(m.ch[source].vscale, legacy.ch[source].vscale);
                super::super::own_target_shape(&mut m, [None; 4], shape);
                assert!(m.ch[source].on);
            }
        }
    }

    #[test]
    fn a_new_hand_over_reconsiders_the_source_and_bands_without_changing_the_started_mask() {
        use crate::model::{Coupling, TrigType, WhenKind, BWS, BW_AUTO};
        use crate::ui::requests::Field;
        for (mask, source, shape) in window::layouts() {
            let out = HwShared::default();
            let mut s = remote_holds::running(&out, mask, source, 200e-6, 10_000);
            let other = (source + 1) % 4;
            let band = BWS.iter().position(|b| b.1 == 250).unwrap();
            let mut requested = s.ui.m.clone();
            requested.ch[other].on = true;
            requested.ch[other].bw = band;
            requested.ch[other].coupling = Coupling::Ac;
            requested.ch[source].coupling = Coupling::Dc50;
            requested.trig_src = other;
            requested.trig_type = TrigType::Pulse;
            requested.trig_when = WhenKind::Out;
            s.ui.requests.edit(
                &requested,
                [
                    Field::Enabled(other),
                    Field::Band(other),
                    Field::Coupling(other),
                    Field::Coupling(source),
                    Field::Source,
                    Field::Trigger,
                    Field::Condition,
                ],
            );
            for next in [mask, mask | (1 << other), mask] {
                let start = Mutex::new(Some(Start {
                    channel: shape.trigger(),
                    mask: next,
                    scale_nv: ff::SCALE_NV,
                    offset_nv: 0,
                    level_nv: 0,
                    horizontal: ff::FIRST_HORIZONTAL,
                }));
                super::super::test_own_hold(next, source);
                assert!(seed(&start, &mut s.ui.m));
                s.ui.requests.seed(&mut s.ui.m);
                s.ui.step(0.02);
                let acquired = next & (1 << other) != 0;
                let m = &s.ui.m;
                assert_eq!(m.ch.each_ref().map(|k| k.on), std::array::from_fn(|i| next & (1 << i) != 0));
                assert_eq!(m.trig_src, if acquired { other } else { source });
                assert_eq!((m.trig_type, m.trig_when), (TrigType::Pulse, WhenKind::Gt));
                assert_eq!(m.ch[other].bw, if acquired { BW_AUTO } else { band });
                assert_eq!(m.ch[other].coupling, Coupling::Ac);
                let r = s.ui.requested();
                assert_eq!((r.trig_src, r.trig_when, r.ch[other].bw), (other, WhenKind::Out, band));
                assert!(r.ch[other].on);
                assert_eq!((m.ch[source].coupling, r.ch[source].coupling), (Coupling::Dc, Coupling::Dc));
                assert!(!crate::store::setup_text(&r).contains("Dc50"));
                assert!(lock(&out).want.as_ref().unwrap().chans.iter().all(|k| !k.fifty));
            }
        }
    }

    #[test]
    fn no_input_keeps_a_termination_request_through_the_hand_over() {
        use crate::model::Coupling;
        for (mask, source, shape) in window::layouts() {
            let start = Mutex::new(Some(Start {
                channel: shape.trigger(),
                mask,
                scale_nv: ff::SCALE_NV,
                offset_nv: 0,
                level_nv: 0,
                horizontal: ff::FIRST_HORIZONTAL,
            }));
            let mut m = Model::default();
            for k in &mut m.ch {
                k.coupling = Coupling::Dc50;
            }
            assert!(seed(&start, &mut m));
            assert_eq!(m.trig_src, source);
            assert!(m.ch.iter().all(|k| k.coupling == Coupling::Dc));
            assert!(!seed(&start, &mut m));
            for k in &mut m.ch {
                k.coupling = Coupling::Dc50;
            }
            let held = super::super::own_target_shape(&mut m, [None; 4], shape);
            assert!(held.contains(&"50 Ohm"));
            assert!(m.ch.iter().all(|k| k.coupling == Coupling::Dc));
        }
    }

    #[test]
    fn single_channel_seed_and_frame_agree() {
        let v = ff::view(&ff::FIRST_HORIZONTAL).unwrap();
        for ch in 0..4 {
            let channel = ff::SingleChannel::from_index(ch).unwrap();
            let start = Mutex::new(Some(Start {
                channel,
                mask: 1 << ch,
                scale_nv: ff::SCALE_NV,
                offset_nv: 0,
                level_nv: 0,
                horizontal: ff::FIRST_HORIZONTAL,
            }));
            let mut model = Model::default();
            assert!(seed(&start, &mut model));
            assert_eq!(model.trig_src, ch);
            assert!(model.ch.iter().enumerate().all(|(i, c)| c.on == (i == ch)));
            let mut f = empty_frame(&v);
            let direct = ff::Conversion::direct(ff::AcquisitionShape::Single(channel), v, |_| (own().settings, 1.0));
            store_channel(&mut f, &direct, channel, &[0, u16::MAX]).unwrap();
            for i in 0..4 {
                assert_eq!(!f.ch[i].is_empty(), i == ch);
                assert_eq!(f.range[i].is_some(), i == ch);
            }
        }
    }
    use crate::board::Shared;
    use oos_hal::mho::adc_start;
    use oos_hal::mho::bus::Bus;

    /// A board for the loop: logs every access; makes `ready` frames readable after `gate_after` looks at the gate;
    /// answers the stream with frames whose codes rise from 32768 (or `short` bytes fewer); `then` changes what the
    /// screen asks at the given look.
    #[derive(Default)]
    struct Board {
        log: Vec<(char, u32, u32)>,
        snapshot: [u32; 8],
        next_snapshot: Option<[u32; 8]>,
        counter_lock: Option<HwShared>,
        base: u32,
        looks: usize,
        gate_after: usize,
        ready: u32,
        never: bool,
        short: usize,
        now: u64,
        reads: Vec<usize>,
        afe: Vec<(usize, u8, u16)>,
        gears: Vec<u8>,
        pair: bool,
        mask: Option<u32>,
        force_releases: bool,
        counted_gate: bool,
        running: bool,
        after_read: Option<Box<dyn FnOnce()>>,
        during_bar_read: Option<Box<dyn FnOnce()>>,
        after_gear: Option<Box<dyn FnOnce()>>,
        on_stop: Option<Box<dyn FnOnce()>>,
        on_arm: Option<Box<dyn FnOnce()>>,
        on_poll: Option<Box<dyn FnOnce()>>,
        invalid_clock: bool,
        fail_gear: bool,
        fail_dma: bool,
        /// the first reads that answer every sample at code 12000 (a level far below the trigger) instead of the ramp
        flat_reads: usize,
        /// the first lane's code at each frame index, instead of the ramp
        wave: Option<fn(u16) -> u16>,
    }

    impl Board {
        fn input_mask(&self) -> u32 {
            self.mask.unwrap_or(if self.pair { PAIR_MASK } else { FIXTURE_MASK })
        }
    }

    impl Bus for Board {
        fn wr(&mut self, off: u32, v: u32) {
            if let Some(out) = &self.counter_lock {
                if (0x2210..=0x2218).contains(&off) {
                    assert!(out.try_lock().is_err(), "unserialized counter write {off:x}");
                }
            }
            self.log.push(('w', off, v));
            if off == 0x4004 {
                self.running = v & ff::SCU_RUN != 0;
                let hook = if self.running { &mut self.on_arm } else { &mut self.on_stop };
                if let Some(run) = hook.take() {
                    run();
                }
            }
            if off == 0x4014 {
                self.base = v;
                self.looks = 0;
            }
            if self.force_releases && off == ff::trig::MODE && v & ff::trig::FORCE != 0 {
                self.never = false;
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            if let Some(out) = &self.counter_lock {
                if (0x221c..=0x2240).contains(&off) {
                    assert!(out.try_lock().is_err(), "unserialized counter read {off:x}");
                }
            }
            if let Some(pause) = self.during_bar_read.take() {
                pause();
            }
            if off == 0x2238 {
                if let Some(next) = self.next_snapshot.take() {
                    return std::mem::replace(&mut self.snapshot, next)[7];
                }
            }
            self.log.push(('r', off, 0));
            if off == 0x4014 && self.running {
                if let Some(run) = self.on_poll.take() {
                    run();
                }
            }
            match off {
                0x3004 if !self.invalid_clock => 1 << 16 | 1,
                0x221c..=0x2238 => self.snapshot[((off - 0x221c) / 4) as usize],
                0x4034 => 1 << 13,
                0x4080 => {
                    self.looks += 1;
                    if !self.never && (!self.counted_gate || self.running) && self.looks > self.gate_after {
                        1 << 30
                    } else {
                        0
                    }
                }
                0x4010 => self.base + self.ready.max(1) - 1,
                0x4014 => self.base,
                _ => 0,
            }
        }
    }

    impl adc_start::Io for Board {
        fn sleep_us(&mut self, us: u64) {
            self.log.push(('s', us as u32, 0));
            self.now += us;
        }
        fn now_us(&mut self) -> u64 {
            self.now += 1;
            self.now
        }
    }

    impl ff::SimulatedIo for Board {}

    impl ff::Io for Board {
        fn afe_write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
            screen_afe(self.input_mask(), chip, reg)?;
            self.afe.push((chip, reg, value));
            self.log.push(('a', reg as u32, value as u32));
            Ok(())
        }
        fn gear(&mut self, chip: usize, code: u8) -> Result<(), String> {
            assert_ne!(self.input_mask() & (1 << chip), 0);
            self.gears.push(code);
            self.log.push(('g', code as u32, 0));
            if let Some(after) = self.after_gear.take() {
                after();
            }
            if self.fail_gear {
                return Err("simulated gear failure".into());
            }
            Ok(())
        }
        fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String> {
            if let Some(out) = &self.counter_lock {
                assert!(out.try_lock().is_ok(), "shared lock held across DMA");
            }
            self.reads.push(bytes);
            self.log.push(('c', bytes as u32, 0));
            if self.fail_dma {
                return Err("simulated transfer failure".into());
            }
            if let Some(after) = self.after_read.take() {
                after();
            }
            let flat = self.reads.len() <= self.flat_reads;
            let mut frame = vec![0u8; 16];
            for i in 0..10_000u16 {
                let code = if flat { 12000 } else { self.wave.map_or(32768 + i % 7500, |wave| wave(i)) };
                frame.extend(code.to_le_bytes());
                if self.pair {
                    frame.extend((32768 - i % 5000).to_le_bytes());
                }
            }
            let mut out: Vec<u8> = frame.iter().copied().cycle().take(bytes).collect();
            out.truncate(bytes - self.short.min(bytes));
            Ok(out)
        }
    }

    pub(super) fn blocked_read(out: &HwShared, bar: bool, pause: Box<dyn FnOnce()>) {
        let mut io = Board { counter_lock: Some(out.clone()), ..Board::default() };
        if bar {
            let _guard = lock(out);
            io.during_bar_read = Some(pause);
            io.rd(0x221c);
        } else {
            io.after_read = Some(pause);
            ff::Io::c2h(&mut io, 20_016).unwrap();
        }
    }

    /// The screen's request once it holds the start's setting (`seed`): CH4 alone at the start's 50 mV/div, offset
    /// and level 0, 200 us/div and 10k points.
    fn want(auto: bool, single: bool) -> super::super::Want {
        super::super::Want {
            chans: vec![super::super::Chan {
                ch: 4,
                counter_level: None,
                scale: 0.05,
                probe: 1.0,
                vertical: oos_hal::mho::vertical::Vertical { offset: 0.0, ac: false, bw_mhz: 0 },
                gnd: false,
                fifty: false,
            }],
            tdiv: 200e-6,
            trig: super::super::Trig {
                ch: 4,
                level: 0.0,
                slope: Slope::Rising,
                filter: ff::EdgeFilter::default(),
                pulse: None,
            },
            peak: false,
            processing: ff::Processing::Normal,
            average_clear: 0,
            depth: Some((5e6, 10_000)),
            la: None,
            auto,
            single,
            single_armed: single,
            holdoff: 0.0,
            delay: 0.0,
            own_seeded: true,
            high_rate: true,
        }
    }

    /// `want` with CH4 at `offset` and the trigger at `level` (volts).
    fn want_at(auto: bool, offset: f64, level: f64) -> super::super::Want {
        let mut w = want(auto, false);
        w.chans[0].vertical.offset = offset;
        w.trig.level = level;
        w
    }

    fn shared(w: super::super::Want) -> HwShared {
        let out: HwShared = std::sync::Arc::new(std::sync::Mutex::new(Shared::default()));
        lock(&out).want = Some(w);
        out
    }

    /// The input gain of the calibration records at `scale_nv`: 1 from 66 mV/div, 2 from 275 mV/div, 3 from 2.8 V/div.
    fn input_at(scale_nv: i64) -> i32 {
        match scale_nv {
            ..66_000_000 => 0,
            66_000_000..275_000_000 => 1,
            275_000_000..2_800_000_000 => 2,
            _ => 3,
        }
    }

    /// A synthetic calibration of CH4 (model 17): every record of banks 0 and 3 with its grid key, the calibration
    /// records' input gain (VGA 1 for input 0, else 2), gain 1 and zero 32768; the coefficients 2^-14 V a count for
    /// input 0, 2^-11 for 1, 2^-10 for 2, 2^-8 for 3; zero and bandwidth blocks of counters. Nothing of a unit.
    fn book() -> ff::Book {
        book_for(FIXTURE_CHANNEL)
    }

    fn book_for(channel: usize) -> ff::Book {
        book_with_input(channel, |_, key| input_at(key))
    }

    fn book_with_input(channel: usize, selector: impl Fn(usize, i64) -> i32) -> ff::Book {
        let [v, l, z, b, a] = payloads(channel, selector);
        ff::channel_book(&v, &l, &z, &b, &a, 17, channel).unwrap()
    }

    fn payloads(channel: usize, selector: impl Fn(usize, i64) -> i32) -> [Vec<u8>; 5] {
        use oos_hal::mho::calfiles;
        let f = |n: &str| calfiles::FILES.iter().find(|x| x.name == n).unwrap().payload;
        let mut v = vec![0u8; f("cal_vertical.hex")];
        for bank in [0, 3] {
            for (slot, key) in oos_hal::dho::afe::scale_ladder().iter().enumerate() {
                let o = calfiles::vertical_offset(bank, channel, slot).unwrap();
                let input = selector(bank, *key);
                let g = [input, if input == 0 { 1 } else { 2 }, 1, 1, 0, 3, 0];
                v[o..o + 8].copy_from_slice(&key.to_le_bytes());
                for (k, x) in g.iter().enumerate() {
                    v[o + 8 + 4 * k..o + 12 + 4 * k].copy_from_slice(&x.to_le_bytes());
                }
                v[o + 40..o + 48].copy_from_slice(&1.0f64.to_le_bytes());
                v[o + 48..o + 52].copy_from_slice(&32_768i32.to_le_bytes());
            }
        }
        let mut l = vec![0u8; f("cal_lsb.hex")];
        for (k, c) in [1.0 / 16_384.0f64, 1.0 / 2048.0, 1.0 / 1024.0, 1.0 / 256.0].iter().enumerate() {
            let at = 32 * channel + 8 * k;
            l[at..at + 8].copy_from_slice(&c.to_le_bytes());
        }
        let z: Vec<u8> = (0..f("cal_afe_zero.hex") / 4).flat_map(|i| (i as u32).to_le_bytes()).collect();
        let b: Vec<u8> = (0..f("cal_afe_bandwidth.hex") / 4).flat_map(|i| (i as u32).to_le_bytes()).collect();
        [v, l, z, b, vec![0u8; f("cal_adc.hex")]]
    }

    fn fresh_session() -> ff::Session {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "oos-mho-own-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let path = dir.join("board.lock");
        let lock = oos_hal::mho::lock::take(&path, "own test").unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        let mut session = ff::Session::new(lock);
        session.require_power_cleanup().unwrap();
        session
    }

    fn fixture_session(mut scope: ff::Scope) -> ff::Session {
        let ch = scope.channel().index() as u32;
        scope.s4008 = (scope.s4008 & !0xf) | scope.mask();
        scope.s1004 |= ff::spu::TRIGGER_PEAK_RISING;
        scope.s201c = ff::trig::source(2 * ch, 0, 2 * ch + 1, 1) | ff::trig::EDGE_PATTERN;
        scope.s2034 &= !ff::trig::EVENT;
        scope.s205c &= !(ff::trig::FORCE | ff::trig::PROCESSING_BYPASS | ff::trig::TRIGGER_MODE);
        scope.s208c = ff::trig::iir(0, ch, ff::trig::IIR_COEFFICIENT);
        scope.fpga.adjust &= !adc_start::OFFSET_BYPASS;
        let mut session = fresh_session();
        session.accept_handover(scope, &ff::FIRST_HORIZONTAL).unwrap();
        session
    }

    fn stop_reference(mut scope: ff::Scope, io: &mut Board) -> ff::Scope {
        // The very first stop store clears RUN regardless of its prior level.
        scope.fpga.s4004 &= !ff::SCU_RUN;
        let mut session = fixture_session(scope);
        session.request_stop(io).unwrap();
        let after = session.snapshot();
        ff::Scope {
            fpga: adc_start::Fpga { s1000: after.fpga.s1000, s4004: after.fpga.s4004, ..scope.fpga },
            s4080: after.s4080,
            ..scope
        }
    }

    fn use_pair(o: &mut Own) {
        let scope = o.scope();
        let mut next =
            ff::Scope { shape: ff::AcquisitionShape::from_mask(9, ff::AnalogChannel::Ch1).unwrap(), ..scope };
        next.fpga.s105c = ff::coarse_gain_word(1);
        o.session = fixture_session(next);
        o.primary = ff::AnalogChannel::Ch1;
    }

    fn own() -> Own {
        let scope =
            ff::Scope { shape: ff::AcquisitionShape::Single(ff::AnalogChannel::Ch4), s226c: 1, ..ff::Scope::default() };
        let book = book();
        let mut afe = [0u16; 0x40];
        afe[7] = 0xc440;
        afe[0x2e] = 0x1ecb;
        Own {
            counter: super::counter::Counter::default(),
            session: fixture_session(scope),
            view: ff::view(&ff::FIRST_HORIZONTAL).unwrap(),
            settings: ff::Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: ff::FIRST },
            cal: book.cal(&ff::FIRST).unwrap(),
            book,
            afe: ff::AfeShadow::new(ff::AnalogChannel::Ch4, afe),
            probe: 1.0,
            primary: ff::AnalogChannel::Ch4,
            stray: Err("1 GSa/s requires this input's Stray calibration state".into()),
            others: [None, None, None, None],
            refused: None,
            bank: 0,
            seq: 0,
            single_done: None,
            waiting: false,
            average_clear: 0,
            counted_consumed: None,
            bench_average: average_single::Bench::Off,
            average_unit: average_single::Unit::default(),
            unit_limits: oos_hal::model::Limits::standard(),
        }
    }

    /// What the screen asks of CH4 at the first target's vertical setting with `offset_nv` and `level_nv`.
    fn wanted(offset_nv: i64, level_nv: i64) -> Wanted {
        Wanted {
            high_rate: true,
            pulse: None,
            processing: ff::Processing::Normal,
            slope: Slope::Rising,
            filter: ff::EdgeFilter::default(),
            scale_nv: Some(ff::SCALE_NV),
            offset_nv,
            level_nv,
            coupling: Some(ff::Coupling::Dc),
            band: Some(ff::Band::Full),
            probe: 1.0f64.to_bits(),
            timebase_fs: Some(ff::TIMEBASE_FS),
            depth: Some(ff::DEPTH),
            delay_fs: 0,
        }
    }

    fn ok() -> Result<(), String> {
        Ok(())
    }

    fn writes(b: &Board, off: u32) -> Vec<u32> {
        b.log.iter().filter(|x| x.0 == 'w' && x.1 == off).map(|x| x.2).collect()
    }

    #[test]
    fn four_wire_slots_keep_their_own_voltage_settings_and_skip_an_inactive_input() {
        let mut o = own();
        let shape = ff::AcquisitionShape::from_mask(0b1101, ff::AnalogChannel::Ch1).unwrap();
        let mut scope = ff::Scope { shape, ..o.scope() };
        scope.s4008 = shape.mask();
        scope.s201c = 0x00aa_4100;
        scope.s208c = 0x8000;
        o.session = fixture_session(scope);
        o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
        o.settings.offset_nv = -10_000_000;
        for ch in [2, 3] {
            let channel = ff::AnalogChannel::from_index(ch).unwrap();
            let mut s = o.settings;
            s.vertical.scale_nv *= 1 + ch as i64;
            s.offset_nv *= -(1 + ch as i64);
            let book = book_for(ch);
            let cal = book.cal(&ff::FIRST).unwrap();
            o.others[ch] = Some(Other {
                settings: s,
                book,
                cal,
                afe: ff::AfeShadow::new(channel, *o.afe.words()),
                probe: ch as f64,
            });
        }
        let wire = ff::Frame { prefix: [0; 16], codes: vec![32768, 0, 32769, 32770, 32768, 0, 32769, 32770] };
        let frame = o.screen_frame(&wire).unwrap();
        assert!(frame.ch[1].is_empty());
        for (c, code) in [(0, 32768), (2, 32769), (3, 32770)] {
            let (s, probe) = o.channel_state(c);
            let volts =
                ff::volts(&[code], ff::ground(s.offset_nv, s.vertical.scale_nv), ff::increment(s.vertical.scale_nv))[0];
            assert_eq!(frame.ch[c].as_slice(), [volts * probe as f32; 2]);
        }
    }

    #[test]
    fn pair_updates_one_vertical_then_switches_comparator_without_swapping_samples() {
        let mut o = own();
        let first = book_for(0);
        o.others[3] = Some(Other { settings: o.settings, cal: o.cal.clone(), book: o.book, afe: o.afe, probe: 1.0 });
        o.afe = ff::AfeShadow::new(ff::AnalogChannel::Ch1, *o.afe.words());
        o.cal = first.cal(&ff::FIRST).unwrap();
        o.book = first;
        use_pair(&mut o);
        o.view = ff::view_for(&ff::FIRST_HORIZONTAL, true).unwrap();
        let mut w = want_at(true, 0.0, 0.0);
        w.chans.insert(0, super::super::Chan { ch: 1, ..w.chans[0].clone() });
        w.trig.ch = 1;
        let out = shared(w);
        let mut io = Board { pair: true, ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
        let first = lock(&out).frame.clone();
        assert_eq!((first.ch[0].len(), first.ch[3].len(), first.pre), (10_000, 10_000, 5000));
        assert!(first.ch[0][100] > 0.0 && first.ch[3][100] < 0.0);
        assert!(first.ch[1].is_empty() && first.ch[2].is_empty());
        assert_eq!(io.reads, [40_016]);
        assert_eq!(lock(&out).queue.len(), 1);
        {
            let mut g = lock(&out);
            let w = g.want.as_mut().unwrap();
            w.chans[0].scale = 0.1;
            w.chans[0].vertical.offset = -0.02;
            w.chans[0].vertical.bw_mhz = 20;
            w.chans[0].vertical.ac = true;
            w.trig.filter = ff::EdgeFilter { coupling: ff::EdgeCoupling::Ac, noise_reject: true };
        }
        let at = io.log.len();
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
        let stop =
            io.log[at..].iter().position(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN == 0).unwrap();
        let change = io.log[at..].iter().position(|x| x.0 == 'a').unwrap();
        assert!(stop < change);
        assert_eq!(writes(&io, ff::trig::IIR).last(), Some(&0x8003));
        assert!(!io.afe.is_empty() && io.afe.iter().all(|a| a.0 == 0));
        assert_eq!(o.scope().s1004 & ff::spu::FILTER_FLAGS, 0x0030_0000);
        let second = lock(&out).frame.clone();
        assert_ne!(second.ch[0], first.ch[0]);
        assert_eq!(second.ch[3], first.ch[3]);
        {
            let mut g = lock(&out);
            let w = g.want.as_mut().unwrap();
            w.trig.ch = 4;
            w.tdiv = 2e-6;
        }
        let at = io.log.len();
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
        let switch = &io.log[at..];
        let stop = switch.iter().position(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN == 0).unwrap();
        let delays = switch.iter().position(|&e| e == ('w', 0x1080, 0x00f0_00f0)).unwrap();
        let arm = switch.iter().position(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0).unwrap();
        assert!(stop < delays && delays < arm);
        assert_eq!(
            switch.iter().filter(|&&(op, r, _)| op == 'w' && r == 0x1128).count(),
            3,
            "apply fine delays once, at the new rate"
        );
        assert_eq!(writes(&io, ff::spu::RATE).last(), Some(&0x8004));
        assert_eq!(writes(&io, ff::trig::IIR).last(), Some(&0x800f), "same coupling, a different source");
        assert_eq!(writes(&io, ff::trig::LEVEL_A[3]).last().unwrap() & 0xffff, 0x8000);
        assert_eq!(writes(&io, 0x2004).last().unwrap() & 0xffff, 0x8000, "CH1's dormant comparator is centred");
        assert_eq!(o.scope().mask(), PAIR_MASK);
        assert_eq!(lock(&out).frame.ch, second.ch);
        lock(&out).want.as_mut().unwrap().chans[1].fifty = true;
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Held);
        assert!(lock(&out).status.contains("50 Ohm"));
        assert_eq!(io.reads.len(), 3);
    }

    #[test]
    fn average_uses_bank_zero_and_clears_only_at_state_boundaries() {
        let mut w = want_at(true, 0.0, 0.0);
        w.processing = ff::Processing::Average(16);
        let out = shared(w);
        let mut b = Board { gate_after: 2, ready: 1, ..Default::default() };
        let mut o = own();
        for _ in 0..2 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            assert!(lock(&out).frame.hw_avg);
        }
        assert_eq!(writes(&b, 0x4014), [0; 4]);
        assert_eq!(writes(&b, 0x10b0), [15]);
        assert_eq!(writes(&b, 0x10b4), [1, 0], "no explicit clear between RUN records");
        lock(&out).want.as_mut().unwrap().processing = ff::Processing::Average(64);
        o.pass(&mut b, &out, &mut ok).unwrap();
        assert_eq!(writes(&b, 0x10b0), [15, 63]);
        assert_eq!(writes(&b, 0x10b4), [1, 0, 1, 0], "count change restarts Average");
        {
            let mut out = lock(&out);
            let w = out.want.as_mut().unwrap();
            (w.single, w.single_armed) = (true, true);
            w.auto = false;
        }
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.reads, [20_016; 4], "SINGLE reads the first accepted frame, not 64 output frames");
        assert_eq!(writes(&b, 0x10b4), [1, 0, 1, 0, 1, 0, 1, 0], "clear before and after SINGLE");
        assert!(o.status().contains("contributor count not reported"));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        lock(&out).stamp += 1;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "a new arm need not observe STOP");
        lock(&out).want.as_mut().unwrap().processing = ff::Processing::Average(128);
        assert_eq!(
            o.pass(&mut b, &out, &mut ok).unwrap(),
            Pass::Published(1),
            "a changed count replaces the old receipt"
        );
        lock(&out).want.as_mut().unwrap().average_clear += 1;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "Clear replaces the old receipt");
    }

    fn counted_fixture(count: u32) -> (Own, HwShared, Board) {
        let mut w = want_at(false, 0.0, 0.0);
        (w.single, w.single_armed) = (true, true);
        w.processing = ff::Processing::Average(count);
        let out = shared(w);
        let mut o = own();
        o.bench_average = average_single::Bench::Synthetic;
        (o, out, Board { counted_gate: true, ready: 1, ..Default::default() })
    }

    #[test]
    fn counted_single_publishes_only_the_last_exact_read() {
        let (mut o, out, mut b) = counted_fixture(2);
        let mut progress = Vec::new();
        let mut watch = || {
            let mut g = lock(&out);
            assert!(g.queue.is_empty());
            if let Some((_, count, _)) = g.mho_raw.average_progress {
                progress.push(count);
                g.force = true; // a FORCE after the claim is not taken
            }
            Ok(())
        };
        assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap(), Pass::Published(1));
        assert!(progress.contains(&0) && progress.contains(&1));
        assert_eq!(b.reads, [20_016; 2]);
        assert_eq!(writes(&b, 0x4014), [0; 4]);
        assert_eq!(writes(&b, 0x10b4), [1, 0, 1, 0]);
        assert_eq!(writes(&b, 0x10b0), [1]);
        let reads: Vec<_> = b.log.iter().enumerate().filter(|(_, e)| e.0 == 'c').map(|(i, _)| i).collect();
        let gap = &b.log[reads[0] + 1..reads[1]];
        assert!(!gap.iter().any(|&(op, reg, _)| op == 'w' && matches!(reg, 0x10b0 | 0x10b4)));
        assert!(b.log.iter().all(|&(op, reg, v)| op != 'w' || reg != ff::trig::MODE || v & ff::trig::FORCE == 0));
        assert_eq!(lock(&out).queue.len(), 1);
        assert_eq!(lock(&out).frame.own_average, Some((2, 0, Some(2))));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    }

    #[test]
    fn counted_single_revalidates_the_generation_after_the_read() {
        for action in 0..6 {
            let (mut o, out, mut b) = counted_fixture(2);
            let change = out.clone();
            b.after_read = Some(Box::new(move || {
                let mut g = lock(&change);
                match action {
                    0 => g.hold = true,
                    1 => g.want = None,
                    2 => g.want.as_mut().unwrap().average_clear += 1,
                    3 => g.want.as_mut().unwrap().trig.level += 0.01,
                    4 => g.stamp += 1,
                    _ => g.mho_raw.revision += 2, // An observed setting or STOP round trip.
                }
            }));
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm);
            assert_eq!(b.reads, [20_016]);
            assert_eq!(writes(&b, 0x10b4), [1, 0, 1, 0]);
            assert_eq!(lock(&out).mho_raw.average_abort, Some(0));
            assert!(lock(&out).queue.is_empty());
            let (_, restored, _) = counted_fixture(2);
            {
                let mut g = lock(&out);
                g.hold = false;
                g.want = lock(&restored).want.take();
            }
            if action != 4 {
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
                lock(&out).stamp += 1;
            }
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            assert_eq!(b.reads.len(), 3);
            assert_eq!(lock(&out).frame.stamp, 1);
        }
    }

    #[test]
    fn counted_single_never_retries_stale_gate_or_uncertain_read() {
        for (stale, short, expected_reads) in [(true, 0, 0), (false, 2, 1)] {
            let (mut o, out, mut b) = counted_fixture(2);
            b.counted_gate = !stale;
            b.short = short;
            assert!(o.pass(&mut b, &out, &mut ok).is_err());
            assert!(lock(&out).queue.is_empty());
            assert!(lock(&out).mho_raw.average_progress.is_none());
            assert_eq!(b.reads.len(), expected_reads);
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            assert_eq!(b.reads.len(), expected_reads);
            if stale {
                assert!(!writes(&b, 0x4004).iter().any(|&w| w & ff::SCU_RUN != 0));
            }
        }
    }

    #[test]
    fn counted_single_watchdog_discards_progress_while_waiting() {
        let (mut o, out, mut b) = counted_fixture(16);
        let mut watch = || {
            if lock(&out).mho_raw.average_progress.is_some_and(|(_, k, _)| k > 0) {
                Err("watchdog".into())
            } else {
                Ok(())
            }
        };
        assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap_err(), "watchdog");
        assert_eq!(b.reads, [20_016]);
        let g = lock(&out);
        assert!(g.queue.is_empty() && g.mho_raw.average_progress.is_none());
    }

    #[test]
    fn counted_single_observes_stop_before_the_first_publication() {
        let (mut o, out, mut b) = counted_fixture(2);
        lock(&out).mho_raw.average_stop = Some(0);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm);
        assert!(b.log.is_empty());
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        lock(&out).stamp += 1;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    }

    #[test]
    fn counted_single_cannot_claim_a_withdrawn_admission() {
        let (mut o, out, mut b) = counted_fixture(2);
        let old = asked(&out, o.scope(), o.primary).unwrap();
        let admission = o.admit_average_single(old, Sweep::Normal).unwrap().unwrap();
        lock(&out).want = None;
        assert_eq!(o.counted_single(&mut b, &out, &mut ok, old, admission).unwrap(), Some(Pass::Rearm));
        assert!(b.log.is_empty());
        assert!(lock(&out).mho_raw.average_generation.is_none());
    }

    #[test]
    fn counted_single_does_not_claim_software_zone_triggers() {
        let (mut o, out, mut b) = counted_fixture(2);
        lock(&out).mho_raw.average_software_trigger = true;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.reads, [20_016]);
        assert_eq!(lock(&out).frame.own_average, Some((2, 0, None)));
    }

    #[test]
    fn slope_changes_before_arm_and_only_once() {
        let mut w = want_at(true, 0.0, 0.0);
        w.trig.slope = Slope::Either;
        let out = shared(w);
        let mut b = Board { ready: 1, ..Default::default() };
        let mut o = own();
        o.pass(&mut b, &out, &mut ok).unwrap();
        assert!(matches!(o.session.trigger(), ff::Trigger::Edge { slope: Slope::Either, .. }));
        let mode = b.log.iter().position(|x| *x == ('w', 0x205c, 1)).unwrap();
        let arm = b.log.iter().position(|x| x.0 == 'w' && x.1 == 0x4014).unwrap();
        assert!(mode < arm);
        let n = b.log.len();
        o.pass(&mut b, &out, &mut ok).unwrap();
        assert!(!b.log[n..].iter().any(|x| x.1 == 0x205c));
        let before = asked(&out, o.scope(), o.primary).unwrap();
        lock(&out).want.as_mut().unwrap().trig.slope = Slope::Falling;
        assert!(o.changed(asked(&out, o.scope(), o.primary), &before));
    }

    #[test]
    fn pulse_load_and_edge_restore_follow_the_final_stop() {
        use ff::{Pulse, PulsePolarity, PulseWhen, Trigger};
        let mut w = want_at(false, 0.02, 0.0);
        w.trig.filter.coupling = ff::EdgeCoupling::Ac;
        w.trig.slope = Slope::Either;
        let out = shared(w);
        let mut b = Board { ready: 1, ..Default::default() };
        let mut o = own();
        o.pass(&mut b, &out, &mut ok).unwrap();
        let old_b = o.scope().s2034;
        let old_mux = o.scope().s205c;
        assert_eq!(writes(&b, ff::trig::IIR).last(), Some(&0x800f));
        let last_stop = |log: &[(char, u32, u32)]| {
            log.iter().rposition(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN == 0).unwrap()
        };
        let first_run = |log: &[(char, u32, u32)]| {
            log.iter().position(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0).unwrap()
        };
        for (polarity, expected_route, high) in
            [(PulsePolarity::Positive, 0x00120747, false), (PulsePolarity::Negative, 0x001a4606, true)]
        {
            let pulse = Pulse::new(polarity, PulseWhen::Within, (450_000_000_000, 550_000_000_000)).unwrap();
            let mut g = lock(&out);
            let w = g.want.as_mut().unwrap();
            w.trig.pulse = Some(Ok(pulse));
            w.trig.filter.coupling = ff::EdgeCoupling::Dc;
            drop(g);
            b.log.clear();
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            let head = &b.log[..first_run(&b.log)];
            let config = &head[last_stop(head) + 1..];
            assert!(config.contains(&('w', ff::trig::IIR, 0x800c)));
            assert!(config.contains(&('w', ff::trig::ENGINE_A, 0x0200_0000 | expected_route)));
            assert!(config.contains(&('w', ff::trig::ENGINE_A_TIMES[0], 450000)));
            assert!(config.contains(&('w', ff::trig::ENGINE_A_TIMES[1], 550000)));
            assert!(config.iter().any(|&(op, r, v)| op == 'w' && r == 0x1004 && (v & (1 << 14) != 0) == high));
            assert!(config.iter().all(|&(op, r, _)| op != 'w' || !(0x2034..=0x2058).contains(&r)));
            assert_eq!(o.scope().s2034, old_b);
            assert_eq!(o.scope().s205c & !0x101f, old_mux & !0x101f);
            o.idle(&mut b);
            b.log.clear();
            let trigger = Trigger::Pulse { pulse, noise_reject: false };
            for _ in 0..2 {
                o.session.configured().unwrap().set_trigger(&mut b, trigger, (&o.settings, 1.0));
            }
            assert!(b.log.is_empty(), "a repeated settings request writes nothing");
        }
        let mut g = lock(&out);
        let w = g.want.as_mut().unwrap();
        w.trig.pulse = None;
        w.trig.filter.coupling = ff::EdgeCoupling::Ac;
        w.trig.slope = Slope::Rising;
        drop(g);
        b.log.clear();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let head = &b.log[..first_run(&b.log)];
        let config = &head[last_stop(head) + 1..];
        let level_a = ff::trig::LEVEL_A[o.scope().channel().index()];
        assert!(config.iter().any(|&(op, r, v)| op == 'w' && r == level_a && v & 0xffff == 0x8000));
        assert!(config.contains(&('w', ff::trig::IIR, 0x800f)));
        for r in ff::trig::ENGINE_A_TIMES.into_iter().chain(ff::trig::ENGINE_B_TIMES) {
            assert!(config.contains(&('w', r, 0)));
        }
        assert!(config.contains(&('w', ff::trig::HOLDOFF_LOW, 2)));
        assert_eq!(o.scope().s2034 & !ff::trig::EVENT, old_b & !ff::trig::EVENT);
    }

    #[test]
    fn pulse_switches_through_all_active_comparators_without_changing_the_capture_mask() {
        use ff::{AnalogChannel, Pulse, PulsePolarity, PulseWhen};
        const POSITIVE: [u32; 4] = [0x00120141, 0x00120343, 0x00120545, 0x00120747];
        const NEGATIVE: [u32; 4] = [0x001a4000, 0x001a4202, 0x001a4404, 0x001a4606];
        for mask in 1u32..=15 {
            let primary = AnalogChannel::from_index(mask.trailing_zeros() as usize).unwrap();
            let shape = ff::AcquisitionShape::from_mask(mask, primary).unwrap();
            let mut o = own();
            o.session = fixture_session(ff::Scope { shape, ..o.scope() });
            o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
            o.primary = primary;
            let mut io = Board { mask: Some(mask), ready: 1, ..Default::default() };
            let mut w = want_at(false, 0.02, 0.0);
            w.trig.filter.noise_reject = true;
            w.chans = shape
                .active()
                .map(|(_, ch)| {
                    let i = ch.index();
                    let book = book_for(i);
                    let cal = book.cal(&ff::FIRST).unwrap();
                    let afe = ff::AfeShadow::new(ch, *o.afe.words());
                    if ch == primary {
                        (o.book, o.cal, o.afe) = (book, cal, afe);
                    } else {
                        o.others[i] = Some(Other { settings: o.settings, cal, book, afe, probe: 1.0 });
                    }
                    super::super::Chan { ch: i + 1, scale: if i % 2 == 0 { 0.05 } else { 0.1 }, ..w.chans[0].clone() }
                })
                .collect();
            let out = shared(w);
            let mut previous = None::<AnalogChannel>;
            for (_, ch) in shape.active().chain(std::iter::once((0, primary))) {
                let i = ch.index();
                for (polarity, route) in
                    [(PulsePolarity::Positive, POSITIVE[i]), (PulsePolarity::Negative, NEGATIVE[i])]
                {
                    let pulse = Pulse::new(polarity, PulseWhen::Greater, (400_000_000_000, 550_000_000_000)).unwrap();
                    let mut g = lock(&out);
                    let w = g.want.as_mut().unwrap();
                    w.trig.ch = i + 1;
                    w.trig.pulse = Some(Ok(pulse));
                    drop(g);
                    io.log.clear();
                    assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
                    let run =
                        io.log.iter().position(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0).unwrap();
                    let stop = io.log[..run]
                        .iter()
                        .rposition(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN == 0)
                        .unwrap();
                    let active = ff::trig::LEVEL_A[i];
                    assert!(io.log[stop + 1..run].iter().any(|&(op, r, _)| op == 'w' && r == active));
                    if let Some(old) = previous.filter(|&old| old != ch) {
                        assert!(io.log[..stop]
                            .iter()
                            .any(|&(op, r, _)| op == 'w' && r == ff::trig::LEVEL_A[old.index()]));
                    }
                    assert_eq!(writes(&io, ff::trig::ENGINE_A).last(), Some(&route));
                    assert_eq!(o.scope().mask(), mask);
                    assert_eq!(io.reads.last(), Some(&(16 + 2 * o.view.points as usize * shape.lanes() as usize)));
                    previous = Some(ch);
                }
                lock(&out).want.as_mut().unwrap().trig.pulse = None;
                io.log.clear();
                assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
                assert_eq!(writes(&io, ff::trig::IIR).last(), Some(&(0x8000 | (i as u32) << 2)));
                assert_eq!(writes(&io, ff::trig::ENGINE_A_TIMES[0]), [0]);
            }
        }
    }

    // Break it catches: a capture of another size or bank, the banks not alternating, the read before the gate, a
    // frame of another channel, volts off by the scale, the trigger point or the sample interval off, a sweep write
    // with the sweep unchanged.
    #[test]
    fn one_pass_captures_reads_and_hands_the_frames_over() {
        let out = shared(want(true, false));
        let mut b = Board { gate_after: 2, ready: 3, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(3));
        assert_eq!(writes(&b, 0x226c), Vec::<u32>::new(), "the sweep as handed over");
        assert_eq!(b.reads, [3 * 20_016]);
        let c = b.log.iter().position(|x| x.0 == 'c').unwrap();
        let gate = b.log.iter().rposition(|x| x.0 == 'r' && x.1 == 0x4080).unwrap();
        assert!(gate < c);
        assert_eq!(writes(&b, 0x4018)[..2], [8, 2], "9 frames armed, 3 played back");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(3));
        let bases = writes(&b, 0x4014);
        assert_eq!(bases, [0, 0, 30_720, 30_720], "the second capture in bank 1");
        let g = lock(&out);
        assert_eq!((g.decoded, g.frame.seq), (6, 6));
        let f = &g.frame;
        assert!(f.ch[..3].iter().all(Vec::is_empty));
        assert_eq!((f.ch[3].len(), f.pre, f.dt), (10_000, 5000, 2e-7));
        assert_eq!(f.ch[3][0], 0.0);
        assert!((f.ch[3][7499] - 0.05 * 7499.0 / 7500.0).abs() < 1e-6, "{}", f.ch[3][7499]);
        let (lo, hi) = f.range[3].unwrap();
        assert!((lo + 0.218_453).abs() < 1e-4 && (hi - 0.218_447).abs() < 1e-4, "{} {}", lo, hi);
        assert!(f.basic[3].valid);
    }

    // Break it catches: the screen's offset or level not on the board before the next capture, written with another
    // code or words than the start composes for them, in another order (the DAC in its bracket, then the pairs), again
    // when unchanged, a level change writing the DAC, the volts not following the offset.
    #[test]
    fn the_screens_offset_and_level_go_to_the_board_before_the_next_capture() {
        let out = shared(want_at(true, -0.15, 0.15));
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let s =
            ff::Settings { offset_nv: -150_000_000, level_nv: 150_000_000, sweep: Sweep::Auto, vertical: ff::FIRST };
        let (a, bb) = ff::levels(&s, 1.0);
        let dac = ff::OffsetDac::of(&o.cal).code(s.offset_nv);
        assert_eq!(dac, 32_768 + 2457, "0.15 V over 2^-14 V a count, truncated");
        let first: Vec<(char, u32, u32)> = b.log[..5].to_vec();
        assert_eq!(
            first,
            [('w', 0x1000, 0x100), ('a', 0x28, dac as u32), ('w', 0x1000, 0), ('w', 0x20c0, a), ('w', 0x20c4, bb)]
        );
        let arm = b.log.iter().position(|x| x.0 == 'w' && x.1 == 0x4014).unwrap();
        assert!(arm > 5, "applied before the capture");
        assert_eq!(b.afe, [(FIXTURE_CHANNEL, 0x28, dac)]);
        // the volts with the new ground: the first code 32768 is 0.15 V above the ground 32768 - 22500
        let f = lock(&out).frame.clone();
        assert!((f.ch[3][0] - 0.15).abs() < 1e-6, "{}", f.ch[3][0]);
        assert!(lock(&out).status.contains("offset -150 mV") && lock(&out).status.contains("CH4 at 150 mV"));
        // unchanged: nothing written again
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert!(!b.log[n..].iter().any(|x| x.0 == 'a' || x.1 == 0x20c0 || x.1 == 0x1000 && x.2 == 0x100));
        // the level alone, after the stop of the last read's playback: its two pairs, no DAC
        lock(&out).want = Some(want_at(true, -0.15, 0.1));
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let (a, bb) = ff::levels(&ff::Settings { level_nv: 100_000_000, ..s }, 1.0);
        let at = n + b.log[n..].iter().position(|x| x.1 == 0x20c0).unwrap();
        assert_eq!(b.log[at..at + 2], [('w', 0x20c0, a), ('w', 0x20c4, bb)]);
        let stop = &b.log[n..at];
        let last = stop.iter().rev().find(|x| x.0 == 'w').map(|x| x.1);
        assert!(stop.iter().any(|x| x.1 == 0x4080) && last == Some(0x4004), "stopped first");
        assert!(!b.log[n..].iter().any(|x| x.0 == 'a'));
        assert_eq!(b.afe.len(), 1);
    }

    // Break it catches: the screen's values taken before it holds the start's (the board moved to the screen's
    // default for a pass), a setting outside the limits written, its refusal not said or said at every pass, the
    // last good setting lost, a front-end write the screen does not make let through.
    #[test]
    fn the_screen_is_followed_only_within_the_limits_and_once_it_holds_the_starts_setting() {
        let mut early = want_at(true, -0.15, 0.15);
        early.own_seeded = false;
        let out = shared(early);
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "not seeded: nothing armed");
        assert!(b.afe.is_empty() && writes(&b, 0x20c0).is_empty(), "not seeded: the start's setting stays");
        assert!(b.reads.is_empty() && lock(&out).queue.is_empty());
        lock(&out).want = Some(want_at(true, 1.5, 0.0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        let writes_before = b.log.len();
        assert!(b.afe.is_empty() && writes(&b, 0x20c0).is_empty());
        assert!(lock(&out).status.contains("not applied: the offset is beyond ±1000 mV"), "{}", lock(&out).status);
        lock(&out).status.clear();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert!(lock(&out).status.is_empty(), "said once");
        lock(&out).want = Some(want_at(true, 0.0, 0.3));
        lock(&out).want.as_mut().unwrap().auto = false;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert_eq!(b.log.len(), writes_before, "a refused vertical setting cannot apply a valid sweep change");
        assert!(lock(&out).status.contains("not applied: the trigger level is outside -225 to 225 mV"));
        assert_eq!((o.settings.offset_nv, o.settings.level_nv), (0, 0), "the last good setting");
        // back at the setting on the board: the refusal no longer said; a NORMAL capture's waiting note said again
        // after the status line of a change
        assert!(o.follow(&mut b, &out, wanted(0, 0)).is_ok());
        assert!(!lock(&out).status.contains("not applied"), "{}", lock(&out).status);
        o.waiting = true;
        o.follow(&mut b, &out, wanted(0, 100_000_000)).unwrap();
        assert!(!o.waiting && lock(&out).status == o.status());
        assert!(screen_afe(FIXTURE_MASK, FIXTURE_CHANNEL, 0x28).is_ok());
        assert!(
            screen_afe(FIXTURE_MASK, FIXTURE_CHANNEL, 0x2e).is_ok()
                && screen_afe(FIXTURE_MASK, FIXTURE_CHANNEL, 7).is_ok()
        );
        assert!(screen_afe(FIXTURE_MASK, FIXTURE_CHANNEL, 0x08).unwrap_err().contains("register 0x08 of CH4"));
        assert!(screen_afe(FIXTURE_MASK, 0, 0x28).unwrap_err().contains("of CH1"));
        // the screen starts from the start's setting, once
        let h = ff::Horizontal { timebase_fs: 2_000_000_000, depth: 1000, delay_fs: -4_000_000_000 };
        let start = Mutex::new(Some(Start {
            channel: ff::SingleChannel::Ch4,
            mask: 8,
            scale_nv: ff::SCALE_NV,
            offset_nv: -150_000_000,
            level_nv: 150_000_000,
            horizontal: h,
        }));
        let mut m = Model { slope: crate::model::Slope::Either, ..Model::default() };
        m.ch[3].probe = 1.0;
        assert!(seed(&start, &mut m));
        assert_eq!(m.slope, crate::model::Slope::Rise);
        assert_eq!((m.ch[3].offset, m.trig_level), (-0.15, 0.15));
        assert_eq!(crate::model::tscales()[m.tscale], 2e-6, "the start's time base");
        assert_eq!((crate::model::mdepths()[m.mdepth].1, m.delay), (1000, -4e-6), "the start's depth and position");
        assert_eq!(m.ch[3].connector_scale(), 0.05);
        assert_eq!(
            (super::super::screen_nv(m.ch[3].offset as f64), super::super::screen_nv(m.trig_level as f64)),
            (-150_000_000, 150_000_000)
        );
        m.trig_level = 0.0;
        m.slope = crate::model::Slope::Fall;
        assert!(!seed(&start, &mut m) && m.trig_level == 0.0);
        assert_eq!(m.slope, crate::model::Slope::Fall);
    }

    #[test]
    fn held_quiesces_playback_once_without_changing_the_accepted_frame() {
        for pair in [false, true] {
            for refusal in ["invalid", "holdoff", "missing", "no channel", "before seeding"] {
                let mut o = own();
                let mut w = want_at(true, 0.0, 0.0);
                if pair {
                    let first = book_for(0);
                    o.others[3] =
                        Some(Other { settings: o.settings, cal: o.cal.clone(), book: o.book, afe: o.afe, probe: 1.0 });
                    o.afe = ff::AfeShadow::new(ff::AnalogChannel::Ch1, *o.afe.words());
                    o.cal = first.cal(&ff::FIRST).unwrap();
                    o.book = first;
                    use_pair(&mut o);
                    o.view = ff::view_for(&ff::FIRST_HORIZONTAL, true).unwrap();
                    w.chans.insert(0, super::super::Chan { ch: 1, ..w.chans[0].clone() });
                    w.trig.ch = 1;
                }
                let out = shared(w.clone());
                let mut io = Board { pair, ready: 1, ..Default::default() };
                assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
                assert!(o.session.has_capture_or_playback() && o.scope().fpga.s4004 & ff::SCU_RUN != 0);
                let before =
                    (o.settings, o.view, o.session.trigger(), o.bank, o.seq, o.others[3].as_ref().map(|o| o.settings));
                let mut stop = Board::default();
                let stopped = stop_reference(o.scope(), &mut stop);
                w.auto = false;
                match refusal {
                    "invalid" => w.chans.last_mut().unwrap().vertical.offset = 2.0,
                    "holdoff" => w.holdoff = 2.0,
                    "no channel" => {
                        w.chans.pop();
                    }
                    "before seeding" => w.own_seeded = false,
                    _ => {}
                }
                lock(&out).want = (refusal != "missing").then_some(w);
                io.log.clear();
                let reads = io.reads.clone();
                for _ in 0..2 {
                    assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Held, "{pair} {refusal}");
                    assert!(!o.session.has_capture_or_playback() && o.scope().fpga.s4004 & ff::SCU_RUN == 0);
                    assert_eq!(o.scope(), stopped);
                    assert_eq!(io.log, stop.log, "only one stop for {pair} {refusal}");
                    assert_eq!(io.reads, reads, "no DMA read");
                    assert_eq!(
                        (
                            o.settings,
                            o.view,
                            o.session.trigger(),
                            o.bank,
                            o.seq,
                            o.others[3].as_ref().map(|o| o.settings)
                        ),
                        before
                    );
                    assert_eq!(lock(&out).frame.seq, before.4);
                }
            }
        }
    }

    /// `want_at` with CH4 at `scale` V/div, the probe ratio `probe`, the coupling (dc, ac, gnd or 50) and the bandwidth
    /// limit `bw_mhz`.
    fn want_ch4(scale: f64, probe: f64, offset: f64, level: f64, coupling: &str, bw_mhz: u32) -> super::super::Want {
        let mut w = want_at(true, offset, level);
        let c = &mut w.chans[0];
        (c.scale, c.probe, c.vertical.bw_mhz) = (scale, probe, bw_mhz);
        (c.vertical.ac, c.gnd, c.fifty) = (coupling == "ac", coupling == "gnd", coupling == "50");
        w
    }

    /// `want_at` (AUTO, offset and level 0) at the time base `tdiv` s/div, the depth `depth` (None: Auto) and the
    /// position `delay` s, as the screen's binary32 values give them.
    fn want_h(tdiv: f32, depth: Option<u32>, delay: f32) -> super::super::Want {
        let mut w = want_at(true, 0.0, 0.0);
        (w.tdiv, w.depth, w.delay) = (tdiv as f64, depth.map(|d| (0.0, d)), delay as f64);
        w
    }

    #[test]
    fn interleave_warning_tracks_the_applied_rate_and_a_bad_stream_is_refused() {
        use oos_hal::mho::calfiles::StrayTable;
        let mut o = own();
        let mut b = Board::default();
        let out = shared(want_h(1e-6, Some(10_000), 0.0));
        let high = Wanted { timebase_fs: Some(1_000_000_000), depth: Some(10_000), ..wanted(0, 0) };
        let low = Wanted { timebase_fs: Some(2_000_000_000), band: Some(ff::Band::Limit20), ..high };
        // a refused stream: the 1 GSa/s setting taken at 500 MSa/s, the fault in the status
        o.stray = Err("1 GSa/s refused: payload CRC bad".into());
        o.follow(&mut b, &out, high).unwrap();
        assert_eq!((o.view.h.timebase_fs, o.view.rate), (1_000_000_000, ff::RATE_MAX));
        let status = lock(&out).status.clone();
        assert!(status.contains("; 1 GSa/s not applied (1 GSa/s refused: payload CRC bad): 500 MSa/s"), "{status}");
        assert!(!o.interleave_uncorrected());

        let dir = std::env::temp_dir().join(format!("oos-mho-ui-stray-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        o.stray = StrayTable::read(o.primary, &dir);
        assert!(!o.interleave_uncorrected(), "the 500 MSa/s view is still applied");
        o.follow(&mut b, &out, high).unwrap();
        assert!(o.interleave_uncorrected());
        o.follow(&mut b, &out, low).unwrap();
        assert!(!o.interleave_uncorrected());
        assert_eq!(writes(&b, 0x1574).last(), Some(&0x11));

        valid_stray(&mut o);
        o.follow(&mut b, &out, high).unwrap();
        assert_eq!(o.view.rate, ff::SINGLE_HIGH_RATE);
        assert!(!o.interleave_uncorrected(), "a valid stream is not the no-file path");
        std::fs::remove_dir(dir).unwrap();
    }

    /// A valid Stray stream for `o`'s input: 1 GSa/s admitted.
    fn valid_stray(o: &mut Own) {
        let stream = oos_hal::dho::calfile::build(&[0; 3648], (2026, 12, 6, 12, 0, 0));
        o.stray = oos_hal::mho::calfiles::StrayTable::from_stream(o.primary, &stream).map_err(|e| e.to_string());
    }

    // Break it catches: the screen's time base, depth or position not on the board before the next capture, written
    // otherwise than `Scope::horizontal` writes it (the depth, pre and post points, the rate), a capture of the old
    // view's frames, size or bank, the trigger point of the frames not the new view's, the position not in whole
    // samples (the binary32 value's error rewriting the board at every pass), a setting not covered applied or its
    // refusal not said, the status not naming it.
    #[test]
    fn the_screens_time_base_depth_and_position_go_to_the_board() {
        let out = shared(want_h(2e-6, Some(1000), -4e-6));
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        o.bank = 1;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let h = ff::Horizontal { timebase_fs: 2_000_000_000, depth: 1000, delay_fs: -4_000_000_000 };
        let v = ff::view(&h).unwrap();
        assert_eq!(o.view, v);
        assert_eq!((writes(&b, 0x10e4), writes(&b, 0x4050), writes(&b, 0x4054)), (vec![1000], vec![700], vec![300]));
        assert_eq!(writes(&b, 0x10d8), [5], "50 MSa/s");
        let arm = b.log.iter().position(|x| x.0 == 'w' && x.1 == 0x4014).unwrap();
        let last_config = b.log.iter().rposition(|x| x.0 == 'w' && x.1 == 0x10e4).unwrap();
        assert!(last_config < arm, "applied before the capture");
        assert_eq!(writes(&b, 0x4014)[0], 0, "bank 0 after the change");
        assert_eq!(writes(&b, 0x4018)[0], v.run_frames - 1, "the new view's frames");
        assert_eq!(b.reads, [ff::frame_bytes(1000, 1)]);
        let f = lock(&out).frame.clone();
        assert_eq!((f.ch[3].len(), f.pre, f.dt), (1000, 700, 2e-8));
        assert!(lock(&out).status.contains("2 us/div, 1k points, position -4 us"), "{}", lock(&out).status);
        // a position within half a sample of the board's: nothing written again
        lock(&out).want = Some(want_h(2e-6, Some(1000), -4.009e-6));
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert!(!b.log[n..].iter().any(|x| x.1 == 0x10e4 || x.1 == 0x4050), "the same whole samples");
        // the depth alone, 1M at 200 µs/div
        lock(&out).want = Some(want_h(200e-6, Some(1_000_000), 0.0));
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(
            b.log[n..].iter().filter(|x| x.0 == 'w' && x.1 == 0x10e4).map(|x| x.2).collect::<Vec<_>>(),
            [1_000_000]
        );
        assert_eq!(b.reads.last(), Some(&ff::frame_bytes(1_000_000, 1)));
        // 50 µs/div with 10k: the frame is the record's middle half, the record's depth behind it
        lock(&out).want = Some(want_h(50e-6, Some(10_000), 0.0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let f = lock(&out).frame.clone();
        assert_eq!((f.ch[3].len(), f.pre, f.acq), (5000, 2500, (10e6, 10_000)));
        lock(&out).want = Some(want_h(200e-6, Some(1_000_000), 0.0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        // Not covered: stop the previous playback once, then refuse without changing the board's setting.
        for (w, why) in [
            (want_h(50e-9, Some(1000), 0.0), "a capture's frames do not fit one read"),
            (want_h(50e-3, Some(10_000), 0.0), "the record and AUTO's timeout take longer"),
            (want_h(200e-6, Some(5_000_000), 0.0), "the depth 5M points is not covered"),
            (want_h(3e-6, Some(10_000), 0.0), "the time base is not a step of the 1-2-5 grid"),
            (want_h(200e-6, Some(1_000_000), 1e-3), "the trigger point inside the record"),
        ] {
            lock(&out).want = Some(w);
            let n = b.log.len();
            let mut stop = Board::default();
            if o.session.has_capture_or_playback() {
                stop_reference(o.scope(), &mut stop);
            }
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            assert_eq!(b.log[n..], stop.log, "{}", why);
            assert!(lock(&out).status.contains(why), "{}: {}", why, lock(&out).status);
            assert_eq!(o.view.h, ff::Horizontal { timebase_fs: 200_000_000_000, depth: 1_000_000, delay_fs: 0 });
        }
        // the 1 GSa/s setting with the Stray file refused: taken at 500 MSa/s, and said
        for (w, depth) in [(want_h(1e-6, Some(10_000), 0.0), 10_000), (want_h(100e-6, None, 0.0), 500_000)] {
            lock(&out).want = Some(w);
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            assert_eq!((o.view.rate, o.view.depth), (ff::RATE_MAX, depth));
            assert!(lock(&out).status.contains("1 GSa/s not applied ("), "{}", lock(&out).status);
        }
    }

    // Break it catches: a sweep or horizontal change written before the stop sequence of the last read's playback, a
    // waiting capture stopped and armed anew for a position within the same sample, one not stopped for another sample.
    #[test]
    fn changes_wait_for_the_stop_and_a_sub_sample_position_keeps_the_capture() {
        for h in [None, Some(want_h(2e-6, Some(1000), 0.0))] {
            let mut w = h.clone().unwrap_or_else(|| want_h(200e-6, Some(10_000), 0.0));
            let out = shared(want_h(200e-6, Some(10_000), 0.0));
            let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
            let mut o = own();
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            w.auto = false;
            lock(&out).want = Some(w);
            let n = b.log.len();
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            let at = |off: u32| n + b.log[n..].iter().position(|x| x.0 == 'w' && x.1 == off).unwrap();
            let stop_end = n + b.log[n..at(0x226c)].iter().rposition(|x| x.0 == 'w' && x.1 == 0x4004).unwrap();
            assert!(b.log[n..stop_end].iter().any(|x| x.1 == 0x4080), "the stop sequence before the sweep");
            assert!(stop_end < at(0x226c) && at(0x226c) < at(0x4014), "{:?}", h.is_some());
        }
        // NORMAL waiting at 2 µs/div with 1k: -4.009 µs is the board's -4 µs; -4.02 µs is the next sample
        for (to, rearm) in [(-4.009e-6f32, false), (-4.02e-6, true)] {
            let mut first = want_h(2e-6, Some(1000), -4e-6);
            first.auto = false;
            let out = shared(first.clone());
            let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
            let mut o = own();
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            let mut then = first;
            then.delay = to as f64;
            b.gate_after = 3;
            let mut looks = 0;
            let o2 = std::sync::Arc::clone(&out);
            let mut io = Watch { b: &mut b, at: 1, out: o2, looks: &mut looks, swap: Some(then) };
            let p = o.pass(&mut io, &out, &mut ok).unwrap();
            assert_eq!(p == Pass::Rearm, rearm, "{}", to);
        }
    }

    // Break it catches: another scale from the screen not on the board before the next capture (no range application,
    // no gear code of its input gain, the triplet written with the scale alone, the old DAC record), the frames in the
    // old scale's volts, the shadows not following (a second change composed from the start's words), the status not
    // naming the scale.
    #[test]
    fn the_screens_scale_goes_to_the_board_with_its_record() {
        let out = shared(want_ch4(0.1, 1.0, 0.0, 0.0, "dc", 0));
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.gears, [4], "input gain 1 at 100 mV/div: gear 4");
        assert!(b
            .afe
            .iter()
            .all(|x| x.0 == FIXTURE_CHANNEL && x.1 != 0x2e || x.2 & 0x06ff == o.afe.words()[0x2e] & 0x06ff));
        assert!(
            b.afe.iter().any(|x| x.1 == 0x20) && b.afe.iter().any(|x| x.1 == 0x26),
            "input 1's fields and zero group"
        );
        let to = o.book.cal(&ff::Vertical { scale_nv: 100_000_000, ..ff::FIRST }).unwrap();
        assert_eq!(b.afe.last(), Some(&(FIXTURE_CHANNEL, 0x28, ff::OffsetDac::of(&to).code(0))));
        assert_eq!((o.settings.vertical.scale_nv, o.cal.selection().slot), (100_000_000, to.selection().slot));
        assert_eq!(o.afe.words()[0x28], ff::OffsetDac::of(&to).code(0));
        let arm = b.log.iter().position(|x| x.0 == 'w' && x.1 == 0x4014).unwrap();
        let last_afe = b.log.iter().rposition(|x| x.0 == 'a').unwrap();
        assert!(last_afe < arm, "applied before the capture");
        let f = lock(&out).frame.clone();
        assert!((f.ch[3][7499] - 0.1 * 7499.0 / 7500.0).abs() < 1e-6, "{}", f.ch[3][7499]);
        assert!(lock(&out).status.contains("CH4, 1 MOhm, DC, 100 mV/div, offset 0 mV"), "{}", lock(&out).status);
        // 2 V/div: input gain 2, gear 0, the offset within ±20 V
        lock(&out).want = Some(want_ch4(2.0, 1.0, -15.0, 15.0, "dc", 0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.gears, [4, 0]);
        assert_eq!(o.settings.offset_nv, -15_000_000_000);
        assert!(lock(&out).status.contains("2 V/div, offset -15000 mV"), "{}", lock(&out).status);
    }

    // Break it catches: a setting the start does not cover (50 Ohm, another bandwidth limit, a scale off the grid, an
    // offset beyond the scale's limit) applied, its refusal not said; AC not register 7's bit; GND not the waveform
    // gain 0; the 20 MHz limit without its triplet and flags; the probe ratio not in the frames' volts or the level.
    #[test]
    fn the_coupling_bandwidth_and_probe_follow_the_screen_within_what_is_covered() {
        let out = shared(want_ch4(0.05, 1.0, 0.0, 0.0, "50", 0));
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert!(b.log.is_empty() && lock(&out).status.contains("not applied: 50 Ohm"), "{}", lock(&out).status);
        for (w, why) in [
            (want_ch4(0.05, 1.0, 0.0, 0.0, "dc", 100), "only 20 MHz"),
            (want_ch4(0.0505, 1.0, 0.0, 0.0, "dc", 0), "not one of the 1 MOhm grid"),
            (want_ch4(0.065, 1.0, -1.5, 1.5, "dc", 0), "beyond ±1000 mV at 65 mV/div"),
        ] {
            lock(&out).want = Some(w);
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            assert!(b.log.is_empty() && lock(&out).status.contains(why), "{}: {}", why, lock(&out).status);
        }
        lock(&out).want = Some(want_ch4(0.05, 1.0, 0.0, 0.0, "ac", 0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.afe, [(FIXTURE_CHANNEL, 7, 0x4440)], "AC: register 7 bit 15 cleared, alone");
        lock(&out).want = Some(want_ch4(0.05, 1.0, 0.0, 0.0, "gnd", 0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.afe.len(), 1, "GND: nothing on the front end");
        assert_eq!(writes(&b, 0x14c8), [0], "the waveform gain 0");
        lock(&out).want = Some(want_ch4(0.05, 1.0, 0.0, 0.0, "dc", 20));
        let n = b.afe.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!((b.afe[n].1, b.afe[n].2 & 0x06ff), (0x2e, 0x0005), "the 20 MHz limit's triplet first");
        assert!(writes(&b, 0x1004).last().is_some_and(|v| v & 0x00f0_0000 == 0x00f0_0000));
        assert!(b.afe.iter().any(|x| x.1 == 7 && x.2 & 0x8000 != 0), "DC again");
        assert_eq!(writes(&b, 0x14c8).last(), Some(&0x400), "the gain back from GND (gain 1)");
        // probe 10: the level at the tip over the probe at the input, the frames times the probe
        lock(&out).want = Some(want_ch4(0.05, 10.0, 0.0, 1.5, "dc", 20));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(o.settings.level_nv, 150_000_000);
        let f = lock(&out).frame.clone();
        assert!((f.ch[3][7499] - 10.0 * 0.05 * 7499.0 / 7500.0).abs() < 1e-5, "{}", f.ch[3][7499]);
        assert!(lock(&out).status.contains("20 MHz limit"), "{}", lock(&out).status);
    }

    // Break it catches: two gear lines high between two valid codes, a line set that keeps its level, a line left out
    // when the level is not known.
    #[test]
    fn the_gear_lines_pass_through_code_0() {
        use ff::Gear::{Released, A, B, C};
        let steps = |from, to: ff::Gear| to.steps(from).collect::<Vec<_>>();
        assert_eq!(steps(Some(C), A), [(2, false), (0, true)]);
        assert_eq!(steps(Some(A), C), [(0, false), (2, true)]);
        assert_eq!(steps(Some(Released), C), [(2, true)]);
        assert_eq!(steps(Some(C), C), []);
        let request = |now: Option<ff::Gear>, to| steps(None, now.unwrap_or(to));
        assert_eq!(request(Some(C), A), [(0, false), (1, false), (2, true)], "at the start's code, low lines first");
        assert_eq!(request(None, A), [(1, false), (2, false), (0, true)]);
        for from in [Released, A, B, C] {
            for to in [Released, A, B, C] {
                let mut now = from.code();
                for (k, level) in to.steps(Some(from)) {
                    now = if level { now | 1 << k } else { now & !(1 << k) };
                    assert!(now.count_ones() <= 1, "{from:?} to {to:?}: {now}");
                }
                assert_eq!(now, to.code());
            }
        }
    }

    // Break it catches: a hand-over taken whose calibration files no longer give the start's offset DAC inputs or gain,
    // or whose record is above the unit's memory limit, CH4's front-end shadows taken from another chip or register.
    #[test]
    fn the_hand_over_is_taken_only_with_the_starts_calibration() {
        let book = book();
        let cal = book.cal(&ff::FIRST).unwrap();
        let mut afe = [[0u16; 26]; 4];
        afe[FIXTURE_CHANNEL] = std::array::from_fn(|i| 0x100 + i as u16);
        let state = handover::State {
            boot: String::new(),
            serial: 1,
            hw_code: 3,
            fpga_version: 0x2026_0110,
            model: "MHO984".into(),
            selector: 17,
            cal: Vec::new(),
            settings: ff::Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: ff::FIRST },
            horizontal: ff::FIRST_HORIZONTAL,
            gain: ff::wpu(cal.record.gain).effective,
            dac: ff::OffsetDac::of(&cal),
            extra_cal: [None; 4],
            scope: ff::Scope {
                fpga: adc_start::Fpga { s105c: ff::coarse_gain_word(1), ..Default::default() },
                shape: ff::AcquisitionShape::Single(ff::AnalogChannel::Ch4),
                ..ff::Scope::default()
            },
            adc: adc_start::Shadows {
                logical: [[0; 0x80]; adc_start::UNITS],
                written: [[None; 0x80]; adc_start::UNITS],
            },
            afe,
            gear: [None, None, None, Some(ff::Gear::Released)],
            taken: None,
        };
        let no_others = || [None, None, None, None];
        let standard = oos_hal::model::Limits::standard();
        let prepared = Own::check_handover(&state, &book, no_others(), &standard).unwrap();
        let o = Own::new(&state, book.clone(), prepared, fixture_session(state.scope));
        let words = o.afe.words();
        assert_eq!((words[6], words[7], words[0x20], words[0x37]), (0x100, 0x101, 0x102, 0x100 + 25));
        let mut other = state.clone();
        other.dac.zero += 1;
        assert!(Own::check_handover(&other, &book, no_others(), &standard)
            .err()
            .unwrap()
            .contains("do not give the start's"));
        let mut other = state.clone();
        other.gain *= 1.5;
        assert!(Own::check_handover(&other, &book, no_others(), &standard).is_err());
        let mut other = state.clone();
        other.scope.fpga.s105c = ff::coarse_gain_word(2);
        assert!(
            Own::check_handover(&other, &book, no_others(), &standard).is_err(),
            "the same effective gain at another ADC gain code"
        );
        let mut low = standard.clone();
        low.max_mem = [1000; 3];
        let refused = Own::check_handover(&state, &book, no_others(), &low).err().unwrap();
        assert!(refused.contains("10k points per channel is above this unit's memory limit of 1k"), "{refused}");
        bind_the_identity(&state);
    }

    // Break it catches: the screen taking a hand-over of another model, of the effective instead of the model's
    // selector, of an input the unit lacks, or on a unit whose model is only forced or an unconfirmed model label.
    fn bind_the_identity(state: &handover::State) {
        use oos_hal::model::{lookup, Platform, Source};
        let unit = |name: &str, unit: &[&str]| {
            let mut p = Platform {
                caps: lookup(name).unwrap(),
                source: Source::Vendor,
                vendor_model: Some(name.into()),
                unit: unit.iter().map(|s| s.to_string()).collect(),
                ..Platform::default()
            };
            oos_hal::target::settle(&mut p);
            p
        };
        assert_eq!(bind_identity(&unit("MHO984", &[]), state), Ok(()));
        let refused = |p: &Platform, s: &handover::State, why: &str| {
            let e = bind_identity(p, s).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        };
        refused(&unit("MHO954", &[]), state, "of an MHO984, this unit is an MHO954");
        refused(&unit("MHO984", &["channels = 2"]), state, "CH4 is not an input");
        refused(&unit("MHO982", &[]), state, "unconfirmed model label");
        let effective = handover::State { selector: 14, ..state.clone() };
        refused(&unit("MHO984", &[]), &effective, "selector 14 is not the MHO984's 17");
        let forced = Platform { vendor_model: None, source: Source::Forced, ..unit("MHO984", &[]) };
        refused(&forced, state, "not read from the unit's vendor.bin");
        let overridden = Platform { requested: vec!["MHO954".into()], ..unit("MHO984", &[]) };
        refused(&overridden, state, "override MHO954");
    }

    // Break it catches: STOP arming or writing anything, the STOP's final request left unanswered, a SINGLE taking
    // more than one frame or arming again before the screen stops, SINGLE in AUTO.
    #[test]
    fn stop_arms_nothing_and_single_takes_one_frame_in_normal() {
        let out = shared(want(true, false));
        {
            let mut g = lock(&out);
            g.hold = true;
            g.final_req = 4;
        }
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert!(b.log.is_empty() && lock(&out).final_ack == 4);
        let out = shared(want(false, true));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let w: Vec<(u32, u32)> = b.log[..3].iter().map(|x| (x.1, x.2)).collect();
        assert_eq!(w, [(0x226c, 0), (0x2274, 0x1312d0), (0x2270, 0x2faf080)], "NORMAL first, then the sweep timers");
        assert_eq!((writes(&b, 0x4014), writes(&b, 0x4018)), (vec![0, 0], vec![0, 0]), "one frame from frame 0");
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert_eq!(b.log.len(), n, "nothing armed until the screen stops");
        lock(&out).hold = true;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert!(lock(&out).want.is_none(), "STOP empties what the screen asked");
        lock(&out).hold = false;
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "released, nothing published yet");
        assert_eq!(b.log.len(), n, "nothing armed on the settings from before STOP");
        lock(&out).want = Some(want(false, true));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "the next SINGLE");
        assert_eq!(writes(&b, 0x226c), [0], "the sweep written once");
    }

    // Break it catches: an obsolete Single kept pending forever after the screen moves on before accepting it.
    #[test]
    fn a_single_the_screen_moved_on_from_is_armed_again() {
        let out = shared(want(false, true));
        lock(&out).stamp = 7;
        let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(lock(&out).frame.stamp, 7);
        lock(&out).stamp = 8;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "armed again for the new stamp");
        assert_eq!(lock(&out).frame.stamp, 8);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "the Single of the new stamp taken");
        assert_eq!(b.reads.len(), 2);
    }

    // Break it catches: a NORMAL capture given up by a time limit, a STOP pressed while it waits not ending the capture
    // with the stop sequence, the waiting not said.
    #[test]
    fn a_normal_capture_waits_until_the_screen_stops_it() {
        let out = shared(want(false, false));
        let mut b = Board { never: true, ..Default::default() };
        let mut o = own();
        let o2 = std::sync::Arc::clone(&out);
        // the screen presses STOP after 400 looks (4 s of 10 ms waits)
        let mut looks = 0;
        let mut io = Watch { b: &mut b, at: 400, out: o2, looks: &mut looks, swap: None };
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Rearm);
        assert!(lock(&out).status.contains("waiting for the trigger"));
        let stops = b.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x4080).count();
        assert!(stops >= 6, "the capture's stop and the stop after it: {}", stops);
        assert!(b.reads.is_empty());
    }

    #[test]
    fn slope_only_change_stops_an_armed_capture_before_rearming() {
        let w = want_at(false, 0.0, 0.0);
        let out = shared(w.clone());
        let mut next = w;
        next.trig.slope = Slope::Falling;
        let mut b = Board { never: true, ..Default::default() };
        let mut o = own();
        let mut looks = 0;
        let mut io = Watch { b: &mut b, at: 1, out: out.clone(), looks: &mut looks, swap: Some(next) };
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Rearm);
        assert!(!o.session.has_capture_or_playback() && b.reads.is_empty());
        assert!(matches!(o.session.trigger(), ff::Trigger::Edge { slope: Slope::Rising, .. }));
        assert!(writes(&b, 0x205c).is_empty());
        let arm = b.log.iter().position(|x| x.0 == 'w' && x.1 == 0x4004 && x.2 & 1 != 0).unwrap();
        let mut stopped = Board::default();
        stop_reference(o.scope(), &mut stopped);
        assert!(b.log[arm + 1..].ends_with(&stopped.log), "full stop after arm");
        let n = b.log.len();
        b.never = false;
        b.ready = 1;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let writes = &b.log[n..];
        assert_eq!(writes[0].0, 'w');
        assert_eq!(writes[0].1, 0x1004, "slope only after the completed stop");
        let mode = writes.iter().rposition(|x| x.0 == 'w' && x.1 == 0x205c).unwrap();
        let arm = writes.iter().position(|x| x.0 == 'w' && x.1 == 0x4004 && x.2 & 1 != 0).unwrap();
        assert!(mode < arm);
        assert!(matches!(o.session.trigger(), ff::Trigger::Edge { slope: Slope::Falling, .. }));
    }

    #[test]
    fn filter_change_stops_an_armed_capture_before_writing_levels() {
        let w = want_at(false, 0.02, 0.0);
        let out = shared(w.clone());
        let mut next = w;
        next.trig.filter = ff::EdgeFilter { coupling: ff::EdgeCoupling::Ac, noise_reject: true };
        // The AC comparator still accepts a zero crossing with the waveform offset beyond 4.5 divisions.
        next.chans[0].vertical.offset = 0.3;
        let mut b = Board { never: true, ..Default::default() };
        let mut o = own();
        let mut looks = 0;
        let mut io = Watch { b: &mut b, at: 1, out: out.clone(), looks: &mut looks, swap: Some(next) };
        assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Rearm);
        assert!(!o.session.has_capture_or_playback() && writes(&b, ff::trig::IIR).is_empty());
        b.never = false;
        b.ready = 1;
        let at = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let events = &b.log[at..];
        let iir = events.iter().position(|&e| e == ('w', ff::trig::IIR, 0x800f)).unwrap();
        let a = events
            .iter()
            .position(|&(op, r, w)| op == 'w' && r == ff::trig::LEVEL_A[3] && w & 0xffff == 0x8000)
            .unwrap();
        let arm = events.iter().position(|&(op, r, w)| op == 'w' && r == 0x4004 && w & ff::SCU_RUN != 0).unwrap();
        assert!(iir < a && a < arm);
        assert_eq!(o.settings.offset_nv, 300_000_000);
    }

    #[test]
    fn holdoff_changes_before_arm_and_refuses_an_over_budget_wait() {
        let mut w = want_at(false, 0.0, 0.0);
        w.holdoff = 0.0015;
        let out = shared(w);
        let mut b = Board { ready: 1, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let low = b.log.iter().position(|&e| e == ('w', 0x2084, 375_000)).unwrap();
        let arm = b.log.iter().position(|&(op, r, w)| op == 'w' && r == 0x4004 && w & ff::SCU_RUN != 0).unwrap();
        assert!(low < arm);
        assert_eq!(writes(&b, 0x2274), [1_250_000], "the 5 ms floor exceeds the requested holdoff");
        let old = asked(&out, o.scope(), o.primary).unwrap();
        lock(&out).want.as_mut().unwrap().holdoff = 1.0;
        assert!(o.changed(asked(&out, o.scope(), o.primary), &old));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert!(lock(&out).status.contains("990 ms maximum"));
        assert_eq!(writes(&b, 0x2084), [375_000], "refusal leaves the previous holdoff in place");

        for auto in [false, true] {
            let mut w = want_at(auto, 0.0, 0.0);
            w.holdoff = f64::from(super::super::Holdoff::new(5.0).unwrap().effective());
            let mut b = Board { ready: 1, ..Default::default() };
            assert_eq!(own().pass(&mut b, &shared(w), &mut ok).unwrap(), Pass::Published(1));
            let arm = b.log.iter().position(|&(op, r, w)| op == 'w' && r == 0x4004 && w & ff::SCU_RUN != 0).unwrap();
            for reg in [0x2084, 0x2274] {
                assert!(b.log[..arm].contains(&('w', reg, 247_500_000)), "990 ms in 4 ns ticks, AUTO={auto}");
            }
        }
    }

    #[test]
    fn force_pulses_once_on_a_waiting_normal_capture() {
        let out = shared(want_at(false, 0.0, 0.0));
        let mut b = Board { never: true, ready: 1, force_releases: true, ..Default::default() };
        let mut o = own();
        o.session = fixture_session(ff::Scope { s205c: 0x8000_0040, ..o.scope() });
        let mut looks = 0;
        let mut watch = || {
            looks += 1;
            if looks == 3 {
                lock(&out).force = true;
            }
            Ok(())
        };
        assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap(), Pass::Published(1));
        assert_eq!(writes(&b, ff::trig::MODE), [0x8000_0060, 0x8000_0040]);
        let arm = b.log.iter().position(|&(op, r, w)| op == 'w' && r == 0x4004 && w & ff::SCU_RUN != 0).unwrap();
        let pulse = b.log.iter().position(|&e| e == ('w', ff::trig::MODE, 0x8000_0060)).unwrap();
        let c2h = b.log.iter().position(|e| e.0 == 'c').unwrap();
        assert!(arm < pulse && pulse < c2h);
        assert_eq!(b.log[pulse + 1], ('w', ff::trig::MODE, 0x8000_0040));
        assert_eq!(o.scope().s205c, 0x8000_0040);
        assert!(!lock(&out).force);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(writes(&b, ff::trig::MODE).len(), 2);
    }

    #[cfg(oos_board = "mho")]
    #[test]
    fn stop_cancels_the_old_force_but_not_a_new_force_from_stop() {
        let out = shared(want_at(false, 0.0, 0.0));
        let src = crate::wave::Source::Hw { shared: out.clone(), seen: 0 };
        let mut m = Model::default();
        assert!(src.force_hw());
        src.hw_hold(&mut m, true, 1, false, false, |_| {});
        assert!(!lock(&out).force);
        assert!(src.force_hw());
        src.hw_hold(&mut m, true, 1, false, false, |_| {});
        src.hw_hold(&mut m, false, 1, false, false, |_| {});
        assert!(lock(&out).force);
        src.hw_hold(&mut m, true, 1, false, true, |_| {});
        assert!(!lock(&out).force);
        src.force_hw();
        src.hw_hold(&mut m, true, 1, false, true, |_| {});
        src.hw_hold(&mut m, false, 1, false, false, |_| {});
        assert!(!lock(&out).force, "memory containment leaves no FORCE for the next run");
    }

    /// The board, and the screen pressing STOP at a given look at the gate.
    struct Watch<'a> {
        b: &'a mut Board,
        at: usize,
        out: HwShared,
        looks: &'a mut usize,
        /// what the screen asks from that look on instead of STOP
        swap: Option<super::super::Want>,
    }

    impl Bus for Watch<'_> {
        fn wr(&mut self, off: u32, v: u32) {
            self.b.wr(off, v)
        }
        fn rd(&mut self, off: u32) -> u32 {
            if off == 0x4080 {
                *self.looks += 1;
                if *self.looks == self.at {
                    match self.swap.take() {
                        Some(w) => lock(&self.out).want = Some(w),
                        None => lock(&self.out).hold = true,
                    }
                }
            }
            self.b.rd(off)
        }
    }

    impl adc_start::Io for Watch<'_> {
        fn sleep_us(&mut self, us: u64) {
            self.b.sleep_us(us)
        }
        fn now_us(&mut self) -> u64 {
            self.b.now_us()
        }
    }

    impl ff::Io for Watch<'_> {
        fn afe_write(&mut self, c: usize, r: u8, v: u16) -> Result<(), String> {
            self.b.afe_write(c, r, v)
        }
        fn gear(&mut self, c: usize, g: u8) -> Result<(), String> {
            self.b.gear(c, g)
        }
        fn c2h(&mut self, n: usize) -> Result<Vec<u8>, String> {
            self.b.c2h(n)
        }
    }

    // Break it catches: a short read or AUTO without a frame taken as frames, the thread going on after them, the
    // board left armed, the reason missing from the status line or System info's file.
    #[test]
    fn a_read_error_or_no_frame_in_auto_stops_the_thread_with_its_reason() {
        let out = shared(want(true, false));
        let mut b = Board { gate_after: 1, ready: 1, short: 2, ..Default::default() };
        let mut o = own();
        let e = o.pass(&mut b, &out, &mut ok).unwrap_err();
        assert!(e.contains("returned 20014 bytes"), "{}", e);
        let path = std::env::temp_dir().join(format!("oos-mho-own-result-{}", std::process::id()));
        std::fs::write(&path, "WARNING: ADC 1 data line(s) 7 (8 taps)\nRESULT: acquiring CH4 (own start 1)\n").unwrap();
        ACTIVE.store(true, Ordering::Relaxed);
        let n = b.log.len();
        let mut switched = false;
        fail(
            &mut o.session,
            Some(&mut b),
            &out,
            &e,
            &path,
            || Ok(()),
            || {
                switched = true;
                Ok("the supplies are off".into())
            },
        );
        assert!(switched, "the supplies switched off");
        assert!(b.log[n..].iter().any(|x| x.0 == 'w' && x.1 == 0x4004), "the stop sequence");
        assert!(!ACTIVE.load(Ordering::Relaxed));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(
            "WARNING: ADC 1 data line(s) 7 (8 taps)\nRESULT: the screen's acquisition stopped: the \
                                  read returned 20014 bytes"
        ));
        assert_eq!(oos_hal::mho::acq::start_warnings(&text).len(), 1, "the start's warning kept");
        assert!(text.trim_end().ends_with("; the supplies are off"), "{}", text);
        assert!(oos_hal::mho::acq::start_failure(&text).is_some());
        assert!(lock(&out).status.contains("the acquisition stopped"));
        std::fs::remove_file(&path).unwrap();
        let out = shared(want(true, false));
        let mut b = Board { never: true, ..Default::default() };
        let e = own().pass(&mut b, &out, &mut ok).unwrap_err();
        assert!(e.contains("within 2 s of the arm with the sweep AUTO"), "{}", e);
        assert!(b.reads.is_empty());
    }

    #[test]
    fn a_refused_hand_over_reports_invalidation_and_both_failed_rail_requests() {
        use oos_hal::mho::bringup;
        let out = shared(want(true, false));
        let path = std::env::temp_dir().join(format!("oos-mho-refused-result-{}", std::process::id()));
        let mut session = fresh_session();
        let mut rails = Vec::new();
        fail(
            &mut session,
            None::<&mut Board>,
            &out,
            "startup calibration disagrees",
            &path,
            || Err("cannot remove the snapshot".into()),
            || {
                bringup::power_down(
                    &mut |rail, on| {
                        assert!(!on);
                        rails.push(rail.to_string());
                        Err(format!("{rail} request failed"))
                    },
                    &mut |_| {},
                )
            },
        );
        let result = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(rails, bringup::CYCLE_OFF);
        for error in ["startup calibration disagrees", "cannot remove the snapshot", &rails[0], &rails[1]] {
            assert!(result.contains(error), "{result}");
        }
        assert!(result.contains("switching the supplies off failed"));
        assert!(matches!(lock(&out).mho_raw.owner, retained::Owner::Ended(Err(_))));
        assert!(session.configured().is_err());
    }

    // Break it catches: STOP or a completed SINGLE leaving the board playing back (no stop sequence), a stop written
    // again on every held pass.
    #[test]
    fn stop_and_a_single_leave_the_board_stopped_once() {
        let out = shared(want(true, false));
        let mut b = Board { gate_after: 0, ready: 3, ..Default::default() };
        let mut o = own();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(3));
        let stops = |b: &Board| b.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x4080).count();
        let before = stops(&b);
        lock(&out).hold = true;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert_eq!(stops(&b), before + 3, "one stop sequence on entering STOP");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert_eq!(stops(&b), before + 3, "no second one");
        let out = shared(want(false, true));
        b.ready = 1;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let last = b.log.iter().rposition(|x| x.0 == 'c').unwrap();
        assert!(b.log[last..].iter().any(|x| x.0 == 'w' && x.1 == 0x4080), "stopped after the SINGLE's read");
        assert!(!o.session.has_capture_or_playback());
    }

    // Break it catches: a gate taken after the screen asked for something else (a RUN frame shown as the SINGLE), a
    // gate first seen after AUTO's limit taken, frames stamped with a stamp of after their arm, the FPGA's zone not
    // looked at while a capture waits.
    #[test]
    fn a_changed_request_late_gate_or_hot_fpga_takes_no_frame() {
        let out = shared(want(true, false));
        let o2 = std::sync::Arc::clone(&out);
        let mut b = Board { gate_after: 1, ready: 1, ..Default::default() };
        let mut looks = 0;
        let mut io = Watch { b: &mut b, at: 1, out: o2, looks: &mut looks, swap: None };
        // the screen presses STOP during the first look; at the next the gate is ready, but the request comes first
        assert_eq!(own().pass(&mut io, &out, &mut ok).unwrap(), Pass::Rearm);
        assert!(b.reads.is_empty());
        // the gate first ready after 2 s with AUTO
        let out = shared(want(true, false));
        let mut b = Board { gate_after: 201, ready: 1, ..Default::default() };
        assert!(own().pass(&mut b, &out, &mut ok).unwrap_err().contains("within 2 s"));
        assert!(b.reads.is_empty());
        // the stamp of the arm, not of the read
        let out = shared(want(true, false));
        lock(&out).stamp = 7;
        let o2 = std::sync::Arc::clone(&out);
        let mut b = Board { gate_after: 1, ready: 1, ..Default::default() };
        let mut stamped = Stamp { b: &mut b, out: o2 };
        assert_eq!(own().pass(&mut stamped, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(lock(&out).frame.stamp, 7);
        // the zone checked before the arm and while the capture waits
        let out = shared(want(false, false));
        let mut b = Board { never: true, ..Default::default() };
        let mut n = 0;
        let mut hot = || {
            n += 1;
            if n > 3 {
                Err("the FPGA reads 76.0 degC, at or above the zone's hot trip of 75.0 degC".to_string())
            } else {
                Ok(())
            }
        };
        assert!(own().pass(&mut b, &out, &mut hot).unwrap_err().contains("hot trip"));
        assert!(b.reads.is_empty());
    }

    /// The board, and the screen changing its settings (the stamp) during the capture's first look at the gate.
    struct Stamp<'a> {
        b: &'a mut Board,
        out: HwShared,
    }

    impl Bus for Stamp<'_> {
        fn wr(&mut self, off: u32, v: u32) {
            self.b.wr(off, v)
        }
        fn rd(&mut self, off: u32) -> u32 {
            if off == 0x4080 {
                lock(&self.out).stamp = 8;
            }
            self.b.rd(off)
        }
    }

    impl adc_start::Io for Stamp<'_> {
        fn sleep_us(&mut self, us: u64) {
            self.b.sleep_us(us)
        }
        fn now_us(&mut self) -> u64 {
            self.b.now_us()
        }
    }

    impl ff::Io for Stamp<'_> {
        fn afe_write(&mut self, c: usize, r: u8, v: u16) -> Result<(), String> {
            self.b.afe_write(c, r, v)
        }
        fn gear(&mut self, c: usize, g: u8) -> Result<(), String> {
            self.b.gear(c, g)
        }
        fn c2h(&mut self, n: usize) -> Result<Vec<u8>, String> {
            self.b.c2h(n)
        }
    }
}
