// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boundary between the scope application and the hardware of one board family (docs/porting.md).
//!
//! Everything the UI asks of the hardware goes through `Board`: the acquisition thread and what it is to apply, the
//! generator, the front-end steps, the front panel, the board readings. The UI speaks in the model's terms (volts per
//! division, seconds, Hz, the generator page's fields) and gets frames in volts back. Registers, dividers and clocks of
//! a board stay behind it, in its module: `dho` for the DHO800/DHO900. A lint test keeps `oos_hal::dho` and
//! `board::dho` out of the rest of the crate.
//!
//! The board is chosen when OOS is built (`Active`): an image is built for one board family anyway (kernel, device
//! tree). `OOS_BOARD=<name>` selects it for every crate (`cfg(oos_board = "<name>")`, build.rs, ADR 0067). A port adds
//! a module next to `dho`, implements `Board` for it, and gives `Active` and `board()` a line for its name: `mho` is
//! the MHO900, a port of the platform without acquisition (docs/mho.md).

#[cfg(oos_board = "dho")]
pub mod dho;
// DHO uses the offset evaluator. The MHO plan remains under comparison (ADR 9002).
#[cfg(any(test, oos_board = "dho"))]
pub(crate) mod evaluate;
#[cfg(oos_board = "mho")]
pub mod mho;
pub mod pipe;
pub mod policy;
pub mod profile;
pub(crate) mod request;

use crate::model::{Coupling, GenCh, Model, NCH, NGEN};
use std::sync::{Arc, Mutex, MutexGuard};

/// The board this build drives: `OOS_BOARD` when OOS is built, `dho` by default (build.rs, ADR 0067).
#[cfg(oos_board = "dho")]
pub type Active = dho::Dho;
#[cfg(oos_board = "mho")]
pub type Active = mho::Mho;

/// The board of this build.
#[cfg(oos_board = "dho")]
pub fn board() -> &'static Active {
    &dho::Dho
}
/// The board of this build.
#[cfg(oos_board = "mho")]
pub fn board() -> &'static Active {
    &mho::Mho
}

/// What the acquisition thread of the active board is to apply, made from the model (`Board::want`).
pub type Want = <Active as Board>::Want;
/// The generator settings of the active board, made from the model (`Board::gen`).
pub type Gen = <Active as Board>::Gen;

/// Start options of the acquisition thread.
pub struct Spawn {
    /// channels on at the start (bit per channel)
    pub mask: u32,
    /// set up the front ends (off for tests on a board without them)
    pub program_afe: bool,
    /// directory of the calibration files of the stock system
    pub cal_dir: String,
    /// start-up status file the thread reports its stages to (`oos_hal::bootstatus`)
    pub start_up: Option<String>,
}

/// One temperature reading of the SoC (thermal zone name, degC).
#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    pub temp: f32,
}

/// Commands the UI sends to the front panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelCmd {
    /// the application is up (end of the start-up)
    UiLoaded,
    PowerOff,
    Restart,
    /// a power key press is not a power-down
    CancelPowerDown,
}

/// Frames from the read-out-only debug source (`--fpga-live`): sequence, words, status.
pub type LiveShared = Arc<Mutex<(u64, Vec<u16>, String)>>;

