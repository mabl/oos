// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The exclusive fake writer runs outside both the acquisition owner and the sampler.
//! Synchronization controls the interleavings. Only the injected clock advances deadlines.

use super::*;
use crate::board::{mho::own::tests::blocked_read, HwShared};
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::thread::{self, JoinHandle};

// A deadlock guard only. No timing assertion depends on host scheduling.
fn receive<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(20)).expect("blocked test worker")
}

// Rendezvous inside a fake call. Dropping the sender also frees the worker on test failure.
fn gate() -> (impl FnOnce() + Send, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrive, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let pause = move || {
        arrive.send(()).unwrap();
        let _ = wait.recv();
    };
    (pause, entered, resume)
}

#[derive(Clone)]
struct Controller {
    state: Arc<Mutex<Supervisor>>,
    wake: mpsc::Sender<()>,
}

impl Controller {
    fn publish(&self, sink: &mut Vec<Generation>, g: Generation) {
        let mut s = self.state.lock().unwrap();
        s.deadlines();
        if s.accepts_result(g) {
            sink.push(g);
        }
    }

    fn update<T>(&self, action: impl FnOnce(&mut Supervisor) -> T) -> T {
        let result = action(&mut self.state.lock().unwrap());
        // Wakeups carry no command. The writer always checks current authority and priority.
        let _ = self.wake.send(());
        result
    }

    fn read(&self, ch: usize, detector: &mut Fake) {
        let (g, start) = {
            let s = self.state.lock().unwrap();
            (s.generation(ch), s.now)
        };
        let result = detector.read(ch);
        self.update(|s| s.sample(g, start, result));
    }

    fn tick(&self, ticks: u64) {
        self.update(|s| {
            s.now += ticks;
            s.deadlines();
        });
    }
}

struct Writer {
    controller: Controller,
    reports: mpsc::Receiver<Write>,
    thread: JoinHandle<()>,
}

impl Writer {
    fn start(write: impl FnMut(Write) -> bool + Send + 'static) -> Self {
        Self::with_barrier(|_| {}, write)
    }

    fn with_barrier(
        mut before: impl FnMut(Write) + Send + 'static,
        mut write: impl FnMut(Write) -> bool + Send + 'static,
    ) -> Self {
        let state = Arc::new(Mutex::new(Supervisor::new(15, 15)));
        let (wake, work) = mpsc::channel();
        let (report, reports) = mpsc::channel();
        let controller = Controller { state: state.clone(), wake };
        let thread = thread::spawn(move || {
            // Sending to the sole actuator commits the transaction. Only its
            // completion can block; the detector never waits for that reply.
            let (dispatch, transactions) = mpsc::channel();
            let (done, reply) = mpsc::channel();
            let actuator = thread::spawn(move || {
                for command in transactions {
                    done.send(write(command)).unwrap();
                }
            });
            'work: while work.recv().is_ok() {
                loop {
                    let preview = {
                        let mut s = state.lock().unwrap();
                        match s.next() {
                            Some(command) => command,
                            None if s.closing => break 'work,
                            None => break,
                        }
                    };
                    before(preview);
                    let command = {
                        let mut s = state.lock().unwrap();
                        if s.next() != Some(preview) {
                            continue;
                        }
                        let command = s.claim().unwrap();
                        dispatch.send(command).unwrap();
                        command
                    };
                    let ok = reply.recv().unwrap();
                    state.lock().unwrap().complete(command, ok);
                    report.send(command).unwrap();
                }
            }
            drop(dispatch);
            actuator.join().unwrap();
        });
        Self { controller, reports, thread }
    }

    fn engage(&self, ch: usize) -> Generation {
        let c = &self.controller;
        c.read(ch, &mut detector(Ok(false)));
        let request = c.update(|s| {
            assert!(s.submit(s.user_action(ch).unwrap()));
            s.generation(ch)
        });
        assert_eq!(receive(&self.reports), Write::Enter(request));
        c.read(ch, &mut detector(Ok(true)));
        let s = c.state.lock().unwrap();
        let g = s.generation(ch);
        assert!(s.accepts_result(g));
        g
    }

    fn finish(self) {
        self.controller.update(Supervisor::shutdown);
        self.thread.join().unwrap();
        assert!(self.reports.try_recv().is_err(), "unexpected extra transaction");
    }
}

