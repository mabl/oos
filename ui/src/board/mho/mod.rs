// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900 behind `Board` (docs/mho.md). Its acquisition thread runs only when `oos-mho-live` started the board
//! and oos-ui with `--hw --mho-own`: after OOS's own start (`oos-fpgad mho-start --own`, which hands the board's state
//! over in RAM) the thread `own` acquires the started inputs with their scale, offset, coupling and band, the trigger,
//! the time base, depth and position, the acquisition mode, the sweep, RUN and STOP from the screen, and holds the
//! screen's other settings there (`hold_to`). Otherwise the screen shows the demo signal (`Platform::drives_hardware`
//! is false for this build). OOS drives neither the generators nor the logic analyser of this board: the platform
//! offers neither (`oos_hal::mho::identity::settle`). Of the front panel it reads the keys and sets the LEDs. Here are
//! the UI's terms of the board: channels, scales, couplings, depths, and the SoC's temperatures.

#[cfg(test)]
pub(crate) mod evaluate;
#[cfg(target_os = "linux")]
mod frames;
#[cfg(target_os = "linux")]
mod own;
#[cfg(test)]
mod record;
pub(crate) mod retained;
pub(crate) mod selection;
pub(crate) use selection::Selection;

use super::{Board, PanelCmd, Slow, Zone};
use crate::model::{AcqMode, Coupling, GenCh, Model, TrigMode};
use oos_hal::panelframe as panel;
use std::sync::Mutex;

/// The Rigol MHO900.
pub struct Mho;

/// What the screen asks of the board: the channels on (in order, none: nothing measured), the time base in s/div, the
/// trigger, peak detect, the logic analyser, and a depth the screen fixes (sample rate in Sa/s, points; `None` with
/// depth
/// Auto).
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub chans: Vec<Chan>,
    pub tdiv: f64,
    pub trig: Trig,
    pub peak: bool,
    pub processing: oos_hal::mho::first_frame::Processing,
    pub average_clear: u64,
    pub depth: Option<(f64, u32)>,
    /// the logic analyser on, with its pods' thresholds in V: the own path takes no acquisition with it (the platform
    /// offers no logic analyser on the MHO900 until it is rebuilt; the field keeps a screen's request visible to the
    /// own path's refusal)
    pub la: Option<[f64; 2]>,
    /// the sweep: AUTO (else NORMAL, also for a single), SINGLE, and the trigger's holdoff in s
    pub auto: bool,
    pub single: bool,
    /// a Single the screen armed (SINGLE and running), not the Single sweep of a stopped screen waiting for its first
    /// record; only such a Single can be counted (`own::average_single`)
    pub single_armed: bool,
    pub holdoff: f64,
    /// the horizontal position: the screen's centre relative to the trigger in s (`Model::delay`), as the DHO800/DHO900
    /// take it (`hz::prep`): positive shows more after the trigger
    pub delay: f64,
    /// the screen holds the own start's scale, offset and trigger level (`own::seed`): only then does the own start's
    /// thread arm anything, and with the screen's settings
    pub own_seeded: bool,
    /// Only a screen projection that selected 1 GSa/s authorizes that cell.
    pub high_rate: bool,
}

/// One channel on: its number (1 to 4), its scale at the BNC in V/div, the probe's ratio (the frames are volts at the
/// probe tip), offset at the BNC, AC coupling and bandwidth limit (`vertical::Vertical`), GND coupling (a flat line at
/// 0 V, the board stays at DC) and 50 ohm (which the own path does not take: `hold_to` puts the input back at 1 MOhm).
#[derive(Clone, Debug, PartialEq)]
pub struct Chan {
    pub ch: usize,
    pub scale: f64,
    pub probe: f64,
    pub vertical: oos_hal::mho::vertical::Vertical,
    pub gnd: bool,
    pub fifty: bool,
}

/// The edge trigger: its channel (1 to 4; the first channel on when that one is off), its level in V at the probe tip
/// and its slope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trig {
    pub ch: usize,
    pub level: f64,
    pub slope: oos_hal::mho::tpu::Slope,
    /// Only the own acquisition path programs these settings.
    pub filter: oos_hal::mho::first_frame::EdgeFilter,
    /// None for Edge.
    pub pulse: Option<Result<oos_hal::mho::first_frame::Pulse, &'static str>>,
}

/// A generator's settings on this board: none, as no generator is driven (`Board::gen`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoGen;

/// The argument with which `oos-mho-live` starts oos-ui after the own start (`own`).
pub const OWN_ARG: &str = "--mho-own";

/// What `hold_to` keeps for its next look: of the one screen of the process, of each test thread's own screen in the
/// tests (`held`).
struct Held {
    acq: std::sync::atomic::AtomicU8,
}

impl Held {
    const fn new() -> Self {
        Held { acq: std::sync::atomic::AtomicU8::new(AcqMode::Normal as u8) }
    }
}

#[cfg(not(test))]
static HELD: Held = Held::new();

fn held() -> &'static Held {
    #[cfg(test)]
    {
        thread_local!(static HELD: &'static Held = Box::leak(Box::new(Held::new())));
        HELD.with(|h| *h)
    }
    #[cfg(not(test))]
    &HELD
}

/// Time base from which the screen rolls (as on the DHO800/DHO900 and stock: 200 ms/div).
const ROLL_TDIV: f64 = 0.2;

/// The arbitrary wave of the demo generator: one period of samples.
pub(crate) static ARB: Mutex<Vec<f32>> = Mutex::new(Vec::new());

impl Board for Mho {
    const MAX_CHANNELS: usize = 4;
    /// the one generator slot the screen's model always has (`NGEN`); the platform offers no generator on the MHO900
    /// until its generators are rebuilt on OOS's own source (`gen_count` is 0)
    const MAX_GENERATORS: usize = 1;
    const LIVE_BY_HAND: bool = true;

    /// what the screen asks of the own path (`Want`)
    type Want = Want;
    /// no generator is driven on this board: the platform offers none (`oos_hal::mho::identity::settle`)
    type Gen = NoGen;

    fn name(&self) -> &'static str {
        "MHO900"
    }

    fn want(&self, m: &Model) -> Self::Want {
        let chans = (0..4)
            .filter(|&c| m.ch[c].on)
            .map(|c| {
                let k = &m.ch[c];
                let probe = (k.probe as f64).max(1e-9);
                Chan {
                    ch: c + 1,
                    scale: (crate::model::VSCALES[k.vscale] * k.vfine) as f64,
                    probe,
                    vertical: oos_hal::mho::vertical::Vertical {
                        offset: k.offset as f64 / probe,
                        ac: k.coupling == Coupling::Ac,
                        bw_mhz: crate::model::BWS.get(m.effective_bw(c)).map_or(0, |b| b.1),
                    },
                    gnd: k.coupling == Coupling::Gnd,
                    fifty: k.coupling == Coupling::Dc50,
                }
            })
            .collect();
        Want {
            chans,
            tdiv: m.hw_time_per_div() as f64,
            trig: Trig {
                ch: m.trig_src.min(3) + 1,
                level: m.trig_level as f64,
                slope: match m.slope {
                    crate::model::Slope::Rise => oos_hal::mho::tpu::Slope::Rising,
                    crate::model::Slope::Fall => oos_hal::mho::tpu::Slope::Falling,
                    crate::model::Slope::Either => oos_hal::mho::tpu::Slope::Either,
                },
                filter: oos_hal::mho::first_frame::EdgeFilter {
                    coupling: edge_coupling(m.trig_coupling()),
                    noise_reject: m.trig_nrej,
                },
                pulse: (m.trig_type == crate::model::TrigType::Pulse).then(|| own_pulse(m)),
            },
            peak: m.acq == AcqMode::Peak,
            processing: own_processing(m),
            // Only Average consumes the reset. In other modes CLEAR already moved the stamp, and a second
            // change of request would discard the first frame after it.
            average_clear: if m.acq == AcqMode::Average { m.hw_avg_clear } else { 0 },
            la: m.la_on().then(|| [m.la.thr(0) as f64, m.la.thr(1) as f64]),
            auto: m.trig_mode == TrigMode::Auto,
            single: m.trig_mode == TrigMode::Single,
            single_armed: m.trig_mode == TrigMode::Single && m.run == crate::model::RunState::Run,
            holdoff: m.holdoff as f64,
            delay: m.delay as f64,
            own_seeded: own_seeded(),
            high_rate: m.bw_held && !m.mho_rate_held,
            depth: (m.mdepth != 0).then(|| {
                let (rate, depth) = m.srate_depth();
                let depth = if own_seeded() { crate::model::mdepths()[m.mdepth].1 } else { depth };
                (rate, depth.min(u32::MAX as u64) as u32)
            }),
        }
    }

    fn slow_mode(&self, m: &Model) -> Slow {
        // the stock rule of the DHO800/DHO900: Auto Roll on -> roll, off -> scan from 200 ms/div unless averaging
        let tdiv = m.hw_time_per_div() as f64 * 1.0001;
        if m.auto_roll && tdiv >= ROLL_TDIV {
            Slow::Roll
        } else if !m.auto_roll && tdiv >= ROLL_TDIV && m.acq != AcqMode::Average {
            Slow::Scan { delay: m.delay as f64, single: m.trig_mode == TrigMode::Single }
        } else {
            Slow::Off
        }
    }

    fn roll_tdiv(&self) -> f64 {
        ROLL_TDIV
    }

    fn trig_hyst_div(&self, _: f64, noise_reject: bool) -> f64 {
        if noise_reject {
            0.6
        } else {
            0.2
        }
    }

    #[cfg(target_os = "linux")]
    fn spawn(&self, _: super::Spawn) -> super::HwShared {
        // only after oos-mho-live started the board with OOS's own start (main keeps --hw for this board where the
        // platform drives no hardware, `LIVE_BY_HAND`), named by `--mho-own`: `own` takes its hand-over or refuses.
        // Without it there is no start to take the board from: nothing is acquired, and the status says why.
        if std::env::args().any(|a| a == OWN_ARG) {
            return own::spawn();
        }
        let out = super::HwShared::default();
        crate::board::lock(&out).status =
            format!("MHO900: --hw takes the board from OOS's own start only ({}, oos-mho-live)", OWN_ARG);
        out
    }

    /// Apply the own path's limits after the screen has merged the hand-over with its requests.
    fn hold_to(&self, m: &mut Model, offsets: [Option<f32>; 4], start: Option<selection::Start>) -> Option<String> {
        let (back, shape, channel) = own_hold(m, offsets, start)?;
        held().acq.store(m.acq as u8, std::sync::atomic::Ordering::Relaxed);
        (!back.is_empty()).then(|| {
            let inputs = if shape.lanes() == 1 {
                format!("CH{} alone", channel + 1)
            } else {
                shape.active().map(|(_, c)| format!("CH{}", c.index() + 1)).collect::<Vec<_>>().join("+")
            };
            format!("MHO900: own start on {} (1 MOhm); not applied: {}", inputs, back.join(", "))
        })
    }

    /// The own path's owner, asked to end in order and joined (`own::retire`).
    #[cfg(target_os = "linux")]
    fn retire(&self, shared: &super::HwShared) -> Option<Result<String, String>> {
        let own = crate::board::lock(shared).mho_raw.own;
        own.then(|| own::retire(shared))
    }

    /// no read-out-only debug source (`--fpga-live`) on this board
    #[cfg(target_os = "linux")]
    fn live(&self, _: &[String]) -> Option<super::LiveShared> {
        None
    }

    fn dry(&self) {
        println!("# the MHO900 has no register sequences in OOS (docs/mho.md)");
    }

    fn seg_max(&self, _: &Model) -> Option<usize> {
        None
    }

    fn avg_hw(&self, m: &Model) -> bool {
        own_seeded() && m.acq == AcqMode::Average
    }

    /// The own path holds the depth to what it covers (`hold_to`): its Auto record does not take the policy
    fn auto_depth(&self) -> bool {
        false
    }

    fn dvm_hw(&self) -> bool {
        false
    }

    /// OOS does not drive the board's frequency counter, and no counter of the records takes its place: not offered
    /// until it is rebuilt on the own path.
    fn counter(&self) -> bool {
        false
    }

    /// The own path takes no self-calibration request: not offered until it is rebuilt on the own path.
    fn selfcal(&self) -> bool {
        false
    }

    fn mask_hw(&self) -> bool {
        false
    }

    fn zone_hw(&self) -> bool {
        false
    }

    fn uart_debug(&self, _: &Model) -> String {
        "no hardware protocol trigger on this board".into()
    }

    fn mask_map(&self, _: Option<&str>) -> Result<String, String> {
        Err("no hardware mask unit on this board".into())
    }

    fn mask_code(&self, _: f64, _: f64, _: f64, _: f64) -> f64 {
        0.0
    }

    fn mask_layout(&self, points: u32, _: u32) -> (usize, f64) {
        (super::MASK_COLUMNS, points as f64 / super::MASK_COLUMNS as f64)
    }

    fn vscale_steps_nv(&self) -> Vec<i64> {
        oos_hal::mho::board::scale_ladder()
    }

    fn dc50_max_scale(&self) -> Option<f32> {
        // as the stock system: asked for 2, 5 and 10 V/div at 50 ohm it set 1 V/div (seen under the stock system on an
        // MHO934, mho-dev-68, issue #248)
        Some(1.0)
    }

    fn couplings(&self) -> &'static [Coupling] {
        // The menu cycles only through settings that can stay selected.
        &[Coupling::Dc, Coupling::Ac, Coupling::Gnd]
    }

    // The generators and the logic analyser are not offered on the MHO900 until they are rebuilt on OOS's own source:
    // the generator methods below only keep the screen's model consistent (its frequency clamp, the demo's arbitrary
    // wave), nothing is sent to a generator.
    fn gen(&self, _: &GenCh) -> Self::Gen {
        NoGen
    }

    fn gen_max_hz(&self, g: &GenCh) -> f64 {
        let m = oos_hal::model::platform().limits.afg_max_hz;
        match g.wave {
            crate::model::AFG_DC => m.dc,
            crate::model::AFG_NOISE => m.noise,
            // the order of AFG_WAVES: Sine, Square, Ramp, Pulse, Noise, DC, Arb
            0 => m.sine,
            2 => m.ramp,
            3 => m.pulse,
            6 => m.arb,
            _ => m.square,
        }
    }

    fn gen_clamp(&self, _: f64, _: f64, _: f64) -> (f64, f64) {
        // no generator output on this board: nothing to set
        (0.0, 0.0)
    }

    fn arb_store(&self, v: &[f32]) -> Option<u32> {
        if v.len() < 2 {
            return None;
        }
        *super::lock(&ARB) = v.to_vec();
        Some(1)
    }

    fn arb_parse(&self, text: &str) -> Vec<f32> {
        text.lines().filter_map(|l| l.split([',', ';', '\t', ' ']).find(|w| !w.is_empty())?.parse().ok()).collect()
    }

    fn arb_at(&self, phase: f64) -> f64 {
        let a = super::lock(&ARB);
        if a.is_empty() {
            return 0.0;
        }
        let i = ((phase.rem_euclid(1.0) * a.len() as f64) as usize).min(a.len() - 1);
        a[i] as f64
    }

    fn fpga_version(&self) -> u32 {
        0
    }

    /// From the result line `oos-mho-live` leaves in RAM (`acq::START_RESULT`, `acq::start_failure`).
    fn start_failure(&self) -> Option<String> {
        let text = std::fs::read_to_string(oos_hal::mho::acq::START_RESULT).ok()?;
        oos_hal::mho::acq::start_failure(&text)
    }

    /// What oos-ui's orderly release of the own start's board left (`acq::start_release`).
    fn start_release(&self) -> Option<String> {
        let text = std::fs::read_to_string(oos_hal::mho::acq::START_RESULT).ok()?;
        oos_hal::mho::acq::start_release(&text)
    }

    /// The warnings `oos-mho-live` left beside the start's result line (`acq::start_warnings`).
    fn start_warnings(&self) -> Vec<String> {
        let text = std::fs::read_to_string(oos_hal::mho::acq::START_RESULT).unwrap_or_default();
        oos_hal::mho::acq::start_warnings(&text)
    }

    fn acquisition_warning(&self) -> Option<&'static str> {
        #[cfg(target_os = "linux")]
        if own::ACTIVE.load(std::sync::atomic::Ordering::Acquire)
            && own::STRAY_UNCORRECTED.load(std::sync::atomic::Ordering::Relaxed)
        {
            return Some(oos_hal::mho::calfiles::STRAY_UNCORRECTED);
        }
        None
    }

    fn temp_limits(&self) -> (f32, f32) {
        // the SoC's (the same RK3399 as on the DHO800/DHO900); the FPGA's zone's hot trip (its device tree)
        (85.0, 75.0)
    }

    fn thermal_zones(&self) -> Vec<Zone> {
        let zones = oos_hal::mho::board::thermal_zones(std::path::Path::new("/sys/class/thermal"));
        zones.into_iter().map(|(name, temp)| Zone { name, temp }).collect()
    }

    fn fan(&self) -> &'static str {
        "follows the SoC temperature (pwm-fan, thermal zone)"
    }

    fn clock_steps(&self) -> &'static [f64] {
        oos_hal::target::ACTIVE.clock_steps
    }

    // The front panel: UART0 and the MCU protocol of the DHO (frontpanel.md). Verified on an MHO934 (GitHub issue
    // #248): every key and knob sends the DHO's codes, and the LED frames switch all LEDs on and off. Its frames go to
    // the panel log, keys act as keys, and the LEDs are set as on the DHO (which bit is which LED on the MHO900 is not
    // yet verified on hardware). The power menu sends the DHO's power-off and restart frames: verified on an MHO934
    // with `oos-panel` (mho-dev-65) and from the menu (mho-dev-66, issue #248). No other command
    // goes to the MCU (tools: oos-panel, docs/mho.md).
    fn panel_port(&self) -> (&'static str, u32) {
        ("/dev/ttyS0", 1_500_000)
    }

    fn panel_cmd(&self, c: PanelCmd) -> Vec<u8> {
        match c {
            PanelCmd::PowerOff => panel::frame(0x05, 0x01).to_vec(),
            PanelCmd::Restart => panel::frame(0x05, 0x03).to_vec(),
            PanelCmd::UiLoaded | PanelCmd::CancelPowerDown => Vec::new(),
        }
    }

    fn panel_leds(&self, mask: u32) -> Vec<Vec<u8>> {
        panel::led_frames(mask).iter().map(|f| f.to_vec()).collect()
    }

    fn panel_keys(&self, b: &mut Vec<u8>) -> Vec<u8> {
        let pieces = panel::take(b);
        #[cfg(all(target_os = "linux", not(test)))]
        log_panel(&pieces);
        panel::keys(&pieces)
    }
}

