// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! An explicit STOP of the own path while the screen shows nothing: the screen and the owner on one thread, the STOP
//! given from the remote session (`:STOP` with `*OPC?`) or the RUN/STOP key where the owner would be preempted, so
//! every interleaving is deterministic.

use super::requests::{owner, screen, unstepped, Kind, Screen};
use super::*;
use crate::model::RunState;
use crate::scpi::Program;
use crate::ui::{key, OperationState, Operations};
use std::cell::RefCell;
use std::rc::Rc;

/// A STOP's receipt: the operations at the command and, from the remote session, its `*OPC?` with the answer once it
/// came.
struct Fence {
    receipt: Operations,
    program: Option<Program>,
    answer: Option<Vec<u8>>,
}

impl Fence {
    /// The receipt's state, the `*OPC?` checked against it: no answer while pending, `1` when complete, an empty
    /// answer with -410 when cancelled.
    fn state(&mut self, s: &mut Screen) -> OperationState {
        let state = self.receipt.state(&s.ui);
        if let Some(p) = self.program.as_mut().filter(|_| self.answer.is_none()) {
            self.answer = s.scpi.poll_program(&mut s.ui, &s.cv, p);
            if self.answer.as_deref() == Some(b"") {
                assert!(s.scpi.exec_line(&mut s.ui, &s.cv, ":SYST:ERR?").starts_with(b"-410,"));
            }
        }
        if self.program.is_some() {
            let expected = match state {
                OperationState::Pending => None,
                OperationState::Complete => Some(b"1".to_vec()),
                OperationState::Cancelled => Some(Vec::new()),
            };
            assert_eq!(self.answer, expected, "*OPC? answers as the receipt");
        }
        state
    }
}

/// `line` (with `*OPC?` at its end) from the remote session, or the RUN/STOP key.
fn command(s: &mut Screen, panel: bool, line: &str) -> Fence {
    if panel {
        s.ui.panel_key(key::RUNSTOP);
        return Fence { receipt: s.ui.scpi_operations(), program: None, answer: None };
    }
    let mut program = Program::new(line);
    let answer = s.scpi.poll_program(&mut s.ui, &s.cv, &mut program);
    assert!(answer.is_none(), "{line}: the fence waits");
    Fence { receipt: s.ui.scpi_operations(), program: Some(program), answer }
}

fn stop(s: &mut Screen, panel: bool) -> Fence {
    command(s, panel, ":STOP;*OPC?")
}

#[test]
fn restored_segments_wait_for_the_accepted_stop() {
    use crate::board::mho::test_own_memory;
    for panel in [false, true] {
        for displayed in [true, false] {
            test_own_memory(Some([10_000; 3]));
            let out = HwShared::default();
            let mut s = super::remote_holds::running(&out, FIXTURE_MASK, FIXTURE_CHANNEL, 200e-6, 10_000);
            s.edit(":ACQ:MDEP 10M;:ACQ:TYPE AVER;:ACQ:SEGM 10");
            let mut o = owner(Kind::Average);
            let mut b = Board { ready: 1, ..Default::default() };
            if displayed {
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
                s.ui.step(0.02);
                assert_eq!(s.ui.counts.records, 1);
            }
            assert_eq!((s.ui.m.acq, s.ui.m.segments), (crate::model::AcqMode::Average, 0));
            let mut fence = stop(&mut s, panel);
            let request = lock(&out).final_req;
            let held = lock(&out).want.clone();
            assert!(lock(&out).final_ack < request);
            s.scpi_line(":TRIG:EDGE:LEV 3;:TIM:OFFS 0.2");
            test_own_memory(None);
            for other in [request - 1, request + 1] {
                lock(&out).final_ack = other;
                s.ui.step(0.02);
                assert_eq!((s.ui.m.acq, s.ui.m.segments), (crate::model::AcqMode::Normal, 10));
                assert_eq!(fence.state(&mut s), OperationState::Pending);
                assert_eq!(lock(&out).final_req, request);
                assert_eq!(lock(&out).want, held);
                assert_eq!(s.ui.m.trig_level, 0.225);
                assert!(s.ui.m.delay > 0.001);
                if displayed {
                    assert_eq!(s.ui.shown_rate_depth(), (5e6, 10_000));
                }
            }
            let from = b.log.len();
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            assert!(!armed(&b, from));
            assert_eq!(lock(&out).final_ack, request);
            s.ui.step(0.02);
            assert_eq!(fence.state(&mut s), OperationState::Complete);
            assert!(lock(&out).want.is_none());
            if displayed {
                let query = ":ACQ:TYPE?;:ACQ:SEGM?;:ACQ:AVER:HARD?;:ACQ:SRAT?;:ACQ:MDEP?";
                assert_eq!(s.scpi.exec_line(&mut s.ui, &s.cv, query), b"NORM;10;0;5.000000E+06;1.000000E+04");
            }
            s.edit(":RUN");
            assert_eq!(lock(&out).want.as_ref().unwrap().processing, ff::Processing::Normal);
        }
    }
}

#[test]
fn rate_permission_changes_leave_the_original_stop_fence_in_place() {
    use crate::board::mho::test_stray_ready;
    for panel in [false, true] {
        test_stray_ready(false);
        let out = HwShared::default();
        let mut s = super::remote_holds::running(&out, FIXTURE_MASK, FIXTURE_CHANNEL, 1e-6, 10_000);
        s.edit(":TRIG:EDGE:SOUR CHAN1;:SINGLE");
        let mut fence = stop(&mut s, panel);
        let request = lock(&out).final_req;
        let mut o = owner(Kind::Edge);
        valid_stray(&mut o);
        test_stray_ready(true);
        s.ui.step(0.02);
        assert_eq!(lock(&out).final_req, request);
        assert_eq!(fence.state(&mut s), OperationState::Pending);
        let mut b = Board::default();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        s.ui.step(0.02);
        assert_eq!(fence.state(&mut s), OperationState::Complete);
        assert_eq!(lock(&out).final_ack, request);
        assert!(!armed(&b, 0));
    }
}

