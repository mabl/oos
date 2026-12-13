// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The owner's record ceiling: the unit's memory limit for the layout's wire lanes (`DepthCeiling`), taken with the
//! hand-over, against every request the screen publishes.

use super::*;

/// `own()` on a unit whose memory limit is `points` per channel for every layout.
fn owner_within(points: u64) -> Own {
    let mut o = own();
    o.unit_limits.max_mem = [points; 3];
    o
}

// Break it catches: the owner applying a record above the unit's memory limit (an explicit depth, Auto's prepared
// record, in a Single too), refusing a depth within it or Auto where its record fits, a limit between two depths
// rounded up.
#[test]
fn the_owner_refuses_a_record_above_the_units_memory_limit() {
    let mut o = owner_within(999_999);
    let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
    for (depth, why) in [
        (Some(1_000_000), "the record of 1M points per channel is above this unit's memory limit of 999999"),
        (None, "the record of 1M points per channel is above this unit's memory limit of 999999"),
    ] {
        for single in [false, true] {
            let mut w = want_h(200e-6, depth, 0.0);
            (w.auto, w.single) = (!single, single);
            let out = shared(w);
            let n = b.log.len();
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{depth:?} {single}");
            assert!(lock(&out).status.contains(why), "{}", lock(&out).status);
            assert_eq!(o.view.h, ff::FIRST_HORIZONTAL);
            assert!(!b.log[n..].iter().any(|x| x.0 == 'w' && x.1 == 0x10e4), "no record configured");
            o.refused = None;
        }
    }
    // within it: an explicit depth below it, and Auto where its prepared record (500k at 1 ms/div) fits
    for (tdiv, depth, points) in [(200e-6, Some(100_000), 100_000), (1e-3, None, 500_000)] {
        let out = shared(want_h(tdiv, depth, 0.0));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        assert_eq!(o.view.depth, points);
    }
}

// Break it catches: the standard limits refusing a depth the lanes cover, or the pair judged by the one-lane limit.
#[test]
fn the_standard_limits_and_the_pairs_lanes_keep_every_covered_depth() {
    let mut o = own();
    let mut b = Board { gate_after: 0, ready: 1, ..Default::default() };
    let out = shared(want_h(2e-3, Some(10_000_000), 0.0));
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    assert_eq!(o.view.depth, 10_000_000);
    let mut o = owner_within(100_000_000);
    o.unit_limits.max_mem[1] = 1000;
    use_pair(&mut o);
    let w = Wanted { timebase_fs: Some(ff::TIMEBASE_FS), depth: Some(ff::DEPTH), ..wanted(0, 0) };
    assert!(o.target(&w).unwrap_err().contains("10k points per channel is above"));
    let w = Wanted { depth: Some(1000), ..w };
    assert_eq!(o.target(&w).map(|t| t.2.depth), Ok(1000));
}