/// The hardware of one board family as the UI sees it.
pub trait Board: Sync + 'static {
    /// what the acquisition thread is to apply for a model (compared with the last one by the thread)
    type Want: Send + 'static;
    /// the generator settings for a model
    type Gen: Send + Clone + PartialEq + 'static;

    /// analog channels of the largest model of the board (the unit's own: `model::n_ch`)
    const MAX_CHANNELS: usize;
    /// built-in generators of the largest model of the board (the unit's own: `model::gen_count`)
    const MAX_GENERATORS: usize;
    /// `--hw` and `--fpga-live` are taken where `Platform::drives_hardware` is false: started by hand only (the
    /// MHO900's own start, docs/mho.md "OOS's own start")
    const LIVE_BY_HAND: bool = false;

    /// board family, for logs
    fn name(&self) -> &'static str;

    /// The kernels of the hot paths (ADR 0083): the board's faster versions where it has them. The references of
    /// `oos-dsp` for a board that brings none.
    fn kernels(&self) -> &'static oos_dsp::kernels::Kernels {
        &oos_dsp::kernels::REFERENCE
    }

    /// The hardware and service profile the draw pipeline is to size its hot structures and its plan against (ADR
    /// 0088 decision 9). `profile::SAFE` for a board that brings none. Declared and shown on System info so far; no
    /// scheduling or sizing reads it yet.
    fn profile(&self) -> &'static profile::Profile {
        &profile::SAFE
    }

    // ---- acquisition
    fn want(&self, m: &Model) -> Self::Want;
    /// roll, scan or ordinary records for the model's time base
    fn slow_mode(&self, m: &Model) -> Slow;
    /// time base (s/div) from which the board streams in roll mode
    fn roll_tdiv(&self) -> f64;
    /// hysteresis of the trigger comparators in divisions for the trigger source's scale at the BNC (V/div)
    fn trig_hyst_div(&self, scale_bnc: f64, noise_reject: bool) -> f64;
    /// starts the acquisition thread
    #[cfg(target_os = "linux")]
    fn spawn(&self, o: Spawn) -> HwShared;
    /// The orderly end of the acquisition thread `spawn` started, before oos-ui exits or the panel's MCU powers off or
    /// restarts: asked, acknowledged and joined. None where the board's thread needs none; Err where the release
    /// failed or could not be confirmed.
    #[cfg(target_os = "linux")]
    fn retire(&self, _: &HwShared) -> Option<Result<String, String>> {
        None
    }
    /// the read-out-only debug source (`--fpga-live`), if the board has one
    #[cfg(target_os = "linux")]
    fn live(&self, args: &[String]) -> Option<LiveShared>;
    /// prints what the debug source would write (`--fpga-dry`), no hardware access
    fn dry(&self);

    /// hardware segmented recording for the model's set-up: the most segments it holds, None where the board records
    /// no hardware segments (roll, scan, logic analyser); the UI then records the segments in software
    fn seg_max(&self, m: &Model) -> Option<usize>;

    /// Average mode with `Model::avg_hw`: the board averages in hardware for the model's set-up. False where it cannot
    /// (roll, scan, logic analyser, hardware segments, a count or depth it does not take); the UI then averages
    /// the frames.
    fn avg_hw(&self, m: &Model) -> bool;

    /// The record of Auto memory depth follows `Model::auto_depth` (Extended or Screen, ADR 0104): the menu offers the
    /// choice only then. False where the board's Auto record does not take it.
    fn auto_depth(&self) -> bool;

    /// The DVM reads the board's hardware DVM (`DvmWant`) instead of the records; off where the board has none or it is
    /// not enabled.
    fn dvm_hw(&self) -> bool;

    /// The frequency counter is offered: the Counter items of its menu, the strip's reading and `:COUNter`. False on
    /// a board whose counter OOS does not drive, where none is put in its place.
    fn counter(&self) -> bool {
        true
    }

    /// The self-calibration is offered: its page and `:CALibrate`. False on a board whose acquisition does not run it.
    fn selfcal(&self) -> bool {
        true
    }

    /// The mask test runs in the board's hardware (`MaskWant`) instead of on the records; off where the board has none
    /// or it is not enabled.
    fn mask_hw(&self) -> bool;

    /// The zone trigger qualifies frames in the board's hardware (`ZoneWant`) instead of the records being filtered;
    /// off where the board has none or it is not enabled.
    fn zone_hw(&self) -> bool;

    /// Fork: the hardware protocol trigger's set-up for the model as one line (`:SYSTem:DEBug:SERial?`, `UART?`).
    fn uart_debug(&self, m: &Model) -> String;

    /// Fork, the mask/zone comparator mapping under test (docs/fork/hwmask.md "Sweep"): with `kv` one `key=value` set,
    /// then the whole mapping as one line; an error for a bad key or value, or where the board has none.
    fn mask_map(&self, kv: Option<&str>) -> Result<String, String>;

    /// The comparator's 8-bit code of `volts` under the current mapping (channel at `scale` V/div, `offset` V,
    /// digital gain `gain`), and its column layout for `points` per channel with channel set `chans`: (columns,
    /// samples per column).
    fn mask_code(&self, volts: f64, scale: f64, offset: f64, gain: f64) -> f64;
    fn mask_layout(&self, points: u32, chans: u32) -> (usize, f64);

    // ---- front end
    /// the fine volts-per-division steps of the front end, in nV
    fn vscale_steps_nv(&self) -> Vec<i64>;
    /// Largest scale at the BNC (V/div) with the 50 ohm input, on a board that limits it there
    fn dc50_max_scale(&self) -> Option<f32> {
        None
    }
    /// the input couplings of the channels, in menu order
    fn couplings(&self) -> &'static [Coupling];

    // ---- generators (models with one: `platform().caps.generators`)
    fn gen(&self, g: &GenCh) -> Self::Gen;
    /// highest frequency (Hz) of this wave shape
    fn gen_max_hz(&self, g: &GenCh) -> f64;
    /// amplitude and offset (nV) the output can make at `f_uhz` (µHz)
    fn gen_clamp(&self, ampl_nv: f64, offset_nv: f64, f_uhz: f64) -> (f64, f64);
    /// keeps one period of samples as the arbitrary wave; its id for the model, None without enough samples
    fn arb_store(&self, v: &[f32]) -> Option<u32>;
    /// samples of a text file, one per line
    fn arb_parse(&self, text: &str) -> Vec<f32>;
    /// the stored arbitrary wave at phase 0..1 (demo source)
    fn arb_at(&self, phase: f64) -> f64;

    // ---- board readings
    /// the FPGA version this build expects (System info)
    fn fpga_version(&self) -> u32;
    /// While the board's acquisition applies only some settings: the model's others put back at what the board
    /// acquires, and a line naming them for the screen (a refusal the user sees); None when nothing was put back. The
    /// default holds nothing.
    fn hold_to(
        &self,
        _: &mut Model,
        #[cfg(oos_board = "dho")] _: [Option<f32>; 4],
        #[cfg(oos_board = "mho")] _: Option<mho::selection::Start>,
    ) -> Option<String> {
        None
    }
    /// why the last start of the acquisition board by hand failed, while the screen stays on the demo signal (System
    /// info); None when it did not fail, ran in no start, or the board has no such start
    fn start_failure(&self) -> Option<String> {
        None
    }
    /// what the last orderly release of the acquisition board left (System info): not a failure; None when the last
    /// result is no such release
    fn start_release(&self) -> Option<String> {
        None
    }
    /// the warnings of the last start of the acquisition board (System info), whether or not it failed
    fn start_warnings(&self) -> Vec<String> {
        Vec::new()
    }
    /// Persistent warning for the acquisition configuration currently applied.
    fn acquisition_warning(&self) -> Option<&'static str> {
        None
    }
    /// alarm limits (degC): SoC, FPGA
    fn temp_limits(&self) -> (f32, f32);
    fn thermal_zones(&self) -> Vec<Zone>;
    /// how the fan is run (System info)
    fn fan(&self) -> &'static str;
    /// ADC clocks of System > Overclock, the standard one first
    fn clock_steps(&self) -> &'static [f64];

    // ---- front panel
    /// serial port and baud rate of the panel
    fn panel_port(&self) -> (&'static str, u32);
    fn panel_cmd(&self, c: PanelCmd) -> Vec<u8>;
    /// frames that set the LEDs (`mask` in panel LED order, `Ui::leds`)
    fn panel_leds(&self, mask: u32) -> Vec<Vec<u8>>;
    /// takes the complete frames from the front of `buf`, returns their key codes
    fn panel_keys(&self, buf: &mut Vec<u8>) -> Vec<u8>;
}

