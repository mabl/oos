// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The production admission of the counted Average Single (`average_single::QUALIFIED`), with no bench override: the
//! table pinned to the bench fixture written out here, every request built from a cell's own data, so each cell of
//! the table is tested and each part of a cell moved alone, and the screen's own Single, FORCE and stopped Single.

use super::average_single::{Cell, Edge, Input, Unit, QUALIFIED};
use super::requests::{unstepped, Kind, Screen};
use super::*;
use crate::board::mho::{Chan, Trig, Want};
use crate::model::{AcqMode, RunState, TrigMode, WaveId, VSCALES};

/// An owner holding `mask` with `c`'s source as comparator, on `c`'s unit, after the start's Normal view.
fn owner_for(c: &Cell, mask: u32) -> Own {
    let mut o = own();
    let shape = ff::AcquisitionShape::from_mask(mask, c.source).unwrap();
    assert!(shape.lanes() <= 2, "the test board answers one or two lanes");
    let words = *o.afe.words();
    let cal = |ch: ff::AnalogChannel| {
        let book = book_for(ch.index());
        (book.cal(&ff::FIRST).unwrap(), book, ff::AfeShadow::new(ch, words))
    };
    (o.cal, o.book, o.afe) = cal(c.source);
    o.primary = c.source;
    o.others = [None, None, None, None];
    for (_, ch) in shape.active().filter(|&(_, ch)| ch != c.source) {
        let (cal, book, afe) = cal(ch);
        o.others[ch.index()] = Some(Other { settings: o.settings, cal, book, afe, probe: 1.0 });
    }
    let mut scope = ff::Scope { shape, ..o.scope() };
    scope.fpga.s105c = ff::coarse_gain_word(1);
    o.session = fixture_session(scope);
    o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
    o.average_unit = Unit { model: c.model.into(), hw_code: c.hw_code, fpga_version: c.fpga_version };
    o
}

/// The screen's Single at `c`'s settings on the inputs of `mask`, Average `count`, the edge's `slope`.
fn want_for(c: &Cell, mask: u32, count: u32, slope: Slope) -> Want {
    let mut w = want(false, true);
    let vertical = oos_hal::mho::vertical::Vertical {
        offset: c.input.offset_nv as f64 / 1e9,
        ac: c.input.coupling == ff::Coupling::Ac,
        bw_mhz: if c.input.band == ff::Band::Full { 0 } else { 20 },
    };
    w.chans = (0..4)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| Chan {
            ch: i + 1,
            counter_level: None,
            scale: c.input.scale_nv as f64 / 1e9,
            probe: c.input.probe,
            vertical,
            gnd: c.input.coupling == ff::Coupling::Gnd,
            fifty: false,
        })
        .collect();
    w.trig = Trig {
        ch: c.source.index() + 1,
        level: c.edge.level_nv as f64 / 1e9 * c.input.probe,
        slope,
        filter: c.edge.filter,
        pulse: None,
    };
    w.tdiv = c.horizontal.timebase_fs as f64 / 1e15;
    w.depth = Some((ff::view(&c.horizontal).unwrap().rate as f64, c.horizontal.depth));
    w.delay = c.horizontal.delay_fs as f64 / 1e15;
    w.holdoff = c.edge.holdoff_fs as f64 / 1e15;
    w.processing = ff::Processing::Average(count);
    w
}

fn board_for(mask: u32) -> Board {
    Board { mask: Some(mask), pair: mask.count_ones() == 2, counted_gate: true, ready: 1, ..Default::default() }
}

/// Whether the owner takes the request in `out` as a counted cell; the request must be one the owner reads.
fn admitted(o: &Own, out: &HwShared) -> bool {
    let now = asked(out, o.scope(), o.primary).expect("a request the owner reads");
    let sweep = if now.auto { Sweep::Auto } else { Sweep::Normal };
    matches!(o.admit_average_single(now, sweep), Ok(Some(_)))
}

fn read_bytes(o: &Own) -> usize {
    ff::frame_bytes(o.view.points, o.scope().lanes())
}

