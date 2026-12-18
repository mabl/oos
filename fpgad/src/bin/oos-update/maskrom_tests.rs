// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The restart into the mask ROM when it does not happen (`restart_to_maskrom`), with stand-ins for the watcher,
//! oos-ui, `oos-data-close` and the kernel: no restart without a closed /oos, and what ran before runs again.

use super::*;
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ui {
    /// rcS's loop runs oos-ui
    Looping,
    /// kept off by hand (`/tmp/oos-ui.off`)
    Off,
    /// stopped by `stop_ui`
    Stopped,
}

/// /oos and the closing marks as `oos-data-close` leaves them, with `reopen_data`'s steps (`Reopen`) on them.
struct Data {
    writable: Cell<bool>,
    /// `/tmp/oos-closing` (and oos-usb's answer): no stick is mounted while it is there
    closing: Cell<bool>,
    /// `/tmp/oos-data.unclean`: a stick only detached
    unclean: bool,
    /// a remount to read-write works
    remounts: bool,
}

impl Reopen for Data {
    fn data_reopen(&self) -> Result<String, String> {
        if self.unclean {
            return Err("oos-data-close: /oos not made writable: the close was not clean".into());
        }
        self.remount().map_err(|_| "oos-data-close: /oos not made writable".to_string())?;
        self.open_marks();
        Ok("oos-data-close: /oos writable again".into())
    }
    fn unclean(&self) -> bool {
        self.unclean
    }
    fn remount(&self) -> Result<(), String> {
        if !self.remounts {
            return Err("mount -o remount,rw /oos: exit status: 32".into());
        }
        self.writable.set(true);
        Ok(())
    }
    fn open_marks(&self) {
        self.closing.set(false);
    }
}

struct Fake {
    watcher: bool,
    ui: Ui,
    loops_started: u32,
    /// what `oos-data-close close` answers; it sets the closing mark either way, and /oos is read only after a close
    /// that worked
    close: Result<String, String>,
    data: Data,
    calls: Vec<&'static str>,
}

impl Fake {
    fn new(ui: Ui, close: Result<&str, &str>) -> Fake {
        let close = close.map(str::to_string).map_err(str::to_string);
        let data = Data { writable: Cell::new(true), closing: Cell::new(false), unclean: false, remounts: true };
        Fake { watcher: false, ui, loops_started: 0, close, data, calls: Vec::new() }
    }
    /// /oos writable and no closing mark left: oos-usb mounts a stick again
    fn open(&self) -> bool {
        self.data.writable.get() && !self.data.closing.get()
    }
}

impl MaskromSteps for Fake {
    fn judging(&mut self) -> bool {
        self.watcher
    }
    fn stop_ui(&mut self) -> UiBefore {
        self.calls.push("stop_ui");
        let before = UiBefore { off: self.ui == Ui::Off, looped: self.ui == Ui::Looping };
        self.ui = Ui::Stopped;
        before
    }
    fn close(&mut self) -> Result<String, String> {
        self.calls.push("close");
        self.data.closing.set(true);
        if self.close.is_ok() {
            self.data.writable.set(false);
        }
        self.close.clone()
    }
    fn restart(&mut self) -> String {
        self.calls.push("restart");
        "returned -1: Operation not permitted".into()
    }
    fn reopen(&mut self) -> Result<(), String> {
        self.calls.push("reopen");
        reopen_data(&self.data)
    }
    fn restore_ui(&mut self, before: UiBefore) {
        self.calls.push("restore_ui");
        match before.restore() {
            (_, true) => {
                self.loops_started += 1;
                self.ui = Ui::Looping;
            }
            (false, false) => self.ui = Ui::Off,
            (true, false) => {}
        }
    }
    fn say(&mut self, _: &str) {}
}