#[test]
fn time_priority_keeps_the_stop_receipt_when_depth_is_replaced() {
    for panel in [false, true] {
        let out = HwShared::default();
        let mut s = super::remote_holds::running(&out, FIXTURE_MASK, FIXTURE_CHANNEL, 50e-9, 10_000);
        let mut fence = stop(&mut s, panel);
        let request = lock(&out).final_req;
        for edit in [":ACQ:MDEP 1K", ":ACQ:MDEP AUTO", ":ACQ:MDEP 10K"] {
            s.edit(edit);
            assert_eq!(lock(&out).final_req, request);
            assert_eq!(fence.state(&mut s), OperationState::Pending);
        }
        let mut b = Board::default();
        assert_eq!(owner(Kind::Edge).pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        s.ui.step(0.02);
        assert_eq!(fence.state(&mut s), OperationState::Complete);
        assert!(!armed(&b, 0));
    }
}

#[test]
fn mode_recovery_during_stop_waits_for_the_original_acknowledgement() {
    use crate::board::mho::test_own_memory;
    use crate::model::AcqMode;
    for panel in [false, true] {
        let out = HwShared::default();
        let mut s = super::remote_holds::running(&out, FIXTURE_MASK, FIXTURE_CHANNEL, 200e-6, 10_000_000);
        s.edit(":ACQ:TYPE AVER;:ACQ:SEGM 10;:ACQ:AVER:HARD OFF");
        let mut fence = stop(&mut s, panel);
        let request = lock(&out).final_req;
        for limit in [Some([10_000; 3]), None] {
            test_own_memory(limit);
            s.ui.step(0.02);
            let m = &s.ui.m;
            let expected = if limit.is_some() { (AcqMode::Average, 0, true) } else { (AcqMode::Normal, 10, false) };
            assert_eq!((m.acq, m.segments, m.avg_hw), expected);
            assert_eq!(lock(&out).final_req, request);
            assert_eq!(fence.state(&mut s), OperationState::Pending);
        }
        let mut b = Board::default();
        assert_eq!(owner(Kind::Edge).pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        s.ui.step(0.02);
        assert_eq!(lock(&out).final_ack, request);
        assert_eq!(fence.state(&mut s), OperationState::Complete);
        assert!(!armed(&b, 0));
    }
}

#[test]
fn a_held_edit_waits_for_the_original_stop_acknowledgement() {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board::default();
    let mut screen = s.borrow_mut();
    let mut fence = stop(&mut screen, false);
    let request = lock(&out).final_req;
    for edit in [":CHAN4:DISP OFF", ":TRIG:EDGE:SOUR CHAN1", ":TRIG:MODE WIND", ":SYST:SET trig_when=Out"] {
        screen.edit(edit);
        assert_eq!(lock(&out).final_req, request, "{edit}");
        assert_eq!(fence.state(&mut screen), OperationState::Pending, "{edit}");
    }
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    screen.ui.step(0.02);
    assert_eq!(lock(&out).final_ack, request);
    assert_eq!(fence.state(&mut screen), OperationState::Complete);
    assert!(!armed(&b, 0));
}

/// Whether the board was started (SCU RUN written) in the log from `from` on.
fn armed(b: &Board, from: usize) -> bool {
    b.log[from..].iter().any(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0)
}

#[derive(Clone, Copy, Debug)]
enum When {
    /// while the capture waits for its trigger
    Waiting,
    /// during the read of its frame
    InRead,
    /// after its frame was published, before the screen took it
    Queued,
}

// Break it catches: the receipt of a STOP on an empty screen completing before the owner holds, the owner arming
// again after it, the capture waiting, read or queued at the STOP taken as the first record, its stopped record kept
// behind the empty screen, RUN no longer acquiring after it.
#[test]
fn a_stop_with_nothing_shown_takes_no_capture_and_waits_for_the_owner() {
    for kind in [Kind::Edge, Kind::Pulse] {
        for panel in [false, true] {
            for when in [When::Waiting, When::InRead, When::Queued] {
                let case = format!("{kind:?} panel={panel} {when:?}");
                let out: HwShared = Default::default();
                let s = screen(&out, kind, false);
                let mut o = owner(kind);
                let fence: Rc<RefCell<Option<Fence>>> = Default::default();
                let stopping = {
                    let (s, fence) = (s.clone(), fence.clone());
                    move || {
                        let mut screen = s.borrow_mut();
                        *fence.borrow_mut() = Some(stop(&mut screen, panel));
                        screen.ui.step(0.02);
                    }
                };
                let mut b = Board { ready: 1, gate_after: 2, ..Default::default() };
                let pass = match when {
                    When::Waiting => {
                        let mut looks = 0;
                        let mut stopping = Some(stopping);
                        let mut watch = || {
                            looks += 1;
                            if looks == 3 {
                                stopping.take().unwrap()();
                            }
                            Ok(())
                        };
                        o.pass(&mut b, &out, &mut watch).unwrap()
                    }
                    When::InRead => {
                        b.after_read = Some(Box::new(stopping));
                        o.pass(&mut b, &out, &mut ok).unwrap()
                    }
                    When::Queued => {
                        let pass = o.pass(&mut b, &out, &mut ok).unwrap();
                        let mut g = lock(&out);
                        assert_eq!(g.queue.len(), 1, "{case}");
                        // the stopped record a deep capture leaves behind its last frame
                        g.mho_raw.record = Some(retained::Record { seq: o.seq, slot: 0, conversion: o.conversion() });
                        drop(g);
                        stopping();
                        assert_eq!(lock(&out).dropped, 1, "{case}: the queued capture left out");
                        pass
                    }
                };
                let expected = if matches!(when, When::Queued) { Pass::Published(1) } else { Pass::Rearm };
                assert_eq!(pass, expected, "{case}");
                if pass == Pass::Rearm {
                    assert!(!o.session.has_capture_or_playback(), "{case}: stopped");
                }
                let mut fence = fence.borrow_mut().take().unwrap();
                let mut screen = s.borrow_mut();
                screen.ui.step(0.02);
                assert_eq!(screen.ui.m.run, RunState::Stop, "{case}");
                assert_eq!(fence.state(&mut screen), OperationState::Pending, "{case}: not yet held");
                assert_eq!(screen.ui.counts.records, 0, "{case}");
                assert_eq!(screen.lit(), (0, 0), "{case}");
                let g = lock(&out);
                assert!(g.hold && g.queue.is_empty() && g.mho_raw.record.is_none(), "{case}");
                assert!(g.final_ack < g.final_req, "{case}");
                drop(g);
                drop(screen);
                let (log, reads) = (b.log.len(), b.reads.len());
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}");
                let g = lock(&out);
                assert_eq!(g.final_ack, g.final_req, "{case}: the held owner acknowledges");
                drop(g);
                let mut screen = s.borrow_mut();
                screen.ui.step(0.02);
                assert_eq!(fence.state(&mut screen), OperationState::Complete, "{case}");
                drop(screen);
                for _ in 0..3 {
                    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}");
                    s.borrow_mut().ui.step(0.02);
                }
                assert!(!armed(&b, log) && b.reads.len() == reads, "{case}: nothing armed after the STOP");
                assert!(lock(&out).want.is_none(), "{case}: the request stays withdrawn");
                assert_eq!(s.borrow().ui.counts.records, 0, "{case}");
                s.borrow_mut().edit(":RUN");
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
                s.borrow_mut().ui.step(0.02);
                assert_eq!(s.borrow().ui.counts.records, 1, "{case}: RUN acquires");
            }
        }
    }
}

