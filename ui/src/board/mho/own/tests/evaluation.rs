// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Compare the stage 3 evaluator with the HAL's complete set of views and the simulated owner.

mod five_million;

use super::{effective, ff, native_record, preview, valid_stray, window, Own};
use crate::board::evaluate::tests::{checked, ordered_request, orders, programs, replay, send, Edit, GROUPS, SEED};
use crate::board::evaluate::{evaluate, Evaluation, Settings};
use crate::board::mho::evaluate::{Plan, Snapshot};
use crate::board::mho::{self, OffsetLimits};
use crate::board::Board;
use crate::hostile::Rng;
use crate::model::{tscales, AcqMode, Coupling, Model, TrigCoup, TrigType, WhenKind, BW_20M, BW_AUTO};

fn tables(o: &Own) -> [Option<OffsetLimits>; 4] {
    std::array::from_fn(|i| {
        let book = if i == o.primary.index() { &o.book } else { &o.others[i].as_ref()?.book };
        Some([book.offset_limits(ff::Band::Full), book.offset_limits(ff::Band::Limit20)])
    })
}

// In the 20 MHz bank use gain 0 at 100 mV/div (1 V instead of 10 V), and an
// invalid selector at 200 mV/div. The initial 50 mV/div record is unchanged.
fn varied_book(o: &mut Own, i: usize) {
    let book = super::book_with_input(i, |bank, key| match (bank, key) {
        (0, 100_000_000) => 0,
        (0, 200_000_000) => 4,
        _ => super::input_at(key),
    });
    if i == o.primary.index() {
        o.book = book;
    } else {
        o.others[i].as_mut().unwrap().book = book;
    }
}

fn step(seconds: f32) -> usize {
    tscales().iter().position(|&s| seconds == s).unwrap()
}

pub(super) fn initial(source: usize) -> Settings {
    let mut r = Settings::read(&Model::default(), 0.);
    for k in &mut r.inputs {
        k.scale = 0.05;
        k.offset = 0.;
        k.probe = 1.;
        k.band = BW_AUTO;
        k.coupling = Coupling::Dc;
    }
    r.source = Some(source);
    r.level = 0.;
    r.delay = 0.;
    r.time = step(200e-6);
    r.depth = 10_000;
    r.mode = AcqMode::Normal;
    r.trigger = TrigType::Edge;
    r.widths = [400e-6, 550e-6];
    r.count = 16;
    r.avg_hw = false;
    r
}

/// Enumerate by distance from the requested time, then by distance in points. Share the HAL's
/// facts about individual cells, but neither the evaluator's search nor its mode fallback.
fn oracle(r: Settings, ctx: Snapshot<'_>) -> (usize, ff::View) {
    let lanes = ctx.start.lane_mode();
    let ts = tscales();
    let mut times: Vec<_> = (0..ts.len()).filter_map(|i| ff::timebase_key(ts[i].into()).map(|fs| (i, fs))).collect();
    let asked = ff::timebase_key(ts[r.time].into()).unwrap_or_else(|| (f64::from(ts[r.time]) * 1e15).round() as i64);
    times.sort_by(|a, b| {
        let ratio = |x: i64| (i128::from(x.max(asked)), i128::from(x.min(asked)));
        let ((p, q), (s, t)) = (ratio(a.1), ratio(b.1));
        (p * t).cmp(&(s * q)).then(a.0.cmp(&b.0))
    });
    let requested = match r.mode {
        AcqMode::Normal => ff::Processing::Normal,
        AcqMode::Average => ff::Processing::Average(r.count),
        AcqMode::Peak => ff::Processing::Peak,
        AcqMode::HiRes if r.eight => ff::Processing::HighRes(ff::HighRes::Eight),
        AcqMode::HiRes => ff::Processing::HighRes(ff::HighRes::Six),
    };
    for mode in [requested, ff::Processing::Normal] {
        let cells = ff::RateCells::when(ctx.stray, r.trigger != TrigType::Pulse, mode);
        let mut cap = ctx.memory.min(100_000_000 / u64::from(lanes.lanes()));
        if matches!(mode, ff::Processing::Average(_)) {
            cap = cap.min(if lanes.lanes() == 1 { 50_000_000 } else { 25_000_000 });
        }
        let mut depths: Vec<_> = ff::DEPTHS.into_iter().filter(|&d| u64::from(d) <= cap).collect();
        let deepest = *depths.last().unwrap();
        if r.depth == 0 {
            depths.insert(0, 0);
        }
        for &(i, timebase_fs) in &times {
            let target = if r.depth == 0 { ff::auto_depth(timebase_fs, lanes, cells) } else { r.depth };
            depths.sort_by_key(|&d| (d != 0, d.abs_diff(target), d));
            let first = depths.iter().find_map(|&depth| {
                let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
                let n = ff::view_at(&h, lanes, ff::Processing::Normal, cells).ok()?;
                if n.depth == 1000 && timebase_fs <= 50_000_000 && !ctx.fast_1k {
                    return None;
                }
                if n.rate > 500_000_000 {
                    let original = (r.mode, r.trigger, r.source, r.time, r.depth);
                    let eligible = (AcqMode::Normal, TrigType::Edge, Some(ctx.start.trigger().index()), i, depth);
                    if original != eligible {
                        return None;
                    }
                }
                (u64::from(n.depth) <= cap).then_some(h)
            });
            let Some(mut h) = first else { continue };
            if h.depth == 0 && mode == ff::Processing::Peak {
                // Peak starts at the wire rate. Count the ten divisions directly, including
                // the one-million-point cap and the stock rate substitutions.
                let span = 10 * i128::from(timebase_fs);
                let points = |hz: u64| span * i128::from(hz) / 1_000_000_000_000_000;
                let raw = points(lanes.max_rate());
                let hz =
                    if raw > 1_000_000 { (1_000_000_000_000_000_000_000i128 / span) as u64 } else { lanes.max_rate() };
                let prepared =
                    ff::RATE_SUBSTITUTIONS.iter().find(|x| x.0 == hz).map_or(raw.min(1_000_000), |x| points(x.1));
                if prepared > i128::from(cap) {
                    h.depth = deepest;
                }
            }
            if let Ok(actual) = ff::view_at(&h, lanes, mode, cells) {
                assert!(u64::from(actual.depth) <= cap);
                return (i, actual);
            }
            break;
        }
    }
    panic!("no safe record for {r:?}");
}

