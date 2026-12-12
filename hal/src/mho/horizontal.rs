// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! CH4's horizontal setting, as the stock timing preparation takes it (protocols/mho-acquisition.md, section 1.4): the
//! time base (a step of the 1-2-5 grid), an explicit memory depth and the horizontal position, the sample rate the
//! stock rate rule gives for them, and every count that follows (`View`): the sample period, the selected memory range,
//! the transfer length, the pre- and post-trigger points with the post-fine delay, the allocation, the frame cap and the
//! frames of a capture. `first_frame` composes the acquisition and horizontal configuration from a `View` (and
//! re-exports this module). Arithmetic only; nothing here touches the board.
//!
//! **What is covered** (`view` refuses the rest, with the reason): CH4 alone (lane mode 1), Normal acquisition, the
//! depths 1k, 10k, 100k and 1M points (`DEPTHS`, the stock depth selectors 1 to 4), rates up to 500 MSa/s (`RATE_MAX`),
//! a whole number of 1 to 1000 samples per pixel over a full screen of 1000 pixels (so the stock preparation's Sinc
//! factor is 1, its linear ratio 1:1 and its compression 1, and the transfer is the selected memory range itself),
//! a capture whose record and AUTO timeout fit half the capture's limit (`FRAME_TIME_MAX_FS`), a read within one read
//! of the card-to-host stream (`READ_MAX`), and the trigger point on the screen (`delay_limit_fs`). With 10k points
//! that is 2 µs/div to 20 ms/div; the other depths shift the range by their factor (1k from 200 ns/div, 1M from
//! 200 µs/div), less the time bases whose substituted rate gives no whole number of samples per pixel.

use super::first_frame::{auto_ticks, CLOCK_CYCLE_FS, HOLDOFF_FS, TRIGGER_LIMIT_US};

/// Lane mode 1's maximum rate and lane count on the series 900 (CH4 alone).
pub const LANE_MAX_RATE: u64 = 4_000_000_000;
pub const LANES: u32 = 1;
pub const PAIR_LANE_MAX_RATE: u64 = 2_000_000_000;
pub const PAIR_LANES: u32 = 2;
/// The DDR burst-point count and memory budget, as the stock system uses them.
pub const BURST_POINTS: u32 = 32;
pub const MEMORY_BUDGET: u32 = 0x0200_0000;
/// The first target's time base (200 µs/div, in fs) and explicit depth (10,000 points).
pub const TIMEBASE_FS: i64 = 200_000_000_000;
pub const DEPTH: u32 = 10_000;
/// The depths covered: the stock depth selectors 1 to 4 (points per lane). The larger ones (10M and up; 5M the series
/// refuses) need the transfer's compression (more than 1000 samples per pixel) and frames beyond one read.
pub const DEPTHS: [u32; 4] = [1_000, 10_000, 100_000, 1_000_000];
/// The highest rate covered, Sa/s. Above it the stock acquisition configuration replaces the offset bypass that this
/// module's configuration writes with the interleave (Stray) correction from the unit's stray files, which OOS does not
/// read, and from 1 GSa/s its bandwidth rule selects FIR profiles; neither is implemented.
pub const RATE_MAX: u64 = 500_000_000;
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

/// The depth a `depth_text` names, None for any other text.
pub fn depth_of_text(t: &str) -> Option<u32> {
    let (n, k) = match t.strip_suffix('M').or_else(|| t.strip_suffix('k')) {
        Some(n) => (n, if t.ends_with('M') { 1_000_000 } else { 1000 }),
        None => (t, 1),
    };
    let points = n.parse::<u32>().ok()?.checked_mul(k)?;
    (depth_text(points) == t).then_some(points)
}

/// The prepared rate for an explicit depth, Sa/s: `min(lane maximum, trunc(trunc(D * 10^15 / S) / 10))`, then the stock
/// substitution (`RATE_SUBSTITUTIONS`); 0 for a time base that is not positive (the stock division by 0 gives 0).
pub fn rate(depth: u32, timebase_fs: i64) -> u64 {
    prepared_rate(depth, timebase_fs, LANE_MAX_RATE)
}