// Break it catches: a STOP before the screen's first step answered by the acknowledgement count both sides start
// with, or taken for a source started in STOP; a screen started in STOP no longer taking its first record.
#[test]
fn a_stop_before_the_first_step_is_explicit_and_a_start_in_stop_still_takes_its_record() {
    for panel in [false, true] {
        let out: HwShared = Default::default();
        let mut s = unstepped(&out, Kind::Edge);
        let mut fence = stop(&mut s, panel);
        assert_eq!(fence.state(&mut s), OperationState::Pending, "panel={panel}");
        assert!(lock(&out).hold, "panel={panel}: withdrawn at the command");
        s.ui.step(0.02);
        assert_eq!(fence.state(&mut s), OperationState::Pending, "panel={panel}: no stale acknowledgement");
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        for _ in 0..3 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "panel={panel}");
            s.ui.step(0.02);
        }
        assert_eq!(fence.state(&mut s), OperationState::Complete, "panel={panel}");
        assert!(!armed(&b, 0) && b.reads.is_empty() && s.ui.counts.records == 0, "panel={panel}");
    }
    let out: HwShared = Default::default();
    let mut s = unstepped(&out, Kind::Edge);
    s.ui.m.run = RunState::Stop;
    s.ui.step(0.02);
    assert!(!lock(&out).hold, "a screen started in STOP waits for its first record");
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    s.ui.step(0.02);
    assert_eq!(s.ui.counts.records, 1);
    s.ui.step(0.02);
    assert!(lock(&out).hold, "held once it shows the record");
}

// Break it catches: a repeated STOP cancelling the receipt of the first, STOP, RUN and STOP in one line or around a
// pass the owner missed answered by an older acknowledgement, the receipt of a STOP that RUN replaced completing.
#[test]
fn repeated_and_interleaved_stops_wait_for_their_own_acknowledgement() {
    // STOP twice: one request, both receipts complete with its acknowledgement.
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    let mut screen = s.borrow_mut();
    let mut first = stop(&mut screen, false);
    screen.ui.step(0.02);
    let req = lock(&out).final_req;
    let mut second = stop(&mut screen, false);
    screen.ui.step(0.02);
    assert_eq!(lock(&out).final_req, req, "a repeated STOP keeps the request");
    assert_eq!(first.state(&mut screen), OperationState::Pending);
    assert_eq!(second.state(&mut screen), OperationState::Pending);
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(first.state(&mut screen), OperationState::Complete);
    assert_eq!(second.state(&mut screen), OperationState::Complete);
    drop(screen);

    // STOP, RUN and STOP in one line, from the acknowledged STOP: a new request, answered only by a new pass.
    let acked = lock(&out).final_ack;
    let mut screen = s.borrow_mut();
    let mut line = command(&mut screen, false, ":RUN;:STOP;:RUN;:STOP;*OPC?");
    screen.ui.step(0.02);
    assert!(lock(&out).final_req > acked);
    assert_eq!(line.state(&mut screen), OperationState::Pending, "the acknowledgement of the STOP before");
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(line.state(&mut screen), OperationState::Complete);
    drop(screen);

    // STOP, then RUN before the owner's pass: that STOP is cancelled; the next STOP waits for its own pass, also
    // with the owner's acknowledgement of the first STOP above.
    let mut screen = s.borrow_mut();
    screen.edit(":RUN");
    let mut missed = stop(&mut screen, true);
    screen.ui.step(0.02);
    screen.edit(":RUN");
    assert_eq!(missed.state(&mut screen), OperationState::Cancelled);
    drop(screen);
    b.never = true;
    let stopping = s.clone();
    let mut last = None;
    let mut looks = 0;
    let mut watch = || {
        looks += 1;
        if looks == 3 {
            let mut screen = stopping.borrow_mut();
            last = Some(stop(&mut screen, false));
            screen.ui.step(0.02);
        }
        Ok(())
    };
    let log = b.log.len();
    assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap(), Pass::Rearm, "STOP while the capture waits");
    assert!(armed(&b, log), "the RUN between was acquiring");
    let mut last = last.unwrap();
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(last.state(&mut screen), OperationState::Pending);
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(last.state(&mut screen), OperationState::Complete);
    assert_eq!(missed.state(&mut screen), OperationState::Cancelled);
    assert_eq!(screen.ui.counts.records, 0);
}

// Break it catches: a STOP the owner never acknowledged completing when its wait ends, the screen released or taking a
// record then, a STOP repeated while it waits moving its deadline on, a STOP after the wait ended reusing the expired
// request, so that a late acknowledgement or the retry's completes the cancelled receipt; SINGLE after the STOP losing
// its own receipt.
#[test]
fn an_unacknowledged_stop_is_cancelled_and_single_keeps_its_receipt() {
    for late in [false, true] {
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Edge, false);
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        let mut screen = s.borrow_mut();
        let mut fences = vec![stop(&mut screen, false)];
        let expired = lock(&out).final_req;
        // past the 3 s wait for the final request, without a pass of the owner, STOP repeated every second meanwhile
        for i in 0..200 {
            if i % 50 == 25 && i < 150 {
                fences.push(stop(&mut screen, false));
            }
            screen.ui.step(0.02);
        }
        for fence in &mut fences {
            assert_eq!(fence.state(&mut screen), OperationState::Cancelled, "late={late}: the first deadline holds");
        }
        assert!(lock(&out).hold && screen.ui.counts.records == 0, "late={late}");
        assert_eq!(lock(&out).final_req, expired, "late={late}");
        drop(screen);
        if late {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            assert_eq!(lock(&out).final_ack, expired);
        }
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        let mut retry = stop(&mut screen, false);
        screen.ui.step(0.02);
        assert!(lock(&out).final_req > expired, "late={late}: a new request");
        assert_eq!(retry.state(&mut screen), OperationState::Pending, "late={late}: not the expired acknowledgement");
        drop(screen);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        assert_eq!(retry.state(&mut screen), OperationState::Complete, "late={late}");
        for fence in &mut fences {
            assert_eq!(fence.receipt.state(&screen.ui), OperationState::Cancelled, "late={late}: stays cancelled");
        }
        if late {
            continue;
        }
        // SINGLE before the owner acknowledges a STOP: the STOP is cancelled, the Single completes with its record.
        screen.edit(":RUN");
        let mut withdrawn = stop(&mut screen, true);
        screen.ui.step(0.02);
        assert_eq!(withdrawn.state(&mut screen), OperationState::Pending);
        let mut single = command(&mut screen, false, ":SINGLE;*OPC?");
        screen.ui.step(0.02);
        assert_eq!(withdrawn.state(&mut screen), OperationState::Cancelled);
        assert_eq!(single.state(&mut screen), OperationState::Pending);
        drop(screen);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        screen.ui.step(0.02);
        assert_eq!(screen.ui.m.run, RunState::Stop);
        assert_eq!(screen.ui.counts.records, 1);
        assert_eq!(single.state(&mut screen), OperationState::Complete);
    }
}

// Break it catches: RUN between two steps after an acknowledged empty STOP keeping its final request, so that the STOP
// of the record shown next, during the read of its final edge frame, completes on the old acknowledgement before the
// owner holds and before that frame.
#[test]
fn run_between_two_steps_after_an_acknowledged_stop_takes_a_new_final_request() {
    for single in [false, true] {
        run_after_ack(single);
    }
}