fn accepted(o: &Own, ctx: Snapshot<'_>, result: &Evaluation<Plan>) {
    use crate::model::{Slope, TrigMode};
    use oos_hal::mho::tpu;
    let Plan { want, view, ticks } = &result.plan;
    let e = result.effective;
    // Inspect the published values before the owner can force the high-rate band.
    let mut channels = want.chans.iter();
    for (i, k) in e.inputs.iter().enumerate().filter(|(_, k)| k.on) {
        let ch = channels.next().unwrap();
        assert_eq!(ch.ch, i + 1);
        assert_eq!(ch.probe, f64::from(k.probe));
        assert_eq!(ch.vertical.offset, f64::from(k.offset) / f64::from(k.probe));
        assert_eq!(ch.vertical.ac, k.coupling == Coupling::Ac);
        assert_eq!(ch.gnd, k.coupling == Coupling::Gnd);
        assert_eq!(ch.vertical.bw_mhz, if view.rate == 1_000_000_000 || k.band == BW_20M { 20 } else { 0 });
        let gain =
            oos_hal::mho::board::scale_ladder().into_iter().find(|&nv| (nv as f64 / 1e9) as f32 >= k.scale).unwrap();
        assert_eq!(ch.scale, gain as f64 / 1e9);
    }
    assert!(channels.next().is_none());
    assert_eq!(want.trig.ch, e.source.unwrap() + 1);
    assert_eq!(want.trig.level, f64::from(e.level));
    assert_eq!(
        want.trig.slope,
        match e.slope {
            Slope::Rise => tpu::Slope::Rising,
            Slope::Fall => tpu::Slope::Falling,
            Slope::Either => tpu::Slope::Either,
        }
    );
    assert_eq!(want.trig.filter.noise_reject, e.noise);
    let pulse = e.trigger == TrigType::Pulse;
    let coupling = if pulse { TrigCoup::Dc } else { e.coupling };
    assert_eq!(
        want.trig.filter.coupling,
        match coupling {
            TrigCoup::Dc => ff::EdgeCoupling::Dc,
            TrigCoup::Ac => ff::EdgeCoupling::Ac,
            TrigCoup::LfReject => ff::EdgeCoupling::LfReject,
            TrigCoup::HfReject => ff::EdgeCoupling::HfReject,
        }
    );
    assert_eq!(
        want.trig.pulse,
        pulse.then(|| mho::own_pulse(&Model {
            trig_pol: e.polarity,
            trig_when: e.when,
            trig_t1: e.widths[0],
            trig_t2: e.widths[1],
            ..Model::default()
        }))
    );
    assert_eq!(want.auto, e.sweep == TrigMode::Auto);
    assert_eq!(want.single, e.sweep == TrigMode::Single);
    assert_eq!(want.processing, view.processing);
    assert_eq!(want.depth, (e.depth != 0).then_some((view.rate as f64, e.depth)));
    assert_eq!(want.delay, view.h.delay_fs as f64 / 1e15);
    assert_eq!(*ticks, (e.holdoff * 1e15).round() as i64 / 4_000_000);
    let shape = o.scope().shape;
    let ceiling = shape.depth_ceiling(&o.unit_limits);
    assert_eq!(ctx.start.mask(), shape.mask());
    assert!(want.chans.iter().all(|k| !k.fifty));
    let request = effective(shape, want, 0, false).unwrap();
    assert_eq!(request.holdoff, Ok(ticks * ff::CLOCK_CYCLE_FS));
    o.check_request(&request).unwrap();
    assert_eq!(preview(shape, want, ceiling, ctx.stray), Some(*view));
    assert_eq!(result.effective.source, Some(request.shape.trigger().index()));
}

fn verify(o: &Own, ctx: Snapshot<'_>, r: Settings, got: &Evaluation<Plan>) {
    let (time, v) = oracle(r, ctx);
    let e = got.effective;
    let active = |c: usize| ctx.start.mask() & (1 << c) != 0;
    let source = r.source.filter(|&c| active(c)).unwrap_or(ctx.start.trigger().index());
    assert_eq!(e.source, Some(source));
    let pulse = r.trigger == TrigType::Pulse;
    assert_eq!(e.trigger, if pulse { TrigType::Pulse } else { TrigType::Edge });
    assert_eq!(got.plan.want.trig.pulse.is_some(), pulse);
    let rejected = matches!(r.when, WhenKind::Out | WhenKind::Off);
    assert_eq!(e.when, if pulse && rejected { WhenKind::Gt } else { r.when });
    assert_eq!((e.time, e.depth), (time, v.h.depth));
    assert_eq!((got.plan.view.rate, got.plan.view.depth, got.plan.view.processing), (v.rate, v.depth, v.processing));
    assert_eq!(e.mode, if v.processing == ff::Processing::Normal { AcqMode::Normal } else { r.mode });
    let samples = ((f64::from(r.delay) * 1e15).round() / v.dt as f64).round() as i64;
    let last = i64::from(v.depth / 2) - 1;
    if samples.abs() <= last {
        assert_eq!(e.delay, r.delay);
        assert_eq!(got.plan.view.h.delay_fs, samples * v.dt);
    } else {
        let nearest = ((last * v.dt) as f64 / 1e15) as f32;
        let read = ((f64::from(nearest) * 1e15).round() / v.dt as f64).round() as i64;
        let limit = if read > last { nearest.next_down() } else { nearest };
        assert_eq!(e.delay, limit.copysign(r.delay));
    }
    assert_eq!(e.avg_hw, r.avg_hw || e.mode == AcqMode::Average);
    assert_eq!(e.segments, if matches!(e.mode, AcqMode::Average | AcqMode::HiRes) { 0 } else { r.segments });
    assert_eq!(e.holdoff, r.holdoff.clamp(8e-9, 0.99));
    assert!(!e.logic);
    for (i, k) in e.inputs.iter().enumerate() {
        assert_eq!(k.on, active(i));
        let original = r.inputs[i];
        assert_eq!(k.coupling, if original.coupling == Coupling::Dc50 { Coupling::Dc } else { original.coupling });
        if v.rate == 1_000_000_000 {
            assert_eq!((r.mode, r.trigger, r.source), (AcqMode::Normal, TrigType::Edge, Some(source)));
            assert!(ctx.stray && e.trigger == TrigType::Edge && e.mode == AcqMode::Normal);
            assert_eq!((e.time, e.depth), (r.time, r.depth));
            assert_eq!(k.band, BW_20M);
        } else {
            assert_eq!(k.band, if k.on && original.band == 5 { BW_AUTO } else { original.band });
        }
        assert_eq!(k.scale, original.scale.clamp(0.001, 10.));
        if !k.on {
            assert_eq!(k.offset, original.offset);
            continue;
        }
        let input = got.plan.want.chans.iter().find(|k| k.ch == i + 1).unwrap();
        let gain = ff::grid_key(input.scale).unwrap();
        let ladder = oos_hal::mho::board::scale_ladder();
        let index = ladder.partition_point(|&g| ((g as f64 / 1e9) as f32) < k.scale);
        assert_eq!(gain, ladder[index]);
        let limit = ctx.limits[i].unwrap()[usize::from(k.band == BW_20M)][index].1.unwrap();
        let expected = r.inputs[i].offset;
        let bound = (limit as f64 * f64::from(k.probe) / 1e9) as f32;
        let rounded = (f64::from(expected) / f64::from(k.probe) * 1e6).round().abs();
        if rounded * 1000. <= limit as f64 {
            assert_eq!(k.offset, expected);
        } else {
            assert_eq!(k.offset, bound.copysign(expected));
        }
        if i == source {
            let nv = |x: f32| (f64::from(x) / f64::from(k.probe) * 1e6).round() as i64 * 1000;
            let centre = if !pulse && e.coupling == TrigCoup::Ac { 0 } else { -nv(k.offset) };
            let span = gain * 9 / 2;
            let target = nv(r.level).clamp(centre - span, centre + span);
            if target == nv(r.level) {
                assert_eq!(e.level, r.level);
            } else {
                let rounded = (target as f64 / 1e9 * f64::from(k.probe)) as f32;
                let inward = if target > centre { rounded.next_down() } else { rounded.next_up() };
                assert_eq!(e.level, if (nv(rounded) - centre).abs() <= span { rounded } else { inward });
            }
        }
    }
    accepted(o, ctx, got);
}