#[test]
fn revocation_before_dispatch_sends_no_entry_or_return() {
    for reason in 0..4 {
        let (pause, entered, resume) = gate();
        let mut held = Some(pause);
        let writer = Writer::with_barrier(move |_| held.take().unwrap()(), |_| panic!("revoked dispatch"));
        let c = &writer.controller;
        c.update(|s| queue(s, 1));
        receive(&entered);
        match reason {
            0 => c.update(Supervisor::shutdown),
            1 => c.update(Supervisor::monitor_lost),
            2 => c.read(1, &mut detector(Err("read".into()))),
            _ => {
                c.tick(FRESH - 1);
                c.read(1, &mut detector(Ok(false)));
                c.tick(1);
            }
        }
        assert_eq!(c.state.lock().unwrap().lines[1].phase, Phase::Idle);
        resume.send(()).unwrap();
        writer.finish();
    }
}

#[test]
fn a_result_checked_before_revocation_cannot_commit_after_it() {
    let writer = Writer::start(|_| true);
    let c = &writer.controller;
    let g = writer.engage(1);
    let mut published = Vec::new();
    c.publish(&mut published, g);
    assert_eq!(published, [g]);
    c.read(1, &mut detector(Ok(false)));
    c.publish(&mut published, g);
    assert_eq!(published, [g]);
    assert_eq!(receive(&writer.reports), Write::Release(1));
    writer.finish();
}

#[test]
fn release_supersedes_a_selected_adjustment_and_preserves_other_inputs() {
    let (pause, entered, resume) = gate();
    let mut held = Some(pause);
    let writer = Writer::with_barrier(
        move |w| {
            if matches!(w, Write::Adjust(g) if g.ch == 0) {
                held.take().unwrap()();
            }
        },
        |_| true,
    );
    let c = &writer.controller;
    let stale = writer.engage(0);
    let kept = writer.engage(1);
    c.update(|s| {
        s.ordinary[0] = Some(stale);
        s.ordinary[1] = Some(kept);
    });
    receive(&entered);
    c.read(0, &mut detector(Ok(false)));
    resume.send(()).unwrap();
    assert_eq!(receive(&writer.reports), Write::Release(0));
    assert_eq!(receive(&writer.reports), Write::Adjust(kept));
    c.update(Supervisor::shutdown);
    assert_eq!(receive(&writer.reports), Write::Release(1));
    writer.finish();
}

#[derive(Clone, Copy)]
enum Block {
    C2h,
    Bar,
    Ui,
}

#[test]
fn release_completes_inside_a_blocked_transfer_counter_read_or_ui_lock() {
    for block in [Block::C2h, Block::Bar, Block::Ui] {
        for publish_first in [true, false] {
            blocked_publication(block, publish_first);
        }
    }
}

fn blocked_publication(block: Block, publish_first: bool) {
    let (hold, dispatched, finish) = gate();
    let mut held = Some(hold);
    let writer = Writer::start(move |w| {
        if matches!(w, Write::Release(_)) {
            held.take().unwrap()();
        }
        true
    });
    let c = writer.controller.clone();
    let g = writer.engage(1);
    let (pause, entered, resume) = gate();
    let shared = HwShared::default();
    // In-memory stand-in for the session's exclusive lock. The board and UI
    // mutex are inaccessible to the fake writer for the duration of the call.
    let board = Arc::new(Mutex::new(()));
    let worker = {
        let board = board.clone();
        let out = shared.clone();
        let controller = c.clone();
        thread::spawn(move || {
            let _session = board.lock().unwrap();
            match block {
                Block::Ui => {
                    let _ui = out.lock().unwrap();
                    pause();
                }
                Block::Bar | Block::C2h => blocked_read(&out, matches!(block, Block::Bar), Box::new(pause)),
            }
            // A late capture, page, counter or Single result carries the old generation.
            let mut sink = Vec::new();
            controller.publish(&mut sink, g);
            sink
        })
    };
    receive(&entered);
    assert!(board.try_lock().is_err());
    assert_eq!(shared.try_lock().is_ok(), matches!(block, Block::C2h));
    c.read(1, &mut detector(Ok(false)));
    receive(&dispatched);
    assert!(!worker.is_finished());
    let publish = || {
        resume.send(()).unwrap();
        assert!(worker.join().unwrap().is_empty());
    };
    let report = || {
        finish.send(()).unwrap();
        assert_eq!(receive(&writer.reports), Write::Release(1));
    };
    if publish_first {
        publish();
        assert_eq!(c.state.lock().unwrap().lines[1].phase, Phase::Returning(0));
        report();
    } else {
        report();
        publish();
    }
    assert_eq!(c.state.lock().unwrap().lines[1].phase, Phase::Reported);
    writer.finish();
}