/// Six inexpensive full-frame readings, prepared outside the UI event loop.
#[derive(Clone, Copy, Debug, Default)]
pub struct BasicStats {
    pub valid: bool,
    /// Vmin, Vmax, Vpp, Vavg, Vrms (including DC), population StdDev.
    pub values: [f64; 6],
}

impl BasicStats {
    pub fn of(values: &[f32]) -> Self {
        let (mut count, mut mean, mut m2, mut squares, mut low, mut high) =
            (0u64, 0.0f64, 0.0f64, 0.0f64, f64::INFINITY, f64::NEG_INFINITY);
        for value in values.iter().copied().filter(|value| value.is_finite()) {
            let value = value as f64;
            count += 1;
            let delta = value - mean;
            mean += delta / count as f64;
            m2 += delta * (value - mean);
            squares += value * value;
            low = low.min(value);
            high = high.max(value);
        }
        if count == 0 {
            return Self::default();
        }
        Self {
            valid: true,
            values: [low, high, high - low, mean, (squares / count as f64).sqrt(), (m2 / count as f64).max(0.0).sqrt()],
        }
    }
    pub fn reading(self, measurement: crate::model::Meas) -> Option<f64> {
        use crate::model::Meas;
        if !self.valid {
            return None;
        }
        let index = match measurement {
            Meas::Vmin => 0,
            Meas::Vmax => 1,
            Meas::Vpp => 2,
            Meas::Vavg => 3,
            Meas::Vrms => 4,
            Meas::StdDev => 5,
            _ => return None,
        };
        Some(self.values[index])
    }
}

/// One decoded record: volts per enabled channel, sample period and trigger index.
#[derive(Clone, Default)]
pub struct Frame {
    pub seq: u64,
    pub dt: f64,
    pub pre: usize,
    pub ch: [Vec<f32>; NCH],
    /// roll mode: no trigger; the newest point belongs at the right edge of the screen
    pub roll: bool,
    /// the points are min/max pairs (FPGA compression, roll): never sinc-interpolate them
    pub envelope: bool,
    /// Peak provenance of the own FPGA acquisition, independent of the current menu selection.
    /// `None` leaves software Peak and HighRes processing to the UI.
    pub hw_peak: Option<bool>,
    /// scan mode: the points are the screen from left to right (the sweep writes over the previous one)
    pub scan: bool,
    /// roll/scan picture before the screen is complete (SINGLE stops only on a complete one)
    pub partial: bool,
    /// sample rate and points per channel of the acquisition behind a compressed frame (top bar), else 0
    pub acq: (f64, usize),
    /// `Shared::stamp` in force when the generator and the settings behind this frame were applied
    pub stamp: u64,
    /// a view read again in STOP (`fixed_ti`): the `stamp` of the batch whose record its samples are (kept with the
    /// record, `Armed::retained`). Its `stamp` is that of the view asked for (`Replay`), which a held settings change
    /// moves while the samples stay those of the settings before. None on every other frame: its samples are of
    /// `stamp` (`capture_stamp`)
    pub captured: Option<u64>,
    /// Full-frame summaries computed before publication; callers must still
    /// apply the physical measurement gate before using them for a screen read.
    pub basic: [BasicStats; NCH],
    /// The lowest and highest volts a sample of each channel can read, the read-out words 0 and 65535: a sample there
    /// may stand for a larger signal, clipped (docs/protocols/afe-settings.md 4.1). None where no ADC stands behind
    /// the frame (demo, replay) and for a channel that is off.
    pub range: [Option<(f32, f32)>; NCH],
    /// logic analyser words of the acquisition, times relative to the hardware trigger point (la.md 4.2; the last
    /// frame of a batch only, roll/scan: none yet)
    pub la: Option<crate::logic::LaRec>,
    /// a frame read again from the stored record in STOP (another part or zoom of it): the trigger is at this
    /// (fractional) sample, which may lie outside the frame, and no software trigger moves it
    pub fixed_ti: Option<f64>,
    /// Nominal time-axis anchor, not evidence that the hardware trigger fired.
    pub nominal_ti: Option<f64>,
    /// the FPGA averaged this frame (Average mode with `Board::avg_hw`): the software average leaves it alone
    pub hw_avg: bool,
    /// MHO900 own-path Average: requested count, clear generation, and verified updates for counted Single only.
    pub own_average: Option<(u32, u64, Option<u32>)>,
    /// read once more from a record already acquired (STOP's raw read of the newest frame): no new acquisition, so
    /// the pipeline's counters count it neither acquired, nor used, nor dropped (ADR 0088 decision 7)
    pub reread: bool,
    /// a `reread` frame: the number (`seq`) its record had when its batch delivered it, where the board knows it; `seq`
    /// stays the read's own (raw data, caches). None on every other frame. The acquisition it names has its own
    /// outcome, counted once where it happened (used by the screen or the workers, or left out under its cause),
    /// whether the screen saw it or not, or none yet where the zone or protocol trigger refused it in software
    /// (docs/scpi.md); the read again adds nothing to it (draw-pipeline plan, step 2a)
    pub origin: Option<u64>,
    /// the deposit workers draw this record inside its batch (ADR 0098: the newest drawing joins its batch): set by the
    /// board's producer from its one admission before it feeds the batch (`pipe::Workers::admits_newest`), whose view
    /// generation goes with the batch (`pipe::Feed::newest`), and never changed after; the screen hands this copy to
    /// the other readers without drawing or crediting it again. False on every other frame (scan, roll, decoded, test
    /// fixtures)
    pub drawn: bool,
    /// read at the full ADC rate of the channel set (no decimation): the record's samples as they are, or the live
    /// compression's min/max pairs of them (`envelope`). Its `pre` is the sample the trigger fired on, or its pair
    /// (trigger.md 7), so the software edge trigger looks only near it (`wave::trig_near_only`). False on a decimated
    /// read and wherever no record of the ADC stands behind the frame (roll, scan, demo, replay, capture memory)
    pub full_rate: bool,
    /// Scale and offset at the probe tip when the own path converted each input to volts. A frame can outlive
    /// both its capture slot and the settings it was taken with.
    #[cfg(oos_board = "mho")]
    pub own_scale: [Option<(f64, f64)>; NCH],
}