/// A Single on CH4 alone at 200 us/div and `depth` (`single_at`, the screen's holds on) with `memory` as the memory
/// limit of the screen and the owner, an `*OPC?` taken, `line` given `when`: with `same` its stamp, generation and
/// receipt are kept, the capture completes it and the screen holds 200 us/div and `held` points; else the old
/// receipt is cancelled and a new Single completes with the next capture.
pub(super) fn single_edit(memory: Option<u64>, depth: u64, line: &'static str, same: bool, held: u64) {
    use super::effective::{answer, opc, pass_with_edit, single_at, When};
    use super::requests::{owner, Kind};
    use crate::model::{mdepths, tscales, RunState};
    use crate::ui::OperationState::{Cancelled, Complete};
    for when in [When::Waiting, When::InRead, When::Queued] {
        let case = format!("{memory:?} {line} {when:?}");
        crate::board::mho::test_own_memory(memory.map(|points| [points; 3]));
        let out: HwShared = Default::default();
        let s = single_at(&out, 200e-6, depth, 0.0);
        let mut o = owner(Kind::Edge);
        o.unit_limits.max_mem = memory.map_or(o.unit_limits.max_mem, |points| [points; 3]);
        assert!(asked(&out, o.scope(), o.primary).is_some_and(|a| a.single), "{case}");
        let (mut fence, receipt, stamp, revision) = {
            let mut screen = s.borrow_mut();
            let fence = opc(&mut screen, "*OPC?");
            (fence, screen.ui.scpi_operations(), screen.ui.m.hw_stamp, lock(&out).mho_raw.revision)
        };
        let pass = pass_with_edit(&s, &mut o, &out, line, when);
        let mut screen = s.borrow_mut();
        if same {
            assert_eq!(pass, Pass::Published(1), "{case}");
            assert_eq!((screen.ui.m.hw_stamp, lock(&out).mho_raw.revision), (stamp, revision), "{case}");
            let m = &screen.ui.m;
            assert_eq!((tscales()[m.tscale], mdepths()[m.mdepth].1), (200e-6, held), "{case}: held, time base kept");
            screen.ui.step(0.02);
            assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop), "{case}");
            assert_eq!(receipt.state(&screen.ui), Complete, "{case}");
            assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b"1"[..]), "{case}");
            continue;
        }
        assert_eq!(pass, if matches!(when, When::Queued) { Pass::Published(1) } else { Pass::Rearm }, "{case}");
        assert!(lock(&out).mho_raw.revision > revision, "{case}");
        assert_eq!(receipt.state(&screen.ui), Cancelled, "{case}");
        assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b""[..]), "{case}");
        let renewed = screen.ui.scpi_operations();
        drop(screen);
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop), "{case}");
        assert_eq!(renewed.state(&screen.ui), Complete, "{case}");
    }
}

// Break it catches: a depth edit that the memory limit resolves to the depth the waiting Single already has (an
// explicit 1M or Auto above a 1k limit) taken as a new Single: its stamp and generation advanced, its `*OPC?`
// cancelled, the capture waiting, read or queued for it left out, the time base moved; or the same edit at the
// standard limits, a real change, kept.
#[test]
fn a_depth_edit_the_limit_resolves_to_the_same_depth_keeps_the_single() {
    for (memory, line, same) in [
        (Some(1000), ":ACQ:MDEP 1M", true),
        (Some(1000), ":ACQ:MDEP AUTO", true),
        (Some(1000), ":TIM:SCAL 1e-3", false),
        (None, ":ACQ:MDEP 1M", false),
        (None, ":ACQ:MDEP AUTO", false),
    ] {
        single_edit(memory, 1000, line, same, 1000);
    }
}

// Break it catches: a counted Average Single the owner claimed cancelled by a depth edit the memory limit resolves to
// its own depth, or kept across the same edit at the standard limits.
#[test]
fn a_claimed_counted_single_survives_a_depth_edit_the_limit_resolves() {
    use super::requests::{owner, screen, Kind};
    use crate::model::RunState;
    use crate::ui::OperationState::{Cancelled, Complete};
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    for (memory, same) in [(Some(10_000), true), (None, false)] {
        crate::board::mho::test_own_memory(memory.map(|points| [points; 3]));
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Counted, true);
        let mut o = owner(Kind::Counted);
        o.unit_limits.max_mem = memory.map_or(o.unit_limits.max_mem, |points| [points; 3]);
        let receipt = s.borrow().ui.scpi_operations();
        let edit = s.clone();
        let mut b = Board {
            ready: 1,
            counted_gate: true,
            after_read: Some(Box::new(move || edit.borrow_mut().edit(":ACQ:MDEP 1M"))),
            ..Default::default()
        };
        let pass = o.pass(&mut b, &out, &mut ok).unwrap();
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        if same {
            assert_eq!(pass, Pass::Published(1), "{memory:?}");
            assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop), "{memory:?}");
            assert_eq!(receipt.state(&screen.ui), Complete, "{memory:?}");
        } else {
            assert_eq!(pass, Pass::Rearm, "{memory:?}");
            assert_eq!((screen.ui.counts.records, screen.ui.m.run), (0, RunState::Stop), "{memory:?}: cancelled");
            assert_eq!(receipt.state(&screen.ui), Cancelled, "{memory:?}");
        }
    }
}
