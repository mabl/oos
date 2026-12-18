// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Signed updates in the GUI (docs/update.md): System > Update shows the update state, System > Roll back update
//! writes the kept image back (two taps within 5 s), System > Start OOS again selects OOS for the next power-on once
//! more (two taps, `oos-update arm`, what `oos-boot-oos-again` runs), the web page /update takes a package (http.rs).
//! The work is done by /bin/oos-update in a child process (the card writes take a few seconds); its result comes as a
//! dialog.
//! A notice from the start-up watcher (/tmp/oos-update.notice: rolled back after a failed start) is shown once.

use super::*;
use oos_hal::update::{self, pkg, State};
use std::path::Path;

const BIN: &str = "/bin/oos-update";
/// The longest `oos-update status --quick` may take for the page /update (on the DHO924S it took about 0.04 s,
/// verified on the unit 2026-11-20).
const STATUS_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
const NOTICE: &str = "/tmp/oos-update.notice";
const UPLOAD: &str = "/tmp/oos-update.upload";
const JOB_LOG: &str = "/tmp/oos-update.job";

pub(super) struct UpdateUi {
    /// the card holds the stock system next to OOS (`Backend::has_stock`, from the board file): a card of our own has
    /// no boot selection, so neither Boot mode nor Start OOS again nor Back to stock
    stock: bool,
    job: Option<(std::process::Child, String)>,
    /// first tap on Roll back: the second must come before this time
    arm_until: f64,
    /// the same for Start OOS again
    again_until: f64,
    next_check: f64,
    notice_shown: String,
    /// output of the last job (web page)
    pub(super) last: String,
}

impl Default for UpdateUi {
    fn default() -> Self {
        UpdateUi {
            stock: update::card::Backend::of_board_file().has_stock(),
            job: None,
            arm_until: 0.0,
            again_until: 0.0,
            next_check: 0.0,
            notice_shown: String::new(),
            last: String::new(),
        }
    }
}

/// What a card of our own says where the stock card has a boot selection.
const NO_STOCK: &str = "A card of our own has no stock system: OOS starts at every power-on";

fn state() -> Option<State> {
    Path::new(update::STATE_PATH).parent().filter(|d| d.exists())?;
    State::load(Path::new(update::STATE_PATH)).ok()
}

/// What a tap of System > Start OOS again does.
#[derive(Debug, PartialEq)]
enum Again {
    /// an update job runs: refused
    Busy,
    /// OOS starts at every power-on already: refused
    Persist,
    /// the first tap, or one after the 5 s ran out: asks
    Ask,
    /// the second tap within 5 s: `oos-update` with these arguments (what `oos-boot-oos-again` runs)
    Run(&'static [&'static str]),
}

/// The step of a tap at `now`, with the second tap open until `until` (0: no first tap yet).
fn again_step(busy: bool, persist: bool, now: f64, until: f64) -> Again {
    if busy {
        Again::Busy
    } else if persist {
        Again::Persist
    } else if until == 0.0 || now > until {
        Again::Ask
    } else {
        Again::Run(&["arm"])
    }
}

/// The provenance of the image in recovery, as the state keeps it (ADR 0106).
fn release_line(e: &update::Entry) -> String {
    e.release.as_ref().map_or("Not a checked release".into(), |t| format!("Release {} of dekajoule/oos", t))
}