impl Frame {
    /// The queue to the screen counts this frame where it holds it or leaves it out (ADR 0088 decision 7): not a frame
    /// read once more (`reread`), and not a record the deposit workers count with their batch (`drawn`).
    pub fn queue_counts(&self) -> bool {
        !self.reread && !self.drawn
    }

    /// The stamp of the settings this frame's samples were captured under: `captured` where a view read again in
    /// STOP has it, else `stamp`.
    pub fn capture_stamp(&self) -> u64 {
        self.captured.unwrap_or(self.stamp)
    }

    /// A reduced screen transfer on a nominal grid, not the native acquisition samples.
    pub fn screen_processed(&self) -> bool {
        self.nominal_ti.is_some() && self.dt * self.acq.0 > 1.5
    }

    /// One value per sample on the native grid. A window with its trigger outside can still have native samples.
    pub fn native_samples(&self) -> bool {
        !self.envelope && !self.screen_processed()
    }
}

/// Acquisition mode for slow time bases (roll-mode.md 1.2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Slow {
    /// normal triggered records
    #[default]
    Off,
    Roll,
    /// `delay`: horizontal position (scan trigger position 0x4058); `single`: stop after one sweep
    Scan {
        delay: f64,
        single: bool,
    },
}

/// The hardware frequency counter as the UI wants it: channel, mode (0 frequency, 1 period, 2 totalize), resolution in
/// digits, and a number the UI raises to clear it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterWant {
    pub ch: usize,
    pub mode: usize,
    pub digits: u32,
    pub clear: u64,
}

/// A reading of the hardware counter: the signal's period (None: no result in the gate), the edges counted since the
/// start, and the number of the reading (a new one after every gate).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CounterRead {
    pub period: Option<f64>,
    pub total: u64,
    pub n: u64,
}

/// The FPGA's DVM block as the UI wants it (`dvm.hw = on`): the channel it measures, and a lane forced by
/// `:SYSTem:DEBug:DVM:LANE` (one channel only; None = the channel's own).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DvmWant {
    pub ch: usize,
    pub lane: Option<u32>,
}

/// A reading of the DVM block (fork, docs/fork/dvm.md): the channel, lane and window exponent it was taken with, the
/// raw registers (0x2244 read back, 0x224c, 0x2250, 0x2254, 0x2258), the values in volts (DC, AC rms, AC+DC rms;
/// None when the decode refused the reading), and the number of the reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DvmRead {
    pub ch: usize,
    pub lane: u32,
    pub exp: u32,
    pub raw: [u32; 5],
    pub volts: Option<[f64; 3]>,
    pub n: u64,
}

/// Columns of a hardware mask table (`MaskWant::lo`/`hi`).
pub const MASK_COLUMNS: usize = 1000;

/// The FPGA mask test as the UI wants it (`mask.hw = on`, docs/fork/hwmask.md): source channel, the volt band of each
/// table column, stop on a failure, and a number raised to clear the counters.
#[derive(Clone, Debug, PartialEq)]
pub struct MaskWant {
    pub ch: usize,
    pub lo: Vec<f32>,
    pub hi: Vec<f32>,
    pub stop: bool,
    pub clear: u64,
}

/// The FPGA zone trigger as the UI wants it (`zone.hw = on`, docs/fork/hwzone.md): source channel, up to two zones
/// (outline in time relative to the trigger and volts; true = the trace must touch it), and a number raised to clear
/// the counter.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneWant {
    pub ch: usize,
    pub zones: Vec<(Vec<(f64, f64)>, bool)>,
    pub clear: u64,
}

/// A reading of the zone unit (fork): source channel and slot, the 0x1190 control word, the raw words (0x4030, 0x4038,
/// frames low/high, fails low/high), qualified frames (48 bits), armed and pass flags, and the number of the reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZoneRead {
    pub ch: usize,
    pub slot: u32,
    pub ctrl: u32,
    pub raw: [u32; 6],
    pub frames: u64,
    pub armed: bool,
    pub pass: bool,
    /// the status was read inside an acquisition cycle (else armed and pass read 0), and the FSM state
    pub in_cycle: bool,
    pub state: u32,
    pub n: u64,
    /// the last batch: frames read, frames planned, milliseconds from arm to read
    pub batch: (u32, u32, f32),
}

