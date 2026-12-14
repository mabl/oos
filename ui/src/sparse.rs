// SPDX-License-Identifier: GPL-2.0-or-later

//! Sparse frames on the fast display path (fork, docs/fork/perf-plan.md item 4): fewer than two samples per screen
//! column, the short time bases where the waveform rate peaks. The fast path made a full screen record of each such
//! frame (`wave::to_record`: a copy of the frame, every channel, the raw window and the LA record) only to draw its
//! points. `draw_rows` computes the same points of the channels that are on, with the same expressions, into reused
//! buffers and draws them. It answers only in the plain case (edge trigger found on a channel, interpolated points);
//! everything else returns None and takes `to_record` as before. The interpolated points come from the fixed-point
//! kernel of the screen record (`oos_dsp::interp::lanczos8_fixed`), so both draw the same picture.
//!
//! `acq.interp = fast` (or OOS_INTERP=fast) draws the sinc curve from a grid of `GRID` points per sample where that is
//! cheaper (short time bases), within half a pixel of the exact points and one pixel on the screen (guarded); `exact`
//! stays the default until a screenshot comparison on the unit.

use crate::board::{Board, Frame};
use crate::model::*;
use crate::wave::edge_near;
use crate::wave::Phosphor;
use std::cell::RefCell;
use std::ops::Range;

/// Points of the screen record, as in `Source::acquire` and the fast path (`drawpipe::draw_frame`).
pub const POINTS: usize = 3600;

thread_local! {
    static BUF: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// Draws a sparse frame into `ph` like `to_record` + `draw_ex` with weight `wgt`: Some(triggered), or None when the
/// frame needs `to_record` (then nothing is drawn). The rows of each channel's map it added to go to `rows`
/// (`wave::draw_trace`; a channel it does not draw keeps its entry): the drawers fold only those (`drawpipe::fold`).
pub fn draw_rows(ph: &mut Phosphor, m: &Model, f: &Frame, wgt: u16, rows: &mut [Range<usize>; NCH]) -> Option<bool> {
    draw_in(ph, m, f, wgt, interp(), rows)
}

/// `draw_rows` with interpolation `mode`, without the rows.
#[cfg(test)]
pub fn draw_with(ph: &mut Phosphor, m: &Model, f: &Frame, wgt: u16, mode: Interp) -> Option<bool> {
    draw_in(ph, m, f, wgt, mode, &mut Default::default())
}

/// `draw_rows` with interpolation `mode`.
fn draw_in(
    ph: &mut Phosphor,
    m: &Model,
    f: &Frame,
    wgt: u16,
    mode: Interp,
    rows: &mut [Range<usize>; NCH],
) -> Option<bool> {
    let tdiv = m.time_per_div() as f64;
    let window = tdiv * HDIV as f64;
    let t_first = m.delay as f64 - window / 2.0;
    let n = POINTS;
    let dt = window / n as f64;
    // the interpolated branch of `to_record` only: high res, a Peak frame below the full rate (its samples are minimum
    // and maximum in turn, `wave::frame_peak`) and min/max pairs go there, and look for
    // their trigger there themselves (before the search here, each such frame was searched twice)
    let per = dt / f.dt;
    if f.envelope || per >= 2.0 || crate::wave::drawn_as_record(f, m) {
        return None;
    }
    let ti = trigger(f, m, n, window, t_first)?;
    let sparse = f.dt > 2.0 * dt;
    crate::wave::places(t_first, dt, f.dt, n, |u| {
        draw_points(ph, m, f, (wgt, mode, rows), (ti, t_first, dt, n, sparse), u);
    });
    Some(true)
}

/// The points of `draw_with` from their places `u` in samples (`wave::places`): the point k at `ti + u[k]`, the same value as
/// `ti + (t_first + k * dt) / f.dt` worked out for each frame. `rows[c]`: the rows channel `c` drew (`draw_trace`).
fn draw_points(
    ph: &mut Phosphor,
    m: &Model,
    f: &Frame,
    (wgt, mode, rows): (u16, Interp, &mut [Range<usize>; NCH]),
    (ti, t_first, dt, n, sparse): (f64, f64, f64, usize, bool),
    u: &[f64],
) {
    // the board's kernels (ADR 0083): the sparse grid with its NEON inner points on the scope
    let kernels = crate::board::board().kernels();
    BUF.with(|b| {
        let mut out = b.borrow_mut();
        for c in 0..NCH {
            let v = &f.ch[c];
            if !m.ch[c].on || v.len() < 2 {
                continue;
            }
            out.clear();
            let xs = u.iter().map(|&u| ti + u);
            if sparse && mode == Interp::Fast {
                fast_many(v, ti + t_first / f.dt, dt / f.dt, n, &mut out);
            } else if sparse {
                // the record path's points (`wave::to_record`), the same grid
                oos_dsp::interp::lanczos8_fixed_with(kernels, v, ti + t_first / f.dt, dt / f.dt, n, &mut out);
            } else {
                out.extend(xs.map(|x| oos_dsp::interp::linear(v, x).unwrap_or(f32::NAN)));
            }
            rows[c] = ph.draw_ex(c, m, (m.time_per_div(), m.delay), t_first, dt, &out, wgt, None, false);
        }
    });
}

/// `oos_dsp::interp::lanczos8(v, x).unwrap_or(NAN)` for every x, appended to `out`. Its weights are normalised per
/// phase and its dot product runs on four sums since 0.1.13, about what a batched copy of the kernel gained, and a
/// copy of it here would have to follow every change: the points are `lanczos8`'s own.
fn lanczos8_many(v: &[f32], xs: impl Iterator<Item = f64>, out: &mut Vec<f32>) {
    out.extend(xs.map(|x| oos_dsp::interp::lanczos8(v, x).unwrap_or(f32::NAN)));
}

/// Points of the fast interpolation's grid per sample: linear interpolation between grid points spaced 1/U sample
/// is within 3.8 V / U^2 of the sinc curve for a full-scale (+-3.8 div) sine at 0.45 of the sample rate.
const GRID: usize = 24;

/// Kernel rows of the grid phases u / GRID (u = 0..GRID), 16 taps each as `lanczos8`'s, and their sums.
fn grid_table() -> &'static (Vec<f32>, Vec<f32>) {
    static T: std::sync::OnceLock<(Vec<f32>, Vec<f32>)> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let sinc =
            |x: f64| if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
        let (mut t, mut ws) = (Vec::new(), Vec::new());
        for u in 0..GRID {
            let fr = u as f64 / GRID as f64;
            let mut wsum = 0.0f32;
            for j in 0..16 {
                let d = fr - (j as f64 - 7.0);
                let w = (sinc(d) * sinc(d / 8.0)) as f32;
                t.push(w);
                wsum += w;
            }
            ws.push(wsum);
        }
        (t, ws)
    })
}

