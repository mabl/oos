// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The screen's horizontal position at the edge of the record: the binary32 seconds the screen's hold and the seed
//! give read back, as the request takes them, within the record (G-ACQ-71).

use super::*;
use crate::board::mho::{
    own_shape, own_target_within, screen_delay, screen_position, test_own_seeded, whole_samples, Mho, OffsetLimits,
};
use crate::board::Board as _;
use crate::model::{mdepths, tscales, AcqMode};

const POSITION_HOLD: &str = "the horizontal position (the trigger point inside the record)";
const MODES: [AcqMode; 4] = [AcqMode::Normal, AcqMode::Peak, AcqMode::Average, AcqMode::HiRes];

/// Every started layout with each of its inputs as the source.
fn shapes() -> impl Iterator<Item = (u32, usize, ff::AcquisitionShape)> {
    (1u32..=15).flat_map(|mask| {
        (0..4).filter(move |c| mask & (1 << c) != 0).map(move |source| (mask, source, own_shape(mask, source)))
    })
}

/// The screen's holds at the standard memory limits, the 1 GSa/s cells not prepared.
fn hold(m: &mut Model, shape: ff::AcquisitionShape) -> Vec<&'static str> {
    let limits: [Option<&OffsetLimits>; 4] = [None; 4];
    own_target_within(m, limits, None, shape, false, shape.depth_ceiling(&oos_hal::model::Limits::standard()))
}

/// The view `m`'s time base and depth give `shape` where the screen covers them without a hold (None otherwise).
fn covered_view(m: &Model, shape: ff::AcquisitionShape) -> Option<ff::View> {
    let timebase_fs = ff::timebase_key(tscales()[m.tscale] as f64)?;
    let depth = if m.mdepth == 0 { ff::AUTO_DEPTH } else { mdepths()[m.mdepth].1 as u32 };
    let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
    let v = shape.view(&h, ff::Processing::Normal, ff::RateCells::STANDARD).ok()?;
    (v.rate <= ff::RATE_MAX).then_some(v)
}

/// The position the owner takes from the screen's request for `m` (`effective`, `requested_horizontal`), for every
/// started input, checked to be the one `screen_position` gives.
fn requested_position(m: &Model, shape: ff::AcquisitionShape, dt: i64) -> i64 {
    let w = Mho.want(m);
    let a = effective(shape, &w, 0, false).expect("a request of the started inputs");
    let mut wanted: Vec<Wanted> = a.others.iter().flatten().copied().collect();
    wanted.push(a.vertical.expect("the source's request"));
    let p = screen_position(m.delay, dt);
    for w in wanted {
        let h = requested_horizontal(a.shape, &w, cells_of(crate::board::mho::stray_ready(), &w));
        assert_eq!(h.map(|h| h.delay_fs), Ok(p), "{:#06b} {} s", shape.mask(), m.delay);
    }
    p
}

/// The binary32 next to `x` away from 0.
fn outward(x: f32) -> f32 {
    if x > 0.0 {
        x.next_up()
    } else {
        x.next_down()
    }
}