// Break it catches: the table emptied, a qualified cell not admitted by the production table (count, slope, unit), a
// count outside the powers of two or the range admitted, an intermediate record published or a FORCE during the
// claimed shot taken, a count published that is not the number of exact reads, the applied slope not the requested.
#[test]
fn every_cell_publishes_its_count_on_each_measured_slope_and_ignores_force() {
    assert!(!QUALIFIED.is_empty(), "the production table holds the bench-qualified cell");
    for c in QUALIFIED {
        let o = owner_for(c, c.mask);
        for count in (1..=64).chain((7..=c.counts.end().ilog2() + 1).map(|k| 1 << k)) {
            let expected = c.counts.contains(&count) && count.is_power_of_two();
            for &slope in c.edge.slopes {
                let out = shared(want_for(c, c.mask, count, slope));
                assert_eq!(admitted(&o, &out), expected, "A = {count}, {slope:?}");
            }
        }
        for &slope in c.edge.slopes {
            for count in [2, 4, 64].into_iter().filter(|&n| c.counts.contains(&n)) {
                let case = format!("A = {count}, {slope:?}");
                let mut o = owner_for(c, c.mask);
                let out = shared(want_for(c, c.mask, count, slope));
                let mut b = board_for(c.mask);
                let mut progress = Vec::new();
                let mut watch = || {
                    let mut g = lock(&out);
                    assert!(g.queue.is_empty(), "{case}: nothing before the last read");
                    progress.extend(g.mho_raw.average_progress.map(|(_, k, _)| k));
                    // FORCE from the claim on, before every poll of the gate
                    g.force |= g.mho_raw.average_progress.is_some();
                    Ok(())
                };
                assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap(), Pass::Published(1), "{case}");
                assert_eq!(b.reads, vec![read_bytes(&o); count as usize], "{case}");
                assert!(progress.windows(2).all(|k| k[0] <= k[1]) && progress.last() == Some(&(count - 1)), "{case}");
                assert!(
                    !b.log.iter().any(|&(op, reg, v)| op == 'w' && reg == ff::trig::MODE && v & ff::trig::FORCE != 0),
                    "{case}: no force pulse"
                );
                let g = lock(&out);
                assert_eq!(g.queue.len(), 1, "{case}");
                assert_eq!(g.frame.own_average, Some((count, 0, Some(count))), "{case}");
                assert!(g.status.contains(&format!("{count} updates (recursive average)")), "{case}");
                drop(g);
                assert!(c.applied(&o, slope), "{case}");
                let other = if slope == Slope::Rising { Slope::Falling } else { Slope::Rising };
                assert!(!c.applied(&o, other), "{case}: the applied slope is the requested one");
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}");
            }
        }
    }
}

