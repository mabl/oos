// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The acquisition thread's orderly end before oos-ui exits or the panel's MCU powers off or restarts (G-ACQ-57):
//! `Board::retire` asks the owner to end, joins its thread and reads its acknowledgement. The join may wait for as
//! long as the owner takes, so it runs on a worker of its own (`Retirement::start`), and every exit path waits for that
//! worker only until a deadline: the device's close among its other workers (`shutdown::close`, `Retirement::pending`),
//! the other paths and a power action for the close's wait (`Retirement::wait`).
//!
//! The release counts as confirmed only once the worker has returned an acknowledged release, or that nothing needed
//! one. A worker that did not start, panicked, returned a failure, or had not returned by the deadline leaves it
//! unconfirmed: oos-ui then exits with a failed status (`exit_status`) and the panel's MCU is not asked to power off or
//! restart. Each wait's verdict is fixed by what that wait saw: a worker it left running stays unconfirmed for it,
//! also when the worker returns right after; a later wait for the same release may see it acknowledged. A worker left
//! running past its deadline keeps its own share of the acquisition's state until the process ends. One that did not
//! start is no release asked: a later exit or power action asks again (`started`).

use crate::shutdown;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What `Board::retire` returns: None where the board's thread needs no release, Err where its release failed or
/// could not be confirmed.
pub type Outcome = Option<Result<String, String>>;

/// The name the close gives the worker while it runs, and in its log when it is left running.
const NAME: &str = "acquisition-release";

/// How long an exit path other than the device's close, or a power action, waits for the release: the close's wait for
/// its workers (`shutdown::DEVICE`).
pub const WAIT: Duration = shutdown::DEVICE.join;

/// What became of the release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// nothing needed a release
    NotNeeded,
    /// acknowledged: what the owner left
    Released(String),
    /// failed, or not acknowledged: why
    Unconfirmed(String),
}

impl Verdict {
    /// Whether oos-ui may report success and the panel's MCU may power off or restart.
    pub fn confirmed(&self) -> bool {
        !matches!(self, Verdict::Unconfirmed(_))
    }

    /// The verdict in the log; whether it is confirmed.
    pub fn log(&self) -> bool {
        match self {
            Verdict::NotNeeded => {}
            Verdict::Released(report) => eprintln!("oos-ui: the acquisition was released: {}", report),
            Verdict::Unconfirmed(why) => eprintln!("oos-ui: the acquisition's release is not confirmed: {}", why),
        }
        self.confirmed()
    }
}

enum State {
    /// the worker runs; joined once it has returned
    Running(JoinHandle<Outcome>),
    Ended(Verdict),
    /// the worker did not start: why
    Unstarted(String),
}

/// The release, asked once: its worker, and its verdict once the worker has returned. Clones share it.
#[derive(Clone)]
pub struct Retirement(Arc<Mutex<State>>);

impl Retirement {
    /// `retire` (`Board::retire` with a clone of the acquisition's shared state) on a worker of its own, started now.
    /// A worker that does not start leaves the release unconfirmed.
    pub fn start(retire: impl FnOnce() -> Outcome + Send + 'static) -> Retirement {
        let spawned = std::thread::Builder::new().name(NAME.into()).spawn(retire);
        Retirement::of(spawned)
    }

    fn of(spawned: std::io::Result<JoinHandle<Outcome>>) -> Retirement {
        let state = match spawned {
            Ok(worker) => State::Running(worker),
            Err(e) => State::Unstarted(format!("its worker did not start: {}", e)),
        };
        Retirement(Arc::new(Mutex::new(state)))
    }

    /// Whether the worker has returned, without waiting for it; one that has is joined, and its outcome kept.
    fn ended(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let State::Running(worker) = &*state {
            if !worker.is_finished() {
                return false;
            }
        }
        let gone = Verdict::Unconfirmed("its worker was lost".into()).into();
        *state = match std::mem::replace(&mut *state, gone) {
            State::Running(worker) => verdict(worker.join()).into(),
            ended => ended,
        };
        true
    }

    /// Whether its worker started: false only for a release whose worker could not be started, which is then asked
    /// again on a later exit or power action.
    pub fn started(&self) -> bool {
        !matches!(&*self.0.lock().unwrap_or_else(PoisonError::into_inner), State::Unstarted(_))
    }

    /// The release for `shutdown::close` to wait for, among the other workers and until the same deadline; its verdict
    /// is `after_close`'s.
    pub fn pending(&self) -> shutdown::Pending {
        let me = self.clone();
        shutdown::Pending::new(NAME, move || me.ended())
    }

