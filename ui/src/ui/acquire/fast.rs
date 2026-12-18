// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Place and draw queued frames, with helpers where the workers have cores to spare.

use super::*;
use crate::fastdraw::FAST_WEIGHT;

impl Ui {
    /// The fast path for the queued frames (every one but the newest): placed on several cores (trigger, columns or
    /// screen record, statistics of each frame), then the maps filled in bands, channel by band on several cores.
    /// `helpers`: threads beside the frame loop's (`fast_helpers`). Returns the frames that counted as triggered.
    pub(in crate::ui) fn fast_draw_all(&mut self, frames: Vec<crate::board::Frame>, helpers: usize) -> usize {
        let frames: Vec<std::sync::Arc<crate::board::Frame>> = frames.into_iter().map(std::sync::Arc::new).collect();
        let (w, h) = (self.ph.w, self.ph.h);
        let m = &self.m;
        // the statistics of every frame for the voltage measurements, once the measurements of the record have set
        // up their rows
        let rows_ready = self.results.rows.len() == m.meas.len() + m.meas2.len();
        let fold: [bool; NCH] = std::array::from_fn(|c| {
            rows_ready
                && m.ch[c].on
                && m.meas.iter().any(|&(k, mc)| mc == WaveId::Ch(c) && crate::fastdraw::Fold::covers(k))
        });
        let t0 = std::time::Instant::now();
        let placed = crate::fastdraw::par_map(helpers, &frames, |f| fast_plan(m, w, h, f, fold));
        let t1 = std::time::Instant::now();
        let mut trig = 0;
        for (p, f) in placed.iter().zip(&frames) {
            trig += p.triggered as usize;
            if let FastPlan::Raw { class: Some(k), off, .. } = p.plan {
                self.fast.edges[k] += 1;
                if k == 2 {
                    self.fast.off = (self.fast.off.0 + off, self.fast.off.1.max(off));
                }
            }
            // as the deposit workers (`framestats::fold_frame`): nothing of live-compression pairs (the raw newest
            // frame of the batch counts), of other min/max pairs only what pairs give (Max, Min, Pk-pk)
            if rows_ready && !crate::compress::live(f) {
                for (i, &(k, src)) in self.m.meas.iter().enumerate() {
                    let Some(c) = src.ch() else { continue };
                    if f.envelope && crate::framestats::needs_samples(k) {
                        continue;
                    }
                    if let Some(v) = p.fold[c].and_then(|f| f.get(k)).filter(|v| v.is_finite()) {
                        self.results.rows[i].add(v);
                    }
                }
            }
        }
        // the maps: each channel's frames collected (`fast_deposit_t`: lines as differences, dots as pixels), in bands
        // of columns so one channel alone also spreads over the cores, then added to the map once
        let m = &self.m;
        let on: Vec<usize> = (0..NCH).filter(|&c| m.ch[c].on).collect();
        for &c in &on {
            if self.fast.acc[c].len() != w * (h + 1) {
                self.fast.acc[c] = vec![0; w * (h + 1)];
            }
        }
        let bands = if frames.len() < 2 || on.is_empty() { 1 } else { (helpers + 1).div_ceil(on.len()) };
        let band_cols = w.div_ceil(bands).max(1);
        // the frames collected as differences, folded before they could wrap; or, with a dense frame of dots in the
        // call, as saturating pixels in one go
        let groups = diff_groups(&placed);
        let pixels = groups.is_none();
        let groups = groups.unwrap_or_else(|| std::iter::once(0..placed.len()).collect());
        let mut t_fold = std::time::Duration::ZERO;
        for group in groups {
            let (frames, placed) = (&frames[group.clone()], &placed[group]);
            let mut jobs: Vec<(usize, usize, &mut [u16])> = Vec::new();
            for (c, acc) in self.fast.acc.iter_mut().enumerate() {
                if on.contains(&c) {
                    jobs.extend(
                        acc.chunks_mut(band_cols * (h + 1)).enumerate().map(|(b, band)| (c, b * band_cols, band)),
                    );
                }
            }
            crate::fastdraw::par_each(helpers, jobs, |(c, c_lo, band)| {
                for (f, p) in frames.iter().zip(placed) {
                    fast_deposit_t(m, (w, h), c, (&mut *band, c_lo), f, &p.plan, pixels);
                }
            });
            // the rows the frames touched, per channel: only those are added (a trace covers a part of the height)
            let rows: [(usize, usize); NCH] = std::array::from_fn(|c| {
                placed.iter().fold((usize::MAX, 0), |(a, b), p| {
                    let (x, y) = match &p.plan {
                        FastPlan::Raw { drawn: false, .. } => (usize::MAX, 0),
                        FastPlan::Raw { spans, .. } => spans[c].as_ref().map_or((0, h), crate::fastdraw::span_rows),
                        // a screen record: its points' rows (a segment between two points stays between them)
                        FastPlan::Rec(rec) => rec_rows(m, h, c, &rec.ch[c]),
                    };
                    (a.min(x), b.max(y))
                })
            });
            let t2 = std::time::Instant::now();
            let pairs: Vec<(usize, &mut Vec<u16>, &mut Vec<u16>)> = self
                .ph
                .map
                .iter_mut()
                .zip(self.fast.acc.iter_mut())
                .enumerate()
                .filter(|(c, _)| on.contains(c))
                .map(|(c, (a, b))| (c, a, b))
                .collect();
            crate::fastdraw::par_each(helpers, pairs, |(c, map, acc)| {
                let fold = if pixels { crate::fastdraw::fold_dots_t } else { crate::fastdraw::fold_t };
                fold(map, acc, w, h, band_cols, rows[c].0..rows[c].1)
            });
            t_fold += t2.elapsed();
        }
        let (a, b) = ((t1 - t0).as_secs_f32() * 1e3, t1.elapsed().as_secs_f32() * 1e3);
        self.fast.t_ab.0 += 0.05 * (a - self.fast.t_ab.0);
        self.fast.t_ab.1 += 0.05 * (b - self.fast.t_ab.1);
        self.fast.t_fold += 0.05 * (t_fold.as_secs_f32() * 1e3 - self.fast.t_fold);
        self.fast.n += 0.05 * (frames.len() as f32 - self.fast.n);
        trig
    }
}

