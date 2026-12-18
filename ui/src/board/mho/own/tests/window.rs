// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Frames of a window wider than the screen: a time base whose rate gives a fraction of a sample per pixel, or less
//! than one, transfers the smallest whole number of samples per pixel that covers the screen, and the screen draws it
//! with the trigger at its time 0.

use super::*;
use crate::model::{tscales, AcqMode, Slope, WaveId};
use std::sync::Arc;

/// Every started layout with each of its inputs as the source.
pub(super) fn layouts() -> impl Iterator<Item = (u32, usize, ff::AcquisitionShape)> {
    (1u32..=15).flat_map(|mask| {
        (0..4).filter(move |c| mask & (1 << c) != 0).map(move |source| {
            (
                mask,
                source,
                ff::AcquisitionShape::from_mask(mask, ff::AnalogChannel::from_index(source).unwrap()).unwrap(),
            )
        })
    })
}

/// The time of the rising crossing of 0 on the screen that `v`'s frame draws for `shape`: an edge from -1 V to 1 V at
/// the trigger's sample of each input, the screen at `v`'s time base with the trigger on `source`, rising, at 0 V;
/// and the time within which it is drawn there, a sample or a screen point (a dense frame is drawn as min/max pairs).
pub(super) fn drawn_crossing(v: &ff::View, shape: ff::AcquisitionShape, source: usize) -> (f64, f64) {
    let mut f = empty_frame(v);
    let at = v.trigger_index() as usize;
    for (_, ch) in shape.active() {
        f.ch[ch.index()] = (0..v.points as usize).map(|i| if i < at { -1.0 } else { 1.0 }).collect();
    }
    let s = v.h.timebase_fs as f64 / 1e15;
    let mut m = Model { acq: AcqMode::Normal, trig_level: 0.0, slope: Slope::Rise, ..Model::default() };
    m.tscale = tscales().iter().position(|&t| ff::timebase_key(t as f64) == Some(v.h.timebase_fs)).unwrap();
    m.set_trigger_wave(WaveId::Ch(source), false);
    for (_, ch) in shape.active() {
        m.ch[ch.index()].on = true;
    }
    let r = crate::wave::to_record(&Arc::new(f), &m, 1000, 10.0 * s, -5.0 * s);
    let y = &r.ch[source];
    let k = (1..y.len()).find(|&k| y[k - 1] < 0.0 && y[k] >= 0.0).expect("a rising crossing on the screen");
    (r.t0 + k as f64 * r.dt, r.dt.max(v.transfer_dt() as f64 / 1e15))
}

// Break it catches: a window wider than the screen placed as if it were the screen (the trigger's index taken as the
// screen's left edge plus five divisions), so that the edge is drawn off the screen's centre; the sparse frame (a
// sample every two pixels or more, drawn with the windowed sinc) or a window cut to the record's length drawn
// elsewhere; a layout or an input left out. 1k at 1 us/div (50 MSa/s, the same plan as 2 us/div), 1k at 500 ns/div
// and 10k at 5 us/div (125 MSa/s, the latter a window of 7000 points in the record's middle).
#[test]
fn a_window_wider_than_the_screen_draws_the_trigger_at_zero() {
    const US: i64 = 1_000_000_000;
    for (mask, source, shape) in layouts() {
        for (s, d) in [(US, 1000), (US / 2, 1000), (5 * US, 1000), (5 * US, 10_000), (50 * US, 100_000)] {
            let v = shape.view(&ff::Horizontal { timebase_fs: s, depth: d, delay_fs: 0 }, ff::Processing::Normal);
            let v = v.unwrap_or_else(|e| panic!("{mask:#06b} {s} {d}: {e}"));
            assert!(i128::from(v.memory_length) * i128::from(v.dt) > i128::from(10 * s), "{mask:#06b} {s} {d}");
            let (t, within) = drawn_crossing(&v, shape, source);
            assert!(t.abs() <= within * (1.0 + 1e-6), "{mask:#06b} CH{} {s} fs {d}: the edge at {t} s", source + 1);
        }
    }
}
