// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Place and draw queued frames, with helpers where the workers have cores to spare.

use super::*;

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
        // the maps: each channel's frames collected as differences (`fastdraw::diff_span`), in bands of columns so one
        // channel alone also spreads over the cores, then summed into the map once
        let m = &self.m;
        let on: Vec<usize> = (0..NCH).filter(|&c| m.ch[c].on).collect();
        for &c in &on {
            if self.fast.acc[c].len() != w * (h + 1) {
                self.fast.acc[c] = vec![0; w * (h + 1)];
            }
        }
        let bands = if frames.len() < 2 || on.is_empty() { 1 } else { (helpers + 1).div_ceil(on.len()) };
        let band_cols = w.div_ceil(bands).max(1);
        let mut jobs: Vec<(usize, usize, &mut [u16])> = Vec::new();
        for (c, acc) in self.fast.acc.iter_mut().enumerate() {
            if on.contains(&c) {
                jobs.extend(acc.chunks_mut(band_cols * (h + 1)).enumerate().map(|(b, band)| (c, b * band_cols, band)));
            }
        }
        crate::fastdraw::par_each(helpers, jobs, |(c, c_lo, band)| {
            for (f, p) in frames.iter().zip(&placed) {
                fast_deposit_t(m, (w, h), c, band, c_lo, f, &p.plan);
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
            crate::fastdraw::fold_t(map, acc, w, h, band_cols, rows[c].0..rows[c].1)
        });
        let (a, b) = ((t1 - t0).as_secs_f32() * 1e3, t1.elapsed().as_secs_f32() * 1e3);
        self.fast.t_ab.0 += 0.05 * (a - self.fast.t_ab.0);
        self.fast.t_ab.1 += 0.05 * (b - self.fast.t_ab.1);
        self.fast.t_fold += 0.05 * (t2.elapsed().as_secs_f32() * 1e3 - self.fast.t_fold);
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
        // column lit a fifth fewer pixels than 3600, and those a sixth fewer than a nearly continuous curve)
        let rec = crate::wave::to_record(f, m, 3600, window, t_first);
        // the statistics on the screen record, as the measurements of a sparse record; none of a frame drawn as its
        // record, as on the workers (`framestats::fold_frame`): its measurements come from the record path
        let counts = !crate::wave::drawn_as_record(f, m);
        let fold =
            std::array::from_fn(|c| (counts && fold[c] && m.ch[c].on).then(|| crate::fastdraw::Fold::of(&rec.ch[c])));
        let triggered = rec.triggered;
        return FastFrame { plan: FastPlan::Rec(rec), triggered, fold };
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
        return FastFrame { plan, triggered: false, fold: [None; NCH] };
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
    FastFrame { plan: FastPlan::Raw { ti, class, off, spans, drawn: true }, triggered: t.triggered, fold }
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

/// Channel `c` of a placed frame into a band of its collected differences (`fastdraw::diff_span`): the columns
/// `c_lo ..` of a map `w` x `h`, `h + 1` rows of them.
pub fn fast_deposit_t(
    m: &Model,
    (w, h): (usize, usize),
    c: usize,
    band: &mut [u16],
    c_lo: usize,
    f: &crate::board::Frame,
    p: &FastPlan,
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
                crate::wave::trace_columns(w, h, &trace, (c_lo as i32, c_hi), |cx, r0, r1, wt| {
                    crate::fastdraw::diff_span(band, bw, cx as usize - c_lo, r0 as usize, r1 as usize, wt);
                });
            }
        }
        FastPlan::Raw { drawn: false, .. } => {}
        FastPlan::Raw { ti, spans, .. } => match &spans[c] {
            Some(s) => crate::fastdraw::add_spans_t(band, h, c_lo, s, 24),
            None if !f.ch[c].is_empty() => {
                crate::fastdraw::deposit_dots_t(band, h, c_lo, &f.ch[c], &raw_map(m, w, h, c, f, *ti), 24)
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