    /// The verdict of a wait that left its worker running (`left`), or saw it return: one left running is
    /// unconfirmed, whatever it does after the wait gave up on it.
    fn after(&self, left: bool) -> Verdict {
        if left {
            return Verdict::Unconfirmed("not acknowledged by the deadline; its worker is left running".into());
        }
        match &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            State::Ended(v) => v.clone(),
            State::Unstarted(why) => Verdict::Unconfirmed(why.clone()),
            State::Running(_) => Verdict::Unconfirmed("not seen to end by its wait".into()),
        }
    }

    /// The verdict of the close (`shutdown::close`) that waited for `pending`, by the workers it left running
    /// (`Report::left`).
    pub fn after_close(&self, left: &[String]) -> Verdict {
        self.after(left.iter().any(|name| name == NAME))
    }

    /// Waits for the worker until `deadline`, never longer (`shutdown::wait`): its verdict as this wait saw it.
    pub fn wait(&self, deadline: Instant) -> Verdict {
        let left = shutdown::wait(vec![self.pending()], deadline);
        self.after(!left.is_empty())
    }

    /// `wait`, given up as soon as `stop` says so (SIGTERM or SIGINT during a power action): None then, whether or not
    /// the worker has returned, and the release is left to the close.
    pub fn wait_unless(&self, deadline: Instant, stop: impl Fn() -> bool + 'static) -> Option<Verdict> {
        let (me, stopped) = (self.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
        let seen = stopped.clone();
        let pending = shutdown::Pending::new(NAME, move || {
            seen.set(stop());
            seen.get() || me.ended()
        });
        let left = shutdown::wait(vec![pending], deadline);
        (!stopped.get()).then(|| self.after(!left.is_empty()))
    }
}

impl From<Verdict> for State {
    fn from(v: Verdict) -> State {
        State::Ended(v)
    }
}

/// The verdict of a worker that has returned or unwound.
fn verdict(joined: std::thread::Result<Outcome>) -> Verdict {
    match joined {
        Ok(None) => Verdict::NotNeeded,
        Ok(Some(Ok(report))) => Verdict::Released(report),
        Ok(Some(Err(why))) => Verdict::Unconfirmed(why),
        Err(_) => Verdict::Unconfirmed("its worker panicked; the release's outcome is unknown".into()),
    }
}