// Break it catches: any single part of a cell (the unit's model, hardware code or FPGA version, an input, the
// comparator, the edge, the sweep, the horizontal setting, the trigger path) away from the table still admitted.
#[test]
fn a_request_or_unit_one_step_off_a_cell_is_not_admitted() {
    type Edit = fn(&mut Want);
    type Retarget = fn(&mut Own);
    let edits: [(&str, Edit); 16] = [
        ("scale", |w| w.chans[0].scale *= 2.0),
        ("offset", |w| w.chans[0].vertical.offset += 0.01),
        ("AC", |w| w.chans[0].vertical.ac = !w.chans[0].vertical.ac),
        ("GND", |w| w.chans[0].gnd = !w.chans[0].gnd),
        ("50 Ohm", |w| w.chans[0].fifty = true),
        ("band", |w| w.chans[0].vertical.bw_mhz = 20 - w.chans[0].vertical.bw_mhz.min(20)),
        ("probe", |w| w.chans[0].probe *= 10.0),
        ("level", |w| w.trig.level += 0.01),
        ("slope", |w| w.trig.slope = Slope::Either),
        ("trigger coupling", |w| w.trig.filter.coupling = ff::EdgeCoupling::LfReject),
        ("noise rejection", |w| w.trig.filter.noise_reject = !w.trig.filter.noise_reject),
        ("holdoff", |w| w.holdoff += 1e-6),
        ("time base", |w| w.tdiv *= 2.0),
        ("depth", |w| w.depth = w.depth.map(|(rate, depth)| (rate, depth * 10))),
        ("position", |w| w.delay += 1e-6),
        ("AUTO", |w| w.auto = true),
    ];
    let units: [(&str, Retarget); 3] = [
        ("model", |o| o.average_unit.model.push('X')),
        ("hardware code", |o| o.average_unit.hw_code += 1),
        ("FPGA version", |o| o.average_unit.fpga_version ^= 1),
    ];
    for c in QUALIFIED {
        let slope = c.edge.slopes[0];
        let count = *c.counts.start();
        let o = owner_for(c, c.mask);
        assert!(admitted(&o, &shared(want_for(c, c.mask, count, slope))));
        for (what, edit) in edits {
            for i in 0..c.mask.count_ones() as usize {
                let mut w = want_for(c, c.mask, count, slope);
                w.chans.swap(0, i);
                edit(&mut w);
                assert!(!admitted(&o, &shared(w)), "{what} of CH{}", c.source.index() + 1);
            }
        }
        for (what, retarget) in units {
            let mut o = owner_for(c, c.mask);
            retarget(&mut o);
            assert!(!admitted(&o, &shared(want_for(c, c.mask, count, slope))), "{what}");
        }
        let zone = shared(want_for(c, c.mask, count, slope));
        lock(&zone).mho_raw.average_software_trigger = true;
        assert!(!admitted(&o, &zone), "a software trigger");
        let mut w = want_for(c, c.mask, count, slope);
        w.single = false;
        assert!(!admitted(&o, &shared(w)), "RUN");
        for (_, other) in ff::AcquisitionShape::from_mask(c.mask, c.source).unwrap().active() {
            if other != c.source {
                let mut w = want_for(c, c.mask, count, slope);
                w.trig.ch = other.index() + 1;
                assert!(!admitted(&o, &shared(w)), "source CH{}", other.index() + 1);
            }
        }
        for mask in 1..16u32 {
            if mask == c.mask || mask & c.source.mask() == 0 || mask.count_ones() > 2 {
                continue;
            }
            let o = owner_for(c, mask);
            assert!(!admitted(&o, &shared(want_for(c, mask, count, slope))), "mask {mask:#06b}");
        }
    }
}

// Break it catches: a near miss taking the counted path or claiming a count, rather than Single's first readable
// record.
#[test]
fn a_near_miss_keeps_the_first_readable_single() {
    for c in QUALIFIED {
        let count = *c.counts.start();
        let mut o = owner_for(c, c.mask);
        o.average_unit.fpga_version ^= 1;
        let out = shared(want_for(c, c.mask, count, c.edge.slopes[0]));
        let mut b = Board { gate_after: 2, ..board_for(c.mask) };
        b.counted_gate = false;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(b.reads, [read_bytes(&o)]);
        assert_eq!(lock(&out).frame.own_average, Some((count, 0, None)));
        assert!(o.status().contains("contributor count not reported"));
    }
}

// Break it catches: a qualified shot completed after its request changed (STOP, Averages, the edge within or outside
// the cell, a software trigger, Clear, a new Single, the source), or a fresh Single after the cancellation not counted.
#[test]
fn a_qualified_shot_is_cancelled_by_any_change_and_counts_again_on_a_new_single() {
    type Edit = fn(&mut crate::board::Shared, usize);
    let edits: [(&str, Edit); 8] = [
        ("STOP", |g, _| g.hold = true),
        ("Averages", |g, _| {
            let w = g.want.as_mut().unwrap();
            w.processing = ff::Processing::Average(w.processing.average_count().unwrap() * 2);
        }),
        ("level", |g, _| g.want.as_mut().unwrap().trig.level += 0.01),
        ("slope", |g, _| {
            let t = &mut g.want.as_mut().unwrap().trig;
            t.slope = if t.slope == Slope::Rising { Slope::Falling } else { Slope::Rising };
        }),
        ("software trigger", |g, _| g.mho_raw.average_software_trigger = true),
        ("Clear", |g, _| g.want.as_mut().unwrap().average_clear += 1),
        ("new Single", |g, _| g.stamp += 1),
        ("source", |g, other| g.want.as_mut().unwrap().trig.ch = other),
    ];
    for c in QUALIFIED {
        let count = 4.clamp(*c.counts.start(), *c.counts.end());
        let other = (0..4).find(|&i| c.mask & (1 << i) != 0 && i != c.source.index()).map(|i| i + 1);
        for (what, edit) in edits {
            let Some(other) = other.or((what != "source").then_some(0)) else { continue };
            let mut o = owner_for(c, c.mask);
            let out = shared(want_for(c, c.mask, count, c.edge.slopes[0]));
            let mut b = board_for(c.mask);
            let change = out.clone();
            b.after_read = Some(Box::new(move || edit(&mut lock(&change), other)));
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm, "{what}");
            assert_eq!(b.reads.len(), 1, "{what}");
            let g = lock(&out);
            assert!(g.queue.is_empty() && g.mho_raw.average_progress.is_none(), "{what}");
            assert!(g.mho_raw.average_abort.is_some(), "{what}");
            drop(g);
            {
                let mut g = lock(&out);
                g.hold = false;
                g.mho_raw.average_software_trigger = false;
                g.want = Some(want_for(c, c.mask, count, c.edge.slopes[0]));
                g.stamp += 1;
            }
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{what}");
            assert_eq!(b.reads.len(), 1 + count as usize, "{what}");
            assert_eq!(lock(&out).frame.own_average, Some((count, 0, Some(count))), "{what}");
        }
    }
}

