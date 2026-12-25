// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! CH4's horizontal setting (protocols/mho-acquisition.md, section 1.4): the
//! time base (a step of the 1-2-5 grid), an explicit memory depth and the horizontal position, the sample rate the
//! stock rate rule gives for them, and every count that follows (`View`): the sample period, the selected memory range,
//! the transfer length, the pre- and post-trigger points with the post-fine delay, the allocation, the frame cap and
//! the frames of a capture. `first_frame` composes the acquisition and horizontal configuration from a `View` (and
//! re-exports this module). Arithmetic only; nothing here touches the board.
//!
//! **What is covered** (`view` refuses the rest, with the reason): Normal acquisition, explicit depths through
//! 100M points with one lane or 50M points per lane with two, rates up to 500 MSa/s (`RATE_MAX`)
//! and the 1 GSa/s Normal cell for one lane (`RateCells`). Applying the high-rate view requires checked single-input
//! interleave calibration and the analogue 20 MHz limit. In Normal, where the stock rate is above the rates admitted,
//! the view takes 500 MSa/s instead, never the 1 GSa/s cell: the record is then longer than the screen, which keeps its
//! time base; Peak, High res and Average keep the stock rate and refuse one above 500 MSa/s.
//! A window of 1000 pixels of the smallest whole number of samples per pixel that covers the screen, centred in the
//! record and never longer than it (Sinc 1, linear 1:1: where the screen holds a fraction of a sample per pixel, or
//! less than one, the window is wider than the screen and the host draws it, without using FPGA
//! interpolation; Peak, High res and Average keep the windows of a whole number of samples per pixel over the screen),
//! and the smallest exact compression divisor leaving at most 1000 points per pixel,
//! a capture whose record and AUTO timeout fit half the capture's limit (`FRAME_TIME_MAX_FS`), a read within one read
//! of the card-to-host stream (`READ_MAX`), and the trigger point within the record. In Normal
//! every supported depth covers 1 ns/div to 20 ms/div; 1k from 50 ns/div down needs a shortened batch
//! (`View::short_batch`), not yet verified on hardware: the start refuses it, and the screen takes it only where
//! switched on.

use super::first_frame::{CLOCK_CYCLE_FS, HOLDOFF_FS, TRIGGER_LIMIT_US};

/// Lane mode 1's maximum hardware rate and lane count on the series 900.
pub const LANE_MAX_RATE: u64 = 4_000_000_000;
pub const LANES: u32 = 1;
pub const PAIR_LANE_MAX_RATE: u64 = 2_000_000_000;
pub const PAIR_LANES: u32 = 2;

/// Wire lanes and the unextended memory budget for each layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneMode {
    Single,
    Pair,
    Quad,
}

impl LaneMode {
    pub const fn lanes(self) -> u32 {
        match self {
            Self::Single => LANES,
            Self::Pair => PAIR_LANES,
            Self::Quad => 4,
        }
    }

    pub const fn max_rate(self) -> u64 {
        LANE_MAX_RATE / self.lanes() as u64
    }

    pub fn supported_depth(self, depth: u32) -> bool {
        DEPTHS.contains(&depth) && depth <= self.depth_max()
    }

    /// The deepest unextended Normal record per lane: 100M points over the wire lanes.
    pub const fn depth_max(self) -> u32 {
        100_000_000 / self.lanes()
    }
}

/// The deepest record per lane a unit's profile admits for a layout: its memory limit with the logic analyser off
/// (`model::Limits::mem`, `mem.1ch`, `mem.2ch`, `mem.4ch` of limits.conf) at the layout's wire lanes, never above
/// what the layout covers (`LaneMode::depth_max`). A lowered limit takes depths away; a raised one adds none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepthCeiling(u32);

impl DepthCeiling {
    pub fn new(layout: LaneMode, points: u64) -> Self {
        Self(points.min(u64::from(layout.depth_max())) as u32)
    }

    /// The ceiling of `layout` under `limits`: the limit of as many inputs as the layout has wire lanes.
    pub fn of(limits: &crate::model::Limits, layout: LaneMode) -> Self {
        Self::new(layout, limits.mem(layout.lanes() as usize, false))
    }

    pub fn points(self) -> u32 {
        self.0
    }

    pub fn admits(self, depth: u32) -> bool {
        depth <= self.0
    }

    /// The deepest selector of `DEPTHS` within the ceiling (1k at least: no profile limit is below 1000 points).
    pub fn selector(self) -> u32 {
        DEPTHS.into_iter().rev().find(|&d| d <= self.0).unwrap_or(DEPTHS[0])
    }

    /// Err naming both counts when a prepared record of `depth` points per lane is above the ceiling.
    pub fn check(self, depth: u32) -> Result<(), String> {
        if self.admits(depth) {
            return Ok(());
        }
        Err(format!(
            "the record of {} points per channel is above this unit's memory limit of {} points per channel",
            depth_text(depth),
            depth_text(self.0)
        ))
    }
}
/// The DDR burst-point count and memory budget.
pub const BURST_POINTS: u32 = 32;
pub const MEMORY_BUDGET: u32 = 0x0200_0000;
/// The first target's time base (200 µs/div, in fs) and explicit depth (10,000 points).
pub const TIMEBASE_FS: i64 = 200_000_000_000;
pub const DEPTH: u32 = 10_000;
/// The UI's Auto selector. The prepared depth is kept separately in `View::depth`.
pub const AUTO_DEPTH: u32 = 0;
const MAX_AUTO_POINTS: u32 = 1_000_000;
/// Unextended Normal depth selectors (points per lane). Series 900 refuses 5M.
pub const DEPTHS: [u32; 8] = [1_000, 10_000, 100_000, 1_000_000, 10_000_000, 25_000_000, 50_000_000, 100_000_000];

pub fn supported_depth(depth: u32, pair: bool) -> bool {
    DEPTHS.contains(&depth) && (!pair || depth <= 50_000_000)
}
/// The highest rate covered without a high-rate Stray upload.
pub const RATE_MAX: u64 = 500_000_000;
/// The only high-rate Normal cell covered by the own acquisition path.
pub const SINGLE_HIGH_RATE: u64 = 1_000_000_000;
/// The fewest points of Auto's record: where the screen at the admitted rate holds fewer, Auto takes this depth as an
/// explicit depth does. OOS's choice; the stock system's least Auto record is not known.
pub const AUTO_POINTS_MIN: u32 = 1_000;

/// The rates a view may take above `RATE_MAX`: the 1 GSa/s Normal cell of one lane where its Stray table is ready
/// and the trigger is an edge (`RateCells::when`), none otherwise. One decision for the screen, the owner, its preview,
/// the start and the hand-over, so that each takes the same view of a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateCells {
    pub high: bool,
}

impl RateCells {
    /// No rate above `RATE_MAX`.
    pub const STANDARD: Self = Self { high: false };
    /// The 1 GSa/s cell where the setting gives it.
    pub const HIGH: Self = Self { high: true };

    /// The cells of a request: the 1 GSa/s cell with its Stray table ready (`stray_ready`), an edge trigger and Normal.
    pub fn when(stray_ready: bool, edge: bool, processing: Processing) -> Self {
        Self { high: stray_ready && edge && processing == Processing::Normal }
    }

    /// The cells a prepared view was taken with, to prepare it again: the 1 GSa/s cell for a view at its rate; every
    /// other view is the same with either.
    pub fn of(v: &View) -> Self {
        Self { high: v.rate == SINGLE_HIGH_RATE }
    }

    /// Whether `rate`, the stock rate of a setting, is taken as it is in `layout` with `processing`.
    fn admit(self, rate: u64, layout: LaneMode, processing: Processing) -> bool {
        rate <= RATE_MAX
            || (self.high && rate == SINGLE_HIGH_RATE && layout == LaneMode::Single && processing == Processing::Normal)
    }

    /// The highest rate these cells admit in `layout` with `processing`: Auto's rate at the fast time bases.
    fn rate_max(self, layout: LaneMode, processing: Processing) -> u64 {
        if self.admit(SINGLE_HIGH_RATE, layout, processing) {
            SINGLE_HIGH_RATE
        } else {
            RATE_MAX
        }
    }
}
/// The stock rate substitutions: the rate the formula gives, the rate programmed instead (Sa/s).
pub const RATE_SUBSTITUTIONS: [(u64, u64); 8] = [
    (20_000_000, 10_000_000),
    (40_000_000, 25_000_000),
    (100_000_000, 50_000_000),
    (200_000_000, 125_000_000),
    (400_000_000, 250_000_000),
    (625_000_000, 500_000_000),
    (1_250_000_000, 1_000_000_000),
    (2_500_000_000, 2_000_000_000),
];
/// The pixels of the screen's ten divisions, and the samples a pixel may hold without the transfer's compression.
pub const PIXELS: i64 = 1000;
pub const PIXEL_POINTS_MAX: i64 = 1000;
/// The longest a capture may take to its first readable frame in the worst case, the record's span and AUTO's timeout
/// (fs): half the capture's limit (`TRIGGER_LIMIT_US`), so that a frame AUTO forces is read well within it.
pub const FRAME_TIME_MAX_FS: i64 = TRIGGER_LIMIT_US as i64 * 1_000_000_000 / 2;
/// The largest single read of the card-to-host stream (`first_frame::read_once`, the DMA buffer's largest read).
pub const READ_MAX: usize = crate::dho::bus::MAX_READ;
/// The time bases a screen's value may name: the 1-2-5 grid from 1 ns/div to 1000 s/div (fs/div).
pub const TIMEBASE_MIN_FS: i64 = 1_000_000;
pub const TIMEBASE_MAX_FS: i64 = 1_000_000_000_000_000_000;

