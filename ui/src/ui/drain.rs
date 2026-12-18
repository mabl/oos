// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Closing the card (docs/boot.md, "Closing the card"): Power off and Restart first drain the storage owners of the
//! screen. From the tap on, new writes are refused: the WLAN page, the self-calibration, the held save of the control
//! FIFO, and the writers of the frame loop (a screenshot, the Save actions, the logger, `SAVES`); a calibration still
//! measuring is cancelled, as its Cancel does, and a running log ends. The action goes to the main loop (which flushes
//! the startup setup and runs `oos-data-close close`, main.rs) once every admitted write has its result and oos-usb has
//! answered for the stick, or after `BOUND` of real time, whatever the frame rate. A drain that gave up is written to
//! `/oos/oos-close.report` and marked unclean for `oos-data-close`, which then does not make /oos writable again; the
//! next start reports the file once and removes it. Settings changed after the tap (system.conf, the greeting's mark)
//! stay in RAM; the automatic setup writer promotes nothing, and its last flush is bounded (startup_store.rs). Owners
//! still out when the action is handed on at the bound are told so (`Closing::handed`) and write nothing from their
//! next card access on; a write already begun cannot be stopped.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the drain waits for the owners and oos-usb: real time, not the screen's clock, which moves at most 0.2 s
/// a frame.
pub(super) const BOUND: Duration = Duration::from_secs(5);
/// The actions that write a file in the frame loop: refused once close has begun. A screenshot asked for in another
/// way (a key, the control FIFO, the web page) is dropped in `close_poll`, before the main loop would save it.
const SAVES: [Item; 11] = [
    Item::StoreCsv,
    Item::StorePng,
    Item::StoreBin,
    Item::StoreSaveSetup,
    Item::StoreFfSave,
    Item::Shot,
    Item::BodeSave,
    Item::DecExport,
    Item::SearchSave,
    Item::RefExport,
    Item::MaskSave,
];
/// The report on the card for the next start; `oos-data-close` adds a stick it had to detach.
const REPORT: &str = "oos-close.report";
/// The start-up toast's part when a closing mark of a failed close is kept at start.
const KEPT: &str = "card writes refused, USB sticks unmounted until the next start";

/// Where the drain's marks go. None in `cargo test` unless a test sets them.
pub(super) struct Dirs {
    /// RAM: `oos-closing` (oos-usb mounts nothing new), oos-usb's answer `oos-usb.closed`, `oos-data.unclean`
    pub tmp: PathBuf,
    /// the data partition, when it is there: the report
    pub data: Option<PathBuf>,
    /// the mount table, to see whether the card came back writable after a power action that did not come
    pub mounts: PathBuf,
    /// oos-usb runs on this system and answers
    pub usb: bool,
}

#[derive(Default, Debug, PartialEq, Clone, Copy)]
enum Phase {
    /// writes are admitted
    #[default]
    Open,
    /// close began at this time (`Clock`) for this action: no new writes
    Draining(PowerAction, Instant),
    /// the action is with the main loop
    Handed,
    /// the power did not go and the card did not come back cleanly (an unclean close, a failed reopen, or a close that
    /// left /oos writable): no writes until the next start
    Shut,
}

/// The drain's clock: `Instant::now`, a fake one in tests.
#[derive(Clone, Copy)]
pub(super) struct Clock(pub(super) fn() -> Instant);

impl Default for Clock {
    fn default() -> Clock {
        Clock(Instant::now)
    }
}

#[derive(Default)]
pub(super) struct Closing {
    phase: Phase,
    pub(super) clock: Clock,
    pub(super) dirs: Option<Dirs>,
    /// the last close's report was looked for (once per start)
    looked: bool,
    /// the held save of the control FIFO (`holdsave S`): its result once written
    held: Option<Receiver<std::io::Result<()>>>,
    /// a settings change was kept in RAM since close began, and the log says so
    kept: bool,
    /// the action is handed on, to `oos-data-close close`: the owners' threads check it before they write the card
    /// (the held save, the WLAN save) and skip the write. Cleared only by a clean return to Open.
    handed: Arc<AtomicBool>,
    /// the action was handed on from a shut screen (`close_begin`): one the main loop does not send leaves it shut
    from_shut: bool,
}

impl Ui {
    /// Close has begun: owners refuse new writes.
    pub(super) fn closing(&self) -> bool {
        self.close.phase != Phase::Open
    }

    /// Close has begun: `what` is refused, on the screen and in the log ("Shutting down: ..."). False while writes
    /// are admitted.
    pub(super) fn close_refuses(&mut self, what: &str) -> bool {
        if !self.closing() {
            return false;
        }
        eprintln!("oos-ui: shutting down: {}", what);
        self.toast(&format!("Shutting down: {}", what));
        true
    }

    /// Close has begun: a settings change (`what`) is kept in RAM and not written; the log says so once. False while
    /// writes are admitted.
    pub(super) fn close_keeps(&mut self, what: &str) -> bool {
        if !self.closing() {
            return false;
        }
        if !std::mem::replace(&mut self.close.kept, true) {
            eprintln!("oos-ui: shutting down: {} kept in RAM, not written (also later changes)", what);
        }
        true
    }

    /// What an owner's thread checks right before it writes the card: set once the action is handed on.
    pub(super) fn close_handed(&self) -> Arc<AtomicBool> {
        self.close.handed.clone()
    }

