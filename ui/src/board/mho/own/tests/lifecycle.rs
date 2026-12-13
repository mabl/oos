// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The owner's lifecycle (G-ACQ-57): ready only after it took the board, and once it ends nothing it published or was
//! asked for reaches the screen or completes; what the screen accepted before stays.

use super::requests::{owner, screen, Kind, Screen};
use super::*;
use crate::model::RunState;
use crate::ui::OperationState;
use retained::Owner;

fn result_file(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("oos-mho-lifecycle-{name}-{}", std::process::id()))
}

fn fail_with(o: &mut Own, b: &mut Board, out: &HwShared, name: &str) {
    let path = result_file(name);
    fail(&mut o.session, Some(b), out, "mock watchdog failure", &path, || Ok(()), || Ok("mock supplies".into()));
    std::fs::remove_file(path).unwrap();
}

fn steps(s: &mut Screen) {
    for _ in 0..5 {
        s.ui.step(0.02);
    }
}

// Break it catches: a frame queued before a failure taken after it (as a record, as a Single's or a counted Average
// Single's completion), the rate and depth of the ended owner still shown, a pending Single or STOP left pending or
// reported complete, the trace accepted before the failure cleared.
#[test]
fn a_failed_owner_withdraws_its_frames_and_fails_what_was_asked_of_it() {
    use Kind::*;
    for (case, kind, single, publish, accept) in [
        ("run", Edge, false, true, false),
        ("held run", Edge, false, true, true),
        ("single", Edge, true, true, false),
        ("pending single", Edge, true, false, false),
        ("counted", Counted, true, true, false),
        ("pending stop", Edge, false, true, true),
        ("empty stop", Edge, false, false, false),
    ] {
        let out: HwShared = Default::default();
        let s = screen(&out, kind, single);
        let mut o = owner(kind);
        let mut b = Board { ready: 1, counted_gate: kind == Counted, ..Default::default() };
        if publish {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
            assert!(s.borrow().ui.src.hw_rate_depth().is_some(), "{case}");
        }
        let mut screen = s.borrow_mut();
        if accept {
            screen.ui.step(0.02);
            assert_eq!(screen.ui.counts.records, 1, "{case}");
        }
        let stopping = matches!(case, "pending stop" | "empty stop");
        if stopping {
            let Screen { ui, scpi, cv } = &mut *screen;
            scpi.exec_line(ui, cv, ":STOP");
        }
        let fence = screen.ui.scpi_operations();
        assert_eq!(
            fence.state(&screen.ui),
            if single || stopping { OperationState::Pending } else { OperationState::Complete },
            "{case}"
        );
        drop(screen);
        fail_with(&mut o, &mut b, &out, "fail");
        let g = lock(&out);
        assert!(g.queue.is_empty() && g.mho_raw.record.is_none(), "{case}");
        assert!(matches!(&g.mho_raw.owner, Owner::Ended(Err(why)) if why.contains("mock watchdog failure")), "{case}");
        assert!(g.mho_raw.own, "{case}: still the own path");
        drop(g);
        let mut screen = s.borrow_mut();
        steps(&mut screen);
        assert_eq!(screen.ui.counts.records, u64::from(accept), "{case}");
        assert_eq!(screen.lit().0 > 0, accept, "{case}: the accepted trace stays, nothing added");
        assert_eq!(screen.ui.m.run, RunState::Stop, "{case}");
        assert_eq!(screen.ui.src.hw_rate_depth(), None, "{case}");
        if single || stopping {
            assert_eq!(fence.state(&screen.ui), OperationState::Cancelled, "{case}");
        }
        // RUN and Single after the end arm nothing and complete nothing.
        for line in [":RUN", ":SINGLE"] {
            screen.scpi_line(line);
            let fence = screen.ui.scpi_operations();
            steps(&mut screen);
            assert_eq!(screen.ui.m.run, RunState::Stop, "{case}: {line}");
            if line == ":SINGLE" {
                assert_eq!(fence.state(&screen.ui), OperationState::Cancelled, "{case}: {line}");
            }
            assert!(lock(&out).want.is_none(), "{case}: {line} publishes no request");
        }
        assert_eq!(screen.ui.counts.records, u64::from(accept), "{case}");
    }
}