// Break it catches: a position held to the record's limit as the binary32 nearest it although that reads back a
// sample beyond it (20 ms/div, 100M: 100000.002 us against ±99999.998 us), the owner then refusing the request; a
// held position short of the nearest one that reads back within the record; a position within the record moved; a
// held position that the next look moves again; one sign, one layout or one depth only.
#[test]
fn a_position_beyond_the_record_is_held_to_the_nearest_that_reads_back_within_it() {
    test_own_seeded();
    let ts = tscales();
    let mut cells = 0;
    let mut outward_rounding = 0;
    for (mask, source, shape) in shapes() {
        for tscale in 0..ts.len() {
            for (mdepth, acq) in (0..mdepths().len()).flat_map(|d| MODES.map(|a| (d, a))) {
                let mut m = Model { trig_src: source, tscale, mdepth, acq, ..Model::default() };
                hold(&mut m, shape);
                if (m.tscale, m.mdepth, m.acq) != (tscale, mdepth, acq) {
                    continue;
                }
                let Some(v) = covered_view(&m, shape) else { continue };
                let (dt, limit) = (v.dt, v.delay_limit());
                cells += 1;
                let edge = limit as f64 / 1e15;
                let nearest = edge as f32;
                outward_rounding += usize::from(screen_position(nearest, dt) > limit);
                let mut delays = vec![0.2f32, 1.0, edge as f32, nearest.next_up(), nearest.next_down()];
                delays.extend(
                    [(limit + dt) as f64, (limit + dt / 2) as f64, (limit - dt) as f64].map(|fs| (fs / 1e15) as f32),
                );
                for delay in delays.iter().flat_map(|&d| [d, -d]) {
                    let mut m = Model { delay, ..m.clone() };
                    let what = format!(
                        "{mask:#06b} CH{} {} s/div {} {acq:?} {delay} s",
                        source + 1,
                        ts[tscale],
                        mdepths()[mdepth].0
                    );
                    let within = screen_position(delay, dt).abs() <= limit;
                    let held = hold(&mut m, shape);
                    let p = screen_position(m.delay, dt);
                    assert!(p.abs() <= limit, "{what}: {p} fs against ±{limit}");
                    if within {
                        assert!(
                            held.is_empty() && m.delay.to_bits() == delay.to_bits(),
                            "{what}: {held:?} {}",
                            m.delay
                        );
                    } else {
                        assert_eq!(held, [POSITION_HOLD], "{what}");
                        assert_eq!(p.signum(), delay.signum() as i64, "{what}");
                        let beyond = screen_position(outward(m.delay), dt).abs() > limit;
                        assert!(p.abs() == limit || beyond, "{what}: {p} fs, a nearer binary32 reads back within");
                    }
                    let settled = m.clone();
                    assert!(hold(&mut m, shape).is_empty(), "{what}: settled");
                    assert_eq!(m.delay.to_bits(), settled.delay.to_bits(), "{what}: idempotent");
                    assert_eq!(requested_position(&m, shape, dt), p, "{what}");
                }
            }
        }
    }
    assert!(cells > 100, "{cells} cells");
    assert!(outward_rounding > 0, "the sweep reaches a limit whose nearest binary32 reads back beyond it");
}

// Break it catches: the review's case (CH1 alone, 20 ms/div, 100M, `:TIMebase:OFFSet 0.2`) held to 0.1 s (100000.002
// us read back) and refused by the owner, or held short of the deepest position that reads back.
#[test]
fn twenty_ms_per_division_at_100m_holds_the_position_to_one_the_owner_takes() {
    test_own_seeded();
    let shape = own_shape(1, 0);
    let ts = tscales();
    let tscale = ts.iter().position(|&t| t == 20e-3).unwrap();
    let mdepth = mdepths().iter().position(|d| d.1 == 100_000_000).unwrap();
    for delay in [0.2f32, -0.2] {
        let mut m = Model { trig_src: 0, tscale, mdepth, delay, ..Model::default() };
        let held = hold(&mut m, shape);
        assert_eq!(held, [POSITION_HOLD]);
        let v = covered_view(&m, shape).unwrap();
        assert_eq!((v.dt, v.delay_limit()), (2_000_000, 99_999_998_000_000));
        assert!(
            screen_position(((v.delay_limit() as f64 / 1e15) as f32).copysign(delay), v.dt).abs() > v.delay_limit()
        );
        let p = requested_position(&m, shape, v.dt);
        assert!(p.abs() <= v.delay_limit() && p.signum() == delay.signum() as i64, "{p}");
        assert!(screen_position(outward(m.delay), v.dt).abs() > v.delay_limit(), "{p}: the nearest within");
        assert!(hold(&mut m, shape).is_empty());
    }
}

