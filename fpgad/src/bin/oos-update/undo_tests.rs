// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The way back from a kexec start that did not jump (`back`), on a fake system whose calls fail as a test says.

use super::*;
use std::cell::{Cell, RefCell};

/// Logs every call; call `i` (counted from 0) fails when bit `i` of `fails` is set.
#[derive(Default)]
struct Fake {
    fails: u32,
    calls: Cell<u32>,
    log: RefCell<Vec<String>>,
}

impl Fake {
    fn call(&self, what: String) -> Result<(), String> {
        let i = self.calls.get();
        self.calls.set(i + 1);
        self.log.borrow_mut().push(what.clone());
        if self.fails & 1 << i != 0 {
            return Err(format!("{} broke", what));
        }
        Ok(())
    }
}

impl Undo for Fake {
    fn unload(&self) -> Result<(), String> {
        self.call("unload".into())
    }
    fn reopen(&self) -> Result<(), String> {
        self.call("reopen".into())
    }
    fn clear(&self, event: &str) -> Result<(), String> {
        self.call(format!("clear {}", event))
    }
    fn bind_display(&self) -> Result<(), String> {
        self.call("bind".into())
    }
    fn ip(&self, args: &[&str]) -> Result<(), String> {
        self.call(format!("ip {}", args.join(" ")))
    }
    fn ui_marker(&self) -> Result<(), String> {
        self.call("marker".into())
    }
    fn ui_loop(&self) -> Result<(), String> {
        self.call("loop".into())
    }
}

/// The steps' names and the calls they make, in the order of the way back with the system stopped.
const STOPPED: [(&str, &str); 9] = [
    ("unload the kernel", "unload"),
    ("reopen /oos", "reopen"),
    ("clear the handoff", "clear failed"),
    ("bind the display", "bind"),
    ("link eth0 up", "ip link set dev eth0 up"),
    ("link usb0 up", "ip link set dev usb0 up"),
    ("route default via 192.0.2.1 dev eth0", "ip route replace default via 192.0.2.1 dev eth0"),
    ("remove /tmp/oos-ui.off", "marker"),
    ("start oos-ui-loop", "loop"),
];

fn quiet() -> Quiet {
    Quiet {
        links: vec!["eth0".into(), "usb0".into()],
        routes: vec!["default via 192.0.2.1 dev eth0".into()],
        display: true,
        ui: LOOPED,
    }
}

/// oos-ui ran in rcS's loop before the kexec start, as on every ordinary start.
const LOOPED: UiBefore = UiBefore { off: false, looped: true };

// Break it catches: a way back that ends at its first failure (a link left down, oos-ui never started again), one
// that drops a failure without a report or with Ok, a report without the step's name, or steps out of today's order
// (the handoff cleared before /oos is writable again, oos-ui started before its marker is gone)
#[test]
fn every_undo_step_runs_and_each_failure_is_reported_by_name_in_order() {
    let q = quiet();
    for fails in 0..1u32 << STOPPED.len() {
        let f = Fake { fails, ..Fake::default() };
        let mut reports = Vec::new();
        let back = back(&f, "failed", true, Some(&q), |l| reports.push(l.to_string()));
        let calls: Vec<&str> = STOPPED.iter().map(|s| s.1).collect();
        assert_eq!(*f.log.borrow(), calls, "fails {:09b}", fails);
        let failed: Vec<_> = STOPPED.iter().enumerate().filter(|(i, _)| fails & 1 << i != 0).map(|(_, s)| s).collect();
        let want: Vec<String> = failed.iter().map(|(n, c)| format!("undo {}: {} broke", n, c)).collect();
        assert_eq!(reports, want, "fails {:09b}", fails);
        let entries: Vec<String> = STOPPED
            .iter()
            .enumerate()
            .filter(|(i, _)| fails & 1 << i != 0)
            .map(|(i, (n, c))| format!("#{} {}: {} broke", i + 1, n, c))
            .collect();
        match back {
            Ok(()) => assert!(entries.is_empty(), "fails {:09b}", fails),
            Err(e) => assert_eq!(e, format!("undo failed in {} of its steps: {}", entries.len(), entries.join("; "))),
        }
    }
}

// Break it catches: a way back that brings back what was not stopped (oos-ui started again next to a warm restart),
// or reopens /oos that was never closed
#[test]
fn the_way_back_brings_back_only_what_was_stopped() {
    for (reopen, want) in [(false, vec!["unload", "clear refused"]), (true, vec!["unload", "reopen", "clear refused"])]
    {
        let f = Fake { fails: 1, ..Fake::default() };
        let mut reports = Vec::new();
        let back = back(&f, "refused", reopen, None, |l| reports.push(l.to_string()));
        assert_eq!(*f.log.borrow(), want);
        assert_eq!(reports, ["undo unload the kernel: unload broke"]);
        assert_eq!(back.unwrap_err(), "undo failed in 1 of its steps: #1 unload the kernel: unload broke");
    }
    // a display left bound and no link down: nothing of them to bring back
    let q = Quiet { links: Vec::new(), routes: Vec::new(), display: false, ui: LOOPED };
    let f = Fake::default();
    assert_eq!(back(&f, "failed", true, Some(&q), |_| panic!("nothing failed")), Ok(()));
    assert_eq!(*f.log.borrow(), ["unload", "reopen", "clear failed", "marker", "loop"]);
}