/// A reading of the mask unit's counters (fork): source channel and slot, the control word, the raw counter registers
/// (frames low/high, fails low/high), the 48-bit counts, and the number of the reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MaskRead {
    pub ch: usize,
    pub slot: u32,
    pub ctrl: u32,
    pub raw: [u32; 4],
    pub frames: u64,
    pub fails: u64,
    pub n: u64,
    /// the set-up the table was built for: V/div, offset, digital gain of the channel, points per channel, channel set
    pub scale: f64,
    pub offset: f64,
    pub gain: f64,
    pub points: u32,
    pub chans: u32,
}

/// What the UI wants of raw reads of deep records for the measurements (`Shared::deep_raw`; None: off).
pub type DeepWant = Option<policy::deep::Want>;

/// Shared between UI and the acquisition thread: the settings the UI wants, the latest frame, a status line.
#[derive(Default)]
pub struct Shared {
    pub want: Option<Want>,
    pub slow: Slow,
    /// scan in SINGLE: the sweep is complete and the thread waits for `rearm` (the next SINGLE press)
    pub halted: bool,
    pub rearm: bool,
    /// the latest frame (auto set-up and the replay of the screen look at it)
    pub frame: Frame,
    /// frames not drawn yet, oldest first (one batch delivers many), each charged while it is queued
    pub queue: Queue,
    /// STOP: the view the UI shows (time per div, delay); the thread acquires nothing and reads the last record again
    /// for it when it changes, into `replay` (`hw::stop_window`), charged until the screen takes it or RUN drops it
    pub stop_view: Option<(f64, f64)>,
    pub replay: Option<Replay>,
    #[cfg(oos_board = "mho")]
    pub(crate) mho_raw: mho::retained::Retained,
    /// frames decoded, and those dropped from the queue unseen because the screen fell behind (`:SYSTem:STATe?`)
    pub decoded: u64,
    pub dropped: u64,
    /// frames the screen takes at most (`QUEUE_MAX` and the record, 0 = all): the thread decodes no more of the
    /// newest frames of a batch, the older ones count as dropped without costing the fast cores their decoding
    pub take: usize,
    /// the offsets of the ADC cores taken off the frames (`Model::cores`, `dho::cores`)
    pub cores: bool,
    pub status: String,
    /// self-calibration: request (channels, AFE zero too), progress (done, total, text), result, cancel flag
    /// (channels, AFE zero, ADC cores)
    pub cal_req: Option<(Vec<usize>, bool, bool)>,
    pub cal_progress: Option<(usize, usize, String)>,
    pub cal_result: Option<Result<String, String>>,
    pub cal_cancel: bool,
    /// generators wanted (`Board::gen`); applied by the thread when they change
    pub afg: [Option<Gen>; NGEN],
    /// counter set by the UI with the settings; frames acquired after applying them carry it (`Frame::stamp`), so a
    /// sweep can tell frames of the new step from queued ones
    pub stamp: u64,
    /// one force-trigger pulse for the acquisition thread (the FPGA bit, not a new set-up)
    pub force: bool,
    #[cfg(test)]
    pub force_requests: u64,
    /// FPGA version register 0x4000 (0 until the FPGA was reached)
    pub fpga_version: u32,
    /// FPGA XADC: die temperature (degC) and VCCINT (V), read about once a second (System info page)
    pub xadc: Option<(f32, f32)>,
    /// LA probe detect (GPIO 120, 1 = present), read about once a second; None = not read
    pub la_probe: Option<bool>,
    /// hardware segmented recording
    pub seg: HwSeg,
    /// UI: `Model::hw_avg_clear`; a new value restarts the hardware average
    pub avg_clear: u64,
    /// the FPGA's frequency counter: wanted by the UI (None: off), the latest reading
    pub counter_want: Option<CounterWant>,
    pub counter: Option<CounterRead>,
    /// the FPGA's DVM block: wanted by the UI (None: off), the latest reading
    pub dvm_want: Option<DvmWant>,
    pub dvm: Option<DvmRead>,
    /// STOP (docs/fork/stop-exact.md): the UI is stopped and the thread arms nothing; `final_req` is raised for a STOP
    /// that wants the newest frame read raw, `final_ack` is the request done (its frame queued before)
    pub hold: bool,
    pub final_req: u64,
    pub final_ack: u64,
    /// the UI reads records the model does not tell the board about (protocol watch, XY): no live compression
    pub needs_raw: bool,
    /// raw reads of deep records for the measurements, as the UI wants them (deepmeas.rs; None: off)
    pub deep_raw: DeepWant,
    /// the FPGA's mask unit: wanted by the UI (None: off), the latest reading
    pub mask_want: Option<MaskWant>,
    pub mask: Option<MaskRead>,
    /// the mask table last loaded: (lower, upper, lower enabled, upper enabled) per column
    pub mask_table: Option<std::sync::Arc<Vec<[u8; 4]>>>,
    /// the mask or zone unit stalled the acquisition with the current settings: why; the UI tests in software
    pub unit_blocked: Option<String>,
    /// the FPGA's zone trigger: wanted by the UI (None: off), the latest reading
    pub zone_want: Option<ZoneWant>,
    pub zone: Option<ZoneRead>,
    /// `trig.hw_status = on`: what triggered the last batch, from the SCU status (number of the reading; Some(true)
    /// the TPU fired, Some(false) only forced acquisitions (auto timeout), None nothing accepted)
    pub trig_fired: Option<(u64, Option<bool>)>,
    /// the settings stamp (`stamp`) of the batch the unit readings `trig_fired`, `mask` and `zone` are of: the UI takes
    /// them only while it is its own (`Source::hw_trig_fired`, `hw_mask`, `hw_zone`)
    pub readings_stamp: u64,
    /// signal levels from the FPGA's measure unit, for the auto set-up: wanted (request number, the settings stamp
    /// they need, runs of 1.7 ms) and the answer (request number, per channel; None where the unit gave nothing usable)
    pub levels_want: Option<(u64, u64, u32)>,
    pub levels: Option<(u64, [Option<ChLevels>; 4])>,
    /// debug (`:DEBug:SLOTs?`): one raw run of the measure unit, wanted (request number) and the answer (request
    /// number, per slot 0..7: 12-bit min, 12-bit max, mean on the 16-bit scale; None when the unit gave nothing)
    pub slots_want: Option<u64>,
    pub slots: Option<SlotDump>,
}