// Break it catches: a counted shot whose applied board state left the cell (the FIR or AUTO enabled, the holdoff or
// edge filter, an input's probe or setting) still taken as qualified.
#[test]
fn the_applied_state_must_hold_the_cell() {
    for c in QUALIFIED {
        let mut o = owner_for(c, c.mask);
        let out = shared(want_for(c, c.mask, *c.counts.start(), c.edge.slopes[0]));
        assert_eq!(o.pass(&mut board_for(c.mask), &out, &mut ok).unwrap(), Pass::Published(1));
        let slope = c.edge.slopes[0];
        assert!(c.applied(&o, slope));
        let session = std::mem::replace(&mut o.session, fresh_session());
        let shadow = session.snapshot();
        for (what, scope) in [
            ("FIR enabled", ff::Scope { s1098: shadow.s1098 & !ff::spu::FIR_BYPASS, ..shadow }),
            ("AUTO enabled", ff::Scope { s226c: shadow.s226c | ff::trig::AUTO_ENABLE, ..shadow }),
            ("holdoff", ff::Scope { holdoff: Some(c.edge.holdoff_fs + ff::CLOCK_CYCLE_FS), ..shadow }),
            (
                "edge filter",
                ff::Scope { edge_filter: ff::EdgeFilter { noise_reject: true, ..c.edge.filter }, ..shadow },
            ),
        ] {
            o.session = fixture_session(scope);
            assert!(!c.applied(&o, slope), "{what}");
        }
        o.session = fixture_session(shadow);
        assert!(c.applied(&o, slope));
        for (_, ch) in o.scope().shape.active().collect::<Vec<_>>() {
            *state(&mut o, ch).1 *= 10.0;
            assert!(!c.applied(&o, slope), "CH{} probe", ch.index() + 1);
            *state(&mut o, ch).1 /= 10.0;
            state(&mut o, ch).0.offset_nv += 1_000_000;
            assert!(!c.applied(&o, slope), "CH{} offset", ch.index() + 1);
            state(&mut o, ch).0.offset_nv -= 1_000_000;
            assert!(c.applied(&o, slope));
        }
    }
}

/// The applied setting and probe ratio of `ch` in the owner.
fn state(o: &mut Own, ch: ff::AnalogChannel) -> (&mut ff::Settings, &mut f64) {
    if o.others[ch.index()].is_some() {
        let other = o.others[ch.index()].as_mut().unwrap();
        (&mut other.settings, &mut other.probe)
    } else {
        (&mut o.settings, &mut o.probe)
    }
}