/// The AUTO interval and timeout in timer ticks. Limit before multiplying: 20 divisions can overflow signed
/// femtoseconds on the slow end of the grid, but the curve stops rising at one second of span.
pub fn auto_ticks(timebase_fs: i64, holdoff_fs: i64) -> (u32, u32) {
    let span = timebase_fs.clamp(0, 50_000_000_000_000) * 20;
    let interval = (span / 2).max(5_000_000_000_000).max(holdoff_fs);
    let timeout = span.max(200_000_000_000_000);
    let ticks = |fs| u32::try_from(TimerTicks::from_fs(Femtoseconds(fs)).0).unwrap_or(u32::MAX);
    (ticks(interval), ticks(timeout))
}

pub(super) struct Femtoseconds(pub(super) i64);
pub(super) struct TimerTicks(pub(super) u64);

impl TimerTicks {
    pub(super) const fn from_fs(time: Femtoseconds) -> Self {
        Self((time.0 / CLOCK_CYCLE_FS) as u64)
    }

    pub(super) const fn to_fs(&self) -> Femtoseconds {
        Femtoseconds(self.0 as i64 * CLOCK_CYCLE_FS)
    }
}

/// CH4's horizontal setting: the time base (fs/div, a step of the 1-2-5 grid), the explicit depth (points) and the
/// horizontal position (fs: the time at the screen's centre relative to the trigger, positive shows more after it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Horizontal {
    pub timebase_fs: i64,
    pub depth: u32,
    pub delay_fs: i64,
}

/// The first target's horizontal setting: 200 µs/div, 10,000 points, position 0.
pub const FIRST_HORIZONTAL: Horizontal = Horizontal { timebase_fs: TIMEBASE_FS, depth: DEPTH, delay_fs: 0 };

/// Whether `fs` is a step of the 1-2-5 grid (1, 2 or 5 times a power of ten fs) from `TIMEBASE_MIN_FS` to
/// `TIMEBASE_MAX_FS`.
pub fn timebase_on_grid(fs: i64) -> bool {
    timebase_grid().any(|s| s == fs)
}

fn timebase_grid() -> impl Iterator<Item = i64> {
    (6..=18u32).flat_map(|e| [1, 2, 5].map(|m| m * 10i64.pow(e))).filter(|&s| s <= TIMEBASE_MAX_FS)
}

/// The step of the grid that a time base in s/div (a screen's binary32 value) stands for: the step within a millionth
/// of it, None when no step is.
pub fn timebase_key(s: f64) -> Option<i64> {
    let fs = s * 1e15;
    timebase_grid().find(|&k| (k as f64 - fs).abs() <= k as f64 * 1e-6)
}

/// A time base of the grid as the screen writes it: whole s, ms, us or ns per division in the largest of them that
/// holds it whole (`200 us/div`); a value below 1 ns in fs.
pub fn timebase_text(fs: i64) -> String {
    for (unit, name) in
        [(1_000_000_000_000_000, "s"), (1_000_000_000_000, "ms"), (1_000_000_000, "us"), (1_000_000, "ns")]
    {
        if fs >= unit && fs % unit == 0 {
            return format!("{} {}/div", fs / unit, name);
        }
    }
    format!("{} fs/div", fs)
}

/// The time base a `timebase_text` names, None for any other text.
pub fn timebase_of_text(t: &str) -> Option<i64> {
    let (n, unit) = t.strip_suffix("/div")?.split_once(' ')?;
    let scale: i64 = match unit {
        "s" => 1_000_000_000_000_000,
        "ms" => 1_000_000_000_000,
        "us" => 1_000_000_000,
        "ns" => 1_000_000,
        "fs" => 1,
        _ => return None,
    };
    let fs = n.parse::<i64>().ok().filter(|&v| v > 0)?.checked_mul(scale)?;
    (timebase_text(fs) == t).then_some(fs)
}

/// A depth as the screen's menu writes it: `1k`, `10k`, `100k`, `1M`.
pub fn depth_text(points: u32) -> String {
    if points >= 1_000_000 && points.is_multiple_of(1_000_000) {
        format!("{}M", points / 1_000_000)
    } else if points >= 1000 && points.is_multiple_of(1000) {
        format!("{}k", points / 1000)
    } else {
        points.to_string()
    }
}

/// A rate as the start's `RESULT:` line writes it: in Sa/s, kSa/s, MSa/s or GSa/s, the largest that holds at least
/// one, with the decimals it needs (`500 MSa/s`, `12.5 MSa/s`, `1 GSa/s`).
pub fn rate_text(rate: u64) -> String {
    let (unit, name) = [(1_000_000_000u64, "GSa/s"), (1_000_000, "MSa/s"), (1000, "kSa/s"), (1, "Sa/s")]
        .into_iter()
        .find(|&(unit, _)| rate >= unit)
        .unwrap_or((1, "Sa/s"));
    format!("{} {}", rate as f64 / unit as f64, name)
}

/// The rate a `rate_text` names, None for any other text.
pub fn rate_of_text(t: &str) -> Option<u64> {
    let (n, name) = t.split_once(' ')?;
    let unit = match name {
        "GSa/s" => 1e9,
        "MSa/s" => 1e6,
        "kSa/s" => 1e3,
        "Sa/s" => 1.0,
        _ => return None,
    };
    let rate = (n.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)? * unit).round() as u64;
    (rate_text(rate) == t).then_some(rate)
}

/// The depth a `depth_text` names, None for any other text.
pub fn depth_of_text(t: &str) -> Option<u32> {
    let (n, k) = match t.strip_suffix('M').or_else(|| t.strip_suffix('k')) {
        Some(n) => (n, if t.ends_with('M') { 1_000_000 } else { 1000 }),
        None => (t, 1),
    };
    let points = n.parse::<u32>().ok()?.checked_mul(k)?;
    (depth_text(points) == t).then_some(points)
}

/// The prepared rate for an explicit depth, Sa/s: `min(lane maximum, trunc(trunc(D * 10^15 / S) / 10))`, then the rate
/// substitution (`RATE_SUBSTITUTIONS`); 0 for a time base that is not positive (the division by 0 gives 0).
pub fn rate(depth: u32, timebase_fs: i64) -> u64 {
    prepared_rate(depth, timebase_fs, LANE_MAX_RATE)
}

fn prepared_rate(depth: u32, timebase_fs: i64, lane_max: u64) -> u64 {
    if timebase_fs <= 0 {
        return 0;
    }
    let r = ((depth as u128 * 1_000_000_000_000_000 / timebase_fs as u128) / 10).min(lane_max as u128) as u64;
    substitute_rate(r)
}

fn substitute_rate(rate: u64) -> u64 {
    RATE_SUBSTITUTIONS.iter().find(|s| s.0 == rate).map_or(rate, |s| s.1)
}

fn auto_depth_rate(s: i64, lane_max: u64) -> (u32, u64) {
    let points = |r: u64| 10 * s as u128 * r as u128 / 1_000_000_000_000_000;
    let initial_depth = points(lane_max);
    let (depth, rate) = if initial_depth > u128::from(MAX_AUTO_POINTS) {
        let depth = MAX_AUTO_POINTS;
        (depth, ((u128::from(depth) * 1_000_000_000_000_000 / s as u128) / 10) as u64)
    } else {
        (initial_depth as u32, lane_max)
    };
    let actual_rate = substitute_rate(rate);
    (if actual_rate != rate { points(actual_rate) as u32 } else { depth }, actual_rate)
}

/// Auto's record per lane at the time base in Normal with `cells`, after the stock rate substitution and before any
/// admission (the screen and the read are judged by `view_at`); 0 for a time base that is not positive.
pub fn auto_depth(timebase_fs: i64, layout: LaneMode, cells: RateCells) -> u32 {
    prepared_auto_depth(timebase_fs, layout, Processing::Normal, cells)
}

/// Auto's points per lane before rate and transfer admission. A unit memory ceiling can
/// replace an overlong record with an explicit selector even when Auto's rate is refused.
pub fn prepared_auto_depth(timebase_fs: i64, layout: LaneMode, mode: Processing, cells: RateCells) -> u32 {
    if timebase_fs <= 0 {
        return 0;
    }
    auto_record(timebase_fs, layout, mode, cells).0
}

/// Auto's depth and rate: the selection rule from the highest rate admitted (`RateCells::rate_max`) in Normal, Average
/// and High res, so that stock's rate is taken where it is admitted and otherwise the highest admitted rate (500 MSa/s;
/// the 1 GSa/s cell is Normal's, never a fallback), and the time base stays; from the layout's maximum in Peak, which
/// keeps the stock rate. Where the screen at that rate holds fewer than `AUTO_POINTS_MIN` points, that depth at the
/// rate an explicit depth gets. A record that is not a whole thousand points (2500 at 500 ns/div and 500 MSa/s: a
/// fraction of a sample per pixel) is taken up to the next thousand, the whole samples per pixel of its window (3000):
/// the window is then the whole record and its transfer a multiple of eight. OOS's choice, as the floor is: the stock
/// system's Auto there is not known.
fn auto_record(s: i64, layout: LaneMode, processing: Processing, cells: RateCells) -> (u32, u64) {
    if processing == Processing::Peak {
        return auto_depth_rate(s, layout.max_rate());
    }
    let (depth, rate) = auto_depth_rate(s, cells.rate_max(layout, processing));
    if depth >= AUTO_POINTS_MIN {
        return (depth.div_ceil(1000) * 1000, rate);
    }
    (AUTO_POINTS_MIN, explicit_rate(AUTO_POINTS_MIN, s, layout, processing, cells))
}