// Break it catches: terminal withdrawal completing a two-segment Single with the second candidate still queued,
// or taking the accepted trace away with the queue.
#[test]
fn failure_between_segments_keeps_the_first_but_cancels_the_set() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut screen = s.borrow_mut();
    screen.ui.m.segments = 2;
    screen.edit(":SINGLE");
    let fence = screen.ui.scpi_operations();
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    screen.ui.step(0.02);
    assert_eq!(fence.state(&screen.ui), OperationState::Pending);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    fail_with(&mut o, &mut b, &out, "segments");
    steps(&mut screen);
    assert_eq!(screen.ui.counts.records, 1);
    assert!(screen.lit().0 > 0);
    assert_eq!(fence.state(&screen.ui), OperationState::Cancelled);
    assert_eq!(lock(&out).mho_raw.single_trials, None);
}

// Break it catches: a page queued for the stopped record, or read while the owner ended, answered as a success; a
// final STOP request answered by an owner that ended; a new page accepted after the end.
#[test]
fn pages_and_the_final_stop_fail_once_the_owner_ends() {
    for in_flight in [false, true] {
        let out = shared(want_at(false, 0.0, 0.0));
        lock(&out).mho_raw.owner = Owner::Ready;
        let mut o = own();
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let (reply, result) = std::sync::mpsc::sync_channel(1);
        let record =
            retained::Record { seq: o.seq, slot: 0, view: o.view, shape: o.scope().shape, inputs: o.frame_settings() };
        {
            let mut g = lock(&out);
            (g.hold, g.final_req) = (true, 1);
            g.mho_raw.record = Some(record);
            let expires = std::time::Instant::now() + std::time::Duration::from_secs(3600);
            g.mho_raw.page = Some(retained::Page { seq: o.seq, channel: 3, range: 0..8, expires, reply });
        }
        if in_flight {
            let end = out.clone();
            b.after_read = Some(Box::new(move || retained::withdraw(&mut lock(&end))));
        } else {
            retained::withdraw(&mut lock(&out));
        }
        // an owner that ended before the pass ends there, one that ends in the read finishes its held pass
        let pass = if in_flight { Pass::Held } else { Pass::End };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), pass);
        assert_eq!(result.try_recv().unwrap().unwrap_err(), retained::ENDED, "in_flight={in_flight}");
        let mut g = lock(&out);
        assert_eq!(g.final_ack, 0, "in_flight={in_flight}: no final frame confirmed");
        g.mho_raw.record = Some(record);
        drop(g);
        assert!(retained::read(&out, record.seq, 3, 0..8).is_err(), "in_flight={in_flight}: no new page");
    }
}

// Break it catches: an owner reported ready from its launch, so that a refused lock still looks like a live owner; a
// refusal that withdraws nothing or leaves a waiting Single pending; a Single cancelled while the owner still starts.
#[test]
fn a_refused_lock_ends_a_starting_owner_without_touching_the_board() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, true);
    lock(&out).mho_raw.owner = Owner::Starting;
    let mut screen = s.borrow_mut();
    let fence = screen.ui.scpi_operations();
    steps(&mut screen);
    assert_eq!(fence.state(&screen.ui), OperationState::Pending, "a starting owner may still take the Single");
    assert_eq!(screen.ui.m.run, RunState::Run);
    drop(screen);
    run(&out, || Err("MHO900: synthetic lock refusal".into()));
    let g = lock(&out);
    assert_eq!(g.mho_raw.owner, Owner::Ended(Err("MHO900: synthetic lock refusal".into())));
    assert!(g.mho_raw.own && g.want.is_none() && g.status.contains("synthetic lock refusal"));
    drop(g);
    let mut screen = s.borrow_mut();
    steps(&mut screen);
    assert_eq!(fence.state(&screen.ui), OperationState::Cancelled);
    assert_eq!(screen.ui.m.run, RunState::Stop);
    assert_eq!(screen.ui.counts.records, 0);
}