#[test]
fn the_deadline_thread_revokes_during_a_stalled_detector_read() {
    let writer = Writer::start(|_| true);
    let g = writer.engage(0);
    let (pause, entered, resume) = gate();
    let sampler = {
        let c = writer.controller.clone();
        thread::spawn(move || {
            let mut sensor = detector(Ok(true));
            let mut held = Some(pause);
            sensor.script = Box::new(move |_, _| {
                held.take().unwrap()();
                (Ok(true), US)
            });
            c.read(0, &mut sensor);
        })
    };
    receive(&entered);
    let clock = writer.controller.clone();
    thread::spawn(move || clock.tick(FRESH)).join().unwrap();
    assert_eq!(receive(&writer.reports), Write::Release(0));
    assert!(!sampler.is_finished());
    resume.send(()).unwrap();
    sampler.join().unwrap();
    {
        let s = writer.controller.state.lock().unwrap();
        assert!(!s.accepts_result(g));
        assert_eq!(s.lines[0].phase, Phase::Reported);
        assert_eq!(s.lines[0].fault, Some(Fault::Stale));
        assert_eq!(s.lines[0].sample, None);
    }
    writer.finish();
}

#[test]
fn blocked_entry_or_return_is_terminal_even_if_the_late_write_reports_success() {
    for entry in [true, false] {
        let (pause, entered, resume) = gate();
        let mut held = Some(pause);
        let writer = Writer::start(move |write| {
            if matches!(write, Write::Enter(_)) == entry {
                held.take().unwrap()();
            }
            true
        });
        let c = &writer.controller;
        if entry {
            c.update(|s| queue(s, 2));
        } else {
            writer.engage(2);
            c.read(2, &mut detector(Ok(false)));
        }
        receive(&entered);
        c.update(Supervisor::shutdown);
        c.tick(WRITE - 1);
        c.update(Supervisor::shutdown);
        assert!(!c.state.lock().unwrap().terminal);
        c.tick(1);
        {
            let s = c.state.lock().unwrap();
            assert!(s.terminal && s.lines[2].unknown);
            assert_eq!(s.exit(), Exit::Uncertain);
            assert!(s.busy.is_some());
            assert_eq!(s.lines[2].fault, Some(if entry { Fault::Writer } else { Fault::Fall }));
        }
        resume.send(()).unwrap();
        if entry {
            assert!(matches!(receive(&writer.reports), Write::Enter(_)));
        }
        assert_eq!(receive(&writer.reports), Write::Release(2));
        c.update(|s| {
            assert!(s.terminal && s.lines[2].unknown);
            assert_eq!(s.exit(), Exit::Uncertain);
            assert_eq!(s.lines[2].phase, Phase::Reported);
            assert!(!s.acknowledge(2, true));
        });
        writer.finish();
    }
}

#[test]
fn shutdown_dispatches_the_return_before_joining_a_blocked_owner() {
    let (pause, entered, resume) = gate();
    let mut held = Some(pause);
    let writer = Writer::start(move |write| {
        if matches!(write, Write::Release(_)) {
            held.take().unwrap()();
        }
        true
    });
    writer.engage(2);
    let (hold_owner, owner_waiting, free_owner) = gate();
    let owner = thread::spawn(hold_owner);
    receive(&owner_waiting);
    let state = writer.controller.state.clone();
    let (joining, joined) = mpsc::channel();
    let close = thread::spawn(move || {
        writer.controller.update(Supervisor::shutdown);
        assert_eq!(receive(&writer.reports), Write::Release(2));
        assert_eq!(writer.controller.state.lock().unwrap().exit(), Exit::WritesReported);
        joining.send(()).unwrap();
        owner.join().unwrap();
        writer.finish();
    });
    receive(&entered);
    assert_eq!(state.lock().unwrap().exit(), Exit::Pending);
    assert!(joined.try_recv().is_err());
    resume.send(()).unwrap();
    receive(&joined);
    assert!(!close.is_finished());
    free_owner.send(()).unwrap();
    close.join().unwrap();
}

#[test]
fn shutdown_and_a_concurrent_fault_request_exactly_one_return() {
    let writer = Writer::start(|_| true);
    let g = writer.engage(3);
    let start = Arc::new(Barrier::new(2));
    let fault = {
        let c = writer.controller.clone();
        let start = start.clone();
        thread::spawn(move || {
            start.wait();
            c.read(3, &mut detector(Ok(false)));
        })
    };
    let close = {
        let c = writer.controller.clone();
        thread::spawn(move || {
            start.wait();
            c.update(Supervisor::shutdown);
        })
    };
    assert_eq!(receive(&writer.reports), Write::Release(3));
    close.join().unwrap();
    fault.join().unwrap();
    assert!(!writer.controller.state.lock().unwrap().accepts_result(g));
    writer.finish();
}