fn run_after_ack(single: bool) {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, single);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    if single {
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        s.borrow_mut().ui.step(0.02);
        assert_eq!(s.borrow().ui.m.run, RunState::Stop);
    } else {
        s.borrow_mut().scpi_line(":STOP");
    }
    let before = s.borrow().ui.counts.records;
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let acked = lock(&out).final_ack;
    assert_eq!(acked, lock(&out).final_req);
    s.borrow_mut().edit(":RUN");
    assert!(!lock(&out).hold);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    s.borrow_mut().ui.step(0.02);
    assert_eq!(s.borrow().ui.counts.records, before + 1, "the record shown");
    let fence: Rc<RefCell<Option<Fence>>> = Default::default();
    let stopping = {
        let (s, fence) = (s.clone(), fence.clone());
        move || {
            let mut screen = s.borrow_mut();
            *fence.borrow_mut() = Some(stop(&mut screen, false));
            screen.ui.step(0.02);
        }
    };
    b.after_read = Some(Box::new(stopping));
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "the final edge frame");
    let mut fence = fence.borrow_mut().take().unwrap();
    assert!(lock(&out).final_req > acked);
    let mut screen = s.borrow_mut();
    assert_eq!(fence.state(&mut screen), OperationState::Pending, "not the acknowledgement before RUN");
    screen.ui.step(0.02);
    assert_eq!(screen.ui.counts.records, before + 2, "the final frame taken");
    assert_eq!(fence.state(&mut screen), OperationState::Pending);
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(fence.state(&mut screen), OperationState::Complete);
}

/// Owner passes and screen steps while held: the owner arms nothing and the screen takes nothing.
fn stays_held(s: &Rc<RefCell<Screen>>, o: &mut Own, b: &mut Board, out: &HwShared, case: &str) {
    let (log, records) = (b.log.len(), s.borrow().ui.counts.records);
    for _ in 0..3 {
        s.borrow_mut().ui.step(0.02);
        assert_eq!(o.pass(b, out, &mut ok).unwrap(), Pass::Held, "{case}");
    }
    assert!(lock(out).hold && !armed(b, log), "{case}: held, nothing armed");
    assert_eq!(s.borrow().ui.counts.records, records, "{case}");
}

// Break it catches: an auto set-up started from an empty RUN ending without a record after an empty STOP and bringing
// back its RUN, so that the owner is released and the screen takes a record.
#[test]
fn an_empty_stop_cancels_an_auto_set_up_under_way() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    let mut screen = s.borrow_mut();
    let before = screen.ui.m.clone();
    let mut fence = command(&mut screen, false, ":AUToscale;:STOP;*OPC?");
    assert!(!screen.ui.auto_running(), "cancelled");
    assert_eq!(
        (screen.ui.m.run, screen.ui.m.trig_mode, screen.ui.m.acq),
        (RunState::Stop, before.trig_mode, before.acq)
    );
    screen.ui.step(0.02);
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    s.borrow_mut().ui.step(0.02);
    assert_eq!(fence.state(&mut s.borrow_mut()), OperationState::Complete);
    // well past the auto set-up's time limits
    for _ in 0..300 {
        s.borrow_mut().ui.step(0.02);
    }
    assert_eq!(s.borrow().ui.m.run, RunState::Stop);
    stays_held(&s, &mut o, &mut b, &out, "after the auto set-up's time");
}

// Break it catches: a reference or SIM session playing in RUN ending the live screen's empty STOP, so that the live
// screen it returns to, stopped and empty, releases the owner and takes a record.
#[test]
fn a_session_keeps_the_empty_stop_of_the_live_screen() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    s.borrow_mut().edit(":STOP");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    {
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        screen.ui.sim_play_set(true).unwrap();
        screen.ui.wait_sim_generation();
        screen.ui.step(0.02);
        assert!(screen.ui.record_mode() && screen.ui.m.run == RunState::Run, "SIM plays");
        screen.ui.step(0.02);
    }
    stays_held(&s, &mut o, &mut b, &out, "SIM playing");
    {
        // STOP of the playback is the playback's, at once
        let mut screen = s.borrow_mut();
        let mut fence = stop(&mut screen, false);
        screen.ui.step(0.02);
        assert_eq!(fence.state(&mut screen), OperationState::Complete, "SIM stopped");
        screen.ui.return_to_live();
        screen.ui.step(0.02);
        assert!(!screen.ui.record_mode() && screen.ui.m.run == RunState::Stop, "the stopped live screen");
    }
    stays_held(&s, &mut o, &mut b, &out, "back to live");
    s.borrow_mut().edit(":RUN");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "RUN acquires");
}

// Break it catches: FORCE given from an acknowledged empty STOP and STOP again before a step (`:TFORce;:STOP`) left
// queued, so that the capture armed at the next RUN is forced.
#[test]
fn an_empty_stop_withdraws_a_force_given_from_stop() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, never: true, force_releases: true, ..Default::default() };
    s.borrow_mut().edit(":STOP");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    s.borrow_mut().scpi_line(":TFORce;:STOP");
    assert!(lock(&out).hold && !lock(&out).force, "withdrawn at the STOP");
    s.borrow_mut().ui.step(0.02);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    s.borrow_mut().edit(":RUN");
    let stopping = s.clone();
    let mut looks = 0;
    let mut watch = || {
        looks += 1;
        if looks == 5 {
            stopping.borrow_mut().edit(":STOP");
        }
        Ok(())
    };
    let log = b.log.len();
    assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap(), Pass::Rearm, "the trigger still awaited");
    assert!(armed(&b, log));
    assert!(!b.log[log..].iter().any(|&(op, r, v)| op == 'w' && r == ff::trig::MODE && v & ff::trig::FORCE != 0));
    assert_eq!(s.borrow().ui.counts.records, 0);
}

/// The rate and depth the remote session reads (`:ACQuire:SRATe?`, `:ACQuire:MDEPth?`) and the top bar shows.
fn stated_rate_depth(s: &mut Screen) -> ((f64, u64), (f64, u64)) {
    let mut number = |q: &str| String::from_utf8(s.scpi.exec_line(&mut s.ui, &s.cv, q)).unwrap().trim().parse::<f64>();
    let scpi = (number(":ACQ:SRAT?").unwrap(), number(":ACQ:MDEP?").unwrap() as u64);
    (scpi, s.ui.shown_rate_depth())
}