/// The frames that fit into the fast path's next screen after drawing `n` frames in `ms` with `budget` ms
/// (`FastPath::take`).
pub(in crate::ui) fn fast_take_next(take: f32, n: usize, ms: f32, budget: f32) -> f32 {
    let est = n as f32 * budget / ms;
    let limited = n >= (take as usize).clamp(4, crate::board::QUEUE_MAX);
    if ms > budget || (limited && est > take) {
        (take + 0.5 * (est - take)).clamp(4.0, crate::board::QUEUE_MAX as f32)
    } else {
        take
    }
}

/// What the fast display path does with one frame (`fast_plan`).
pub enum FastPlan {
    /// sparse views (fewer than 2 samples a column), envelopes, roll and scan: a screen record, drawn as a trace
    /// (made here, so the interpolation is spread over the frames, not the channels)
    Rec(crate::wave::Record),
    /// dense views: the raw samples with the trigger at sample `ti`; `class`: the `FastPath::edges` index (None: the
    /// source is an LA line), `off`: how far the edge was from the hardware point (class 2); per channel the columns'
    /// spans (None: dots, drawn sample by sample); `drawn` false: triggered on the other slope (#581), counted, not drawn
    Raw { ti: f64, class: Option<usize>, off: f64, spans: [Option<crate::fastdraw::Spans>; NCH], drawn: bool },
}