impl Ui {
    /// Dialog lines of System > Update.
    pub(super) fn update_lines(&self) -> Vec<String> {
        let mut d = vec!["Update".to_string()];
        if let Some(b) = oos_system::system::running_build() {
            d.push(format!("Running {}", b));
        }
        match state() {
            None => d.push("No update installed yet".into()),
            Some(st) => {
                let b = |e: &Option<update::Entry>| {
                    e.as_ref().map_or("-".to_string(), |e| update::short(&e.build).to_string())
                };
                d.push(format!("Recovery {}{}", b(&st.current), if st.trial.is_some() { " (on trial)" } else { "" }));
                if let Some(e) = &st.current {
                    d.push(release_line(e));
                }
                d.push(format!("Rollback image {}", b(&st.previous)));
                if self.upd.stock {
                    d.push(format!("Boot mode {}", if st.persist { "persist" } else { "one-shot" }));
                } else {
                    d.push("Starts OOS at every power-on (U-Boot)".into());
                }
                if let Some(t) =
                    update::kexec::evidence::Evidence::for_state(Path::new(update::STATE_PATH)).and_then(|e| e.newest())
                {
                    d.push(update::kexec::evidence::brief(&t, &update::kexec::evidence::boot()));
                }
                if !st.event.is_empty() {
                    // the event may quote a build name from a package: any characters
                    let mut e: String = st.event.chars().take(43).collect();
                    if e.len() < st.event.len() {
                        e.push('…');
                    }
                    d.push(e);
                }
            }
        }
        if self.upd.job.is_some() {
            d.push("Working ...".into());
        }
        d.extend(["".into(), "Install: web page :8080/update".into(), "Tap to close".into()]);
        d
    }

    /// What the web page /update shows (http.rs): the state as `oos-update status --quick` gives it. It runs a
    /// program and waits for it, so the web server calls it on a thread of its own, never in the frame loop (#205);
    /// at most `STATUS_LIMIT`, so a program that hangs on the card holds that thread, one of the two senders of the
    /// large answers, no longer.
    pub fn update_status() -> String {
        let mut cmd = std::process::Command::new(BIN);
        cmd.args(["status", "--quick"]);
        output_within(cmd, STATUS_LIMIT).unwrap_or_else(|e| format!("{}: {}", BIN, e))
    }

    /// The result of the last upload, as the web page /update shows it.
    pub fn update_last(&self) -> &str {
        &self.upd.last
    }

    /// Boot mode, Start OOS again and Back to stock are in the menu: only on the stock card, the only one with a stock
    /// system to choose.
    pub(super) fn boot_choice(&self) -> bool {
        self.upd.stock
    }