/// The rate of an explicit depth: the stock rate where `cells` admit it; in Normal 500 MSa/s where they do not (the
/// record is then longer than the screen); in another mode the stock rate, which `view_at` refuses.
fn explicit_rate(depth: u32, s: i64, layout: LaneMode, processing: Processing, cells: RateCells) -> u64 {
    let stock = prepared_rate(depth, s, layout.max_rate());
    if cells.admit(stock, layout, processing) || processing != Processing::Normal {
        stock
    } else {
        RATE_MAX
    }
}

/// The sample period, fs (0 for a rate of 0).
pub fn dt_fs(rate: u64) -> i64 {
    1_000_000_000_000_000u64.checked_div(rate).unwrap_or(0) as i64
}

/// The allocation per frame in burst quanta (Normal mode).
pub fn allocation(depth: u32, lanes: u32) -> u32 {
    let aggregate = depth.wrapping_mul(lanes);
    let quanta = (aggregate.wrapping_add(6 * BURST_POINTS + 64) / BURST_POINTS).max(32);
    let q = if aggregate < 25_000_000 { quanta.next_power_of_two() } else { (quanta / 2048 + 1) * 2048 };
    q.min(0x00f8_0000)
}

/// The frame cap of a capture bank, the first frame index of bank 1 (`MEMORY_BUDGET / 2 - 0x100000` quanta over `q`;
/// 1 when none fits, after substitution).
pub fn frame_cap(q: u32) -> u32 {
    let frames = (MEMORY_BUDGET / 2).wrapping_sub(0x10_0000).checked_div(q).unwrap_or(0);
    if (frames as i32) > 0 {
        frames
    } else {
        1
    }
}

/// Frames of one continuous capture (the ordinary frame-count limits: a nonlimiting configured maximum, no mask, sweep
/// not SINGLE, zoom off): the workload budget `4 x 10^13 / (dt x D x L + S x L x 4 x 10^7 / dt)`, the bank cap, the
/// screen-points limit, halved for series 900, at least 1. In 128-bit arithmetic: `S x 4 x 10^7` exceeds 64 bits from
/// 500 µs/div on (on the covered settings the result is the same either way); 1 for a sample period that is not
/// positive.
pub fn run_frames(dt: i64, timebase_fs: i64, depth: u32, lanes: u32, cap: u32) -> u32 {
    if dt <= 0 {
        return 1;
    }
    let (dt, s, l) = (dt as i128, timebase_fs as i128, lanes as i128);
    let first = dt * depth as i128 * l;
    let second = s * l * 40_000_000 / dt;
    let budget = 40_000_000_000_000i128.checked_div(first + second).unwrap_or(0).clamp(1, u32::MAX as i128) as u32;
    let mut n = budget.min(cap) as i128;
    let screen = 10 * s / dt;
    if screen > 0 && n * screen * l * 30 > 60_000_000 {
        n = 60_000_000 / screen / l.max(1) / 30;
    }
    (n / 2).max(1) as u32
}

/// The transmit count of `points`: rounded up to a multiple of eight.
pub fn tx8(points: u32) -> u32 {
    points.wrapping_add(7) & !7
}

/// The acquisition-delay code by lane mode 1 and rate (Normal column; 13 for any other rate).
pub fn delay_code(rate: u64) -> u32 {
    match rate {
        4_000_000_000 => 5,
        2_000_000_000 | 1_000_000_000 | 500_000_000 => 6,
        250_000_000 => 8,
        _ => 13,
    }
}

/// Peak column for the covered one- and two-lane rates.
pub fn peak_delay_code(rate: u64, pair: bool) -> u32 {
    match (rate, pair) {
        (500_000_000 | 250_000_000, false) => 9,
        (500_000_000, true) => 7,
        (250_000_000, true) => 10,
        _ => 15,
    }
}

/// The bytes of one ordinary main frame of `points` per lane and `lanes` lanes: a 16-byte prefix and the words.
pub fn frame_bytes(points: u32, lanes: u32) -> usize {
    PerLanePoints(points).aggregate(lanes).framed_bytes().0 as usize
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PerLanePoints(pub(super) u32);
pub(super) struct AggregateWords(pub(super) u64);
pub(super) struct FrameBytes(pub(super) u64);

impl PerLanePoints {
    pub(super) fn aggregate(self, lanes: u32) -> AggregateWords {
        AggregateWords(u64::from(self.0) * u64::from(lanes))
    }
}

impl AggregateWords {
    pub(super) fn framed_bytes(self) -> FrameBytes {
        FrameBytes(16 + 2 * self.0)
    }
}

impl FrameBytes {
    pub(super) fn read_len(self, frames: u32) -> Option<usize> {
        let bytes = self.0.checked_mul(u64::from(frames))?;
        (bytes <= READ_MAX as u64).then_some(bytes as usize)
    }
}

/// HighRes selectors; these are filter choices, not ADC bit counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighRes {
    Six,
    Eight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Processing {
    #[default]
    Normal,
    Peak,
    HighRes(HighRes),
    Average(u32),
}

impl Processing {
    pub fn average_count(self) -> Option<u32> {
        match self {
            Self::Average(count) => Some(count),
            _ => None,
        }
    }
}

/// The deepest explicit record Average takes, a provisional bound: 50M on one input, 25M on a pair, the bound of the
/// stock application's depth setter in Average. It is not a known hardware limit: the FPGA's averaging engine's
/// capacity per layout is not established. What would show it is a counted Average at a deeper depth agreeing with the
/// integer model on the bench, per layout (the build's gap G-ACQ-78); until then the bound is not raised.
///
/// The stock application caps an explicit depth harder when Average is entered (10M on one input, 1M on a pair), so
/// the same final setting gets another depth depending on whether the depth was set before or after the mode. That
/// entry cap is no hardware limit either, since the setter in Average admits more, so OOS does not copy it: this one
/// bound applies in both orders.
pub fn average_depth_bound(pair: bool) -> u32 {
    if pair {
        25_000_000
    } else {
        50_000_000
    }
}

/// The view of a horizontal setting `h`, as the preparation computes it: the rate and sample period; the screen
/// span `T - 5 * S` to `T + 5 * S` at the position T and the record from `T0 = T - trunc(D * dt / 2)`, so that the
/// selected memory range (1000 pixels of `ceil(S / 100 / dt)` whole points, at most D) starts at
/// `(D - memory length) / 2` whatever the position, with no fraction; Sinc 1, linear 1:1, transfer length
/// P = memory length / compression, whose transmit count (`tx8`) is P itself;
/// the post-trigger points `ceil((D * dt + T0) / dt)` (the span 0 taken as 1), the pre-trigger points the rest of D
/// (at least 0), the post-fine delay `D * dt + T0 - post * dt`; the allocation, frame cap and frames of a capture.
///
/// Prepared fields can be read:
///
/// ```
/// use oos_hal::mho::horizontal::{view, FIRST_HORIZONTAL};
/// let v = view(&FIRST_HORIZONTAL).unwrap();
/// assert!(v.compression > 0);
/// ```
///
/// They cannot be assigned to, even with a nonzero divisor:
///
/// ```compile_fail
/// use oos_hal::mho::horizontal::{view, FIRST_HORIZONTAL};
/// let mut v = view(&FIRST_HORIZONTAL).unwrap();
/// v.compression = 1;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View(ViewFields);

/// The values computed by view preparation, exposed by `View` for reads only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewFields {
    pub h: Horizontal,
    pub processing: Processing,
    pub depth: u32,
    pub rate: u64,
    pub dt: i64,
    pub memory_start: u32,
    pub memory_length: u32,
    pub compression: u32,
    pub points: u32,
    pub pre: u32,
    pub post: u32,
    pub post_fine: i64,
    pub q: u32,
    pub cap: u32,
    pub run_frames: u32,
}

impl std::ops::Deref for View {
    type Target = ViewFields;

    fn deref(&self) -> &ViewFields {
        &self.0
    }
}

impl View {
    pub fn peak(&self) -> bool {
        self.processing == Processing::Peak
    }

    /// The trigger point's sample in a frame: the pre-trigger points less the memory range's start.
    pub fn trigger_index(&self) -> u32 {
        self.pre.saturating_sub(self.memory_start) / self.compression
    }

    /// The nominal trigger index on the transferred grid, including a trigger outside the view: the trigger's time
    /// from the window's first sample, `-T0 - start * dt` with the record's start `T0 = T - trunc(D * dt / 2)`, in
    /// transferred points. Where the window is the screen (`memory_length * dt = 10 * S`) that is `(5 * S - T)`.
    pub fn transfer_trigger(&self) -> f64 {
        let span = i64::from(self.depth) * self.dt;
        let from_window = span / 2 - self.h.delay_fs - i64::from(self.memory_start) * self.dt;
        from_window as f64 / self.transfer_dt() as f64
    }