/// The exit status: `code`, but 1 instead of a success when the acquisition's release is not confirmed. A failed
/// status of its own (the memory recovery's) stays.
pub fn exit_status(code: i32, released: bool) -> i32 {
    if code == 0 && !released {
        1
    } else {
        code
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    /// Longer than any deadline here: a wait that is not bounded shows as one that takes this long.
    const STUBBORN: Duration = Duration::from_secs(20);
    const SHORT: Duration = Duration::from_millis(150);

    /// A release that returns `outcome` once told to, or after `STUBBORN`.
    fn held(outcome: Outcome) -> (Retirement, mpsc::Sender<()>) {
        let (go, gate) = mpsc::channel::<()>();
        let r = Retirement::start(move || {
            let _ = gate.recv_timeout(STUBBORN);
            outcome
        });
        (r, go)
    }

    /// Waits, unbounded but checked, until the worker has returned.
    fn settle(r: &Retirement) {
        let t = Instant::now();
        while !r.ended() {
            assert!(t.elapsed() < STUBBORN, "the worker did not return");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // Break it catches: an exit path that joins the owner on its own thread, so a stuck join holds oos-ui (and a
    // power action) past every deadline; or a stuck release reported as a success.
    #[test]
    fn a_stuck_release_never_holds_the_exit_and_is_not_confirmed() {
        let (r, go) = held(Some(Ok("released".into())));
        let t = Instant::now();
        assert!(!r.ended(), "asking whether it ended does not wait");
        assert!(t.elapsed() < SHORT, "{:?}", t.elapsed());
        let v = r.wait(Instant::now() + SHORT);
        assert!(t.elapsed() >= SHORT && t.elapsed() < STUBBORN / 4, "{:?}", t.elapsed());
        assert!(matches!(&v, Verdict::Unconfirmed(why) if why.contains("deadline")), "{:?}", v);
        assert!(r.started());
        drop(go);
    }

    /// A display nobody looks at; `restore` lets the release return while the close restores it, as a worker may.
    struct Restoring(Option<mpsc::Sender<()>>);

    impl shutdown::Display for Restoring {
        fn close(self) {}
        fn restore(&mut self) {
            if let Some(go) = self.0.take() {
                go.send(()).unwrap();
            }
        }
        fn keep_open(self) {}
    }

    const BOUNDS: shutdown::Bounds = shutdown::Bounds { flush: Duration::from_millis(50), join: SHORT };

    // Break it catches: a release the close left running, which returns while the displays are restored (after the
    // close gave up on it, before its verdict is read), counted as a success for the exit that did not wait for it; or
    // the close waiting past its deadline for it.
    #[test]
    fn a_release_acknowledged_after_the_close_gave_up_on_it_is_not_confirmed_for_that_close() {
        let (r, go) = held(Some(Ok("released".into())));
        let report = shutdown::close(&BOUNDS, |_| {}, || vec![r.pending()], Restoring(Some(go)), None);
        assert_eq!(report.left, [NAME]);
        assert!(report.took >= SHORT && report.took < STUBBORN / 4, "{:?}", report.took);
        assert!(report.released, "the release uses no display buffer");
        settle(&r);
        assert!(!r.after_close(&report.left).confirmed(), "the close left it running");
        // a later, separate wait for the same release sees it acknowledged
        assert_eq!(r.wait(Instant::now() + SHORT), Verdict::Released("released".into()));
    }

    // Break it catches: a standalone wait that gives up at its deadline, then reads the state again and finds the
    // release returned in between.
    #[test]
    fn a_wait_s_verdict_is_what_that_wait_saw() {
        let (r, go) = held(Some(Ok("released".into())));
        let left = shutdown::wait(vec![r.pending()], Instant::now() + SHORT);
        go.send(()).unwrap();
        settle(&r);
        assert!(!r.after(!left.is_empty()).confirmed());
        assert_eq!(r.after(false), Verdict::Released("released".into()));
    }

    #[test]
    fn an_acknowledged_release_is_confirmed_within_the_deadline() {
        let (r, go) = held(Some(Ok("stopped; supplies left on".into())));
        go.send(()).unwrap();
        let t = Instant::now();
        let v = r.wait(Instant::now() + STUBBORN);
        assert!(t.elapsed() < STUBBORN / 4, "it ended with the worker, not at the deadline: {:?}", t.elapsed());
        assert_eq!(v, Verdict::Released("stopped; supplies left on".into()));
        assert!(v.confirmed() && v.log());
        let nothing = Retirement::start(|| None);
        assert_eq!(nothing.wait(Instant::now() + STUBBORN), Verdict::NotNeeded);
        // and through the close
        let (r, go) = held(Some(Ok("released".into())));
        go.send(()).unwrap();
        let report = shutdown::close(&BOUNDS, |_| {}, || vec![r.pending()], Restoring(None), None);
        assert!(report.left.is_empty());
        assert_eq!(r.after_close(&report.left), Verdict::Released("released".into()));
    }

    // Break it catches: a failed release, a worker that panicked or one that never started taken for a success; or a
    // worker that never started kept as the release, so no later exit asks again.
    #[test]
    fn a_failed_panicked_or_unstarted_release_is_not_confirmed() {
        let (failed, go) = held(Some(Err("the release record was not written".into())));
        go.send(()).unwrap();
        assert_eq!(
            failed.wait(Instant::now() + STUBBORN),
            Verdict::Unconfirmed("the release record was not written".into())
        );
        assert!(failed.started(), "a failed release is not asked twice");
        let panicked = Retirement::start(|| panic!("a release's panic (expected by the test)"));
        let v = panicked.wait(Instant::now() + STUBBORN);
        assert!(matches!(&v, Verdict::Unconfirmed(why) if why.contains("panicked")), "{:?}", v);
        assert!(panicked.started());
        let unstarted = Retirement::of(Err(std::io::Error::other("no threads left")));
        assert!(unstarted.ended(), "nothing to wait for");
        assert!(!unstarted.started(), "asked again later");
        let t = Instant::now();
        let v = unstarted.wait(Instant::now() + STUBBORN);
        assert!(t.elapsed() < STUBBORN / 4);
        assert!(!v.log());
        assert!(matches!(&v, Verdict::Unconfirmed(why) if why.contains("did not start")), "{:?}", v);
        assert!(!unstarted.after_close(&[]).confirmed());
    }

    // Break it catches: a signal during a power action's wait that leaves oos-ui waiting there until the deadline,
    // then again in the close, past `oos-update`'s SIGKILL; or a power action taken on a release that returned as the
    // signal came.
    #[test]
    fn a_stop_ends_a_power_action_s_wait_at_once_and_leaves_the_release_to_the_close() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let (r, go) = held(Some(Ok("released".into())));
        let t = Instant::now();
        std::thread::spawn(|| {
            std::thread::sleep(SHORT);
            STOP.store(true, Ordering::SeqCst);
        });
        assert_eq!(r.wait_unless(Instant::now() + STUBBORN, || STOP.load(Ordering::SeqCst)), None);
        assert!(t.elapsed() >= SHORT && t.elapsed() < STUBBORN / 4, "{:?}", t.elapsed());
        go.send(()).unwrap();
        assert_eq!(r.wait(Instant::now() + STUBBORN), Verdict::Released("released".into()), "the close's wait");
        let done = Retirement::start(|| Some(Ok("released".into())));
        settle(&done);
        assert_eq!(done.wait_unless(Instant::now() + STUBBORN, || true), None, "no action once stopped");
        let v = done.wait_unless(Instant::now() + STUBBORN, || false);
        assert_eq!(v, Some(Verdict::Released("released".into())));
        let (stuck, _go) = held(Some(Ok("released".into())));
        let v = stuck.wait_unless(Instant::now() + SHORT, || false).unwrap();
        assert!(!v.confirmed(), "{:?}", v);
    }

    // Break it catches: a release that is not confirmed reported to rcS or a script as a success, or a status of its
    // own (the memory recovery's) replaced.
    #[test]
    fn an_unconfirmed_release_never_exits_with_success() {
        assert_eq!(exit_status(0, true), 0);
        assert_eq!(exit_status(0, false), 1);
        let memory = oos_system::memory::RECOVERY_EXIT_CODE;
        assert_eq!((exit_status(memory, false), exit_status(memory, true), exit_status(3, false)), (memory, memory, 3));
    }
}
