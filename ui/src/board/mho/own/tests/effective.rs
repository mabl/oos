// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A settings edit of a running Single against the owner's effective request: the screen and the owner on one thread
//! (`requests`), the edit given from the remote session while the capture waits, is read or is queued, with a
//! `*OPC?` taken before it.

use super::requests::{owner, screen, unstepped, Kind, Screen};
use super::*;
use crate::model::{mdepths, tscales, RunState};
use crate::scpi::Program;
use crate::ui::OperationState::{Cancelled, Complete, Pending};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug)]
pub(super) enum When {
    /// while the capture waits for its trigger
    Waiting,
    /// during the read of its frame
    InRead,
    /// after its frame was published, before the screen took it
    Queued,
}

/// The own path on CH4 alone with 1 GSa/s prepared (`test_own_hold`), at `tdiv` and `depth` points with the position
/// `delay`, then Single from the remote session.
pub(super) fn single_at(out: &HwShared, tdiv: f32, depth: u64, delay: f32) -> Rc<RefCell<Screen>> {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let mut s = unstepped(out, Kind::Edge);
    let m = &mut s.ui.m;
    m.tscale = tscales().iter().position(|&t| t == tdiv).unwrap();
    m.mdepth = mdepths().iter().position(|d| d.1 == depth).unwrap();
    m.delay = delay;
    s.ui.step(0.02);
    s.edit(":SINGLE");
    Rc::new(RefCell::new(s))
}

/// `line`, ending in `*OPC?`, from the remote session, waiting.
pub(super) fn opc(s: &mut Screen, line: &str) -> Program {
    let mut p = Program::new(line);
    assert!(s.scpi.poll_program(&mut s.ui, &s.cv, &mut p).is_none(), "the fence waits");
    p
}

/// The `*OPC?`'s answer now: none while it waits, `1`, or an empty answer with -410.
pub(super) fn answer(s: &mut Screen, p: &mut Program) -> Option<Vec<u8>> {
    let a = s.scpi.poll_program(&mut s.ui, &s.cv, p);
    if a.as_deref() == Some(b"") {
        assert!(s.scpi.exec_line(&mut s.ui, &s.cv, ":SYST:ERR?").starts_with(b"-410,"));
    }
    a
}

/// One pass of the owner with `line` given and stepped `when`.
pub(super) fn pass_with_edit(
    s: &Rc<RefCell<Screen>>,
    o: &mut Own,
    out: &HwShared,
    line: &'static str,
    when: When,
) -> Pass {
    let edit = {
        let s = s.clone();
        move || s.borrow_mut().edit(line)
    };
    let mut b = Board { ready: 1, gate_after: 2, ..Default::default() };
    match when {
        When::Waiting => {
            let mut looks = 0;
            let mut edit = Some(edit);
            let mut watch = || {
                looks += 1;
                if looks == 3 {
                    edit.take().unwrap()();
                }
                Ok(())
            };
            o.pass(&mut b, out, &mut watch).unwrap()
        }
        When::InRead => {
            b.after_read = Some(Box::new(edit));
            o.pass(&mut b, out, &mut ok).unwrap()
        }
        When::Queued => {
            let pass = o.pass(&mut b, out, &mut ok).unwrap();
            assert_eq!(lock(out).queue.len(), 1);
            edit();
            pass
        }
    }
}