#[test]
fn only_direct_normal_edge_can_select_the_high_rate() {
    let mut o = native_record::owner(1);
    let books = tables(&o);
    valid_stray(&mut o);
    o.unit_limits.max_mem = [10_000; 3];
    mho::test_own_hold(1, 0);
    mho::test_stray_ready(true);
    let ctx = Snapshot {
        start: o.scope().shape,
        memory: 10_000,
        seeded: true,
        stray: true,
        fast_1k: false,
        limits: books.each_ref().map(Option::as_ref),
    };
    let mut outcomes = Vec::new();
    for mode in [AcqMode::Normal, AcqMode::Average] {
        for trigger in [TrigType::Edge, TrigType::Window] {
            let r = Settings { mode, trigger, time: step(1e-6), ..initial(0) };
            let got = checked(r, &ctx);
            verify(&o, ctx, r, &got);
            assert_eq!(
                (got.effective.mode, got.effective.trigger, got.effective.time),
                (AcqMode::Normal, TrigType::Edge, r.time)
            );
            outcomes.push((got.effective.depth, got.plan.view.rate));
        }
    }
    let low = (1000, 50_000_000);
    assert_eq!(outcomes, [(10_000, 1_000_000_000), low, low, low]);
    for source in [None, Some(1)] {
        let r = Settings { source, time: step(1e-6), ..initial(0) };
        let got = checked(r, &ctx);
        verify(&o, ctx, r, &got);
        assert_eq!((got.effective.depth, got.plan.view.rate), low);
    }
}