// Break it catches (G-ACQ-69): an Average Single selected and cancelled in STOP over an accepted Normal record, the
// held record then stated at the model's preview of the request (4 MSa/s at 200 us/div and 10k points) instead of the
// rate it was taken at (5 MSa/s) until the next completed Single; the cancelled shot's record, or a frame of an older
// generation, taken or stated instead; CLEAR not dropping the record's numbers, or the record's numbers stated for a
// request at another rate after it (G-ACQ-70).
#[test]
fn a_cancelled_counted_single_states_the_held_record_as_taken() {
    let taken = (5e6, 10_000);
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    for panel in [true, false] {
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Edge, false);
        let mut o = owner(Kind::Counted);
        let mut b = Board { ready: 1, counted_gate: true, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let preview = {
            let mut screen = s.borrow_mut();
            screen.ui.step(0.02);
            assert_eq!(screen.ui.counts.records, 1);
            assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "panel={panel}: running");
            let _ = stop(&mut screen, panel);
            screen.ui.step(0.02);
            screen.ui.m.avg_hw = true;
            screen.edit(":ACQ:TYPE AVER;:ACQ:AVER 64");
            assert_eq!(screen.ui.m.run, RunState::Stop);
            assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "panel={panel}: Average selected in STOP");
            screen.ui.m.srate_depth()
        };
        assert_ne!(preview, taken, "the model's preview differs from the rate the own path takes");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        let (records, maps) = {
            let mut screen = s.borrow_mut();
            for _ in 0..3 {
                screen.ui.step(0.02);
            }
            (screen.ui.counts.records, (screen.ui.ph.map[3].clone(), screen.ui.phz.map[3].clone()))
        };
        // Single, cancelled by RUN/STOP or :STOP at its tenth update
        let fence = {
            let mut screen = s.borrow_mut();
            if panel {
                screen.ui.panel_key(crate::ui::key::SINGLE);
            } else {
                screen.scpi_line(":SINGLE");
            }
            let fence = screen.ui.scpi_operations();
            screen.ui.step(0.02);
            assert!(lock(&out).want.as_ref().unwrap().single, "panel={panel}");
            fence
        };
        let (cancel, mut cancelled) = (s.clone(), false);
        let mut watch = || {
            let progress = lock(&out).mho_raw.average_progress;
            if !cancelled && progress.is_some_and(|(_, done, count)| (done, count) == (10, 64)) {
                cancelled = true;
                let mut screen = cancel.borrow_mut();
                let _ = stop(&mut screen, panel);
                screen.ui.step(0.02);
            }
            Ok(())
        };
        assert_eq!(o.pass(&mut b, &out, &mut watch).unwrap(), Pass::Rearm, "panel={panel}");
        assert_eq!(b.reads.len(), 1 + 10, "panel={panel}: cancelled at its tenth update");
        // the held owner acknowledges the STOP
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "panel={panel}");
        let mut screen = s.borrow_mut();
        for _ in 0..3 {
            screen.ui.step(0.02);
        }
        assert_eq!(screen.ui.m.run, RunState::Stop, "panel={panel}");
        assert_eq!(fence.state(&screen.ui), OperationState::Cancelled, "panel={panel}");
        assert_eq!(screen.ui.counts.records, records, "panel={panel}: no record of the cancelled shot");
        assert!(lock(&out).queue.is_empty() && lock(&out).mho_raw.record.is_none(), "panel={panel}");
        let held = (screen.ui.ph.map[3].clone(), screen.ui.phz.map[3].clone());
        assert!(held == maps, "panel={panel}: the accepted trace held as it was");
        assert_eq!(screen.ui.src.hw_rate_depth(), None, "panel={panel}: no frame of the cancelled request");
        assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "panel={panel}: the held record as it was taken");
        // CLEAR: no record, so only the request's preview is left to state, here at another rate than the record had:
        // the owner's record for it (10 MSa/s at 100 us/div and 10k points), not the model's choice
        screen.edit(":CLEar");
        assert_eq!(screen.lit(), (0, 0), "panel={panel}: cleared");
        screen.edit(":TIM:SCAL 1e-4");
        let h = ff::Horizontal { timebase_fs: 100_000_000_000, depth: 10_000, delay_fs: 0 };
        let v = crate::board::mho::own_shape(FIXTURE_MASK, FIXTURE_CHANNEL)
            .view(&h, ff::Processing::Average(64), ff::RateCells::STANDARD)
            .unwrap();
        let own = (v.rate as f64, u64::from(v.depth));
        assert_ne!(own, taken);
        assert_ne!(own, screen.ui.m.srate_depth(), "the model's preview differs from the owner's record");
        assert_eq!(stated_rate_depth(&mut screen), (own, own), "panel={panel}: cleared, at another rate");
        // a completed Single after it, at the record's time base again: its own record, as taken
        screen.edit(":TIM:SCAL 2e-4;:ACQ:TYPE NORM;:SINGLE");
        drop(screen);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "panel={panel}");
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        screen.ui.step(0.02);
        assert_eq!((screen.ui.m.run, screen.ui.counts.records), (RunState::Stop, records + 1), "panel={panel}");
        assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "panel={panel}: recovered");
    }
}

#[derive(Clone, Copy, Debug)]
enum NotTaken {
    /// published, then STOP before the screen's step
    Queued,
    /// taken by the screen and refused by the zone
    ZoneMiss,
    /// a counted Average result published, then STOP before the screen's step
    Counted,
}

#[test]
fn held_query_in_stop_distinguishes_three_depths_without_a_step() {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let out = HwShared::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    s.borrow_mut().ui.step(0.02);
    s.borrow_mut().edit(":STOP");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    screen.edit(":ACQ:MDEP 100M");
    crate::board::mho::test_own_memory(Some([1_000_000; 3]));
    let Screen { ui, scpi, cv } = &mut *screen;
    let reply = scpi.exec_line(ui, cv, ":ACQ:MDEP?;:SYST:HELD?;:ACQ:MDEP?");
    assert_eq!(reply, b"1.000000E+04;\":ACQ:MDEP,100000000,1000000\";1.000000E+04");
    assert_eq!(ui.m.run, RunState::Stop);
    crate::board::mho::test_own_memory(None);
}

// Break it catches (G-ACQ-69): in STOP a frame published in the current generation that the screen never accepted (one
// queued at the STOP, a zone miss, a counted result left out) stated as the record held: 50 MSa/s and 100k from
// `:ACQuire:SRATe?`, `:ACQuire:MDEPth?` and the top bar, and the depth menu showing 100k as applied, over the record of
// 5 MSa/s and 10k on the screen; or, with no record held, the refused frame stated instead of the request's preview.
// While running, the latest frame of the request is still what is stated.
#[test]
fn stop_states_the_record_held_not_a_frame_the_screen_did_not_take() {
    let taken = (5e6, 10_000);
    for held in [true, false] {
        for case in [NotTaken::Queued, NotTaken::ZoneMiss, NotTaken::Counted] {
            let name = format!("{case:?} held={held}");
            let out: HwShared = Default::default();
            let s = screen(&out, Kind::Edge, false);
            let mut o = owner(Kind::Counted);
            let mut b = Board { ready: 1, counted_gate: true, ..Default::default() };
            {
                let mut screen = s.borrow_mut();
                if held {
                    drop(screen);
                    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{name}");
                    screen = s.borrow_mut();
                    screen.ui.step(0.02);
                    assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "{name}: running, its latest frame");
                }
                screen.edit(":STOP");
            }
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{name}");
            let mut screen = s.borrow_mut();
            for _ in 0..3 {
                screen.ui.step(0.02);
            }
            let records = screen.ui.counts.records;
            assert_eq!(records, u64::from(held), "{name}");
            let m = &mut screen.ui.m;
            if matches!(case, NotTaken::Counted) {
                (m.acq, m.avg_count, m.avg_hw) = (crate::model::AcqMode::Average, 2, true);
            }
            if matches!(case, NotTaken::ZoneMiss) {
                m.zones[0] = crate::zone::Zone {
                    src: FIXTURE_CHANNEL,
                    on: true,
                    inside: true,
                    pts: vec![(-7e-4, -1e-4), (1e-4, 0.1)],
                };
                b.flat_reads = b.reads.len() + 1;
            }
            screen.edit(":ACQ:MDEP 100k");
            if held {
                let saved = crate::store::parse_setup(&screen.ui.setup_text()).unwrap();
                assert_eq!(crate::model::mdepths()[saved.mdepth].1, 100_000);
                assert_eq!(stated_rate_depth(&mut screen), (taken, taken));
            }
            let preview = screen.ui.m.srate_depth();
            screen.edit(":SINGLE");
            drop(screen);
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{name}");
            let published = s.borrow().ui.src.hw_rate_depth().map(|(r, n)| (r, n as u64));
            assert_eq!(published, Some((50e6, 100_000)), "{name}: a frame of the current request");
            assert_ne!(published, Some(preview), "{name}");
            let mut screen = s.borrow_mut();
            if matches!(case, NotTaken::ZoneMiss) {
                screen.ui.step(0.02);
                assert!(lock(&out).queue.is_empty(), "{name}: taken and refused");
            }
            screen.edit(":STOP");
            drop(screen);
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{name}");
            let mut screen = s.borrow_mut();
            for _ in 0..3 {
                screen.ui.step(0.02);
            }
            assert_eq!((screen.ui.m.run, screen.ui.counts.records), (RunState::Stop, records), "{name}");
            if held {
                assert!(screen.ui.src.hw_rate_depth().is_some(), "{name}: the publication is still current");
                assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "{name}: the record held");
                assert_eq!(screen.ui.depth_shown(), "100k -> 10k", "{name}");
            } else {
                assert_eq!(stated_rate_depth(&mut screen), (preview, preview), "{name}: no record held");
            }
        }
    }
}