/// Only the screen consumes START. Finish merging before a Want can say it is seeded.
#[cfg(target_os = "linux")]
pub(crate) fn seed_screen(m: &mut Model, merge: impl FnOnce(&mut Model)) {
    if own_active() && test_own_hold_get().is_none() && own::seed(&own::START, m) {
        merge(m);
        held().acq.store(AcqMode::Normal as u8, std::sync::atomic::Ordering::Relaxed);
        own::SEEDED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether the own start's thread acquires (`own::ACTIVE`).
fn own_active() -> bool {
    #[cfg(target_os = "linux")]
    return own::ACTIVE.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(not(target_os = "linux"))]
    false
}

/// The screen's holds of `Mho::hold_to` on `m` without the seed and without keeping anything for the next look: the
/// mode entry, `target_with_offsets` and the holdoff. What was put
/// back, the started layout and its first source; None (the band hold released) where no own path acquires.
fn own_hold(
    m: &mut Model,
    offsets: [Option<f32>; 4],
    start: Option<selection::Start>,
) -> Option<(Vec<&'static str>, oos_hal::mho::first_frame::AcquisitionShape, usize)> {
    let Some(selection::Start { shape, ready, ceiling }) = start else {
        m.bw_held = false;
        return None;
    };
    if m.acq as u8 != held().acq.load(std::sync::atomic::Ordering::Relaxed)
        && shape.supports_processing(own_processing(m))
    {
        own_mode_entry(m);
    }
    #[cfg(target_os = "linux")]
    let tables = test_own_hold_get().is_none().then(|| crate::board::lock(&own::LIMITS));
    #[cfg(target_os = "linux")]
    let limits = tables.as_ref().map_or([None; 4], |t| t.each_ref().map(Option::as_ref));
    #[cfg(not(target_os = "linux"))]
    let limits = [None; 4];
    #[cfg(test)]
    let books = TEST_BOOKS.with_borrow(Clone::clone);
    #[cfg(test)]
    let limits = books.as_ref().map_or(limits, |t| t.each_ref().map(Option::as_ref));
    let mut back = target_with_offsets(m, limits, shape, ready, ceiling, offsets);
    // A seed or legacy model can still carry zero for the minimum. Edits arrive already resolved.
    let request = Holdoff::from_screen(m.holdoff).unwrap_or_else(|| {
        back.push("holdoff outside the stock range (8 ns to 10 s)");
        Holdoff::MIN
    });
    if request.held() {
        back.push(Holdoff::BUDGET);
    }
    m.holdoff = request.effective();
    Some((back, shape, shape.trigger().index()))
}

/// The layout the own start acquires and its first source; None where no own path acquires.
fn own_started() -> Option<(oos_hal::mho::first_frame::AcquisitionShape, usize)> {
    if !own_active() && test_own_hold_get().is_none() {
        return None;
    }
    let shape = started_layout()?;
    Some((shape, shape.trigger().index()))
}

/// The hand-over's layout and initial comparator, also for the next boot after the owner ends.
pub(crate) fn started_layout() -> Option<oos_hal::mho::first_frame::AcquisitionShape> {
    if let Some((mask, source)) = test_own_hold_get() {
        use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel};
        return AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).ok()?).ok();
    }
    #[cfg(target_os = "linux")]
    return *crate::board::lock(&own::STARTED);
    #[cfg(not(target_os = "linux"))]
    None
}

/// What the own path takes for a request it has no record of yet (`own_preview`): the record's rate in Sa/s and depth,
/// and the frequency above which a signal aliases in it (half the rate, while the rate is below the layout's ADC rate
/// and the mode decimates; None in Peak, whose min/max see every sample).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OwnPreview {
    pub rate: f64,
    pub depth: u64,
    pub alias_above: Option<f64>,
}

/// The record the own path takes for the request `m` gives once the screen's holds have run (`own_held_want`, also
/// for an edit the step has not held yet): the owner's view of it (`own::preview`) in the started layout, within the
/// unit's memory limit. None where no own path acquires, before the screen holds the start's settings (the owner arms
/// nothing then), and for a request the owner refuses.
pub(crate) fn own_preview(m: &Model) -> Option<OwnPreview> {
    let (shape, _) = own_started()?;
    #[cfg(target_os = "linux")]
    {
        let v = own::preview(shape, &own_held_want(m), own_ceiling(shape), stray_ready())?;
        let decimated = !v.peak() && v.rate < shape.lane_mode().max_rate();
        Some(OwnPreview {
            rate: v.rate as f64,
            depth: u64::from(v.depth),
            alias_above: decimated.then_some(v.rate as f64 / 2.0),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (m, shape);
        None
    }
}

/// The request `m` gives once the screen's holds have run (`own_hold` on a copy): what an edit of a running Single
/// asks the owner for (`Source::mho_single_edit`). Nothing shared, nor `m`, changes.
pub(crate) fn own_held_want(m: &Model) -> Want {
    Mho.want(&held_model(m))
}

/// Apply the same limits as the next screen step without committing a mode entry.
pub(crate) fn held_model(m: &Model) -> Model {
    let mut held = m.clone();
    apply_holds(&mut held);
    held
}

pub(crate) fn apply_holds(m: &mut Model) {
    own_hold(m, [None; 4], selection::Start::current());
}

fn selection(shape: oos_hal::mho::first_frame::AcquisitionShape, m: &Model) -> Selection {
    let source = (m.trig_ref.is_none() && m.trig_la.is_none()).then_some(m.trig_src);
    Selection::resolve(shape, source, m.trig_type, m.trig_when)
}

/// The source guard needs only the started layout. The edit still
/// compares the levels restored by the full hold.
pub(crate) fn same_trigger_input(before: &Model, after: &Model) -> bool {
    own_started().is_some_and(|(shape, _)| selection(shape, before).source == selection(shape, after).source)
}

/// The complete capture view for an already held screen. In STOP this is
/// the next acquisition, independent of the retained record.
pub(crate) fn held_view(m: &Model) -> Option<oos_hal::mho::first_frame::View> {
    #[cfg(target_os = "linux")]
    {
        let (shape, _) = own_started()?;
        own::preview(shape, &Mho.want(m), own_ceiling(shape), stray_ready())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = m;
        None
    }
}

/// A change of rate cells can move the record without a command or a hold notice.
/// Compare against the publication with its own cell, even if Stray has since changed.
#[cfg(target_os = "linux")]
pub(crate) fn record_changed(shared: &super::HwShared, m: &Model) -> bool {
    let Some(start) = selection::Start::current().filter(|s| s.shape.lanes() == 1) else { return false };
    let old = {
        let g = super::lock(shared);
        let Some(w) = g.want.as_ref().filter(|w| w.own_seeded && !g.hold && g.mho_raw.own) else { return false };
        let depth = crate::model::mdepths()[m.mdepth].1;
        if w.high_rate == m.bw_held
            && w.tdiv == f64::from(m.hw_time_per_div())
            && u64::from(w.depth.map_or(0, |d| d.1)) == depth
        {
            return false;
        }
        w.clone()
    };
    let plan = |w: &Want| own::preview(start.shape, w, start.ceiling, w.high_rate);
    plan(&old) != plan(&Mho.want(m))
}

/// The own path's generation after the screen wrote its request under the shared lock (`own::sync`); nothing where
/// no own path runs.
pub(crate) fn sync_own(g: &mut super::Shared) {
    #[cfg(target_os = "linux")]
    own::sync(g);
    #[cfg(not(target_os = "linux"))]
    let _ = g;
}

/// A new generation of the own path's request whatever it asks (`own::advance`): the release of STOP, CLEAR and an
/// explicit STOP with nothing shown.
pub(crate) fn advance_own(g: &mut super::Shared) {
    #[cfg(target_os = "linux")]
    own::advance(g);
    #[cfg(not(target_os = "linux"))]
    let _ = g;
}

/// Whether `want`, with the software trigger flag `software_trigger`, asks the running own path for the same
/// effective request as the one it has (`own::same_request`); false where no own path runs.
pub(crate) fn same_own_request(g: &super::Shared, want: &super::Want, software_trigger: bool) -> bool {
    #[cfg(target_os = "linux")]
    {
        own::same_request(g, want, software_trigger)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (g, want, software_trigger);
        false
    }
}

/// Whether the screen holds the own start's offset and trigger level (`own::SEEDED`), for `Want::own_seeded`.
pub(crate) fn own_seeded() -> bool {
    #[cfg(test)]
    if TEST_OWN_SEEDED.get() {
        return true;
    }
    #[cfg(target_os = "linux")]
    return own::SEEDED.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(target_os = "linux"))]
    false
}

