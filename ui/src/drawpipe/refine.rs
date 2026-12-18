// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The trigger of a dense frame on the fast path (`refine_edge`), and the codes path's part of it: the trigger source
//! read from the read-out words (`codes_refine`, with `oos_dsp::codes::refine_lane`) and its mean for AC and LF-reject
//! coupling (`trig_mean_codes`).

use crate::board::pipe::CodeLayout;
use crate::board::Frame;
use crate::fastdraw::EdgeSeek;
use crate::model::*;
use crate::platform::Platform;

/// The trigger of a dense frame on the fast path, as the workers and the frame loop find it (`refine_edge`).
pub struct Trigger {
    /// the trigger's sample: the refined edge, else the hardware trigger point
    pub ti: f64,
    /// for the trigger statistics (`FastPath::edges`, `FastPath::off`): 0 the edge at the hardware point, 1 an edge of
    /// the other slope, 2 one elsewhere (with its distance in samples), 3 none; None with an LA line as the source
    pub class: Option<(usize, f64)>,
    pub triggered: bool,
    /// the hardware fired on the other slope: no edge of the set direction within half a screen, but one of the other
    /// direction (in Auto: at the trigger point, or anywhere there on a full-rate frame whose samples show the
    /// comparator firing next to the trigger point) — a slow, noisy signal, #581. The frame is not drawn: at its
    /// trigger point it would show the mirrored slope.
    pub wrong: bool,
}

/// The trigger of the dense frame `f`, smoothed to `col` samples. `refine` (level, hysteresis, rising, either, half a
/// screen in samples as the span, `col` as the smoothing) finds the edge on the source channel: the workers and the
/// frame loop's fast path each keep their own choice of search. Where `wave::trig_near_only` says so (AC or LF-reject
/// trigger coupling, the raw window of a deep record, an edge trigger on a frame read at the full rate) the span is the
/// near window of a screen column (`EdgeSeek::near` with `wave::near_col`, the one of the record path), and half a
/// screen only to confirm a frame of the other slope (`wrong`).
pub fn refine_edge(
    m: &Model,
    f: &Frame,
    col: usize,
    mut refine: impl FnMut(EdgeSeek) -> (Option<f64>, Option<oos_dsp::edges::Edge>),
) -> Trigger {
    let tdiv = m.time_per_div() as f64;
    // an LA line as the source: the hardware trigger point stands, the analog samples cannot refine it
    let on_la = m.trig_on_la();
    // the edge of the set direction nearest the hardware trigger point, up to half a screen away, on the signal smoothed
    // to one screen column: at decimated rates the hardware point lands near the level on either edge (trigger.md 8)
    let hyst = m.trig_hyst_div() * m.ch[m.trig_src].volts_per_div();
    let (rising, either) = (m.slope != Slope::Fall, m.slope == Slope::Either);
    let half = (tdiv * HDIV as f64 / 2.0 / f.dt) as usize;
    let near = |t: f64| (t - f.pre as f64).abs() <= (col + 16) as f64;
    // AC and LF reject: the comparators decided on the filtered signal, which the samples do not hold; the software
    // level (the set one around the frame mean) only comes close to it. A crossing of that level far from the hardware
    // point is not the one the hardware fired on, and moving the frame there made the trace jump. Within the near window
    // lies the error of the decimation the refinement is for (section 7 of trigger.md). At the full rate there is no
    // decimation: the hardware point is the sample the trigger fired on (or its min/max pair), and the near window
    // holds the blur of the smoothing; a crossing farther away is not the one it fired on either.
    let near_only = crate::wave::trig_near_only(m, f);
    let (edge, class, wrong) = if on_la {
        (None, None, false)
    } else {
        let seek = EdgeSeek::new(crate::wave::sw_trig_level(m, f), hyst, rising, either, half, col);
        // the near window of a screen column (`wave::near_col`), not of `col`: the record path takes the same one; the
        // codes path decodes that window only, also on a map wider than the screen's columns (`EdgeSeek::near`)
        let narrow = seek.near(crate::wave::near_col(tdiv * HDIV as f64 / f.dt));
        let (e, any) = refine(if near_only { narrow } else { seek });
        let class = match (e, any) {
            (None, _) => (3, 0.0),
            (Some(t), _) if near(t) => (0, 0.0),
            (Some(_), Some(n)) if !either && n.rising != rising => (1, 0.0),
            (Some(t), _) => (2, (t - f.pre as f64).abs()),
        };
        // Normal and Single: every frame was triggered, so with no edge of the set direction within half a screen an
        // edge of the other direction there is the one it fired on (on a slow slope the comparator fires hundreds of
        // samples from the level crossing, #580); Auto: only one at the trigger point, as a frame of the timeout has
        // no edge of its own, unless the samples of a full-rate frame show the comparator firing next to its trigger
        // point (`wave::fired_point`: samples, not pairs, and DC trigger coupling)
        let modes = (near_only, crate::wave::fired_point(m, f));
        let wrong = crate::wave::other_slope(m, (rising, either), modes, (seek, narrow), (e, any), near, &mut refine);
        (e, Some(class), wrong)
    };
    // the hardware point stands where the samples show no crossing (`wave::trig_point_stands`, as `wave::edge_near`)
    let triggered = edge.is_some() || on_la || crate::wave::trig_point_stands(m, f);
    Trigger { ti: edge.unwrap_or(f.pre as f64), class, triggered: triggered && !wrong, wrong }
}