/// The owner's view of the request the screen published (`requested`, `requested_horizontal`).
fn owners_view(out: &HwShared, shape: ff::AcquisitionShape) -> ff::View {
    let g = lock(out);
    let w = requested(&g, shape).expect("a published request").vertical.unwrap();
    {
        let cells = cells_of(crate::board::mho::stray_ready(), &w);
        shape.view(&requested_horizontal(shape, &w, cells).unwrap(), w.processing, cells).unwrap()
    }
}

/// What the screen states for `v` as a preview: its rate and depth, and the
/// alias warning against the layout's ADC rate.
fn preview_of(v: &ff::View, shape: ff::AcquisitionShape) -> ((f64, u64), Option<f64>) {
    let alias = (!v.peak() && v.rate < shape.lane_mode().max_rate()).then_some(v.rate as f64 / 2.0);
    ((v.rate as f64, u64::from(v.depth)), alias)
}

// Break it catches (G-ACQ-70): the screen stating the model's choice of rate and depth for a request without a record
// of its own instead of the record the owner takes for it: 4 MSa/s for 5 MSa/s with CH1+CH4 at 200 us/div and 10k
// points, 400 MSa/s and 800k for Auto's 500 MSa/s and 1M there; Auto's prepared record above the unit's memory limit
// stated instead of the selector the screen holds it to (100k at 200 us/div with a limit of 999999); the settings
// before the screen's step stated unheld; the alias warning from the model's rate or the model's ADC rate, or shown in
// Peak; a layout, source or acquisition mode left out.
#[test]
fn a_request_without_a_record_states_the_owners_record() {
    use crate::model::{mdepths, tscales, AcqMode};
    let (mut cases, mut differ) = (0, 0);
    for memory in [None, Some([999_999; 3])] {
        crate::board::mho::test_own_memory(memory);
        for mask in 1u32..16 {
            for channel in (0..4).filter(|c| mask & (1 << c) != 0) {
                let shape = crate::board::mho::own_shape(mask, channel);
                crate::board::mho::test_own_hold(mask, channel);
                let out: HwShared = Default::default();
                let mut s = unstepped(&out, Kind::Edge);
                // Each grid point below is a fresh direct request on this layout.
                s.ui.m.set_trigger_wave(crate::model::WaveId::Ch(channel), false);
                s.ui.step(0.02);
                for acq in [AcqMode::Normal, AcqMode::Peak, AcqMode::Average, AcqMode::HiRes] {
                    for depth in [0, 1000, 10_000, 1_000_000, 10_000_000] {
                        for tdiv in [2e-6, 20e-6, 200e-6, 2e-3, 20e-3] {
                            let m = &mut s.ui.m;
                            m.mho_rate_held = false;
                            m.acq = acq;
                            m.mdepth = mdepths().iter().position(|d| d.1 == depth).unwrap();
                            m.tscale = tscales().iter().position(|&t| t == tdiv).unwrap();
                            (m.delay, m.trig_src) = (0.0, channel);
                            // Each point is a new request, independent of the preceding hold.
                            s.ui.requests = Default::default();
                            let unheld = (stated_rate_depth(&mut s), s.ui.alias_above());
                            s.ui.step(0.02);
                            let case = format!("mask {mask:#x} CH{} {acq:?} {depth} {tdiv} {memory:?}", channel + 1);
                            assert!(s.ui.src.hw_rate_depth().is_none() && s.ui.counts.records == 0, "{case}");
                            let v = owners_view(&out, shape);
                            let (own, alias) = preview_of(&v, shape);
                            assert_eq!(unheld, ((own, own), alias), "{case}: before the step's holds");
                            assert_eq!((stated_rate_depth(&mut s), s.ui.alias_above()), ((own, own), alias), "{case}");
                            differ += usize::from(own != s.ui.m.srate_depth());
                            cases += 1;
                            let pinned = match (mask, acq, depth, tdiv, memory) {
                                (9, AcqMode::Normal, 10_000, 200e-6, None) => Some((5e6, 10_000)),
                                (9, AcqMode::Normal, 0, 200e-6, None) => Some((500e6, 1_000_000)),
                                (8, AcqMode::Normal, 0, 200e-6, Some(_)) => Some((50e6, 100_000)),
                                _ => None,
                            };
                            if let Some(pinned) = pinned {
                                assert_eq!(own, pinned, "{case}");
                            }
                        }
                    }
                }
            }
        }
    }
    crate::board::mho::test_own_memory(None);
    assert!(differ > 0, "{differ} of {cases} cases where the model's choice differs");
}

/// The screen running on the inputs of `mask` (the fixture's vertical setting on each), triggered by the lowest of
/// them, its request published by one step, and the owner for them (`native_record::owner`).
fn screen_on(out: &HwShared, mask: u32) -> (Screen, Own) {
    let source = mask.trailing_zeros() as usize;
    crate::board::mho::test_own_hold(mask, source);
    let mut s = unstepped(out, Kind::Edge);
    let m = &mut s.ui.m;
    let fixture = m.ch[FIXTURE_CHANNEL].clone();
    for (c, k) in m.ch.iter_mut().enumerate() {
        (k.probe, k.offset, k.vscale, k.on) = (fixture.probe, fixture.offset, fixture.vscale, mask & (1 << c) != 0);
    }
    m.set_trigger_wave(crate::model::WaveId::Ch(source), false);
    s.ui.step(0.02);
    (s, super::native_record::owner(mask))
}

/// `line`'s answers as numbers.
fn numbers(s: &mut Screen, line: &str) -> (f64, u64) {
    let answer = String::from_utf8(s.scpi.exec_line(&mut s.ui, &s.cv, line)).unwrap();
    let n: Vec<f64> = answer.trim().split(';').map(|x| x.parse().unwrap()).collect();
    (n[n.len() - 2], n[n.len() - 1] as u64)
}