/// The bench fixture of G-ACQ-33 on unit 2, written out independently of the table: MHO984, hardware code 3, FPGA
/// version 0x20260110; CH1+CH4, CH1's real edge at +150 mV, DC trigger coupling, noise rejection off, minimum holdoff;
/// both inputs 1 MOhm DC, full bandwidth, x1, 100 mV/div, -150 mV; 200 us/div, 10k points, centred; both slopes.
fn bench_want(count: u32, slope: Slope) -> Want {
    let mut w = want(false, true);
    let vertical = oos_hal::mho::vertical::Vertical { offset: -0.15, ac: false, bw_mhz: 0 };
    let chan = |ch| Chan { ch, counter_level: None, scale: 0.1, probe: 1.0, vertical, gnd: false, fifty: false };
    w.chans = vec![chan(1), chan(4)];
    w.trig = Trig { ch: 1, level: 0.15, slope, filter: ff::EdgeFilter::default(), pulse: None };
    w.tdiv = 200e-6;
    w.depth = Some((5e6, 10_000));
    w.holdoff = 0.0;
    w.processing = ff::Processing::Average(count);
    w
}

fn bench_owner(fpga_version: u32) -> Own {
    let mut o = owner_for(&QUALIFIED[0], 0b1001);
    o.average_unit = Unit { model: "MHO984".into(), hw_code: 3, fpga_version };
    o
}

// Break it catches: the table moved off the bench fixture in any field (unit, inputs, edge, slopes, horizontal, counts)
// or given a second cell, and the moved table still passing the tests that build their requests from it.
#[test]
fn the_table_is_exactly_the_bench_fixture() {
    let bench = Cell {
        model: "MHO984",
        hw_code: 3,
        fpga_version: 0x2026_0110,
        mask: 0b1001,
        source: ff::AnalogChannel::Ch1,
        input: Input {
            scale_nv: 100_000_000,
            offset_nv: -150_000_000,
            coupling: ff::Coupling::Dc,
            band: ff::Band::Full,
            probe: 1.0,
        },
        edge: Edge {
            level_nv: 150_000_000,
            filter: ff::EdgeFilter { coupling: ff::EdgeCoupling::Dc, noise_reject: false },
            slopes: &[Slope::Rising, Slope::Falling],
            holdoff_fs: 8_000_000,
        },
        horizontal: ff::Horizontal { timebase_fs: 200_000_000_000, depth: 10_000, delay_fs: 0 },
        counts: 2..=65_536,
    };
    assert_eq!(QUALIFIED, [bench]);
    let o = bench_owner(0x2026_0110);
    for slope in [Slope::Rising, Slope::Falling] {
        for k in 1..=16 {
            assert!(admitted(&o, &shared(bench_want(1 << k, slope))), "A = {}, {slope:?}", 1 << k);
        }
        for count in [1, 3, 1 << 17] {
            assert!(!admitted(&o, &shared(bench_want(count, slope))), "A = {count}, {slope:?}");
        }
        for version in [0x2026_0111, 0x2026_0010] {
            assert!(!admitted(&bench_owner(version), &shared(bench_want(2, slope))), "{version:#x}");
        }
        let view = ff::AcquisitionShape::from_mask(0b1001, ff::AnalogChannel::Ch1)
            .unwrap()
            .view(
                &ff::Horizontal { timebase_fs: 200_000_000_000, depth: 10_000, delay_fs: 0 },
                ff::Processing::Average(2),
                ff::RateCells::STANDARD,
            )
            .unwrap();
        assert_eq!((view.rate, view.depth, view.points, view.compression), (5_000_000, 10_000, 10_000, 1));
    }
}

/// The screen at the bench fixture with Average `count`, running and seeded, through the model as the panel sets it.
fn bench_screen(out: &HwShared, count: u32) -> Screen {
    crate::board::mho::test_own_hold(0b1001, 0);
    let mut s = unstepped(out, Kind::Average);
    let m = &mut s.ui.m;
    for (i, c) in m.ch.iter_mut().enumerate() {
        c.on = i == 0 || i == 3;
        if c.on {
            (c.probe, c.offset, c.coupling, c.bw) = (1.0, -0.15, crate::model::Coupling::Dc, crate::model::BW_AUTO);
            c.vscale = VSCALES.iter().position(|&v| (v - 0.1).abs() < 1e-6).unwrap();
        }
    }
    m.set_trigger_wave(WaveId::Ch(0), false);
    (m.trig_level, m.slope, m.trig_coup, m.trig_nrej) =
        (0.15, crate::model::Slope::Rise, crate::model::TrigCoup::Dc, false);
    (m.acq, m.avg_count, m.avg_hw) = (AcqMode::Average, count, true);
    s
}