/// Whether a remote setting takes the screen's holds at once (`Ui::hold_remote_setting`): once the screen holds the
/// own start's settings (`own_seeded`). A test thread can leave them to the step (`test_remote_holds_off`).
pub(crate) fn remote_holds() -> bool {
    #[cfg(test)]
    if TEST_REMOTE_HOLDS_OFF.get() {
        return false;
    }
    own_seeded()
}

#[cfg(test)]
thread_local! {
    // The holds of a remote setting left to the screen's step on this test thread, as before they were taken at the
    // command: for tests that compare the two.
    static TEST_REMOTE_HOLDS_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn test_remote_holds_off(off: bool) {
    TEST_REMOTE_HOLDS_OFF.set(off);
}

#[cfg(test)]
thread_local! {
    // A fake own-acquisition source, scoped to the calling test thread.
    static TEST_OWN_SEEDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn test_own_seeded() {
    TEST_OWN_SEEDED.set(true);
}

#[cfg(test)]
thread_local! {
    // An own start acquiring on this test thread for `Mho::hold_to`: its mask and first source, 1 GSa/s prepared,
    // nominal limits unless the fixture supplies calibration tables.
    static TEST_OWN_HOLD: std::cell::Cell<Option<(u32, usize)>> = const { std::cell::Cell::new(None) };
    static TEST_BOOKS: std::cell::RefCell<Option<[Option<OffsetLimits>; 4]>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn test_own_hold(mask: u32, channel: usize) {
    TEST_OWN_HOLD.set(Some((mask, channel)));
}

#[cfg(test)]
thread_local! {
    // The memory limits (`Limits::max_mem`) of the unit this test thread's screen runs on (`own_ceiling`).
    static TEST_OWN_MEMORY: std::cell::Cell<Option<[u64; 3]>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn test_own_memory(max_mem: Option<[u64; 3]>) {
    TEST_OWN_MEMORY.set(max_mem);
}

/// The own start of this test thread (`test_own_hold`): its mask and first source; never outside the tests.
/// Whether the own path's 1 GSa/s cell has its Stray table (`own::STRAY_READY`, the owner's): the screen's holds, the
/// preview and the request judge a setting's rate with it (`own::cells_of`). A test thread's own hold has it unless the
/// test says otherwise (`test_stray_ready`).
pub(super) fn stray_ready() -> bool {
    #[cfg(test)]
    if TEST_OWN_HOLD.get().is_some() {
        return TEST_STRAY_READY.get();
    }
    #[cfg(target_os = "linux")]
    return own::STRAY_READY.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(test)]
thread_local! {
    // Whether this test thread's own hold has the Stray table of the 1 GSa/s cell (`stray_ready`).
    static TEST_STRAY_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[cfg(test)]
pub(crate) fn test_stray_ready(ready: bool) {
    TEST_STRAY_READY.set(ready);
}

fn test_own_hold_get() -> Option<(u32, usize)> {
    #[cfg(test)]
    return TEST_OWN_HOLD.get();
    #[cfg(not(test))]
    None
}

pub(crate) const OWN_AVERAGES: [u32; 16] =
    [2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];

/// The screen's volts (binary32 values) in nanovolts, rounded to whole microvolts: below the offset DAC's step and the
/// trigger comparator's (50 mV/div over 7500 codes), and above binary32's resolution up to a few volts, so that a value
/// the screen took from nanovolts comes back as it was.
pub(super) fn screen_nv(v: f64) -> i64 {
    ((v * 1e6).round() as i64).saturating_mul(1000)
}

/// The board's lock for the acquisition thread (`oos_hal::mho::lock`: one driver of the board at a time), held for the
/// thread's life, or the refusal for the status line.
#[cfg(target_os = "linux")]
fn take_board_lock() -> Result<oos_hal::mho::lock::Lock, String> {
    use oos_hal::mho::lock;
    lock::take(std::path::Path::new(lock::LOCK), "oos-ui")
        .map_err(|e| format!("MHO900: {}: `oos-mho-live` again when it has ended", e))
}

/// The offset limits of the grid's scales at full bandwidth and with the 20 MHz limit
/// (`first_frame::Book::offset_limits`).
pub(super) type OffsetLimits = [Vec<(i64, Option<i64>)>; 2];

/// The screen at the horizontal setting `h` of `shape`: its time base's step, its depth's entry of the menu and its
/// position, as the binary32 seconds that read back as `h`'s position or, where none does, the nearest within the
/// record (`screen_delay`); a setting `shape` does not cover keeps the nearest
/// binary32, for the screen's holds to judge.
pub(super) fn set_horizontal(
    m: &mut Model,
    h: &oos_hal::mho::first_frame::Horizontal,
    shape: oos_hal::mho::first_frame::AcquisitionShape,
    cells: oos_hal::mho::first_frame::RateCells,
) {
    use oos_hal::mho::first_frame as ff;
    if let Some(i) = crate::model::tscales().iter().position(|&t| ff::timebase_key(t as f64) == Some(h.timebase_fs)) {
        m.tscale = i;
    }
    if let Some(i) = crate::model::mdepths().iter().position(|d| d.1 == h.depth as u64) {
        m.mdepth = i;
    }
    m.delay = match shape.view(h, ff::Processing::Normal, cells) {
        Ok(v) => screen_delay(h.delay_fs, v.dt, v.delay_limit()),
        Err(_) => (h.delay_fs as f64 / 1e15) as f32,
    };
}

/// `delay_fs` to the nearest whole multiple of `dt` (half away from 0; a `dt` below 1 taken as 1), saturated: the
/// screen's position in whole sample periods.
pub(super) fn whole_samples(delay_fs: i64, dt: i64) -> i64 {
    let (d, t) = (delay_fs as i128, dt.max(1) as i128);
    let n = (d.abs() + t / 2) / t * d.signum();
    (n * t).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// The position the own path takes from the screen's binary32 seconds `delay`: its femtoseconds as the request reads
/// them (`Want::delay`, binary64 of the binary32), in whole sample periods of `dt` (`whole_samples`).
fn screen_position(delay: f32, dt: i64) -> i64 {
    whole_samples((f64::from(delay) * 1e15).round() as i64, dt)
}

/// The screen's binary32 seconds for the position `delay_fs` in a record of sample period `dt` whose positions lie
/// within ±`limit` (`View::delay_limit`). Binary32 seconds do not reach every sample of a deep record, and the one
/// nearest a whole-sample position can round to the next sample outward (20 ms/div, 100M: 99999.998 us is nearest
/// 0.1000000015 s, read as 100000.002 us). So: the whole-sample position of `delay_fs` within ±`limit`; the binary32
/// nearest it where that reads back as it; otherwise, of the two adjacent binary32 around it, the one that reads back
/// within ±`limit` nearest it, the centre's side on a tie.
pub(super) fn screen_delay(delay_fs: i64, dt: i64, limit: i64) -> f32 {
    let limit = limit.max(0);
    let target = whole_samples(delay_fs, dt).clamp(-limit, limit);
    let at = |x: f32| screen_position(x, dt);
    let nearest = (target as f64 / 1e15) as f32;
    let (below, above) = match at(nearest).cmp(&target) {
        std::cmp::Ordering::Equal => return nearest,
        // The position is monotonic in the seconds: step to the first binary32 on the target's other side.
        std::cmp::Ordering::Less => {
            let mut above = nearest.next_up();
            while at(above) < target {
                above = above.next_up();
            }
            (above.next_down(), above)
        }
        std::cmp::Ordering::Greater => {
            let mut below = nearest.next_down();
            while at(below) > target {
                below = below.next_down();
            }
            (below, below.next_up())
        }
    };
    [below, above]
        .into_iter()
        .filter(|&x| at(x).abs() <= limit)
        .min_by_key(|&x| ((at(x) - target).unsigned_abs(), at(x).unsigned_abs()))
        // Two adjacent binary32 cannot both read back outside ±`limit` on either side of a target within it.
        .unwrap_or(0.0)
}

/// The screen's CH4 at the scale `nv` (nV/div at the input): the 1-2-5 step at or below it and the fine factor to it,
/// as the screen's fine steps through the grid set them.
pub(super) fn set_scale(k: &mut crate::model::Channel, nv: i64) {
    use crate::model::VSCALES;
    let want = (nv as f64 * 1e-9) as f32;
    let i = VSCALES.iter().rposition(|&s| s <= want * 1.000001).unwrap_or(0);
    let f = want / VSCALES[i];
    (k.vscale, k.vfine) = (i, if (f - 1.0).abs() < 1e-6 { 1.0 } else { f });
}

/// What OOS's own start covers in the screen's terms (`oos_hal::mho::first_frame`): CH4 alone at 1 MOhm, its scale a
/// key of the grid from 1 mV/div to 10 V/div at the input (the probe ratio the screen's factor), DC, AC or GND, full
/// bandwidth or the 20 MHz limit, its offset within the limit of its scale and bandwidth (`limits`: the offset limits
/// the thread read, `Book::offset_limits`; without them the data sheet's ranges, `nominal_offset_limit_nv`; a scale
/// whose record the thread refuses keeps the screen's offset, and the thread says it does not apply it); Auto or a
/// covered explicit depth, a time base that `first_frame::view_for` covers at it, the trigger inside the record
/// (`View::delay_limit`; the thread takes the position in whole sample periods),
/// Normal acquisition; an edge trigger on an acquired channel, its level within 4.5 divisions of the screen's centre
/// (`first_frame::level_limits`); the logic analyser off. Sets every unsupported setting
/// of `m` that differs back (a scale off the grid to the first key at or above it, within the grid's ends; 50 Ohm to
/// DC; another bandwidth limit to full; an offset or level beyond its limit to the limit; an unsupported depth
/// to 10k, a depth above the unit's memory limit to the deepest within it (`own_target_within`); a time base not
/// covered to the nearest covered one at the depth (`nearest_timebase`); a position
/// beyond its limit to the
/// limit) and names it; the sweep (AUTO, NORMAL, SINGLE), RUN and STOP and what only the screen does (display,
/// measurements, cursors) stay the screen's.
#[cfg(test)]
fn own_target(m: &mut Model, limits: Option<&OffsetLimits>) -> Vec<&'static str> {
    own_target_shape(m, [None, None, None, limits], own_shape(8, 3))
}

fn own_shape(mask: u32, channel: usize) -> oos_hal::mho::first_frame::AcquisitionShape {
    use oos_hal::mho::first_frame as ff;
    ff::AcquisitionShape::from_mask(mask, ff::AnalogChannel::from_index(channel).expect("started channel"))
        .expect("started mask")
}

#[cfg(test)]
fn own_target_shape(
    m: &mut Model,
    limits: [Option<&OffsetLimits>; 4],
    shape: oos_hal::mho::first_frame::AcquisitionShape,
) -> Vec<&'static str> {
    own_target_with_stray(m, limits, shape, false)
}

const DEPTH_CEILING_HOLD: &str = "the memory depth above the unit's memory limit";
const AUTO_CEILING_HOLD: &str = "Auto's memory depth above the unit's memory limit";
const AVERAGE_BOUND_HOLD: &str = "the Average depth (provisional bound)";

/// `own_target_within` at the unit's memory limit for the layout's wire lanes (`own_ceiling`).
#[cfg(test)]
fn own_target_with_stray(
    m: &mut Model,
    limits: [Option<&OffsetLimits>; 4],
    shape: oos_hal::mho::first_frame::AcquisitionShape,
    stray_ready: bool,
) -> Vec<&'static str> {
    own_target_within(m, limits, shape, stray_ready, own_ceiling(shape))
}

/// The screen's record ceiling of `shape` (`AcquisitionShape::depth_ceiling`): the unit's limits as the process
/// resolved them once (`platform`), or a test thread's (`test_own_memory`).
fn own_ceiling(shape: oos_hal::mho::first_frame::AcquisitionShape) -> oos_hal::mho::first_frame::DepthCeiling {
    #[cfg(test)]
    if let Some(mem) = TEST_OWN_MEMORY.get() {
        let mut limits = oos_hal::model::Limits::standard();
        limits.max_mem = mem;
        return shape.depth_ceiling(&limits);
    }
    shape.depth_ceiling(&oos_hal::model::platform().limits)
}

/// The depth requested at `timebase_fs`: Auto (`AUTO_DEPTH`) whose record there (`first_frame::auto_depth`, before
/// the view's admission) is above `ceiling` gives the selector within it; any other depth is itself.
fn auto_within(
    depth: u32,
    timebase_fs: i64,
    shape: oos_hal::mho::first_frame::AcquisitionShape,
    cells: oos_hal::mho::first_frame::RateCells,
    ceiling: oos_hal::mho::first_frame::DepthCeiling,
) -> u32 {
    use oos_hal::mho::first_frame as ff;
    let over = depth == ff::AUTO_DEPTH && !ceiling.admits(ff::auto_depth(timebase_fs, shape.lane_mode(), cells));
    if over {
        ceiling.selector()
    } else {
        depth
    }
}

/// Nearest fallback to an uncovered step on the increasing screen grid (ADR 9002). Only the first candidate
/// on either side can win. Compare the ratios asked/fast and slow/asked exactly in fs, faster on a tie.
/// Screen steps below the hardware grid have candidates only on the slow side.
fn nearest_timebase(ts: &[f32], asked: usize, admits: impl Fn(usize) -> bool) -> Option<usize> {
    let fast = (0..asked).rev().find(|&i| admits(i));
    let slow = (asked + 1..ts.len()).find(|&i| admits(i));
    let (Some(a), Some(b)) = (fast, slow) else { return fast.or(slow) };
    let fs = |i: usize| oos_hal::mho::first_frame::timebase_key(ts[i] as f64).map(i128::from);
    Some(if fs(asked)?.pow(2) <= fs(a)? * fs(b)? { a } else { b })
}

/// The screen held to what the own path covers (`own_target`), the depth also within `ceiling`: an explicit depth
/// above it, and Auto where its prepared record at the time base is above it, take the deepest selector within it
/// (`DepthCeiling::selector`), named; the time base, the 1 GSa/s band hold, the offsets, the level and the position
/// are then judged at that depth.
#[cfg(test)]
fn own_target_within(
    m: &mut Model,
    limits: [Option<&OffsetLimits>; 4],
    shape: oos_hal::mho::first_frame::AcquisitionShape,
    stray_ready: bool,
    ceiling: oos_hal::mho::first_frame::DepthCeiling,
) -> Vec<&'static str> {
    target_with_offsets(m, limits, shape, stray_ready, ceiling, [None; 4])
}

fn target_with_offsets(
    m: &mut Model,
    limits: [Option<&OffsetLimits>; 4],
    shape: oos_hal::mho::first_frame::AcquisitionShape,
    stray_ready: bool,
    ceiling: oos_hal::mho::first_frame::DepthCeiling,
    offsets: [Option<f32>; 4],
) -> Vec<&'static str> {
    let direct = !m.mho_rate_held && selection(shape, m).direct_edge && m.acq == AcqMode::Normal;
    resolve_target(m, limits, shape, stray_ready, ceiling, offsets, direct)
}

fn resolve_target(
    m: &mut Model,
    limits: [Option<&OffsetLimits>; 4],
    shape: oos_hal::mho::first_frame::AcquisitionShape,
    stray_ready: bool,
    ceiling: oos_hal::mho::first_frame::DepthCeiling,
    offsets: [Option<f32>; 4],
    direct: bool,
) -> Vec<&'static str> {
    use crate::model::{tscales, TrigType};
    use oos_hal::mho::first_frame as ff;
    let mut back = Vec::new();
    let mut pin = |differs: bool, what: &'static str| {
        if differs {
            back.push(what);
        }
        differs
    };
    let selected = selection(shape, m);
    let active = |c: usize| selected.on[c];
    if pin(m.trig_src != selected.source || m.trig_ref.is_some() || m.trig_la.is_some(), "the trigger source") {
        let source = selected.source;
        if shape.lanes() != 1 {
            m.set_trigger_wave(crate::model::WaveId::Ch(source), false);
        } else {
            (m.trig_src, m.trig_ref, m.trig_la) = (source, None, None);
        }
    }
    for (c, k) in m.ch.iter_mut().enumerate() {
        let selected = active(c);
        let setting =
            if selected { ["CH1 off", "CH2 off", "CH3 off", "CH4 off"][c] } else { ["CH1", "CH2", "CH3", "CH4"][c] };
        if pin(k.on != selected, setting) {
            k.on = selected;
        }
    }
    if pin(!shape.supports_processing(own_processing(m)), "the acquisition mode") {
        m.acq = AcqMode::Normal;
    }
    if pin(m.trig_type != selected.trigger, "the trigger type") {
        m.trig_type = selected.trigger;
    }
    if pin(m.trig_when != selected.condition, "the pulse width condition") {
        m.trig_when = selected.condition;
    }
    let depths = crate::model::mdepths();
    let requested_depth = m.mdepth;
    let points = |i: usize| depths.get(i).map_or(0, |d| d.1);
    // a depth the lanes do not cover falls back to 10k in every mode before Average's limit is judged, so that a depth
    // set before Average is entered and one set in it end alike (a pair's 100M: 10k either way)
    if pin(
        m.mdepth != 0 && !shape.lane_mode().supported_depth(points(m.mdepth) as u32),
        "the memory depth for the active channels",
    ) {
        m.mdepth = depths.iter().position(|d| d.1 == ff::DEPTH as u64).unwrap_or(0);
    }
    let before_bound = m.mdepth;
    if m.acq == AcqMode::Average {
        let max = ff::average_depth_bound(shape.is_pair()) as u64;
        if pin(points(m.mdepth) > max, AVERAGE_BOUND_HOLD) {
            m.mdepth = depths.iter().position(|d| d.1 == max).unwrap_or(m.mdepth);
        }
    }
    let selector = depths.iter().position(|d| d.1 == u64::from(ceiling.selector()));
    if pin(points(m.mdepth) > u64::from(ceiling.points()), DEPTH_CEILING_HOLD) {
        m.mdepth = selector.unwrap_or(m.mdepth);
    }
    let ts = tscales();
    let cells = ff::RateCells::when(stray_ready, m.trig_type == TrigType::Edge, own_processing(m));
    let replaced_auto = m.mdepth == 0
        && ff::timebase_key(ts[m.tscale].into())
            .is_some_and(|fs| auto_within(ff::AUTO_DEPTH, fs, shape, cells, ceiling) != ff::AUTO_DEPTH);
    // Keep the decision for previews made before the next request merge.
    m.mho_rate_held = !direct || m.mdepth != requested_depth || replaced_auto;
    if m.mho_rate_held {
        pin(
            selection::guard_high_rate(m, shape, ceiling, stray_ready),
            "1 GSa/s requires a direct Normal Edge request",
        );
    }
    let depth = points(m.mdepth) as u32;
    // Auto keeps its record where it fits; above the ceiling the selector within it stands in, judged on its own.
    let at = |i: usize| {
        let timebase_fs = ff::timebase_key(ts[i] as f64)?;
        let depth = auto_within(depth, timebase_fs, shape, cells, ceiling);
        shape.view(&ff::Horizontal { timebase_fs, depth, delay_fs: 0 }, ff::Processing::Normal, cells).ok()
    };
    let mut step = m.tscale;
    let mut view = at(step);
    if view.is_none() {
        // An unsupported setting must not select the unqualified high-rate cell by fallback.
        let fallback = |i| at(i).is_some_and(|v| v.rate <= ff::RATE_MAX);
        if let Some(i) = nearest_timebase(&ts, m.tscale, fallback) {
            step = i;
            view = at(i);
        }
    }
    // A rejected mode can change the rate cells and the depth bound. Judge Normal from the original step
    // and depth: a provisional fallback must never become a direct request for 1 GSa/s.
    let processing = own_processing(m);
    let covered =
        processing != ff::Processing::Normal && view.is_some_and(|v| shape.view(&v.h, processing, cells).is_ok());
    if pin(m.acq != AcqMode::Normal && !covered, "the acquisition mode") {
        m.acq = AcqMode::Normal;
        m.mdepth = before_bound;
        back.retain(|&w| w != AVERAGE_BOUND_HOLD && w != DEPTH_CEILING_HOLD);
        back.extend(resolve_target(m, limits, shape, stray_ready, ceiling, offsets, false));
        return back;
    }
    if pin(step != m.tscale, "the time base (1k and Auto from 100 ns/div, up to 20 ms/div)") {
        m.mho_rate_held = true;
        m.tscale = step;
    }
    if pin(view.is_some_and(|v| v.h.depth != depth), AUTO_CEILING_HOLD) {
        m.mdepth = selector.unwrap_or(m.mdepth);
    }
    // The effective band follows the time base; the offset and level limits follow the band.
    let high = view.is_some_and(|v| v.rate == ff::SINGLE_HIGH_RATE);
    hold_inputs(m, limits, active, high, offsets, &mut pin);
    if let Some(v) = view {
        let limit = v.delay_limit();
        let delay = screen_position(m.delay, v.dt);
        if pin(delay.unsigned_abs() > limit as u64, "the horizontal position (the trigger point inside the record)") {
            m.delay = screen_delay(delay, v.dt, limit);
        }
    }
    if pin(m.la.on, "the logic analyser") {
        m.la.on = false;
    }
    if pin(m.segments != 0 && matches!(m.acq, AcqMode::Average | AcqMode::HiRes), "segmented acquisition") {
        m.segments = 0;
    }
    if m.acq == AcqMode::Average && pin(!m.avg_hw, "disabling FPGA Average") {
        m.avg_hw = true;
    }
    back
}