/// One frame placed by `fast_plan`: how to draw it, whether it counts as triggered (false if its trigger edge was not
/// found near the hardware trigger point), and per channel the voltage values of the statistics (where wanted).
pub struct FastFrame {
    pub plan: FastPlan,
    pub triggered: bool,
    pub fold: [Option<crate::fastdraw::Fold>; NCH],
    /// at most how many spans or dots of `FAST_WEIGHT` the frame puts on one column of a channel that is on (`Ui::
    /// fast_draw_all` folds the differences before their sum could wrap); None: no bound, the dots of a dense frame,
    /// which are collected as saturating pixels
    pub per_column: Option<usize>,
}

/// Helper threads of the fast path (`Ui::fast_draw_all`): none while the deposit workers have batches to draw, where
/// they keep the small cores busy: a helper there waited for a core, and the frame loop for the helper (issue #186);
/// the queue then holds only the newest frame of each batch, one or two a screen. Without batches to draw (batches of
/// one frame, at slow time bases) every frame comes through the queue, and the helpers draw them: the frame loop
/// alone took fewer of them a screen and left the others out (unit 2026-11-18).
pub(in crate::ui) fn fast_helpers() -> usize {
    if crate::drawpipe::pipe().is_some_and(|p| p.busy()) {
        0
    } else {
        crate::fastdraw::helpers()
    }
}

/// Where channel `c` of a dense frame lands on the `w` x `h` map with the trigger at sample `ti`.
fn raw_map(m: &Model, w: usize, h: usize, c: usize, f: &crate::board::Frame, ti: f64) -> crate::fastdraw::Map {
    let x_per_sample = f.dt / m.time_per_div() as f64 * w as f64 / HDIV as f64;
    crate::drawpipe::screen_map(m, w, h, c, x_per_sample, ti)
}

/// One frame of the fast path placed on the screen (`w` x `h` map): the trigger, the columns of a dense frame or the
/// screen record of a sparse one, and the statistics of the channels in `fold`. Touches nothing but the frame, so the
/// frames of a batch are placed on several cores; this is where most of the work is.
pub fn fast_plan(
    m: &Model,
    w: usize,
    h: usize,
    f: &std::sync::Arc<crate::board::Frame>,
    fold: [bool; NCH],
) -> FastFrame {
    let tdiv = m.time_per_div() as f64;
    let window = tdiv * HDIV as f64;
    let t_first = m.delay as f64 - window / 2.0;
    let x_per_sample = f.dt / tdiv * w as f64 / HDIV as f64;
    if x_per_sample > 0.5 || f.envelope || f.roll || f.scan || crate::wave::drawn_as_record(f, m) {
        // the record's 3600 points: fewer thin out the picture of a fast signal (at 8 samples a period, two points a
        // column lit a fifth fewer pixels than 3600, and those a sixth fewer than a nearly continuous curve); none of a
        // frame triggered on the other slope (#581): nothing drawn, as on the workers (`wave::draw_record`)
        let Some(rec) = crate::wave::to_record_drawn(f, m, FAST_POINTS, window, t_first) else {
            let spans = std::array::from_fn(|_| None);
            let plan = FastPlan::Raw { ti: f.pre as f64, class: None, off: 0.0, spans, drawn: false };
            return FastFrame { plan, triggered: false, fold: [None; NCH], per_column: Some(0) };
        };
        // the statistics on the screen record, as the measurements of a sparse record; none of a frame drawn as its
        // record, as on the workers (`framestats::fold_frame`): its measurements come from the record path
        let counts = !crate::wave::drawn_as_record(f, m);
        let fold =
            std::array::from_fn(|c| (counts && fold[c] && m.ch[c].on).then(|| crate::fastdraw::Fold::of(&rec.ch[c])));
        let triggered = rec.triggered;
        let per_column = Some(record_per_column(w));
        return FastFrame { plan: FastPlan::Rec(rec), triggered, fold, per_column };
    }
    let src = &f.ch[m.trig_src];
    let col = (1.0 / x_per_sample).floor().clamp(1.0, 256.0) as usize;
    // the full search of `fastdraw::edge_smooth` (the workers take `oos_dsp::edges::near::edge_smooth_near`)
    let t = crate::drawpipe::refine_edge(m, f, col, |s| crate::fastdraw::edge_smooth(src, f.pre, s, |_| true));
    let (class, off) = t.class.map_or((None, 0.0), |(k, d)| (Some(k), d));
    // triggered on the other slope (#581): nothing drawn, as on the workers (`drawpipe::dense`); its edge class is
    // counted all the same
    if t.wrong {
        let spans = std::array::from_fn(|_| None);
        let plan = FastPlan::Raw { ti: t.ti, class, off, spans, drawn: false };
        return FastFrame { plan, triggered: false, fold: [None; NCH], per_column: Some(0) };
    }
    let ti = t.ti;
    let used = |c: usize| m.ch[c].on && !f.ch[c].is_empty();
    let spans = std::array::from_fn(|c| {
        (used(c) && !m.dots.yt()).then(|| crate::fastdraw::spans(w, h, &f.ch[c], &raw_map(m, w, h, c, f, ti)))
    });
    // the statistics on the samples of the screen window, as the measurements of a dense record
    let fold = std::array::from_fn(|c| {
        (fold[c] && used(c)).then(|| {
            let v = &f.ch[c];
            let i0 = ((ti + t_first / f.dt).floor().max(0.0) as usize).min(v.len());
            let i1 = ((ti + (t_first + window) / f.dt).ceil().max(0.0) as usize).min(v.len());
            crate::fastdraw::Fold::of(&v[i0..i1.max(i0)])
        })
    });
    // lines: one span a column (`fastdraw::spans`); dots: every sample of a column, without a bound
    let per_column = (!m.dots.yt()).then_some(1);
    FastFrame { plan: FastPlan::Raw { ti, class, off, spans, drawn: true }, triggered: t.triggered, fold, per_column }
}