    /// Keep a sample inside either end of the record, including at the UI's whole-sample positions.
    pub fn delay_limit(&self) -> i64 {
        i64::from(self.depth / 2) * self.dt - self.dt
    }

    /// Whether the capture holds fewer frames than `run_frames` gives, so that they fit one read: Normal at 1k from
    /// 50 ns/div down. Not yet verified on hardware; a caller admits such a view only where it is switched on.
    pub fn short_batch(&self, layout: LaneMode) -> bool {
        run_frames(self.dt, self.h.timebase_fs, self.depth, layout.lanes(), self.cap) > self.run_frames
    }

    /// This view, refused where its batch is shortened (`short_batch`).
    pub fn full_batch(self, layout: LaneMode) -> Result<Self, String> {
        if self.short_batch(layout) {
            let (s, d) = (timebase_text(self.h.timebase_fs), depth_text(self.depth));
            return Err(format!("{s} at {d} points: a capture's frames do not fit one read"));
        }
        Ok(self)
    }

    /// Nominal interval of the transferred points; there is no interpolation or output-count rounding here.
    pub fn transfer_dt(&self) -> i64 {
        self.dt * i64::from(self.compression)
    }
}

/// The smallest factor that divides both the samples of a pixel and the window's length and leaves at most
/// `max_per_pixel` points per pixel; None where none does (a window cut to the record's length).
fn window_compression(pixel_points: i64, memory_length: i64, max_per_pixel: i64) -> Option<i64> {
    ((pixel_points - 1) / max_per_pixel + 1..=pixel_points)
        .find(|&factor| pixel_points % factor == 0 && memory_length % factor == 0)
}

/// The view of `h` on one lane without the 1 GSa/s cell (`RateCells::STANDARD`; `view_at` takes the cell only where
/// its caller has the Stray table), Err where it leaves what this module covers (the module's header), naming the
/// setting and the limit (no unit data).
pub fn view(h: &Horizontal) -> Result<View, String> {
    view_for(h, false)
}

/// Ordinary one- or two-lane view using the unextended Normal depth policy, without the 1 GSa/s cell.
pub fn view_for(h: &Horizontal, pair: bool) -> Result<View, String> {
    view_for_mode(h, pair, Processing::Normal)
}

/// Prepare the ordinary framed path, without the 1 GSa/s cell. Peak window/transport admission is limited to complete
/// pairs of uncompressed words; the behavior of Peak combined with compression is open.
pub fn view_for_mode(h: &Horizontal, pair: bool, processing: Processing) -> Result<View, String> {
    view_for_lanes(h, if pair { LaneMode::Pair } else { LaneMode::Single }, processing)
}

/// `view_at` without the 1 GSa/s cell.
pub fn view_for_lanes(h: &Horizontal, layout: LaneMode, processing: Processing) -> Result<View, String> {
    view_at(h, layout, processing, RateCells::STANDARD)
}

/// The view of `h` in `layout` with `processing`, at the stock rate where `cells` admit it, else in Normal at
/// 500 MSa/s (`explicit_rate`, `auto_record`).
pub fn view_at(h: &Horizontal, layout: LaneMode, processing: Processing, cells: RateCells) -> Result<View, String> {
    if layout == LaneMode::Quad && processing != Processing::Normal {
        return Err("the four-lane configuration covers Normal acquisition only".into());
    }
    if h.depth != AUTO_DEPTH && !layout.supported_depth(h.depth) {
        return Err(format!("the depth {} points is not covered for this lane count", depth_text(h.depth)));
    }
    geometry(h, layout, processing, cells).map(View)
}

/// The counts of `view_at` once it has admitted the layout's mode and the depth selector, with every other limit
/// checked here. Private, and not a `View`: only `view_at` makes one that a capture takes.
fn geometry(h: &Horizontal, layout: LaneMode, processing: Processing, cells: RateCells) -> Result<ViewFields, String> {
    let lanes = layout.lanes();
    let (s, requested) = (h.timebase_fs, h.depth);
    if !timebase_on_grid(s) {
        return Err(format!("{} is not a time base of the 1-2-5 grid", timebase_text(s)));
    }
    let (d, rate) = if requested == AUTO_DEPTH {
        auto_record(s, layout, processing, cells)
    } else {
        (requested, explicit_rate(requested, s, layout, processing, cells))
    };
    if let Some(count) = processing.average_count() {
        if !(2..=65_536).contains(&count) || !count.is_power_of_two() {
            return Err("Average requires a power-of-two count from 2 through 65536".into());
        }
        if d > average_depth_bound(layout == LaneMode::Pair) {
            return Err("the requested depth exceeds Average's provisional depth bound for this lane count".into());
        }
    }
    let what = || format!("{} at {} points", timebase_text(s), depth_text(d));
    if !cells.admit(rate, layout, processing) {
        return Err(format!("{}: {} MSa/s is above the 500 MSa/s covered", what(), rate / 1_000_000));
    }
    let dt = dt_fs(rate);
    let pixel = s / 100;
    if dt == 0 || s % 100 != 0 {
        return Err(format!("{}: {} MSa/s gives no sample period", what(), rate as f64 / 1e6));
    }
    // the smallest whole number of samples per pixel whose 1000 pixels cover the screen, the window within the record
    let whole = pixel % dt == 0;
    if !whole && processing != Processing::Normal {
        return Err(format!(
            "{}: {} MSa/s gives no whole number of samples per pixel, which this mode requires",
            what(),
            rate as f64 / 1e6
        ));
    }
    let pixel_points = (pixel + dt - 1) / dt;
    let memory_length = (PIXELS * pixel_points).min(d as i64);
    if (memory_length as i128 * dt as i128) < 10 * s as i128 || (d as i64 - memory_length) % 2 != 0 {
        return Err(format!("{}: the screen is not a centred part of the record", what()));
    }
    let (_, timeout) = auto_ticks(s, HOLDOFF_FS);
    let worst = d as i128 * dt as i128 + timeout as i128 * CLOCK_CYCLE_FS as i128;
    if worst > FRAME_TIME_MAX_FS as i128 {
        return Err(format!(
            "{}: the record and AUTO's timeout take longer than {} ms",
            what(),
            FRAME_TIME_MAX_FS / 1_000_000_000_000
        ));
    }
    let span = d as i64 * dt;
    let limit = (d as i64 / 2) * dt - dt;
    if h.delay_fs.unsigned_abs() > limit as u64 {
        return Err(format!(
            "{}: the position {} us is beyond ±{} us (the trigger point inside the record)",
            what(),
            h.delay_fs as f64 / 1e9,
            limit as f64 / 1e9
        ));
    }
    // pre and post from T0 (no external trigger, no Scan)
    let t0 = h.delay_fs - span / 2;
    let v = match span + t0 {
        0 => 1,
        v => v,
    };
    let post = (v + dt - 1) / dt;
    let pre = (d as i64 - post).max(0);
    let memory_start = (d as i64 - memory_length) / 2;
    let q = if processing.average_count().is_some() {
        (((d * lanes + 255) / 1024 + 2) * 64).next_power_of_two()
    } else {
        allocation(d, lanes)
    };
    let cap = frame_cap(q);
    let mut frames = run_frames(dt, s, d, lanes, cap);
    // At the 1k floor the screen limit counts only visible samples, but each frame transfers
    // the whole record. Limit the arm before sizing the quad window: one point per pixel is
    // already the minimum. The allocation and second bank's base stay unchanged.
    if processing == Processing::Normal && d == AUTO_POINTS_MIN && pixel_points == 1 {
        let fit = READ_MAX / frame_bytes(d, lanes);
        if fit == 0 {
            return Err(format!("{}: a frame does not fit one read", what()));
        }
        frames = frames.min(fit as u32);
    }
    // Four lanes can exceed the atomic DMA read limit at the ordinary
    // density. Select an exact divisor against the aggregate byte budget;
    // the record depth and window coordinates remain in native points.
    let pixel_cap = if layout == LaneMode::Quad {
        let body = (READ_MAX / frames as usize).saturating_sub(16);
        PIXEL_POINTS_MAX.min((body / (2 * lanes as usize) / PIXELS as usize) as i64)
    } else {
        PIXEL_POINTS_MAX
    };
    if pixel_cap == 0 {
        return Err(format!("{}: a capture's frames do not fit one read", what()));
    }
    let Some(compression) = window_compression(pixel_points, memory_length, pixel_cap) else {
        return Err(format!("{}: no compression divides the window exactly", what()));
    };
    let points = (memory_length / compression) as u32;
    // the FPGA transmits a multiple of eight points (`tx8`), the read takes `points`: they must be the same count
    if tx8(points) != points {
        return Err(format!("{}: {} points a transfer are not a multiple of eight", what(), points));
    }
    if processing == Processing::Peak && (compression != 1 || memory_start % 2 != 0 || !points.is_multiple_of(2)) {
        return Err(format!("{}: Peak requires an uncompressed window of complete pairs", what()));
    }
    if PerLanePoints(points).aggregate(lanes).framed_bytes().read_len(frames).is_none() {
        return Err(format!("{}: a capture's frames do not fit one read", what()));
    }
    Ok(ViewFields {
        h: *h,
        processing,
        depth: d,
        rate,
        dt,
        memory_start: memory_start as u32,
        memory_length: memory_length as u32,
        compression: compression as u32,
        points,
        pre: pre as u32,
        post: post as u32,
        post_fine: v - post * dt,
        q,
        cap,
        run_frames: frames,
    })
}

