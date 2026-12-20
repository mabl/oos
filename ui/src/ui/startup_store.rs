// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Automatic setup promotion: one storage operation, the latest candidate, and injected stable time; and the safe
//! start (`oos-ui --safe`), which leaves the saved setup out and sets the card's copy aside.

use super::worker::Worker;
use std::cell::RefCell;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(oos_board = "mho")]
pub(crate) mod selection;

const STABLE: Duration = Duration::from_secs(10);
const MAX_TEXT: usize = 64 * 1024;
/// Set-aside card setups kept by a safe start: `.bad` is the newest, `.bad.2` the oldest.
const KEPT: usize = 3;
type Saved = std::io::Result<String>;

/// Set by a safe start that left the card's setup in place: `Startup::spawn` keeps to RAM for the rest of the process.
static CARD_KEPT: AtomicBool = AtomicBool::new(false);

/// `--safe`, after the setup was left out: removes the RAM copy, sets the card's setup aside and says so on the
/// screen. When the card's setup stays in place, nothing of this process replaces it.
pub(crate) fn safe_start(ui: &mut super::Ui) {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let (ram, card) = (Path::new("/tmp/oos-ui.setup"), Path::new("/oos/oos-ui.setup"));
    let set_aside = safe_start_in(ui, ram, card, &mounts, Path::new(oos_hal::update::STATE_PATH));
    CARD_KEPT.store(!set_aside, Ordering::Relaxed);
}

/// The card copy automatic storage may replace: none after a safe start that left it in place (`kept`).
fn card_of_run(card: Option<PathBuf>, kept: bool) -> Option<PathBuf> {
    card.filter(|_| !kept)
}

/// The mark of a close that was not clean (drain.rs, `oos-data-close`).
const UNCLEAN: &str = "/tmp/oos-data.unclean";

/// The card copy, none once the close was not clean (`unclean` there): the card stays as it is until the next start,
/// also when the power did not go and the main loop starts the worker again.
fn card_unless_unclean(card: Option<PathBuf>, unclean: &Path) -> Option<PathBuf> {
    card.filter(|_| !unclean.exists())
}

/// What a safe start did with the card's setup.
#[derive(Debug, PartialEq)]
enum Quarantined {
    /// Renamed to the path given.
    SetAside(PathBuf),
    /// The card may be written but holds no setup (one set aside before in the same crash series): nothing to keep.
    NoSetup,
    /// Left in place: the card is not mounted writable, or an image is on trial (or its state unreadable).
    Kept,
}

/// `safe_start` on the files given; whether automatic storage may write the card for the rest of the process: after
/// a setup was set aside, or when there was none to set aside.
fn safe_start_in(ui: &mut super::Ui, ram: &Path, card: &Path, mounts: &str, state: &Path) -> bool {
    drop_ram_copy(ram);
    ui.toast("Safe start: defaults");
    let kept = match quarantine(card, mounts, state) {
        Ok(Quarantined::SetAside(bad)) => {
            eprintln!("oos-ui: safe start: card setup set aside as {}", bad.display());
            return true;
        }
        Ok(Quarantined::NoSetup) => {
            eprintln!("oos-ui: safe start: no card setup to set aside");
            return true;
        }
        Ok(Quarantined::Kept) => "left in place".to_string(),
        Err(e) => format!("not set aside: {}", e),
    };
    eprintln!("oos-ui: safe start: card setup {}; setups of this run are kept in RAM only", kept);
    false
}

/// Removes the RAM copy, so a restart without `--safe` in this boot does not load it again. When it cannot be removed
/// (its directory not writable), it is emptied instead: an empty setup restores the defaults. Both failures are
/// logged; nothing else can be done about it.
fn drop_ram_copy(ram: &Path) {
    let Err(e) = std::fs::remove_file(ram) else { return };
    if e.kind() == ErrorKind::NotFound {
        return;
    }
    eprintln!("oos-ui: safe start: {}: not removed: {}", ram.display(), e);
    match std::fs::write(ram, "") {
        Ok(()) => eprintln!("oos-ui: safe start: {}: emptied instead", ram.display()),
        Err(e) => eprintln!("oos-ui: safe start: {}: not emptied either: {}", ram.display(), e),
    }
}

/// Renames `card` to `<card>.bad`, the older ones on to `.bad.1` and `.bad.2`, the oldest dropped; the directory
/// synced. Kept when its directory is not mounted writable by the text of /proc/mounts (`mounts`), the update lock
/// of `state` is held by another or cannot be taken, or the update state names an image on trial or cannot be read:
/// the start-up watcher judges a trial, and a set-aside setup must not count against the image. NoSetup when the
/// card may be written but holds no `card`. An error leaves `card` itself in place (older `.bad` copies may have
/// moved on already).
fn quarantine(card: &Path, mounts: &str, state: &Path) -> std::io::Result<Quarantined> {
    quarantine_with(card, mounts, state, oos_hal::fsutil::sync_dir)
}