fn force_pulses(b: &Board) -> usize {
    b.log.iter().filter(|&&(op, reg, v)| op == 'w' && reg == ff::trig::MODE && v & ff::trig::FORCE != 0).count()
}

// Break it catches: FORCE from the panel or `:TFORce` after a completed counted Single starting a counted shot (FORCE
// cleared, A reads, a count claimed) instead of a forced uncounted Single; a FORCE pending at the claim taken as
// counted; a Single pressed afterwards not counted again.
#[test]
fn a_single_force_starts_is_forced_and_uncounted() {
    let count = 2;
    for panel in [false, true] {
        let out: HwShared = Default::default();
        let mut s = bench_screen(&out, count);
        s.edit(":SINGLE");
        let mut o = bench_owner(0x2026_0110);
        let mut b = board_for(0b1001);
        assert!(admitted(&o, &out), "the screen asks for the bench cell");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        s.ui.step(0.02);
        assert_eq!((s.ui.counts.records, s.ui.m.run, b.reads.len()), (1, RunState::Stop, count as usize));
        assert_eq!(lock(&out).frame.own_average.unwrap().2, Some(count));
        if panel {
            s.ui.key(crate::ui::key::FORCE);
            s.ui.step(0.02);
        } else {
            s.edit(":TFORCE");
        }
        assert_eq!(s.ui.m.run, RunState::Run, "panel={panel}: FORCE in STOP starts a Single");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "panel={panel}");
        assert_eq!(b.reads.len(), count as usize + 1, "panel={panel}: one forced record");
        assert_eq!(force_pulses(&b), 1, "panel={panel}: the FORCE is pulsed");
        assert_eq!(lock(&out).frame.own_average.unwrap().2, None, "panel={panel}: no count claimed");
        s.ui.step(0.02);
        assert_eq!((s.ui.counts.records, s.ui.m.run), (2, RunState::Stop), "panel={panel}");
        s.edit(":SINGLE");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "panel={panel}");
        assert_eq!(b.reads.len(), 2 * count as usize + 1, "panel={panel}: counted again");
        assert_eq!(lock(&out).frame.own_average.unwrap().2, Some(count), "panel={panel}");
        assert_eq!(force_pulses(&b), 1, "panel={panel}");
        s.ui.step(0.02);
        assert_eq!((s.ui.counts.records, s.ui.m.run), (3, RunState::Stop), "panel={panel}");
    }
}

// Break it catches: the Single sweep of a stopped screen still waiting for its first record (the mask stopping on
// fail, `:TRIG:SWE SING`) counted and its record refused by the screen, instead of the ordinary first record; a real
// Single afterwards not counted.
#[test]
fn a_stopped_single_sweep_takes_the_ordinary_first_record() {
    let count = 2;
    let out: HwShared = Default::default();
    let mut s = bench_screen(&out, count);
    s.edit(":MASK:ENABLE ON;:MASK:OPER STOP;:TRIG:SWE SING");
    assert_eq!((s.ui.m.trig_mode, s.ui.m.run, s.ui.counts.records), (TrigMode::Single, RunState::Stop, 0));
    let mut o = bench_owner(0x2026_0110);
    let mut b = Board { counted_gate: false, ..board_for(0b1001) };
    let w = lock(&out).want.clone().unwrap();
    assert!(w.single && !w.single_armed, "a Single sweep the screen did not arm");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    assert_eq!(b.reads.len(), 1);
    assert_eq!(lock(&out).frame.own_average.unwrap().2, None);
    s.ui.step(0.02);
    assert_eq!(s.ui.counts.records, 1, "the screen takes its first record");
    s.edit(":MASK:ENABLE OFF;:SINGLE");
    b.counted_gate = true;
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    assert_eq!(b.reads.len(), 1 + count as usize);
    assert_eq!(lock(&out).frame.own_average.unwrap().2, Some(count));
    s.ui.step(0.02);
    assert_eq!((s.ui.counts.records, s.ui.m.run), (2, RunState::Stop));
}