#[cfg(test)]
mod five_million;

#[cfg(test)]
mod tests {
    #[test]
    fn auto_timers_match_the_wide_curve_across_the_grid() {
        let boundaries = [500_000_000_000, 10_000_000_000_000, 50_000_000_000_000];
        for fs in timebase_grid().chain(boundaries.into_iter().flat_map(|x| [x - 1, x, x + 1])) {
            for holdoff in [HOLDOFF_FS, 5_000_000_000_000, 990_000_000_000_000] {
                let span = (i128::from(fs) * 20).min(1_000_000_000_000_000);
                let ticks = |fs: i128| u32::try_from(fs / i128::from(CLOCK_CYCLE_FS)).unwrap();
                assert_eq!(
                    auto_ticks(fs, holdoff),
                    (
                        ticks((span / 2).max(5_000_000_000_000).max(i128::from(holdoff))),
                        ticks(span.max(200_000_000_000_000))
                    )
                );
            }
        }
        let slow = 500_000_000_000_000_000;
        assert_eq!(auto_ticks(slow, HOLDOFF_FS), (125_000_000, 250_000_000));
        assert!(view(&Horizontal { timebase_fs: slow, ..FIRST_HORIZONTAL }).is_err());
    }

    use super::*;

    #[test]
    fn peak_does_not_inherit_the_normal_delay_column_or_compressed_window() {
        assert_eq!([peak_delay_code(250_000_000, false), peak_delay_code(250_000_000, true)], [9, 10]);
        let deep = Horizontal { timebase_fs: 20_000_000_000_000, depth: 10_000_000, delay_fs: 0 };
        assert!(view_for(&deep, false).unwrap().compression > 1);
        assert!(view_for_mode(&deep, false, Processing::Peak).is_err());
    }

    const US: i64 = 1_000_000_000;

    fn h(timebase_fs: i64, depth: u32, delay_fs: i64) -> Horizontal {
        Horizontal { timebase_fs, depth, delay_fs }
    }

    // Break it catches: Average's provisional bound raised or lowered without the evidence it names (50M on one input,
    // 25M on a pair), a bound refusal named as another limit; Auto's record in Average or High res at the layout's
    // stock rate (refused above 500 MSa/s) instead of the highest rate admitted, or at the 1 GSa/s cell.
    #[test]
    fn averages_bound_and_auto_record_are_the_provisional_bound_and_the_rates_admitted() {
        let average = Processing::Average(16);
        let at = |depth, layout| view_at(&h(20_000 * US, depth, 0), layout, average, RateCells::STANDARD);
        for (layout, kept, refused) in
            [(LaneMode::Single, 50_000_000, 100_000_000), (LaneMode::Pair, 25_000_000, 50_000_000)]
        {
            assert_eq!(average_depth_bound(layout == LaneMode::Pair), kept);
            assert_eq!(at(kept, layout).map(|v| v.depth), Ok(kept), "{layout:?}");
            assert!(layout.supported_depth(refused), "{layout:?}: the lanes cover {refused}");
            assert!(at(refused, layout).unwrap_err().contains("provisional depth bound"), "{layout:?}");
        }
        for (layout, cells) in [(LaneMode::Single, RateCells::HIGH), (LaneMode::Single, RateCells::STANDARD)] {
            let auto = view_at(&h(2 * US, AUTO_DEPTH, 0), layout, average, cells).unwrap();
            assert_eq!((auto.depth, auto.rate), (10_000, RATE_MAX), "{cells:?}");
        }
        let auto = view_at(&h(2 * US, AUTO_DEPTH, 0), LaneMode::Pair, average, RateCells::STANDARD).unwrap();
        assert_eq!((auto.depth, auto.rate), (10_000, RATE_MAX));
        // High res's Auto record by the same rule; Peak's keeps the stock rate, refused here
        for layout in [LaneMode::Single, LaneMode::Pair] {
            for profile in [HighRes::Six, HighRes::Eight] {
                let auto = view_at(&h(2 * US, AUTO_DEPTH, 0), layout, Processing::HighRes(profile), RateCells::HIGH);
                assert_eq!(auto.map(|v| (v.depth, v.rate)), Ok((10_000, RATE_MAX)), "{layout:?} {profile:?}");
            }
            assert!(view_at(&h(2 * US, AUTO_DEPTH, 0), layout, Processing::Peak, RateCells::STANDARD).is_err());
        }
    }

    #[test]
    fn quad_depth_and_allocation_use_all_four_wire_lanes() {
        let h = Horizontal { timebase_fs: 5_000_000_000_000, depth: 25_000_000, delay_fs: 0 };
        let v = view_for_lanes(&h, LaneMode::Quad, Processing::Normal).unwrap();
        assert_eq!((v.depth, v.rate, v.q), (25_000_000, 500_000_000, allocation(25_000_000, 4)));
        assert_eq!((v.points, v.compression), (500_000, 50));
        assert!(frame_bytes(v.points, 4) <= READ_MAX);
        assert!(view_for_lanes(&Horizontal { depth: 50_000_000, ..h }, LaneMode::Quad, Processing::Normal).is_err());
        assert!(view_for_lanes(&h, LaneMode::Quad, Processing::Peak).is_err());
    }