/// `quarantine` with the directory sync given (`sync`). Once `card` is renamed it counts as set aside: a failed sync
/// is only logged, since the rename is done and later writes to the card are fine.
fn quarantine_with(
    card: &Path,
    mounts: &str,
    state: &Path,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<Quarantined> {
    let Some(dir) = card.parent() else { return Ok(Quarantined::Kept) };
    if !writable(mounts, dir) {
        return Ok(Quarantined::Kept);
    }
    // Held from the trial check through the renames, so no install can begin a trial in between; taken without
    // waiting, since its holder (an install, a rollback, the watcher) may be about to start one.
    let _update = match oos_hal::update::try_lock(state) {
        Ok(Some(l)) => l,
        Ok(None) => {
            eprintln!("oos-ui: safe start: the update state is locked");
            return Ok(Quarantined::Kept);
        }
        Err(e) => {
            eprintln!("oos-ui: safe start: {}", e);
            return Ok(Quarantined::Kept);
        }
    };
    if oos_hal::update::State::load(state).map_or(true, |s| s.trial.is_some()) {
        return Ok(Quarantined::Kept);
    }
    if !card.is_file() {
        return Ok(Quarantined::NoSetup);
    }
    let bad = |n: usize| {
        let mut name = card.as_os_str().to_owned();
        name.push(if n == 0 { ".bad".to_string() } else { format!(".bad.{}", n) });
        PathBuf::from(name)
    };
    for n in (1..KEPT).rev() {
        match std::fs::rename(bad(n - 1), bad(n)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    std::fs::rename(card, bad(0))?;
    if let Err(e) = sync(card) {
        eprintln!("oos-ui: safe start: {}: directory not synced: {}", card.display(), e);
    }
    Ok(Quarantined::SetAside(bad(0)))
}

/// `dir` is a mount point and mounted read-write: the last line for it in /proc/mounts counts.
pub(super) fn writable(mounts: &str, dir: &Path) -> bool {
    let at = |l: &&str| l.split_whitespace().nth(1).is_some_and(|m| Path::new(m) == dir);
    mounts.lines().rfind(at).and_then(|l| l.split_whitespace().nth(3)).is_some_and(|o| o.split(',').any(|o| o == "rw"))
}

/// What the drain (drain.rs) admits of the setup writer.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Gate {
    /// automatic promotion, and a flush that waits for the writer
    #[default]
    Open,
    /// close has begun: no automatic promotion; the next flush is the last write admitted and waits for the writer
    /// until the drain's bound (`until`, real time). One that does not finish by then creates the mark `unclean` and
    /// adds a line to `report`.
    Closing { until: Instant, report: Option<PathBuf>, unclean: Option<PathBuf> },
    /// the last flush was taken, or the close was not clean: no setup write until the next start
    Shut,
}

thread_local! {
    /// The drain and the setup writer run on the main loop's thread, which owns the `Ui` and the `Startup`.
    static GATE: RefCell<Gate> = const { RefCell::new(Gate::Open) };
}

/// Sets what the setup writer admits (drain.rs).
pub(super) fn gate(g: Gate) {
    GATE.with(|c| *c.borrow_mut() = g);
}

/// What the setup writer admits now.
#[cfg(test)]
pub(super) fn gate_now() -> Gate {
    GATE.with(|g| g.borrow().clone())
}

/// `holdsetup S` (control FIFO, a check on the unit): the setup writer's next write waits this long (ms) first.
static HOLD_MS: AtomicU64 = AtomicU64::new(0);

/// The next setup write waits `secs` first (`holdsetup S`); nothing else sets it.
pub(super) fn hold(secs: f64) {
    HOLD_MS.store((secs.clamp(0.0, 600.0) * 1000.0) as u64, Ordering::Relaxed);
    eprintln!("oos-ui: the next setup write waits {} s", secs);
}

/// The wait `hold` asked for, once.
fn take_hold(hold: &AtomicU64) -> Duration {
    Duration::from_millis(hold.swap(0, Ordering::Relaxed))
}

pub(crate) struct Startup {
    worker: Option<Worker<String, Saved>>,
    candidate: Option<(String, Duration)>,
    persisted: Option<String>,
    retry_at: Duration,
    retry_delay: Duration,
    /// the flush of a power action left the writer behind at the bound and the close goes ahead: the writer's job,
    /// still in hand, writes nothing from here on (`setup_write`)
    cut: Arc<AtomicBool>,
}

/// One job of the setup writer: `text` to the card copy (`card`), then to the RAM copy (`temporary`). Nothing once
/// `cut` is set: the card is being closed. A write already begun cannot be stopped; it replaces the file in one step
/// (`write_atomic`), so the card keeps the old setup or the new one.
fn setup_write(card: Option<&Path>, temporary: &Path, text: String, cut: &AtomicBool) -> Saved {
    #[cfg(oos_board = "mho")]
    if oos_hal::mho::start_inputs::restore_failed(temporary) {
        return Err(std::io::Error::other("startup setup not written after a failed restore"));
    }
    if cut.load(Ordering::SeqCst) {
        eprintln!("oos-ui: startup setup not written: the card is closing");
        return Err(std::io::Error::other("startup setup not written: the card is closing"));
    }
    if !crate::store::setup_on_card(card, &text) {
        return Err(std::io::Error::other("startup setup card write failed"));
    }
    let opts = oos_hal::fsutil::Opts { dir_sync: oos_hal::fsutil::DirSync::Required, ..Default::default() };
    let write = || {
        // Taking the selection lock can outlast the drain's deadline.
        if cut.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("startup setup not written: the card is closing"));
        }
        oos_hal::fsutil::write_atomic(temporary, text.as_bytes(), &opts)
    };
    #[cfg(oos_board = "mho")]
    selection::publish(temporary, write)?;
    #[cfg(not(oos_board = "mho"))]
    write()?;
    Ok(text)
}