/// A raw measure-unit run for `:DEBug:SLOTs?`: request number, per slot 12-bit min, 12-bit max, 16-bit mean.
pub type SlotDump = (u64, Option<[[f32; 3]; 8]>);

/// Levels of one channel from the measure unit, in volts as the records show them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChLevels {
    pub lo: f32,
    pub hi: f32,
    pub mean: f32,
    /// the ADC range was reached: the scale is too small
    pub clipped: bool,
}

/// Where a hardware segmented recording is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SegPhase {
    #[default]
    Idle,
    /// the FPGA records; nothing is transferred
    Recording,
    /// the segments are read back: their stamps, and the frames into the queue
    Reading,
    /// all recorded segments are read; single segments can be shown (`HwSeg::want`)
    Done,
}

/// A hardware segmented recording, shared by the UI and the acquisition thread.
#[derive(Default)]
pub struct HwSeg {
    /// UI: a new number starts a recording (RUN or SINGLE pressed with hardware segments)
    pub run: u64,
    /// UI: the acquisition runs; false ends a recording early
    pub running: bool,
    /// UI: show this segment (the thread plays it and puts it in `shown`)
    pub want: Option<u32>,
    /// thread: the recording `run` the state below belongs to
    pub done_run: u64,
    pub phase: SegPhase,
    /// thread: segments asked for, recorded, read back
    pub total: u32,
    pub recorded: u32,
    pub read: u32,
    /// thread: trigger time of each segment read back, seconds since the first trigger (None: no stamp)
    pub times: Vec<Option<f64>>,
    /// thread: the segment asked for with `want`
    pub shown: Option<(u32, Frame)>,
}

/// Frames kept for the UI; older ones are dropped when the screen cannot keep up (`QueueFull`). The screen takes up to
/// this many a step and leaves the rest queued for the next (`Source::drain_newest`).
pub const QUEUE_MAX: usize = 256;
/// Samples (all channels) the queue holds at most: deep frames are hundreds of MB each.
pub const QUEUE_SAMPLES: usize = 32 << 20;

pub type HwShared = Arc<Mutex<Shared>>;

/// A record the board keeps beyond its batch (ADR 0098: a retained input), with its charge in the workers' ledger
/// (`pipe::retain`): the charge goes back when the record leaves, taken, dropped or left out, whatever the step,
/// the settings or a STOP did meanwhile. Cost per record, both while the `Shared` lock is held (the board queues and
/// the screen takes under it): to keep it, the registered getter and a dynamic call (`Workers::retain`), an atomic
/// update of the ledger, its reference count taken and the charge boxed (one allocation); to let it go, a dynamic
/// call (`Held::release`), an atomic update, the reference count dropped and the box freed. Nothing per sample.
pub struct Kept {
    frame: Frame,
    held: Option<Box<dyn pipe::Held>>,
}

impl Kept {
    /// `frame` kept, charged first; None when the ledger refuses it. The thread charges a record before it reads it
    /// (`reserve`).
    #[cfg(test)]
    pub fn new(frame: Frame) -> Option<Kept> {
        Kept::reserve().map(|r| r.keep(frame))
    }

    /// The charge of a record not read yet (`Reserved`), so a refusal costs no read; None when the ledger refuses it
    /// (the retained records are at their bound).
    pub fn reserve() -> Option<Reserved> {
        match pipe::retain() {
            pipe::Retain::Charged(held) => Some(Reserved(Some(held))),
            pipe::Retain::Free => Some(Reserved(None)),
            pipe::Retain::Refused(_) => None,
        }
    }

    #[cfg(test)]
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// The record, its charge given back.
    pub fn into_frame(mut self) -> Frame {
        std::mem::take(&mut self.frame)
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        if let Some(held) = self.held.take() {
            held.release();
        }
    }
}

/// A record read again from the stored record for the view of a STOP (`Shared::replay`), kept charged, with the view
/// (time per div, delay) and the settings stamp it was read for: the screen takes it only for the view and stamp it
/// holds (`Source::hw_stop`).
pub struct Replay {
    pub view: (f64, f64),
    pub stamp: u64,
    kept: Kept,
}

impl Replay {
    pub fn new(view: (f64, f64), stamp: u64, kept: Kept) -> Replay {
        Replay { view, stamp, kept }
    }

    #[cfg(test)]
    pub fn frame(&self) -> &Frame {
        self.kept.frame()
    }

    /// The record, its charge given back.
    pub fn into_frame(self) -> Frame {
        self.kept.into_frame()
    }
}

/// A retained record's charge taken before the record is read (`Kept::reserve`): `keep` hands it to the record; dropped
/// without it (the read failed), the charge goes back.
pub struct Reserved(Option<Box<dyn pipe::Held>>);