fn prepared_rate(depth: u32, timebase_fs: i64, lane_max: u64) -> u64 {
    if timebase_fs <= 0 {
        return 0;
    }
    let r = ((depth as u128 * 1_000_000_000_000_000 / timebase_fs as u128) / 10).min(lane_max as u128) as u64;
    RATE_SUBSTITUTIONS.iter().find(|s| s.0 == r).map_or(r, |s| s.1)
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
/// 1 when none fits, as stock substitutes).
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

/// The bytes of one ordinary main frame of `points` per lane and `lanes` lanes: a 16-byte prefix and the words.
pub fn frame_bytes(points: u32, lanes: u32) -> usize {
    16 + 2 * points as usize * lanes as usize
}

/// The view of a horizontal setting `h`, as the stock preparation computes it: the rate and sample period; the screen
/// span `T - 5 * S` to `T + 5 * S` at the position T and the record from `T0 = T - trunc(D * dt / 2)`, so that the
/// selected memory range (whole points per pixel `S / 100 / dt`, 1000 pixels) starts at `(D - memory length) / 2`
/// whatever the position, with no fraction; Sinc 1, linear 1:1, compression 1, transfer length P = the memory length;
/// the post-trigger points `ceil((D * dt + T0) / dt)` (the span 0 taken as 1), the pre-trigger points the rest of D
/// (at least 0), the post-fine delay `D * dt + T0 - post * dt`; the allocation, frame cap and frames of a capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub h: Horizontal,
    pub rate: u64,
    pub dt: i64,
    pub memory_start: u32,
    pub memory_length: u32,
    pub points: u32,
    pub pre: u32,
    pub post: u32,
    pub post_fine: i64,
    pub q: u32,
    pub cap: u32,
    pub run_frames: u32,
}

impl View {
    /// The trigger point's sample in a frame: the pre-trigger points less the memory range's start.
    pub fn trigger_index(&self) -> u32 {
        self.pre.saturating_sub(self.memory_start)
    }
}

/// The position's limit at the time base `timebase_fs` with the sample period `dt`, fs: the trigger point on the screen,
/// a sample inside either edge (`5 * S - dt` either side of the centre).
pub fn delay_limit_fs(timebase_fs: i64, dt: i64) -> i64 {
    5 * timebase_fs - dt
}

/// The view of `h`, Err where it leaves what this module covers (the module's header), naming the setting and the
/// limit (no unit data).
pub fn view(h: &Horizontal) -> Result<View, String> {
    view_for(h, false)
}