impl Startup {
    pub(crate) fn spawn(temporary: PathBuf, card: Option<PathBuf>) -> Self {
        let card = card_unless_unclean(card_of_run(card, CARD_KEPT.load(Ordering::Relaxed)), Path::new(UNCLEAN));
        Self::spawn_with(temporary, |temporary, cut| {
            Worker::spawn("startup-store", move |text: String| {
                let held = take_hold(&HOLD_MS);
                if !held.is_zero() {
                    eprintln!("oos-ui: setup write held for {} s", held.as_secs_f64());
                    std::thread::sleep(held);
                }
                setup_write(card.as_deref(), &temporary, text, &cut)
            })
        })
    }

    fn spawn_with(
        temporary: PathBuf,
        spawn_worker: impl FnOnce(PathBuf, Arc<AtomicBool>) -> std::io::Result<Worker<String, Saved>>,
    ) -> Self {
        let persisted = std::fs::read_to_string(&temporary).ok();
        let cut = Arc::new(AtomicBool::new(false));
        let worker = match spawn_worker(temporary, cut.clone()) {
            Ok(w) => Some(w),
            Err(e) => {
                eprintln!("oos-ui: automatic setup storage unavailable: {}", e);
                None
            }
        };
        Self { worker, candidate: None, persisted, retry_at: Duration::ZERO, retry_delay: Duration::ZERO, cut }
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::busy)
    }

    /// Finish the latest candidate, close admission and join before the caller closes storage. Outside a power
    /// action a deliberate exit waits for storage; during one (`Gate::Closing`) the wait ends at the drain's bound,
    /// and a flush that does not finish by then is reported and marks the close unclean, so no reopen follows it.
    pub(crate) fn flush(&mut self, text: String) {
        self.flush_by(text, None)
    }

    /// `flush` at the end of oos-ui (quit, SIGTERM, the memory exit): the wait ends at `until` as well, the setup
    /// flush's part of the close's deadline (`shutdown::close`). A writer not finished by then is left behind as at
    /// the drain's bound: its job writes nothing from then on.
    pub(crate) fn flush_until(&mut self, text: String, until: Instant) {
        self.flush_by(text, Some(until))
    }

    fn flush_by(&mut self, text: String, until: Option<Instant>) {
        let closing = match GATE.with(|g| g.borrow().clone()) {
            Gate::Open => None,
            Gate::Shut => return eprintln!("oos-ui: startup flush: refused, writes are shut until the next start"),
            Gate::Closing { until, report, unclean } => {
                gate(Gate::Shut);
                Some((until, report, unclean))
            }
        };
        let end = match (closing.as_ref().map(|c| c.0), until) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let bound = end.map(|t| t.saturating_duration_since(Instant::now()));
        if self.flush_within(text, bound, until) {
            return;
        }
        let Some((_, report, unclean)) = closing else { return };
        if let Some(u) = unclean {
            let _ = std::fs::write(u, "");
        }
        if let Some(r) = report {
            use std::io::Write;
            let f = std::fs::OpenOptions::new().create(true).append(true).open(&r);
            if let Err(e) = f.and_then(|mut f| writeln!(f, "not finished: startup setup")) {
                eprintln!("oos-ui: {}: {}", r.display(), e);
            }
        }
    }

    /// `flush`, waiting at most `bound` for the writer (None: for as long as it takes). False: the writer did not
    /// finish in time; it is left to itself, its job in hand writes nothing from then on (`cut`), and no later write
    /// is admitted. Its thread is then joined until `join_until` at the end of oos-ui, else for as long as it takes
    /// (before the card is closed).
    fn flush_within(&mut self, text: String, bound: Option<Duration>, join_until: Option<Instant>) -> bool {
        let report = |e: &dyn std::fmt::Display| eprintln!("oos-ui: startup flush: {}", e);
        let needs_flush = |persisted: Option<&str>| text.len() <= MAX_TEXT && persisted != Some(text.as_str());
        let Some(mut w) = self.worker.take() else {
            if needs_flush(self.persisted.as_deref()) {
                report(&"latest setup skipped: storage worker unavailable");
            }
            return true;
        };
        let until = bound.map(|b| Instant::now() + b);
        // the result of the job that is out; None: not within the bound
        let finish = |w: &mut Worker<String, Saved>| match until {
            None => Some(w.finish().map_err(std::io::Error::other).and_then(|r| r)),
            Some(t) => match w.wait(t.saturating_duration_since(Instant::now())) {
                Err(RecvTimeoutError::Timeout) => None,
                r => Some(r.map_err(std::io::Error::other).and_then(|r| r)),
            },
        };
        let cut = self.cut.clone();
        let late = || {
            report(&"not finished within the bound, the close goes ahead");
            cut.store(true, Ordering::SeqCst);
            false
        };
        if w.busy() {
            match finish(&mut w) {
                None => return late(),
                Some(Ok(saved)) => self.persisted = Some(saved),
                Some(Err(e)) => {
                    // The write may have renamed the setup before its selection failed.
                    self.persisted = None;
                    report(&e);
                }
            }
        }
        if needs_flush(self.persisted.as_deref()) {
            // past the bound already: a write handed over now would only race the close
            if until.is_some_and(|t| t <= Instant::now()) {
                return late();
            }
            match w.submit(text) {
                Ok(()) => match finish(&mut w) {
                    None => return late(),
                    Some(Ok(saved)) => self.persisted = Some(saved),
                    Some(Err(e)) => {
                        self.persisted = None;
                        report(&e);
                    }
                },
                Err(e) => report(&e),
            }
        }
        // at the end of oos-ui the join too ends at the bound: a thread that does not return is left to the close's wait
        if let Err(e) = w.stop(join_until) {
            eprintln!("oos-ui: startup storage shutdown: {}", e);
        }
        true
    }

    /// Every observed edit, even while a save runs, restarts the stability window. From the power tap on (any `Gate`
    /// but Open) nothing is promoted, and the window starts again after a clean return.
    pub(crate) fn observe(&mut self, text: String, now: Duration, startup_done: bool) {
        let startup_done = startup_done && GATE.with(|g| *g.borrow() == Gate::Open);
        if text.len() > MAX_TEXT {
            self.candidate = None;
            return;
        }
        if !startup_done {
            self.candidate = None;
        } else if self.candidate.as_ref().is_none_or(|(old, _)| *old != text) {
            self.candidate = Some((text, now));
        }
        let Some(w) = self.worker.as_mut() else { return };
        match w.poll() {
            Ok(Ok(saved)) => {
                self.persisted = Some(saved);
                self.retry_delay = Duration::ZERO;
            }
            Ok(Err(e)) => {
                // A failed write may have replaced the stored setup before it failed (the RAM copy renamed, the
                // selection beside it not written: `selection::publish`): the next candidate is written even
                // when it equals the setup stored before.
                self.persisted = None;
                if self.retry_delay.is_zero() {
                    eprintln!("oos-ui: {}", e);
                }
                self.retry_delay = (self.retry_delay * 2).max(Duration::from_secs(1)).min(STABLE);
                self.retry_at = now + self.retry_delay;
            }
            Err(TryRecvError::Disconnected) => {
                eprintln!("oos-ui: automatic setup storage worker stopped");
                self.worker = None;
                return;
            }
            Err(TryRecvError::Empty) => {}
        }
        let Some((text, since)) = self.candidate.as_ref() else { return };
        if startup_done
            && !w.busy()
            && now >= self.retry_at
            && now.saturating_sub(*since) >= STABLE
            && self.persisted.as_ref() != Some(text)
            && w.submit(text.clone()).is_err()
        {
            self.worker = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manual() -> (Startup, std::sync::mpsc::Receiver<String>, std::sync::mpsc::SyncSender<Saved>) {
        let (worker, jobs, results) = Worker::manual();
        (
            Startup {
                worker: Some(worker),
                candidate: None,
                persisted: None,
                retry_at: Duration::ZERO,
                retry_delay: Duration::ZERO,
                cut: Default::default(),
            },
            jobs,
            results,
        )
    }
    fn at(s: &mut Startup, text: &str, seconds: u64) {
        s.observe(text.into(), Duration::from_secs(seconds), true);
    }

    #[test]
    fn a_crashing_candidate_cannot_replace_the_working_setup() {
        let (mut s, jobs, _results) = manual();
        at(&mut s, "candidate", 0);
        at(&mut s, "candidate", 9);
        assert!(jobs.try_recv().is_err());
        at(&mut s, "candidate", 10);
        assert_eq!(jobs.try_recv().unwrap(), "candidate");
    }

    #[test]
    fn transient_edits_and_startup_wait_restart_the_stability_window() {
        let (mut s, jobs, _results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "b", 9);
        at(&mut s, "a", 10);
        at(&mut s, "a", 19);
        assert!(jobs.try_recv().is_err());
        s.observe("a".into(), Duration::from_secs(20), false);
        at(&mut s, "a", 21);
        at(&mut s, "a", 30);
        assert!(jobs.try_recv().is_err());
        at(&mut s, "a", 31);
        assert_eq!(jobs.try_recv().unwrap(), "a");
    }

    #[test]
    fn a_stalled_save_coalesces_edits_and_never_blocks_the_caller() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        for n in 11..1000 {
            at(&mut s, &n.to_string(), n);
        }
        assert!(jobs.try_recv().is_err());
        results.send(Ok("a".into())).unwrap();
        at(&mut s, "999", 1009);
        assert_eq!(jobs.try_recv().unwrap(), "999");
    }

    #[test]
    fn failed_saves_remain_dirty_and_retry_after_backoff() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        results.send(Err(std::io::Error::other("disk full"))).unwrap();
        at(&mut s, "a", 11);
        assert!(jobs.try_recv().is_err());
        at(&mut s, "a", 12);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        results.send(Ok("a".into())).unwrap();
        at(&mut s, "a", 13);
        at(&mut s, "a", 200);
        assert!(jobs.try_recv().is_err());
    }

    // Break it catches: a write that failed after it replaced the stored setup (the RAM copy renamed, its selection
    // not published) taken as having stored nothing, so a return to the setup stored before is never written again,
    // neither by a promotion nor by the flush at exit, and a restart restores the failed candidate.
    #[test]
    fn after_a_failed_write_the_setup_stored_before_is_written_again() {
        for at_exit in [false, true] {
            let (mut s, jobs, results) = manual();
            at(&mut s, "a", 0);
            at(&mut s, "a", 10);
            assert_eq!(jobs.try_recv().unwrap(), "a");
            results.send(Ok("a".into())).unwrap();
            at(&mut s, "b", 11);
            at(&mut s, "b", 21);
            assert_eq!(jobs.try_recv().unwrap(), "b");
            results.send(Err(std::io::Error::other("selection not published"))).unwrap();
            if at_exit {
                let writer = std::thread::spawn(move || {
                    let job = jobs.recv().unwrap();
                    results.send(Ok(job.clone())).unwrap();
                    job
                });
                s.flush("a".into());
                assert_eq!(writer.join().unwrap(), "a", "the flush writes the setup stored before again");
                assert_eq!(s.persisted.as_deref(), Some("a"));
            } else {
                at(&mut s, "a", 22);
                at(&mut s, "a", 32);
                assert_eq!(jobs.try_recv().unwrap(), "a", "the promotion writes the setup stored before again");
            }
        }
    }

    #[test]
    fn flush_after_worker_start_failure_leaves_the_saved_setup_in_place() {
        let dir = std::env::temp_dir().join(format!("oos-startup-flush-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("setup");
        std::fs::write(&path, "previous setup").unwrap();
        let mut s = Startup::spawn_with(path.clone(), |_, _| Err(std::io::Error::other("injected spawn failure")));
        s.flush("previous setup".into());
        s.flush("x".repeat(MAX_TEXT + 1));
        eprintln!("flushing changed setup");
        s.flush("x".repeat(MAX_TEXT));
        let saved = std::fs::read_to_string(&path);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(saved.unwrap(), "previous setup");
        assert_eq!(s.persisted.as_deref(), Some("previous setup"));
    }

    #[test]
    fn flush_reports_only_a_changed_eligible_setup_after_worker_start_fails() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ui::startup_store::tests::flush_after_worker_start_failure_leaves_the_saved_setup_in_place",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            log,
            concat!(
                "oos-ui: automatic setup storage unavailable: injected spawn failure\n",
                "flushing changed setup\n",
                "oos-ui: startup flush: latest setup skipped: storage worker unavailable\n",
            ),
        );
    }

    #[test]
    fn shutdown_waits_for_admitted_and_latest_writes_then_joins_the_writer() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        };
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (writes, written) = mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        struct OnExit(Arc<AtomicBool>);
        impl Drop for OnExit {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let on_exit = OnExit(exited.clone());
        let mut s = manual().0;
        s.worker = Some(
            Worker::spawn("startup-shutdown", move |text: String| {
                let _ = &on_exit;
                entered.send(()).unwrap();
                gate.recv().unwrap();
                writes.send(text.clone()).unwrap();
                Ok(text)
            })
            .unwrap(),
        );
        at(&mut s, "admitted", 0);
        at(&mut s, "admitted", 10);
        let bound = Duration::from_secs(60); // Only a hang guard, not a storage deadline.
        started.recv_timeout(bound).unwrap();
        let (finished, completion) = mpsc::channel();
        let closing = std::thread::spawn(move || {
            s.flush("latest".into());
            // This is the boundary at which the caller may run data_close.
            assert!(s.worker.is_none(), "write admission remains closed");
            assert!(exited.load(Ordering::SeqCst), "writer must be joined before storage closes");
            assert_eq!(s.persisted.as_deref(), Some("latest"));
            at(&mut s, "after close", 120);
            assert!(s.worker.is_none());
            finished.send(()).unwrap();
        });
        release.send(()).unwrap();
        assert_eq!(written.recv_timeout(bound).unwrap(), "admitted");
        started.recv_timeout(bound).unwrap();
        release.send(()).unwrap();
        assert_eq!(written.recv_timeout(bound).unwrap(), "latest");
        completion.recv_timeout(bound).expect("shutdown did not finish");
        closing.join().unwrap();
    }

    #[test]
    fn the_flush_at_the_end_of_oos_ui_ends_at_its_part_of_the_deadline() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a", "the writer hangs on this one");
        // a flush without a bound would wait for the hung write: it answers only after 20 s
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            let _ = results.send(Err(std::io::Error::other("too late")));
        });
        let t = Instant::now();
        s.flush_until("b".into(), t + Duration::from_millis(100));
        assert!(t.elapsed() < Duration::from_secs(10), "it waited for the writer: {:?}", t.elapsed());
        assert!(s.cut.load(Ordering::SeqCst), "the job in hand writes nothing from now on");
        assert!(s.worker.is_none() && jobs.try_recv().is_err(), "no later write is admitted");
    }

    #[test]
    fn the_last_join_of_the_writer_ends_at_the_bound_too() {
        // a writer whose thread does not return after its last job: what it holds takes 20 s to let go
        struct Stall(std::sync::mpsc::Receiver<()>);
        impl Drop for Stall {
            fn drop(&mut self) {
                let _ = self.0.recv_timeout(Duration::from_secs(20));
            }
        }
        let (release, gate) = std::sync::mpsc::channel();
        let stall = Stall(gate);
        let mut s = manual().0;
        s.worker = Some(
            Worker::spawn("startup-stall", move |text: String| -> Saved {
                let _ = &stall;
                Ok(text)
            })
            .unwrap(),
        );
        let t = Instant::now();
        s.flush_until("b".into(), t + Duration::from_millis(200));
        assert!(t.elapsed() < Duration::from_secs(10), "it joined the writer without a bound: {:?}", t.elapsed());
        assert_eq!(s.persisted.as_deref(), Some("b"), "the flush itself finished");
        let _ = release.send(());
    }

    /// A card directory of its own, mounted as `options` says (None: not mounted), and an update state.
    struct Card {
        dir: PathBuf,
        mounts: String,
    }
    impl Card {
        fn new(name: &str, options: Option<&str>) -> Card {
            let dir = std::env::temp_dir().join(format!("oos-safe-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let mounts =
                options.map_or(String::new(), |o| format!("/dev/mmcblk1p5 {} ext4 {},noatime 0 0\n", dir.display(), o));
            Card { dir, mounts: format!("proc /proc proc rw 0 0\n{}", mounts) }
        }
        fn setup(&self) -> PathBuf {
            self.dir.join("oos-ui.setup")
        }
        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.join(name)).ok()
        }
        fn safe(&self) -> Option<PathBuf> {
            match quarantine(&self.setup(), &self.mounts, &self.dir.join("state")).unwrap() {
                Quarantined::SetAside(bad) => Some(bad),
                _ => None,
            }
        }
    }
    impl Drop for Card {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn safe_start_sets_the_card_setup_aside_and_keeps_three() {
        let card = Card::new("rotate", Some("rw"));
        assert_eq!(card.safe(), None, "no setup on the card: nothing to set aside");
        for n in 1..=4 {
            std::fs::write(card.setup(), format!("setup {}", n)).unwrap();
            assert_eq!(card.safe(), Some(card.dir.join("oos-ui.setup.bad")));
        }
        assert_eq!(card.read("oos-ui.setup"), None);
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("setup 4"));
        assert_eq!(card.read("oos-ui.setup.bad.1").as_deref(), Some("setup 3"));
        assert_eq!(card.read("oos-ui.setup.bad.2").as_deref(), Some("setup 2"));
        let setups = std::fs::read_dir(&card.dir).unwrap().flatten();
        let setups = setups.filter(|e| e.file_name().to_string_lossy().starts_with("oos-ui.setup")).count();
        assert_eq!(setups, 3, "the oldest is dropped");
    }

    #[test]
    fn safe_start_leaves_a_card_alone_that_is_absent_read_only_or_on_trial() {
        for (name, options, state) in [
            ("absent", None, None),
            ("ro", Some("ro"), None),
            ("trial", Some("rw"), Some("current.build 20261205-120000\ntrial 1\nmode oneshot\n")),
        ] {
            let card = Card::new(name, options);
            std::fs::write(card.setup(), "kept").unwrap();
            if let Some(state) = state {
                std::fs::write(card.dir.join("state"), state).unwrap();
            }
            assert_eq!(card.safe(), None, "{}", name);
            assert_eq!(card.read("oos-ui.setup").as_deref(), Some("kept"), "{}", name);
            assert_eq!(card.read("oos-ui.setup.bad"), None, "{}", name);
        }
        let card = Card::new("remounted", Some("rw"));
        std::fs::write(card.setup(), "kept").unwrap();
        let ro = format!("{}/dev/mmcblk1p5 {} ext4 ro 0 0\n", card.mounts, card.dir.display());
        assert_eq!(
            quarantine(&card.setup(), &ro, &card.dir.join("state")).unwrap(),
            Quarantined::Kept,
            "the last line counts"
        );
        std::fs::write(card.dir.join("state"), "trial 0\n").unwrap();
        assert_eq!(card.safe(), None, "a trial not started yet is pending too");
        std::fs::write(card.dir.join("state"), "current.build 20261205-120000\nmode oneshot\n").unwrap();
        assert!(card.safe().is_some(), "a confirmed image is no trial");
    }

    #[test]
    fn after_a_safe_start_the_defaults_replace_only_a_card_setup_set_aside_and_only_after_the_window() {
        let trial = "current.build 20261205-120000\ntrial 1\nmode oneshot\n";
        for (name, state, set_aside) in [("window", None, true), ("window-trial", Some(trial), false)] {
            let card = Card::new(name, Some("rw"));
            let ram = card.dir.join("ram.setup");
            std::fs::write(card.setup(), "crashing").unwrap();
            std::fs::write(&ram, "crashing").unwrap();
            if let Some(state) = state {
                std::fs::write(card.dir.join("state"), state).unwrap();
            }
            let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
            let state = card.dir.join("state");
            assert_eq!(safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &state), set_aside, "{}", name);
            assert_eq!(crate::ui::testkit::toast_text(&ui), Some("Safe start: defaults"));
            assert!(!ram.exists(), "{}: a restart without --safe must not find the RAM copy", name);
            let kept = card.read("oos-ui.setup");
            let mut s = Startup::spawn(ram.clone(), card_of_run(Some(card.setup()), !set_aside));
            at(&mut s, "defaults", 0);
            at(&mut s, "defaults", 9);
            assert!(!s.pending());
            assert_eq!(card.read("oos-ui.setup"), kept, "{}: nothing written before the window", name);
            at(&mut s, "defaults", 10);
            assert!(s.pending());
            s.flush("defaults".into());
            assert_eq!(std::fs::read_to_string(&ram).unwrap(), "defaults", "{}", name);
            let (card_now, bad) = if set_aside { ("defaults", Some("crashing")) } else { ("crashing", None) };
            assert_eq!(card.read("oos-ui.setup").as_deref(), Some(card_now), "{}", name);
            assert_eq!(card.read("oos-ui.setup.bad").as_deref(), bad, "{}", name);
        }
    }

    // Break it catches: the setup worker the main loop starts again after a power action that did not go, writing
    // the card although the drain gave up (writes stay refused until the next start, drain.rs)
    #[test]
    fn after_an_unclean_close_the_setup_stays_in_ram() {
        let card = Card::new("unclean", Some("rw"));
        let mark = card.dir.join("oos-data.unclean");
        assert_eq!(card_unless_unclean(Some(card.setup()), &mark), Some(card.setup()));
        std::fs::write(&mark, "").unwrap();
        assert_eq!(card_unless_unclean(Some(card.setup()), &mark), None);
    }

    #[test]
    fn a_second_safe_start_of_a_crash_series_still_lets_the_defaults_reach_the_card() {
        let card = Card::new("series", Some("rw"));
        let ram = card.dir.join("ram.setup");
        std::fs::write(card.setup(), "crashing").unwrap();
        let state = card.dir.join("state");
        let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
        assert!(safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &state), "the first sets it aside");
        assert_eq!(quarantine(&card.setup(), &card.mounts, &state).unwrap(), Quarantined::NoSetup);
        assert!(safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &state), "nothing to keep: card allowed");
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("crashing"), "the set-aside copy stays");
        let mut s = Startup::spawn(ram.clone(), card_of_run(Some(card.setup()), false));
        at(&mut s, "defaults", 0);
        at(&mut s, "defaults", 10);
        s.flush("defaults".into());
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("defaults"));
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("crashing"));
    }

    #[test]
    fn safe_start_removes_the_ram_copy_also_when_the_card_is_absent() {
        let card = Card::new("ram", None);
        let ram = card.dir.join("ram.setup");
        std::fs::write(&ram, "crashing").unwrap();
        std::fs::write(card.setup(), "kept").unwrap();
        let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
        assert!(!safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &card.dir.join("state")));
        assert!(!ram.exists());
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("kept"));
        assert!(!safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &card.dir.join("state")), "no RAM copy");
        assert_eq!(card_of_run(Some(card.setup()), true), None);
    }

    #[test]
    fn a_failed_directory_sync_after_the_rename_still_counts_as_set_aside() {
        let card = Card::new("sync", Some("rw"));
        std::fs::write(card.setup(), "crashing").unwrap();
        let failing = |_: &Path| Err(std::io::Error::other("injected sync failure"));
        let bad = card.dir.join("oos-ui.setup.bad");
        assert_eq!(
            quarantine_with(&card.setup(), &card.mounts, &card.dir.join("state"), failing).unwrap(),
            Quarantined::SetAside(bad)
        );
        assert_eq!(card.read("oos-ui.setup"), None);
        assert_eq!(card.read("oos-ui.setup.bad").as_deref(), Some("crashing"));
    }

    // Break it catches: the trial check read without the update lock, so an install could begin a trial between the
    // check and the rename and the setup was set aside during that trial
    #[test]
    fn safe_start_leaves_the_card_alone_while_an_update_holds_the_lock() {
        let card = Card::new("locked", Some("rw"));
        std::fs::write(card.setup(), "kept").unwrap();
        let state = card.dir.join("state");
        // an install in the middle of its transaction: it holds the lock and writes the trial only later
        let install = oos_hal::update::lock(&state).unwrap();
        assert_eq!(quarantine(&card.setup(), &card.mounts, &state).unwrap(), Quarantined::Kept);
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("kept"));
        assert_eq!(card.read("oos-ui.setup.bad"), None);
        std::fs::write(&state, "current.build 20261205-120000\ntrial 0\nmode oneshot\n").unwrap();
        drop(install);
        assert_eq!(card.safe(), None, "the trial it wrote counts");
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("kept"));
    }

    #[test]
    fn safe_start_holds_the_update_lock_from_the_trial_check_through_the_rename() {
        let card = Card::new("held", Some("rw"));
        std::fs::write(card.setup(), "crashing").unwrap();
        let state = card.dir.join("state");
        // the sync runs after the rename: an install that tries to begin a trial now finds the lock taken
        let during = |_: &Path| {
            assert!(oos_hal::update::try_lock(&state).unwrap().is_none(), "the lock is held through the rename");
            Ok(())
        };
        assert_eq!(
            quarantine_with(&card.setup(), &card.mounts, &state, during).unwrap(),
            Quarantined::SetAside(card.dir.join("oos-ui.setup.bad"))
        );
        assert!(!oos_hal::update::busy(&state), "given back once the setup is set aside");
    }

    #[test]
    fn a_failed_rotation_leaves_the_card_setup_in_place_and_keeps_to_ram() {
        let card = Card::new("rotation", Some("rw"));
        std::fs::write(card.setup(), "crashing").unwrap();
        std::fs::write(card.dir.join("oos-ui.setup.bad.1"), "older").unwrap();
        // `.bad.1` cannot move onto a directory that is not empty: the rotation fails before the card's rename
        std::fs::create_dir(card.dir.join("oos-ui.setup.bad.2")).unwrap();
        std::fs::write(card.dir.join("oos-ui.setup.bad.2").join("x"), "").unwrap();
        assert!(quarantine(&card.setup(), &card.mounts, &card.dir.join("state")).is_err());
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("crashing"));
        let mut ui = crate::ui::Ui::new(crate::wave::Source::Demo { t: 0.0 });
        let ram = card.dir.join("ram.setup");
        assert!(!safe_start_in(&mut ui, &ram, &card.setup(), &card.mounts, &card.dir.join("state")), "RAM only");
        assert_eq!(card.read("oos-ui.setup").as_deref(), Some("crashing"));
    }

    #[test]
    fn a_ram_copy_that_cannot_be_removed_is_emptied() {
        use std::os::unix::fs::PermissionsExt;
        let card = Card::new("ram-locked", None);
        let tmp = card.dir.join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        let ram = tmp.join("oos-ui.setup");
        std::fs::write(&ram, "crashing").unwrap();
        let mode = |m: u32| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        drop_ram_copy(&ram);
        let left = std::fs::read_to_string(&ram);
        mode(0o755);
        match left {
            // the directory refused the removal, the file itself could still be written
            Ok(text) => assert_eq!(text, "", "an empty setup restores the defaults"),
            // a user the directory's mode does not hold back (root) removed it
            Err(e) => assert_eq!(e.kind(), ErrorKind::NotFound),
        }
        let (m, bad) = crate::store::parse_setup_lenient("");
        assert!(bad.is_empty());
        assert!(m == crate::model::Model::default(), "an empty setup is the default setup");
    }

    // Break it catches: a candidate that crosses its window during the drain, promoted and written after the power tap.
    #[test]
    fn nothing_is_promoted_from_the_tap_on_and_the_window_restarts_after_a_clean_return() {
        let (mut s, jobs, _results) = manual();
        at(&mut s, "a", 0);
        gate(Gate::Closing { until: Instant::now(), report: None, unclean: None });
        at(&mut s, "a", 10);
        at(&mut s, "a", 30);
        assert!(jobs.try_recv().is_err(), "nothing submitted while closing");
        gate(Gate::Open);
        at(&mut s, "a", 31);
        at(&mut s, "a", 40);
        assert!(jobs.try_recv().is_err(), "the window starts again");
        at(&mut s, "a", 41);
        assert_eq!(jobs.try_recv().unwrap(), "a");
    }

    // Break it catches: the last flush of a power action joining a hung writer without a limit, which holds the
    // power-off for ever, or a write admitted after it.
    #[test]
    fn the_flush_of_a_power_action_gives_up_at_the_drains_bound_and_reports_it() {
        let card = Card::new("late", Some("rw"));
        let (report, unclean) = (card.dir.join("oos-close.report"), card.dir.join("oos-data.unclean"));
        std::fs::write(&report, "not finished: held save\n").unwrap();
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        // the drain used its whole bound: the write that hangs gets no more time
        gate(Gate::Closing { until: Instant::now(), report: Some(report), unclean: Some(unclean.clone()) });
        s.flush("b".into());
        assert!(s.worker.is_none(), "no later write admitted");
        assert!(jobs.try_recv().is_err(), "the latest setup is not handed to the hung writer");
        let lines = "not finished: held save\nnot finished: startup setup\n";
        assert_eq!(card.read("oos-close.report").as_deref(), Some(lines));
        assert!(unclean.exists(), "oos-data-close will not reopen");
        assert!(s.cut.load(Ordering::SeqCst), "the job left behind writes nothing");
        drop(results);
        // the worker the main loop starts again when the power did not go: shut until the next start
        let (mut again, jobs, _results) = manual();
        at(&mut again, "c", 0);
        at(&mut again, "c", 100);
        again.flush("c".into());
        assert!(jobs.try_recv().is_err());
        gate(Gate::Open);
    }

    // Break it catches: the writer left behind at the bound still writing the card while `oos-data-close close` runs
    // (a dropped worker finishes the job in hand).
    #[test]
    fn a_setup_write_left_behind_at_the_bound_writes_nothing() {
        let card = Card::new("cut", Some("rw"));
        let (ram, setup) = (card.dir.join("ram.setup"), card.setup());
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (ended, end) = std::sync::mpsc::channel();
        let mut s = Startup::spawn_with(ram.clone(), |temporary, cut| {
            Worker::spawn("startup-cut", move |text: String| {
                // the write hangs until the test lets it go, as `holdsetup` makes it on a unit
                let _ = held.recv();
                let r = setup_write(Some(&setup), &temporary, text, &cut);
                let _ = ended.send(r.is_ok());
                r
            })
        });
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert!(s.pending());
        gate(Gate::Closing { until: Instant::now(), report: None, unclean: None });
        s.flush("a".into());
        assert!(s.worker.is_none(), "left behind");
        release.send(()).unwrap();
        let hang_guard = Duration::from_secs(60);
        assert_eq!(end.recv_timeout(hang_guard), Ok(false), "the job ended without writing");
        assert_eq!(card.read("oos-ui.setup"), None, "nothing on the card");
        assert!(!ram.exists());
        gate(Gate::Open);
    }

    // Break it catches: the latest setup handed to the writer when the drain used its whole bound, a write that would
    // run into `oos-data-close close`.
    #[test]
    fn past_the_bound_the_latest_setup_is_not_handed_over() {
        let (mut s, jobs, _results) = manual();
        gate(Gate::Closing { until: Instant::now(), report: None, unclean: None });
        s.flush("changed".into());
        assert!(jobs.try_recv().is_err());
        assert!(s.worker.is_none());
        gate(Gate::Open);
    }

    // Break it catches: a bound that drops a flush the writer finishes in time.
    #[test]
    fn the_flush_of_a_power_action_within_the_bound_is_the_last_admitted_write() {
        let card = Card::new("intime", Some("rw"));
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        at(&mut s, "a", 10);
        assert_eq!(jobs.try_recv().unwrap(), "a");
        results.send(Ok("a".into())).unwrap();
        let until = Instant::now() + Duration::from_secs(60); // only a hang guard: the result is there
        gate(Gate::Closing { until, report: Some(card.dir.join("oos-close.report")), unclean: None });
        s.flush("a".into());
        assert_eq!(s.persisted.as_deref(), Some("a"));
        assert!(s.worker.is_none());
        assert_eq!(card.read("oos-close.report"), None, "nothing to report");
        s.flush("b".into());
        assert_eq!(s.persisted.as_deref(), Some("a"), "the flush before the close was the last one");
        gate(Gate::Open);
    }

    #[test]
    fn a_held_setup_write_waits_once() {
        let hold = AtomicU64::new(1500);
        assert_eq!(take_hold(&hold), Duration::from_millis(1500));
        assert_eq!(take_hold(&hold), Duration::ZERO);
    }

    #[test]
    fn worker_failure_and_oversized_text_disable_writes_safely() {
        let (mut s, jobs, results) = manual();
        at(&mut s, "a", 0);
        s.observe("x".repeat(MAX_TEXT + 1), Duration::from_secs(10), true);
        assert!(jobs.try_recv().is_err());
        drop(results);
        at(&mut s, "a", 100);
        assert!(s.worker.is_none());
    }
}