impl Reserved {
    /// `frame` kept under this charge.
    pub fn keep(mut self, frame: Frame) -> Kept {
        Kept { frame, held: self.0.take() }
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if let Some(held) = self.0.take() {
            held.release();
        }
    }
}

/// The frames for the screen, oldest first, each one `Kept`: a frame is charged before it is queued; when the ledger
/// refuses, the oldest make room as in a full queue (`pipe::Cause::QueueFull`, `full`), the newest last.
#[derive(Default)]
pub struct Queue {
    items: std::collections::VecDeque<Kept>,
    /// frames left out because the ledger refused a charge (in the counters under `QueueFull`, not in `dropped`)
    pub full: u64,
}

impl Queue {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Frame> + ExactSizeIterator {
        self.items.iter().map(|k| &k.frame)
    }
    #[cfg(test)]
    pub fn front(&self) -> Option<&Frame> {
        self.items.front().map(|k| &k.frame)
    }
    pub fn back(&self) -> Option<&Frame> {
        self.items.back().map(|k| &k.frame)
    }
    pub fn pop_front(&mut self) -> Option<Frame> {
        self.items.pop_front().map(Kept::into_frame)
    }
    pub fn clear(&mut self) {
        self.items.clear();
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&Frame) -> bool) {
        self.items.retain(|k| keep(&k.frame));
    }
    pub fn drain(&mut self, r: impl std::ops::RangeBounds<usize>) -> impl Iterator<Item = Frame> + '_ {
        self.items.drain(r).map(Kept::into_frame)
    }

    /// `f` queued under `held`, the charge funded for it with its batch (`pipe::Reservation::retained`); without one,
    /// charged now (`push_back`).
    pub fn push_back_held(&mut self, f: Frame, held: Option<Box<dyn pipe::Held>>) {
        match held {
            Some(held) => self.items.push_back(Kept { frame: f, held: Some(held) }),
            None => self.push_back(f),
        }
    }

    /// `f` queued, charged first. Refused, the oldest frame makes room (counted under `QueueFull` but a re-read one)
    /// and the charge is asked again; with none left, `f` itself is left out.
    pub fn push_back(&mut self, f: Frame) {
        loop {
            let counters = match pipe::retain() {
                pipe::Retain::Charged(held) => return self.items.push_back(Kept { frame: f, held: Some(held) }),
                pipe::Retain::Free => return self.items.push_back(Kept { frame: f, held: None }),
                pipe::Retain::Refused(counters) => counters,
            };
            let gone = self.items.pop_front();
            if gone.as_ref().map_or(f.queue_counts(), |k| k.frame.queue_counts()) {
                self.full += 1;
                counters.exclude(pipe::Cause::QueueFull, 1);
            }
            if gone.is_none() {
                return;
            }
        }
    }
}

impl Extend<Frame> for Queue {
    fn extend<I: IntoIterator<Item = Frame>>(&mut self, frames: I) {
        frames.into_iter().for_each(|f| self.push_back(f));
    }
}

impl std::ops::Index<usize> for Queue {
    type Output = Frame;
    fn index(&self, i: usize) -> &Frame {
        &self.items[i].frame
    }
}

impl Shared {
    /// The queued frames in flight (`pipe::InFlight::queue`): all but the re-read ones, never an acquisition.
    pub fn queued(&self) -> u64 {
        self.queue.iter().filter(|f| f.queue_counts()).count() as u64
    }

    /// `f`, read again from the stored record for the view of a STOP, becomes the record for the screen (`replay`),
    /// charged first (`Kept`), read for the view and stamp the screen holds now. False when the ledger refuses it: the
    /// record before it stays, and `f` is counted only as a refused charge (`Ledger::refused`), never as a frame left
    /// out: a view read again is no acquisition of its own (ADR 0088 decision 7). The thread charges a view before it
    /// reads it (`Kept::reserve`, `hw::stop`).
    #[cfg(test)]
    pub fn keep_replay(&mut self, f: Frame) -> bool {
        let Some(k) = Kept::new(f) else { return false };
        self.replay = Some(Replay::new(self.stop_view.unwrap_or_default(), self.stamp, k));
        true
    }

    /// Leaves every queued frame out: counted in `dropped` and in the pipeline's counters `c` under `cause`, except
    /// a re-read frame, which was never an acquisition of its own.
    pub fn discard_queue(&mut self, cause: pipe::Cause, c: &pipe::Counters) {
        let n = self.queued();
        self.queue.clear();
        self.dropped += n;
        c.exclude(cause, n);
    }

    /// The oldest queued frame of settings stamp `stamp`; frames of other stamps before it are left out, counted as
    /// an obsolete view (a re-read one not at all).
    pub fn pop_current(&mut self, stamp: u64, c: &pipe::Counters) -> Option<Frame> {
        while let Some(f) = self.queue.pop_front() {
            if f.stamp == stamp {
                return Some(f);
            }
            if f.queue_counts() {
                self.dropped += 1;
                c.exclude(pipe::Cause::ObsoleteView, 1);
            }
        }
        None
    }
}

/// A state shared with a thread of the board (`HwShared` of the acquisition thread, `LiveShared` of the read-out of
/// `--fpga-live`, the board's own cells), locked: the one place for every reader and writer of it, the threads' and the
/// screen's (`wave::hw` is this). A lock fails only when another holder panicked while it held it, and the state may
/// then be half written; this panics then, as each of these places did before: neither a thread of the board nor the
/// screen goes on with such a state.
pub fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().expect("a holder of the shared state panicked while holding it: the state may be half written")
}