/// Break it catches: a /oos that stayed writable restarted anyway, with whatever was still to be written; and a
/// failed close that left its closing mark behind, so that oos-usb mounted no stick for the rest of the start.
#[test]
fn a_failed_close_never_restarts_and_puts_everything_back() {
    let mut f = Fake::new(Ui::Looping, Err("oos-data-close: stick none, /oos still writable (busy)"));
    let why = restart_to_maskrom(&mut f);
    assert!(why.contains("/oos not closed") && why.contains("busy") && !why.contains("reopen"), "{}", why);
    assert_eq!(f.calls, ["stop_ui", "close", "reopen", "restore_ui"]);
    assert_eq!((f.ui, f.loops_started), (Ui::Looping, 1));
    assert!(f.open(), "the closing mark stayed");
}

/// Break it catches: a failed close after a stick was only detached made /oos writable again (the next start must
/// see the card as the close left it), or the reopen's refusal went unsaid.
#[test]
fn a_failed_unclean_close_leaves_oos_as_it_is_and_says_so() {
    let mut f = Fake::new(Ui::Looping, Err("oos-data-close: stick detached, /oos still writable (busy)"));
    f.data.unclean = true;
    let why = restart_to_maskrom(&mut f);
    assert!(why.contains("not restarted; reopen /oos: ") && why.contains("the close was not clean"), "{}", why);
    assert!(why.ends_with("stays read only until the next start, which reports it"), "{}", why);
    assert_eq!(f.calls, ["stop_ui", "close", "reopen", "restore_ui"]);
    assert!(f.data.closing.get(), "the marks stay after an unclean close");
    assert_eq!((f.ui, f.loops_started), (Ui::Looping, 1));
}

#[test]
fn a_refused_restart_reopens_oos_and_puts_the_ui_back() {
    let mut f = Fake::new(Ui::Looping, Ok("oos-data-close: stick none, /oos read only"));
    let why = restart_to_maskrom(&mut f);
    assert!(why.contains("failed") && why.contains("keeps running") && !why.contains("reopen"), "{}", why);
    assert_eq!(f.calls, ["stop_ui", "close", "restart", "reopen", "restore_ui"]);
    assert_eq!((f.ui, f.loops_started), (Ui::Looping, 1));
    assert!(f.open());
}

/// Break it catches: a /oos left read only after a refused restart, not said.
#[test]
fn a_failed_reopen_is_named_and_the_ui_still_comes_back() {
    for (unclean, said) in [(true, "the close was not clean"), (false, "remount,rw /oos")] {
        let mut f = Fake::new(Ui::Looping, Ok("closed"));
        f.data.unclean = unclean;
        f.data.remounts = false;
        let why = restart_to_maskrom(&mut f);
        assert!(why.contains("keeps running; reopen /oos: oos-data-close: ") && why.contains(said), "{}", why);
        assert_eq!(f.calls, ["stop_ui", "close", "restart", "reopen", "restore_ui"]);
        assert_eq!((f.ui, f.loops_started), (Ui::Looping, 1));
        assert!(!f.data.writable.get() && f.data.closing.get());
    }
}

/// Break it catches: an oos-ui kept off by hand came back after a restart that did not happen.
#[test]
fn an_ui_kept_off_stays_off() {
    for close in [Err("busy"), Ok("closed")] {
        let mut f = Fake::new(Ui::Off, close);
        restart_to_maskrom(&mut f);
        assert_eq!((f.ui, f.loops_started), (Ui::Off, 0), "{:?}", f.calls);
    }
}

/// Break it catches: stopping oos-ui while the watcher judges the start would count as the start's failure.
#[test]
fn a_start_still_judged_is_left_alone() {
    let mut f = Fake::new(Ui::Looping, Ok("closed"));
    f.watcher = true;
    let why = restart_to_maskrom(&mut f);
    assert!(why.contains("watcher"), "{}", why);
    assert!(f.calls.is_empty(), "{:?}", f.calls);
    assert_eq!((f.ui, f.loops_started), (Ui::Looping, 0));
}

#[test]
fn restore_starts_the_loop_only_when_it_ran() {
    assert_eq!(UiBefore { off: false, looped: true }.restore(), (true, true));
    assert_eq!(UiBefore { off: false, looped: false }.restore(), (true, false));
    assert_eq!(UiBefore { off: true, looped: true }.restore(), (false, false));
    assert_eq!(UiBefore { off: true, looped: false }.restore(), (false, false));
}