#[test]
fn peak_auto_sizes_the_record_before_rate_admission() {
    let mut o = native_record::owner(1);
    let books = tables(&o);
    o.unit_limits.max_mem = [10_000; 3];
    mho::test_own_hold(1, 0);
    for stray in [false, true] {
        if stray {
            valid_stray(&mut o);
        }
        mho::test_stray_ready(stray);
        let ctx = Snapshot {
            start: o.scope().shape,
            memory: 10_000,
            seeded: true,
            stray,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        for depth in [10_000, 0] {
            let r = Settings { mode: AcqMode::Peak, depth, time: step(2e-6), ..initial(0) };
            let got = checked(r, &ctx);
            verify(&o, ctx, r, &got);
            assert_eq!(
                (got.effective.mode, got.effective.depth, got.plan.view.rate),
                (AcqMode::Peak, 10_000, 500_000_000),
                "{depth} {stray}"
            );
        }
    }
}

#[test]
fn fractional_microvolt_limits_round_towards_zero() {
    let o = native_record::owner(1);
    let mut books = tables(&o);
    // A stricter external ceiling than today's whole-volt calibration ranges.
    books[0].as_mut().unwrap()[0].iter_mut().find(|x| x.0 == 50_000_000).unwrap().1 = Some(999_999_600);
    mho::test_own_hold(1, 0);
    mho::test_stray_ready(false);
    let ctx = Snapshot {
        start: o.scope().shape,
        memory: 100_000_000,
        seeded: true,
        stray: false,
        fast_1k: false,
        limits: books.each_ref().map(Option::as_ref),
    };
    for sign in [1., -1.] {
        let mut r = initial(0);
        r.inputs[0].offset = sign * 5.;
        let got = checked(r, &ctx);
        assert_eq!(got.effective.inputs[0].offset, sign * 0.999999);
        accepted(&o, ctx, &got);
    }
}

#[test]
fn refused_calibration_skips_the_trigger_interval_for_extreme_offsets() {
    for volts in [3e38_f32, -3e38_f32] {
        let out = Default::default();
        let mut s = super::remote_holds::running(&out, 3, 0, 200e-6, 10_000);
        let mut o = native_record::owner(3);
        varied_book(&mut o, 0);
        mho::TEST_BOOKS.set(Some(tables(&o)));
        let check = |m: &Model| {
            let want = mho::Mho.want(m);
            o.check_request(&effective(o.scope().shape, &want, 0, false).unwrap())
        };
        s.scpi.exec_line(&mut s.ui, &s.cv, ":CHAN1:SCAL 0.2;:CHAN1:BWL 20M;:CHAN2:OFFS 5");
        assert_eq!(s.ui.m.trig_src, 0);
        assert_eq!(s.ui.m.trig_coupling(), TrigCoup::Dc);
        assert_eq!(s.ui.m.ch[0].bw, BW_20M);
        let gain = ff::Vertical { scale_nv: 200_000_000, coupling: ff::Coupling::Dc, band: ff::Band::Limit20 };
        let refusal = o.book.cal(&gain).unwrap_err();
        assert_eq!(check(&s.ui.m), Err(refusal.clone()));
        s.scpi_line(":CHAN1:VERN ON;:CHAN1:SCAL 0.199");
        assert_eq!(s.ui.m.ch[0].connector_scale(), 0.199);
        assert_eq!(check(&s.ui.m), Err(refusal.clone()));
        let level = s.ui.m.trig_level;
        s.scpi.exec_line(&mut s.ui, &s.cv, &format!(":CHAN1:OFFS {volts:e}"));
        for step in [false, true] {
            if step {
                s.ui.step(0.02);
            }
            assert_eq!(s.ui.requested().ch[0].offset, volts);
            assert_eq!(s.ui.m.trig_level, level);
            assert_eq!(s.ui.m.ch[1].offset, 1.);
            assert_eq!(check(&s.ui.m), Err(refusal.clone()));
        }
        s.scpi.exec_line(&mut s.ui, &s.cv, ":CHAN1:BWL FULL");
        assert_eq!(s.ui.m.ch[0].offset, 10.0_f32.copysign(volts));
        check(&s.ui.m).unwrap();
    }
}

#[test]
fn snapshot_matches_owner_calibration() {
    for (mask, source, start) in window::layouts() {
        let mut o = native_record::owner(mask);
        mho::test_own_hold(mask, source);
        mho::test_stray_ready(false);
        varied_book(&mut o, source);
        let books = tables(&o);
        let ctx = Snapshot {
            start,
            memory: 100_000_000,
            seeded: true,
            stray: false,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        let mut r = initial(source);
        r.inputs[source].offset = 5.;
        r.inputs[source].scale = 0.1;
        for (band, expected) in [(BW_AUTO, 5.), (BW_20M, 1.), (BW_AUTO, 5.)] {
            r.inputs[source].band = band;
            let result = checked(r, &ctx);
            verify(&o, ctx, r, &result);
            assert_eq!(result.effective.inputs[source].offset, expected);
        }
        r.inputs[source].scale = 0.2;
        let mut full = checked(r, &ctx);
        verify(&o, ctx, r, &full);
        r.inputs[source].band = BW_20M;
        assert_eq!(evaluate(&r, &ctx), Err("refused gain or bandwidth calibration"));
        let want = &mut full.plan.want;
        want.chans.iter_mut().find(|k| k.ch == source + 1).unwrap().vertical.bw_mhz = 20;
        let request = effective(o.scope().shape, want, 0, false).unwrap();
        assert!(o.check_request(&request).is_err());
    }
}

#[test]
fn all_layouts_match_the_ranked_grid_and_owner() {
    use Edit::*;
    mho::test_own_seeded();
    let ts = tscales();
    for (mask, source, start) in window::layouts() {
        let seed = SEED ^ u64::from(mask) << 16 ^ source as u64;
        let mut rng = Rng::new(seed);
        let mut o = native_record::owner(mask);
        varied_book(&mut o, source);
        let books = tables(&o);
        mho::test_own_hold(mask, source);
        let mut ctx = Snapshot {
            start,
            memory: 100_000_000,
            seeded: true,
            stray: false,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        for stray in [false, true] {
            if stray {
                valid_stray(&mut o);
            }
            ctx.stray = stray;
            mho::test_stray_ready(stray);
            for memory in [100_000_000, 10_000, 1000] {
                ctx.memory = memory;
                o.unit_limits.max_mem = [memory; 3];
                for n in 0..12 {
                    ctx.fast_1k = n / 4 % 2 == 1;
                    mho::test_fast_1k(ctx.fast_1k);
                    let mut r = initial(source);
                    r.source = match n {
                        0 => None,
                        1 => (0..4).find(|i| mask & (1 << i) == 0),
                        _ => Some(source),
                    };
                    r.trigger = *rng.pick(&[TrigType::Edge, TrigType::Pulse, TrigType::Window]);
                    r.noise = n % 2 == 0;
                    if n % 3 == 0 {
                        r.polarity = crate::model::Pol::Neg;
                    }
                    r.coupling = *rng.pick(&[TrigCoup::Dc, TrigCoup::Ac, TrigCoup::LfReject, TrigCoup::HfReject]);
                    r.when = *rng.pick(&[WhenKind::Off, WhenKind::Out, WhenKind::Lt, WhenKind::In, WhenKind::Gt]);
                    r.inputs[source].coupling = *rng.pick(&[Coupling::Dc, Coupling::Ac, Coupling::Gnd, Coupling::Dc50]);
                    r.inputs[source].band = *rng.pick(&[BW_AUTO, BW_20M, 5]);
                    r.logic = true;
                    r.segments = 4;
                    r.eight = n % 2 == 0;
                    r.holdoff = *rng.pick(&[0., 8e-9, 0.99, 0.99f64.next_up(), 10.]);
                    let random_step = ts[rng.below(ts.len())];
                    let seconds = *rng.pick(&[50e-9, 100e-9, 1e-6, 200e-6, 0.02, 0.05, random_step]);
                    let depth = *rng.pick(&[0, 1000, 5500, 10_000, 1_000_000, 25_000_000, 50_000_000, 100_000_000]);
                    let mode = [AcqMode::Average, AcqMode::Peak, AcqMode::Normal, AcqMode::HiRes][n % 4];
                    let mut edits = [
                        Time(step(seconds)),
                        Depth(depth),
                        Mode(mode),
                        Scale(*rng.pick(&[0.0005, 0.05, 0.05065, 0.1, 1., 10.1])),
                        Offset(*rng.pick(&[-5., 0., 5.])),
                        Probe(*rng.pick(&[1., 10.])),
                        Level(*rng.pick(&[-3., 0., 3.])),
                        Delay(*rng.pick(&[-0.2, 0., 0.2])),
                    ];
                    for j in 1..edits.len() {
                        edits.swap(j, rng.below(j + 1));
                    }
                    replay(seed, (mask, source, stray, memory, n, r), &edits, |seq| {
                        let got = orders(r, source, &ctx, seq);
                        let mut asked = r;
                        for &edit in seq {
                            match edit {
                                Time(x) => asked.time = x,
                                Depth(x) => asked.depth = x,
                                Mode(x) => asked.mode = x,
                                Scale(x) => asked.inputs[source].scale = x,
                                Offset(x) => asked.inputs[source].offset = x,
                                Probe(x) => asked.inputs[source].probe = x,
                                Level(x) => asked.level = x,
                                Delay(x) => asked.delay = x,
                            }
                        }
                        verify(&o, ctx, asked, &got);
                        check_live_record(&o, asked, ctx, &got);
                    });
                }
            }
        }
    }
}

// The evaluator also takes off-ladder point counts for midpoint tests.
// Compare the live hold and its publication for every actual menu selector.
fn check_live_record(o: &Own, r: Settings, ctx: Snapshot<'_>, got: &Evaluation<Plan>) {
    let Some(mdepth) = crate::model::mdepths().iter().position(|d| d.1 == u64::from(r.depth)) else { return };
    let mut m = Model {
        tscale: r.time,
        mdepth,
        trig_src: r.source.unwrap_or(0),
        trig_la: r.source.is_none().then_some(0),
        trig_type: r.trigger,
        trig_coup: r.coupling,
        trig_level: r.level,
        trig_when: r.when,
        trig_pol: r.polarity,
        trig_t1: r.widths[0],
        trig_t2: r.widths[1],
        delay: r.delay,
        acq: r.mode,
        avg_count: r.count,
        avg_hw: r.avg_hw,
        segments: r.segments,
        mho_hires_eight: r.eight,
        ..Model::default()
    };
    for (i, k) in m.ch.iter_mut().enumerate() {
        let input = r.inputs[i];
        (k.bw, k.coupling, k.offset, k.probe) = (input.band, input.coupling, input.offset, input.probe);
        k.set_connector_scale(input.scale);
    }
    let limit = ff::DepthCeiling::new(ctx.start.lane_mode(), ctx.memory);
    mho::own_target_within(&mut m, ctx.limits, ctx.start, ctx.stray, limit);
    let want = mho::Mho.want(&m);
    for (actual, planned) in want.chans.iter().zip(&got.plan.want.chans) {
        assert_eq!((actual.ch, actual.scale), (planned.ch, planned.scale));
    }
    let view = got.plan.view;
    assert_eq!(m.tscale, got.effective.time);
    assert_eq!(m.acq, got.effective.mode);
    assert_eq!((m.segments, m.avg_hw), (got.effective.segments, got.effective.avg_hw));
    assert_eq!(want.high_rate, view.rate == ff::SINGLE_HIGH_RATE);
    assert_eq!(crate::model::mdepths()[m.mdepth].1, u64::from(view.h.depth));
    let actual = preview(ctx.start, &want, limit, ctx.stray).unwrap();
    assert_eq!(actual, view);
    assert_eq!((m.trig_level, m.delay), (got.effective.level, got.effective.delay));
    for (i, input) in got.effective.inputs.iter().enumerate() {
        assert_eq!(m.ch[i].connector_scale(), input.scale);
        assert_eq!((m.effective_bw(i), m.ch[i].offset), (input.band, input.offset));
    }
    o.check_request(&effective(o.scope().shape, &want, 0, false).unwrap()).unwrap();
}

#[test]
fn readiness_replans_every_band_and_the_source_limits_before_publication() {
    for source in 0..4 {
        let mask = 1 << source;
        mho::test_stray_ready(false);
        let out = Default::default();
        let mut s = super::remote_holds::running(&out, mask, source, 1e-6, 10_000);
        let mut o = native_record::owner(mask);
        varied_book(&mut o, source);
        valid_stray(&mut o);
        mho::TEST_BOOKS.set(Some(tables(&o)));
        let n = source + 1;
        s.edit(&format!(":CHAN{n}:SCAL 0.1;:CHAN{n}:OFFS 5;:TRIG:EDGE:LEV -5;:TIM:OFFS 0.2"));
        for ready in [true, false, true] {
            mho::test_stray_ready(ready);
            let (held, start) = s.ui.projected_capture().unwrap();
            let want = mho::Mho.want(&held);
            let (offset, level, delay) = if ready { (1., -1.45, 4.999e-6) } else { (5., -5., 9.998e-6) };
            assert_eq!((held.ch[source].offset, held.trig_level, held.delay), (offset, level, delay));
            for c in 0..4 {
                assert_eq!(held.effective_bw(c) == BW_20M, ready);
            }
            let v = preview(start.shape, &want, start.ceiling, ready).unwrap();
            assert_eq!(v.rate, if ready { ff::SINGLE_HIGH_RATE } else { ff::RATE_MAX });
            o.check_request(&effective(o.scope().shape, &want, 0, false).unwrap()).unwrap();
            for _ in 0..2 {
                s.ui.step(0.02);
                assert_eq!(super::lock(&out).want.as_ref(), Some(&want));
            }
        }
        mho::TEST_BOOKS.set(None);
    }
}

#[test]
fn a_new_calibration_limit_releases_the_offset_and_level_in_one_step() {
    use crate::ui::OperationState;
    for (mask, source, _) in window::layouts() {
        let out = Default::default();
        let mut s = super::remote_holds::running(&out, mask, source, 200e-6, 10_000);
        let mut o = native_record::owner(mask);
        let normal = tables(&o);
        varied_book(&mut o, source);
        mho::TEST_BOOKS.set(Some(tables(&o)));
        let n = source + 1;
        s.edit(&format!(":CHAN{n}:SCAL 0.1;:CHAN{n}:BWL 20M;:CHAN{n}:OFFS 5;:TRIG:EDGE:LEV -5;:SINGLE"));
        let receipt = s.ui.scpi_operations();
        assert_eq!((s.ui.m.ch[source].offset, s.ui.m.trig_level), (1., -1.45));
        mho::TEST_BOOKS.set(Some(normal));
        let query = format!(":CHAN{n}:OFFS?;:TRIG:EDGE:LEV?");
        assert_eq!(s.scpi.exec_line(&mut s.ui, &s.cv, &query), b"5.000000E+00;-5.000000E+00");
        assert_eq!(receipt.state(&s.ui), OperationState::Pending);
        s.ui.step(0.02);
        assert_eq!(receipt.state(&s.ui), OperationState::Cancelled);
        let next = s.ui.scpi_operations();
        s.ui.step(0.02);
        assert_eq!(next.state(&s.ui), OperationState::Pending);
        assert_eq!((s.ui.m.ch[source].offset, s.ui.m.trig_level), (5., -5.));
        mho::TEST_BOOKS.set(None);
    }
}

#[test]
fn live_trigger_endpoints_are_inside_the_owner_interval() {
    for (mask, source, _) in window::layouts() {
        let out = Default::default();
        let mut s = super::remote_holds::running(&out, mask, source, 200e-6, 10_000);
        s.ui.m.fine_v = true;
        let o = native_record::owner(mask);
        for (scale, offset, edge) in [(2.9, -100., 86.95_f32.next_up()), (9.7, 0., 43.65_f32.next_down())] {
            for sign in [-1., 1.] {
                let n = source + 1;
                let level = if offset == 0. { sign * 100. } else { 0. };
                let volts = sign * offset;
                s.edit(&format!(":CHAN{n}:PROB 1;:CHAN{n}:SCAL {scale};:CHAN{n}:OFFS {volts};:TRIG:EDGE:LEV {level}"));
                let want = mho::Mho.want(&s.ui.m);
                let request = effective(o.scope().shape, &want, 0, false).unwrap();
                o.check_request(&request).unwrap();
                assert_eq!(s.ui.m.trig_level, sign * edge);
            }
        }
    }
}

#[test]
fn the_comparator_endpoints_round_inward_on_both_slopes() {
    use crate::model::Slope;
    let o = native_record::owner(1);
    let books = tables(&o);
    mho::test_own_hold(1, 0);
    mho::test_stray_ready(false);
    let ctx = Snapshot {
        start: o.scope().shape,
        memory: 100_000_000,
        seeded: true,
        stray: false,
        fast_1k: false,
        limits: books.each_ref().map(Option::as_ref),
    };
    let mut r = initial(0);
    assert!(evaluate(&Settings { time: tscales().len(), ..r }, &ctx).is_err());
    // At 9.7 V/div the nearest f32 to 43.65 V reads back as 43.650002 V at the owner.
    r.inputs[0].scale = 9.7;
    for slope in [Slope::Rise, Slope::Fall, Slope::Either] {
        r.slope = slope;
        for sign in [-1., 1.] {
            r.level = sign * 50.;
            let result = checked(r, &ctx);
            verify(&o, ctx, r, &result);
            assert_eq!(result.effective.level, sign * 43.65f32.next_down());
        }
    }
}

#[test]
fn endpoints_gaps_and_release_use_the_final_gain_and_record() {
    let mut o = native_record::owner(1);
    let books = tables(&o);
    mho::test_own_hold(1, 0);
    mho::test_stray_ready(false);
    let mut ctx = Snapshot {
        start: o.scope().shape,
        memory: 100_000_000,
        seeded: true,
        stray: false,
        fast_1k: false,
        limits: books.each_ref().map(Option::as_ref),
    };
    let mut r = initial(0);
    for (nv, _) in &books[0].as_ref().unwrap()[0] {
        let edge = (*nv as f64 / 1e9) as f32;
        for scale in [edge.next_down(), edge, edge.next_up()] {
            r.inputs[0].scale = scale;
            verify(&o, ctx, r, &checked(r, &ctx));
        }
    }
    r.inputs[0].scale = 0.05065;
    let fine = checked(r, &ctx);
    accepted(&o, ctx, &fine);
    assert_eq!(fine.effective.inputs[0].scale, 0.05065);
    assert_eq!(fine.plan.want.chans[0].scale, 0.051);
    r.inputs[0].scale = 0.05;
    for offset in [1f32.next_down(), 1., 1f32.next_up(), 5., -5.] {
        r.inputs[0].offset = offset;
        for edge in [-0.225 - offset.clamp(-1., 1.), 0.225 - offset.clamp(-1., 1.)] {
            for level in [edge.next_down(), edge, edge.next_up(), -3., 3.] {
                r.level = level;
                let result = checked(r, &ctx);
                verify(&o, ctx, r, &result);
                let centre = -result.effective.inputs[0].offset;
                let wanted = level.clamp(centre - 0.225, centre + 0.225);
                assert!((result.effective.level - wanted).abs() <= 1e-6);
            }
        }
    }
    r = initial(0);
    for seconds in [8e-9f64, 0.99, 10.] {
        for h in [seconds.next_down(), seconds, seconds.next_up()] {
            r.holdoff = h;
            if (8e-9..=10.).contains(&h) {
                verify(&o, ctx, r, &checked(r, &ctx));
            } else {
                assert!(evaluate(&r, &ctx).is_err());
            }
        }
    }
    r.holdoff = 0.;
    for depths in ff::DEPTHS.windows(2) {
        let mid = (depths[0] + depths[1]) / 2;
        for depth in [mid - 1, mid, mid + 1] {
            r.depth = depth;
            let result = checked(r, &ctx);
            verify(&o, ctx, r, &result);
            assert_eq!(result.effective.depth, depths[usize::from(depth > mid)]);
        }
    }
    for depth in [0, 1000] {
        r.depth = depth;
        for t in [50e-9, 200e-9] {
            r.time = step(t);
            let result = checked(r, &ctx);
            verify(&o, ctx, r, &result);
            assert_eq!(result.effective.time, r.time);
            assert_eq!(result.effective.depth, if t == 50e-9 { 10_000 } else { depth });
        }
    }
    r.time = step(50e-9);
    ctx.memory = 1000;
    o.unit_limits.max_mem = [1000; 3];
    for ready in [false, true] {
        if ready {
            valid_stray(&mut o);
        }
        ctx.stray = ready;
        mho::test_stray_ready(ready);
        let result = checked(r, &ctx);
        verify(&o, ctx, r, &result);
        assert_eq!(result.effective.time, step(if ready { 200e-9 } else { 100e-9 }));
        let limit = (result.plan.view.delay_limit() as f64 / 1e15) as f32;
        for edge in [-limit, limit] {
            for delay in [edge.next_down(), edge, edge.next_up(), 1.] {
                let moved = Settings { delay, ..r };
                verify(&o, ctx, moved, &checked(moved, &ctx));
            }
        }
    }
}

#[test]
fn time_wins_without_turning_a_substitution_into_a_high_rate_request() {
    for (mask, source, start) in window::layouts() {
        let mut o = native_record::owner(mask);
        let books = tables(&o);
        mho::test_own_hold(mask, source);
        for stray in [false, true] {
            if stray {
                valid_stray(&mut o);
            }
            mho::test_stray_ready(stray);
            let high = stray && start.lanes() == 1;
            for memory in [1000, 9999, 10_000, 10_001, 100_000_000] {
                o.unit_limits.max_mem = [memory; 3];
                let limits = books.each_ref().map(Option::as_ref);
                let ctx = Snapshot { start, memory, seeded: true, stray, fast_1k: true, limits };
                mho::test_fast_1k(true);
                for (depth, t) in [0, 1000].into_iter().flat_map(|d| [1e-9, 50e-9].map(|t| (d, t))) {
                    let r = Settings { time: step(t), depth, ..initial(source) };
                    let got = checked(r, &ctx);
                    verify(&o, ctx, r, &got);
                    assert_eq!((got.effective.time, got.effective.depth), (r.time, depth), "{mask} {memory} {stray}");
                    assert_eq!((got.plan.view.depth, got.plan.view.rate), (1000, ff::RATE_MAX));
                }
                mho::test_fast_1k(false);
                let ctx = Snapshot { fast_1k: false, ..ctx };
                for depth in [0, 1000] {
                    let r = Settings { time: step(50e-9), depth, ..initial(source) };
                    let got = checked(r, &ctx);
                    verify(&o, ctx, r, &got);
                    let expected = if memory >= 10_000 {
                        (step(50e-9), 10_000)
                    } else if high {
                        (step(200e-9), 1000)
                    } else {
                        (step(100e-9), depth)
                    };
                    assert_eq!((got.effective.time, got.effective.depth), expected, "{mask} {memory} {stray} {depth}");
                    assert!(got.plan.view.rate <= ff::RATE_MAX);
                }
                if high && memory == 10_000 {
                    // 10k at 1 us/div would re-enter at 1 GSa/s on a second evaluation.
                    // Skip that selector entirely. A direct 10k request still gets its own rate.
                    for (depth, selector, rate) in [(100_000, 1000, 50_000_000), (10_000, 10_000, 1_000_000_000)] {
                        let r = Settings { time: step(1e-6), depth, ..initial(source) };
                        let got = checked(r, &ctx);
                        verify(&o, ctx, r, &got);
                        assert_eq!(
                            (got.effective.time, got.effective.depth, got.plan.view.rate),
                            (r.time, selector, rate)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn display_values_with_the_same_gain_sample_and_timer_share_a_plan() {
    let o = native_record::owner(1);
    let books = tables(&o);
    mho::test_own_hold(1, 0);
    mho::test_stray_ready(false);
    let ctx = Snapshot {
        start: o.scope().shape,
        memory: 100_000_000,
        seeded: true,
        stray: false,
        fast_1k: false,
        limits: books.each_ref().map(Option::as_ref),
    };
    let mut r = initial(0);
    r.inputs[0].scale = 0.05065;
    r.inputs[0].probe = 10.;
    r.inputs[0].offset = -0.51;
    r.level = 1.02;
    r.holdoff = 9e-9;
    r.delay = 1e-9;
    let a = checked(r, &ctx);
    verify(&o, ctx, r, &a);
    let request = effective(ctx.start, &a.plan.want, 0, false).unwrap();
    o.check_request(&request).unwrap();
    let (settings, cal, _) = o.target(&request.vertical.unwrap()).unwrap();
    assert_eq!((settings.vertical.scale_nv, cal.record.key), (51_000_000, 51_000_000));
    assert_eq!((settings.offset_nv, settings.level_nv), (-51_000_000, 102_000_000));
    assert_eq!(ff::ground(settings.offset_nv, settings.vertical.scale_nv), 32768 - 7500);
    r.inputs[0].scale = 0.051;
    r.holdoff = 8e-9;
    r.delay = 0.;
    let b = checked(r, &ctx);
    verify(&o, ctx, r, &b);
    assert_ne!(a.effective, b.effective);
    assert_eq!(a.plan, b.plan);
    assert_eq!(a.plan.ticks, 2);
}

fn check_reported_holds(ui: &crate::ui::Ui, asked: Settings, expected: &Evaluation<Plan>) {
    use crate::board::evaluate::Field;
    let mut rows: Vec<_> = expected
        .holds
        .iter()
        .map(|(field, _)| {
            let token = |s: &Settings| match *field {
                Field::Offset(c) => (format!(":CHAN{}:OFFS", c + 1), s.inputs[c].offset.to_string()),
                Field::Level => (":TRIG:EDGE:LEV".into(), s.level.to_string()),
                Field::Depth => (":ACQ:MDEP".into(), if s.depth == 0 { "AUTO".into() } else { s.depth.to_string() }),
                Field::Mode => (
                    ":ACQ:TYPE".into(),
                    match s.mode {
                        AcqMode::Normal => "NORM",
                        AcqMode::HiRes => "HRES",
                        AcqMode::Peak => "PEAK",
                        AcqMode::Average => "AVER",
                    }
                    .into(),
                ),
                Field::Average => (":ACQ:AVER:HARD".into(), u8::from(s.avg_hw).to_string()),
                Field::Segments => (":ACQ:SEGM".into(), s.segments.to_string()),
                Field::Time => (":TIM:SCAL".into(), tscales()[s.time].to_string()),
                Field::Position => (":TIM:OFFS".into(), s.delay.to_string()),
                other => panic!("unexpected hold in the original command sequences: {other:?}"),
            };
            let (header, request) = token(&asked);
            let (_, effective) = token(&expected.effective);
            format!("{header},{request},{effective}")
        })
        .collect();
    rows.sort();
    assert_eq!(ui.held_reply(), format!("\"{}\"", rows.join(";")));
}

#[test]
fn legacy_commands_have_exactly_the_recorded_losses() {
    use Edit::*;
    // Keep the original witnesses. Neither order now loses a setting.
    for (mask, source, start) in window::layouts() {
        mho::test_stray_ready(false);
        let o = native_record::owner(mask);
        let books = tables(&o);
        let ctx = Snapshot {
            start,
            memory: 100_000_000,
            seeded: true,
            stray: false,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        let n = source + 1;
        let seed = SEED ^ u64::from(mask) << 16 ^ source as u64;
        programs(seed, source, |group, edits, commands| {
            replay(seed, (mask, source, group, commands), &[0usize, 1, 2], |indices| {
                let out = Default::default();
                let mut s = super::remote_holds::running(&out, mask, source, 200e-6, 10_000);
                // Switching back to a source can restore the demo preset's level. Start centred
                // so that either intermediate offset fits at the original gain.
                s.scpi_line(":TRIG:EDGE:LEV 0");
                assert_eq!(s.ui.m.trig_level, 0.);
                let base = Settings::read(&s.ui.m, 0.);
                let seq: Vec<_> = indices.iter().map(|&i| edits[i]).collect();
                let lines: Vec<_> = indices.iter().map(|&i| commands[i].clone()).collect();
                let (asked, expected) = ordered_request(base, source, &ctx, &seq);
                accepted(&o, ctx, &expected);
                send(&mut s.ui, &mut s.scpi, &s.cv, group, &lines);
                assert_eq!(s.ui.m.holdoff, 8e-9);
                assert_eq!(Settings::read(&s.ui.m, 8e-9), expected.effective);
                check_reported_holds(&s.ui, asked, &expected);
            });
        });
        for group in GROUPS {
            let out = Default::default();
            let mut s = super::remote_holds::running(&out, mask, source, 200e-6, 10_000);
            s.scpi_line(":TRIG:EDGE:LEV 0.225");
            let base = Settings::read(&s.ui.m, 0.);
            let (asked, expected) = ordered_request(base, source, &ctx, &[Offset(0.05), Scale(0.1)]);
            accepted(&o, ctx, &expected);
            let commands = [format!(":CHAN{n}:OFFS 0.05"), format!(":CHAN{n}:SCAL 0.1")];
            send(&mut s.ui, &mut s.scpi, &s.cv, group, &commands);
            assert_eq!(s.ui.m.holdoff, 8e-9);
            assert_eq!(Settings::read(&s.ui.m, 8e-9), expected.effective);
            check_reported_holds(&s.ui, asked, &expected);
            for (first, cmd) in [(Offset(5.), format!(":CHAN{n}:OFFS 5")), (Level(3.), ":TRIG:EDGE:LEV 3".into())] {
                for reverse in [false, true] {
                    let mut edits = [first, Scale(1.)];
                    let mut commands = [cmd.clone(), format!(":CHAN{n}:SCAL 1")];
                    if reverse {
                        edits.reverse();
                        commands.reverse();
                    }
                    let out = Default::default();
                    let mut s = super::remote_holds::running(&out, mask, source, 200e-6, 10_000);
                    s.scpi_line(":TRIG:EDGE:LEV 0");
                    assert_eq!(s.ui.m.trig_level, 0.);
                    let base = Settings::read(&s.ui.m, 0.);
                    let (asked, expected) = ordered_request(base, source, &ctx, &edits);
                    accepted(&o, ctx, &expected);
                    send(&mut s.ui, &mut s.scpi, &s.cv, group, &commands);
                    assert_eq!(s.ui.m.holdoff, 8e-9);
                    let actual = Settings::read(&s.ui.m, 8e-9);
                    let desired = expected.effective;
                    assert_eq!(actual.inputs[source].offset, desired.inputs[source].offset);
                    let want = mho::Mho.want(&s.ui.m);
                    let request = effective(o.scope().shape, &want, 0, false).unwrap();
                    o.check_request(&request).unwrap();
                    assert_eq!(actual, desired, "{mask} {source} {commands:?} {group:?}");
                    check_reported_holds(&s.ui, asked, &expected);
                }
            }
        }
    }
}

#[test]
fn legacy_depth_and_mode_witnesses_are_still_distinct() {
    // Keep every original order and grouping. None needs an exception.
    mho::test_stray_ready(false);
    for group in GROUPS {
        for (mask, depth, line) in [
            (1, 10_000, ":ACQ:MDEP 1K;:TIM:SCAL 5e-8"),
            (1, 10_000, ":TIM:SCAL 5e-8;:ACQ:MDEP 1K"),
            (1, 10_000_000, ":ACQ:TYPE AVER;:ACQ:MDEP 10K"),
            (1, 10_000_000, ":ACQ:MDEP 10K;:ACQ:TYPE AVER"),
            (3, 10_000, ":ACQ:MDEP 100M"),
        ] {
            let out = Default::default();
            let mut s = super::remote_holds::running(&out, mask, 0, 200e-6, depth);
            let o = native_record::owner(mask);
            let books = tables(&o);
            let ctx = Snapshot {
                start: o.scope().shape,
                memory: 100_000_000,
                seeded: true,
                stray: false,
                fast_1k: false,
                limits: books.each_ref().map(Option::as_ref),
            };
            // Switching away from the fixture input can restore a level
            // outside the comparator range. Include that request in the oracle.
            let base = Settings::read(&s.ui.requested(), 0.);
            let commands: Vec<_> = line.split(';').map(String::from).collect();
            let edits: Vec<_> = commands
                .iter()
                .map(|cmd| match cmd.as_str() {
                    ":ACQ:MDEP 1K" => Edit::Depth(1000),
                    ":ACQ:MDEP 10K" => Edit::Depth(10_000),
                    ":ACQ:MDEP 100M" => Edit::Depth(100_000_000),
                    ":TIM:SCAL 5e-8" => Edit::Time(step(50e-9)),
                    ":ACQ:TYPE AVER" => Edit::Mode(AcqMode::Average),
                    _ => unreachable!(),
                })
                .collect();
            let (asked, expected) = ordered_request(base, 0, &ctx, &edits);
            accepted(&o, ctx, &expected);
            send(&mut s.ui, &mut s.scpi, &s.cv, group, &commands);
            assert_eq!(s.ui.m.holdoff, 8e-9);
            let observed = Settings::read(&s.ui.m, 8e-9);
            assert_eq!(observed, expected.effective, "{line} {group:?}");
            check_reported_holds(&s.ui, asked, &expected);
        }
    }
}

#[test]
fn a_snapshot_change_alone_releases_the_limit_or_refuses_the_plan() {
    for (mask, source, start) in window::layouts() {
        let mut o = native_record::owner(mask);
        varied_book(&mut o, source);
        let books = tables(&o);
        mho::test_own_hold(mask, source);
        let mut r = initial(source);
        r.time = step(1e-6);
        r.inputs[source].offset = 0.75;
        let mut ctx = Snapshot {
            start,
            memory: 100_000_000,
            seeded: false,
            stray: false,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        assert!(evaluate(&r, &ctx).is_err());
        ctx.seeded = true;
        ctx.limits[source] = None;
        assert!(evaluate(&r, &ctx).is_err());
        ctx.limits[source] = books[source].as_ref();
        mho::test_stray_ready(false);
        let low = checked(r, &ctx);
        verify(&o, ctx, r, &low);
        assert_eq!(low.plan.view.rate, 500_000_000);
        valid_stray(&mut o);
        mho::test_stray_ready(true);
        ctx.stray = true;
        let ready = checked(r, &ctx);
        verify(&o, ctx, r, &ready);
        if mask.count_ones() == 1 {
            assert_eq!(ready.plan.view.rate, 1_000_000_000);
            let mut refused = r;
            refused.inputs[source].scale = 0.2;
            assert_eq!(evaluate(&refused, &ctx), Err("refused gain or bandwidth calibration"));
        }
        ctx.memory = 999;
        assert!(evaluate(&r, &ctx).is_err());
        for invalid in [8e-9f64.next_down(), 10f64.next_up(), -1., f64::NAN] {
            assert!(evaluate(&Settings { holdoff: invalid, ..r }, &Snapshot { memory: 100_000_000, ..ctx }).is_err());
        }
        for memory in [1000, 100_000_000] {
            ctx.memory = memory;
            o.unit_limits.max_mem = [memory; 3];
            let result = checked(r, &ctx);
            verify(&o, ctx, r, &result);
            if memory == 100_000_000 {
                assert_eq!(result, ready);
            }
        }
    }
}

#[test]
fn average_uses_only_the_final_mode_and_drops_a_failed_candidates_cuts() {
    for (mask, source, start) in window::layouts() {
        let o = native_record::owner(mask);
        let books = tables(&o);
        mho::test_own_hold(mask, source);
        mho::test_stray_ready(false);
        let ctx = Snapshot {
            start,
            memory: 100_000_000,
            seeded: true,
            stray: false,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        let mut r = initial(source);
        r.mode = AcqMode::Average;
        r.segments = 8;
        r.depth = start.lane_mode().depth_max();
        r.inputs.iter_mut().for_each(|k| k.coupling = Coupling::Dc50);
        for enabled in [false, true] {
            r.avg_hw = enabled;
            let refused = checked(r, &ctx);
            verify(&o, ctx, r, &refused);
            assert_eq!(refused.effective.mode, AcqMode::Normal);
            assert_eq!(refused.effective.depth, r.depth);
            assert_eq!(refused.effective.avg_hw, enabled);
            let short = Settings { depth: 10_000, ..r };
            let admitted = checked(short, &ctx);
            verify(&o, ctx, short, &admitted);
            assert_eq!(admitted.effective.mode == AcqMode::Average, start.lanes() < 4);
            let normal = Settings { mode: AcqMode::Normal, ..short };
            let released = checked(normal, &ctx);
            verify(&o, ctx, normal, &released);
            assert_eq!(released.effective.avg_hw, enabled);
            assert_eq!(released.effective.segments, 8);
            assert_eq!(checked(r, &ctx), refused);
        }
    }
}