fn own_pulse(m: &Model) -> Result<oos_hal::mho::first_frame::Pulse, &'static str> {
    use crate::model::{Pol, WhenKind};
    use oos_hal::mho::first_frame::{Pulse, PulsePolarity, PulseWhen};
    // The model's binary32 seconds cannot represent 1 ns exactly. Round to the
    // nearest femtosecond before the integer TPU conversion.
    let fs = |s: f32| (f64::from(s) * 1e15).round() as i64;
    let (a, b) = (fs(m.trig_t1), fs(m.trig_t2));
    let (when, bounds) = match m.trig_when {
        WhenKind::Gt => (PulseWhen::Greater, (a, b)),
        WhenKind::Lt => (PulseWhen::Less, (b, a)),
        WhenKind::In => (PulseWhen::Within, (a, b)),
        _ => return Err("unsupported pulse width condition"),
    };
    let polarity = if m.trig_pol == Pol::Pos { PulsePolarity::Positive } else { PulsePolarity::Negative };
    Pulse::new(polarity, when, bounds)
}

/// What entering a mode sets: Average is the FPGA's. The depth stays as it is in every mode: Auto takes Auto's own
/// record at the time base, and an explicit depth stays (Average's provisional bound, `average_depth_bound`, then holds
/// a deeper one as a setting not applied while Average is applied, `own_target_within`). The stock application has
/// three entry rules here that OOS does not copy, since each makes the result depend on the order of the depth and the
/// mode, and none is a hardware limit: it takes 1k on entering High res from Auto and 10k on entering Average from Auto
/// (entry defaults, where Auto set in the mode keeps Auto; High res at 200 us/div then ran at 500 kSa/s instead of
/// Auto's 500 MSa/s), and it caps an explicit depth on entering Average at 10M (one input) or 1M (a pair), where its
/// setter in Average admits more.
fn own_mode_entry(m: &mut Model) {
    if m.acq == AcqMode::Average {
        m.avg_hw = true;
    }
}