thread_local! {
    static GRIDBUF: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    static ROW: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// The `fast` interpolation (`acq.interp = fast`) at the evenly spaced points `x0 + k * step`, k < n: the sinc curve
/// on a grid of `GRID` points per sample (per phase a fixed 16-tap filter over consecutive samples, which vectorises),
/// then linear between grid points. Cheaper than `lanczos8` per point only when the points are dense (short time
/// bases); elsewhere, and near the record ends, it is `lanczos8_many`. Within a bound of the exact points, not equal
/// (the guard measures it).
fn fast_many(v: &[f32], x0: f64, step: f64, n: usize, out: &mut Vec<f32>) {
    let xs = (0..n).map(|k| x0 + k as f64 * step);
    let len = v.len() as i64;
    // samples whose grid the points need, inside the part where all 16 taps exist
    let lo = (x0.floor() as i64).max(7);
    let hi = ((x0 + (n as f64 - 1.0) * step).floor() as i64 + 1).min(len - 9);
    if hi <= lo || (hi - lo) as usize * GRID > 4 * n {
        return lanczos8_many(v, xs, out);
    }
    let (lo, hi) = (lo as usize, hi as usize);
    let (t, ws) = grid_table();
    GRIDBUF.with(|g| {
        let mut g = g.borrow_mut();
        let cells = hi - lo + 1;
        g.clear();
        g.resize(cells * GRID, 0.0);
        ROW.with(|r| {
            let mut acc = r.borrow_mut();
            for u in 0..GRID {
                let w = &t[u * 16..(u + 1) * 16];
                // one tap at a time over all samples: the sums run side by side (vectorised), each in tap order
                acc.clear();
                acc.resize(cells, 0.0);
                for (j, &wj) in w.iter().enumerate() {
                    let src = &v[lo - 7 + j..lo - 7 + j + cells];
                    for (a, &x) in acc.iter_mut().zip(src) {
                        *a += x * wj;
                    }
                }
                for (c, &a) in acc.iter().enumerate() {
                    g[c * GRID + u] = a / ws[u];
                }
            }
        });
        for x in xs {
            let pos = (x - lo as f64) * GRID as f64;
            let k = pos.floor();
            let ki = k as i64;
            if x < lo as f64 || ki + 1 >= (cells * GRID) as i64 || !pos.is_finite() {
                out.push(oos_dsp::interp::lanczos8(v, x).unwrap_or(f32::NAN));
                continue;
            }
            let (a, b) = (g[ki as usize], g[ki as usize + 1]);
            let fr = (pos - k) as f32;
            out.push(if a.is_finite() && b.is_finite() {
                a + (b - a) * fr
            } else {
                oos_dsp::interp::lanczos8(v, x).unwrap_or(f32::NAN)
            });
        }
    });
}

/// Interpolation of sparse frames: `exact` (`lanczos8`, the record path's) or `fast` (`fast_many`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interp {
    Exact,
    Fast,
}