// Break it catches: the seed setting the start's position as the binary32 nearest it where that reads back as
// another sample (a new request, or a hold, at the first look), the edge of the record in particular; a position the
// binary32 cannot reach seeded outside the record. The start and the hand-over refuse a position other than 0, so the
// starts here with one are synthetic: they cover `set_horizontal`, not a start that happens.
#[test]
fn the_seed_gives_the_starts_position_as_the_request_reads_it() {
    test_own_seeded();
    let ts = tscales();
    let mut unreachable = 0;
    for (mask, source, shape) in shapes() {
        for tscale in 0..ts.len() {
            for mdepth in 0..mdepths().len() {
                let mut m = Model { trig_src: source, tscale, mdepth, ..Model::default() };
                hold(&mut m, shape);
                if (m.tscale, m.mdepth) != (tscale, mdepth) {
                    continue;
                }
                let Some(v) = covered_view(&m, shape) else { continue };
                let (dt, limit) = (v.dt, v.delay_limit());
                for delay_fs in
                    [limit, limit - dt, limit - 2 * dt, limit - 3 * dt, dt, 0].into_iter().flat_map(|d| [d, -d])
                {
                    let horizontal = ff::Horizontal { delay_fs, ..v.h };
                    let start = Mutex::new(Some(Start {
                        channel: ff::SingleChannel::from_index(source).unwrap(),
                        mask,
                        scale_nv: ff::SCALE_NV,
                        offset_nv: 0,
                        level_nv: 0,
                        horizontal,
                    }));
                    let mut m = Model::default();
                    assert!(seed(&start, &mut m));
                    let what = format!(
                        "{mask:#06b} CH{} {} s/div {} {delay_fs} fs",
                        source + 1,
                        ts[tscale],
                        mdepths()[mdepth].0
                    );
                    assert_eq!((m.tscale, m.mdepth), (tscale, mdepth), "{what}");
                    let p = screen_position(m.delay, dt);
                    assert!(p.abs() <= limit, "{what}: {p}");
                    if p != delay_fs {
                        unreachable += 1;
                        let (below, above) =
                            if p < delay_fs { (m.delay, m.delay.next_up()) } else { (m.delay.next_down(), m.delay) };
                        let (lo, hi) = (screen_position(below, dt), screen_position(above, dt));
                        assert!(lo < delay_fs && delay_fs < hi, "{what}: {p}, a binary32 reads back as it");
                    }
                    assert!(hold(&mut m, shape).is_empty(), "{what}: held at the first look");
                    assert_eq!(requested_position(&m, shape, dt), p, "{what}");
                }
            }
        }
    }
    assert!(unreachable > 0, "the sweep reaches a position no binary32 reads back as");
}

// Break it catches: `screen_delay` leaving the record, missing an exact binary32, rounding outward, or treating the
// signs differently.
#[test]
fn screen_delay_is_the_nearest_binary32_within_the_record() {
    let (dt, limit) = (2_000_000, 99_999_998_000_000);
    for delay_fs in [i64::MAX, 200_000_000_000_000, limit + 1, limit, limit - dt, 4_000_000_000, 1, 0] {
        for s in [1, -1] {
            let x = screen_delay(s * delay_fs, dt, limit);
            let p = screen_position(x, dt);
            let target = whole_samples(s * delay_fs, dt).clamp(-limit, limit);
            assert!(p.abs() <= limit, "{delay_fs}: {p}");
            let reach = |y: f32| (screen_position(y, dt) - target).unsigned_abs();
            let within = |y: f32| screen_position(y, dt).abs() <= limit;
            for y in [x.next_up(), x.next_down()].into_iter().filter(|&y| within(y)) {
                assert!(reach(x) <= reach(y), "{delay_fs}: {y} reads back nearer than {x}");
            }
            assert_eq!(screen_delay(-s * delay_fs, dt, limit), -x, "{delay_fs} symmetric");
        }
    }
    // 99999.990 us: no binary32 reads back as it; 99999.986 us and 99999.994 us are as near, the centre's side taken
    for s in [1, -1] {
        let x = screen_delay(s * 99_999_990_000_000, dt, limit);
        assert_eq!(screen_position(x, dt), s * 99_999_986_000_000);
        assert_eq!(screen_position(outward(x), dt), s * 99_999_994_000_000);
    }
    assert_eq!(screen_position(screen_delay(-4_000_000_000, 2_000_000, 9_998_000_000), 2_000_000), -4_000_000_000);
    assert_eq!(screen_delay(5, 0, 0), 0.0);
}