    /// `activate` of `it`: refused when it is one of `SAVES` and close has begun.
    pub(super) fn close_refuses_save(&mut self, it: Item) -> bool {
        SAVES.contains(&it) && self.close_refuses("not saved")
    }

    /// Power off or Restart was chosen: the drain begins (`close_poll` hands the action on).
    pub(super) fn close_begin(&mut self, a: PowerAction) {
        // the device loop can take the tap before its first frame: the marks need their places first, and a closing
        // mark an earlier run left after a failed close shuts the screen
        self.close_look();
        if self.close.phase == Phase::Shut {
            // nothing can have been admitted since: the main loop tries the action again
            self.close.phase = Phase::Handed;
            self.close.from_shut = true;
            self.power.action = Some(a);
            return;
        }
        if self.closing() {
            return;
        }
        let t = (self.close.clock.0)();
        self.close.phase = Phase::Draining(a, t);
        let d = self.close.dirs.as_ref();
        startup_store::gate(startup_store::Gate::Closing {
            until: t + BOUND,
            report: d.and_then(|d| Some(d.data.as_ref()?.join(REPORT))),
            unclean: d.map(|d| d.tmp.join("oos-data.unclean")),
        });
        self.cal_close();
        self.log_stop("Shutting down: log ended");
        if let Some(d) = &self.close.dirs {
            let _ = std::fs::remove_file(d.tmp.join("oos-usb.closed"));
            if d.usb {
                let _ = std::fs::write(d.tmp.join("oos-closing"), "");
            }
            if let Some(data) = &d.data {
                // replaced by the result of the drain; left behind only when it never came
                let _ = crate::store::write(&data.join(REPORT), b"begun\n");
            }
        }
        // nothing to wait for: handed on at once
        self.close_drain(a, t);
    }