/// Ordinary one- or two-lane view. The stock unextended Normal pair depth policy
/// permits up to 50M points per lane; only the four depths in `DEPTHS` are covered here.
pub fn view_for(h: &Horizontal, pair: bool) -> Result<View, String> {
    let (s, d) = (h.timebase_fs, h.depth);
    let what = || format!("{} at {} points", timebase_text(s), depth_text(d));
    if !DEPTHS.contains(&d) {
        return Err(format!("the depth {} points is not one covered (1k, 10k, 100k, 1M)", depth_text(d)));
    }
    if !timebase_on_grid(s) {
        return Err(format!("{} is not a time base of the 1-2-5 grid", timebase_text(s)));
    }
    let (lane_max, lanes) = if pair { (PAIR_LANE_MAX_RATE, PAIR_LANES) } else { (LANE_MAX_RATE, LANES) };
    let rate = prepared_rate(d, s, lane_max);
    if rate > RATE_MAX {
        return Err(format!("{}: {} MSa/s is above the 500 MSa/s covered", what(), rate / 1_000_000));
    }
    let dt = dt_fs(rate);
    let pixel = s / 100;
    if dt == 0 || s % 100 != 0 || pixel % dt != 0 || !(1..=PIXEL_POINTS_MAX).contains(&(pixel / dt)) {
        return Err(format!(
            "{}: {} MSa/s gives no whole number of 1 to 1000 samples per pixel",
            what(),
            rate as f64 / 1e6
        ));
    }
    let memory_length = PIXELS * (pixel / dt);
    if memory_length > d as i64 || (d as i64 - memory_length) % 2 != 0 {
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
    let limit = delay_limit_fs(s, dt);
    if h.delay_fs.unsigned_abs() > limit as u64 {
        return Err(format!(
            "{}: the position {} us is beyond ±{} us (the trigger point on the screen)",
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
    let q = allocation(d, lanes);
    let cap = frame_cap(q);
    let frames = run_frames(dt, s, d, lanes, cap);
    let points = memory_length as u32;
    if frames as usize * frame_bytes(points, lanes) > READ_MAX {
        return Err(format!("{}: a capture's frames do not fit one read", what()));
    }
    Ok(View {
        h: *h,
        rate,
        dt,
        memory_start: memory_start as u32,
        memory_length: points,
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
mod tests {
    use super::*;

    const US: i64 = 1_000_000_000;

    fn h(timebase_fs: i64, depth: u32, delay_fs: i64) -> Horizontal {
        Horizontal { timebase_fs, depth, delay_fs }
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
        assert!(view_for(&h(US, DEPTH, 0), true).unwrap_err().contains("above the 500 MSa/s"));
        assert!(view_for(&h(20 * US, 50_000_000, 0), true).is_err(), "stock's policy does not imply OOS coverage");
    }

    // Break it catches: the substitution not applied or applied before the lane cap, a rate rounded instead of
    // truncated, a division by a zero time base or rate.
    #[test]
    fn the_rate_is_the_stock_rule() {
        assert_eq!(rate(10_000, 200 * US), 5_000_000);
        assert_eq!(rate(10_000, 2 * US), 500_000_000);
        assert_eq!(rate(10_000, 10 * US), 50_000_000, "100 MSa/s substituted");
        assert_eq!(rate(10_000, 5 * US), 125_000_000, "200 MSa/s substituted");
        assert_eq!(rate(10_000, 50 * US), 10_000_000, "20 MSa/s substituted");
        assert_eq!(rate(1_000_000, 500 * US), 125_000_000);
        assert_eq!(rate(10_000, 1_000_000), LANE_MAX_RATE, "the lane's maximum");
        assert_eq!(rate(1000, 3 * US), 33_333_333);
        assert_eq!((rate(10_000, 0), dt_fs(0)), (0, 0));
        // the frames of a capture: the stock worked example and products beyond 64 bits (500 µs/div, 20 ms/div)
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
    fn the_view_of_each_setting_is_the_stock_formulas() {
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
        // the position -4 µs at 2 µs/div: the pre- and post-trigger points the stock system writes for it
        let v = view(&h(2 * US, 10_000, -4 * US)).unwrap();
        assert_eq!((v.pre, v.post, v.post_fine, v.memory_start, v.trigger_index()), (7000, 3000, 0, 0, 7000));
        let v = view(&h(2 * US, 10_000, 4 * US)).unwrap();
        assert_eq!((v.pre, v.post, v.trigger_index()), (3000, 7000, 3000));
        // a position between two samples: the post points rounded up, the rest a negative post-fine delay
        let v = view(&h(2 * US, 10_000, -4 * US - 1_000_000)).unwrap();
        assert_eq!((v.pre, v.post, v.post_fine), (7000, 3000, -1_000_000));
        // the position's limits: a sample inside the screen's edges, the memory range unchanged
        let at = |d| view(&h(50 * US, 10_000, d));
        let limit = delay_limit_fs(50 * US, 100_000_000);
        assert_eq!(limit, 250 * US - 100_000_000);
        assert_eq!(at(limit).map(|v| (v.memory_start, v.trigger_index())), Ok((2500, 1)));
        assert_eq!(at(-limit).map(|v| (v.memory_start, v.trigger_index())), Ok((2500, 4999)));
        for bad in [limit + 1, -limit - 1, 250 * US, i64::MIN, i64::MAX] {
            assert!(at(bad).unwrap_err().contains("the trigger point on the screen"), "{}", bad);
        }
    }

    // Break it catches: a setting outside what is covered taken (a depth beyond 1M or the series' refused 5M, a time
    // base off the grid, a rate above 500 MSa/s, a substituted rate that gives a fraction of a sample per pixel, a
    // record whose span and AUTO's timeout exceed half the capture's limit), a value of the unit in a message.
    #[test]
    fn what_is_not_covered_is_refused() {
        for (bad, why) in [
            (h(200 * US, 10_000_000, 0), "the depth 10M points is not one covered"),
            (h(200 * US, 5_000_000, 0), "the depth 5M points"),
            (h(200 * US, 0, 0), "the depth 0 points"),
            (h(300 * US, 10_000, 0), "300 us/div is not a time base of the 1-2-5 grid"),
            (h(0, 10_000, 0), "not a time base"),
            (h(-200 * US, 10_000, 0), "not a time base"),
            (h(US, 10_000, 0), "1 us/div at 10k points: 1000 MSa/s is above the 500 MSa/s covered"),
            (h(100 * US, 1_000_000, 0), "100 us/div at 1M points: 1000 MSa/s"),
            (h(5 * US, 10_000, 0), "125 MSa/s gives no whole number"),
            (h(US, 1000, 0), "50 MSa/s gives no whole number"),
            (h(500_000_000, 1000, 0), "500 ns/div at 1k points: 125 MSa/s gives no whole number"),
            (
                h(50_000 * US, 10_000, 0),
                "50 ms/div at 10k points: the record and AUTO's timeout take longer than 1000 ms",
            ),
            (h(1_000_000_000 * US, 1_000_000, 0), "1000 s/div"),
        ] {
            assert!(view(&bad).unwrap_err().contains(why), "{:?}: {}", bad, view(&bad).unwrap_err());
        }
    }

    // Break it catches: a covered setting whose frames do not fit one read, a capture beyond its bank, a memory range
    // outside the record, a worst-case capture beyond half the limit, the trigger point off the frame at the position's
    // limits; the covered time bases of each depth not the ones the module's header names.
    #[test]
    fn every_covered_setting_fits_the_read_the_bank_and_the_capture_limit() {
        let ms = 1000 * US;
        let covered = |d: u32| -> Vec<i64> { timebase_grid().filter(|&s| view(&h(s, d, 0)).is_ok()).collect() };
        let from = |first: i64| -> Vec<i64> {
            let all =
                [1, 2, 5].iter().flat_map(|m| [m * US / 10, m * US, m * 10 * US, m * 100 * US, m * ms, m * 10 * ms]);
            let mut v: Vec<i64> = all.filter(|&s| s >= first && s <= 20 * ms).collect();
            v.sort();
            v
        };
        let without = |v: Vec<i64>, gone: &[i64]| -> Vec<i64> { v.into_iter().filter(|s| !gone.contains(s)).collect() };
        assert_eq!(covered(1000), without(from(200_000_000), &[500_000_000, US, 5 * US]));
        assert_eq!(covered(10_000), without(from(2 * US), &[5 * US]));
        assert_eq!(covered(100_000), without(from(20 * US), &[50 * US]));
        assert_eq!(covered(1_000_000), without(from(200 * US), &[]));
        for d in DEPTHS {
            for s in covered(d) {
                let v = view(&h(s, d, 0)).unwrap();
                let bytes = v.run_frames as usize * frame_bytes(v.points, LANES);
                assert!(bytes <= READ_MAX && frame_bytes(v.points, LANES) <= READ_MAX, "{} {}", s, d);
                assert_eq!(tx8(v.points), v.points, "the transmit count is the read's");
                assert!(v.run_frames >= 1 && v.run_frames <= v.cap && v.q * (2 * v.cap) <= MEMORY_BUDGET);
                assert!(v.memory_start + v.memory_length <= d && v.pre + v.post == d);
                assert_eq!((v.memory_length as i64 * v.dt, v.post_fine), (10 * s, 0), "the screen's ten divisions");
                let limit = delay_limit_fs(s, v.dt);
                for p in [limit, -limit] {
                    let w = view(&h(s, d, p)).unwrap();
                    assert!((1..w.points).contains(&w.trigger_index()), "{} {} {}", s, d, p);
                    assert_eq!((w.memory_start, w.memory_length), (v.memory_start, v.memory_length));
                }
            }
        }
    }

    // Break it catches: a screen's binary32 time base not taken as its step, a step's or depth's text that does not come
    // back, a text that is not the screen's form taken.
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
        assert_eq!(DEPTHS.map(depth_text), ["1k", "10k", "100k", "1M"]);
        for d in DEPTHS {
            assert_eq!(depth_of_text(&depth_text(d)), Some(d));
        }
        for bad in ["1000", "10K", "0.5M", "1000k", "k", "-1k"] {
            assert_eq!(depth_of_text(bad), None, "{}", bad);
        }
        assert!(!timebase_on_grid(300 * US) && !timebase_on_grid(100_000));
    }
}