// Break it catches: `:TIMebase:OFFSet?` of a position held at the edge of a deep record answered in 7 digits that read
// back as another sample (9.999999E-02 is 99999.986 us, not the held 99999.994 us), so writing the answer back moves
// the request and cancels a pending Single and its `*OPC?`; either sign; a reply that reads back changed.
#[test]
fn the_offset_reply_of_a_held_position_written_back_keeps_the_single_and_its_receipt() {
    use super::effective::{opc, single_at};
    use super::requests::{owner, Kind};
    use crate::ui::OperationState::{Cancelled, Pending};
    for (delay, reply, seven) in [(0.2f32, "9.9999994E-02", "9.999999E-02"), (-0.2, "-9.9999994E-02", "-9.999999E-02")]
    {
        for (line, same) in [(reply, true), (seven, false)] {
            let case = format!("{delay} {line}");
            let out: HwShared = Default::default();
            let s = single_at(&out, 20e-3, 100_000_000, delay);
            let mut guard = s.borrow_mut();
            let screen = &mut *guard;
            let held = screen.ui.m.delay;
            assert_eq!(screen_position(held, 2_000_000), 99_999_994_000_000 * delay.signum() as i64, "{case}");
            let answer = screen.scpi.exec_line(&mut screen.ui, &screen.cv, ":TIM:OFFS?");
            assert_eq!(String::from_utf8_lossy(&answer).trim(), reply, "{case}");
            let o = owner(Kind::Edge);
            assert!(asked(&out, o.scope(), o.primary).is_some_and(|a| a.single), "{case}");
            let _fence = opc(screen, "*OPC?");
            let (receipt, stamp, revision) =
                (screen.ui.scpi_operations(), screen.ui.m.hw_stamp, lock(&out).mho_raw.revision);
            screen.edit(&format!(":TIM:OFFS {line}"));
            let now = (screen.ui.m.hw_stamp, lock(&out).mho_raw.revision);
            if same {
                assert_eq!(screen.ui.m.delay.to_bits(), held.to_bits(), "{case}");
                assert_eq!(now, (stamp, revision), "{case}");
                assert_eq!(receipt.state(&screen.ui), Pending, "{case}");
            } else {
                assert_eq!(screen_position(screen.ui.m.delay, 2_000_000), 99_999_986_000_000 * delay.signum() as i64);
                assert!(now.1 > revision, "{case}: the request moved");
                assert_eq!(receipt.state(&screen.ui), Cancelled, "{case}");
            }
        }
    }
}

/// The screen running on the inputs of `mask`, triggered by `source`, at 20 ms/div and 100M, its request published by
/// one step.
fn running_at_100m(out: &HwShared, mask: u32, source: usize) -> super::requests::Screen {
    crate::board::mho::test_own_hold(mask, source);
    let mut s = super::requests::unstepped(out, super::requests::Kind::Edge);
    let m = &mut s.ui.m;
    for (c, k) in m.ch.iter_mut().enumerate() {
        k.on = mask & (1 << c) != 0;
    }
    m.set_trigger_wave(crate::model::WaveId::Ch(source), false);
    m.tscale = tscales().iter().position(|&t| t == 20e-3).unwrap();
    m.mdepth = mdepths().iter().position(|d| d.1 == 100_000_000).unwrap();
    s.ui.step(0.02);
    assert_eq!(s.ui.m.run, crate::model::RunState::Run);
    s
}