/// At most how many spans or dots a screen record of `FAST_POINTS` points puts on one column of a channel in a `w`
/// columns wide picture (`wave::trace_columns`), without looking at its points. The points are `w / FAST_POINTS`
/// columns apart (the record spans the screen), so a column holds at most `FAST_POINTS / w + 1` of them. Dots: one
/// for each of those points, or for each min/max pair with a point there. Lines: one span for each run of finite points
/// that reaches the column (`oos_dsp::lines`, `wave::trace_points`: a point that is not finite ends the line, and the
/// columns of the points rise), each with a point there. That is the most found; the other two are reserve, for the
/// rounding of the columns and for a pair or run that crosses a column without a point in it (only in a picture wider
/// than `FAST_POINTS`). 6 at a width of 970.
fn record_per_column(w: usize) -> usize {
    FAST_POINTS / w.max(1) + 3
}

/// The rows (first, last + 1) the points `v` of channel `c` of a screen record fall on, within a map `h` high.
fn rec_rows(m: &Model, h: usize, c: usize, v: &[f32]) -> (usize, usize) {
    let ch = &m.ch[c];
    let (vpd, ppd_y) = (ch.volts_per_div(), h as f32 / VDIV);
    let (lo, hi) =
        v.iter().filter(|x| x.is_finite()).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &x| (a.min(x), b.max(x)));
    if lo > hi {
        return (usize::MAX, 0);
    }
    let y = |val: f32| h as f32 / 2.0 - (val + ch.offset) / vpd * ppd_y;
    // rounded as `wave::trace_columns`, one row of slack each side
    let (a, b) = (y(hi).round() - 1.0, y(lo).round() + 1.0);
    (a.max(0.0) as usize, (b.max(-1.0) + 1.0).min(h as f32) as usize)
}

/// The points of a sparse frame's screen record in the fast path (`fast_plan`).
const FAST_POINTS: usize = 3600;

/// A full queue of screen records in a picture as wide as the screen's (970 columns) is one group of differences
/// (`diff_groups`, `record_per_column`).
const _: () = assert!(crate::board::QUEUE_MAX * (FAST_POINTS / 970 + 3) * FAST_WEIGHT as usize <= u16::MAX as usize);

