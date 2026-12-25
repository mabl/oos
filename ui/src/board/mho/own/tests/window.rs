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
            let h = ff::Horizontal { timebase_fs: s, depth: d, delay_fs: 0 };
            let v = shape.view(&h, ff::Processing::Normal, ff::RateCells::STANDARD);
            let v = v.unwrap_or_else(|e| panic!("{mask:#06b} {s} {d}: {e}"));
            assert!(i128::from(v.memory_length) * i128::from(v.dt) > i128::from(10 * s), "{mask:#06b} {s} {d}");
            let (t, within) = drawn_crossing(&v, shape, source);
            assert!(t.abs() <= within * (1.0 + 1e-6), "{mask:#06b} CH{} {s} fs {d}: the edge at {t} s", source + 1);
        }
    }
}

// Break it catches: a window of the 500 MSa/s fallback (stock's rate above those admitted: the record longer than the
// screen, the screen's part in its middle) drawn off the screen's centre, also a far start in a deep record and a
// compressed window; a layout or an input left out. 10M at 200 us/div (the pair's case of 2026-12-18), 10k at 1 us/div
// and at 200 ns/div, 1M at 10 us/div, 25M at 1 ms/div (compressed), 100M at 1 us/div on one input.
#[test]
fn a_window_of_the_500_msas_fallback_draws_the_trigger_at_zero() {
    const US: i64 = 1_000_000_000;
    for (mask, source, shape) in layouts() {
        let cells = [
            (US / 1000, 1000),
            (US / 20, 1000),
            (200 * US, 10_000_000),
            (US, 10_000),
            (US / 5, 10_000),
            (10 * US, 1_000_000),
            (1000 * US, 25_000_000),
            (US, 100_000_000),
        ];
        for (s, d) in cells.into_iter().filter(|&(_, d)| shape.lane_mode().supported_depth(d)) {
            let h = ff::Horizontal { timebase_fs: s, depth: d, delay_fs: 0 };
            let v = shape.view(&h, ff::Processing::Normal, ff::RateCells::STANDARD);
            let v = v.unwrap_or_else(|e| panic!("{mask:#06b} {s} {d}: {e}"));
            assert_eq!(v.rate, ff::RATE_MAX, "{mask:#06b} {s} {d}");
            let (t, within) = drawn_crossing(&v, shape, source);
            assert!(t.abs() <= within * (1.0 + 1e-6), "{mask:#06b} CH{} {s} fs {d}: the edge at {t} s", source + 1);
        }
    }
}

#[test]
fn fast_batches_reject_an_overrun_before_playback_and_a_short_read_before_publication() {
    crate::board::mho::test_fast_1k(true);
    for (mask, limit) in [(1, 2080), (3, 1044), (7, 523), (15, 523)] {
        for overrun in [false, true] {
            let out = HwShared::default();
            let _screen = super::remote_holds::running(&out, mask, 0, 1e-9, 0);
            let mut o = super::native_record::owner(mask);
            let mut b = Board { mask: Some(mask), ready: limit + u32::from(overrun), short: 1, ..Default::default() };
            let error = o.pass(&mut b, &out, &mut ok).unwrap_err();
            assert_eq!(o.seq, 0);
            assert!(lock(&out).queue.is_empty());
            if overrun {
                assert!(error.contains("outside the armed range"), "{error}");
                assert!(b.reads.is_empty());
            } else {
                let bytes = limit as usize * ff::frame_bytes(1000, o.scope().shape.lanes());
                assert!(error.contains(&format!("returned {} bytes", bytes - 1)), "{error}");
                assert_eq!(b.reads, [bytes]);
            }
        }
    }
}