// Break it catches: a remote edit that leaves the owner's effective request of a waiting Single as it is (a position
// within the same sample, a band request the 1 GSa/s hold resolves to the same band) taken as a new Single: its stamp
// and generation advanced, its `*OPC?` cancelled, the capture waiting, read or queued for it left out; or a real change
// (the next sample, another position at 1 GSa/s) keeping the old capture and receipt.
#[test]
fn an_edit_to_the_same_effective_request_keeps_the_single_and_its_receipt() {
    for (tdiv, depth, delay, line, same) in [
        (2e-6, 1000, -4e-6, ":TIM:OFFS -4.009e-6", true),
        (2e-6, 1000, -4e-6, ":TIM:OFFS -4.02e-6", false),
        (1e-6, 10_000, 0.0, ":CHAN4:BWL 20M", true),
        (1e-6, 10_000, 0.0, ":CHAN4:BWL FULL", true),
        (1e-6, 10_000, 0.0, ":TIM:OFFS 1e-6", false),
    ] {
        for when in [When::Waiting, When::InRead, When::Queued] {
            let case = format!("{line} {when:?}");
            let out: HwShared = Default::default();
            let s = single_at(&out, tdiv, depth, delay);
            let mut o = owner(Kind::Edge);
            valid_stray(&mut o);
            // the owner's first look: the generation it arms in
            assert!(asked(&out, o.scope(), o.primary).is_some_and(|a| a.single), "{case}");
            let (mut fence, receipt, stamp, revision) = {
                let mut screen = s.borrow_mut();
                let fence = opc(&mut screen, "*OPC?");
                (fence, screen.ui.scpi_operations(), screen.ui.m.hw_stamp, lock(&out).mho_raw.revision)
            };
            let pass = pass_with_edit(&s, &mut o, &out, line, when);
            let mut screen = s.borrow_mut();
            assert_eq!(screen.ui.m.bw_held, depth == 10_000, "{case}: 1 GSa/s held");
            if same {
                assert_eq!(pass, Pass::Published(1), "{case}");
                assert_eq!((screen.ui.m.hw_stamp, lock(&out).mho_raw.revision), (stamp, revision), "{case}");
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
            screen.ui.step(0.02);
            assert_eq!((screen.ui.counts.records, screen.ui.m.run), (0, RunState::Run), "{case}: nothing of the old");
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
}

// Break it catches: a counted Average Single claimed by the owner cancelled by an edit to the same effective request
// (its shot ends without a result), or kept across a real change.
#[test]
fn a_claimed_counted_single_survives_only_an_unchanged_effective_request() {
    for (line, same) in [(":TIM:OFFS 5e-8", true), (":TIM:OFFS 1e-6", false)] {
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Counted, true);
        let mut o = owner(Kind::Counted);
        let receipt = s.borrow().ui.scpi_operations();
        let edit = s.clone();
        let mut b = Board {
            ready: 1,
            counted_gate: true,
            after_read: Some(Box::new(move || edit.borrow_mut().edit(line))),
            ..Default::default()
        };
        let pass = o.pass(&mut b, &out, &mut ok).unwrap();
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        if same {
            assert_eq!(pass, Pass::Published(1), "{line}");
            assert_eq!(b.reads.len(), 2, "{line}: both counted reads");
            assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop), "{line}");
            assert_eq!(receipt.state(&screen.ui), Complete, "{line}");
        } else {
            assert_eq!(pass, Pass::Rearm, "{line}");
            assert_eq!((screen.ui.counts.records, screen.ui.m.run), (0, RunState::Stop), "{line}: cancelled");
            assert_eq!(receipt.state(&screen.ui), Cancelled, "{line}");
        }
    }
}

// A held edit or a display change within the 50 mV/div gain row
// after the first counted read must let the original shot finish.
#[test]
fn a_held_edit_keeps_the_counted_claim_and_the_original_fence() {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    for line in [
        ":CHAN4:VERN ON;:CHAN4:SCAL 0.04965",
        ":SYST:SET ch4.vfine=1.00000000001",
        ":CHAN4:DISP OFF",
        ":ACQ:SEGM 2",
        ":ACQ:AVER:HARD OFF",
        ":ACQ:AVER 2",
        ":ACQ:HRES:PROF 8",
        ":TRIG:EDGE:SOUR CHAN2",
        ":TRIG:EDGE:LEV 4;:TIM:OFFS 0.3",
    ] {
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Counted, true);
        if line.starts_with(":TRIG:EDGE:LEV") {
            s.borrow_mut().edit(":TRIG:EDGE:LEV 3;:TIM:OFFS 0.2");
        }
        let mut o = owner(Kind::Counted);
        let mut fence = opc(&mut s.borrow_mut(), "*OPC?");
        let receipt = s.borrow().ui.scpi_operations();
        let edit = s.clone();
        let shared = out.clone();
        let mut b = Board {
            ready: 1,
            counted_gate: true,
            after_read: Some(Box::new(move || {
                let mut screen = edit.borrow_mut();
                let claim = || {
                    let g = lock(&shared);
                    (g.stamp, g.mho_raw.revision, g.mho_raw.average_generation, g.mho_raw.average_stop)
                };
                let before = claim();
                assert_eq!(before.2, Some(before.0));
                let clears = screen.ui.m.hw_avg_clear;
                screen.edit(line);
                if line.contains(":SCAL") {
                    assert_eq!(screen.ui.m.ch[FIXTURE_CHANNEL].connector_scale(), 0.04965);
                }
                assert_eq!(claim(), before, "{line}");
                assert_eq!(screen.ui.m.hw_avg_clear, clears);
            })),
            ..Default::default()
        };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{line}");
        assert_eq!(b.reads.len(), 2);
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        assert_eq!(receipt.state(&screen.ui), Complete);
        assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b"1"[..]));
    }
}