/// OOS_INTERP, else the `acq.interp` line of system.conf, else `exact`.
pub fn interp_from(env: Option<&str>, conf: &str) -> Interp {
    match crate::sysconf::setting_of(env, conf, "acq.interp") {
        Some("fast") => Interp::Fast,
        _ => Interp::Exact,
    }
}

/// The interpolation in force (read once).
pub fn interp() -> Interp {
    static I: std::sync::OnceLock<Interp> = std::sync::OnceLock::new();
    *I.get_or_init(|| {
        let env = std::env::var("OOS_INTERP").ok();
        interp_from(env.as_deref(), &crate::sysconf::fork_text())
    })
}

/// The trigger point `to_record` takes for an edge trigger on a channel, or None where it would look further (no edge
/// near the hardware point) or trigger otherwise.
fn trigger(f: &Frame, m: &Model, n: usize, window: f64, t_first: f64) -> Option<f64> {
    if m.trig_type != TrigType::Edge || m.trig_line().is_some() || f.roll || f.scan || f.ch[m.trig_src].len() <= 1 {
        return None;
    }
    edge_near(f, m, n, window, t_first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The path this replaces: the fast path for sparse frames before item 4.
    fn reference(ph: &mut Phosphor, m: &Model, f: &Frame) -> bool {
        let fr = Arc::new(f.clone());
        let window = m.time_per_div() as f64 * HDIV as f64;
        let rec = crate::wave::to_record(&fr, m, POINTS, window, m.delay as f64 - window / 2.0);
        for c in 0..NCH {
            if m.ch[c].on && !rec.ch[c].is_empty() {
                ph.draw_ex(c, m, (m.time_per_div(), m.delay), rec.t0, rec.dt, &rec.ch[c], 24, None, rec.pairs);
            }
        }
        rec.triggered
    }

    /// A frame of `len` points at 1.25 GSa/s / `chans`, hardware point in the middle: a square wave with noise on each
    /// channel on, of a different frequency per channel.
    fn frame(len: usize, chans: usize, f_sig: f64, seed: u64) -> Frame {
        let dt = chans as f64 / 1.25e9;
        let mut ch: [Vec<f32>; NCH] = Default::default();
        for (c, v) in ch.iter_mut().enumerate().take(chans) {
            let p = oos_dsp::sim::PulseTrain::square(f_sig * (1.0 + c as f64 * 0.37), -0.8, 0.9, 0.6e-9);
            *v = oos_dsp::sim::sample(|t| p.v(t), -(len as f64 / 2.0) * dt + 0.31e-9, dt, len);
            oos_dsp::sim::add_noise(v, 0.03, seed + c as u64);
        }
        Frame { seq: 1, dt, pre: len / 2, ch, ..Default::default() }
    }

    // Break it catches: an AC or LF-reject trigger that moves the frame to a crossing of the software level far from
    // the hardware point (the comparators decided on the filtered signal, trigger.md 7), a near slow crossing not
    // found, a far edge taken over a near one, the unfiltered DC search changed, or the sparse path and `to_record`
    // placing the frame differently. Rising edge, level 0, 1408 samples at 50 ns/div: the near window is 80 samples.
    #[test]
    fn filtered_coupling_takes_the_edge_near_the_hardware_point() {
        let (w, h) = (970, 448);
        let base = model(5e-8, 1);
        let (len, pre) = (1408usize, 704usize);
        let at = |v: Vec<f32>| Frame { ch: [v, Vec::new(), Vec::new(), Vec::new()], ..frame(len, 1, 1e7, 1) };
        // steps of +-1 V: (sample, high from there)
        let steps = |s: &[(usize, bool)]| {
            at((0..len)
                .map(|i| if s.iter().rev().find(|e| i >= e.0).is_some_and(|e| e.1) { 1.0 } else { -1.0 })
                .collect())
        };
        // the only crossing 200 samples after the hardware point
        let distant = steps(&[(pre + 200, true)]);
        // a ramp over 60 samples around 30 samples after it
        let slow = at((0..len).map(|i| ((i as f32 - (pre + 30) as f32) / 30.0).clamp(-1.0, 1.0)).collect());
        // a rising edge 100 samples before it (followed by a fall) and one 60 samples after it
        let both = steps(&[(pre - 100, true), (pre - 60, false), (pre + 60, true)]);
        for (coup, f, want, tol) in [
            (TrigCoup::Ac, &distant, pre as f64, 0.0),
            (TrigCoup::LfReject, &distant, pre as f64, 0.0),
            (TrigCoup::Dc, &distant, (pre + 200) as f64, 1.5),
            (TrigCoup::Ac, &slow, (pre + 30) as f64, 3.0),
            (TrigCoup::Ac, &both, (pre + 60) as f64, 1.5),
        ] {
            let mut m = base.clone();
            (m.trig_coup, m.trig_level) = (coup, 0.0);
            let window = m.time_per_div() as f64 * HDIV as f64;
            let t_first = m.delay as f64 - window / 2.0;
            // `to_record`'s origin and the sparse path's
            let rec = crate::wave::trigger_point(f, &m, POINTS, window, t_first);
            let sparse = trigger(f, &m, POINTS, window, t_first);
            assert_eq!(rec, sparse, "{coup:?}");
            let t = rec.unwrap_or_else(|| panic!("{coup:?}: no trigger"));
            assert!((t - want).abs() <= tol, "{coup:?}: origin {t} instead of {want}");
            let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
            let triggered = reference(&mut a, &m, f);
            assert_eq!(draw_with(&mut b, &m, f, 24, Interp::Exact), Some(triggered), "{coup:?}");
            assert!(a.map[0] == b.map[0], "{coup:?}: pixels differ");
        }
    }

    // Break it catches: a full-rate DC frame in Normal whose only crossing near the hardware point has the opposite
    // slope drawn mirrored on the record path while the fast path rejects it (`drawpipe::refine_edge`, `wrong`).
    #[test]
    fn a_full_rate_frame_with_only_the_other_slope_near_has_no_trigger() {
        let mut m = model(5e-8, 1);
        (m.trig_coup, m.trig_level, m.trig_mode, m.slope) = (TrigCoup::Dc, 0.0, TrigMode::Normal, Slope::Rise);
        let (len, pre) = (1408usize, 704usize);
        // a fall 3 samples after the hardware point, no rise anywhere
        let v = (0..len).map(|i| if i < pre + 3 { 1.0 } else { -1.0 }).collect();
        let mut f = Frame { ch: [v, Vec::new(), Vec::new(), Vec::new()], ..frame(len, 1, 1e7, 1) };
        f.full_rate = true;
        let window = m.time_per_div() as f64 * HDIV as f64;
        let t_first = m.delay as f64 - window / 2.0;
        assert_eq!(crate::wave::edge_near(&f, &m, POINTS, window, t_first), None);
        // the set slope found there is taken
        m.slope = Slope::Fall;
        let t = crate::wave::edge_near(&f, &m, POINTS, window, t_first).expect("fall");
        assert!((t - (pre + 3) as f64).abs() <= 1.5, "{t}");
    }

    /// From the review of #598: a Peak detect frame below the full rate holds minimum and maximum in turn; drawn here
    /// they would be interpolated as plain samples. It goes to the record path (None), a Peak frame at the full rate
    /// (plain samples) stays here. The rates are the DHO800/DHO900's (1.25 GSa/s on one channel).
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_peak_frame_below_the_full_rate_takes_the_record_path() {
        let (w, h) = (970, 448);
        let mut m = model(1e-6, 1);
        m.acq = AcqMode::Peak;
        // one channel at 625 MSa/s (below its full 1.25 GSa/s) at 1 us/div: under two samples a screen point
        let f = frame(5000, 2, 3e6, 1);
        assert!(crate::wave::drawn_as_record(&f, &m) && f.dt / (1e-5 / POINTS as f64) > 0.5);
        assert_eq!(draw_with(&mut Phosphor::new(w, h), &m, &f, 24, Interp::Exact), None);
        // at the full rate a Peak frame holds plain samples: drawn here as in Normal
        let (mut normal, f1) = (model(1e-8, 1), frame(1408, 1, 1e7, 2));
        let mut peak = normal.clone();
        (normal.acq, peak.acq) = (AcqMode::Normal, AcqMode::Peak);
        assert!(!crate::wave::drawn_as_record(&f1, &peak));
        let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
        let got = draw_with(&mut a, &peak, &f1, 24, Interp::Exact);
        assert!(got == draw_with(&mut b, &normal, &f1, 24, Interp::Exact) && a.map[0] == b.map[0]);
    }

    fn model(tdiv: f64, chans: usize) -> Model {
        let mut m = Model {
            tscale: tscales().iter().position(|&t| (t as f64 - tdiv).abs() < tdiv * 1e-3).unwrap(),
            ..Default::default()
        };
        for c in 0..NCH {
            m.ch[c].on = c < chans;
        }
        m
    }

    // Break it catches: a sparse fast path whose pixels differ from the record path in any setting it answers
    // (time base, channels, slope, delay, level, dots, trigger coupling), or one that answers where `to_record` takes
    // another branch.
    #[test]
    fn sparse_path_draws_the_same_pixels_as_the_record_path() {
        let (w, h) = (970, 448);
        let (mut answered, mut cases) = (0, 0);
        for tdiv in [5e-9, 1e-8, 2e-8, 5e-8, 1e-7, 2e-7] {
            for chans in [1, 2, 4] {
                for (len, f_sig) in [(80usize, 3e7), (1408, 1e7), (5000, 2.2e7)] {
                    for (k, slope) in [Slope::Rise, Slope::Fall, Slope::Either].into_iter().enumerate() {
                        for (delay, level, dots, coup) in [
                            (0.0f32, 0.0f32, false, TrigCoup::Dc),
                            (3e-9, 0.2, true, TrigCoup::Dc),
                            (-2e-8, 2.0, false, TrigCoup::Dc),
                            (0.0, 2.0, false, TrigCoup::Ac),
                        ] {
                            let mut m = model(tdiv, chans);
                            (m.slope, m.delay, m.trig_level, m.dots) = (slope, delay, level, dots.into());
                            m.trig_coup = coup;
                            let f = frame(len, chans, f_sig, k as u64 * 7 + len as u64);
                            let x_per_sample = f.dt / tdiv * w as f64 / HDIV as f64;
                            if x_per_sample <= 0.5 {
                                continue;
                            }
                            let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
                            let want = reference(&mut a, &m, &f);
                            let got = draw_with(&mut b, &m, &f, 24, Interp::Exact);
                            cases += 1;
                            if let Some(t) = got {
                                answered += 1;
                                assert_eq!(t, want, "{} s/div {} ch {} pt {:?}", tdiv, chans, len, slope);
                                for c in 0..NCH {
                                    assert!(
                                        a.map[c] == b.map[c],
                                        "{} s/div {} ch {} pt {:?} delay {} level {} dots {}: CH{} pixels differ",
                                        tdiv,
                                        chans,
                                        len,
                                        slope,
                                        delay,
                                        level,
                                        dots,
                                        c + 1
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        println!("{} of {} answered", answered, cases);
        assert!(cases > 200 && answered * 2 > cases, "{} of {} answered", answered, cases);
    }

    // Break it catches: a batched kernel whose points differ from `lanczos8` in any bit (table, phase rounding, order
    // of the sums, the edges of the record, NaN samples).
    #[test]
    fn batched_lanczos_is_lanczos8_bit_for_bit() {
        let mut v: Vec<f32> = (0..300).map(|k| (k as f32 * 0.71).sin() * 0.8 + (k as f32 * 0.13).cos() * 0.3).collect();
        oos_dsp::sim::add_noise(&mut v, 0.05, 9);
        let mut holed = v.clone();
        holed[150] = f32::NAN;
        holed[151] = f32::INFINITY;
        for v in [v, holed, vec![0.5f32; 3], vec![1.0f32]] {
            for step in [0.013f64, 0.2777, 0.5, 1.0 / 3.0] {
                let xs: Vec<f64> = (0..2000).map(|k| -3.3 + k as f64 * step).collect();
                let mut got = Vec::new();
                lanczos8_many(&v, xs.iter().copied(), &mut got);
                assert_eq!(got.len(), xs.len());
                for (&x, g) in xs.iter().zip(&got) {
                    let want = oos_dsp::interp::lanczos8(&v, x).unwrap_or(f32::NAN);
                    assert!(g.to_bits() == want.to_bits() || g.is_nan() && want.is_nan(), "x {}: {} vs {}", x, g, want);
                }
            }
        }
    }

    /// Largest distance between the lit pixels of two maps: each lit pixel of one to the nearest lit pixel of the
    /// other (Chebyshev, both ways), at most `cap`. A vertical edge moved by a fraction of a column lights a whole
    /// column in one map and the next one in the other: one pixel, not the height of the edge.
    fn pixel_distance(a: &[u16], b: &[u16], w: usize, h: usize) -> usize {
        let cap = 64;
        let far = |p: &[u16], q: &[u16]| {
            let mut worst = 0;
            for y in 0..h {
                for x in 0..w {
                    if p[y * w + x] == 0 {
                        continue;
                    }
                    let hit = |r: usize| {
                        let (y0, y1, x0, x1) =
                            (y.saturating_sub(r), (y + r).min(h - 1), x.saturating_sub(r), (x + r).min(w - 1));
                        (y0..=y1).any(|yy| (x0..=x1).any(|xx| q[yy * w + xx] > 0))
                    };
                    // the screen edge counts as lit: a trace that leaves the screen in one map only
                    let edge = (y + 1).min(h - y);
                    let r = (worst..=cap).find(|&r| hit(r) || r >= edge).unwrap_or(cap);
                    worst = worst.max(r);
                }
            }
            worst
        };
        far(a, b).max(far(b, a))
    }

    // Break it catches: a fast interpolation more than a pixel away from the exact one anywhere on the screen (full
    // scale signals up to 0.45 of the sample rate, edges, noise; every sparse time base; record ends).
    #[test]
    fn fast_interpolation_stays_within_a_pixel() {
        let (w, h) = (970, 448);
        let (mut worst_v, mut worst_px, mut cases) = (0.0f32, 0usize, 0);
        let mut at = String::new();
        for tdiv in [5e-9, 1e-8, 2e-8, 5e-8, 1e-7, 2e-7] {
            for chans in [1usize, 4] {
                let dt = chans as f64 / 1.25e9;
                let len = ((tdiv * HDIV as f64 / dt) * 1.15) as usize + 40;
                type Sig = (String, Box<dyn Fn(f64) -> f64>);
                let sigs: Vec<Sig> = vec![
                    ("sine 0.05".into(), Box::new(move |t: f64| 3.8 * (t / dt * 0.05 * std::f64::consts::TAU).sin())),
                    (
                        "sine 0.2".into(),
                        Box::new(move |t: f64| 3.8 * (t / dt * 0.2 * std::f64::consts::TAU + 0.3).sin()),
                    ),
                    (
                        "sine 0.4".into(),
                        Box::new(move |t: f64| 3.8 * (t / dt * 0.4 * std::f64::consts::TAU + 0.7).sin()),
                    ),
                    (
                        "sine 0.45".into(),
                        Box::new(move |t: f64| 3.8 * (t / dt * 0.45 * std::f64::consts::TAU + 1.1).sin()),
                    ),
                    (
                        "square".into(),
                        Box::new(move |t: f64| if (t / dt / 37.0).rem_euclid(1.0) < 0.5 { -3.5 } else { 3.5 }),
                    ),
                ];
                for (name, sig) in &sigs {
                    let mut m = Model {
                        tscale: tscales().iter().position(|&t| (t as f64 - tdiv).abs() < tdiv * 1e-3).unwrap(),
                        trig_level: 0.0,
                        ..Default::default()
                    };
                    m.ch[0].offset = 0.0;
                    let mut v = oos_dsp::sim::sample(sig, -(len as f64 / 2.0) * dt + 0.37 * dt, dt, len);
                    if name == "square" {
                        oos_dsp::sim::add_noise(&mut v, 0.05, 3);
                    }
                    let f = Frame {
                        seq: 1,
                        dt,
                        pre: len / 2,
                        ch: [v.clone(), Vec::new(), Vec::new(), Vec::new()],
                        ..Default::default()
                    };
                    let x_per_sample = dt / tdiv * w as f64 / HDIV as f64;
                    if x_per_sample <= 0.5 {
                        continue;
                    }
                    let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
                    let ta = draw_with(&mut a, &m, &f, 24, Interp::Exact);
                    let tb = draw_with(&mut b, &m, &f, 24, Interp::Fast);
                    assert_eq!(ta, tb);
                    if ta.is_none() {
                        continue;
                    }
                    cases += 1;
                    // the points themselves, in volts, over the whole frame
                    let step = (len - 1) as f64 / 3999.0 / 8.0;
                    let x0 = len as f64 / 2.0 - 2000.0 * step;
                    let (mut pe, mut pf) = (Vec::new(), Vec::new());
                    lanczos8_many(&v, (0..4000).map(|k| x0 + k as f64 * step), &mut pe);
                    fast_many(&v, x0, step, 4000, &mut pf);
                    let dv = pe.iter().zip(&pf).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                    let dp = pixel_distance(&a.map[0], &b.map[0], w, h);
                    if dp > worst_px || dv > worst_v {
                        at = format!("{} s/div {} ch {}", tdiv, chans, name);
                    }
                    (worst_v, worst_px) = (worst_v.max(dv), worst_px.max(dp));
                }
            }
        }
        // 56 pixels a volt at 1 V/div
        println!(
            "fast vs exact over {} cases: max {:.4} V ({:.2} px) in the points, {} px on the screen (worst at {})",
            cases,
            worst_v,
            worst_v * h as f32 / VDIV,
            worst_px,
            at
        );
        assert!(cases > 30 && worst_px <= 1, "{} px at {}", worst_px, at);
    }

    /// Host timing (run with --ignored --nocapture): the sparse path against `to_record` + `draw_ex`.
    #[test]
    #[ignore]
    fn sparse_path_is_cheaper_than_the_record_path() {
        let (w, h) = (970, 448);
        for (tdiv, len, chans) in [(5e-9, 80usize, 1usize), (1e-7, 1408, 1), (2e-7, 5000, 4)] {
            let mut m = model(tdiv, chans);
            m.trig_level = 0.0;
            let f = frame(len, chans, 1e7, 1);
            let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
            assert_eq!(
                draw_with(&mut b, &m, &f, 24, Interp::Exact),
                Some(true),
                "{} s/div: the sparse path must answer",
                tdiv
            );
            let reps = 3000;
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                std::hint::black_box(reference(&mut a, &m, std::hint::black_box(&f)));
            }
            let old = t0.elapsed();
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                std::hint::black_box(draw_with(&mut b, &m, std::hint::black_box(&f), 24, Interp::Exact));
            }
            let new = t0.elapsed();
            let r = new.as_secs_f64() / old.as_secs_f64();
            println!(
                "{} s/div, {} pt, {} ch: record path {:?}, sparse path {:?} per frame, ratio {:.2}",
                tdiv,
                len,
                chans,
                old / reps,
                new / reps,
                r
            );
            assert!(r <= 0.8, "sparse/record {:.2}", r);
        }
    }

    /// Host cost of the fast interpolation against the exact one per sparse frame (run by tools/perf-guard.sh).
    /// The points of `draw_with` at 1 channel, 5 ns/div (where they are most of a frame's cost) and the floating-point
    /// `lanczos8` at the same points: as the sparse path drew them before the fixed-point kernel.
    fn float_points(f: &Frame, m: &Model) -> Option<(f64, f64, Vec<f32>)> {
        let window = m.time_per_div() as f64 * HDIV as f64;
        let t_first = m.delay as f64 - window / 2.0;
        let ti = trigger(f, m, POINTS, window, t_first)?;
        let (x0, step) = (ti + t_first / f.dt, window / POINTS as f64 / f.dt);
        let mut out = Vec::new();
        lanczos8_many(&f.ch[0], (0..POINTS).map(|k| x0 + k as f64 * step), &mut out);
        Some((t_first, window / POINTS as f64, out))
    }

    // Break it catches: a fixed-point kernel whose picture strays more than a pixel from the floating-point
    // `lanczos8` anywhere on the screen (full scale sines up to 0.45 of the sample rate, a noisy square; every sparse
    // time base, 1 and 4 channels), or one that answers where the floating-point path does not.
    #[test]
    fn the_fixed_point_kernel_draws_within_a_pixel_of_lanczos8() {
        let (w, h) = (970, 448);
        let (mut worst, mut cases, mut equal) = (0usize, 0, 0);
        for tdiv in [5e-9, 1e-8, 2e-8, 5e-8, 1e-7, 2e-7] {
            for chans in [1usize, 4] {
                let dt = chans as f64 / 1.25e9;
                let len = ((tdiv * HDIV as f64 / dt) * 1.15) as usize + 40;
                for (k, cyc) in [0.05, 0.2, 0.4, 0.45, -1.0].into_iter().enumerate() {
                    let sig = move |t: f64| {
                        if cyc < 0.0 {
                            if (t / dt / 37.0).rem_euclid(1.0) < 0.5 {
                                -3.5
                            } else {
                                3.5
                            }
                        } else {
                            3.8 * (t / dt * cyc * std::f64::consts::TAU + 0.3 * k as f64).sin()
                        }
                    };
                    let mut v = oos_dsp::sim::sample(sig, -(len as f64 / 2.0) * dt + 0.37 * dt, dt, len);
                    oos_dsp::sim::add_noise(&mut v, if cyc < 0.0 { 0.05 } else { 0.0 }, 3);
                    let f = Frame { seq: 1, dt, pre: len / 2, ch: [v, vec![], vec![], vec![]], ..Default::default() };
                    let mut m = model(tdiv, 1);
                    m.trig_level = 0.0;
                    if dt / tdiv * w as f64 / HDIV as f64 <= 0.5 || f.dt <= 2.0 * tdiv * HDIV as f64 / POINTS as f64 {
                        continue;
                    }
                    let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
                    let got = draw_with(&mut b, &m, &f, 24, Interp::Exact);
                    let Some((t_first, pdt, pts)) = float_points(&f, &m) else {
                        assert_eq!(got, None);
                        continue;
                    };
                    assert_eq!(got, Some(true));
                    a.draw_ex(0, &m, (m.time_per_div(), m.delay), t_first, pdt, &pts, 24, None, false);
                    cases += 1;
                    equal += (a.map[0] == b.map[0]) as usize;
                    worst = worst.max(pixel_distance(&a.map[0], &b.map[0], w, h));
                }
            }
        }
        println!("fixed point vs lanczos8: {cases} cases, {equal} pictures equal, at most {worst} px apart");
        assert!(cases > 30 && worst <= 1, "{worst} px");
    }

    /// Host timing (run with --ignored --nocapture): the fixed-point kernel against the floating-point `lanczos8` at
    /// the 3600 points of a sparse frame. On one of the unit's A53 at 1 channel 5 ns/div: 347 -> 148 us.
    #[test]
    #[ignore]
    fn perf_guard_fixed_point_kernel() {
        for (tdiv, len) in [(5e-9, 128usize), (5e-8, 704)] {
            let dt = 1.0 / 1.25e9;
            let f = Frame { dt, ..frame(len, 1, 3e7, 3) };
            let (x0, step) =
                (f.pre as f64 + 0.37 - tdiv * HDIV as f64 / 2.0 / dt, tdiv * HDIV as f64 / POINTS as f64 / dt);
            let (mut a, mut b) = (Vec::new(), Vec::new());
            let (old, new) = crate::perfguard::best_pair(
                crate::perfguard::ROUNDS,
                300,
                || {
                    a.clear();
                    lanczos8_many(&f.ch[0], (0..POINTS).map(|k| x0 + k as f64 * step), &mut a);
                    std::hint::black_box(&a);
                },
                || {
                    b.clear();
                    oos_dsp::interp::lanczos8_fixed(&f.ch[0], x0, step, POINTS, &mut b);
                    std::hint::black_box(&b);
                },
            );
            let r = new.as_secs_f64() / old.as_secs_f64();
            println!("{tdiv} s/div {len} pt: floating point {old:?}, fixed point {new:?} per frame, ratio {r:.2}");
            assert!(r <= 0.8, "the fixed-point kernel must be cheaper: {r:.2}");
        }
    }

    #[test]
    #[ignore]
    fn perf_guard_fast_interpolation() {
        let (w, h) = (970, 448);
        for (tdiv, chans) in [(5e-9, 1usize), (2e-8, 1), (5e-8, 1), (1e-7, 1), (2e-8, 4), (1e-7, 4), (2e-7, 4)] {
            let dt = chans as f64 / 1.25e9;
            let len = ((tdiv * HDIV as f64 / dt) * 1.15) as usize + 40;
            let mut m = model(tdiv, 1);
            m.trig_level = 0.0;
            let p = oos_dsp::sim::PulseTrain::square(1.0 / (60.0 * dt), -1.0, 1.0, 2.0 * dt);
            let v = oos_dsp::sim::sample(|t| p.v(t), -(len as f64 / 2.0) * dt, dt, len);
            let f =
                Frame { seq: 1, dt, pre: len / 2, ch: [v, Vec::new(), Vec::new(), Vec::new()], ..Default::default() };
            let mut ph = Phosphor::new(w, h);
            assert_eq!(draw_with(&mut ph, &m, &f, 24, Interp::Fast), Some(true), "{} s/div", tdiv);
            let mut pf = Phosphor::new(w, h);
            let (e, fa) = crate::perfguard::best_pair(
                crate::perfguard::ROUNDS,
                330,
                || {
                    std::hint::black_box(draw_with(&mut ph, &m, std::hint::black_box(&f), 24, Interp::Exact));
                },
                || {
                    std::hint::black_box(draw_with(&mut pf, &m, std::hint::black_box(&f), 24, Interp::Fast));
                },
            );
            let r = fa.as_secs_f64() / e.as_secs_f64();
            println!(
                "{} s/div {} ch ({} samples on screen): exact {:?}, fast {:?} per frame, ratio {:.2}",
                tdiv,
                chans,
                (tdiv * HDIV as f64 / dt) as usize,
                e,
                fa,
                r
            );
            assert!(r <= 1.1, "fast must never cost more: {:.2}", r);
        }
    }
}