#[cfg(oos_board = "dho")]
#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    /// wide searches of the codes path (tests)
    pub(super) static WIDE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// the trigger source's volts that the codes path decodes (the near window, or all of them for the wide search)
    static TRIG: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The `refine` of `refine_edge` for the frame `f` read from its read-out `bytes` (`lay`; the frame's channel vectors
/// are empty): the trigger source is decoded only around the hardware trigger point, all of it only when the wide
/// search is needed (`oos_dsp::codes::refine_lane`, with the board's decode). With AC or LF-reject trigger coupling
/// the software level comes from the words (`trig_mean_codes`).
pub(super) fn codes_refine<'a>(
    m: &'a Model,
    f: &'a Frame,
    bytes: &'a [u8],
    lay: &'a CodeLayout,
) -> impl Fn(EdgeSeek) -> (Option<f64>, Option<oos_dsp::edges::Edge>) + 'a {
    // the frame's channel vectors are empty: `refine_edge` saw no frame mean
    let filtered = crate::wave::trig_filtered(m);
    let level = filtered.then(|| m.trig_level + trig_mean_codes(m, &lay.channel(bytes, m.trig_src)));
    move |s: EdgeSeek| {
        let src = lay.channel(bytes, m.trig_src);
        let s = EdgeSeek { level: level.unwrap_or(s.level), ..s };
        let decode = |r: std::ops::Range<usize>, v: &mut Vec<f32>| {
            (lay.volts)(bytes, src.stride, src.word, r.start, r.end, src.affine, v)
        };
        let r = TRIG.with(|t| oos_dsp::codes::refine_lane(decode, src.n, f.pre, s, &mut t.borrow_mut()));
        #[cfg(test)]
        WIDE.with(|n| n.set(n.get() + r.wide as usize));
        (r.edge, r.any)
    }
}

/// `wave::trig_mean` of the trigger source `src` read from its words: every `step`-th sample, as `trig_mean` takes
/// them of the decoded source. Those are fewer than 8192, of which `trig_mean` takes all: the same samples in the same
/// order, the same mean (`drawing_from_the_codes_equals_drawing_the_decoded_frame` holds the two together).
pub(super) fn trig_mean_codes(m: &Model, src: &crate::fastdraw::Codes) -> f32 {
    use crate::fastdraw::whole::Samples;
    let step = (src.n / 4096).max(1);
    TRIG.with(|t| {
        let v = &mut *t.borrow_mut();
        v.clear();
        v.extend((0..src.n).step_by(step).map(|i| src.at(i)));
        crate::wave::trig_mean(m, v)
    })
}