    /// The owners whose admitted writes have no result yet.
    fn close_open(&mut self) -> Vec<&'static str> {
        if let Some(rx) = &self.close.held {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                r => {
                    eprintln!("oos-ui: held save: {:?}", r.map(|r| r.map_err(|e| e.to_string())));
                    self.close.held = None;
                }
            }
        }
        let open = [
            ("WLAN save", self.wlan_saving()),
            ("self-cal", self.cal_owned()),
            ("held save", self.close.held.is_some()),
        ];
        open.into_iter().filter(|o| o.1).map(|o| o.0).collect()
    }

    /// Once per start, from the first frame or the first close, whichever comes first: where the marks go, the last
    /// close's report, and a closing mark an earlier run of oos-ui left behind (`close_leftover`).
    fn close_look(&mut self) {
        if self.close.looked {
            return;
        }
        self.close.looked = true;
        if !cfg!(test) {
            let data = crate::sysconf::data_partition().then(|| PathBuf::from("/oos"));
            let usb = Path::new("/bin/oos-usb").exists();
            self.close.dirs = Some(Dirs { tmp: "/tmp".into(), data, mounts: "/proc/mounts".into(), usb });
        }
        let Some(d) = self.close.dirs.as_ref() else {
            return;
        };
        let report = d.data.as_deref().and_then(last_report);
        let mark = close_leftover(d, report.as_ref().is_some_and(|r| r.1));
        let mut say = Vec::new();
        if let Some((r, _)) = &report {
            eprintln!("oos-ui: last shutdown: {}", r);
            say.push(format!("Last power-off: {}", r));
        }
        if let Some((kept, line)) = mark {
            eprintln!("oos-ui: {}", line);
            if kept {
                // as after a power action that did not come in the run before
                self.close_settle(true);
                say.push(KEPT.into());
            }
        }
        if !say.is_empty() {
            self.toast(&say.join("; "));
        }
    }

    /// Each frame: the last close's report once, a screenshot asked for after close began, and the drain.
    pub(super) fn close_poll(&mut self) {
        self.close_look();
        // the main loop saves a screenshot after the frame (`chores`), before it takes the action: once the stick is
        // unmounted, its path would be the bare mount point in RAM
        if self.closing() && self.asks.shot.is_some() {
            self.asks.shot = None;
            self.close_refuses("screenshot not saved");
        }
        if self.closing() && self.asks.report.take().is_some() {
            self.close_refuses("report not saved");
        }
        match self.close.phase {
            Phase::Draining(a, since) => self.close_drain(a, since),
            // the main loop took the action and the screen still runs: the power did not go
            Phase::Handed if self.power.action.is_none() => {
                // `oos-data-close close` makes the mark and only a clean reopen removes it: still there, the close
                // failed and left /oos writable (main.rs then only synced)
                let shut = self
                    .close
                    .dirs
                    .as_ref()
                    .is_some_and(|d| not_reopened(d, d.tmp.join("oos-closing").exists()).is_some());
                self.close_settle(shut);
                if shut {
                    eprintln!("oos-ui: power did not go; writes stay refused until the next start");
                } else if let Some(d) = &self.close.dirs {
                    // also where no reopen ran (RAM only): oos-usb mounts again
                    let _ = std::fs::remove_file(d.tmp.join("oos-closing"));
                    let _ = std::fs::remove_file(d.tmp.join("oos-usb.closed"));
                }
            }
            _ => {}
        }
    }

    /// The main loop did not send the action it was handed (the acquisition's release is not confirmed, or oos-ui is
    /// ending): no close of the card ran. Writes are admitted again and oos-usb mounts again (its marks removed), unless
    /// the state is unclean on its own: the screen was shut before the action (a close that did not come back), or the
    /// drain or the setup flush gave up (`oos-data.unclean`, the card's report kept); then writes stay refused until the
    /// next start, as after a close that did not come back. Only for an action handed on and taken by the main loop.
    pub fn close_cancel(&mut self) {
        if self.close.phase != Phase::Handed || self.power.action.is_some() {
            return;
        }
        let unclean = self.close.dirs.as_ref().is_some_and(|d| d.tmp.join("oos-data.unclean").exists());
        let shut = self.close.from_shut || unclean;
        self.close_settle(shut);
        if shut {
            eprintln!("oos-ui: power action not sent; writes stay refused until the next start");
        } else {
            eprintln!("oos-ui: power action not sent; writes are admitted again");
            if let Some(d) = &self.close.dirs {
                let _ = std::fs::remove_file(d.tmp.join("oos-closing"));
                let _ = std::fs::remove_file(d.tmp.join("oos-usb.closed"));
            }
        }
    }

    /// The card did not come back from a close (`shut`): writes stay refused until the next start; else they are
    /// admitted again.
    fn close_settle(&mut self, shut: bool) {
        self.close.from_shut = false;
        self.close.phase = if shut { Phase::Shut } else { Phase::Open };
        startup_store::gate(if shut { startup_store::Gate::Shut } else { startup_store::Gate::Open });
        self.close.kept &= shut;
        // owners write again after a clean return
        self.close.handed.store(shut, Ordering::SeqCst);
    }

    fn close_drain(&mut self, a: PowerAction, since: Instant) {
        let mut open = self.close_open();
        let usb = self.close.dirs.as_ref().filter(|d| d.usb).map(|d| d.tmp.join("oos-usb.closed"));
        let answered = usb.as_ref().is_none_or(|p| std::fs::read_to_string(p).is_ok_and(|t| !t.trim().is_empty()));
        let waited = (self.close.clock.0)().saturating_duration_since(since);
        if (!open.is_empty() || !answered) && waited < BOUND {
            return;
        }
        if !answered {
            open.push("USB stick (no answer from oos-usb)");
        }
        let d = self.close.dirs.as_ref();
        if open.is_empty() {
            eprintln!("oos-ui: storage drained in {:.1} s", waited.as_secs_f64());
            if let Some(data) = d.and_then(|d| d.data.as_ref()) {
                let _ = std::fs::remove_file(data.join(REPORT));
            }
        } else {
            let open = open.join(", ");
            eprintln!("oos-ui: storage drain gave up after {:.1} s: {} not finished", waited.as_secs_f64(), open);
            if let Some(d) = d {
                let _ = std::fs::write(d.tmp.join("oos-data.unclean"), "");
                if let Some(data) = &d.data {
                    let _ = crate::store::write(&data.join(REPORT), format!("not finished: {}\n", open).as_bytes());
                }
            }
        }
        // an owner still out writes nothing from its next card access on
        self.close.handed.store(true, Ordering::SeqCst);
        self.close.phase = Phase::Handed;
        self.power.action = Some(a);
    }

    /// `holdsetup S` (control FIFO, a check on the unit): the startup setup writer's next write waits `S` seconds
    /// first, so the flush of a power action can be held past the bound.
    pub fn hold_setup(&mut self, secs: f64) {
        startup_store::hold(secs);
    }

    /// `holdsave S` (control FIFO, a check on the unit): an admitted save that takes `S` seconds, then writes
    /// `oos-holdsave.txt` on the card. Refused once close has begun.
    pub fn hold_save(&mut self, secs: f64) {
        let Some(data) = self.close.dirs.as_ref().and_then(|d| d.data.clone()) else {
            return eprintln!("oos-ui: held save: no card");
        };
        if self.closing() || self.close.held.is_some() {
            return eprintln!("oos-ui: held save refused: {}", if self.closing() { "closing" } else { "one is out" });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (handed, running) = (self.close_handed(), crate::shutdown::running("holdsave"));
        let job = move || {
            let _running = running;
            std::thread::sleep(std::time::Duration::from_secs_f64(secs.clamp(0.0, 600.0)));
            let _ = tx.send(held_write(&data, secs, &handed));
        };
        if std::thread::Builder::new().name("holdsave".into()).spawn(job).is_ok() {
            eprintln!("oos-ui: held save admitted for {} s", secs);
            self.close.held = Some(rx);
        }
    }
}

/// The held save's write, after its wait: `oos-holdsave.txt` in `data`, nothing once the action was handed on
/// (`handed`).
fn held_write(data: &Path, secs: f64, handed: &AtomicBool) -> std::io::Result<()> {
    if handed.load(Ordering::SeqCst) {
        eprintln!("oos-ui: held save not written: the card is closing");
        return Err(std::io::Error::other("not written: the card is closing"));
    }
    crate::store::write(&data.join("oos-holdsave.txt"), format!("{}\n", secs).as_bytes())
}

/// Why the card did not come back cleanly from a close (the power did not go), None when it did: an unclean close,
/// /oos read only (no reopen ran or it failed), or, with a card, `failed`: a close that left /oos writable.
fn not_reopened(d: &Dirs, failed: bool) -> Option<&'static str> {
    let rw = || {
        let mounts = std::fs::read_to_string(&d.mounts).unwrap_or_default();
        d.data.as_ref().is_none_or(|data| startup_store::writable(&mounts, data))
    };
    if d.tmp.join("oos-data.unclean").exists() {
        Some("the last close was not clean")
    } else if !rw() {
        Some("/oos is read only since the last close")
    } else if d.data.is_some() && failed {
        Some("the last close failed and left /oos writable")
    } else {
        None
    }
}