#[test]
fn fast_batches_arm_both_banks_and_read_only_the_ready_prefix() {
    crate::board::mho::test_fast_1k(true);
    for (mask, source, shape) in layouts() {
        let (limit, bank) = match shape.lane_mode() {
            ff::LaneMode::Single => (2080, 245_760),
            ff::LaneMode::Pair => (1044, 122_880),
            ff::LaneMode::Quad => (523, 61_440),
        };
        let bytes = 16 + 2000 * shape.lanes() as usize;
        assert!(bytes * limit as usize <= ff::READ_MAX && bytes * (limit + 1) as usize > ff::READ_MAX);
        let out = HwShared::default();
        let mut s = super::remote_holds::running(&out, mask, source, 50e-9, 1000);
        let mut o = super::native_record::owner(mask);
        for (base, count, ready) in [(0, limit, 3), (bank, limit, limit), (0, 1, 1)] {
            if count == 1 {
                s.edit(":SINGLE");
            }
            let mut b = Board { mask: Some(mask), ready, ..Default::default() };
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(ready));
            assert_eq!(writes(&b, 0x4014), [base, base]);
            assert_eq!(writes(&b, 0x4018), [base + count - 1, base + ready - 1]);
            assert_eq!(b.reads, [ready as usize * bytes]);
            let g = lock(&out);
            assert!(g.mho_raw.record.is_none(), "the whole record is already in the frame");
            assert_eq!((g.frame.ch[source].len(), g.frame.pre, g.frame.dt), (1000, 500, 2e-9));
        }
    }
}