/// The frames of a call (`Ui::fast_draw_all`) in groups whose spans and dots fit the wrapping `u16` differences: a
/// group's spans of weight `FAST_WEIGHT` (`FastFrame::per_column`) on one column, so on one pixel, sum to at most
/// 65,535, and its fold is exact. A full queue of hardware frames (`QUEUE_MAX`) is one group. None when a frame has
/// no bound (dense dots) or does not fit a group of its own (a record in a picture one column wide): the call
/// collects saturating pixels then.
pub(in crate::ui) fn diff_groups(placed: &[FastFrame]) -> Option<Vec<std::ops::Range<usize>>> {
    let mut groups = Vec::new();
    let (mut start, mut sum) = (0, 0usize);
    for (i, p) in placed.iter().enumerate() {
        let add = p.per_column?.checked_mul(FAST_WEIGHT as usize).filter(|&a| a <= u16::MAX as usize)?;
        if sum > 0 && sum + add > u16::MAX as usize {
            groups.push(start..i);
            (start, sum) = (i, 0);
        }
        sum += add;
    }
    groups.push(start..placed.len());
    Some(groups)
}

/// Channel `c` of a placed frame into a band of its collected differences (`fastdraw::diff_span`) or, with `pixels`,
/// of its collected saturating pixels (`oos_dsp::columns::dot_span`; the dots of a dense frame, `diff_groups`): the
/// columns `c_lo ..` of a map `w` x `h`, `h + 1` rows of them.
pub fn fast_deposit_t(
    m: &Model,
    (w, h): (usize, usize),
    c: usize,
    (band, c_lo): (&mut [u16], usize),
    f: &crate::board::Frame,
    p: &FastPlan,
    pixels: bool,
) {
    if !m.ch[c].on {
        return;
    }
    match p {
        FastPlan::Rec(rec) => {
            if !rec.ch[c].is_empty() {
                let bw = band.len() / (h + 1);
                let c_hi = (c_lo + bw) as i32;
                let trace = crate::wave::Trace::record(c, m, rec);
                let put = if pixels { oos_dsp::columns::dot_span } else { crate::fastdraw::diff_span };
                crate::wave::trace_columns(w, h, &trace, (c_lo as i32, c_hi), |cx, r0, r1, wt| {
                    put(band, bw, cx as usize - c_lo, r0 as usize, r1 as usize, wt);
                });
            }
        }
        FastPlan::Raw { drawn: false, .. } => {}
        FastPlan::Raw { ti, spans, .. } => match &spans[c] {
            Some(s) => crate::fastdraw::add_spans_t(band, h, c_lo, s, FAST_WEIGHT, pixels),
            None if !f.ch[c].is_empty() => {
                crate::fastdraw::deposit_dots_t(band, h, c_lo, &f.ch[c], &raw_map(m, w, h, c, f, *ti), FAST_WEIGHT)
            }
            None => {}
        },
    }
}

/// Channel `c` of a placed frame into that channel's whole map `map` (`w` x `h`): one frame after the other straight
/// into the row-major map, the tests' reference for the fast path's drawing.
#[cfg(test)]
pub fn fast_deposit(m: &Model, w: usize, h: usize, c: usize, map: &mut [u16], f: &crate::board::Frame, p: &FastPlan) {
    if !m.ch[c].on {
        return;
    }
    match p {
        FastPlan::Rec(rec) => {
            if !rec.ch[c].is_empty() {
                crate::wave::draw_trace(map, w, h, 0, &crate::wave::Trace::record(c, m, rec));
            }
        }
        FastPlan::Raw { drawn: false, .. } => {}
        FastPlan::Raw { ti, spans, .. } => match &spans[c] {
            Some(s) => crate::fastdraw::add_spans(map, w, 0, s, 24),
            None if !f.ch[c].is_empty() => {
                crate::fastdraw::deposit_dots_band(map, w, 0, h, &f.ch[c], &raw_map(m, w, h, c, f, *ti), 24)
            }
            None => {}
        },
    }
}