// Break it catches (G-ACQ-73): `:TIMebase:OFFSet?` while running, after a position beyond the record (20 ms/div,
// 100M, ±0.2 s), in its line or the next, answered as written until the screen's next step (2.000000E-01) instead of
// the held position the step applies and the record starts at: 9.9999994E-02 on one input, on a group the edge of the
// record its depth ceiling leaves (the depth held first, the position within that record); the setting left as
// written for the step; the query moving the request or the position; one layout, source or sign only.
#[test]
fn the_offset_reply_before_the_step_states_the_held_position() {
    let mut elsewhere = 0;
    for (mask, source, shape) in shapes() {
        let s0 = running_at_100m(&Default::default(), mask, source);
        // the record the screen's holds leave at 20 ms/div and 100M, the position aside, and the edge of it
        let mut record = Model { delay: 0.0, ..s0.ui.m.clone() };
        hold(&mut record, shape);
        let v = covered_view(&record, shape).expect("a record the screen covers");
        for delay in ["0.2", "-0.2"] {
            let delay_fs = (delay.parse::<f64>().unwrap() * 1e15) as i64;
            let reply = crate::words::e_exact(screen_delay(delay_fs, v.dt, v.delay_limit()));
            if mask.count_ones() == 1 {
                assert_eq!(reply.trim_start_matches('-'), "9.9999994E-02", "{mask:#06b}: one input alone");
            }
            elsewhere += usize::from(reply.trim_start_matches('-') != "9.9999994E-02");
            for same_line in [true, false] {
                let case = format!("{mask:#06b} CH{} {delay} same_line={same_line}", source + 1);
                let out: HwShared = Default::default();
                let mut s = running_at_100m(&out, mask, source);
                let set = format!(":TIM:MAIN:OFFS {delay}");
                let answer = if same_line {
                    s.scpi.exec_line(&mut s.ui, &s.cv, &format!("{set};:TIM:MAIN:OFFS?"))
                } else {
                    s.scpi_line(&set);
                    s.scpi.exec_line(&mut s.ui, &s.cv, ":TIM:MAIN:OFFS?")
                };
                assert_eq!(String::from_utf8_lossy(&answer).trim(), reply, "{case}: before the step");
                let held = s.ui.m.delay;
                assert_eq!(crate::words::e_exact(held), reply, "{case}: held at the command");
                let published = (s.ui.m.hw_stamp, lock(&out).mho_raw.revision);
                s.scpi.exec_line(&mut s.ui, &s.cv, ":TIM:MAIN:OFFS?");
                assert_eq!((s.ui.m.hw_stamp, lock(&out).mho_raw.revision), published, "{case}: published at the step");
                assert_eq!(s.ui.m.delay.to_bits(), held.to_bits(), "{case}: the query holds nothing");
                s.ui.step(0.02);
                assert_eq!(crate::words::e_exact(s.ui.m.delay), reply, "{case}: the step holds it so");
                let answer = s.scpi.exec_line(&mut s.ui, &s.cv, ":TIM:MAIN:OFFS?");
                assert_eq!(String::from_utf8_lossy(&answer).trim(), reply, "{case}: after the step");
            }
        }
    }
    assert!(elsewhere > 0, "a group whose depth ceiling puts the edge elsewhere");
}