// Break it catches: a way back that starts oos-ui kept off by hand (`/tmp/oos-ui.off` before the start), or starts
// rcS's loop where none ran (an oos-ui started by hand, or none)
#[test]
fn the_way_back_puts_oos_ui_back_as_it_ran() {
    for (off, looped, want) in [
        (true, true, vec!["unload", "reopen", "clear failed"]),
        (true, false, vec!["unload", "reopen", "clear failed"]),
        (false, false, vec!["unload", "reopen", "clear failed", "marker"]),
    ] {
        let q = Quiet { links: Vec::new(), routes: Vec::new(), display: false, ui: UiBefore { off, looped } };
        let f = Fake::default();
        assert_eq!(back(&f, "failed", true, Some(&q), |_| panic!("nothing failed")), Ok(()));
        assert_eq!(*f.log.borrow(), want, "off {} looped {}", off, looped);
    }
}

// Break it catches: a failed warm restart whose notice replaces the one before it (the undo steps that failed no
// longer named), no forced restart after a failed orderly one, or a power-cycle request after a restart that worked
#[test]
fn a_failed_warm_restart_keeps_the_notice_before_it() {
    let said = "Update abc: the kexec start failed (ping); nothing installed, restarting; undo failed in 1 of its \
                steps: reopen /oos";
    for (works, calls, power_cycle) in [
        ([true, true], vec![false], false),
        ([false, true], vec![false, true], false),
        ([false, false], vec![false, true], true),
    ] {
        let mut tried = Vec::new();
        let n = restart_notice(said, |force| {
            tried.push(force);
            works[usize::from(force)]
        });
        assert_eq!(tried, calls);
        assert_eq!(n.is_some(), power_cycle, "works {:?}: {:?}", works, n);
        if let Some(n) = n {
            assert!(n.starts_with(said), "{}", n);
            assert!(n.ends_with("; warm restart failed: power-cycle the scope, acquisition stays off"), "{}", n);
        }
    }
}

/// `oos-data-close reopen` answers `reopen`, the unclean mark is there or not, the remount answers `remount`; every
/// call is logged.
struct Card {
    reopen: Result<String, String>,
    unclean: bool,
    remount: Result<(), String>,
    log: RefCell<Vec<&'static str>>,
}

impl Reopen for Card {
    fn data_reopen(&self) -> Result<String, String> {
        self.log.borrow_mut().push("reopen");
        self.reopen.clone()
    }
    fn unclean(&self) -> bool {
        self.log.borrow_mut().push("unclean?");
        self.unclean
    }
    fn remount(&self) -> Result<(), String> {
        self.log.borrow_mut().push("remount");
        self.remount.clone()
    }
    fn open_marks(&self) {
        self.log.borrow_mut().push("open marks");
    }
}

// Break it catches: the remount fallback after an unclean close (a failed kexec start that makes /oos writable
// again although the close was not clean), a fallback remount that leaves the closing marks behind (oos-usb mounts
// no stick for the rest of the boot), or an unclean refusal the way back does not report
#[test]
fn an_unclean_close_is_not_reopened_by_the_fallback() {
    let refused = || Err::<String, _>("oos-data-close: /oos not made writable: the close was not clean".to_string());
    let card = |reopen, unclean, remount| Card { reopen, unclean, remount, log: RefCell::new(Vec::new()) };
    // a clean reopen: oos-data-close removed the marks itself
    let c = card(Ok("oos-data-close: /oos writable again".into()), false, Err("not asked".into()));
    assert_eq!(reopen_data(&c), Ok(()));
    assert_eq!(*c.log.borrow(), ["reopen"]);
    // unclean: no remount, the marks stay, Err says why
    let c = card(refused(), true, Ok(()));
    let e = reopen_data(&c).unwrap_err();
    assert_eq!(*c.log.borrow(), ["reopen", "unclean?"], "no remount after an unclean close");
    assert!(
        e.contains("the close was not clean") && e.ends_with("stays read only until the next start, which reports it")
    );
    // another failure: the remount, and the marks go as with a clean reopen
    let c = card(Err("oos-data-close: /oos not made writable".into()), false, Ok(()));
    assert_eq!(reopen_data(&c), Ok(()));
    assert_eq!(*c.log.borrow(), ["reopen", "unclean?", "remount", "open marks"]);
    // both failed: both named, the marks stay
    let c = card(Err("reopen broke".into()), false, Err("remount broke".into()));
    assert_eq!(reopen_data(&c), Err("reopen broke; remount broke".into()));
    assert_eq!(*c.log.borrow(), ["reopen", "unclean?", "remount"]);
}