    /// System > Boot mode.
    pub(super) fn boot_mode(&self) -> &'static str {
        if state().is_some_and(|s| s.persist) {
            "Persist"
        } else {
            "One-shot"
        }
    }

    /// Persist keeps OOS as the system from now on, One-shot makes the next power-on start stock.
    pub(super) fn boot_mode_toggle(&mut self) {
        if !self.upd.stock {
            return self.toast(NO_STOCK);
        }
        if self.update_busy() {
            return self.toast("An update job is running");
        }
        let to = if state().is_some_and(|s| s.persist) { "oneshot" } else { "persist" };
        self.update_spawn(&["mode", to], "Boot mode");
    }

    /// System > Back to stock: says what the next power-on really does.
    pub(super) fn stock_tap(&mut self) {
        if !self.upd.stock {
            self.toast(NO_STOCK);
        } else if state().is_some_and(|s| s.persist) {
            self.toast("Boot mode is Persist: set it to One-shot, then power-cycle");
        } else {
            self.toast("Power-cycle the scope: stock boots next");
        }
    }

    /// System > Start OOS again: with Boot mode One-shot, the next power-on starts OOS once more instead of stock.
    /// First tap asks, the second (within 5 s) runs `oos-update arm`, the command `oos-boot-oos-again` runs: it checks
    /// that `recovery` holds an image the loader takes and only then writes the magic of `boot` (docs/boot.md). The
    /// dialog of the job says what it did.
    pub(super) fn boot_again_tap(&mut self) {
        if !self.upd.stock {
            return self.toast(NO_STOCK);
        }
        let persist = state().is_some_and(|s| s.persist);
        match again_step(self.update_busy(), persist, self.now, self.upd.again_until) {
            Again::Busy => self.toast("An update job is running"),
            Again::Persist => self.toast("Boot mode is Persist: OOS starts at every power-on"),
            Again::Ask => {
                self.upd.again_until = self.now + 5.0;
                self.toast("Tap again: OOS starts at the next power-on, once more");
            }
            Again::Run(args) => {
                self.upd.again_until = 0.0;
                self.update_spawn(args, "Start OOS again");
            }
        }
    }

    /// System > Roll back update: first tap asks, second (within 5 s) runs it.
    pub(super) fn update_rollback_tap(&mut self) {
        if self.update_busy() {
            return self.toast("An update job is running");
        }
        let Some(st) = state() else { return self.toast("No rollback image (no update installed)") };
        let Some(prev) = st.previous else { return self.toast("No rollback image kept") };
        if st.current.as_ref().is_some_and(|c| c.sha256 == prev.sha256) {
            return self.toast("Recovery already holds the rollback image");
        }
        if self.now > self.upd.arm_until {
            self.upd.arm_until = self.now + 5.0;
            return self.toast(&format!("Tap again to roll back to {}", update::short(&prev.build)));
        }
        self.upd.arm_until = 0.0;
        self.update_spawn(&["rollback", "--execute"], "Roll back");
    }

    /// A package from the web page: checked here (signature, image hash, release statement) before the child process
    /// writes the card.
    pub fn update_upload(&mut self, body: &[u8]) -> Result<String, String> {
        // a settings file that cannot be read may hold the switch: refused (fail closed)
        self.update_upload_with(body, update::releases_only()?)
    }

    /// `update_upload` with the switch `update.releases_only` as given.
    fn update_upload_with(&mut self, body: &[u8], releases_only: bool) -> Result<String, String> {
        if self.update_busy() {
            return Err("an update job is running".into());
        }
        // nothing is written once the power action has begun (drain.rs)
        if self.closing() {
            return Err("the scope is shutting down, nothing written".into());
        }
        // a package for the other way of starting (stock loader or U-Boot) is refused here already, by its target
        let backend = update::card::Backend::of_board_file();
        let (h, img) = pkg::verify(body, &update::trusted_keys(), backend)?;
        // the release statement (ADR 0106): a false one never, with the switch on only a release (checked again later)
        let pv = update::release::admit(&h.manifest, &update::release_keys(), releases_only)?.line();
        // and by its image (`update::check_package`, without hashing the image again)
        update::card::check_image_for(img, backend)?;
        std::fs::write(UPLOAD, body).map_err(|e| format!("{}: {}", UPLOAD, e))?;
        let b = update::short(&h.manifest.build).to_string();
        if !self.update_spawn(&["install", UPLOAD, "--execute"], "Install") {
            return Err(format!("{} could not be started, nothing installed", BIN));
        }
        Ok(if update::kexec::announced(&h.manifest) {
            format!("signature ok, build {}: the scope restarts into it by kexec, installs it from there unless a check refuses it, and then restarts by itself into its trial start (about two to two and a half minutes; leave it on until System > Update shows the result). If the scope's screen asks for a power cycle instead, switch it off and on\n{}", b, pv)
        } else {
            format!("signature ok, installing build {} (the result shows on the scope and on this page)\n{}", b, pv)
        })
    }

    /// A job of ours is running, or another process (the start-up watcher) holds the update lock: the card is being
    /// written, so no second job and no power-off from here.
    pub(super) fn update_busy(&self) -> bool {
        self.upd.job.is_some() || update::busy(std::path::Path::new(update::STATE_PATH))
    }

    /// Starts `oos-update`; false when that failed (toast).
    fn update_spawn(&mut self, args: &[&str], what: &str) -> bool {
        if self.closing() {
            self.toast("Shutting down: not started");
            return false;
        }
        let log = match std::fs::File::create(JOB_LOG) {
            Ok(f) => f,
            Err(e) => {
                self.toast(&format!("{}: {}", JOB_LOG, e));
                return false;
            }
        };
        let err = log.try_clone();
        let mut c = std::process::Command::new(BIN);
        c.args(args).stdout(log).stdin(std::process::Stdio::null());
        if let Ok(e) = err {
            c.stderr(e);
        }
        match c.spawn() {
            Ok(ch) => {
                self.upd.job = Some((ch, what.into()));
                self.toast(&format!("{} ...", what));
                true
            }
            Err(e) => {
                self.toast(&format!("{}: {}", BIN, e));
                false
            }
        }
    }

    /// From `step`: the running job, and the watcher's notice (twice a second).
    pub(super) fn update_poll(&mut self) {
        if self.now < self.upd.next_check {
            return;
        }
        self.upd.next_check = self.now + 0.5;
        if let Some((ch, what)) = &mut self.upd.job {
            if let Ok(Some(st)) = ch.try_wait() {
                let what = what.clone();
                self.upd.job = None;
                let out = std::fs::read_to_string(JOB_LOG).unwrap_or_default();
                self.upd.last = out.clone();
                let mut d = vec![format!("{} {}", what, if st.success() { "done" } else { "FAILED" })];
                d.extend(wrap_lines(&out, 44).into_iter().rev().take(9).collect::<Vec<_>>().into_iter().rev());
                d.push("Tap to close".into());
                self.dialog = Some(d);
                if what == "Install" {
                    let _ = std::fs::remove_file(UPLOAD);
                }
            }
        }
        // (not in unit tests: a notice file on the build machine must not open dialogs there)
        if let Ok(n) =
            std::fs::read_to_string(NOTICE).map_err(|_| ()).and_then(|n| if cfg!(test) { Err(()) } else { Ok(n) })
        {
            let n = n.trim().to_string();
            if !n.is_empty() && n != self.upd.notice_shown && self.dialog.is_none() && !self.start_up_active() {
                self.upd.notice_shown = n.clone();
                let mut d = vec!["Update".to_string()];
                d.extend(wrap_lines(&n, 44));
                d.push("Tap to close".into());
                self.dialog = Some(d);
            }
        }
    }
}