/// At start: `oos-closing` an earlier run of oos-ui left behind (/tmp survives its restart by oos-ui-loop, not a
/// reboot), when it stopped between the tap and the close. Kept, as `close_poll` keeps it, when a close is behind it
/// that did not come back cleanly (the screen is then shut as well); else removed with oos-usb's answer, so a stick is
/// mounted again. `begun`: the card's report says the drain never ended, so no close of the main loop ran (a close
/// that failed and left /oos writable leaves no such report). Whether it was kept, and the line for the log; None
/// without a mark.
fn close_leftover(d: &Dirs, begun: bool) -> Option<(bool, String)> {
    if !d.tmp.join("oos-closing").exists() {
        return None;
    }
    if let Some(why) = not_reopened(d, !begun) {
        return Some((true, format!("closing mark kept: {}; {}", why, KEPT)));
    }
    let _ = std::fs::remove_file(d.tmp.join("oos-closing"));
    let _ = std::fs::remove_file(d.tmp.join("oos-usb.closed"));
    Some((false, "closing mark of an earlier run removed: no close ran; USB sticks are mounted again".into()))
}

/// The report the last close left on the card (`data`), once: its lines in one, whether it says the drain never
/// ended (`begun`), and the file removed.
fn last_report(data: &Path) -> Option<(String, bool)> {
    let text = std::fs::read_to_string(data.join(REPORT)).ok()?;
    let _ = std::fs::remove_file(data.join(REPORT));
    let begun = text.lines().any(|l| l.trim() == "begun");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| if l.trim() == "begun" { "storage was not closed (the drain did not end)" } else { l.trim() })
        .collect();
    Some((if lines.is_empty() { "storage was not closed".into() } else { lines.join("; ") }, begun))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        ui: Ui,
        dir: PathBuf,
    }

    thread_local! {
        /// The drain's fake clock in this test's thread: moved by `Fixture::frame`.
        static NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }

    fn fake_now() -> Instant {
        NOW.with(|n| n.get().expect("the fixture sets the clock"))
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let dir = std::env::temp_dir().join(format!("oos-drain-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for sub in ["tmp", "oos"] {
                std::fs::create_dir_all(dir.join(sub)).unwrap();
            }
            let mut ui = testkit::demo_ui();
            let mounts = dir.join("mounts");
            std::fs::write(&mounts, format!("/dev/mmcblk0p5 {} ext4 rw 0 0\n", dir.join("oos").display())).unwrap();
            ui.close.dirs = Some(Dirs { tmp: dir.join("tmp"), data: Some(dir.join("oos")), mounts, usb: true });
            startup_store::gate(startup_store::Gate::Open);
            NOW.with(|n| n.set(Some(Instant::now())));
            ui.close.clock = Clock(fake_now);
            Fixture { ui, dir }
        }
        /// `ui` in place of the fixture's, with its marks' places and the fake clock.
        fn swap(&mut self, mut ui: Ui) {
            ui.close.dirs = self.ui.close.dirs.take();
            ui.close.clock = Clock(fake_now);
            self.ui = ui;
        }
        /// One frame that takes `dt` seconds of real time; the screen's clock moves at most 0.2 s, as in main.rs.
        fn frame(&mut self, dt: f64) {
            NOW.with(|n| n.set(n.get().map(|t| t + Duration::from_secs_f64(dt))));
            self.ui.now += dt.min(0.2);
            self.ui.close_poll();
        }
        fn file(&self, rel: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.join(rel)).ok()
        }
        /// An admitted write the test finishes (the fixture holds its sender).
        fn hold(&mut self) -> std::sync::mpsc::Sender<std::io::Result<()>> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.ui.close.held = Some(rx);
            tx
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    // Break it catches: an action handed to the main loop (and so to `oos-data-close close`) while an admitted write
    // is still out, or a write admitted after close began.
    #[test]
    fn an_admitted_write_finishes_before_close_and_later_ones_are_refused() {
        let mut f = Fixture::new("held");
        let held = f.hold();
        f.ui.wlan_forget_for_test();
        f.ui.close_begin(PowerAction::Off);
        assert!(f.ui.closing());
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb is asked first");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("begun\n"));
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "unmounted\n").unwrap();
        f.ui.hold_save(1.0);
        assert!(f.ui.close.held.is_some(), "the held write is the admitted one");
        for _ in 0..40 {
            f.frame(0.1);
            assert_eq!(f.ui.power.action, None, "the held write and the WLAN save are still out");
        }
        held.send(Ok(())).unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, None, "the WLAN save is still out");
        f.ui.wlan_forget_for_test();
        assert_eq!(testkit::toast_text(&f.ui), Some("Shutting down: WLAN not changed"));
        f.ui.wlan_report(wlan::Report::Done(Ok("Network forgotten".into())));
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert!(f.ui.close.held.is_none() && !f.ui.wlan_saving(), "nothing was admitted after close began");
        assert_eq!(f.file("oos/oos-close.report"), None, "a clean drain leaves no report");
        assert_eq!(f.file("tmp/oos-data.unclean"), None);
    }

    // Break it catches: a stuck writer that holds the power-off forever, or a gave-up drain the next start does not
    // hear about.
    #[test]
    fn a_stuck_writer_lets_close_go_after_the_bound_and_the_next_start_reports_it() {
        let mut f = Fixture::new("stuck");
        let _held = f.hold();
        f.ui.close_begin(PowerAction::Restart);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(BOUND.as_secs_f64() - 0.01);
        assert_eq!(f.ui.power.action, None);
        f.frame(0.01);
        assert_eq!(f.ui.power.action, Some(PowerAction::Restart));
        assert_eq!(f.file("tmp/oos-data.unclean").as_deref(), Some(""), "oos-data-close will not reopen");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("not finished: held save\n"));
        // the held save's thread, done waiting after the action was handed on, writes nothing
        let handed = f.ui.close_handed();
        assert!(held_write(&f.dir.join("oos"), 1.0, &handed).is_err());
        assert_eq!(f.file("oos/oos-holdsave.txt"), None);
        // the power did not go: writes stay refused
        f.ui.power.action = None;
        f.frame(0.1);
        assert!(f.ui.closing());
        assert!(handed.load(Ordering::SeqCst), "the owners left behind still write nothing");
        // the next start
        f.swap(testkit::demo_ui());
        f.frame(0.1);
        let toast = format!("Last power-off: not finished: held save; {}", KEPT);
        assert_eq!(testkit::toast_text(&f.ui), Some(toast.as_str()));
        assert_eq!(f.file("oos/oos-close.report"), None, "reported once");
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "an unclean close keeps oos-usb blocked");
    }

    // Break it catches: a bound counted on the screen's clock, which moves at most 0.2 s a frame: at 1 s a frame
    // the power-off would wait 25 s.
    #[test]
    fn the_bound_is_real_time_also_when_frames_are_slow() {
        let mut f = Fixture::new("slow");
        let _held = f.hold();
        let screen = f.ui.now;
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "unmounted\n").unwrap();
        for _ in 0..4 {
            f.frame(1.0);
            assert_eq!(f.ui.power.action, None);
        }
        f.frame(1.0);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off), "after 5 s of real time");
        assert!(f.ui.now - screen < 1.01, "while the screen's clock moved 1 s");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("not finished: held save\n"));
    }

    // Break it catches: a screenshot, a Save action, a log row or a log start written after close began. Once
    // oos-usb has unmounted the stick, the save directory is still the stick's mount point, now a bare directory in
    // RAM, and the toast would say the file is on the stick.
    #[test]
    fn a_screenshot_a_csv_save_and_a_log_row_are_refused_once_close_began() {
        let mut f = Fixture::new("saves");
        let out = f.dir.join("saves");
        f.ui.files.dir = out.clone();
        f.ui.step(0.033);
        assert!(f.ui.last[0].is_some(), "a waveform to save");
        f.ui.m.meas.push((oos_dsp::measure::Meas::Vavg, crate::model::WaveId::Ch(0)));
        f.ui.log_set(true);
        let log = f.ui.log.file.clone().expect("a log runs");
        let head = std::fs::read_to_string(&log).unwrap();
        f.ui.close_begin(PowerAction::Off);
        assert!(f.ui.log.file.is_none(), "close ends the log");
        // as the control FIFO's or the web page's `shot` leaves it for the main loop, which saves after the frame
        f.ui.asks.shot = Some(out.join("shot.png").to_string_lossy().into_owned());
        f.frame(0.1);
        assert_eq!(f.ui.asks.shot, None, "the main loop finds no screenshot to save");
        assert_eq!(testkit::toast_text(&f.ui), Some("Shutting down: screenshot not saved"));
        f.ui.activate(Item::StoreCsv);
        assert_eq!(testkit::toast_text(&f.ui), Some("Shutting down: not saved"));
        f.ui.activate(Item::StorePng);
        assert_eq!(f.ui.asks.shot, None);
        f.ui.log_set(true);
        assert!(f.ui.log.file.is_none());
        assert_eq!(testkit::toast_text(&f.ui), Some("Shutting down: log not started"));
        f.ui.now += 3600.0;
        f.ui.log_tick();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), head, "no row after close began");
        let files: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files, [log], "nothing but the log started before the tap");
    }

    // Break it catches: a second start while the first run is between its take and its first progress: it would
    // replace the request and clear the first run's cancel, and the page would offer Start instead of Cancel, its
    // status and the top bar would not show the run.
    // the self-calibration of a board that offers it (`Board::selfcal`)
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_second_self_cal_start_is_refused_while_one_is_owned() {
        let mut f = Fixture::new("cal2");
        let shared: crate::board::HwShared = Default::default();
        f.swap(Ui::new(Source::Hw { shared: shared.clone(), seen: 0 }));
        // Start pressed twice on the page (the second press within 10 s starts), then the thread takes the request
        f.ui.activate(Item::CalStart);
        assert!(shared.lock().unwrap().cal_req.is_none(), "the first press only asks");
        f.ui.now += 1.0;
        f.ui.activate(Item::CalStart);
        let first = shared.lock().unwrap().cal_req.take();
        assert!(first.is_some());
        // no progress yet: the run shows as starting
        assert!(f.ui.cal_items().contains(&Item::CalCancel), "Cancel while the run is owned");
        assert!(!f.ui.cal_items().contains(&Item::CalStart));
        assert_eq!(f.ui.cal_status(), "starting ...");
        assert_eq!(f.ui.run_caption().0, "CAL");
        // a double-tap now: twice more, as from the page, and once from the control FIFO or SCPI
        for _ in 0..2 {
            f.ui.now += 0.2;
            f.ui.activate(Item::CalStart);
            assert!(shared.lock().unwrap().cal_req.is_none(), "the first run's request is not replaced");
            assert_eq!(testkit::toast_text(&f.ui), Some("Self-cal is running"));
        }
        f.ui.selfcal_remote("2").unwrap();
        assert!(shared.lock().unwrap().cal_req.is_none());
        // Cancel reaches the first run; once its result is taken, Start is offered again
        f.ui.activate(Item::CalCancel);
        assert!(shared.lock().unwrap().cal_cancel);
        shared.lock().unwrap().cal_result = Some(Err("cancelled".into()));
        // a start between the posted result and the frame that takes it neither clears the result nor runs again
        f.ui.selfcal_remote("2").unwrap();
        assert!(shared.lock().unwrap().cal_req.is_none(), "no second run before the result is taken");
        assert!(shared.lock().unwrap().cal_result.is_some(), "the first run's result is kept");
        f.ui.cal_poll();
        assert!(!f.ui.cal_owned() && f.ui.cal_items().contains(&Item::CalStart));
        assert_eq!(f.ui.cal_status(), "failed: cancelled");
    }

    // Break it catches: a close that does not wait for oos-usb's answer, or waits for ever without it.
    #[test]
    fn oos_usb_answers_for_the_stick_or_the_bound_names_it() {
        let mut f = Fixture::new("usb");
        f.ui.close_begin(PowerAction::Off);
        f.frame(1.0);
        assert_eq!(f.ui.power.action, None, "no answer from oos-usb yet");
        f.frame(BOUND.as_secs_f64());
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        let report = f.file("oos/oos-close.report").unwrap();
        assert_eq!(report, "not finished: USB stick (no answer from oos-usb)\n");
    }

    // Break it catches: writes refused for good after a clean close whose power action did not come.
    #[test]
    fn a_clean_close_whose_power_did_not_go_admits_writes_again() {
        let mut f = Fixture::new("again");
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Off));
        // the main loop's close and reopen, as `oos-data-close` does them: the reopen removes the closing marks
        let _ = std::fs::remove_file(f.dir.join("tmp/oos-closing"));
        assert!(f.ui.close_handed().load(Ordering::SeqCst));
        f.frame(0.1);
        assert!(!f.ui.closing());
        assert!(!f.ui.close_handed().load(Ordering::SeqCst), "owners write again");
        assert!(held_write(&f.dir.join("oos"), 1.0, &f.ui.close_handed()).is_ok());
        assert_eq!(startup_store::gate_now(), startup_store::Gate::Open, "the setup writer promotes again");
        assert_eq!(f.file("tmp/oos-usb.closed"), None, "oos-usb mounts again");
    }

    // Break it catches: a power action the main loop did not send (the acquisition's release not confirmed) taken for a
    // close that failed: the closing mark left behind, writes and the setup writer refused and every USB stick kept
    // unmounted for the rest of the boot, although the card was never closed.
    #[test]
    fn a_power_action_not_sent_after_a_clean_drain_admits_writes_and_usb_again() {
        let mut f = Fixture::new("cancel");
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "unmounted\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Off));
        // the main loop's last setup flush (`flush_setup`) took the gate, then it sent nothing
        startup_store::gate(startup_store::Gate::Shut);
        f.ui.close_cancel();
        assert!(!f.ui.closing());
        assert_eq!(f.file("tmp/oos-closing"), None, "oos-usb mounts again");
        assert_eq!(f.file("tmp/oos-usb.closed"), None);
        assert_eq!(startup_store::gate_now(), startup_store::Gate::Open, "the setup writer promotes again");
        assert!(!f.ui.close_handed().load(Ordering::SeqCst), "owners write again");
        f.frame(0.1);
        assert!(!f.ui.closing(), "the next frame does not take it for a failed close");
        f.ui.hold_save(1.0);
        assert!(f.ui.close.held.is_some(), "a write is admitted");
        f.ui.close.held = None;
        // a later tap drains again
        f.ui.close_begin(PowerAction::Restart);
        assert!(matches!(f.ui.close.phase, Phase::Draining(PowerAction::Restart, _)));
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""));
    }

    // Break it catches: a cancelled power action that admits writes again over an unclean state of its own: a drain that
    // gave up on an owner, or a screen shut by an earlier close that did not come back.
    #[test]
    fn a_power_action_not_sent_keeps_an_unclean_state_shut() {
        let mut f = Fixture::new("cancel-unclean");
        let _held = f.hold();
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(BOUND.as_secs_f64());
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Off));
        f.ui.close_cancel();
        assert!(f.ui.closing(), "the drain gave up: writes stay refused");
        assert_eq!(startup_store::gate_now(), startup_store::Gate::Shut);
        assert!(f.ui.close_handed().load(Ordering::SeqCst));
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb stays blocked");
        assert_eq!(f.file("tmp/oos-data.unclean").as_deref(), Some(""));
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("not finished: held save\n"));
        // a tap from the shut screen, not sent either
        f.ui.close_begin(PowerAction::Restart);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Restart));
        let _ = std::fs::remove_file(f.dir.join("tmp/oos-data.unclean"));
        f.ui.close_cancel();
        assert!(f.ui.closing(), "shut before the action: shut after it");
        assert_eq!(startup_store::gate_now(), startup_store::Gate::Shut);
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""));
        // only an action handed on and taken is cancelled
        let mut g = Fixture::new("cancel-none");
        g.ui.close_cancel();
        assert!(!g.ui.closing());
        g.ui.close_begin(PowerAction::Off);
        g.ui.close_cancel();
        assert!(matches!(g.ui.close.phase, Phase::Draining(..)), "a drain still running is not cancelled");
    }

    // Break it catches: a close that failed and left /oos writable (`oos-data-close close` exit 1, main.rs only syncs,
    // no reopen runs) taken for a clean one: writes admitted again and oos-usb mounting while the card was not closed.
    #[test]
    fn a_failed_close_that_left_the_card_writable_stays_shut_until_the_next_start() {
        let mut f = Fixture::new("failed");
        let tap = fake_now();
        f.ui.close_begin(PowerAction::Restart);
        let (report, unclean) = (Some(f.dir.join("oos").join(REPORT)), Some(f.dir.join("tmp/oos-data.unclean")));
        let flush = startup_store::Gate::Closing { until: tap + BOUND, report, unclean };
        assert_eq!(startup_store::gate_now(), flush, "the setup flush ends at the drain's bound");
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "unmounted\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Restart));
        // the close failed: /oos still rw in the mount table, `/tmp/oos-closing` left by it, no unclean mark
        assert_eq!(f.file("tmp/oos-data.unclean"), None);
        f.frame(0.1);
        assert!(f.ui.closing(), "writes stay refused");
        assert_eq!(startup_store::gate_now(), startup_store::Gate::Shut, "no setup write either");
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb stays blocked");
        assert_eq!(f.file("tmp/oos-usb.closed").as_deref(), Some("unmounted\n"));
        f.ui.hold_save(1.0);
        assert!(f.ui.close.held.is_none(), "no write admitted");
        // a second tap tries the power again at once: nothing can have been admitted
        f.ui.close_begin(PowerAction::Off);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Off));
        f.frame(0.1);
        assert!(f.ui.closing());
        // oos-ui stops and oos-ui-loop starts it again: /tmp kept the mark, and a close is behind it
        f.swap(testkit::demo_ui());
        f.frame(0.1);
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb stays blocked after the restart");
        assert_eq!(f.file("tmp/oos-usb.closed").as_deref(), Some("unmounted\n"));
        assert_eq!(testkit::toast_text(&f.ui), Some(KEPT));
        // the restarted screen is shut as the stopped one was: no write admitted
        assert!(f.ui.closing());
        assert_eq!(startup_store::gate_now(), startup_store::Gate::Shut, "no setup write");
        assert!(f.ui.close_handed().load(Ordering::SeqCst), "the owners' threads write nothing");
        f.ui.activate(Item::StoreCsv);
        assert_eq!(testkit::toast_text(&f.ui), Some("Shutting down: not saved"));
        f.ui.hold_save(1.0);
        assert!(f.ui.close.held.is_none(), "no write admitted");
        // a power tap goes to the main loop at once, without a new drain
        f.ui.close_begin(PowerAction::Off);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert_eq!(f.file("oos/oos-close.report"), None, "no drain begun");
    }

    // Break it catches: a power tap the restarted oos-ui takes before its first frame, while a failed close's mark is
    // there: a new drain would wait for an oos-usb answer that is already there and write "begun" on a card the last
    // close failed on; the action goes to the main loop at once, as in the shut screen of the run before.
    #[test]
    fn a_tap_before_the_first_frame_with_a_kept_mark_hands_the_action_on_at_once() {
        let mut f = Fixture::new("kept-tap");
        std::fs::write(f.dir.join("tmp/oos-closing"), "").unwrap();
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "busy\n").unwrap();
        // no report: the drain of the run before ended, its close failed and left /oos writable
        f.ui.close_begin(PowerAction::Restart);
        assert_eq!(f.ui.power.action, Some(PowerAction::Restart));
        assert_eq!(f.file("oos/oos-close.report"), None, "no drain begun");
        assert_eq!(f.file("tmp/oos-usb.closed").as_deref(), Some("busy\n"));
        assert_eq!(testkit::toast_text(&f.ui), Some(KEPT));
        assert!(f.ui.closing());
    }

    // Break it catches: oos-ui stopping between the tap and the close (a crash, a kill) and started again by
    // oos-ui-loop: /tmp survives the restart, and the mark of a close that never ran kept every USB stick unmounted for
    // the rest of the boot, without a word.
    #[test]
    fn a_closing_mark_no_close_is_behind_is_removed_at_the_next_start() {
        for card in [true, false] {
            let mut f = Fixture::new(if card { "left" } else { "left-ram" });
            if !card {
                f.ui.close.dirs.as_mut().unwrap().data = None;
            }
            f.ui.close_begin(PowerAction::Off);
            std::fs::write(f.dir.join("tmp/oos-usb.closed"), "unmounted\n").unwrap();
            let _held = f.hold();
            f.frame(0.1);
            assert_eq!(f.ui.power.action, None, "still draining when oos-ui stops");
            f.swap(testkit::demo_ui());
            f.frame(0.1);
            assert!(!f.ui.closing());
            assert_eq!(f.file("tmp/oos-closing"), None, "oos-usb mounts a stick again");
            assert_eq!(f.file("tmp/oos-usb.closed"), None);
            let toast = card.then_some("Last power-off: storage was not closed (the drain did not end)");
            assert_eq!(testkit::toast_text(&f.ui), toast);
        }
    }

    // Break it catches: a mark removed at start although the close behind it did run and left /oos read only.
    #[test]
    fn a_closing_mark_of_a_close_that_left_the_card_read_only_is_kept_at_the_next_start() {
        let mut f = Fixture::new("ro");
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action.take(), Some(PowerAction::Off));
        // `oos-data-close close` made /oos read only; oos-ui stops before the reopen
        std::fs::write(f.dir.join("mounts"), format!("/dev/mmcblk0p5 {} ext4 ro 0 0\n", f.dir.join("oos").display()))
            .unwrap();
        f.swap(testkit::demo_ui());
        f.frame(0.1);
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""));
        assert_eq!(testkit::toast_text(&f.ui), Some(KEPT));
        assert!(f.ui.closing(), "writes stay refused");
    }

    // Break it catches: a settings change after the tap (backlight, time, remote services, SCPI and web settings all
    // go through `sys_save`) written to /oos/system.conf while the card is being closed.
    #[test]
    fn a_settings_change_after_the_tap_stays_in_ram() {
        let mut f = Fixture::new("sys");
        let conf = f.dir.join("oos/system.conf");
        f.ui.sys_path = Some(conf.clone());
        f.ui.sys.backlight = 40;
        assert!(f.ui.sys_save());
        let before = std::fs::read_to_string(&conf).unwrap();
        f.ui.close_begin(PowerAction::Off);
        f.ui.sys.backlight = 90;
        assert!(f.ui.sys_save(), "the change is kept, in RAM");
        assert_eq!(f.ui.sys.backlight, 90);
        assert!(f.ui.sys_save());
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), before, "not written once close began");
        assert!(f.ui.close.kept);
        // a clean return admits the next save
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        f.ui.power.action = None;
        let _ = std::fs::remove_file(f.dir.join("tmp/oos-closing"));
        f.frame(0.1);
        assert!(!f.ui.closing() && !f.ui.close.kept);
        assert!(f.ui.sys_save());
        assert_ne!(std::fs::read_to_string(&conf).unwrap(), before);
    }

    // Break it catches: a power tap the device loop takes before its first frame, which found no places for the marks
    // (no /tmp/oos-closing, no wait for oos-usb) or wrote "begun" before the last close's report was read.
    #[test]
    fn a_tap_before_the_first_frame_asks_oos_usb_and_keeps_the_last_report() {
        let mut f = Fixture::new("first");
        std::fs::write(f.dir.join("oos").join(REPORT), "not finished: held save\n").unwrap();
        f.ui.close_begin(PowerAction::Off);
        assert_eq!(testkit::toast_text(&f.ui), Some("Last power-off: not finished: held save"));
        assert_eq!(f.file("tmp/oos-closing").as_deref(), Some(""), "oos-usb is asked");
        assert_eq!(f.file("oos/oos-close.report").as_deref(), Some("begun\n"));
        f.frame(0.1);
        assert_eq!(f.ui.power.action, None, "oos-usb has not answered");
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert_eq!(f.file("oos/oos-close.report"), None);
    }

    // Break it catches: a close in the gap between the acquisition thread taking the request and its first progress,
    // when neither `cal_req` nor `cal_progress` shows the run that will still write /oos/cal.
    // the self-calibration of a board that offers it (`Board::selfcal`)
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_self_cal_taken_but_without_progress_holds_the_close() {
        let mut f = Fixture::new("cal");
        let shared: crate::board::HwShared = Default::default();
        f.swap(Ui::new(Source::Hw { shared: shared.clone(), seen: 0 }));
        f.ui.selfcal_remote("1").unwrap();
        // the acquisition thread takes the request (hw.rs) and has not reported progress yet
        assert!(shared.lock().unwrap().cal_req.take().is_some());
        f.ui.close_begin(PowerAction::Off);
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, None, "the run still owns the card");
        shared.lock().unwrap().cal_result = Some(Err("self-cal: cancelled".into()));
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Off));
        assert_eq!(f.file("oos/oos-close.report"), None, "a clean drain");
    }

    // Break it catches: a request the close dropped before the thread took it, waited for until the bound.
    // the self-calibration of a board that offers it (`Board::selfcal`)
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_self_cal_not_taken_yet_is_dropped_and_not_waited_for() {
        let mut f = Fixture::new("caldrop");
        let shared: crate::board::HwShared = Default::default();
        f.swap(Ui::new(Source::Hw { shared: shared.clone(), seen: 0 }));
        f.ui.selfcal_remote("1").unwrap();
        f.ui.close_begin(PowerAction::Restart);
        assert!(shared.lock().unwrap().cal_req.is_none(), "dropped");
        std::fs::write(f.dir.join("tmp/oos-usb.closed"), "idle\n").unwrap();
        f.frame(0.1);
        assert_eq!(f.ui.power.action, Some(PowerAction::Restart));
    }

    #[test]
    fn a_close_that_never_ended_is_reported_by_its_mark() {
        let f = Fixture::new("begun");
        std::fs::write(f.dir.join("oos").join(REPORT), "begun\nstick: not unmounted, detached\n").unwrap();
        let r = last_report(&f.dir.join("oos")).unwrap();
        assert_eq!(r.0, "storage was not closed (the drain did not end); stick: not unmounted, detached");
        assert!(r.1, "the drain did not end");
        assert_eq!(last_report(&f.dir.join("oos")), None);
    }
}