// A new Single or a change to the segments or zones cancels the old fence at
// the command. The new receipt must survive the next step, even if a board
// correction follows. Only a capture of the new arm can complete it.
#[test]
fn a_new_single_a_source_or_a_qualifier_still_starts_again() {
    for how in ["single", "source", "segments", "segments command", "segments back", "zone"] {
        let out: HwShared = Default::default();
        let s = single_at(&out, 2e-6, 1000, -4e-6);
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        let mut old_fence = opc(&mut s.borrow_mut(), "*OPC?");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{how}");
        let mut screen = s.borrow_mut();
        let old = screen.ui.scpi_operations();
        let stamp = screen.ui.m.hw_stamp;
        let line = match how {
            "single" => ":SINGLE;:TIM:OFFS -4.009e-6;*OPC?",
            // The fixture kept the initial 1.5 V on CH1. Even though the
            // source stays pinned, restoring that level changes the shot.
            "source" => ":TRIG:EDGE:SOUR CHAN1;:TRIG:EDGE:LEV 0;*OPC?",
            "segments command" => ":ACQ:SEGM 2;*OPC?",
            "segments back" => {
                screen.scpi_line(":ACQ:SEGM 2");
                ":ACQ:SEGM 0;*OPC?"
            }
            "segments" => {
                screen.ui.m.segments = 2;
                ":TIM:OFFS -4.009e-6;*OPC?"
            }
            _ => {
                // an edit of the zone the panel made, off the window: every candidate passes it
                screen.ui.m.zones[0].src = FIXTURE_CHANNEL;
                ":TIM:OFFS -4.009e-6;*OPC?"
            }
        };
        let mut fence = opc(&mut screen, line);
        assert_eq!(old.state(&screen.ui), Cancelled, "{how}: at the command");
        assert_eq!(answer(&mut screen, &mut old_fence).as_deref(), Some(&b""[..]), "{how}");
        let new = screen.ui.scpi_operations();
        assert_eq!(new.state(&screen.ui), Pending, "{how}");
        screen.ui.step(0.02);
        assert_eq!(screen.ui.m.trig_src, FIXTURE_CHANNEL, "{how}: the own path's source");
        assert_eq!(screen.ui.m.hw_stamp, stamp + 1, "{how}: one new stamp");
        assert_eq!((screen.ui.counts.records, screen.ui.m.run), (0, RunState::Run), "{how}: the old capture left out");
        assert_eq!(new.state(&screen.ui), Pending, "{how}: one receipt, kept through the step");
        let candidates = if matches!(how, "segments" | "segments command") { 2 } else { 1 };
        drop(screen);
        for i in 0..candidates {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{how}: {i}");
            s.borrow_mut().ui.step(0.02);
        }
        let mut screen = s.borrow_mut();
        assert_eq!((screen.ui.counts.records, screen.ui.m.run), (candidates as u64, RunState::Stop), "{how}");
        assert_eq!(screen.ui.m.hw_stamp, stamp + 1, "{how}");
        assert_eq!(new.state(&screen.ui), Complete, "{how}");
        assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b"1"[..]), "{how}");
        assert_eq!(old.state(&screen.ui), Cancelled, "{how}");
    }
}

// Break it catches: RUN and a setup key that starts Single again, before the screen's next step, taken as the waiting
// Single they left (its stamp, receipt and published request unchanged): the capture queued for the old Single, an Edge
// candidate or a claimed counted Average result, completing both the old `*OPC?` and the new one.
#[test]
fn a_single_left_and_entered_again_before_a_step_is_a_new_single() {
    for kind in [Kind::Edge, Kind::Counted] {
        let out: HwShared = Default::default();
        let s = if kind == Kind::Edge { single_at(&out, 2e-6, 1000, -4e-6) } else { screen(&out, kind, true) };
        let mut o = owner(kind);
        let mut b = Board { ready: 1, counted_gate: kind == Kind::Counted, ..Default::default() };
        let mut old_fence = opc(&mut s.borrow_mut(), "*OPC?");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{kind:?}");
        let mut screen = s.borrow_mut();
        let mut fence = opc(&mut screen, ":RUN;:SYST:SET trig_mode = Single;*OPC?");
        let ended = answer(&mut screen, &mut old_fence);
        assert_eq!(ended.as_deref(), Some(&b""[..]), "{kind:?}: the old Single ended at RUN");
        screen.ui.step(0.02);
        let now = (screen.ui.counts.records, screen.ui.m.run);
        assert_eq!(now, (0, RunState::Run), "{kind:?}: nothing of the old Single");
        assert_eq!(answer(&mut screen, &mut fence), None, "{kind:?}");
        drop(screen);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{kind:?}");
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop), "{kind:?}");
        assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b"1"[..]), "{kind:?}");
    }
}