// Break it catches: the owner taking a shortened batch because the screen published it.
#[test]
fn the_owner_refuses_a_published_fast_batch_while_they_are_off() {
    use crate::board::mho::test_fast_1k;
    for (mask, source, _) in layouts() {
        for depth in [0, 1000] {
            test_fast_1k(true);
            let out = HwShared::default();
            let _screen = super::remote_holds::running(&out, mask, source, 50e-9, depth);
            let want = lock(&out).want.clone().unwrap();
            assert_eq!((want.tdiv, want.depth.map(|d| d.1)), (f64::from(50e-9f32), (depth != 0).then_some(1000)));
            let mut o = super::native_record::owner(mask);
            let before = o.view;
            let mut b = Board { mask: Some(mask), ready: 1, ..Default::default() };
            test_fast_1k(false);
            for _ in 0..2 {
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{mask:#06b} CH{}", source + 1);
            }
            assert_eq!(o.view, before);
            assert!(writes(&b, 0x4014).is_empty() && writes(&b, 0x4018).is_empty() && b.reads.is_empty());
            assert!(!writes(&b, 0x4004).iter().any(|v| v & ff::SCU_RUN != 0));
            assert!(lock(&out).status.contains("frames do not fit one read"), "{}", lock(&out).status);
            test_fast_1k(true);
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        }
    }
}

// Break it catches: choosing by step count or seconds across a future gap, or rounding an exact ratio tie
// towards the slower step. Today's covered steps have no interior gap, so omit steps on the real screen grid.
#[test]
fn gaps_take_the_nearest_time_base_by_ratio_and_the_faster_on_a_tie() {
    use crate::board::mho::nearest_timebase;
    let ts = tscales();
    let step = |s| ts.iter().position(|&t| t == s).unwrap();
    let at = |s, allowed: &[f32]| nearest_timebase(&ts, step(s), |i| allowed.contains(&ts[i])).map(|i| ts[i]);
    assert_eq!(at(10e-6, &[2e-6, 50e-6]), Some(2e-6));
    assert_eq!(at(10e-6, &[2e-6, 20e-6]), Some(20e-6));
    assert_eq!(at(10e-6, &[5e-6, 50e-6]), Some(5e-6));
    assert_eq!(at(5e-6, &[2e-6, 10e-6]), Some(10e-6));
    assert_eq!(at(10e-6, &[]), None);
}

// Break it catches: the screen moving a time base that an admitted rate covers (stock's, or 500 MSa/s where stock's is
// above those admitted), with or without the 1 GSa/s cell's Stray table, at any depth of the layout; a time base
// kept that no view covers. At 50 ns/div and below, 10k replaces 1k and Auto's floor by default. Only the ends
// outside 1 ns/div to 20 ms/div move. Every layout and input, Normal and an edge trigger.
#[test]
fn the_screen_keeps_every_time_base_but_the_held_ends() {
    use crate::board::mho::own_target_within;
    let ts = tscales();
    let depths = crate::model::mdepths();
    let mut kept = 0;
    for (mask, source, shape) in layouts() {
        let ceiling = shape.depth_ceiling(&oos_hal::model::Limits::standard());
        for (stray_ready, fast_1k) in [(false, false), (false, true), (true, false), (true, true)] {
            crate::board::mho::test_fast_1k(fast_1k);
            for (k, &(_, d)) in depths.iter().enumerate() {
                if d != 0 && !shape.lane_mode().supported_depth(d as u32) {
                    continue;
                }
                for (i, &t) in ts.iter().enumerate() {
                    let s = ff::timebase_key(t as f64).unwrap_or_else(|| (f64::from(t) * 1e15).round() as i64);
                    let mut m = Model { tscale: i, mdepth: k, ..Model::default() };
                    m.set_trigger_wave(WaveId::Ch(source), false);
                    let held = own_target_within(&mut m, [None; 4], shape, stray_ready, ceiling);
                    let case =
                        format!("{mask:#06b} CH{} {s} fs {d} ready {stray_ready} {fast_1k}: {held:?}", source + 1);
                    let h = ff::Horizontal { timebase_fs: s, depth: d as u32, delay_fs: 0 };
                    let covered = |cells| {
                        let v = shape.view(&h, ff::Processing::Normal, cells);
                        v.is_ok_and(|v| fast_1k || !v.short_batch(shape.lane_mode()))
                    };
                    let cells = ff::RateCells::when(stray_ready, true, ff::Processing::Normal);
                    let fast = d <= 1000 && s <= 50_000_000;
                    let held = fast && !fast_1k;
                    let slow = s >= 50_000_000_000_000;
                    assert_eq!(covered(cells), s >= ff::TIMEBASE_MIN_FS && !held && !slow, "{case}");
                    assert_eq!(covered(cells), covered(ff::RateCells::STANDARD), "{case}");
                    let actual = (ts[m.tscale], depths[m.mdepth].1, m.trig_src);
                    assert_eq!(actual, (t.clamp(1e-9, 20e-3), if held { 10_000 } else { d }, source), "{case}");
                    if fast || slow || t < 1e-9 {
                        assert!(!m.bw_held, "{case}");
                    }
                    kept += usize::from(m.tscale == i);
                }
            }
        }
    }
    assert!(kept > 0);
}

// Break it catches: holding Slope to Edge turns a fallback at 100 ns/div into a direct request for 1 GSa/s.
#[test]
fn a_held_trigger_cannot_select_one_gsas_by_fallback() {
    use crate::board::mho::own_target_within;
    use crate::model::{TrigType, WhenKind};
    let ts = tscales();
    let k = crate::model::mdepths().iter().position(|d| d.1 == 1000).unwrap();
    for (mask, source, shape) in layouts() {
        let ceiling = shape.depth_ceiling(&oos_hal::model::Limits::standard());
        let types = [TrigType::Slope, TrigType::Edge, TrigType::Pulse];
        for (trig_type, fast_1k) in types.into_iter().flat_map(|t| [(t, false), (t, true)]) {
            crate::board::mho::test_fast_1k(fast_1k);
            let mut m = Model {
                tscale: ts.iter().position(|&s| s == 50e-9).unwrap(),
                mdepth: k,
                acq: AcqMode::Normal,
                trig_type,
                trig_when: WhenKind::Gt,
                ..Model::default()
            };
            m.set_trigger_wave(WaveId::Ch(source), false);
            let held = own_target_within(&mut m, [None; 4], shape, true, ceiling);
            let case = format!("{mask:#06b} CH{} {trig_type:?} {fast_1k}: {held:?}", source + 1);
            let pulse = trig_type == TrigType::Pulse;
            assert_eq!(m.trig_type, if pulse { TrigType::Pulse } else { TrigType::Edge }, "{case}");
            assert_eq!(held.contains(&"the trigger type"), trig_type == TrigType::Slope, "{case}");
            let depth = crate::model::mdepths()[m.mdepth].1 as u32;
            assert_eq!(
                (m.trig_src, depth, m.acq),
                (source, if fast_1k { 1000 } else { 10_000 }, AcqMode::Normal),
                "{case}"
            );
            let timebase_fs = ff::timebase_key(ts[m.tscale] as f64).unwrap();
            let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
            let cells = ff::RateCells::when(true, !pulse, ff::Processing::Normal);
            let v = shape.view(&h, ff::Processing::Normal, cells).unwrap();
            assert_eq!((timebase_fs, v.rate), (50_000_000, 500_000_000), "{case}");
            let once = m.clone();
            assert!(own_target_within(&mut m, [None; 4], shape, true, ceiling).is_empty() && m == once, "{case}");
        }
    }
}

#[test]
fn a_substituted_source_at_the_1k_ceiling_uses_a_covered_standard_rate() {
    use crate::board::mho::{own_target_within, test_own_seeded, Mho};
    use crate::board::Board as _;
    test_own_seeded();
    for (mask, source, shape) in layouts().filter(|(mask, _, _)| mask.count_ones() == 1) {
        let ceiling = ff::DepthCeiling::new(shape.lane_mode(), 1_000);
        let sources = [None, Some((source + 1) % 4)];
        for (requested, fast_1k) in sources.into_iter().flat_map(|r| [(r, false), (r, true)]) {
            crate::board::mho::test_fast_1k(fast_1k);
            let mut m = Model {
                tscale: tscales().iter().position(|&s| s == 100e-9).unwrap(),
                mdepth: crate::model::mdepths().iter().position(|d| d.1 == 1_000).unwrap(),
                trig_src: requested.unwrap_or(source),
                trig_la: requested.is_none().then_some(0),
                acq: AcqMode::Normal,
                ..Model::default()
            };
            let holds = own_target_within(&mut m, [None; 4], shape, true, ceiling);
            assert!(holds.contains(&"the trigger source"), "{mask} {requested:?}");
            let view = preview(shape, &Mho.want(&m), ceiling, true).unwrap();
            assert_eq!(view.rate, ff::RATE_MAX);
            assert_eq!(view.h.depth, 1_000);
            assert_eq!(tscales()[m.tscale], if fast_1k { 50e-9 } else { 200e-9 }, "the faster of two equally near");
            assert_eq!((m.trig_src, m.trig_la), (source, None));
            assert!(own_target_within(&mut m, [None; 4], shape, true, ceiling).is_empty());
        }
    }
}

// Break it catches: a rejected mode or trigger leaves a fallback at 1 GSa/s or a setting the next look changes.
// Every layout and input, both Stray states, every depth and time base.
#[test]
fn a_second_look_of_the_holds_changes_nothing() {
    use crate::board::mho::{own_target_within, test_own_seeded, Mho};
    use crate::board::Board as _;
    use crate::model::TrigType;
    test_own_seeded();
    let ts = tscales();
    let depths = crate::model::mdepths();
    let mut looked = 0;
    for (_, source, shape) in layouts() {
        let ceiling = shape.depth_ceiling(&oos_hal::model::Limits::standard());
        for (stray_ready, fast_1k) in [(false, false), (true, false), (true, true)] {
            crate::board::mho::test_fast_1k(fast_1k);
            for acq in [AcqMode::Normal, AcqMode::Peak, AcqMode::HiRes, AcqMode::Average] {
                for trig_type in [TrigType::Edge, TrigType::Pulse, TrigType::Slope] {
                    for k in 0..depths.len() {
                        for i in (0..ts.len()).filter(|&i| ff::timebase_key(ts[i] as f64).is_some()) {
                            let mut m = Model { tscale: i, mdepth: k, acq, trig_type, ..Model::default() };
                            m.set_trigger_wave(WaveId::Ch(source), false);
                            own_target_within(&mut m, [None; 4], shape, stray_ready, ceiling);
                            let once = m.clone();
                            let again = own_target_within(&mut m, [None; 4], shape, stray_ready, ceiling);
                            let case = format!(
                                "{:#06b} CH{} ready {stray_ready} {fast_1k} {acq:?} {trig_type:?} {} at {} s/div",
                                shape.mask(),
                                source + 1,
                                depths[k].1,
                                ts[i]
                            );
                            assert!(m == once && again.is_empty(), "{case}: {again:?}");
                            if m.tscale != i || m.mdepth != k || trig_type != TrigType::Edge || m.acq != acq {
                                let v = preview(shape, &Mho.want(&m), ceiling, stray_ready).expect(&case);
                                assert!(v.rate <= ff::RATE_MAX, "{case}: {} Sa/s", v.rate);
                            }
                            looked += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(looked > 0);
}