    // Break it catches: a ceiling above what the layout covers (a raised limit widening it), the 3-input layout taking
    // the limit of its visible inputs instead of its four wire lanes, a selector off the ladder or above the ceiling,
    // the standard limits taking any covered depth away.
    #[test]
    fn the_depth_ceiling_follows_the_wire_lanes_and_never_widens() {
        let standard = crate::model::Limits::standard();
        for layout in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
            let ceiling = DepthCeiling::of(&standard, layout);
            assert_eq!((ceiling.points(), ceiling.selector()), (layout.depth_max(), layout.depth_max()));
            assert!(DEPTHS.iter().filter(|&&d| layout.supported_depth(d)).all(|&d| ceiling.admits(d)));
            assert_eq!(DepthCeiling::new(layout, 1 << 40), ceiling, "a raised limit adds nothing");
            for (points, selector) in
                [(1000, 1000), (2500, 1000), (10_000, 10_000), (99_999, 10_000), (5_000_000, 1_000_000)]
            {
                let low = DepthCeiling::new(layout, points);
                assert_eq!((low.points(), low.selector()), (points as u32, selector));
                assert!(low.check(selector).is_ok() && low.check(points as u32 + 1).is_err());
            }
        }
        let mut lowered = standard.clone();
        lowered.max_mem = [1000, 10_000, 100_000];
        let points = [LaneMode::Single, LaneMode::Pair, LaneMode::Quad].map(|l| DepthCeiling::of(&lowered, l).points());
        assert_eq!(points, [1000, 10_000, 100_000]);
        lowered.max_mem_la = [1, 1, 1];
        assert_eq!(DepthCeiling::of(&lowered, LaneMode::Quad).points(), 100_000, "the LA limits play no part");
        assert!(DepthCeiling::new(LaneMode::Single, 1000)
            .check(10_000)
            .unwrap_err()
            .contains("10k points per channel"));
    }

    #[test]
    fn peak_auto_exposes_the_prepared_size_even_when_the_rate_is_refused() {
        let s = 2 * US;
        let lanes = LaneMode::Single;
        let cells = RateCells::STANDARD;
        assert_eq!(auto_depth(s, lanes, cells), 10_000);
        assert_eq!(prepared_auto_depth(s, lanes, Processing::Peak, cells), 80_000);
        assert!(view_at(&h(s, AUTO_DEPTH, 0), lanes, Processing::Peak, cells).is_err());
        assert_eq!(view_at(&h(s, 10_000, 0), lanes, Processing::Peak, cells).unwrap().rate, 500_000_000);
    }

    // Break it catches: Auto's record taken from an admitted view only (none where its rate is above the covered
    // ones), or before the rate substitution recomputes it; Auto started from the layout's maximum where that is not
    // admitted (its record held to slow time bases), from 1 GSa/s without the cell, other than the stock record from
    // 200 us/div (100 us/div with the 1 GSa/s cell); fewer than 1000 points.
    #[test]
    fn autos_record_is_known_before_its_view_is_admitted() {
        for layout in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
            for cells in [RateCells::STANDARD, RateCells::HIGH] {
                for s in timebase_grid() {
                    if let Ok(v) = view_at(&h(s, AUTO_DEPTH, 0), layout, Processing::Normal, cells) {
                        assert_eq!(auto_depth(s, layout, cells), v.depth, "{s} {layout:?} {cells:?}");
                        assert!(v.depth >= AUTO_POINTS_MIN && v.rate <= cells.rate_max(layout, Processing::Normal));
                    }
                }
            }
        }
        let auto = |s: i64, layout: LaneMode, cells: RateCells| {
            let v = view_at(&h(s, AUTO_DEPTH, 0), layout, Processing::Normal, cells).unwrap();
            (v.depth, v.rate)
        };
        // the screen at the admitted rate below 200 us/div, where the initial rate of 4 GSa/s is not admitted
        assert_eq!(auto(2 * US, LaneMode::Single, RateCells::STANDARD), (10_000, 500_000_000));
        assert_eq!(auto(2 * US, LaneMode::Single, RateCells::HIGH), (20_000, SINGLE_HIGH_RATE));
        assert_eq!(auto(2 * US, LaneMode::Pair, RateCells::HIGH), (10_000, 500_000_000), "one lane only");
        assert_eq!(auto(100 * US, LaneMode::Quad, RateCells::STANDARD), (500_000, 500_000_000));
        // the stock record from 200 us/div on: 1M, then the rate of 1M, substituted and the record taken again
        for layout in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
            for cells in [RateCells::STANDARD, RateCells::HIGH] {
                assert_eq!(auto(200 * US, layout, cells), (1_000_000, 500_000_000));
                assert_eq!(auto(500 * US, layout, cells), (625_000, 125_000_000), "200 MSa/s substituted");
            }
        }
        assert_eq!(auto(100 * US, LaneMode::Single, RateCells::HIGH), (1_000_000, SINGLE_HIGH_RATE));
        // the screen's 2500 points at 500 ns/div leave half a sample a pixel: 3000, the whole record the window
        for layout in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
            let v = view_at(&h(US / 2, AUTO_DEPTH, 0), layout, Processing::Normal, RateCells::STANDARD).unwrap();
            assert_eq!((v.depth, v.rate, v.memory_start, v.memory_length, v.points), (3000, RATE_MAX, 0, 3000, 3000));
        }
        // never fewer than 1000 points: 1k at the rate an explicit 1k gets (2 GSa/s is not admitted: 500 MSa/s)
        assert_eq!(auto(100 * US / 1000, LaneMode::Single, RateCells::STANDARD), (1000, 500_000_000));
        assert_eq!(auto(50 * US / 1000, LaneMode::Single, RateCells::HIGH), (1000, RATE_MAX));
        assert_eq!(auto_depth(200 * US / 1000, LaneMode::Pair, RateCells::STANDARD), 1000);
        assert_eq!(auto_depth(500 * US, LaneMode::Single, RateCells::HIGH), 625_000);
        assert_eq!(
            (auto_depth(0, LaneMode::Single, RateCells::HIGH), auto_depth(-US, LaneMode::Pair, RateCells::HIGH)),
            (0, 0)
        );
    }

    #[test]
    fn pair_depth_is_per_lane_and_the_view_keeps_the_same_rate_limit() {
        let maximum = [200_000_000, 2 * US, 20 * US, 200 * US];
        for (d, t) in DEPTHS.into_iter().zip(maximum) {
            let single = view(&h(t, d, 0)).unwrap();
            let pair = view_for(&h(t, d, 0), true).unwrap();
            assert_eq!(pair.rate, 500_000_000);
            assert_eq!((pair.points, pair.pre, pair.post), (d, d / 2, d / 2));
            assert_eq!(pair.q, 2 * single.q);
            assert!(pair.run_frames as usize * frame_bytes(d, 2) <= READ_MAX);
        }
        // stock's 1 GSa/s for the pair at 10k and 1 us/div: 500 MSa/s, the window the screen's 5000 points
        let v = view_for(&h(US, DEPTH, 0), true).unwrap();
        assert_eq!((v.rate, v.memory_start, v.memory_length, v.compression), (500_000_000, 2500, 5000, 1));
        assert!(view_for(&h(20_000 * US, 100_000_000, 0), true).is_err(), "the unextended pair cap is 50M");
    }

    #[test]
    fn deep_counts_separate_record_window_transfer_and_allocation() {
        for (d, ms, pair, expected) in [
            (10_000_000, 5, false, (1_875_000, 6_250_000, 10, 625_000, 80_000_000, 524_288, 30)),
            (10_000_000, 10, true, (2_500_000, 5_000_000, 5, 1_000_000, 100_000_000, 1_048_576, 15)),
            (25_000_000, 5, false, (0, 25_000_000, 25, 1_000_000, 50_000_000, 782_336, 20)),
            (50_000_000, 10, true, (0, 50_000_000, 50, 1_000_000, 100_000_000, 3_125_248, 5)),
            (100_000_000, 20, false, (0, 100_000_000, 100, 1_000_000, 200_000_000, 3_125_248, 5)),
        ] {
            let v = view_for(&h(ms * 1000 * US, d, 0), pair).unwrap();
            assert_eq!(
                (v.memory_start, v.memory_length, v.compression, v.points, v.transfer_dt(), v.q, v.cap),
                expected
            );
            assert_eq!((v.pre + v.post, v.run_frames, tx8(v.points)), (d, 1, v.points));
        }
        let compression = |p: i64| window_compression(p, PIXELS * p, PIXEL_POINTS_MAX);
        assert_eq!([1000, 1001, 1009, 6250].map(compression), [1, 7, 1009, 10].map(Some));
        assert_eq!(window_compression(1001, 1000, PIXEL_POINTS_MAX), None, "no factor of 1001 divides 1000");
    }

    #[test]
    fn auto_keeps_the_prepared_rate_and_recomputes_the_record_after_substitution() {
        for pair in [false, true] {
            for (us, rate, depth) in [
                (200, 500_000_000, 1_000_000),
                (500, 125_000_000, 625_000),
                (1000, 50_000_000, 500_000),
                (5000, 10_000_000, 500_000),
                (20_000, 5_000_000, 1_000_000),
            ] {
                let v = view_for(&h(us * US, AUTO_DEPTH, 0), pair).unwrap();
                assert_eq!((v.h.depth, v.rate, v.depth, v.points), (AUTO_DEPTH, rate, depth, depth));
                assert_eq!((v.memory_start, v.pre, v.post), (0, depth / 2, depth / 2));
            }
        }
    }

    // Break it catches: the substitution not applied or applied before the lane cap, a rate rounded instead of
    // truncated, a division by a zero time base or rate.
    #[test]
    fn the_rate_follows_the_depth_rule() {
        assert_eq!(rate(10_000, 200 * US), 5_000_000);
        assert_eq!(rate(10_000, 2 * US), 500_000_000);
        assert_eq!(rate(10_000, 10 * US), 50_000_000, "100 MSa/s substituted");
        assert_eq!(rate(10_000, 5 * US), 125_000_000, "200 MSa/s substituted");
        assert_eq!(rate(10_000, 50 * US), 10_000_000, "20 MSa/s substituted");
        assert_eq!(rate(1_000_000, 500 * US), 125_000_000);
        assert_eq!(rate(10_000, 1_000_000), LANE_MAX_RATE, "the lane's maximum");
        assert_eq!(rate(1000, 3 * US), 33_333_333);
        assert_eq!((rate(10_000, 0), dt_fs(0)), (0, 0));
        // the frames of a capture: the worked example and products beyond 64 bits (500 µs/div, 20 ms/div)
        assert_eq!(run_frames(200_000_000, 200 * US, 10_000, 1, 30_720), 9);
        assert_eq!(run_frames(2_000_000, 2 * US, 10_000, 1, 30_720), 100);
        assert_eq!(run_frames(500_000_000, 500 * US, 10_000, 1, 30_720), 3);
        assert_eq!(run_frames(20_000_000_000, 20_000 * US, 10_000, 1, 30_720), 1);
        assert_eq!(run_frames(0, 200 * US, 10_000, 1, 30_720), 1, "no sample period");
    }

    // Break it catches: a count of the view off (the memory range not centred or with a fraction, the transfer not the
    // memory length, pre and post not from T0 with the position, the post-fine delay's sign, the frames of a capture),
    // the trigger point's sample in the frame not the pre-trigger points less the range's start.
    #[test]
    fn each_view_matches_the_formulas() {
        let v = view(&h(2 * US, 10_000, 0)).unwrap();
        assert_eq!((v.rate, v.dt, v.memory_start, v.points), (500_000_000, 2_000_000, 0, 10_000));
        assert_eq!((v.pre, v.post, v.post_fine, v.q, v.cap, v.run_frames), (5000, 5000, 0, 512, 30_720, 100));
        // the substituted 10 MSa/s at 50 µs/div: five samples per pixel, the screen the record's middle half
        let v = view(&h(50 * US, 10_000, 0)).unwrap();
        assert_eq!((v.rate, v.memory_start, v.memory_length, v.points), (10_000_000, 2500, 5000, 5000));
        assert_eq!((v.pre, v.post, v.trigger_index()), (5000, 5000, 2500));
        // 1M points at 500 µs/div: 125 MSa/s, 625 samples per pixel
        let v = view(&h(500 * US, 1_000_000, 0)).unwrap();
        assert_eq!((v.memory_start, v.memory_length, v.q, v.cap, v.run_frames), (187_500, 625_000, 32_768, 480, 1));
        // 1k at 200 ns/div: one sample a pixel at 500 MSa/s, 1000 frames a capture
        let v = view(&h(200_000_000, 1000, 0)).unwrap();
        assert_eq!((v.rate, v.points, v.pre, v.q, v.run_frames), (500_000_000, 1000, 500, 64, 1000));
        // the position -4 µs at 2 µs/div: the pre- and post-trigger points the CPU writes for it
        let v = view(&h(2 * US, 10_000, -4 * US)).unwrap();
        assert_eq!((v.pre, v.post, v.post_fine, v.memory_start, v.trigger_index()), (7000, 3000, 0, 0, 7000));
        let v = view(&h(2 * US, 10_000, 4 * US)).unwrap();
        assert_eq!((v.pre, v.post, v.trigger_index()), (3000, 7000, 3000));
        // a position between two samples: the post points rounded up, the rest a negative post-fine delay
        let v = view(&h(2 * US, 10_000, -4 * US - 1_000_000)).unwrap();
        assert_eq!((v.pre, v.post, v.post_fine), (7000, 3000, -1_000_000));
        // the position's limits: a sample inside the screen's edges, the memory range unchanged
        let at = |d| view(&h(50 * US, 10_000, d));
        let limit = at(0).unwrap().delay_limit();
        assert_eq!(limit, 500 * US - 100_000_000);
        assert_eq!(at(300 * US).map(|v| (v.memory_start, v.transfer_trigger() as i32)), Ok((2500, -500)));
        assert_eq!(at(-300 * US).map(|v| (v.memory_start, v.transfer_trigger() as i32)), Ok((2500, 5500)));
        for bad in [limit + 1, -limit - 1, 500 * US, i64::MIN, i64::MAX] {
            assert!(at(bad).unwrap_err().contains("the trigger point inside the record"), "{}", bad);
        }
    }

    // Break it catches: a setting outside what is covered taken (a depth beyond 1M or the series' refused 5M, a time
    // base off the grid, a rate above 500 MSa/s, Peak, High res or Average at a fraction of a sample per pixel, a
    // record whose span and AUTO's timeout exceed half the capture's limit), a value of the unit in a message.
    #[test]
    fn what_is_not_covered_is_refused() {
        for (bad, why) in [
            (h(200 * US, 5_000_000, 0), "the depth 5M points"),
            (h(300 * US, 10_000, 0), "300 us/div is not a time base of the 1-2-5 grid"),
            (h(0, 10_000, 0), "not a time base"),
            (h(-200 * US, 10_000, 0), "not a time base"),
            (
                h(50_000 * US, 10_000, 0),
                "50 ms/div at 10k points: the record and AUTO's timeout take longer than 1000 ms",
            ),
            (h(1_000_000_000 * US, 1_000_000, 0), "1000 s/div"),
        ] {
            assert!(view(&bad).unwrap_err().contains(why), "{:?}: {}", bad, view(&bad).unwrap_err());
        }
        for processing in [Processing::Peak, Processing::HighRes(HighRes::Six), Processing::Average(16)] {
            // the modes keep the stock rate: above 500 MSa/s refused, not taken at 500 MSa/s
            let e = view_for_mode(&h(US / 2, 10_000, 0), false, processing).unwrap_err();
            assert!(e.contains("500 ns/div at 10k points: 2000 MSa/s is above the 500 MSa/s covered"), "{e}");
            let e = view_for_mode(&h(5 * US, 10_000, 0), false, processing).unwrap_err();
            assert!(
                e.contains("125 MSa/s gives no whole number of samples per pixel, which this mode requires"),
                "{e}"
            );
        }
    }

    // Break it catches: a time base whose stock rate gives a fraction of a sample per pixel, or less than one, refused
    // or given a window that does not cover the screen, is not centred in the record, is longer than the record or not
    // of the smallest whole number of samples per pixel; a window whose record equals the screen not the whole record;
    // the trigger's index in the window not the trigger's time from the window's first sample (where the window is
    // wider than the screen, `(5 * S - T) / dt` is the screen's left edge, not the window's); a layout left out.
    #[test]
    fn a_fraction_of_a_sample_per_pixel_takes_the_smallest_whole_window_that_covers_the_screen() {
        let ns = US / 1000;
        for layout in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
            let at = |s: i64, d: u32, t: i64| view_for_lanes(&h(s, d, t), layout, Processing::Normal).unwrap();
            // stock's rate, the window's start and length, compression, points: the record covers the screen
            for (s, d, rate, start, length) in [
                (US, 1000, 50_000_000, 0, 1000),
                (5 * US, 1000, 10_000_000, 0, 1000),
                (500 * ns, 1000, 125_000_000, 0, 1000),
                (5 * US, 10_000, 125_000_000, 1500, 7000),
                (50 * US, 100_000, 125_000_000, 18_500, 63_000),
            ] {
                let v = at(s, d, 0);
                assert_eq!((v.rate, v.memory_start, v.memory_length), (rate, start, length), "{s} {d} {layout:?}");
                assert_eq!((v.compression, v.points, v.pre, v.post), (1, length, d / 2, d / 2), "{s} {d}");
                assert_eq!(tx8(v.points), v.points, "the transmit count is the read's");
                assert!(i128::from(v.memory_length) * i128::from(v.dt) > i128::from(10 * s), "wider than the screen");
                let whole = (s / 100 + v.dt - 1) / v.dt;
                assert_eq!(i64::from(v.memory_length), (1000 * whole).min(i64::from(d)), "{s} {d}");
                assert_eq!((v.trigger_index(), v.transfer_trigger()), (length / 2, f64::from(length / 2)));
            }
            // the same plan as a time base the record of whole samples covers: only the frames of a capture differ
            for (s, slower, d) in [(US, 2 * US, 1000), (5 * US, 10 * US, 1000)] {
                let (v, w) = (at(s, d, 0), at(slower, d, 0));
                assert_eq!(
                    (v.rate, v.depth, v.memory_start, v.memory_length, v.compression, v.points, v.pre, v.q),
                    (w.rate, w.depth, w.memory_start, w.memory_length, w.compression, w.points, w.pre, w.q)
                );
            }
            // a position: the trigger's index from the window's first sample, also off the window
            let v = at(5 * US, 10_000, 3 * US);
            assert_eq!((v.memory_start, v.transfer_trigger()), (1500, 3125.0));
            let v = at(5 * US, 10_000, -36 * US);
            assert_eq!(v.transfer_trigger(), 8000.0, "beyond the window's end");
        }
    }

    // Break it catches: the 1 GSa/s cell taken on two or more lanes, in another mode or without the cell, or taken as
    // the fallback of a higher stock rate; a stock 1 GSa/s refused where 500 MSa/s covers it.
    #[test]
    fn only_a_single_normal_lane_gets_the_one_gigasample_rate_cell() {
        assert_eq!(LaneMode::Single.max_rate(), 4_000_000_000);
        for (fs, depth) in [(US / 10, 1000), (US, 10_000), (10 * US, 100_000), (100 * US, 1_000_000), (100 * US, 0)] {
            let h = h(fs, depth, 0);
            let v = view_at(&h, LaneMode::Single, Processing::Normal, RateCells::HIGH).unwrap();
            assert_eq!((v.rate, v.dt), (SINGLE_HIGH_RATE, 1_000_000));
            assert_eq!(view(&h).map(|v| v.rate), Ok(RATE_MAX), "the plain view never takes the cell");
            for lanes in [LaneMode::Pair, LaneMode::Quad] {
                assert_eq!(view_for_lanes(&h, lanes, Processing::Normal).map(|v| v.rate), Ok(RATE_MAX));
            }
            let standard = view_at(&h, LaneMode::Single, Processing::Normal, RateCells::STANDARD).unwrap();
            assert_eq!(
                (standard.rate, RateCells::of(&standard), RateCells::of(&v)),
                (RATE_MAX, RateCells::STANDARD, RateCells::HIGH)
            );
            assert!(view_for_mode(&h, false, Processing::Peak).is_err());
            // Average keeps an explicit depth's stock rate, 1 GSa/s here, which it does not take; its Auto record takes
            // 500 MSa/s, never the cell
            let average = view_for_mode(&h, false, Processing::Average(16)).map(|v| v.rate);
            assert_eq!(average.ok(), (depth == AUTO_DEPTH).then_some(RATE_MAX), "{fs} fs/div at {depth}");
        }
        // the 2 or 4 GSa/s with the cell: 500 MSa/s, never 1 GSa/s
        let high = |h: &Horizontal| view_at(h, LaneMode::Single, Processing::Normal, RateCells::HIGH).map(|v| v.rate);
        assert_eq!(high(&h(US / 2, 10_000, 0)), Ok(RATE_MAX));
        assert_eq!(high(&h(2 * US, 1_000_000, 0)), Ok(RATE_MAX));
        assert_eq!(substitute_rate(1_250_000_000), SINGLE_HIGH_RATE);
        assert_eq!(
            [
                (true, true, Processing::Normal),
                (false, true, Processing::Normal),
                (true, false, Processing::Normal),
                (true, true, Processing::Peak)
            ]
            .map(|(ready, edge, p)| RateCells::when(ready, edge, p).high),
            [true, false, false, false]
        );
    }

    #[test]
    fn only_fast_normal_records_at_the_floor_need_shorter_batches() {
        for (layout, frames, bytes) in
            [(LaneMode::Single, 2080, 2016), (LaneMode::Pair, 1044, 4016), (LaneMode::Quad, 523, 8016)]
        {
            assert!(frames * bytes <= 4_194_304 && (frames + 1) * bytes > 4_194_304);
            for ns in [1, 2, 5, 10, 20, 50] {
                for d in [AUTO_DEPTH, 1000] {
                    let request = h(ns * US / 1000, d, 0);
                    for cells in [RateCells::STANDARD, RateCells::HIGH] {
                        let v = view_at(&request, layout, Processing::Normal, cells).unwrap();
                        assert_eq!((v.h.depth, v.depth, v.points, v.rate), (d, 1000, 1000, RATE_MAX));
                        assert_eq!((v.memory_start, v.memory_length, v.compression), (0, 1000, 1));
                        assert_eq!((v.pre, v.post, v.delay_limit()), (500, 500, 998_000_000));
                        assert_eq!(v.run_frames, frames, "{layout:?} {ns} ns/div");
                        assert!(v.short_batch(layout));
                        assert!(v.full_batch(layout).unwrap_err().contains("frames do not fit one read"));
                        for mode in [Processing::Peak, Processing::Average(2), Processing::HighRes(HighRes::Six)] {
                            assert!(view_at(&request, layout, mode, cells).is_err());
                        }
                    }
                }
            }
        }
    }

    // Break it catches: a rate other than the stock rate where the cells admit it (every view covered before would
    // change), other than 500 MSa/s where they do not, 1 GSa/s by fallback; a record shorter than the screen, a window
    // that does not cover it or is not centred; a setting held below 50 ms/div; a layout, depth or cell left out.
    #[test]
    fn a_rate_above_those_admitted_takes_500_msas_and_the_record_covers_the_screen() {
        let ms = 1000 * US;
        for layout in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
            for cells in [RateCells::STANDARD, RateCells::HIGH] {
                for d in
                    std::iter::once(AUTO_DEPTH).chain(DEPTHS).filter(|&d| d == AUTO_DEPTH || layout.supported_depth(d))
                {
                    for s in timebase_grid() {
                        let v = view_at(&h(s, d, 0), layout, Processing::Normal, cells);
                        let held = s >= 50 * ms;
                        assert_eq!(v.is_err(), held, "{} {} {layout:?} {cells:?}: {v:?}", timebase_text(s), d);
                        let Ok(v) = v else { continue };
                        let short = d <= 1000 && s <= 50 * US / 1000;
                        assert_eq!(v.short_batch(layout), short, "{} {d} {layout:?}", timebase_text(s));
                        assert_eq!(v.full_batch(layout).is_err(), short);
                        // every transfer is what the read takes: its transmit count is its points
                        assert_eq!(tx8(v.points), v.points, "{s} {d} {layout:?} {cells:?}");
                        let d = v.depth;
                        let stock = prepared_rate(d, s, layout.max_rate());
                        let admitted = cells.admit(stock, layout, Processing::Normal);
                        assert!(
                            v.h.depth == AUTO_DEPTH || v.rate == if admitted { stock } else { RATE_MAX },
                            "{s} {d}"
                        );
                        assert!(v.rate != SINGLE_HIGH_RATE || (stock == SINGLE_HIGH_RATE && cells.high));
                        assert!(
                            i128::from(v.depth) * i128::from(v.dt) >= i128::from(10 * s),
                            "the record covers the screen"
                        );
                        assert!(i128::from(v.memory_length) * i128::from(v.dt) >= i128::from(10 * s));
                        assert_eq!(2 * v.memory_start + v.memory_length, d, "centred");
                        assert!(v.memory_length == d || (v.points as i64) % PIXELS == 0, "{s} {d}");
                    }
                }
            }
        }
    }

    // Break it catches: a window of the 500 MSa/s fallback not at its place in the record (a far start not centred, a
    // compression that leaves more than 1000 points per pixel or does not divide it), the pair's 10M at 200 us/div,
    // where a unit of 2026-12-18 moved the time base, not the screen's 1M points in the record's middle.
    #[test]
    fn the_fallbacks_windows_are_the_screen_in_the_records_middle() {
        let ms = 1000 * US;
        for (layout, s, d, start, length, c) in [
            (LaneMode::Pair, 200 * US, 10_000_000, 4_500_000, 1_000_000, 1),
            (LaneMode::Pair, US, 10_000_000, 4_997_500, 5000, 1),
            (LaneMode::Pair, US, 10_000, 2500, 5000, 1),
            (LaneMode::Pair, 200 * US / 1000, 10_000, 4500, 1000, 1),
            (LaneMode::Pair, ms, 25_000_000, 10_000_000, 5_000_000, 5),
            (LaneMode::Single, US, 100_000_000, 49_997_500, 5000, 1),
            (LaneMode::Single, 2 * ms, 100_000_000, 45_000_000, 10_000_000, 10),
            (LaneMode::Single, US / 1000, 10_000_000, 4_999_500, 1000, 1),
            (LaneMode::Quad, 200 * US, 10_000_000, 4_500_000, 1_000_000, 2),
        ] {
            let v = view_at(&h(s, d, 0), layout, Processing::Normal, RateCells::STANDARD).unwrap();
            assert_eq!(v.rate, RATE_MAX, "{s} {d} {layout:?}");
            assert_eq!((v.memory_start, v.memory_length, v.compression), (start, length, c), "{s} {d} {layout:?}");
            assert_eq!((v.pre, v.post, v.points), (d / 2, d / 2, length / c));
            assert_eq!((v.transfer_trigger(), v.trigger_index()), (f64::from(length / c / 2), length / c / 2));
            // the position's limit is the record's: wider than the stock rate's (2 GSa/s gives 2.5 ms at 10M)
            assert_eq!(v.delay_limit(), i64::from(d / 2) * 2_000_000 - 2_000_000);
        }
    }

    // Break it catches: a covered setting whose frames do not fit one read, a capture beyond its bank, a memory range
    // outside the record, a worst-case capture beyond half the limit, the trigger point off the frame at the position's
    // limits; the covered time bases of each depth not the ones the module's header names.
    #[test]
    fn every_covered_setting_fits_the_read_the_bank_and_the_capture_limit() {
        let ms = 1000 * US;
        let covered = |d: u32| -> Vec<i64> { timebase_grid().filter(|&s| view(&h(s, d, 0)).is_ok()).collect() };
        let expected: Vec<_> = timebase_grid().filter(|&s| s <= 20 * ms).collect();
        for d in [1000, 10_000, 100_000, 1_000_000] {
            assert_eq!(covered(d), expected, "{d}");
            for s in covered(d) {
                let v = view(&h(s, d, 0)).unwrap();
                let bytes = v.run_frames as usize * frame_bytes(v.points, LANES);
                assert!(bytes <= READ_MAX && frame_bytes(v.points, LANES) <= READ_MAX, "{} {}", s, d);
                assert_eq!(tx8(v.points), v.points, "the transmit count is the read's");
                assert!(v.run_frames >= 1 && v.run_frames <= v.cap && v.q * (2 * v.cap) <= MEMORY_BUDGET);
                assert!(v.memory_start + v.memory_length <= d && v.pre + v.post == d);
                // the window covers the screen's ten divisions: exactly, where a pixel holds whole samples
                let window = v.memory_length as i64 * v.dt;
                assert!(window >= 10 * s && v.post_fine == 0, "{} {}", s, d);
                assert_eq!(window == 10 * s, (s / 100) % v.dt == 0, "{} {}", s, d);
                assert_eq!(2 * v.memory_start + v.memory_length, d, "centred");
                let limit = v.delay_limit();
                for p in [limit, -limit] {
                    let w = view(&h(s, d, p)).unwrap();
                    assert!((1..d).contains(&w.pre), "{} {} {}", s, d, p);
                    assert_eq!((w.memory_start, w.memory_length), (v.memory_start, v.memory_length));
                }
            }
        }
    }

    // Break it catches: a screen's binary32 time base not taken as its step, a step's or depth's text that does not
    // come back, a text that is not the screen's form taken.
    #[test]
    fn time_bases_and_depths_have_the_screens_names() {
        assert_eq!(timebase_key(200e-6f32 as f64), Some(200 * US));
        assert_eq!(timebase_key(2e-7f32 as f64), Some(200_000_000));
        assert_eq!(timebase_key(1000.0), Some(1_000_000_000 * US));
        assert_eq!((timebase_key(3e-6), timebase_key(1e-10)), (None, None));
        for s in timebase_grid() {
            assert_eq!(timebase_of_text(&timebase_text(s)), Some(s), "{}", s);
            assert!(timebase_on_grid(s));
        }
        assert_eq!(
            [200_000_000, 2 * US, 200 * US, 20_000 * US, 1_000_000 * US].map(timebase_text),
            ["200 ns/div", "2 us/div", "200 us/div", "20 ms/div", "1 s/div"]
        );
        for bad in ["0.2 us/div", "2000 ns/div", "200 us", "x us/div", "-2 us/div", "200 ps/div"] {
            assert_eq!(timebase_of_text(bad), None, "{}", bad);
        }
        assert_eq!(DEPTHS.map(depth_text), ["1k", "10k", "100k", "1M", "10M", "25M", "50M", "100M"]);
        // the rates of the start's RESULT line
        for (rate, text) in [
            (500_000_000, "500 MSa/s"),
            (12_500_000, "12.5 MSa/s"),
            (SINGLE_HIGH_RATE, "1 GSa/s"),
            (50_000, "50 kSa/s"),
            (5, "5 Sa/s"),
        ] {
            assert_eq!((rate_text(rate), rate_of_text(text)), (text.to_string(), Some(rate)));
        }
        for bad in ["500MSa/s", "0.5 GSa/s", "500 MS/s", "-5 MSa/s", "inf GSa/s", "500.0 MSa/s"] {
            assert_eq!(rate_of_text(bad), None, "{bad}");
        }
        for d in DEPTHS {
            assert_eq!(depth_of_text(&depth_text(d)), Some(d));
        }
        for bad in ["1000", "10K", "0.5M", "1000k", "k", "-1k"] {
            assert_eq!(depth_of_text(bad), None, "{}", bad);
        }
        assert!(!timebase_on_grid(300 * US) && !timebase_on_grid(100_000));
    }
}