// Break it catches: a waiting live Single whose receipt a SIM playback completed (started without a settings edit, in
// Single, on a qualifying edge, generated at once with SSC off), restored by Live before the screen's next step with
// its stamp and published request, kept as that Single: a new `*OPC?` answering `1` without a live capture, or the
// capture queued before the session completing it.
#[test]
fn a_live_single_restored_after_a_session_is_a_new_single() {
    let out: HwShared = Default::default();
    let s = single_at(&out, 2e-6, 1000, -4e-6);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let mut screen = s.borrow_mut();
    let live = screen.ui.scpi_operations();
    screen.ui.m.sim_ssc = false;
    screen.ui.sim_play_set(true).unwrap();
    assert!(screen.ui.record_mode() && !screen.ui.sim_generating(), "a synchronous playback");
    assert_eq!(screen.ui.m.run, RunState::Stop, "the playback's Single ended on its edge");
    screen.ui.return_to_live();
    assert_eq!((screen.ui.m.trig_mode, screen.ui.m.run), (crate::model::TrigMode::Single, RunState::Run));
    assert_eq!(live.state(&screen.ui), Cancelled, "the session's workflow");
    let mut fence = opc(&mut screen, "*OPC?");
    screen.ui.step(0.02);
    assert_eq!((screen.ui.counts.records, screen.ui.m.run), (0, RunState::Run), "nothing from before the session");
    assert_eq!(answer(&mut screen, &mut fence), None);
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop));
    assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b"1"[..]));
}

// Break it catches: a Single given from RUN with an edit in the same line, before the screen's first step of it,
// compared with RUN's published request and kept as that request: a RUN capture read or queued before it completing
// the Single, or the `*OPC?` after the line not waiting for a capture of the Single.
#[test]
fn an_explicit_single_before_its_first_step_takes_no_capture_of_the_run() {
    let out: HwShared = Default::default();
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let mut screen = s.borrow_mut();
    let mut fence = opc(&mut screen, ":SINGLE;:TIM:OFFS 5e-8;*OPC?");
    let receipt = screen.ui.scpi_operations();
    screen.ui.step(0.02);
    assert_eq!((screen.ui.counts.records, screen.ui.m.run), (0, RunState::Run), "nothing of the RUN");
    assert_eq!(receipt.state(&screen.ui), Pending);
    assert_eq!(answer(&mut screen, &mut fence), None);
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!((screen.ui.counts.records, screen.ui.m.run), (1, RunState::Stop));
    assert_eq!(receipt.state(&screen.ui), Complete);
    assert_eq!(answer(&mut screen, &mut fence).as_deref(), Some(&b"1"[..]));
}

// Break it catches (G-ACQ-67): an edit of a waiting Single that the screen's holds put back (CH4 off, 50 Ohm, a band
// limit other than 20 MHz) taken as a new Single: its stamp and generation advanced, its `*OPC?` cancelled, its
// capture left out; or a real change (AC, the 20 MHz limit) keeping the old capture and receipt.
#[test]
fn an_edit_the_screens_holds_put_back_keeps_the_single() {
    for (line, same) in [
        (":CHAN4:DISP OFF", true),
        (":TRIG:EDGE:SOUR CHAN2", true),
        (":SYST:SET trig_src = 0", true),
        (":CHAN4:COUP DC50", true),
        (":CHAN4:BWL 250M", true),
        (":CHAN4:BWL 200M", true),
        (":CHAN4:COUP AC", false),
        (":CHAN4:BWL 20M", false),
    ] {
        super::depth_ceiling::single_edit(None, 10_000, line, same, 10_000);
    }
}