#[cfg(test)]
mod queue_counts {
    use super::pipe::{Cause, Counters};
    use super::*;

    /// Every frame taken off the queue without being used is counted once, under its cause; a re-read frame, never an
    /// acquisition of its own, is not counted at all (ADR 0088 decision 7).
    #[test]
    fn frames_left_out_of_the_queue_are_counted_once() {
        let c = Counters::default();
        let mut g = Shared { stamp: 2, ..Default::default() };
        let frame = |stamp, reread| Frame { stamp, reread, ..Default::default() };
        g.queue.extend([frame(1, false), frame(1, true), frame(2, false), frame(2, false)]);
        // the oldest current frame: the stale one before it is an obsolete view, the stale re-read nothing
        let f = g.pop_current(2, &c).unwrap();
        assert_eq!((f.stamp, g.queue.len()), (2, 1));
        assert_eq!((c.by_cause().0[Cause::ObsoleteView as usize], g.dropped), (1, 1));
        // the rest discarded for a cause, a re-read among them not counted
        g.queue.push_back(frame(2, true));
        g.discard_queue(Cause::NotTaken, &c);
        assert!(g.queue.is_empty());
        assert_eq!((c.by_cause().0[Cause::NotTaken as usize], g.dropped), (1, 2));
        assert_eq!(c.by_cause().1, 2);
        assert!(g.pop_current(2, &c).is_none());
    }

    // Break it catches (draw-pipeline plan, step 2a): a record the deposit workers count with their batch
    // (`Frame::drawn`) counted again by the queue: in flight there, an obsolete view on the way to the current frame,
    // or discarded.
    #[test]
    fn the_workers_records_are_not_counted_by_the_queue() {
        let c = Counters::default();
        let mut g = Shared { stamp: 2, ..Default::default() };
        let frame = |stamp, drawn| Frame { stamp, drawn, ..Default::default() };
        g.queue.extend([frame(1, true), frame(1, false), frame(2, true), frame(2, false)]);
        assert_eq!(g.queued(), 2);
        let f = g.pop_current(2, &c).unwrap();
        assert!(f.drawn && f.stamp == 2);
        assert_eq!((c.by_cause().0[Cause::ObsoleteView as usize], g.dropped), (1, 1));
        g.queue.push_back(frame(2, true));
        g.discard_queue(Cause::ObsoleteView, &c);
        assert_eq!((c.by_cause().1, g.dropped, g.queued()), (2, 2, 0));
    }
}

#[cfg(test)]
mod boundary {
    use std::path::{Path, PathBuf};

    fn rs_files(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                rs_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    /// Where the children of a module file live: next to `main.rs` and `mod.rs`, else in the folder of its name.
    fn child_dir(f: &Path) -> PathBuf {
        let d = f.parent().unwrap();
        match f.file_stem().and_then(|s| s.to_str()) {
            Some("main") | Some("mod") => d.to_path_buf(),
            Some(s) => d.join(s),
            None => d.to_path_buf(),
        }
    }

    /// The code outside `#[cfg(test)]`: a file declared as a test module is test code as a whole; in other files an
    /// inline test module at the end of the file is cut off. Comment lines do not count.
    fn production(text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let mut end = lines.len();
        for i in 0..lines.len().saturating_sub(1) {
            let next = lines[i + 1].trim_start();
            if lines[i].trim() == "#[cfg(test)]" && next.starts_with("mod ") && next.ends_with('{') {
                end = i;
                break;
            }
        }
        lines[..end].iter().filter(|l| !l.trim_start().starts_with("//")).cloned().collect::<Vec<_>>().join("\n")
    }

    /// Only `board::dho` uses `oos_hal::dho`, and nothing outside `board` names `board::dho`: the rest of the UI talks
    /// to the hardware through `Board` (docs/porting.md). Tests may look behind it.
    #[test]
    fn only_the_board_module_touches_the_board() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rs_files(&src, &mut files);
        // files declared as `#[cfg(test)] mod name;`
        let mut test_only = Vec::new();
        for f in &files {
            let t = std::fs::read_to_string(f).unwrap();
            let l: Vec<&str> = t.lines().collect();
            for w in l.windows(2) {
                if w[0].trim() == "#[cfg(test)]" {
                    if let Some(n) = w[1].trim().strip_prefix("mod ").and_then(|r| r.strip_suffix(';')) {
                        test_only.push(child_dir(f).join(format!("{}.rs", n)));
                        test_only.push(child_dir(f).join(n).join("mod.rs"));
                    }
                }
            }
        }
        let dho = src.join("board").join("dho");
        let mut bad = Vec::new();
        for f in &files {
            if f.starts_with(&dho) || test_only.contains(f) {
                continue;
            }
            let code = production(&std::fs::read_to_string(f).unwrap());
            let rel = f.strip_prefix(&src).unwrap().display().to_string();
            for l in code.lines() {
                if l.contains("oos_hal::dho") || l.contains("board::dho") {
                    bad.push(format!("{}: {}", rel, l.trim()));
                }
            }
        }
        assert!(bad.is_empty(), "board code outside board/dho:\n{}", bad.join("\n"));
        // the check itself sees what it is meant to see
        assert!(
            production("use oos_hal::dho::afg;\n#[cfg(test)]\nmod tests {\n use oos_hal::dho::seq;\n}").contains("afg")
        );
        assert!(!production("fn a() {}\n#[cfg(test)]\nmod tests {\n use oos_hal::dho::seq;\n}").contains("seq"));
        assert!(test_only.iter().any(|p| p.ends_with("ui/lint.rs")), "{:?}", test_only);
    }
}