// Break it catches (G-ACQ-73): while running, a query after a setting (in its line, or in a later line before the
// screen's next step) answered from the previous request's latest frame, which counts as current until that step
// publishes the new request: High res or Average with Auto depth stated at another rate or depth than its Auto record
// (1M at 500 MSa/s at 200 us/div), Normal at 10k at 500 kSa/s for its 5 MSa/s, or a depth above the unit's memory
// limit (10M at a limit of 999999), or on four inputs Auto, 1k and 10k, at the frame's rate and depth (set apart from
// the preview here, so stating it fails at the setting); the query moving the request; the request's preview stated
// over a current frame of the request (only the frame can give its numbers), before a setting or once a frame of the
// new request came; one input or layout only.
#[test]
fn a_query_after_a_setting_states_the_request_the_step_publishes() {
    const QUERY: &str = ":ACQ:SRAT?;:ACQ:MDEP?";
    const NORMAL: &str = ":ACQ:TYPE NORM;:ACQ:MDEP 10K";
    const HRES: &str = ":ACQ:MDEP AUTO;:ACQ:TYPE HRES";
    // four inputs cover Normal only (High res and Average are held to it, no change of the request): depths instead
    const QUAD: u32 = 0b1111;
    for (memory, masks, edits) in [
        (
            None,
            &[0b0001, 0b0010, 0b0100, 0b1000, 0b1001, 0b0110][..],
            vec![HRES, NORMAL, ":ACQ:MDEP AUTO;:ACQ:TYPE AVER", NORMAL],
        ),
        (Some([999_999; 3]), &[0b0001, 0b0010, 0b0100, 0b1000, 0b1001, 0b0110][..], vec![":ACQ:MDEP 10M", NORMAL]),
        (None, &[QUAD][..], vec![":ACQ:MDEP AUTO", ":ACQ:MDEP 1K", NORMAL]),
    ] {
        // the screen's memory limit the owner's (the platform's limits are another model's in the tests)
        let memory = memory.unwrap_or(oos_hal::model::Limits::standard().max_mem);
        crate::board::mho::test_own_memory(Some(memory));
        for &mask in masks {
            for same_line in [true, false] {
                let out: HwShared = Default::default();
                let (mut s, mut o) = screen_on(&out, mask);
                o.unit_limits.max_mem = memory;
                let mut b = Board { mask: Some(mask), ready: 1, ..Default::default() };
                let mut before = s.ui.shown_rate_depth();
                for (k, &edit) in edits.iter().chain([&edits[0]]).enumerate() {
                    let case = format!("{} {mask:#06b} {edit} same_line={same_line}", memory[0]);
                    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
                    s.ui.step(0.02);
                    let frame = s.ui.src.hw_rate_depth().map(|(r, n)| (r, n as u64));
                    assert_eq!(frame, Some(before), "{case}: the owner's frame of the request");
                    assert_eq!(stated_rate_depth(&mut s), (before, before), "{case}: the latest frame");
                    let marked = (before.0 / 2.0, before.1 / 2);
                    lock(&out).frame.acq = (marked.0, marked.1 as usize);
                    assert_eq!(stated_rate_depth(&mut s), (marked, marked), "{case}: the frame, not the preview");
                    if k == edits.len() {
                        break;
                    }
                    let after = if same_line {
                        numbers(&mut s, &format!("{edit};{QUERY}"))
                    } else {
                        s.scpi_line(edit);
                        numbers(&mut s, QUERY)
                    };
                    assert!(s.ui.src.hw_rate_depth().is_some(), "{case}: the previous request's frame still current");
                    assert_ne!(after, marked, "{case}: not the previous request's frame");
                    assert_ne!(after, before, "{case}: another rate and depth");
                    let published = (s.ui.m.hw_stamp, lock(&out).mho_raw.revision);
                    assert_eq!(stated_rate_depth(&mut s), (after, after), "{case}: asked again");
                    assert_eq!((s.ui.m.hw_stamp, lock(&out).mho_raw.revision), published, "{case}: nothing moved");
                    s.ui.step(0.02);
                    assert!(lock(&out).mho_raw.revision > published.1, "{case}: a new request, published at the step");
                    assert_eq!(stated_rate_depth(&mut s), (after, after), "{case}: after the step");
                    if mask.count_ones() == 1 && edits.len() > 2 {
                        let pinned = match edit {
                            HRES => (500e6, 1_000_000),
                            NORMAL => (5e6, 10_000),
                            _ => (500e6, 1_000_000),
                        };
                        assert_eq!(after, pinned, "{case}: one input alone");
                    }
                    before = after;
                }
            }
        }
    }
    crate::board::mho::test_own_memory(None);
}

// Break it catches (G-ACQ-70): a remote session asking for the rate and depth in the line that changed the settings,
// before the screen's step holds them, answered with the settings as edited instead of the request the owner then
// takes: Average or High res chosen with Auto depth (each keeps Auto's record), a time base the depth does not cover as
// it stands, a depth above the layout's limit; the alias warning at the model's 2 MHz for the owner's 5 MSa/s, or shown
// in Peak, also in Peak as the holds leave it.
#[test]
fn a_query_in_the_editing_line_states_the_held_request() {
    use crate::model::AcqMode;
    const PAIR: u32 = 0b1001;
    for (mask, fast_1k, edit, want) in [
        (PAIR, false, ":ACQ:MDEP AUTO;:ACQ:TYPE AVER", (500e6, 1_000_000)),
        (PAIR, false, ":ACQ:MDEP AUTO;:ACQ:TYPE HRES", (500e6, 1_000_000)),
        (1, false, ":ACQ:MDEP 1K;:TIM:SCAL 5e-8", (500e6, 10_000)),
        (PAIR, false, ":ACQ:MDEP 1K;:TIM:SCAL 5e-8", (500e6, 10_000)),
        (1, true, ":ACQ:MDEP 1K;:TIM:SCAL 5e-8", (500e6, 1000)),
        (PAIR, true, ":ACQ:MDEP 1K;:TIM:SCAL 5e-8", (500e6, 1000)),
        (PAIR, false, ":ACQ:MDEP 100M;:TIM:SCAL 2e-2", (250e6, 50_000_000)),
    ] {
        crate::board::mho::test_fast_1k(fast_1k);
        crate::board::mho::test_own_hold(mask, 0);
        let shape = crate::board::mho::own_shape(mask, 0);
        let out: HwShared = Default::default();
        let mut s = unstepped(&out, Kind::Edge);
        s.ui.m.ch[0].on = true;
        s.ui.step(0.02);
        let answer =
            String::from_utf8(s.scpi.exec_line(&mut s.ui, &s.cv, &format!("{edit};:ACQ:SRAT?;:ACQ:MDEP?"))).unwrap();
        let numbers: Vec<f64> = answer.trim().split(';').map(|x| x.parse().unwrap()).collect();
        assert_eq!((numbers[0], numbers[1] as u64), want, "{edit}: before the step");
        s.ui.step(0.02);
        assert_eq!(preview_of(&owners_view(&out, shape), shape).0, want, "{edit}: the owner's request");
        assert_eq!(stated_rate_depth(&mut s), (want, want), "{edit}: after the step");
    }
    // the alias warning: half the owner's rate below the layout's ADC rate, none in Peak
    crate::board::mho::test_own_hold(PAIR, 0);
    let out: HwShared = Default::default();
    let mut s = unstepped(&out, Kind::Edge);
    s.ui.m.ch[0].on = true;
    s.ui.step(0.02);
    assert_eq!(s.ui.m.srate_depth().0 / 2.0, 2e6, "the model's warning");
    assert_eq!(s.ui.alias_above(), Some(2.5e6));
    s.ui.m.acq = AcqMode::Peak;
    assert_eq!(s.ui.alias_above(), None, "Peak");
    // three inputs: Peak is held to Normal, which decimates
    let quad = 0b1011;
    crate::board::mho::test_own_hold(quad, 0);
    let out: HwShared = Default::default();
    let mut s = unstepped(&out, Kind::Edge);
    s.ui.step(0.02);
    s.ui.m.acq = AcqMode::Peak;
    let v =
        preview_of(&owners_view(&out, crate::board::mho::own_shape(quad, 0)), crate::board::mho::own_shape(quad, 0));
    assert!(v.1.is_some(), "Normal decimates at 200 us/div");
    assert_eq!(s.ui.alias_above(), v.1, "Peak as the holds leave it");
}