// Break it catches: a frame the screen took out of the shared state before the owner ended, but accepted after it,
// drawn, kept or completing a Single (also a counted Average Single); the fast path drawing frames it drained before the
// end.
#[test]
fn a_frame_taken_before_the_end_is_not_accepted_after_it() {
    use std::{cell::RefCell, rc::Rc};
    for (kind, single, frames) in [(Kind::Edge, true, 1), (Kind::Counted, true, 1), (Kind::Edge, false, 3)] {
        let case = format!("{kind:?} single={single} frames={frames}");
        let out: HwShared = Default::default();
        let s = screen(&out, kind, single);
        let mut o = owner(kind);
        let mut b = Board { ready: frames, counted_gate: kind == Kind::Counted, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(frames), "{case}");
        let mut screen = s.borrow_mut();
        let fence = screen.ui.scpi_operations();
        let site = Rc::new(RefCell::new(None));
        let (ends, seen) = (out.clone(), site.clone());
        crate::wave::after_take(move |at| {
            *seen.borrow_mut() = Some(at);
            retained::withdraw(&mut lock(&ends));
        });
        screen.ui.step(0.02);
        let at = if frames > 1 { "drain" } else { "record" };
        assert_eq!(*site.borrow(), Some(at), "{case}: taken by the fast path for a batch, else by the record path");
        assert_eq!(screen.ui.counts.records, 0, "{case}");
        assert_eq!(screen.lit(), (0, 0), "{case}: nothing drawn");
        assert!(!single || fence.state(&screen.ui) != OperationState::Complete, "{case}");
        steps(&mut screen);
        assert_eq!(screen.ui.counts.records, 0, "{case}");
        assert_eq!(screen.ui.m.run, RunState::Stop, "{case}");
        if single {
            assert_eq!(fence.state(&screen.ui), OperationState::Cancelled, "{case}");
        }
    }
}

// Break it catches: a stored-reference or SIM session stopped or refused RUN and Single because the live owner ended.
#[test]
fn a_reference_session_runs_after_the_owner_ended() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    fail_with(&mut o, &mut b, &out, "reference");
    screen.ui.step(0.02);
    assert_eq!(screen.ui.m.run, RunState::Stop, "live: stopped");
    screen.ui.set_offline(true);
    for single in [false, true] {
        if single {
            screen.ui.m.set_sweep(crate::model::TrigMode::Single);
        }
        screen.ui.m.run = RunState::Run;
        steps(&mut screen);
        assert_eq!(screen.ui.m.run, RunState::Run, "single={single}: the session plays on");
    }
}

// Break it catches: an auto set-up cut short by the end left at its search settings (Peak, the wide scale, a fixed
// time base) for the next start to save, running, its receipt pending or complete, its measure-unit request left on.
#[test]
fn an_auto_set_up_ends_with_the_set_up_from_before_it() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Edge, false);
    let mut screen = s.borrow_mut();
    let before = (screen.ui.m.tscale, screen.ui.m.acq, screen.ui.m.ch[FIXTURE_CHANNEL].vscale);
    screen.edit(":AUToscale");
    let fence = screen.ui.scpi_operations();
    assert_eq!(fence.state(&screen.ui), OperationState::Pending);
    assert_ne!((screen.ui.m.tscale, screen.ui.m.acq), (before.0, before.1), "the search's settings");
    retained::withdraw(&mut lock(&out));
    steps(&mut screen);
    let m = &screen.ui.m;
    assert_eq!((m.tscale, m.acq, m.ch[FIXTURE_CHANNEL].vscale), before);
    assert_eq!(m.run, RunState::Stop);
    assert_eq!(fence.state(&screen.ui), OperationState::Cancelled);
    assert!(lock(&out).levels_want.is_none());
    assert!(std::ptr::eq(screen.ui.setup_model(), &screen.ui.m), "no search set-up kept for a restart");
}

// Break it catches: a failure whose RESULT line could not be written reported as if System info had it.
#[test]
fn a_failure_reports_a_result_file_it_could_not_write() {
    let out = shared(want(true, false));
    let (mut o, mut b) = (own(), Board::default());
    let path = result_file("missing-dir").join("result");
    fail(&mut o.session, Some(&mut b), &out, "mock failure", &path, || Ok(()), || Ok("off".into()));
    let g = lock(&out);
    assert!(matches!(&g.mho_raw.owner, Owner::Ended(Err(why)) if why.contains("System info's result file")));
}