/// Text wrapped at word boundaries to `w` characters.
fn wrap_lines(t: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in t.lines().filter(|l| !l.trim().is_empty()) {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > w {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// What `cmd` writes to stdout and then to stderr, when it ends within `limit`; else it is killed and the answer says
/// so. Its output is read while it runs, so a long one cannot stall it.
fn output_within(mut cmd: std::process::Command, limit: std::time::Duration) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut got = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut got);
            }
            got
        })
    };
    let out = reader(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = reader(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let until = std::time::Instant::now() + limit;
    // a program given up on is killed and reaped on a thread of its own: one stuck in I/O of the card dies only when
    // that I/O returns, and the caller must not wait for that; the readers end when its pipes close
    let give_up = |mut child: std::process::Child, why: String| {
        let _ = child.kill();
        let _ = std::thread::Builder::new().name("reap".into()).spawn(move || drop(child.wait()));
        Err(why)
    };
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(10)),
            Ok(None) => return give_up(child, format!("no answer within {} s, stopped", limit.as_secs_f32())),
            Err(e) => return give_up(child, e.to_string()),
        }
    }
    let text =
        |t: std::thread::JoinHandle<Vec<u8>>| String::from_utf8_lossy(&t.join().unwrap_or_default()).into_owned();
    Ok(text(out) + &text(err))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that ends: its stdout, then its stderr, also when they are larger than a pipe holds. One that does
    /// not end in time is stopped, and the answer says so (the page /update shows it instead of waiting).
    #[test]
    fn output_within_reads_a_program_or_stops_it() {
        let sh = |script: &str| {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let limit = std::time::Duration::from_secs(60);
        assert_eq!(output_within(sh("echo state; echo warn >&2"), limit).as_deref(), Ok("state\nwarn\n"));
        let big = output_within(sh("head -c 300000 /dev/zero | tr '\\0' x"), limit).unwrap();
        assert_eq!(big.len(), 300_000);
        let e = output_within(sh("exec sleep 600"), std::time::Duration::from_millis(50)).unwrap_err();
        assert!(e.starts_with("no answer within 0.05 s"), "{e}");
        assert!(output_within(std::process::Command::new("/no/such/program"), limit).is_err());
    }

    #[test]
    fn the_update_page_names_the_release_of_recovery() {
        let e = update::Entry { release: Some("v0.3.0".into()), ..Default::default() };
        assert_eq!(release_line(&e), "Release v0.3.0 of dekajoule/oos");
        assert_eq!(release_line(&update::Entry::default()), "Not a checked release");
    }

    #[test]
    fn wraps_at_words() {
        let l =
            wrap_lines("Update 20261105-170000 failed its first start (oos-ui crashed 3 times). Build x restored.", 30);
        assert!(l.iter().all(|s| s.chars().count() <= 30), "{:?}", l);
        assert_eq!(
            l.join(" "),
            "Update 20261105-170000 failed its first start (oos-ui crashed 3 times). Build x restored."
        );
    }

    // Break it catches: Start OOS again writing the card on a single tap, or standing away from Boot mode
    #[test]
    fn start_oos_again_asks_first_and_stands_under_boot_mode() {
        let mut u = crate::ui::testkit::demo_ui();
        let items = u.items(MenuId::Utility);
        let i = items.iter().position(|&it| it == Item::BootMode).unwrap();
        assert_eq!(items.get(i + 1), Some(&Item::BootAgain));
        assert!(matches!(Ui::kind(Item::BootAgain), Kind::Action));
        u.boot_again_tap();
        assert!(u.upd.job.is_none(), "one tap writes nothing");
        assert!(u.toast.as_ref().unwrap().0.starts_with("Tap again"), "{:?}", u.toast);
        // the second tap only after the first has run out: asks again
        u.now += 6.0;
        u.boot_again_tap();
        assert!(u.upd.job.is_none() && u.toast.as_ref().unwrap().0.starts_with("Tap again"));
    }

    #[test]
    fn start_oos_again_runs_arm_on_the_second_tap_and_refuses_when_it_must() {
        assert_eq!(again_step(false, false, 3.0, 0.0), Again::Ask, "no first tap yet");
        assert_eq!(again_step(false, false, 3.0, 5.0), Again::Run(&["arm"]), "the second tap within 5 s");
        assert_eq!(again_step(false, false, 5.0, 5.0), Again::Run(&["arm"]), "at the last moment");
        assert_eq!(again_step(false, false, 5.1, 5.0), Again::Ask, "after the 5 s");
        assert_eq!(again_step(true, false, 3.0, 5.0), Again::Busy, "an update job runs");
        assert_eq!(again_step(false, true, 3.0, 5.0), Again::Persist, "Boot mode Persist");
        assert_eq!(again_step(true, true, 3.0, 5.0), Again::Busy, "a running job first");
        // what the shell's `oos-boot-oos-again` runs, so the two do the same
        let script = include_str!("../../../rootfs/initramfs/bin/oos-boot-oos-again");
        assert!(script.lines().any(|l| l.trim() == "exec oos-update arm"), "{script}");
    }

    /// Break it catches: a card of our own offering Back to stock, a one-shot Boot mode or Start OOS again, which
    /// promise a stock system (or a choice of it) that is not on the card; a tap that reaches them anyway writes
    /// nothing and says why.
    #[test]
    fn a_card_of_our_own_offers_no_boot_selection() {
        let mut u = crate::ui::testkit::demo_ui();
        // the build machine has no board file: the stock card
        assert!(u.boot_choice());
        let boot = [Item::BootMode, Item::BootAgain, Item::Stock];
        assert!(boot.iter().all(|i| u.items(MenuId::Utility).contains(i)));
        u.upd.stock = false;
        let items = u.items(MenuId::Utility);
        assert!(!boot.iter().any(|i| items.contains(i)), "{:?}", items);
        assert!(items.contains(&Item::Update) && items.contains(&Item::UpdateRollback));
        for tap in [Ui::stock_tap, Ui::boot_again_tap, Ui::boot_mode_toggle] {
            u.toast = None;
            u.upd.again_until = u.now + 5.0;
            tap(&mut u);
            assert!(u.upd.job.is_none(), "nothing runs");
            assert_eq!(u.toast.as_ref().unwrap().0, NO_STOCK);
        }
    }

    #[test]
    fn upload_refuses_unsigned_packages() {
        let mut u = crate::ui::testkit::demo_ui();
        let e = u.update_upload(b"OOS-UPDATE 1\ntarget dho900-recovery\n\nxx").unwrap_err();
        assert!(e.contains("signature") || e.contains("header"), "{}", e);
        assert!(u.upd.job.is_none());
    }

    // Break it catches: an upload that takes a false release statement, or anything but a release while the scope takes
    // only releases, and writes it (ADR 0106)
    #[test]
    fn upload_refuses_a_false_statement_and_takes_only_releases_when_asked() {
        // signed with the community key, whose secret is public: anyone can make these
        let seed = pkg::parse_keys(include_str!("../../../keys/community-signing.key"))[0];
        let plain = pkg::build(&seed, "20261207-120000", "6.12.115+", b"image").unwrap();
        let mut m = pkg::verify_header(&plain, &update::trusted_keys()).unwrap().manifest;
        // named after the tree's release key, without its signature
        let rsig = format!("{} {}", update::hash::hex(&pkg::key_id(&update::release_keys()[0])), "0".repeat(128));
        for (k, v) in [("release", "v0.3.0".to_string()), ("attestation", "ab".repeat(32)), ("rsig", rsig)] {
            m.extra.push((k.into(), v));
        }
        let forged = pkg::sign_manifest(&seed, &m, b"image").unwrap();
        let mut u = crate::ui::testkit::demo_ui();
        for only in [false, true] {
            let e = u.update_upload_with(&forged, only).unwrap_err();
            assert!(e.contains("RELEASE SIGNATURE INVALID"), "{}", e);
        }
        let e = u.update_upload_with(&plain, true).unwrap_err();
        assert!(e.contains("installs only releases"), "{}", e);
        assert!(u.upd.job.is_none(), "refused before the package is written");
    }

    // Break it catches: an upload that writes the package after Power off or Restart began, refused only at the spawn
    #[test]
    fn upload_after_the_power_tap_writes_nothing() {
        let mut u = crate::ui::testkit::demo_ui();
        u.close_begin(PowerAction::Off);
        // refused before the package is even read, so before it could be written
        let e = u.update_upload(b"OOS-UPDATE 1\ntarget dho900-recovery\n\nxx").unwrap_err();
        assert!(e.contains("shutting down"), "{}", e);
        assert!(u.upd.job.is_none());
    }

    /// A package signed with a trusted key but for an image started by U-Boot is refused by an image started by the
    /// stock loader (the build machine has no board file: the stock loader), before it is stored or a job starts.
    #[test]
    fn upload_refuses_a_package_for_the_other_backend() {
        let seed = pkg::parse_keys(include_str!("../../../keys/community-signing.key"))[0];
        let p = pkg::build_for(&seed, update::card::Backend::Uboot, "20261128-000000", "k", b"image", &[]).unwrap();
        let mut u = crate::ui::testkit::demo_ui();
        for only in [false, true] {
            let e = u.update_upload_with(&p, only).unwrap_err();
            assert!(e.contains("U-Boot") && e.contains(&pkg::target(update::card::Backend::Uboot)), "{}", e);
        }
        assert!(u.upd.job.is_none());
    }
}