/// How a playback of the history is left.
#[derive(Clone, Copy, Debug)]
enum Leave {
    /// CLEAR over it
    Clear,
    /// `:RUN` and `:STOP` in separate steps
    RunThenStop,
    /// `:RUN;:STOP` in one command line, before any step sees the RUN
    RunStopLine,
    /// entered while running (NAV_BACK) and left by the RUN/STOP key before the next step, which sees no start
    RunKeyUnseen,
    /// as `RunKeyUnseen`, by `:RUN`
    RunCommandUnseen,
    /// as `RunKeyUnseen`, by Force, which starts acquisition without the RUN path
    ForceUnseen,
}

/// The screen and the owner after a completed Single of 10k at 200 us/div, CLEAR and 100 us/div; running again when
/// `running`. The new request takes 10k at 10 MSa/s.
fn after_a_single(running: bool) -> Rc<RefCell<Screen>> {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    s.borrow_mut().edit(":SINGLE");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    {
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        screen.ui.step(0.02);
        assert_eq!((screen.ui.m.run, screen.ui.counts.records), (RunState::Stop, 1));
        assert_eq!(stated_rate_depth(&mut screen), ((5e6, 10_000), (5e6, 10_000)), "the Single held");
        screen.edit(":CLEar");
        assert_eq!(screen.lit(), (0, 0), "cleared");
        screen.edit(":TIM:SCAL 1e-4");
        if running {
            screen.edit(":RUN");
            assert_eq!(screen.ui.m.run, RunState::Run);
        }
    }
    s
}

// Break it catches (G-ACQ-72): a record of the history played back in STOP stated at the request's preview (the
// history keeps no frame), or at its projection on the screen (1.80 MSa/s and 3600), instead of the rate and depth it
// was taken at; the depth menu not marking the held depth below a deeper request. And the kept numbers outliving the
// playback: after CLEAR, after a RUN in the same command line as the STOP, or after a RUN given between two running
// steps around NAV_BACK, which no step sees as a start, each followed by STOP without a new record.
#[test]
fn a_history_record_states_the_rate_and_depth_it_was_taken_at() {
    let taken = (5e6, 10_000);
    for leave in [
        Leave::Clear,
        Leave::RunThenStop,
        Leave::RunStopLine,
        Leave::RunKeyUnseen,
        Leave::RunCommandUnseen,
        Leave::ForceUnseen,
    ] {
        let unseen = matches!(leave, Leave::RunKeyUnseen | Leave::RunCommandUnseen | Leave::ForceUnseen);
        let s = after_a_single(unseen);
        let preview = (10e6, 10_000);
        let mut screen = s.borrow_mut();
        if !unseen {
            assert_eq!(stated_rate_depth(&mut screen), (preview, preview), "{leave:?}: nothing held");
        }
        screen.ui.panel_key(crate::ui::key::NAV_BACK);
        assert_eq!(screen.ui.m.run, RunState::Stop, "{leave:?}: playback stops");
        assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "{leave:?}: the history record as taken");
        match leave {
            Leave::Clear => screen.edit(":CLEar"),
            Leave::RunThenStop => {
                screen.edit(":RUN");
                screen.edit(":STOP");
            }
            Leave::RunStopLine => screen.edit(":RUN;:STOP"),
            Leave::RunKeyUnseen | Leave::RunCommandUnseen | Leave::ForceUnseen => {
                match leave {
                    Leave::RunKeyUnseen => screen.ui.panel_key(crate::ui::key::RUNSTOP),
                    Leave::RunCommandUnseen => screen.scpi_line(":RUN"),
                    _ => screen.ui.panel_key(crate::ui::key::FORCE),
                }
                assert_eq!(screen.ui.m.run, RunState::Run, "{leave:?}");
                screen.ui.step(0.02);
                screen.edit(":STOP");
            }
        }
        screen.ui.step(0.02);
        assert_eq!((screen.ui.m.run, screen.ui.counts.records), (RunState::Stop, 1), "{leave:?}: no new record");
        assert_eq!(stated_rate_depth(&mut screen), (preview, preview), "{leave:?}: left, the preview");
    }
    // the depth menu names the request and marks only a held depth below it
    let s = after_a_single(false);
    let mut screen = s.borrow_mut();
    screen.ui.panel_key(crate::ui::key::NAV_BACK);
    assert_eq!(screen.ui.depth_shown(), "10k", "the request's depth, as held");
    screen.edit(":ACQ:MDEP 100k");
    assert_eq!(stated_rate_depth(&mut screen), (taken, taken), "a deeper request over the playback");
    assert_eq!(screen.ui.depth_shown(), "100k -> 10k");
}

// Break it catches: an unseeded wait mistaken for the acknowledgement of a later STOP, or seeding releasing it.
#[test]
fn an_empty_stop_before_the_screen_is_seeded_holds_the_owner() {
    let out: HwShared = Default::default();
    let mut screen = super::requests::unseeded(&out, Kind::Edge);
    screen.ui.step(0.02);
    assert!(!lock(&out).want.as_ref().unwrap().own_seeded, "not seeded");
    let s = Rc::new(RefCell::new(screen));
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    assert!(!armed(&b, 0));
    let mut fence = stop(&mut s.borrow_mut(), false);
    s.borrow_mut().ui.step(0.02);
    assert_eq!(fence.state(&mut s.borrow_mut()), OperationState::Pending);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    s.borrow_mut().ui.step(0.02);
    assert_eq!(fence.state(&mut s.borrow_mut()), OperationState::Complete);
    stays_held(&s, &mut o, &mut b, &out, "unseeded");
    crate::board::mho::test_own_seeded();
    stays_held(&s, &mut o, &mut b, &out, "seeded");
    assert!(b.reads.is_empty());
    s.borrow_mut().edit(":RUN");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    s.borrow_mut().ui.step(0.02);
    assert_eq!(s.borrow().ui.counts.records, 1);
}