/// An owner on its own thread, as `spawn` starts it, on the test board from `board`: until it ends, then its board's
/// log. The thread is the owner's (`Retained::thread`), for `retire` to join.
fn owner_thread(
    out: &HwShared,
    name: &'static str,
    board: fn() -> Board,
) -> std::sync::mpsc::Receiver<Vec<(char, u32, u32)>> {
    let (log, logged) = std::sync::mpsc::channel();
    let owned = out.clone();
    let thread = std::thread::spawn(move || {
        let (mut o, mut b) = (own(), board());
        let path = result_file(name);
        loop {
            match o.pass(&mut b, &owned, &mut ok) {
                Ok(Pass::End) => break release(&mut o.session, &mut b, &owned, &path, || Ok(())),
                Ok(_) => {}
                Err(e) => break fail(&mut o.session, Some(&mut b), &owned, &e, &path, || Ok(()), || Ok("off".into())),
            }
        }
        let _ = std::fs::remove_file(path);
        log.send(b.log).unwrap();
    });
    lock(out).mho_raw.thread = Some(thread);
    logged
}

// Break it catches: an exit that leaves the owner armed or waiting at the gate, a release that requests a supply or
// reports none of what it left on, a join without the owner's acknowledgement, the queued frames, rate and depth
// still there after the release, a board whose thread needs no release asked for one.
#[test]
fn an_orderly_exit_ends_a_waiting_owner_and_joins_its_thread() {
    let out = shared(want_at(false, 0.0, 0.0));
    {
        let mut g = lock(&out);
        (g.mho_raw.own, g.mho_raw.owner) = (true, Owner::Ready);
    }
    use crate::board::{board, Board as _};
    let logged = owner_thread(&out, "exit", || Board { never: true, ..Default::default() });
    while !lock(&out).status.contains("waiting for the trigger") {
        std::thread::yield_now();
    }
    let report = board().retire(&out).unwrap().unwrap();
    for part in ["the stop sequence was requested", "the hand-over released", SUPPLIES_ON] {
        assert!(report.contains(part), "{report}");
    }
    let log = logged.try_recv().expect("joined: the thread had ended");
    let arm = log.iter().rposition(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0).unwrap();
    assert!(log[arm..].iter().any(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN == 0), "stopped");
    assert!(!log.iter().any(|x| x.0 == 'c'), "nothing read");
    let g = lock(&out);
    assert!(g.mho_raw.thread.is_none() && g.queue.is_empty() && g.want.is_none());
    assert_eq!(g.mho_raw.owner, Owner::Ended(Ok(report.clone())));
    drop(g);
    assert_eq!(board().retire(&out), Some(Ok(report)), "a second exit reports the same release");
    lock(&out).mho_raw.own = false;
    assert_eq!(board().retire(&out), None, "the snapshot's thread is left as it was");
}

// Break it catches: an owner asked to end while it starts reported ready (or acquiring), a failure before the exit
// reported as an orderly release, a cleanup error or a stop the session refused reported as a success, a thread that
// ended without an acknowledgement or panicked reported as released.
#[test]
fn an_exit_reports_success_only_for_an_acknowledged_orderly_release() {
    // asked to end while it starts: never ready, released in order
    let out = shared(want_at(false, 0.0, 0.0));
    let (go, started) = std::sync::mpsc::channel::<()>();
    let owned = out.clone();
    let thread = std::thread::spawn(move || {
        started.recv().unwrap();
        let (mut o, mut b) = (own(), Board::default());
        assert!(!ready(&owned));
        release(&mut o.session, &mut b, &owned, &result_file("starting"), || Ok(()));
        let _ = std::fs::remove_file(result_file("starting"));
    });
    lock(&out).mho_raw.thread = Some(thread);
    retained::withdraw(&mut lock(&out));
    go.send(()).unwrap();
    assert!(retire(&out).unwrap().contains(SUPPLIES_ON));
    // failed before the exit: the failure, with its cleanup
    let out = shared(want(true, false));
    lock(&out).mho_raw.owner = Owner::Ready;
    let logged = owner_thread(&out, "failed", || Board { gate_after: 1, ready: 1, short: 2, ..Default::default() });
    logged.recv().unwrap();
    let why = retire(&out).unwrap_err();
    assert!(why.contains("returned 20014 bytes") && why.ends_with("; off"), "{why}");
    // a cleanup error: the hand-over not removed, or the session already disposed
    for disposed in [false, true] {
        let out = shared(want(true, false));
        let (mut o, mut b) = (own(), Board::default());
        if disposed {
            o.session.shutdown(None::<&mut Board>, || Ok("off".into())).unwrap();
        }
        retained::withdraw(&mut lock(&out));
        let path = result_file("cleanup");
        release(&mut o.session, &mut b, &out, &path, || {
            assert!(!disposed, "a refused stop must not leave a successful release record");
            Err("read-only".into())
        });
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(text.starts_with("RESULT: the screen's acquisition ended with errors: "), "{text}");
        let why = retire(&out).unwrap_err();
        assert!(why.contains(if disposed { "the stop: " } else { "read-only" }), "{why}");
        assert_eq!(why.contains(SUPPLIES_ON), !disposed, "{why}");
    }
    // no acknowledgement, or a panic
    for panics in [false, true] {
        let out = shared(want(true, false));
        lock(&out).mho_raw.thread = Some(std::thread::spawn(move || assert!(!panics, "synthetic owner panic")));
        let why = retire(&out).unwrap_err();
        assert!(why.contains(if panics { "panicked" } else { "without acknowledging" }), "{why}");
    }
}