fn own_processing(m: &Model) -> oos_hal::mho::first_frame::Processing {
    use oos_hal::mho::first_frame::{HighRes, Processing};
    match m.acq {
        AcqMode::Peak => Processing::Peak,
        AcqMode::HiRes => Processing::HighRes(if m.mho_hires_eight { HighRes::Eight } else { HighRes::Six }),
        AcqMode::Average => Processing::Average(m.avg_count),
        _ => Processing::Normal,
    }
}

fn edge_coupling(coupling: crate::model::TrigCoup) -> oos_hal::mho::first_frame::EdgeCoupling {
    use crate::model::TrigCoup;
    use oos_hal::mho::first_frame::EdgeCoupling;
    match coupling {
        TrigCoup::Dc => EdgeCoupling::Dc,
        TrigCoup::Ac => EdgeCoupling::Ac,
        TrigCoup::LfReject => EdgeCoupling::LfReject,
        TrigCoup::HfReject => EdgeCoupling::HfReject,
    }
}

/// A session request in seconds. Zero is the minimum alias used by the setup and SCPI interfaces.
/// Check incoming numbers before narrowing them to the screen's binary32 seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Holdoff(f64);

pub(crate) enum HoldoffError {
    Malformed,
    Range,
}

impl Holdoff {
    pub(crate) const MIN: Self = Self(oos_hal::mho::first_frame::HOLDOFF_FS as f64 / 1e15);
    const MAX: f64 = oos_hal::mho::first_frame::HOLDOFF_STOCK_MAX_FS as f64 / 1e15;
    const LIVE: f64 = oos_hal::mho::first_frame::HOLDOFF_LIVE_MAX_FS as f64 / 1e15;
    pub(crate) const BUDGET: &str = "holdoff exceeds the own capture wait budget (990 ms maximum)";

    /// Validate both SCPI and setup text before the settings row can round it to binary32.
    pub(crate) fn parse(text: &str) -> Result<Self, HoldoffError> {
        let seconds = text.parse::<f64>().map_err(|_| HoldoffError::Malformed)?;
        if !seconds.is_finite() && !text.contains(['e', 'E']) {
            return Err(HoldoffError::Malformed);
        }
        // A nonzero significand can underflow to zero. Only literal zero denotes the minimum.
        let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
        if seconds == 0.0 && mantissa.bytes().any(|b| matches!(b, b'1'..=b'9')) {
            return Err(HoldoffError::Range);
        }
        Self::new(seconds).ok_or(HoldoffError::Range)
    }

    pub(crate) fn new(seconds: f64) -> Option<Self> {
        if seconds == 0.0 {
            return Some(Self::MIN);
        }
        (Self::MIN.0..=Self::MAX).contains(&seconds).then_some(Self(seconds))
    }

    pub(crate) fn from_screen(seconds: f32) -> Option<Self> {
        if seconds == Self::MIN.0 as f32 {
            Some(Self::MIN)
        } else if seconds == Self::LIVE as f32 {
            Some(Self(Self::LIVE))
        } else {
            Self::new(seconds.into())
        }
    }

    pub(crate) fn held(self) -> bool {
        self.0 > Self::LIVE
    }

    pub(crate) fn effective(self) -> f32 {
        self.0.min(Self::LIVE) as f32
    }

    /// The settings row's first step is zero, followed by 100 ns.
    pub(crate) fn ladder_value(self) -> f32 {
        if self == Self::MIN {
            0.0
        } else {
            self.0 as f32
        }
    }
}

/// The owner receives effective seconds only. Accept the screen representations of both endpoints
/// and reject a request beyond the wait budget even if the screen's checks were missed.
fn own_holdoff(seconds: f64) -> Result<i64, &'static str> {
    use oos_hal::mho::first_frame as ff;
    let request =
        if seconds == f64::from(seconds as f32) { Holdoff::from_screen(seconds as f32) } else { Holdoff::new(seconds) }
            .ok_or("holdoff outside the stock range (8 ns to 10 s)")?;
    if request.held() {
        return Err(Holdoff::BUDGET);
    }
    let fs = (request.0 * 1e15).round() as i64;
    ff::check_holdoff(fs)?;
    Ok(fs / ff::CLOCK_CYCLE_FS * ff::CLOCK_CYCLE_FS)
}