// Break it catches (G-ACQ-73): a pending Single at the held edge (20 ms/div, 100M, CH4 alone), the position written
// beyond the record and its reply written back before the screen's step, the Single cancelled or moved although the
// request the step then holds is the one it was taken for, or kept although it is not; the outcome differing from the
// reply taken after the step and written back. The written 0.2 s is no change of the effective request (the holds put
// it back to the Single's position), so the Single and its receipt stay in both orders; a position within the record
// (0.05 s) is a change in both orders, which cancels the receipt and moves the stamp and the request's revision.
#[test]
fn a_reply_written_back_before_the_step_keeps_the_single_as_after_it() {
    use super::effective::{opc, single_at};
    use super::requests::{owner, Kind};
    use crate::ui::OperationState::{Cancelled, Complete, Pending};
    for (written, kept) in [("0.2", true), ("-0.2", true), ("0.05", false)] {
        let mut outcomes = Vec::new();
        for before_step in [true, false] {
            let case = format!("{written} before_step={before_step}");
            let out: HwShared = Default::default();
            let start = if written.starts_with('-') { -0.2 } else { 0.2 };
            let s = single_at(&out, 20e-3, 100_000_000, start);
            let mut guard = s.borrow_mut();
            let screen = &mut *guard;
            let held = screen.ui.m.delay;
            // the owner's first look: the generation the Single waits in
            let mut o = owner(Kind::Edge);
            assert!(asked(&out, o.scope(), o.primary).is_some_and(|a| a.single), "{case}");
            let _fence = opc(screen, "*OPC?");
            let (receipt, stamp, revision) =
                (screen.ui.scpi_operations(), screen.ui.m.hw_stamp, lock(&out).mho_raw.revision);
            let set = format!(":TIM:OFFS {written}");
            let reply = if before_step {
                let reply = screen.scpi.exec_line(&mut screen.ui, &screen.cv, &format!("{set};:TIM:OFFS?"));
                let reply = String::from_utf8(reply).unwrap().trim().to_owned();
                screen.scpi_line(&format!(":TIM:OFFS {reply}"));
                screen.ui.step(0.02);
                reply
            } else {
                screen.edit(&set);
                let reply = screen.scpi.exec_line(&mut screen.ui, &screen.cv, ":TIM:OFFS?");
                let reply = String::from_utf8(reply).unwrap().trim().to_owned();
                screen.edit(&format!(":TIM:OFFS {reply}"));
                reply
            };
            let moved = (screen.ui.m.hw_stamp != stamp, lock(&out).mho_raw.revision > revision);
            let state = receipt.state(&screen.ui);
            if kept {
                assert_eq!(screen.ui.m.delay.to_bits(), held.to_bits(), "{case}: {reply}");
                assert_eq!((moved, state), ((false, false), Pending), "{case}: the Single and its receipt");
            } else {
                assert_eq!(reply, "5.000000E-02", "{case}");
                assert_eq!((moved, state), ((true, true), Cancelled), "{case}: a new request");
            }
            outcomes.push((reply, screen.ui.m.delay.to_bits(), moved, state));
            if kept {
                let mut b = Board { ready: 1, ..Default::default() };
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
                screen.ui.step(0.02);
                assert_eq!(receipt.state(&screen.ui), Complete, "{case}: the capture it waited for");
            }
        }
        assert_eq!(outcomes[0], outcomes[1], "{written}: before the step as after it");
    }
}

// Break it catches: the reply of a binary32 that 7 digits read back as given more digits, or one they do not read
// back as left at 7.
#[test]
fn the_offset_reply_has_more_digits_only_where_seven_do_not_read_back() {
    use crate::scpi::{e, num};
    for v in [2e-4f32, -4e-6, 0.0, 1e-3, 0.1, -0.1, 9.998e-6] {
        assert_eq!(crate::words::e_exact(v), e(v as f64), "{v}");
    }
    for (v, reply) in [(0.099_999_994f32, "9.9999994E-02"), (-0.099_999_994, "-9.9999994E-02")] {
        assert_ne!(num(&e(v as f64)), Some(v));
        assert_eq!(crate::words::e_exact(v), reply);
    }
    let mut bits = 0x3000_0000u32;
    while bits < 0x4100_0000 {
        for v in [f32::from_bits(bits), -f32::from_bits(bits)] {
            let reply = crate::words::e_exact(v);
            assert_eq!(num(&reply), Some(v), "{v} {reply}");
            assert!(reply.len() <= e(v as f64).len() + 2, "{v} {reply}");
        }
        bits += 0x0001_0101;
    }
}