// Break it catches: an orderly release shown as a failed start in System info, a release whose RESULT line could not
// be written reported as a success, an oos-ui that rcS starts again after an orderly exit taking anything, touching
// the board or reporting a failure (and with it, a failed exit status).
#[test]
fn an_orderly_release_is_no_failure_and_a_restart_after_it_takes_nothing() {
    use oos_hal::mho::acq;
    let out = shared(want(true, false));
    let (mut o, mut b) = (own(), Board::default());
    retained::withdraw(&mut lock(&out));
    let path = result_file("released");
    std::fs::write(&path, "WARNING: ADC 1 data line(s) 7 (8 taps)\nRESULT: acquiring CH4 (own start 1)\n").unwrap();
    release(&mut o.session, &mut b, &out, &path, || Ok(()));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(acq::start_failure(&text), None, "{text}");
    assert!(acq::start_release(&text).is_some_and(|r| r.contains(SUPPLIES_ON)), "{text}");
    assert_eq!(acq::start_warnings(&text).len(), 1, "the start's warning kept");
    assert!(retire(&out).is_ok());
    // the result file not written
    let out = shared(want(true, false));
    let (mut o, mut b) = (own(), Board::default());
    retained::withdraw(&mut lock(&out));
    release(&mut o.session, &mut b, &out, &result_file("no-dir").join("result"), || Ok(()));
    assert!(retire(&out).unwrap_err().contains("System info's result file"));
    // started again after it
    let out = shared(want(true, false));
    lock(&out).mho_raw.own = true;
    released_before(&out);
    let g = lock(&out);
    assert!(g.want.is_none() && g.queue.is_empty());
    drop(g);
    let report = retire(&out).unwrap();
    assert!(report.starts_with("nothing taken") && report.contains(SUPPLIES_ON), "{report}");
}

// Break it catches (G-ACQ-66): an owner failing while its overload observer's read is held that still shows Ready
// with its frame and record, or that holds the shared lock over the join.
#[test]
fn a_failure_withdraws_before_a_held_observer_read_is_joined() {
    let out: HwShared = Default::default();
    let _s = screen(&out, Kind::Edge, false);
    let mut o = owner(Kind::Edge);
    let mut b = Board { ready: 1, ..Default::default() };
    lock(&out).mho_raw.owner = Owner::Ready;
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    assert!(lock(&out).mho_raw.frame_revision.is_some() && !lock(&out).queue.is_empty());
    let (observer, hold, dropped, _) = super::super::overload::tests::held(true, false);
    let hold = hold.unwrap();
    let owned = out.clone();
    let failing = std::thread::spawn(move || withdraw_observed(&owned, observer));
    hold.stopped.recv().unwrap();
    {
        let g = lock(&out);
        assert_eq!(g.mho_raw.owner, Owner::Ending, "not Ready while the read is held");
        assert!(g.queue.is_empty() && g.mho_raw.record.is_none() && g.mho_raw.frame_revision.is_none());
    }
    assert!(!failing.is_finished(), "the join waits for the held read");
    hold.release.send(()).unwrap();
    failing.join().unwrap();
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    fail_with(&mut o, &mut b, &out, "observed");
    assert!(matches!(&lock(&out).mho_raw.owner, Owner::Ended(Err(why)) if why.contains("mock watchdog failure")));
}