/// The vertical settings of the active inputs and the trigger level within the limits of the band each input acquires
/// with: 20 MHz on every input at 1 GSa/s (`high`), else its own. The requested limits stay in `ch[n].bw`, of inactive
/// inputs too; the hold is `bw_held`, which names a request wider than 20 MHz when it starts.
fn hold_inputs(
    m: &mut Model,
    limits: [Option<&OffsetLimits>; 4],
    active: impl Fn(usize) -> bool,
    high: bool,
    offsets: [Option<f32>; 4],
    pin: &mut impl FnMut(bool, &'static str) -> bool,
) {
    let trig_coup = m.trig_coupling();
    for (c, k) in m.ch.iter_mut().enumerate() {
        let coupling = Selection::coupling(k.coupling);
        if pin(k.coupling != coupling, "50 Ohm") {
            k.coupling = coupling;
        }
        if !active(c) {
            continue;
        }
        let Some((offset, scale, probe)) = hold_vertical(k, limits[c], high, offsets[c], pin) else {
            // Until the owner accepts the gain and band there is no
            // bounded offset from which to derive a trigger interval.
            continue;
        };
        if c == m.trig_src {
            let (lo, hi) = edge_coupling(trig_coup).level_limits(offset, scale);
            let level = screen_nv(m.trig_level as f64 / probe);
            let why = if trig_coup == crate::model::TrigCoup::Ac {
                "the AC trigger level beyond 4.5 divisions of zero"
            } else {
                "the trigger level beyond 4.5 divisions of the screen's centre"
            };
            if pin(!(lo..=hi).contains(&level), why) {
                m.trig_level = (level.clamp(lo, hi) as f64 / 1e9 * probe) as f32;
            }
        }
    }
    let wider = m.ch.iter().any(|k| k.bw != crate::model::BW_20M);
    pin(high && !m.bw_held && wider, "wider bandwidth at 1 GSa/s (20 MHz only)");
    m.bw_held = high;
}

fn hold_vertical(
    k: &mut crate::model::Channel,
    limits: Option<&OffsetLimits>,
    high: bool,
    requested: Option<f32>,
    pin: &mut impl FnMut(bool, &'static str) -> bool,
) -> Option<(i64, i64, f64)> {
    use crate::model::VSCALES;
    use oos_hal::mho::first_frame as ff;
    let v = VSCALES[k.vscale] as f64 * k.vfine as f64;
    let scale = ff::grid_key(v).unwrap_or_else(|| {
        let ladder = oos_hal::mho::board::scale_ladder();
        let nv = ladder.iter().copied().find(|&s| s as f64 >= v * 1e9).unwrap_or(ff::SCALE_MAX_NV);
        pin(
            true,
            if v * 1e9 < ff::SCALE_MIN_NV as f64 {
                "the scale below 1 mV/div"
            } else {
                "the scale off the 1 MOhm grid"
            },
        );
        set_scale(k, nv);
        nv
    });
    let supported = Selection::band(true, k.bw);
    if pin(k.bw != supported, "the bandwidth limit (20 MHz only)") {
        k.bw = supported;
    }
    let probe = (k.probe as f64).max(1e-9);
    let band = usize::from(high || k.bw == crate::model::BW_20M);
    let limit = match limits {
        Some(l) => l[band].iter().find(|x| x.0 == scale).and_then(|x| x.1),
        None => Some(ff::nominal_offset_limit_nv(scale)),
    };
    // A refused calibration remains for the owner to refuse. Never use
    // a nominal limit in place of a missing entry in a unit table.
    let limit = limit.filter(|&v| v >= 0)?;
    let asked = requested.unwrap_or(k.offset);
    let effective = limited_offset(asked, probe, limit);
    pin(effective != k.offset && effective != asked, "the offset beyond the scale's range");
    k.offset = effective;
    Some((screen_nv(k.offset as f64 / probe), scale, probe))
}

fn limited_offset(asked: f32, probe: f64, limit: i64) -> f32 {
    if screen_nv(f64::from(asked) / probe).unsigned_abs() <= limit as u64 {
        return asked;
    }
    endpoint(limit / 1000 * 1000, probe, true).copysign(asked)
}

// Choose the adjacent inward float if the endpoint rounds outside the owner's integer range.
fn endpoint(nv: i64, probe: f64, upper: bool) -> f32 {
    let value = (nv as f64 / 1e9 * probe) as f32;
    let read = screen_nv(f64::from(value) / probe);
    if upper && read > nv {
        value.next_down()
    } else if !upper && read < nv {
        value.next_up()
    } else {
        value
    }
}

/// Mho::want floors the probe at 1e-9. Even the widest gain range
/// must have finite endpoints at the tip.
pub(crate) fn valid_probe(probe: f32) -> bool {
    use oos_hal::mho::first_frame::{nominal_offset_limit_nv, SCALE_MAX_NV};
    let max = nominal_offset_limit_nv(SCALE_MAX_NV) as f32 / 1e9;
    probe >= 1e-9 && (max * probe).is_finite()
}

/// A demo has no unit calibration. Show the data sheet range at its
/// displayed gain, without applying any of the live acquisition holds.
pub(crate) fn demo_offsets(m: &mut Model, offsets: [Option<f32>; 4], changed: [bool; 4]) {
    for (i, k) in m.ch.iter_mut().enumerate() {
        if !changed[i] {
            continue;
        }
        let scale = screen_nv(f64::from(crate::model::VSCALES[k.vscale] * k.vfine));
        let limit = oos_hal::mho::first_frame::nominal_offset_limit_nv(scale);
        k.offset = limited_offset(offsets[i].unwrap_or(k.offset), f64::from(k.probe).max(1e-9), limit);
    }
}

/// Where the frames of the panel MCU are written, for owners who try the panel (docs/mho.md); it stops at `LOG_MAX`.
#[cfg(all(target_os = "linux", not(test)))]
const PANEL_LOG: &str = "/tmp/oos-panel.log";
#[cfg(all(target_os = "linux", not(test)))]
const LOG_MAX: u64 = 1 << 20;

/// One line per frame (`frame cmd data`) and per run of skipped bytes (`skipped` and the bytes), with the time.
#[cfg(all(target_os = "linux", not(test)))]
fn log_panel(pieces: &[panel::Piece]) {
    use std::io::Write;
    if pieces.is_empty() || std::fs::metadata(PANEL_LOG).is_ok_and(|m| m.len() > LOG_MAX) {
        return;
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut text = String::new();
    let mut skipped = Vec::new();
    for p in pieces {
        match p {
            panel::Piece::Skipped(x) => skipped.push(format!("{:02x}", x)),
            panel::Piece::Frame(c, d) => {
                if !skipped.is_empty() {
                    text += &format!("{}.{:03} skipped {}\n", t.as_secs(), t.subsec_millis(), skipped.join(" "));
                    skipped.clear();
                }
                text += &format!("{}.{:03} frame {:02x} {:02x}\n", t.as_secs(), t.subsec_millis(), c, d);
            }
        }
    }
    if !skipped.is_empty() {
        text += &format!("{}.{:03} skipped {}\n", t.as_secs(), t.subsec_millis(), skipped.join(" "));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(PANEL_LOG) {
        let _ = f.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Slope, TrigCoup, TrigType};

    // Break it catches: every shape taking the square's limit again, or a limit in the wrong place of AFG_WAVES.
    #[test]
    fn the_generator_limit_follows_the_shape() {
        let m = oos_hal::model::platform().limits.afg_max_hz;
        for (wave, hz) in [(0, m.sine), (1, m.square), (2, m.ramp), (3, m.pulse), (4, m.noise), (5, m.dc), (6, m.arb)] {
            let g = GenCh { wave, ..GenCh::STANDARD };
            assert_eq!(Mho.gen_max_hz(&g), hz, "{}", crate::model::AFG_WAVES[wave]);
        }
        // the limits measured on a unit (issue #4): a sine to 100 MHz, the other shapes to 25 MHz
        assert!(m.sine >= 100e6 && m.square >= 25e6 && m.ramp >= 25e6 && m.pulse >= 25e6);
        assert!(m.sine > m.square);
    }

    fn at(v: f32) -> usize {
        crate::model::VSCALES.iter().position(|&x| x == v).unwrap()
    }

    #[test]
    fn holdoff_keeps_the_stock_minimum_and_the_binary32_screen_limit() {
        use oos_hal::mho::first_frame as ff;
        for seconds in [0.0, 8e-9, f64::from(8e-9f32)] {
            assert_eq!(own_holdoff(seconds), Ok(ff::HOLDOFF_FS));
        }
        assert_eq!(own_holdoff(f64::from(0.99f32)), Ok(ff::HOLDOFF_LIVE_MAX_FS));
        assert_eq!(own_holdoff(0.001_500_001), own_holdoff(0.0015), "both requests encode the same tick");
        for seconds in [1e-9, 0.991, 10.1, -0.01, f64::NAN] {
            assert!(own_holdoff(seconds).is_err());
        }
        let min = 8e-9f32;
        let live = 0.99f32;
        assert!(Holdoff::from_screen(min.next_down()).is_none());
        assert_eq!(Holdoff::from_screen(min.next_up()).unwrap().effective(), min.next_up());
        assert_eq!(own_holdoff(min.next_up().into()), Ok(ff::HOLDOFF_FS));
        assert_eq!(Holdoff::from_screen(live.next_down()).unwrap().effective(), live.next_down());
        assert!(!Holdoff::from_screen(live).unwrap().held());
        assert!(Holdoff::from_screen(live.next_up()).unwrap().held());
        assert!(own_holdoff(live.next_down().into()).unwrap() < ff::HOLDOFF_LIVE_MAX_FS);
        assert!(own_holdoff(live.next_up().into()).is_err());
        for seconds in [10f32.next_down(), 10.0] {
            assert_eq!(Holdoff::from_screen(seconds).unwrap().effective(), live);
        }
        assert!(Holdoff::from_screen(10f32.next_up()).is_none());
    }

    #[test]
    fn only_a_calibrated_single_normal_input_can_select_one_gigasample() {
        let timebase = |seconds| crate::model::tscales().iter().position(|&t| t == seconds).unwrap();
        let fast = timebase(1e-6);
        let faster = timebase(5e-7);
        for mask in [1u32, 2, 4, 8, 9, 15] {
            let shape = own_shape(mask, mask.trailing_zeros() as usize);
            let mut m = Model {
                trig_src: shape.trigger().index(),
                mdepth: crate::model::mdepths().iter().position(|&(_, d)| d == 10_000).unwrap(),
                ..Model::default()
            };
            for ready in [false, true] {
                m.tscale = fast;
                for k in &mut m.ch {
                    k.bw = crate::model::BW_AUTO;
                }
                let held = own_target_with_stray(&mut m, [None; 4], shape, ready);
                assert_eq!(m.tscale, fast, "the time base stays");
                if ready && shape.lanes() == 1 {
                    assert!(held.contains(&"wider bandwidth at 1 GSa/s (20 MHz only)"));
                    assert!((0..4).all(|c| m.effective_bw(c) == crate::model::BW_20M));
                    assert!(m.ch.iter().all(|k| k.bw == crate::model::BW_AUTO), "the requests stay");
                    // stock's 2 GSa/s at 500 ns/div: 500 MSa/s, never the 1 GSa/s cell by fallback
                    m.tscale = faster;
                    own_target_with_stray(&mut m, [None; 4], shape, ready);
                    assert_eq!((m.tscale, m.bw_held), (faster, false), "500 MSa/s with the full bandwidth");
                } else {
                    let band_or_time = |h: &&str| h.contains("1 GSa/s") || h.starts_with("the time base");
                    assert!(!m.bw_held && !held.iter().any(band_or_time), "500 MSa/s, full bandwidth: {held:?}");
                }
            }
        }
    }

    // Break it catches: a setting the own start does not cover left at the screen's value, one put back but not named,
    // a covered one (a scale of the grid, the probe ratio, AC, GND, the 20 MHz limit, the sweep) put back, a scale off
    // the grid or below 1 mV/div kept, 50 Ohm or another bandwidth limit kept.
    #[test]
    fn the_own_target_holds_what_the_start_does_not_cover_and_names_it() {
        let mut m = Model::default();
        let back = own_target(&mut m, None);
        for what in ["CH1", "CH4 off", "the trigger source"] {
            assert!(back.contains(&what), "{}: {:?}", what, back);
        }
        let fixed = m.clone();
        assert!(own_target(&mut m, None).is_empty());
        assert_eq!(m, fixed);
        let k = &mut m.ch[3];
        (k.vscale, k.vfine, k.probe, k.coupling, k.bw, k.offset) = (at(0.1), 1.0, 10.0, Coupling::Ac, 2, 0.0);
        m.trig_level = 0.0;
        m.trig_mode = TrigMode::Single;
        assert!(own_target(&mut m, None).is_empty(), "covered: 100 mV/div, probe 10, AC, 20 MHz, SINGLE");
        m.ch[3].coupling = Coupling::Gnd;
        assert!(own_target(&mut m, None).is_empty(), "GND");
        m.ch[3].coupling = Coupling::Dc50;
        assert_eq!(own_target(&mut m, None), ["50 Ohm"]);
        assert_eq!(m.ch[3].coupling, Coupling::Dc);
        m.ch[3].bw = 4;
        assert_eq!(own_target(&mut m, None), ["the bandwidth limit (20 MHz only)"]);
        assert_eq!(m.ch[3].bw, crate::model::BW_AUTO);
        (m.ch[3].vscale, m.ch[3].vfine) = (at(500e-6), 1.0);
        assert_eq!(own_target(&mut m, None), ["the scale below 1 mV/div"]);
        assert_eq!(crate::model::VSCALES[m.ch[3].vscale] * m.ch[3].vfine, 1e-3);
        (m.ch[3].vscale, m.ch[3].vfine) = (at(0.05), 1.013);
        assert_eq!(own_target(&mut m, None), ["the scale off the 1 MOhm grid"]);
        let v = crate::model::VSCALES[m.ch[3].vscale] as f64 * m.ch[3].vfine as f64;
        assert_eq!(oos_hal::mho::first_frame::grid_key(v), Some(51_000_000), "the first key above 50.65 mV/div");
        m.ch[1].on = true;
        m.mdepth = crate::model::mdepths().iter().position(|&(_, d)| d == 10_000).unwrap();
        m.tscale = crate::model::tscales().iter().position(|&t| t == 1e-6).unwrap();
        m.trig_type = TrigType::Runt;
        m.slope = Slope::Fall;
        m.trig_coup = TrigCoup::HfReject;
        m.trig_nrej = true;
        m.acq = AcqMode::Peak;
        m.la.on = true;
        let back = own_target(&mut m, None);
        for what in ["CH2", "the acquisition mode", "the trigger type", "the logic analyser"] {
            assert!(back.contains(&what), "{}: {:?}", what, back);
        }
        assert_eq!(m.slope, Slope::Fall);
        assert_eq!(m.trig_coupling(), TrigCoup::HfReject);
        assert!(m.trig_nrej);
        // 1 us/div at 10k: Normal at 500 MSa/s keeps the time base; Peak keeps stock's 1 GSa/s, which it does not take
        assert_eq!(m.acq, AcqMode::Normal);
        assert_eq!(crate::model::tscales()[m.tscale], 1e-6, "the time base stays");
        assert_eq!(crate::model::mdepths()[m.mdepth].1, 10_000);
    }

    // Break it catches: High res entered from Auto taking 1k (the stock application's entry default), a profile not
    // taking effect in High res.
    #[test]
    fn high_res_entry_from_auto_keeps_auto_and_both_profiles() {
        use oos_hal::mho::first_frame::{HighRes, Processing};
        let mut m = Model::default();
        own_target(&mut m, None);
        m.mdepth = 0;
        m.acq = AcqMode::HiRes;
        own_mode_entry(&mut m);
        assert_eq!(m.mdepth, 0, "Auto stays");
        for (eight, profile) in [(false, HighRes::Six), (true, HighRes::Eight)] {
            m.mho_hires_eight = eight;
            assert!(!own_target(&mut m, None).contains(&"the acquisition mode"));
            assert_eq!(own_processing(&m), Processing::HighRes(profile));
        }
    }

    #[test]
    fn a_three_input_start_holds_its_mask_but_accepts_any_active_trigger() {
        let mut m = Model::default();
        let shape = own_shape(0b1110, 1);
        m.ch[0].on = true;
        m.ch[3].on = false;
        m.trig_src = 3;
        let held = own_target_shape(&mut m, [None; 4], shape);
        assert!(held.contains(&"CH1"));
        assert!(held.contains(&"CH4 off"));
        assert_eq!(m.trig_src, 3);
        assert_eq!(m.ch.each_ref().map(|c| c.on), [false, true, true, true]);
        m.trig_src = 0;
        assert!(own_target_shape(&mut m, [None; 4], shape).contains(&"the trigger source"));
        assert_eq!(m.trig_src, 1);
    }

    #[test]
    fn a_four_lane_start_rejects_average_without_reducing_normal_depth() {
        let mut m = Model::default();
        let shape = own_shape(15, 0);
        m.mdepth = crate::model::mdepths().iter().position(|d| d.1 == 25_000_000).unwrap();
        m.tscale = crate::model::tscales().iter().position(|&s| s == 0.01).unwrap();
        let before = (m.mdepth, m.tscale);
        m.acq = AcqMode::Average;
        assert!(own_target_shape(&mut m, [None; 4], shape).contains(&"the acquisition mode"));
        assert_eq!((m.mdepth, m.tscale, m.acq), (before.0, before.1, AcqMode::Normal));
    }

    #[test]
    fn the_pair_holds_the_mask_and_keeps_each_triggers_own_level() {
        use crate::model::WaveId;
        let mut m = Model::default();
        let pair = own_shape(9, 0);
        own_target_shape(&mut m, [None; 4], pair);
        m.set_trigger_wave(WaveId::Ch(0), false);
        m.trig_level = 0.02;
        m.set_trigger_wave(WaveId::Ch(3), false);
        m.trig_level = 0.03;
        m.set_trigger_wave(WaveId::Ref(0), false);
        m.trig_level = 0.01;
        m.ch[0].on = false;
        m.ch[1].on = true;
        m.ch[3].coupling = Coupling::Dc50;
        let held = own_target_shape(&mut m, [None; 4], pair);
        for name in ["CH1 off", "CH2", "50 Ohm", "the trigger source"] {
            assert!(held.contains(&name), "{held:?}");
        }
        assert_eq!(m.ch.each_ref().map(|c| c.on), [true, false, false, true]);
        assert_eq!(m.trigger_wave(), WaveId::Ch(0));
        assert_eq!(m.trig_level, 0.02);
        m.set_trigger_wave(WaveId::Ch(3), false);
        assert_eq!(m.trig_level, 0.03);
        m.set_trigger_wave(WaveId::Ch(1), false);
        own_target_shape(&mut m, [None; 4], pair);
        assert_eq!(m.trigger_wave(), WaveId::Ch(0));
        assert_eq!(m.trig_level, 0.02);
    }

    // Break it catches: a covered time base, depth or position put back, one not covered left at the screen's value or
    // put elsewhere than at the nearest covered time base of the depth or the position's limit, Auto or a depth beyond
    // 1M kept, the position's limit not the time base's and depth's, a clamped position that the next look moves again.
    #[test]
    fn the_time_base_depth_and_position_are_the_screens_where_covered() {
        let ts = crate::model::tscales();
        let step = |t: f32| ts.iter().position(|&x| x == t).unwrap();
        let depth = |d: u64| crate::model::mdepths().iter().position(|x| x.1 == d).unwrap();
        let mut m = Model::default();
        own_target(&mut m, None);
        // also a fraction of a sample per pixel at stock's rate: 1k at 500 ns/div (125 MSa/s) and 1 us/div (50 MSa/s),
        // 10k at 5 us/div (125 MSa/s, a window of 7000 points)
        for (t, d) in [
            (200e-9, 1000),
            (500e-9, 1000),
            (1e-6, 1000),
            (2e-6, 10_000),
            (5e-6, 10_000),
            (20e-6, 100_000),
            (500e-6, 1_000_000),
            (20e-3, 10_000),
            // stock's 1, 2 or 4 GSa/s, taken at 500 MSa/s
            (100e-9, 1000),
            (1e-6, 10_000),
            (200e-6, 10_000_000),
            (2e-6, 1_000_000),
            (1e-9, 100_000_000),
        ] {
            (m.tscale, m.mdepth, m.delay) = (step(t), depth(d), 0.0);
            assert!(own_target(&mut m, None).is_empty(), "{} s/div at {}", t, d);
        }
        (m.tscale, m.mdepth) = (step(200e-6), depth(10_000_000));
        m.mdepth = 0;
        assert!(own_target(&mut m, None).is_empty(), "Auto");
        let time_base = ["the time base (1k and Auto from 100 ns/div, up to 20 ms/div)"];
        (m.tscale, m.mdepth) = (step(50e-9), depth(1000));
        assert_eq!(own_target(&mut m, None), time_base);
        assert_eq!(ts[m.tscale], 100e-9, "1k: a capture's frames beyond one read at 50 ns/div");
        (m.tscale, m.mdepth) = (step(50e-3), depth(10_000));
        assert_eq!(own_target(&mut m, None), time_base);
        assert_eq!(ts[m.tscale], 20e-3, "beyond 20 ms/div");
        // the position: within 5 divisions less a sample of the centre
        (m.tscale, m.mdepth, m.delay) = (step(2e-6), depth(10_000), -4e-6);
        assert!(own_target(&mut m, None).is_empty());
        m.delay = 9.998e-6;
        assert!(own_target(&mut m, None).is_empty(), "10 us less 2 ns");
        for wide in [10e-6f32, -12e-6, 1.0] {
            m.delay = wide;
            assert_eq!(own_target(&mut m, None), ["the horizontal position (the trigger point inside the record)"]);
            assert!((m.delay.abs() - 9.998e-6).abs() < 1e-12 && m.delay.signum() == wide.signum(), "{}", m.delay);
            assert!(own_target(&mut m, None).is_empty(), "the clamped position stays");
        }
        assert_eq!(
            (whole_samples(-4_000_000_001, 2_000_000), whole_samples(4_000_999_999, 2_000_000)),
            (-4_000_000_000, 4_000_000_000)
        );
        assert_eq!(
            (whole_samples(1_000_000, 2_000_000), whole_samples(-1_000_000, 2_000_000)),
            (2_000_000, -2_000_000)
        );
        assert_eq!((whole_samples(i64::MAX, 2), whole_samples(0, 0)), (i64::MAX, 0));
    }

    fn ceiling(lanes: u32, points: u64) -> oos_hal::mho::first_frame::DepthCeiling {
        use oos_hal::mho::first_frame::{DepthCeiling, LaneMode};
        let layout = [LaneMode::Single, LaneMode::Pair, LaneMode::Quad][[0, 0, 1, 1, 2][lanes as usize]];
        DepthCeiling::new(layout, points)
    }

    // Break it catches: a depth above a lowered memory limit kept (explicit, Auto's prepared record, the 10k
    // fallback of a depth the lanes do not cover), not named, or put on a depth off the ladder or other than the
    // deepest within the limit; Auto given up where its record fits; anything changed at the standard limits.
    #[test]
    fn the_depth_is_held_within_the_units_memory_limit_for_every_layout() {
        use oos_hal::mho::first_frame as ff;
        let ts = crate::model::tscales();
        let depths = crate::model::mdepths();
        let step = |t: f32| ts.iter().position(|&x| x == t).unwrap();
        let at = |d: u64| depths.iter().position(|x| x.1 == d).unwrap();
        let standard = oos_hal::model::Limits::standard();
        for mask in 1u32..=15 {
            for source in (0..4).filter(|c| mask & (1 << c) != 0) {
                let shape = own_shape(mask, source);
                let lanes = shape.lanes();
                for choice in [0, 1000, 10_000, 100_000, 1_000_000, 10_000_000, 100_000_000] {
                    let fresh = || {
                        let mut m = Model { trig_src: source, ..Model::default() };
                        own_target_within(&mut m, [None; 4], shape, false, shape.depth_ceiling(&standard));
                        (m.tscale, m.mdepth) = (step(200e-6), at(choice));
                        m
                    };
                    let covered = if choice != 0 && !shape.lane_mode().supported_depth(choice as u32) {
                        ff::DEPTH as u64
                    } else {
                        choice
                    };
                    // the standard limits: what the lanes cover, as before
                    let mut m = fresh();
                    let before = own_target_with_stray(&mut m.clone(), [None; 4], shape, false);
                    let held = own_target_within(&mut m, [None; 4], shape, false, shape.depth_ceiling(&standard));
                    assert_eq!(held, before);
                    assert!(!held.contains(&DEPTH_CEILING_HOLD) && !held.contains(&AUTO_CEILING_HOLD));
                    for points in [1000, 2500, 10_000, 99_999, 100_000, 1_000_000] {
                        let limit = ceiling(lanes, points);
                        let mut m = fresh();
                        let held = own_target_within(&mut m, [None; 4], shape, false, limit);
                        let h = ff::Horizontal {
                            timebase_fs: ff::timebase_key(ts[m.tscale] as f64).unwrap(),
                            depth: depths[m.mdepth].1 as u32,
                            delay_fs: 0,
                        };
                        let v = shape.view_within(&h, ff::Processing::Normal, ff::RateCells::STANDARD, limit);
                        assert!(v.is_ok(), "{mask} {source} {choice} {points}: {v:?}");
                        assert!(ff::DEPTHS.contains(&h.depth) || h.depth == ff::AUTO_DEPTH);
                        let selector = u64::from(limit.selector());
                        let named = |what| held.contains(&what);
                        if covered > points {
                            assert!(named(DEPTH_CEILING_HOLD), "{mask} {choice} {points}: {held:?}");
                            assert_eq!(depths[m.mdepth].1, selector);
                        } else if covered == 0 && points < 1_000_000 {
                            assert!(named(AUTO_CEILING_HOLD), "{mask} {points}: {held:?}");
                            assert_eq!(depths[m.mdepth].1, selector);
                        } else {
                            assert!(
                                !named(DEPTH_CEILING_HOLD) && !named(AUTO_CEILING_HOLD),
                                "{mask} {choice} {points}"
                            );
                            assert_eq!(depths[m.mdepth].1, covered, "Auto and a depth within the limit stay");
                        }
                        assert!(own_target_within(&mut m, [None; 4], shape, false, limit).is_empty(), "settled");
                    }
                }
            }
        }
    }

    // Break it catches: the selector judged at the time base, the 1 GSa/s band hold and the position of the depth it
    // replaced; the fallback of a depth the lanes do not cover or Average's Auto left above the limit.
    #[test]
    fn a_held_depth_re_evaluates_the_time_base_band_and_position() {
        let ts = crate::model::tscales();
        let depths = crate::model::mdepths();
        let step = |t: f32| ts.iter().position(|&x| x == t).unwrap();
        let at = |d: u64| depths.iter().position(|x| x.1 == d).unwrap();
        let single = own_shape(1, 0);
        // Auto at 100 us/div is 1M at 1 GSa/s, held at 20 MHz; 1k there is 1 MSa/s, its band released
        let mut m = Model { tscale: step(100e-6), mdepth: 0, ..Model::default() };
        own_target_within(&mut m, [None; 4], single, true, ceiling(1, 100_000_000));
        assert!(m.bw_held);
        m.delay = 499.5e-6;
        let held = own_target_within(&mut m, [None; 4], single, true, ceiling(1, 1000));
        assert!(held.contains(&AUTO_CEILING_HOLD), "{held:?}");
        assert_eq!((ts[m.tscale], depths[m.mdepth].1, m.bw_held), (100e-6, 1000, false));
        assert!(held.contains(&"the horizontal position (the trigger point inside the record)"), "{held:?}");
        // 10k at 1 us/div is 1 GSa/s; 1k there is 50 MSa/s, a fraction of a sample per pixel: the time base stays, the
        // band released
        let mut m = Model { tscale: step(1e-6), mdepth: at(10_000), ..Model::default() };
        own_target_within(&mut m, [None; 4], single, true, ceiling(1, 100_000_000));
        assert!(m.bw_held);
        let held = own_target_within(&mut m, [None; 4], single, true, ceiling(1, 1000));
        assert!(held.contains(&DEPTH_CEILING_HOLD) && !held.iter().any(|h| h.starts_with("the time base")), "{held:?}");
        assert_eq!((ts[m.tscale], depths[m.mdepth].1, m.bw_held), (1e-6, 1000, false));
        // Auto at 2 us/div is 10k at 500 MSa/s (the initial rate of 4 GSa/s is not admitted): the time base stays;
        // above a 1k limit 1k at 50 MSa/s is judged there and the time base stays
        let mut m = Model { tscale: step(2e-6), mdepth: 0, ..Model::default() };
        let held = own_target_within(&mut m, [None; 4], single, false, ceiling(1, 100_000_000));
        assert_eq!((ts[m.tscale], m.mdepth), (2e-6, 0), "{held:?}");
        let mut m = Model { tscale: step(2e-6), mdepth: 0, ..Model::default() };
        let held = own_target_within(&mut m, [None; 4], single, false, ceiling(1, 1000));
        assert_eq!((ts[m.tscale], depths[m.mdepth].1), (2e-6, 1000));
        assert!(held.contains(&AUTO_CEILING_HOLD) && !held.iter().any(|h| h.starts_with("the time base")), "{held:?}");
        // a depth the pair does not cover falls back to 10k, then to the limit
        let pair = own_shape(9, 0);
        for (points, depth) in [(50_000_000, 10_000), (1000, 1000)] {
            let mut m = Model { tscale: step(20e-3), mdepth: at(100_000_000), ..Model::default() };
            own_target_within(&mut m, [None; 4], pair, false, ceiling(2, points));
            assert_eq!(depths[m.mdepth].1, depth);
        }
        // Average's entry from Auto keeps Auto; Auto's record above a 1k limit takes 1k, as in Normal
        for (points, depth) in [(100_000_000, 0), (1000, 1000)] {
            let mut m = Model { tscale: step(200e-6), mdepth: 0, acq: AcqMode::Average, ..Model::default() };
            own_mode_entry(&mut m);
            assert_eq!(m.mdepth, 0, "the entry keeps Auto");
            let held = own_target_within(&mut m, [None; 4], single, false, ceiling(1, points));
            assert_eq!(
                (depths[m.mdepth].1, m.acq, held.contains(&AUTO_CEILING_HOLD)),
                (depth, AcqMode::Average, points == 1000),
                "{held:?}"
            );
        }
        // Average's entry keeps an explicit depth; one above the provisional bound is then held at it and named, one
        // the pair's lanes do not cover falls back to 10k first
        const BOUND: &str = "the Average depth (provisional bound)";
        const LANES: &str = "the memory depth for the active channels";
        for (shape, lanes, asked, depth, why) in [
            (single, 1, 10_000_000, 10_000_000, None),
            (single, 1, 100_000_000, 50_000_000, Some(BOUND)),
            (pair, 2, 1_000_000, 1_000_000, None),
            (pair, 2, 10_000_000, 10_000_000, None),
            (pair, 2, 50_000_000, 25_000_000, Some(BOUND)),
            (pair, 2, 100_000_000, 10_000, Some(LANES)),
        ] {
            let mut m = Model { tscale: step(20e-3), mdepth: at(asked), acq: AcqMode::Average, ..Model::default() };
            for (c, k) in m.ch.iter_mut().enumerate() {
                k.on = shape.mask() & (1 << c) != 0;
            }
            own_mode_entry(&mut m);
            assert_eq!(depths[m.mdepth].1, asked, "the entry keeps {asked}");
            let held = own_target_within(&mut m, [None; 4], shape, false, ceiling(lanes, 100_000_000));
            assert_eq!((depths[m.mdepth].1, m.acq), (depth, AcqMode::Average), "{asked}: {held:?}");
            assert!(why.map_or(held.is_empty(), |w| held.contains(&w)), "{asked}: {held:?}");
        }
    }

    // Break it catches: an offset or level within the scale's limits put back, one beyond them left or set elsewhere
    // than at the limit, the limits not following the scale, the bandwidth, the probe ratio or the thread's table, a
    // refused record's offset clamped, a screen scale not set back to its grid key.
    #[test]
    fn the_offset_and_level_are_the_screens_within_the_scales_limits() {
        let mut m = Model::default();
        own_target(&mut m, None);
        let k = &mut m.ch[3];
        (k.vscale, k.vfine, k.probe, k.offset) = (at(0.05), 1.0, 1.0, -0.15);
        m.trig_level = 0.15;
        assert!(own_target(&mut m, None).is_empty(), "the bench's setting");
        (m.ch[3].offset, m.trig_level) = (-1.5, 1.0);
        assert_eq!(own_target(&mut m, None), ["the offset beyond the scale's range"]);
        assert_eq!((m.ch[3].offset, m.trig_level), (-1.0, 1.0));
        (m.ch[3].vscale, m.ch[3].offset, m.trig_level) = (at(0.1), -5.0, 5.4);
        assert!(own_target(&mut m, None).is_empty(), "±10 V at 100 mV/div, the level within 4.5 divisions");
        m.trig_level = 5.5;
        assert_eq!(own_target(&mut m, None), ["the trigger level beyond 4.5 divisions of the screen's centre"]);
        assert!((m.trig_level - 5.45).abs() < 1e-6, "{}", m.trig_level);
        // probe 10: the screen's volts at the tip, the limits at the input
        (m.ch[3].probe, m.ch[3].offset, m.trig_level) = (10.0, -50.0, 54.0);
        assert!(own_target(&mut m, None).is_empty());
        m.ch[3].offset = -150.0;
        assert_eq!(own_target(&mut m, None)[0], "the offset beyond the scale's range");
        assert_eq!(m.ch[3].offset, -100.0);
        // the thread's table: its limit, or none for a refused record
        (m.ch[3].vscale, m.ch[3].probe, m.ch[3].offset, m.trig_level) = (at(0.05), 1.0, -1.5, 1.5);
        let table = [vec![(50_000_000, Some(2_000_000_000))], vec![(50_000_000, None)]];
        assert!(own_target(&mut m, Some(&table)).is_empty(), "the table's 2 V");
        (m.ch[3].offset, m.trig_level) = (-2.5, 2.0);
        assert_eq!(own_target(&mut m, Some(&table)), ["the offset beyond the scale's range"]);
        assert_eq!(m.ch[3].offset, -2.0);
        (m.ch[3].bw, m.ch[3].offset, m.trig_level) = (2, -3.0, 3.0);
        assert!(own_target(&mut m, Some(&table)).is_empty(), "20 MHz: the record refused, the thread says so");
        let s = oos_hal::mho::first_frame::Settings {
            offset_nv: screen_nv(-0.15),
            level_nv: screen_nv(-0.075),
            sweep: oos_hal::mho::first_frame::Sweep::Auto,
            vertical: oos_hal::mho::first_frame::FIRST,
        };
        assert!(oos_hal::mho::first_frame::check_settings(&s, 1_000_000_000).is_ok());
        assert_eq!(screen_nv(0.123_456_7), 123_457_000);
    }

    // Break it catches: a key of the grid that the screen's scale and fine factor do not give back.
    #[test]
    fn every_scale_of_the_grid_is_a_screen_scale() {
        let mut k = Model::default().ch[3].clone();
        for nv in oos_hal::mho::board::scale_ladder() {
            set_scale(&mut k, nv);
            let v = crate::model::VSCALES[k.vscale] as f64 * k.vfine as f64;
            assert_eq!(oos_hal::mho::first_frame::grid_key(v), Some(nv));
        }
    }

    // Break it catches: the settings held while no own start acquires (the demo).
    #[test]
    fn nothing_is_held_without_the_own_start() {
        let mut m = Model::default();
        assert_eq!(Mho.hold_to(&mut m, [None; 4], selection::Start::current()), None);
        assert_eq!(m, Model::default());
        m.bw_held = true;
        assert_eq!(Mho.hold_to(&mut m, [None; 4], selection::Start::current()), None);
        assert_eq!(m, Model::default(), "no 20 MHz hold outlasts the own start");
    }

    const WIDER: &str = "wider bandwidth at 1 GSa/s (20 MHz only)";

    fn timebase(seconds: f32) -> usize {
        crate::model::tscales().iter().position(|&t| t == seconds).unwrap()
    }

    /// CH`i + 1` alone at 1 us/div and 10k points (1 GSa/s), the triggering input, each input at its `requests`.
    fn gigasample(i: usize, requests: [usize; 4]) -> (Model, oos_hal::mho::first_frame::AcquisitionShape) {
        let mut m = Model {
            mdepth: crate::model::mdepths().iter().position(|&(_, d)| d == 10_000).unwrap(),
            tscale: timebase(1e-6),
            trig_src: i,
            ..Model::default()
        };
        for (c, k) in m.ch.iter_mut().enumerate() {
            (k.on, k.bw) = (c == i, requests[c]);
        }
        (m, own_shape(1 << i, i))
    }

    fn hold(m: &mut Model, shape: oos_hal::mho::first_frame::AcquisitionShape) -> Vec<&'static str> {
        own_target_with_stray(m, [None; 4], shape, true)
    }

    fn requests(m: &Model) -> [usize; 4] {
        m.ch.each_ref().map(|k| k.bw)
    }

    // Break it catches (G-ACQ-59): the offset or the level checked against the full band's limits at 1 GSa/s, which
    // clips a valid offset where 20 MHz allows more and keeps an invalid one until the next step where it allows less.
    #[test]
    fn the_offset_and_level_take_the_limits_of_the_band_acquired_at_1_gsas() {
        for (full, narrow, kept) in [(1, 10, (-2.0, 2.0)), (10, 1, (-1.0, 1.45))] {
            let bands: OffsetLimits =
                [vec![(100_000_000, Some(full * 1_000_000_000))], vec![(100_000_000, Some(narrow * 1_000_000_000))]];
            for i in 0..4 {
                let (mut m, shape) = gigasample(i, [crate::model::BW_AUTO; 4]);
                set_scale(&mut m.ch[i], 100_000_000);
                (m.ch[i].offset, m.trig_level) = (-2.0, 2.0);
                let mut limits = [None; 4];
                limits[i] = Some(&bands);
                let first = own_target_with_stray(&mut m, limits, shape, true);
                assert!(first.contains(&WIDER), "CH{}: {first:?}", i + 1);
                assert_eq!(m.ch[i].offset, kept.0, "CH{} {full} V full, {narrow} V at 20 MHz", i + 1);
                assert!((m.trig_level - kept.1).abs() < 1e-6, "CH{}: {}", i + 1, m.trig_level);
                let settled = m.clone();
                assert!(own_target_with_stray(&mut m, limits, shape, true).is_empty(), "the first step is final");
                assert_eq!(m, settled);
                m.tscale = timebase(2e-6);
                own_target_with_stray(&mut m, limits, shape, true);
                assert_eq!((m.bw_held, requests(&m)), (false, [crate::model::BW_AUTO; 4]));
                assert_eq!(m.ch[i].offset, -1.0, "500 MSa/s: the full band's limit");
            }
        }
    }

    #[test]
    fn a_band_change_restores_the_offset_from_the_request_and_respects_the_unit_table() {
        let table = [vec![(50_000_000, Some(5_000_000_000))], vec![(50_000_000, Some(999_999_999))]];
        for i in 0..4 {
            let (mut m, shape) = gigasample(i, [crate::model::BW_AUTO; 4]);
            set_scale(&mut m.ch[i], 50_000_000);
            m.ch[i].offset = -5.;
            let mut offsets = [None; 4];
            offsets[i] = Some(-5.);
            let mut limits = [None; 4];
            limits[i] = Some(&table);
            for (ready, expected) in [(true, -0.999999), (false, -5.), (true, -0.999999)] {
                let apply = |m: &mut Model| target_with_offsets(m, limits, shape, ready, own_ceiling(shape), offsets);
                apply(&mut m);
                assert_eq!(m.ch[i].offset, expected);
                assert!(apply(&mut m).is_empty());
                assert_eq!(m.ch[i].offset, expected);
            }
        }
    }

    // Break it catches: a request lost to the 1 GSa/s hold (on an inactive input too), an explicit 20 MHz confused with
    // the hold, the hold not shown or not asked of the owner on every input, a hold named again on every step or after
    // a recall during it, a setup that keeps the hold instead of the request, a request that changes what the owner
    // is asked at 1 GSa/s.
    #[test]
    fn the_requested_bands_outlast_the_1_gsas_hold() {
        use crate::model::{BWS, BW_20M, BW_AUTO, BW_FULL};
        use crate::settings::channel::BW;
        let mhz100 = BWS.iter().position(|b| b.1 == 100).unwrap();
        for i in 0..4 {
            for own in [BW_AUTO, BW_FULL, BW_20M] {
                let mut others = [BW_FULL, BW_20M, mhz100].into_iter();
                let asked: [usize; 4] = std::array::from_fn(|c| if c == i { own } else { others.next().unwrap() });
                let (mut m, shape) = gigasample(i, asked);
                assert!(hold(&mut m, shape).contains(&WIDER));
                assert_eq!(requests(&m), asked);
                for c in 0..4 {
                    assert_eq!((m.effective_bw(c), BW[0].query(&m, c).as_str()), (BW_20M, "20M"), "CH{}", c + 1);
                }
                let want = Mho.want(&m);
                assert!(want.chans.len() == 1 && want.chans[0].vertical.bw_mhz == 20);
                let settled = m.clone();
                assert!(hold(&mut m, shape).is_empty(), "named once");
                assert_eq!(m, settled);
                let (mut recalled, bad) = crate::store::parse_setup_lenient(&crate::store::setup_text(&m));
                assert!(bad.is_empty(), "{bad:?}");
                assert_eq!((requests(&recalled), recalled.bw_held), (asked, false), "a setup keeps the requests");
                let mut replaced = recalled.clone();
                replaced.keep_session(&m);
                assert!(hold(&mut replaced, shape).is_empty(), "a recall during the hold starts none");
                assert_eq!(Mho.want(&replaced), want);
                assert!(hold(&mut recalled, shape).contains(&WIDER));
                assert_eq!((recalled.tscale, recalled.effective_bw(i)), (timebase(1e-6), BW_20M));
                let mut explicit = m.clone();
                explicit.ch[i].bw = BW_20M;
                assert!(hold(&mut explicit, shape).is_empty());
                assert_eq!(Mho.want(&explicit), want, "the same request of the owner");
                let edited = if own == BW_FULL { BW_AUTO } else { BW_FULL };
                assert!(BW[0].take(&mut m, i, BWS[edited].0.split(' ').next().unwrap()));
                assert!(hold(&mut m, shape).is_empty(), "kept for later, the hold already named");
                assert_eq!((Mho.want(&m), BW[0].query(&m, i)), (want.clone(), "20M".to_string()));
                m.tscale = timebase(2e-6);
                assert!(hold(&mut m, shape).is_empty());
                let mut now = asked;
                now[i] = edited;
                assert_eq!((requests(&m), m.bw_held), (now, false));
                assert!((0..4).all(|c| m.effective_bw(c) == now[c]));
                assert_eq!(Mho.want(&m).chans[0].vertical.bw_mhz, 0);
                (explicit.tscale, explicit.ch[(i + 1) % 4].bw) = (timebase(2e-6), BW_20M);
                hold(&mut explicit, shape);
                let mut kept = asked;
                (kept[i], kept[(i + 1) % 4]) = (BW_20M, BW_20M);
                assert_eq!(requests(&explicit), kept, "an explicit 20 MHz stays after the hold");
            }
        }
    }

    // Break it catches: an edit that leaves the 1 GSa/s cell (a pulse trigger, a faster time base) leaving every input
    // at 20 MHz instead of its request, or a refused Average entering that cell through Normal.
    #[test]
    fn a_refused_1_gsas_edit_returns_every_input_to_its_request() {
        use crate::model::{TrigType, BW_20M, BW_AUTO, BW_FULL};
        let edits: [fn(&mut Model); 3] =
            [|m| m.trig_type = TrigType::Pulse, |m| m.acq = AcqMode::Average, |m| m.tscale = timebase(5e-7)];
        for i in 0..4 {
            for edit in edits {
                let asked = [BW_FULL, BW_AUTO, BW_20M, BW_FULL];
                let (mut m, shape) = gigasample(i, asked);
                hold(&mut m, shape);
                assert!(m.bw_held);
                edit(&mut m);
                hold(&mut m, shape);
                assert_eq!((requests(&m), m.bw_held, m.acq), (asked, false, AcqMode::Normal), "CH{}", i + 1);
                assert!((0..4).all(|c| m.effective_bw(c) == asked[c]));
                assert!(hold(&mut m, shape).is_empty());
                assert!(!m.bw_held);
            }
        }
    }
}
