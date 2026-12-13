// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The tests of the update: packages built and signed here, then checked, installed to a card image in memory, tried
//! and rolled back, as `update::apply` and the first install do it on a unit. A new case of the update gets its test
//! here; the made-up keys and boot images come from the helpers at the top.

use super::card::*;
use super::*;
use std::path::PathBuf;

pub(super) const SEED: [u8; 32] = [9; 32];

pub(super) fn pk() -> [u8; 32] {
    ed25519::public_key(&SEED)
}

/// A boot image as boot/oos-bootimg.py builds it (tiny sections, distinct content per `tag`).
pub(super) fn bootimg(tag: u8) -> Vec<u8> {
    bootimg_dt(tag, tag ^ 0xaa)
}

/// `bootimg` with the device tree section (`second`) filled with `dt`.
fn bootimg_dt(tag: u8, dt: u8) -> Vec<u8> {
    bootimg_second(tag, vec![dt; 300])
}

/// `bootimg` with this device tree section.
pub(super) fn bootimg_second(tag: u8, second: Vec<u8>) -> Vec<u8> {
    bootimg_parts(tag, vec![tag ^ 0x55; 1000], second)
}

/// `bootimg` whose initramfs names its build (gzip of a newc archive with etc/oos-build, as a real image).
pub(super) fn bootimg_build(tag: u8, build: &str) -> Vec<u8> {
    let cpio = kexec::newc(&[("etc/oos-build", 0o100644, format!("{}\n", build).as_bytes())]);
    let mut rd = inflate::tests::gzip_stored(&cpio);
    rd.resize(rd.len().div_ceil(4) * 4, 0);
    bootimg_parts(tag, rd, vec![tag ^ 0xaa; 300])
}

pub(super) fn bootimg_parts(tag: u8, ramdisk: Vec<u8>, second: Vec<u8>) -> Vec<u8> {
    let page = 2048usize;
    let mut kernel = vec![tag; 4096 + 512];
    kernel[0x38..0x3c].copy_from_slice(b"ARM\x64");
    let mut h = vec![0u8; page];
    h[..8].copy_from_slice(b"ANDROID!");
    let put = |h: &mut Vec<u8>, at: usize, v: u32| h[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut h, 8, kernel.len() as u32);
    put(&mut h, 12, 0x0028_0000);
    put(&mut h, 16, ramdisk.len() as u32);
    put(&mut h, 20, 0x04bf_0000);
    put(&mut h, 24, second.len() as u32);
    put(&mut h, 36, page as u32);
    h[48..58].copy_from_slice(b"oos-dho900");
    let id = hash::sha1(&[
        &kernel,
        &(kernel.len() as u32).to_le_bytes(),
        &ramdisk,
        &(ramdisk.len() as u32).to_le_bytes(),
        &second,
        &(second.len() as u32).to_le_bytes(),
        &h[32..576],
    ]);
    h[576..596].copy_from_slice(&id);
    let mut out = h;
    for s in [&kernel, &ramdisk, &second] {
        out.extend_from_slice(s);
        out.resize(out.len().div_ceil(page) * page, 0);
    }
    out
}

pub(super) fn package(tag: u8, build: &str) -> Vec<u8> {
    pkg::build(&SEED, build, "6.12.115+", &bootimg(tag)).unwrap()
}

struct Fake {
    dir: PathBuf,
}

impl Fake {
    /// A sparse file laid out like the card: stock PARM text, `KRNL` in boot, `recovery` holding image `tag`
    /// (None: empty).
    fn new(name: &str, recovery: Option<u8>) -> Fake {
        let dir = std::env::temp_dir().join(format!("oos-update-test-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = std::fs::File::create(dir.join("card")).unwrap();
        f.set_len((OOSDATA_LBA + 0x8000) * SECTOR).unwrap();
        drop(f);
        let fk = Fake { dir };
        let parm = b"PARM\0\0\0\0FIRMWARE_VER:9.0\nCMDLINE:mtdparts=rk29xxnand:0x00002000@0x00002000(uboot),0x00002000@0x00004000(trust),0x00002000@0x00006000(misc),0x00008000@0x00008000(resource),0x0000C000@0x00010000(kernel),0x00010000@0x0001C000(boot),0x00020000@0x0002C000(recovery),0x00038000@0x0004C000(backup),-@0x004CE440(userdata:grow)\n";
        fk.poke(PARM_LBA, parm);
        fk.poke(BOOT_LBA, b"KRNL\x00\x10\x00\x00");
        if let Some(t) = recovery {
            fk.poke(RECOVERY_LBA, &bootimg(t));
        }
        fk
    }
    fn card(&self) -> Card {
        Card::open(&self.dir.join("card"), true).unwrap()
    }
    fn state(&self) -> PathBuf {
        self.dir.join("oos/update/state")
    }
    fn poke(&self, lba: u64, b: &[u8]) {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().write(true).open(self.dir.join("card")).unwrap();
        f.seek(SeekFrom::Start(lba * SECTOR)).unwrap();
        f.write_all(b).unwrap();
    }
    fn region(&self, r: Region) -> Vec<u8> {
        let mut c = self.card();
        let n = c.header(r).unwrap().map_or(2048, |h| h.len);
        c.read_image(r, n).unwrap().0
    }
    fn magic(&self) -> [u8; 4] {
        self.card().boot_magic().unwrap()
    }
    fn st(&self) -> State {
        State::load(&self.state()).unwrap()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const RUN: InstallOpt = InstallOpt { execute: true, downgrade: false, force: false };

/// The header fields of a boot image read through `bytes_at` as the old `le32` did, at every offset of a whole image
/// and of short ones: the same value, and a panic past the end at the same places.
#[test]
fn image_header_reader_matches_the_old_one() {
    let old = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let img = bootimg(3);
    for n in [0, 3, 4, 5, 607, 608, 2048, img.len()] {
        let b = &img[..n];
        for at in 0..n + 6 {
            let new = std::panic::catch_unwind(|| u32::from_le_bytes(crate::bytes_at(b, at))).ok();
            assert_eq!(new, std::panic::catch_unwind(|| old(b, at)).ok(), "at {} of {}", at, n);
            assert_eq!(new.is_some(), at + 4 <= n);
        }
    }
}

#[test]
fn image_check_matches_the_python_packer() {
    let img = bootimg(1);
    let info = check_image(&img).unwrap();
    assert_eq!(info.len, img.len());
    assert_eq!(info.name, "oos-dho900");
    let mut bad = img.clone();
    bad[3000] ^= 1;
    assert!(check_image(&bad).unwrap_err().contains("id mismatch"));
    let mut bad = img.clone();
    bad[37] = 0; // page size 2048 -> 0
    assert!(check_image(&bad).is_err());
}

#[test]
fn first_install_keeps_the_hand_installed_image() {
    let f = Fake::new("first", Some(1));
    let r = install(&mut f.card(), &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).unwrap();
    assert!(r.written, "{:?}", r.lines);
    assert_eq!(f.region(Region::Recovery), bootimg(2));
    assert_eq!(f.region(Region::Slot), bootimg(1));
    assert_eq!(&f.magic(), b"OOSK");
    let st = f.st();
    assert_eq!(st.trial, Some(0));
    assert_eq!(st.current.as_ref().unwrap().build, "20261105-170000 kernel x");
    assert!(st.previous.as_ref().unwrap().build.starts_with("untracked-"));
    // the stock copy at the start of backup and /oos after the slot stay untouched
    let mut c = f.card();
    assert!(c.read(BACKUP_LBA, 4096).unwrap().iter().all(|&b| b == 0));
    assert!(c.read(OOSDATA_LBA, 4096).unwrap().iter().all(|&b| b == 0));
}

#[test]
fn dry_run_writes_nothing() {
    let f = Fake::new("dry", Some(1));
    let opt = InstallOpt { execute: false, ..RUN };
    let r = install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &opt).unwrap();
    assert!(!r.written);
    assert!(r.lines.iter().any(|l| l.contains("dry run")));
    assert_eq!(f.region(Region::Recovery), bootimg(1));
    assert_eq!(&f.magic(), b"KRNL");
    assert!(!f.state().exists());
}

#[test]
fn trial_confirm_and_next_install() {
    let f = Fake::new("confirm", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    assert_eq!(boot_started(&f.state(), Some("20261105-170000")).unwrap(), Boot::Trial(1)); // first start of the trial image
    assert_eq!(f.st().trial, Some(1));
    assert!(confirm(&f.state(), None).unwrap());
    assert_eq!(f.st().trial, None);
    assert!(!confirm(&f.state(), None).unwrap());
    // the next update keeps the confirmed build 2 as the rollback image
    install(&mut f.card(), &f.state(), &package(3, "20261106-090000"), &[pk()], &RUN).unwrap();
    assert_eq!(f.region(Region::Slot), bootimg(2));
    assert_eq!(f.region(Region::Recovery), bootimg(3));
    assert_eq!(f.st().previous.unwrap().build, "20261105-170000");
}

#[test]
fn unconfirmed_trial_rolls_back_at_its_second_start() {
    let f = Fake::new("second", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    assert_eq!(boot_started(&f.state(), Some("20261105-170000")).unwrap(), Boot::Trial(1));
    // no confirmation, power cycle, OOS again
    assert_eq!(boot_started(&f.state(), Some("20261105-170000")).unwrap(), Boot::Rollback);
    let r = rollback(&mut f.card(), &f.state(), "not confirmed", true, None).unwrap();
    assert!(r.written);
    assert_eq!(f.region(Region::Recovery), bootimg(1));
    let st = f.st();
    assert_eq!(st.trial, None);
    assert!(st.event.contains("rolled back from 20261105-170000"), "{}", st.event);
    // a second rollback has nothing to do
    assert!(!rollback(&mut f.card(), &f.state(), "again", true, None).unwrap().written);
    // and the next install does not write the slot again (it already holds that image)
    let r = install(&mut f.card(), &f.state(), &package(4, "20261107-090000"), &[pk()], &RUN).unwrap();
    assert!(r.lines.iter().any(|l| l.contains("already holds")), "{:?}", r.lines);
    assert_eq!(f.region(Region::Slot), bootimg(1));
}

#[test]
fn install_over_a_trial_image_keeps_the_last_good_one() {
    let f = Fake::new("overtrial", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    // build 2 never confirmed; build 3 comes before
    install(&mut f.card(), &f.state(), &package(3, "20261105-180000"), &[pk()], &RUN).unwrap();
    assert_eq!(f.region(Region::Slot), bootimg(1));
    assert_eq!(f.region(Region::Recovery), bootimg(3));
}

#[test]
fn refusals_write_nothing() {
    let f = Fake::new("refuse", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    confirm(&f.state(), None).unwrap();
    let before = (f.region(Region::Recovery), f.region(Region::Slot), f.st());

    // older build
    let e = install(&mut f.card(), &f.state(), &package(5, "20261104-000000"), &[pk()], &RUN).unwrap_err();
    assert!(e.contains("older"), "{}", e);
    // unknown key
    let other = pkg::build(&[3; 32], "20261106-000000", "k", &bootimg(5)).unwrap();
    assert!(install(&mut f.card(), &f.state(), &other, &[pk()], &RUN).unwrap_err().contains("unknown key"));
    // a signed package with an image the loader would refuse
    let mut img = bootimg(5);
    img[5000] ^= 1;
    let p = pkg::build(&SEED, "20261106-000000", "k", &img).unwrap();
    assert!(install(&mut f.card(), &f.state(), &p, &[pk()], &RUN).unwrap_err().contains("id mismatch"));
    // the same image again
    let r = install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    assert!(!r.written);

    assert_eq!((f.region(Region::Recovery), f.region(Region::Slot), f.st()), before);

    // downgrade on request
    let opt = InstallOpt { downgrade: true, ..RUN };
    assert!(install(&mut f.card(), &f.state(), &package(5, "20261104-000000"), &[pk()], &opt).unwrap().written);
}

/// A release candidate and its final release (ADR 0119): the downgrade check reads the build, never the release tag.
/// The final release, built after its candidates, goes over them; a candidate after it is a downgrade; the next
/// version's candidate, built later, goes over the final release. As text the tags would sort the other way.
///
/// The packages carry release statements, signed with a test release key that the tree does not trust: each
/// statement checks against that key (so the tags are in the packages), but `install` keeps no release
/// (`current.release` is none), and the order is the builds' alone, whatever the release line says. That a statement
/// of a trusted key is checked and kept is `release.rs`'s `the_state_keeps_only_a_checked_release`.
#[test]
fn a_release_candidate_and_its_final_release_are_ordered_by_their_build_whatever_the_release_line_says() {
    let f = Fake::new("candidate", Some(1));
    let release = |n: u8, tag: &str, build: &str| {
        let r = pkg::Release { seed: [7; 32], tag, attestation: [0xab; 32] };
        let p = pkg::build_release(&SEED, &r, build, "6.12.115+", &bootimg(n), &[]).unwrap();
        let m = pkg::verify_header(&p, &[pk()]).unwrap().manifest;
        assert_eq!(Entry::checked(&m, &[ed25519::public_key(&[7; 32])]).release.as_deref(), Some(tag));
        p
    };
    let rc2 = release(2, "v0.3.0-rc.2", "20261210-100000");
    let step = |p: &[u8], opt: &InstallOpt| {
        let r = install(&mut f.card(), &f.state(), p, &[pk()], opt);
        confirm(&f.state(), None).unwrap();
        r
    };
    assert!(step(&rc2, &RUN).unwrap().written);
    assert_eq!(f.st().current.unwrap().release, None, "a test release key is not trusted");
    assert!(step(&release(3, "v0.3.0", "20261212-090000"), &RUN).unwrap().written, "the final over its candidate");
    let e = step(&rc2, &RUN).unwrap_err();
    assert!(e.contains("older than the installed 20261212-090000"), "{}", e);
    assert_eq!(f.region(Region::Recovery), bootimg(3));
    assert!(step(&release(4, "v0.3.1-rc.1", "20261215-080000"), &RUN).unwrap().written, "the next candidate");
    let opt = InstallOpt { downgrade: true, ..RUN };
    assert!(step(&rc2, &opt).unwrap().written, "an older candidate with --downgrade");
    assert_eq!(f.region(Region::Recovery), bootimg(2));
}

#[test]
fn foreign_slot_data_and_layout_are_refused() {
    let f = Fake::new("foreign", Some(1));
    f.poke(SLOT_LBA + 1000, b"something");
    let e = install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap_err();
    assert!(e.contains("not an OOS image"), "{}", e);
    assert_eq!(f.region(Region::Recovery), bootimg(1));

    let g = Fake::new("layout", Some(1));
    g.poke(PARM_LBA, &[b'x'; 1024]);
    let e = install(&mut g.card(), &g.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap_err();
    assert!(e.contains("partition table"), "{}", e);
}

#[test]
fn rollback_checks_the_slot_first() {
    let f = Fake::new("slotcheck", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    f.poke(SLOT_LBA + 8, b"\x77");
    let e = rollback(&mut f.card(), &f.state(), "test", true, None).unwrap_err();
    assert!(e.contains("does not hold"), "{}", e);
    assert_eq!(f.region(Region::Recovery), bootimg(2));
}

#[test]
fn state_text_round_trip() {
    let s = State {
        current: Some(Entry {
            build: "20261105-170000 kernel 6.12.115+".into(),
            sha256: [1; 32],
            len: 30689280,
            release: Some("v0.3.0".into()),
        }),
        previous: Some(Entry { build: "untracked-0123456789ab".into(), sha256: [2; 32], len: 1000, release: None }),
        trial: Some(1),
        persist: true,
        kexec: Some("20261108-090000".into()),
        staged: Some(Entry { build: "candidate".into(), sha256: [3; 32], len: 2048, release: None }),
        slot_owned: true,
        kexec_payload: Some(50_000_000),
        recovery_id: Some(([4; 20], [1; 32])),
        event: "installed 20261105-170000".into(),
    };
    assert_eq!(State::parse(&s.text()), s);
    assert_eq!(State::parse(""), State::default());
}

#[test]
fn trial_rule() {
    let h = |elapsed, ui_restarts, ui_up, startup_done| Health { elapsed, ui_restarts, ui_up, startup_done };
    assert_eq!(judge(&h(10.0, 0, 10.0, false)), Verdict::Wait);
    assert_eq!(judge(&h(30.0, 0, 25.0, false)), Verdict::Wait); // cold boot still running
    assert_eq!(judge(&h(40.0, 0, 21.0, true)), Verdict::Good);
    assert_eq!(judge(&h(40.0, 1, 21.0, true)), Verdict::Good); // one restart, then stable
    assert!(matches!(judge(&h(15.0, 3, 1.0, false)), Verdict::Bad(_)));
    // a hanging cold boot with a stable oos-ui is hardware trouble, not a bad build
    assert_eq!(judge(&h(180.0, 0, 170.0, false)), Verdict::Good);
    assert!(matches!(judge(&h(180.0, 2, 5.0, true)), Verdict::Bad(_)));
    assert!(matches!(judge(&h(180.0, 0, 0.0, false)), Verdict::Bad(_)));
}

#[test]
fn trial_follows_the_running_image() {
    let f = Fake::new("running", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    // recovery rewritten by hand (dd) and that image started: no count, no rollback, trial dropped
    match boot_started(&f.state(), Some("20261105-190000 kernel x")).unwrap() {
        Boot::Dropped(m) => assert!(m.contains("not the one on trial"), "{}", m),
        b => panic!("{:?}", b),
    }
    let st = f.st();
    assert_eq!((st.trial, st.current), (None, None));
    assert_eq!(f.region(Region::Recovery), bootimg(2));
}

#[test]
fn a_verdict_about_an_older_state_is_not_applied() {
    let f = Fake::new("expect", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    let seen = f.st().current.unwrap().sha256;
    confirm(&f.state(), Some(seen)).unwrap();
    // the watcher of this start still runs when build 3 is installed from the web page
    install(&mut f.card(), &f.state(), &package(3, "20261105-180000"), &[pk()], &RUN).unwrap();
    assert!(!confirm(&f.state(), Some(seen)).unwrap(), "build 3 confirmed without having run");
    assert_eq!(f.st().trial, Some(0));
    assert!(rollback(&mut f.card(), &f.state(), "late verdict", true, Some(seen)).unwrap_err().contains("changed"));
    assert_eq!(f.region(Region::Recovery), bootimg(3));
}

#[test]
fn force_with_the_same_image_keeps_the_slot() {
    let f = Fake::new("force", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    confirm(&f.state(), None).unwrap();
    let opt = InstallOpt { force: true, ..RUN };
    assert!(install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &opt).unwrap().written);
    assert_eq!(f.region(Region::Slot), bootimg(1));
    assert!(f.st().previous.unwrap().build.starts_with("untracked"));
}

#[test]
fn mode_and_lock() {
    let f = Fake::new("mode", None);
    set_mode(&f.state(), true).unwrap();
    assert!(f.st().persist);
    let l = lock(&f.state()).unwrap();
    // a second lock from another thread waits until the first is dropped
    let p = f.state();
    let t = std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        set_mode(&p, false).unwrap();
        t0.elapsed()
    });
    std::thread::sleep(std::time::Duration::from_millis(200));
    drop(l);
    assert!(t.join().unwrap() >= std::time::Duration::from_millis(150));
    assert!(!f.st().persist);
}

#[test]
fn trusted_keys_file_parses() {
    // every line that is not a comment must be a key (a typo would silently drop it)
    let lines = TRUSTED_KEYS.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).count();
    assert_eq!(trusted_keys().len(), lines);
}

/// Review of 2026-11-05: a power cut while `recovery` is written must leave a card that boots.
#[test]
fn cut_install_with_oos_armed_boots_stock() {
    let f = Fake::new("cut-armed", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).unwrap();
    confirm(&f.state(), None).unwrap();
    // persist mode: OOSK stays set; a second install is cut in the recovery write
    assert_eq!(&f.magic(), b"OOSK");
    let mut c = f.card();
    c.cut = Some(Region::Recovery);
    assert!(install(&mut c, &f.state(), &package(3, "20261105-180000 kernel x"), &[pk()], &RUN).is_err());
    assert_eq!(&f.magic(), b"KRNL", "the next power-on starts stock, not the half-written recovery");
    // the rollback slot still holds the last good build, and a retry finishes the job and arms OOS again
    assert_eq!(f.region(Region::Slot), bootimg(2));
    let r = install(&mut f.card(), &f.state(), &package(3, "20261105-180000 kernel x"), &[pk()], &RUN).unwrap();
    assert!(r.written);
    assert_eq!(f.region(Region::Recovery), bootimg(3));
    assert_eq!(&f.magic(), b"OOSK");
}

#[test]
fn cut_rollback_can_be_repeated() {
    let f = Fake::new("cut-rollback", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).unwrap();
    assert_eq!(&f.magic(), b"OOSK");
    let mut c = f.card();
    c.cut = Some(Region::Recovery);
    assert!(rollback(&mut c, &f.state(), "test", true, None).is_err());
    assert_eq!(&f.magic(), b"KRNL");
    // the state still has the trial: the bad image is not taken for the good one
    let st = f.st();
    assert!(st.trial.is_some());
    assert_ne!(st.current.as_ref().map(|c| c.sha256), st.previous.as_ref().map(|c| c.sha256));
    // the retry really writes, and only the card's content ends it
    let r = rollback(&mut f.card(), &f.state(), "test", true, None).unwrap();
    assert!(r.written, "{:?}", r.lines);
    assert_eq!(f.region(Region::Recovery), bootimg(1));
    assert_eq!(f.st().trial, None);
    assert_eq!(&f.magic(), b"OOSK");
    let r = rollback(&mut f.card(), &f.state(), "test", true, None).unwrap();
    assert!(!r.written, "now it holds the image");
}

#[test]
fn cut_slot_write_does_not_block_the_next_install() {
    let f = Fake::new("cut-slot", Some(1));
    let mut c = f.card();
    c.cut = Some(Region::Slot);
    assert!(install(&mut c, &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).is_err());
    // out-of-order writeback: data in the slot, but no header
    f.poke(SLOT_LBA, &[0u8; 2048]);
    f.poke(SLOT_LBA + 16, &[0x55; 512]);
    let r = install(&mut f.card(), &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).unwrap();
    assert!(r.written, "{:?}", r.lines);
    assert_eq!(f.region(Region::Slot), bootimg(1));
}

#[test]
fn persist_arm_needs_a_good_image_and_no_trial() {
    let f = Fake::new("arm", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).unwrap();
    f.card().disarm_oos().unwrap();
    assert!(arm_checked(&mut f.card(), &f.state()).is_err(), "on trial");
    confirm(&f.state(), None).unwrap();
    assert_eq!(arm_checked(&mut f.card(), &f.state()), Ok(true));
    f.card().disarm_oos().unwrap();
    // a damaged recovery is not armed
    f.poke(RECOVERY_LBA + 8, &[0xff; 512]);
    assert!(arm_checked(&mut f.card(), &f.state()).is_err());
    assert_eq!(&f.magic(), b"KRNL");
}

#[test]
fn busy_follows_the_lock() {
    let f = Fake::new("busy", Some(1));
    assert!(!busy(&f.state()), "no lock file yet");
    let l = lock(&f.state()).unwrap();
    assert!(busy(&f.state()));
    drop(l);
    assert!(!busy(&f.state()));
}

/// `try_lock` does not wait: None while another descriptor holds the lock, the lock itself once it is free. No
/// timing: the other lock is held on purpose.
#[test]
fn try_lock_gives_way_to_a_held_lock() {
    let f = Fake::new("trylock", Some(1));
    let held = lock(&f.state()).unwrap();
    assert!(try_lock(&f.state()).unwrap().is_none(), "held by another: not taken");
    drop(held);
    let mine = try_lock(&f.state()).unwrap().expect("free: taken");
    assert!(busy(&f.state()));
    drop(mine);
    assert!(!busy(&f.state()));
}

/// A copy of the lock file's descriptor that outlives the lock (what a process started by another thread holds until
/// its exec) keeps no lock: `Lock` and `busy` unlock, they do not only close. No timing: the copy is held on purpose.
#[test]
fn a_copy_of_the_descriptor_keeps_no_lock() {
    let f = Fake::new("lockcopy", Some(1));
    let held = lock(&f.state()).unwrap();
    let copy = held.0.try_clone().unwrap();
    assert!(busy(&f.state()));
    drop(held);
    assert!(!busy(&f.state()), "the lock is given back although a copy of its descriptor is open");
    drop(copy);
    // the same for the probe of `busy` itself
    let probe = std::fs::OpenOptions::new().write(true).open(f.state().with_extension("lock")).unwrap();
    let copy = probe.try_clone().unwrap();
    assert!(free(&probe));
    drop(probe);
    assert!(!busy(&f.state()), "the probe's lock is given back although a copy of its descriptor is open");
    drop(copy);
}

// ---- first install from the stock system

/// The model check has its own test, `only_verified_models_by_default`.
fn opt(execute: bool) -> first::FirstOpt {
    first::FirstOpt { execute, any_model: true, reinstall: false }
}

fn reinstall() -> first::FirstOpt {
    first::FirstOpt { reinstall: true, ..opt(true) }
}

/// A stock card: a stock image in `boot` and `recovery`, `backup` empty.
fn stock_card(name: &str) -> Fake {
    let fk = Fake::new(name, None);
    fk.poke(RECOVERY_LBA, b"KRNL\x00\x20\x00\x00stock recovery");
    fk.poke(BOOT_LBA + 1000, b"stock boot, further in");
    fk.poke(100, b"loader");
    fk
}

fn run(fk: &Fake, p: &[u8], o: &first::FirstOpt) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let mut c = Card::open(&fk.dir.join("card"), o.execute).unwrap();
    first::first_install(&mut c, p, &[pk()], &fk.dir.join("save"), None, o, &mut |l| lines.push(l.to_string()))
        .map(|_| lines)
}

fn card_bytes(fk: &Fake) -> Vec<u8> {
    std::fs::read(fk.dir.join("card")).unwrap()
}

#[test]
fn first_install_from_stock() {
    let fk = stock_card("gel-stock");
    let boot0 = fk.card().read(BOOT_LBA, first::BOOT_BYTES).unwrap();
    let rec0 = fk.card().read(RECOVERY_LBA, IMAGE_MAX).unwrap();
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).expect("install");
    let mut c = fk.card();
    assert_eq!(&c.boot_magic().unwrap(), b"OOSK");
    assert_eq!(c.read(RECOVERY_LBA, bootimg(1).len()).unwrap(), bootimg(1));
    // the fallback is the stock image, with the stock magic
    assert_eq!(c.read(BACKUP_LBA, first::BOOT_BYTES).unwrap(), boot0);
    // the rescue set holds what was there before
    assert_eq!(std::fs::read(fk.dir.join("save/boot.bin")).unwrap(), boot0);
    assert_eq!(std::fs::read(fk.dir.join("save/recovery.bin")).unwrap(), rec0);
    assert_eq!(std::fs::read(fk.dir.join("save/card-head.bin")).unwrap().len(), 73728 * 512);
    let sums = std::fs::read_to_string(fk.dir.join("save/SHA256SUMS")).unwrap();
    assert!(sums.contains(&format!("{}  boot.bin", hex(&hash::sha256(&boot0)))), "{}", sums);
}

#[test]
fn first_install_writes_only_its_regions() {
    let fk = stock_card("first-only");
    let before = card_bytes(&fk);
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    let after = card_bytes(&fk);
    let s = SECTOR as usize;
    let ok = [
        (BOOT_LBA as usize * s, BOOT_LBA as usize * s + 4),
        (RECOVERY_LBA as usize * s, (RECOVERY_LBA as usize) * s + IMAGE_MAX),
        (BACKUP_LBA as usize * s, BACKUP_LBA as usize * s + first::BOOT_BYTES),
    ];
    let bad =
        before.iter().zip(&after).enumerate().find(|(i, (a, b))| a != b && !ok.iter().any(|r| (r.0..r.1).contains(i)));
    assert!(bad.is_none(), "byte {:?} changed", bad.map(|b| b.0));
}

#[test]
fn first_install_dry_run_leaves_the_card_alone() {
    let fk = stock_card("first-dry");
    let before = card_bytes(&fk);
    let l = run(&fk, &package(1, "20260101-000000 kernel x"), &opt(false)).unwrap();
    assert!(l.last().unwrap().contains("dry run"));
    assert!(card_bytes(&fk) == before);
    assert!(fk.dir.join("save/SHA256SUMS").exists());
}

#[test]
fn first_install_again_keeps_the_rescue_set() {
    let fk = stock_card("first-again");
    let rec0 = fk.card().read(RECOVERY_LBA, IMAGE_MAX).unwrap();
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    // OOS started once: the one-shot put KRNL back. The same file selects it again and writes nothing else
    fk.card().disarm_oos().unwrap();
    let l = run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    assert!(
        l.iter().any(|x| x.contains("already holds this image"))
            && l.iter().any(|x| x.contains("already holds the stock copy")),
        "{:?}",
        l
    );
    assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
    // a newer build, with OOS selected, and oos-reinstall.txt: same fallback, stock recovery still on the stick
    run(&fk, &package(2, "20260102-000000 kernel x"), &reinstall()).unwrap();
    let mut c = fk.card();
    assert_eq!(&c.boot_magic().unwrap(), b"OOSK");
    assert_eq!(c.read(RECOVERY_LBA, bootimg(2).len()).unwrap(), bootimg(2));
    assert_eq!(std::fs::read(fk.dir.join("save/recovery.bin")).unwrap(), rec0);
}

#[test]
fn the_stick_again_keeps_a_newer_build_and_only_selects_it() {
    let fk = stock_card("first-keep");
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    // a newer build came over the network since; OOS started once, stock is selected
    fk.poke(RECOVERY_LBA, &bootimg(3));
    fk.card().disarm_oos().unwrap();
    let before = card_bytes(&fk);
    let l = run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    assert!(l.iter().any(|x| x.contains("kept, only selected")), "{:?}", l);
    assert_eq!(fk.card().read(RECOVERY_LBA, bootimg(3).len()).unwrap(), bootimg(3), "the newer build stays");
    let after = card_bytes(&fk);
    let s = SECTOR as usize;
    let changed: Vec<usize> =
        before.iter().zip(&after).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
    assert!(
        changed.iter().all(|&i| (BOOT_LBA as usize * s..BOOT_LBA as usize * s + 4).contains(&i)),
        "only the magic changes"
    );
    assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
}

#[test]
fn the_stick_updates_an_older_build() {
    let fk = stock_card("first-update");
    let pk_of = |tag: u8, b: &str| pkg::build(&SEED, b, "6.12.115+", &bootimg_build(tag, b)).unwrap();
    run(&fk, &pk_of(1, "20261111-125214 kernel 6.12.115+"), &opt(true)).unwrap();
    fk.card().disarm_oos().unwrap();
    // a newer build on the stick goes over the older one, without oos-reinstall.txt
    let l = run(&fk, &pk_of(2, "20261112-121847 kernel 6.12.115+"), &opt(true)).unwrap();
    assert!(l.iter().any(|x| x.contains("the stick has the newer 20261112-121847")), "{:?}", l);
    assert_eq!(
        fk.card().read(RECOVERY_LBA, bootimg_build(2, "x").len()).unwrap(),
        bootimg_build(2, "20261112-121847 kernel 6.12.115+")
    );
    assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
    // an older one does not
    fk.card().disarm_oos().unwrap();
    let l = run(&fk, &pk_of(1, "20261111-125214 kernel 6.12.115+"), &opt(true)).unwrap();
    assert!(l.iter().any(|x| x.contains("kept, only selected") && x.contains("20261112-121847")), "{:?}", l);
    assert_eq!(
        fk.card().read(RECOVERY_LBA, bootimg_build(2, "x").len()).unwrap(),
        bootimg_build(2, "20261112-121847 kernel 6.12.115+")
    );
}

#[test]
fn the_stick_again_repairs_a_damaged_recovery_from_the_slot() {
    let fk = stock_card("first-repair");
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    // an update was cut: the slot holds the last good build, recovery a half-written one, stock selected
    fk.poke(SLOT_LBA, &bootimg(3));
    let mut half = bootimg(4);
    let n = half.len();
    half[n / 2..].iter_mut().for_each(|b| *b = 0);
    fk.poke(RECOVERY_LBA, &half);
    fk.card().disarm_oos().unwrap();
    let l = run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    assert!(l.iter().any(|x| x.contains("rollback image goes back")), "{:?}", l);
    assert_eq!(fk.card().read(RECOVERY_LBA, bootimg(3).len()).unwrap(), bootimg(3));
    assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
    // with an empty slot the stick's build goes there
    let fk = stock_card("first-repair-empty");
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    fk.poke(RECOVERY_LBA, &half);
    fk.card().disarm_oos().unwrap();
    run(&fk, &package(2, "20260102-000000 kernel x"), &opt(true)).unwrap();
    assert_eq!(fk.card().read(RECOVERY_LBA, bootimg(2).len()).unwrap(), bootimg(2));
    // a whole image in the slot that the stock loader does not start (a raw device tree, for a card of our own) is not
    // written back: the stick's build goes there
    let fk = stock_card("first-repair-raw-slot");
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    fk.poke(SLOT_LBA, &uboot_img(3));
    fk.poke(RECOVERY_LBA, &half);
    fk.card().disarm_oos().unwrap();
    let l = run(&fk, &package(2, "20260102-000000 kernel x"), &opt(true)).unwrap();
    assert!(l.iter().any(|x| x.contains("rollback slot") && x.contains("stock loader would not start it")), "{:?}", l);
    assert!(l.iter().any(|x| x.contains("the stick's build goes here")), "{:?}", l);
    assert_eq!(fk.card().read(RECOVERY_LBA, bootimg(2).len()).unwrap(), bootimg(2));
    assert_eq!(fk.card().read(SLOT_LBA, uboot_img(3).len()).unwrap(), uboot_img(3), "the slot is left alone");
    assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
}

/// An image in `recovery` the stock loader does not start (a raw device tree: a full-card image an install put there
/// before packages named their way of starting) is neither kept nor selected by the stick: the rollback image goes back
/// when the stock loader starts it, else the stick's build.
#[test]
fn the_stick_does_not_keep_an_image_the_stock_loader_does_not_start() {
    for (name, slot) in [("first-raw-primary", None), ("first-raw-primary-slot", Some(bootimg(3)))] {
        let fk = stock_card(name);
        run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
        // whole and with the loader's id, with no build to compare: before, it was kept and selected
        fk.poke(RECOVERY_LBA, &uboot_img(4));
        if let Some(s) = &slot {
            fk.poke(SLOT_LBA, s);
        }
        fk.card().disarm_oos().unwrap();
        let l = run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
        assert!(!l.iter().any(|x| x.contains("kept, only selected")), "{:?}", l);
        assert!(l.iter().any(|x| x.contains("recovery: ") && x.contains("stock loader would not start it")), "{:?}", l);
        let want = slot.unwrap_or_else(|| bootimg(1));
        assert_eq!(fk.card().read(RECOVERY_LBA, want.len()).unwrap(), want, "{}", name);
        assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
    }
}

#[test]
fn first_install_refuses_and_writes_nothing() {
    let good = package(1, "20260101-000000 kernel x");
    let check = |name: &str, poke: &dyn Fn(&Fake), p: &[u8], want: &str| {
        let fk = stock_card(name);
        poke(&fk);
        let before = card_bytes(&fk);
        let e = run(&fk, p, &opt(true)).expect_err(name);
        assert!(e.contains(want), "{}: {}", name, e);
        assert!(card_bytes(&fk) == before, "{} wrote the card", name);
    };
    check("first-parm", &|f| f.poke(PARM_LBA, &[b'x'; 1024]), &good, "partition table");
    check("first-magic", &|f| f.poke(BOOT_LBA, b"XXXX"), &good, "boot magic");
    check("first-rec", &|f| f.poke(RECOVERY_LBA, b"something else"), &good, "unknown");
    check("first-bak", &|f| f.poke(BACKUP_LBA + 5, b"data"), &good, "backup");
    let mut bad = good.clone();
    let n = bad.len();
    bad[n - 100] ^= 1;
    check("first-pkg", &|_| {}, &bad, "");
    // a stock-target package whose image carries an x86_64 kernel (a virtual machine's): no board file, so arm64
    let x86 = pkg::build(&SEED, "20260101-000000 kernel x", "6.12.115+", &bootimg_x86(1, 1)).unwrap();
    check("first-x86", &|_| {}, &x86, "for x86_64, this system starts arm64");
}

/// `update.releases_only`: a missing settings file is the default (off); one that is there but cannot be read refuses,
/// since the switch may be on in it (fail closed).
#[test]
fn releases_only_fails_closed_on_an_unreadable_settings_file() {
    let dir = std::env::temp_dir().join(format!("oos-releases-only-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("a-directory")).unwrap();
    std::fs::write(dir.join("on"), "update.releases_only = on\n").unwrap();
    std::fs::write(dir.join("off"), "# nothing\n").unwrap();
    let at = |names: &[&str]| names.iter().map(|n| dir.join(n)).collect::<Vec<_>>();
    assert_eq!(releases_only_in(&at(&["missing", "off"])), Ok(false));
    assert_eq!(releases_only_in(&at(&["off", "on"])), Ok(true));
    assert_eq!(releases_only_in(&at(&["on", "missing"])), Ok(true));
    let e = releases_only_in(&at(&["off", "a-directory"])).unwrap_err();
    assert!(e.contains("a-directory") && e.contains("refused"), "{}", e);
    assert!(releases_only_in(&at(&["on", "a-directory"])).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

/// `update.releases_only` is read from the files oos-ui writes: /oos/system.conf with the data partition, the settings
/// in RAM without it (no /oos/setups), and /oos/system.conf also then, so the switch fails closed.
// Break it catches: the switch set on the scope while /oos is not mounted and an install that never sees it (the old
// list of /etc and /oos only); the data partition asked by /oos instead of /oos/setups (a mount point is always
// there); a switch in /oos/system.conf dropped when /oos is mounted but /oos/setups could not be made.
#[test]
fn releases_only_reads_the_settings_oos_ui_writes() {
    let base = std::env::temp_dir().join(format!("oos-releases-only-root-{}", std::process::id()));
    let on = "update.releases_only = on\n";
    let case = |name: &str, setups: bool, files: &[(&str, &str)]| {
        let root = base.join(name);
        std::fs::create_dir_all(root.join("oos")).unwrap();
        if setups {
            std::fs::create_dir_all(root.join("oos/setups")).unwrap();
        }
        for (path, text) in files {
            let f = root.join(path.trim_start_matches('/'));
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        releases_only_in(&conf_files(&root))
    };
    let (image, data, ram) = (crate::CONF_IMAGE_PATH, crate::CONF_PATH, crate::CONF_TMP_PATH);
    // with the data partition: /oos/system.conf, not a file in RAM
    assert_eq!(case("data", true, &[(data, on)]), Ok(true));
    assert_eq!(case("data-ram", true, &[(ram, on)]), Ok(false));
    // without it (/oos there, /oos/setups not): the settings in RAM, and /oos/system.conf still
    assert_eq!(case("ram", false, &[(ram, on)]), Ok(true));
    assert_eq!(case("no-setups", false, &[(data, on)]), Ok(true));
    // the image's default, overridden by the settings in RAM, read last
    assert_eq!(case("image", false, &[(image, on)]), Ok(true));
    assert_eq!(case("ram-last", false, &[(data, on), (ram, "update.releases_only = off\n")]), Ok(false));
    assert_eq!(case("none", false, &[]), Ok(false));
    std::fs::remove_dir_all(base).unwrap();
}

/// The first install from the stock system refuses a false release statement before the card is written (ADR 0106).
#[test]
fn first_install_refuses_a_false_release_statement() {
    let fk = stock_card("first-statement");
    let p = package(1, "20260101-000000 kernel x");
    let mut m = pkg::verify_header(&p, &[pk()]).unwrap().manifest;
    // named after the tree's release key, without its signature, signed with the package key as anyone can
    let rsig = format!("{} {}", hex(&pkg::key_id(&release_keys()[0])), "0".repeat(128));
    m.extra.extend([
        ("release".into(), "v0.3.0".into()),
        ("attestation".into(), "ab".repeat(32)),
        ("rsig".into(), rsig),
    ]);
    let forged = pkg::sign_manifest(&SEED, &m, &bootimg(1)).unwrap();
    let before = card_bytes(&fk);
    let e = run(&fk, &forged, &opt(true)).unwrap_err();
    assert!(e.contains("RELEASE SIGNATURE INVALID"), "{}", e);
    assert!(card_bytes(&fk) == before);
    let lines = run(&fk, &p, &opt(true)).unwrap();
    assert!(lines.iter().any(|l| l.contains("not a release of dekajoule/oos")), "{:?}", lines);
}

#[test]
fn first_install_stops_when_the_stick_fails() {
    let fk = stock_card("first-stick");
    std::fs::write(fk.dir.join("save"), b"a file where the directory should go").unwrap();
    let before = card_bytes(&fk);
    assert!(run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).is_err());
    assert!(card_bytes(&fk) == before);
}

#[test]
fn first_install_power_cut_leaves_stock_selected() {
    for r in [Region::Fallback, Region::Recovery] {
        let fk = stock_card(&format!("first-cut-{:?}", r));
        let mut c = fk.card();
        c.cut = Some(r);
        let mut l = |_: &str| {};
        let p = package(1, "20260101-000000 kernel x");
        assert!(first::first_install(&mut c, &p, &[pk()], &fk.dir.join("save"), None, &opt(true), &mut l).is_err());
        assert_eq!(&c.boot_magic().unwrap(), b"KRNL", "{:?}", r);
        drop(c);
        // the same file finishes the job, also over a half-written copy
        run(&fk, &p, &opt(true)).unwrap();
        assert_eq!(&fk.card().boot_magic().unwrap(), b"OOSK");
        assert_eq!(fk.card().read(RECOVERY_LBA, bootimg(1).len()).unwrap(), bootimg(1));
    }
}

#[test]
fn first_install_reinstall_with_oos_selected_goes_through_stock() {
    let fk = stock_card("first-cut-oos");
    run(&fk, &package(1, "20260101-000000 kernel x"), &opt(true)).unwrap();
    let mut c = fk.card();
    c.cut = Some(Region::Recovery);
    let mut l = |_: &str| {};
    let p = package(2, "20260102-000000 kernel x");
    assert!(first::first_install(&mut c, &p, &[pk()], &fk.dir.join("save"), None, &reinstall(), &mut l).is_err());
    assert_eq!(&c.boot_magic().unwrap(), b"KRNL", "a half-written recovery must not be selected");
}

#[test]
#[cfg(oos_board = "dho")]
fn a_rescue_set_from_another_unit_stops_the_install() {
    let fk = stock_card("first-other-unit");
    let vendor = |sn: &str| crate::model::encode_vendor(&[(5, "DHO924S"), (7, sn), (9, "00:19:AF:00:00:01")]);
    let go = |sn: &str, build: &str, n: u8| {
        let mut c = fk.card();
        first::first_install(
            &mut c,
            &package(n, build),
            &[pk()],
            &fk.dir.join("save"),
            Some(&vendor(sn)),
            &opt(true),
            &mut |_| {},
        )
    };
    go("DHO9A", "20260101-000000 kernel x", 1).unwrap();
    assert_eq!(std::fs::read_to_string(fk.dir.join("save").join(first::UNIT)).unwrap(), "DHO9A");
    let before = card_bytes(&fk);
    let e = go("DHO9B", "20260102-000000 kernel x", 2).unwrap_err();
    assert!(e.contains("DHO9A") && e.contains("DHO9B"), "{}", e);
    assert!(card_bytes(&fk) == before, "nothing written");
    go("DHO9A", "20260103-000000 kernel x", 3).unwrap();
}

#[test]
fn only_verified_models_by_default() {
    assert!(first::check_model(None, false).is_err());
    assert!(first::check_model(None, true).is_ok());
    assert!(first::check_model(Some(b"not a vendor file"), false).is_err());
    let dir = crate::dho::calfile::test_dir(false);
    if let Ok(v) = std::fs::read(format!("{}/vendor.bin", dir)) {
        assert_eq!(first::check_model(Some(&v), false).unwrap(), "DHO924S");
    }
}

/// Verified per hardware variant: a model OOS ran on, and the others of its variant (a DHO804 with the identity of
/// a DHO824, as seen in a user report). The refusal names the model, the verified models, the risk and the way on.
#[test]
#[cfg(oos_board = "dho")]
fn models_are_verified_per_hardware_variant() {
    let check = |m: &str, any: bool| {
        first::check_model(Some(&crate::model::encode_vendor(&[(5, m), (7, "DHO8A000000001")])), any)
    };
    assert_eq!(check("DHO924S", false).unwrap(), "DHO924S");
    assert_eq!(check("DHO804", false).unwrap(), "DHO804");
    assert_eq!(check("DHO802", false).unwrap(), "DHO802");
    for (m, ran) in [("DHO824", "DHO804"), ("DHO814", "DHO804"), ("DHO812", "DHO802"), ("DHO914S", "DHO924S")] {
        let ok = check(m, false).unwrap();
        assert!(ok.starts_with(m) && ok.contains(ran) && ok.contains("same hardware"), "{}", ok);
    }
    assert_eq!(first::verified_models(), ["DHO804", "DHO814", "DHO824", "DHO802", "DHO812", "DHO914S", "DHO924S"]);
    for m in ["DHO914", "DHO924", "DHO914-EDU", "DHO924-EDU"] {
        let e = check(m, false).unwrap_err();
        assert!(e.contains(&format!("OOS has not run on a {} yet", m)), "{}", e);
        assert!(
            e.contains("Nothing written") && e.contains("DHO804, DHO814, DHO824, DHO802, DHO812, DHO914S, DHO924S"),
            "{}",
            e
        );
        assert!(
            e.contains(first::ANY_MODEL_FILE) && e.contains(first::ANY_MODEL_FLAG) && e.contains("open the scope"),
            "{}",
            e
        );
        let ok = check(m, true).unwrap();
        assert!(ok.starts_with(m) && ok.contains("accepted by request"), "{}", ok);
    }
    // unreadable: the same help; another family is refused also with the file
    let e = first::check_model(Some(b"not a vendor file"), false).unwrap_err();
    assert!(e.contains("vendor.bin") && e.contains(first::ANY_MODEL_FILE), "{}", e);
    assert!(check("MHO984", true).unwrap_err().contains("unknown model MHO984"));
}

/// The MHO900's first install takes with `--any-model` what it took before the stock firmware's labels were
/// identified: the known models and the family's name, never a label.
#[test]
#[cfg(oos_board = "mho")]
fn the_mho_install_envelope_excludes_the_labels() {
    let check = |m: &str| first::check_model(Some(&crate::model::encode_vendor(&[(5, m)])), true);
    for m in ["MHO934", "MHO954", "MHO984", "MHO98", "MHO900"] {
        assert!(check(m).unwrap().contains("accepted by request"), "{m}");
    }
    for m in ["MHO982", "MHO994", "MHO984D", "MHO964"] {
        assert!(check(m).unwrap_err().contains(&format!("unknown model {m}")), "{m}");
    }
}

/// The variants of the board family: every model of the table in one at most, and the models of one variant differ
/// in nothing but the bandwidth code (docs/models.md 2.1).
#[test]
#[cfg(oos_board = "dho")]
fn hardware_variants_differ_only_in_bandwidth() {
    let t = &crate::target::ACTIVE;
    let mut seen = Vec::new();
    for v in t.variants {
        assert!(!v.models.is_empty(), "{}", v.name);
        for (r, src) in v.ran_on {
            assert!(v.models.contains(r) && !src.is_empty(), "{}: {}", v.name, r);
        }
        let c0 = crate::model::lookup(v.models[0]).unwrap_or_else(|| panic!("{} not in the table", v.models[0]));
        for m in v.models.iter() {
            assert!(!seen.contains(m), "{} in two variants", m);
            seen.push(*m);
            let c = crate::model::lookup(m).unwrap();
            assert_eq!(
                (c.series, c.channels, c.la, c.generators, c.ext_trig, c.edu),
                (c0.series, c0.channels, c0.la, c0.generators, c0.ext_trig, c0.edu),
                "{} vs {}",
                m,
                v.models[0]
            );
            assert_eq!(t.variant(&m.to_ascii_lowercase()).map(|x| x.name), Some(v.name));
        }
    }
    // every real model has a variant, verified or not
    for m in [
        "DHO802",
        "DHO804",
        "DHO812",
        "DHO814",
        "DHO824",
        "DHO914",
        "DHO914S",
        "DHO914-EDU",
        "DHO924",
        "DHO924S",
        "DHO924-EDU",
    ] {
        assert!(t.variant(m).is_some(), "{}", m);
    }
    assert!(t.variant("DHO900").is_none());
}

#[test]
fn arming_by_hand_needs_a_valid_recovery() {
    let f = Fake::new("arm-hand", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    // a cut install leaves stock selected and a half-written recovery: arming by hand refuses it
    let mut c = f.card();
    c.cut = Some(Region::Recovery);
    assert!(install(&mut c, &f.state(), &package(3, "20261105-180000"), &[pk()], &RUN).is_err());
    assert_eq!(&f.magic(), b"KRNL");
    assert!(arm_by_hand(&mut f.card(), &f.state()).is_err());
    assert_eq!(&f.magic(), b"KRNL", "the half-written image stays unselected");
    // after a finished install it arms, a trial image included
    install(&mut f.card(), &f.state(), &package(3, "20261105-180000"), &[pk()], &RUN).unwrap();
    f.card().disarm_oos().unwrap();
    assert!(arm_by_hand(&mut f.card(), &f.state()).unwrap());
    assert_eq!(&f.magic(), b"OOSK");
}

#[test]
fn confirm_needs_the_image_on_trial_to_run() {
    let f = Fake::new("confirm-run", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    // written, not started: the old build still runs
    assert!(confirm_running(&f.state(), None, Some("20261101-000000\n")).is_err());
    assert_eq!(f.st().trial, Some(0));
    assert!(confirm_running(&f.state(), None, Some("20261105-170000\n")).unwrap());
    assert_eq!(f.st().trial, None);
}

#[test]
fn build_ids_compare_without_surrounding_space() {
    let f = Fake::new("trim", Some(1));
    install(&mut f.card(), &f.state(), &package(2, "20261105-170000 kernel x"), &[pk()], &RUN).unwrap();
    assert_eq!(boot_started(&f.state(), Some("20261105-170000 kernel x\n")).unwrap(), Boot::Trial(1));
}

/// `bootimg(tag)` with an x86_64 bzImage as its kernel (the boot protocol's header, a 64-bit entry).
fn bootimg_x86(tag: u8, xloadflags: u8) -> Vec<u8> {
    let mut b = bootimg(tag);
    let k = &mut b[2048..2048 + 4096 + 512];
    k[0x38..0x3c].copy_from_slice(&[tag; 4]);
    k[0x202..0x206].copy_from_slice(b"HdrS");
    k[0x236] = xloadflags;
    // the id covers the kernel
    let id = hash::sha1(&[
        &b[2048..2048 + 4608],
        &4608u32.to_le_bytes(),
        &b[2048 + 6144..2048 + 6144 + 1000],
        &1000u32.to_le_bytes(),
        &b[2048 + 6144 + 2048..2048 + 6144 + 2048 + 300],
        &300u32.to_le_bytes(),
        &b[32..576],
    ]);
    b[576..596].copy_from_slice(&id);
    b
}

#[test]
fn kernels_for_arm64_and_x86_64_are_told_apart() {
    assert_eq!(check_image(&bootimg(5)).unwrap().arch, KernelArch::Arm64);
    assert_eq!(check_image(&bootimg_x86(5, 1)).unwrap().arch, KernelArch::X86_64);
    // a 32-bit bzImage (no 64-bit entry) is neither
    let e = check_image(&bootimg_x86(5, 0)).unwrap_err();
    assert!(e.contains("neither an arm64 Image nor an x86_64 bzImage"), "{}", e);
    assert_eq!(KernelArch::parse(""), KernelArch::Arm64);
    assert_eq!(KernelArch::parse("OOS_BOARD=mho\nOOS_KERNEL_ARCH=x86_64\n"), KernelArch::X86_64);
    assert_eq!(KernelArch::parse("OOS_KERNEL_ARCH=x86_64\nOOS_KERNEL_ARCH=arm64\n"), KernelArch::Arm64);
}

#[test]
fn an_image_for_another_cpu_is_refused() {
    let x86 = check_image(&bootimg_x86(5, 1)).unwrap();
    let arm = check_image(&bootimg(5)).unwrap();
    assert!(KernelArch::X86_64.check(&x86).is_ok());
    assert!(KernelArch::Arm64.check(&arm).is_ok());
    let e = KernelArch::Arm64.check(&x86).unwrap_err();
    assert!(e.contains("for x86_64, this system starts arm64"), "{}", e);
    assert!(KernelArch::X86_64.check(&arm).is_err());
    // without OOS_KERNEL_ARCH in the board file (the scope) an install of an x86_64 image writes nothing
    let f = Fake::new("x86", Some(1));
    let before = (f.region(Region::Recovery), f.region(Region::Slot));
    let p = pkg::build(&SEED, "20261105-170000 kernel x", "6.12.115+", &bootimg_x86(2, 1)).unwrap();
    let e = install(&mut f.card(), &f.state(), &p, &[pk()], &RUN).unwrap_err();
    assert!(e.contains("for x86_64"), "{}", e);
    assert_eq!((f.region(Region::Recovery), f.region(Region::Slot)), before);
}

#[test]
fn images_outside_the_loader_limits_are_refused() {
    let mut b = bootimg(5);
    b[12..16].copy_from_slice(&0x0008_0000u32.to_le_bytes());
    // the id covers the header: a moved load address is refused for the address, not only for the id
    let e = card::check_image(&b).unwrap_err();
    assert!(e.contains("load address") || e.contains("id mismatch"), "{}", e);
    assert!(card::check_image(&bootimg(5)).is_ok());
}

// ---- trial start by kexec

/// A package whose image finishes a kexec start, with device tree `dt`.
fn kexec_package(tag: u8, dt: u8) -> Vec<u8> {
    pkg::build_with(&SEED, KX_BUILD, "6.12.115+", &bootimg_dt(tag, dt), &[kexec::LINE]).unwrap()
}

const KX_BUILD: &str = "20261108-090000";

/// The device tree section `bootimg_dt(_, dt)` has.
fn tree(dt: u8) -> Vec<u8> {
    vec![dt; 300]
}

fn stage(f: &Fake, p: &[u8], booted: Option<&[u8]>, running: Option<&str>) -> Result<(Report, Option<Staged>), String> {
    kexec_stage(&mut f.card(), &f.state(), p, &[pk()], &RUN, booted, running, None)
}

#[test]
fn kexec_stage_writes_nothing_to_the_card() {
    let f = Fake::new("kexec-stage", None);
    f.poke(RECOVERY_LBA, &bootimg_dt(1, 7));
    f.card().arm_oos().unwrap();
    let before = std::fs::read(f.dir.join("card")).unwrap();
    let p = kexec_package(2, 7);
    let (r, staged) = stage(&f, &p, Some(&tree(7)), None).unwrap();
    let staged = staged.expect("a kexec start");
    assert!(r.lines.iter().any(|l| l.contains("device tree: the same")), "{:?}", r.lines);
    let img = bootimg_dt(2, 7);
    let (k, rd, _) = kexec::parts(&img).unwrap();
    assert_eq!(staged.kernel, k);
    assert_eq!(&staged.initrd[..rd.len()], rd);
    assert!(staged.initrd.windows(64).any(|w| w == &p[..64]), "the package rides along");
    assert!(staged.initrd.windows(64).any(|w| w == hex(&pk()).as_bytes()), "and its key");
    // the card as it was, OOS still selected: a hang of the new kernel ends in the running build again
    assert!(std::fs::read(f.dir.join("card")).unwrap() == before);
    assert_eq!(&f.magic(), b"OOSK");
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD));
    assert_eq!(f.st().trial, None);

    // A successful jump closes the old kernel's lock descriptor.
    drop(staged);
    // rcS disarms OOS first, then the install kernel writes the image without counting or confirming a trial.
    f.card().disarm_oos().unwrap();
    let r = install(&mut f.card(), &f.state(), &p, &[pk()], &RUN).unwrap();
    assert!(r.written);
    assert_eq!(f.st().kexec, None);
    assert_eq!(f.st().trial, Some(0));
    assert_eq!(&f.magic(), b"OOSK");
    assert_eq!(f.region(Region::Recovery), img);
    assert_eq!(f.region(Region::Slot), bootimg_dt(1, 7), "the previous build is the rollback image");
    // The automatic warm restart enters the ordinary one-shot trial; another unconfirmed start still rolls back.
    f.card().disarm_oos().unwrap();
    assert_eq!(boot_started(&f.state(), Some(KX_BUILD)).unwrap(), Boot::Trial(1));
    assert_eq!(&f.magic(), b"KRNL");
    assert_eq!(boot_started(&f.state(), Some(KX_BUILD)).unwrap(), Boot::Rollback);
}

#[test]
fn kexec_stage_refuses_what_it_cannot_try() {
    let f = Fake::new("kexec-refuse", None);
    f.poke(RECOVERY_LBA, &bootimg_dt(1, 7));
    let before = std::fs::read(f.dir.join("card")).unwrap();
    // another device tree than the running one
    let e = stage(&f, &kexec_package(2, 8), Some(&tree(7)), None).unwrap_err();
    assert!(e.contains("device tree"), "{}", e);
    // the running tree differs from recovery's (an image written without a power-cycle since): the running one counts
    let e = stage(&f, &kexec_package(2, 7), Some(&tree(8)), None).unwrap_err();
    assert!(e.contains("device tree"), "{}", e);
    // a package of a build that does not finish a kexec start
    let e = stage(&f, &package(2, KX_BUILD), Some(&tree(7)), None).unwrap_err();
    assert!(e.contains("--no-kexec"), "{}", e);
    // the running tree unknown, and recovery not known to hold the running build
    let e = stage(&f, &kexec_package(2, 7), None, Some("20261101-000000")).unwrap_err();
    assert!(e.contains("not known"), "{}", e);
    assert!(std::fs::read(f.dir.join("card")).unwrap() == before, "nothing written");
    assert_eq!(f.st().kexec, None);
    // the same image: nothing to do, no kexec start
    let (r, staged) = stage(&f, &kexec_package(1, 7), Some(&tree(7)), None).unwrap();
    assert!(staged.is_none() && r.unchanged);
    assert!(r.lines.last().unwrap().contains("already holds"), "{:?}", r.lines);
}

#[test]
fn kexec_stage_takes_the_tree_from_recovery_when_it_runs() {
    let f = Fake::new("kexec-rec", Some(1));
    install(&mut f.card(), &f.state(), &package(3, "20261101-000000"), &[pk()], &RUN).unwrap();
    confirm(&f.state(), None).unwrap();
    let dt3 = kexec::parts(&bootimg(3)).unwrap().2.to_vec();
    let p = pkg::build_with(&SEED, KX_BUILD, "k", &bootimg_dt(4, dt3[0]), &[kexec::LINE]).unwrap();
    assert!(stage(&f, &p, None, Some("20261101-000000")).unwrap().1.is_some());
}

#[test]
fn a_kexec_start_that_did_not_finish_is_reported_once() {
    let f = Fake::new("kexec-missed", None);
    f.poke(RECOVERY_LBA, &bootimg_dt(1, 7));
    stage(&f, &kexec_package(2, 7), Some(&tree(7)), None).unwrap();
    // the kexec start itself does not report
    assert_eq!(kexec_missed(&f.state(), true).unwrap(), None);
    // power-cycled after a hang: the previous OOS build again
    let m = kexec_missed(&f.state(), false).unwrap().expect("a message");
    assert!(m.contains(KX_BUILD) && m.contains("not installed"), "{}", m);
    assert_eq!(kexec_missed(&f.state(), false).unwrap(), None);
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    // a failed load is forgotten the same way
    stage(&f, &kexec_package(2, 7), Some(&tree(7)), None).unwrap();
    kexec_clear(&f.state(), "kexec load failed").unwrap();
    assert_eq!(f.st().kexec, None);
    assert_eq!(f.st().event, "kexec load failed");
    // an install in the kexec start cut by a power loss keeps the mark for the next start
    stage(&f, &kexec_package(2, 7), Some(&tree(7)), None).unwrap();
    let mut c = f.card();
    c.cut = Some(Region::Recovery);
    assert!(install(&mut c, &f.state(), &kexec_package(2, 7), &[pk()], &RUN).is_err());
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD));
}

/// An RSCE container with `rk-kernel.dtb` (the device tree section of a real image).
fn rsce(dtb: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 1024];
    b[..4].copy_from_slice(b"RSCE");
    b[8..12].copy_from_slice(&[1, 1, 1, 0]);
    b[12..16].copy_from_slice(&1u32.to_le_bytes());
    b[512..516].copy_from_slice(b"ENTR");
    b[516..516 + fdt::TREE.len()].copy_from_slice(fdt::TREE.as_bytes());
    b[772..776].copy_from_slice(&2u32.to_le_bytes());
    b[776..780].copy_from_slice(&(dtb.len() as u32).to_le_bytes());
    b.extend_from_slice(dtb);
    b.resize(b.len().div_ceil(4) * 4, 0);
    b
}

fn dtb(props: &[(&str, &[u8])], kids: Vec<fdt::Node>) -> Vec<u8> {
    let root = fdt::Node {
        name: String::new(),
        props: props.iter().map(|(k, v)| (k.to_string(), v.to_vec())).collect(),
        kids,
    };
    fdt::Fdt { rsv: vec![], boot_cpu: 0, root }.to_bytes()
}

fn chosen(args: &[u8]) -> fdt::Node {
    fdt::Node { name: "chosen".into(), props: vec![("bootargs".into(), args.to_vec())], kids: vec![] }
}

#[test]
fn kexec_stage_tries_another_device_tree_with_the_loaders_changes() {
    let f = Fake::new("kexec-newdt", None);
    let old = rsce(&dtb(&[("model", b"DHO\0")], vec![chosen(b"a\0")]));
    f.poke(RECOVERY_LBA, &bootimg_second(1, old.clone()));
    let new = rsce(&dtb(&[("model", b"DHO\0"), ("gpu", b"okay\0")], vec![chosen(b"a\0")]));
    let p = pkg::build_with(&SEED, KX_BUILD, "6.12.115+", &bootimg_second(2, new.clone()), &[kexec::LINE]).unwrap();
    let running = dtb(&[("model", b"DHO\0")], vec![chosen(b"a loader\0")]);
    // a build without kexec-tools (no running tree given): refused as before
    let e = kexec_stage(&mut f.card(), &f.state(), &p, &[pk()], &RUN, Some(&old), None, None).unwrap_err();
    assert!(e.contains("device tree"), "{}", e);
    let (r, staged) =
        kexec_stage(&mut f.card(), &f.state(), &p, &[pk()], &RUN, Some(&old), None, Some(&running)).unwrap();
    let staged = staged.expect("a kexec start");
    assert!(r.lines.iter().any(|l| l.contains("another one")), "{:?}", r.lines);
    let t = fdt::Fdt::parse(staged.tree.as_deref().expect("the tree to start with")).unwrap();
    assert_eq!(t.root.prop("gpu"), Some(&b"okay\0"[..]), "the new tree");
    assert_eq!(t.root.kids[0].prop("bootargs"), Some(&b"a loader\0"[..]), "with the loader's change");
    // the started image keeps the new tree section as the one it runs with
    assert!(staged.initrd.windows(new.len()).any(|w| w == &new[..]));
    // a change of the loader the new tree cannot take: refused, nothing staged
    let f = Fake::new("kexec-newdt-refused", None);
    f.poke(RECOVERY_LBA, &bootimg_second(1, old.clone()));
    let odd = dtb(&[("model", b"DHO\0"), ("phandle", &[0, 0, 0, 9])], vec![chosen(b"a\0")]);
    let e = kexec_stage(&mut f.card(), &f.state(), &p, &[pk()], &RUN, Some(&old), None, Some(&odd)).unwrap_err();
    assert!(e.contains("device tree"), "{}", e);
    assert_eq!(f.st().kexec, None);
}

/// The same tree with kexec-tools there: the start goes through kexec-tools too (kexec_file_load put a 68 MB initramfs
/// over the loader's reserved ramdisk area on the unit), with the running tree as the loader left it, without the old
/// ramdisk's place.
#[test]
fn kexec_stage_takes_kexec_tools_for_the_same_tree_too() {
    let f = Fake::new("kexec-sametree", None);
    let old = rsce(&dtb(&[("model", b"DHO\0")], vec![chosen(b"a\0")]));
    f.poke(RECOVERY_LBA, &bootimg_second(1, old.clone()));
    let p = pkg::build_with(&SEED, KX_BUILD, "6.12.115+", &bootimg_second(2, old.clone()), &[kexec::LINE]).unwrap();
    let mut loader = chosen(b"a loader\0");
    loader.props.push(("linux,initrd-start".into(), vec![0, 0, 0, 0, 0x0a, 0, 0, 0]));
    let running = dtb(&[("model", b"DHO\0")], vec![loader]);
    let (r, staged) =
        kexec_stage(&mut f.card(), &f.state(), &p, &[pk()], &RUN, Some(&old), None, Some(&running)).unwrap();
    assert!(r.lines.iter().any(|l| l.contains("device tree: the same")), "{:?}", r.lines);
    let t = fdt::Fdt::parse(staged.expect("a kexec start").tree.as_deref().expect("through kexec-tools")).unwrap();
    assert_eq!(t.root.kids[0].prop("bootargs"), Some(&b"a loader\0"[..]), "the running tree");
    assert_eq!(t.root.kids[0].prop("linux,initrd-start"), None, "without the old ramdisk");
    // a build without kexec-tools: kexec_file_load, as before
    let f = Fake::new("kexec-sametree-notool", None);
    f.poke(RECOVERY_LBA, &bootimg_second(1, old.clone()));
    let (_, staged) = kexec_stage(&mut f.card(), &f.state(), &p, &[pk()], &RUN, Some(&old), None, None).unwrap();
    assert!(staged.expect("a kexec start").tree.is_none());
}

// macOS rejects flock on sockets; Linux accepts it, so this fault injection is host-specific.
#[cfg(target_os = "macos")]
#[test]
fn lock_cleanup_with_closed_stderr_does_not_panic() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};
    const CHILD: &str = "OOS_TEST_LOCK_DIAGNOSTIC";
    if std::env::var_os(CHILD).is_some() {
        let (writer, _reader) = UnixStream::pair().unwrap();
        let file = std::fs::File::from(OwnedFd::from(writer));
        assert!(file.unlock().is_err(), "socket cannot be an update lock");
        drop(Lock(file));
        return;
    }
    let (writer, reader) = UnixStream::pair().unwrap();
    drop(reader);
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "update::tests::lock_cleanup_with_closed_stderr_does_not_panic", "--nocapture"])
        .env(CHILD, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::from(OwnedFd::from(writer)))
        .status()
        .unwrap();
    assert!(status.success(), "{}", status);
}

// Break it catches: the refusal of a kexec start recorded while the caller still holds the update lock. A second flock
// in the same process waits for ever: oos-update hung with the FPGA drivers half removed, no warm restart. The
// harness waits a bounded time for the call, so the hang fails the test instead of stalling it.
#[test]
fn a_refused_kexec_start_is_recorded_with_the_lock_held() {
    let f = Fake::new("kexec-refused", Some(1));
    let mut st = State { kexec: Some(KX_BUILD.into()), ..State::default() };
    st.event = "starting".into();
    st.save(&f.state()).unwrap();
    let held = lock(&f.state()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let path = f.state();
    std::thread::spawn(move || {
        let result = kexec_refused(&held, &path, "refused");
        tx.send((result, held)).unwrap();
    });
    let done = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("the refusal waits on its own lock");
    let (result, held) = done;
    result.unwrap();
    let other = std::fs::OpenOptions::new().write(true).open(f.state().with_extension("lock")).unwrap();
    assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "the caller still owns the lock");
    assert_eq!(f.st().kexec, None);
    assert_eq!(f.st().event, "refused");
    drop(held);
    other.try_lock().expect("the save finished and the caller released the lock");
}

#[test]
fn the_board_file_names_the_boot_backend() {
    assert_eq!(Backend::parse(""), Backend::StockRecovery);
    assert_eq!(Backend::parse("OOS_BOOT_BACKEND=stock-recovery\n"), Backend::StockRecovery);
    assert_eq!(Backend::parse("OOS_BOOT_BACKEND=\"uboot\"\n"), Backend::Uboot);
    // the last line wins: a generated setting appended to the family's file
    assert_eq!(Backend::parse("OOS_BOOT_BACKEND=stock-recovery\nOOS_BOOT_BACKEND=uboot\n"), Backend::Uboot);
}

/// What the next power-on starts: on the stock card its boot magic says, a card of our own always starts OOS and has no
/// `boot` to read. Break it catches: a card of our own judged by the bytes at the stock card's `boot` (the kexec
/// install that then refused its restart as "OOS is not armed").
#[test]
fn a_card_of_our_own_always_starts_oos() {
    let f = Fake::new("starts-oos", None);
    assert_eq!(f.card().starts_oos(), Ok(false));
    f.poke(BOOT_LBA, b"OOSK");
    assert_eq!(f.card().starts_oos(), Ok(true));
    f.poke(BOOT_LBA, b"XXXX");
    assert!(f.card().starts_oos().unwrap_err().contains("unknown boot magic"));
    for magic in [b"KRNL", b"XXXX"] {
        f.poke(BOOT_LBA, magic);
        let mut c = f.card();
        c.backend = Backend::Uboot;
        assert_eq!(c.starts_oos(), Ok(true));
    }
    assert!(Backend::StockRecovery.has_stock() && !Backend::Uboot.has_stock());
}

#[test]
fn the_board_file_may_name_another_card_controller() {
    let family = crate::target::ACTIVE.card_controller;
    assert_eq!(card_controller_of(""), family);
    assert_eq!(card_controller_of("OOS_CARD_CONTROLLER=\n"), family);
    assert_eq!(card_controller_of(&format!("OOS_CARD_CONTROLLER={}\nOOS_CARD_CONTROLLER=pci\n", family)), "pci");
}

/// A GPT as `sgdisk` writes it for a card of our own (header at LBA 1, 128 entries of 128 bytes from LBA 2, usable
/// from LBA 34 to 34 sectors before the end of the test card) with these partitions (name, start, size), CRCs set.
struct Gpt {
    hdr: Vec<u8>,
    table: Vec<u8>,
}

impl Gpt {
    fn new(parts: &[(&str, u64, u64)]) -> Gpt {
        let mut hdr = vec![0u8; 92];
        hdr[..8].copy_from_slice(b"EFI PART");
        hdr[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        hdr[12..16].copy_from_slice(&92u32.to_le_bytes());
        let last = OOSDATA_LBA + 0x8000 - 1;
        for (o, v) in [(24, 1), (32, last), (40, 34), (48, last - 33), (72, 2)] {
            hdr[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        hdr[80..84].copy_from_slice(&128u32.to_le_bytes());
        hdr[84..88].copy_from_slice(&128u32.to_le_bytes());
        let mut table = vec![0u8; 128 * 128];
        for (i, (n, start, size)) in parts.iter().enumerate() {
            let e = &mut table[i * 128..(i + 1) * 128];
            e[..16].copy_from_slice(&[1; 16]);
            e[32..40].copy_from_slice(&start.to_le_bytes());
            e[40..48].copy_from_slice(&(start + size - 1).to_le_bytes());
            for (j, c) in n.encode_utf16().enumerate() {
                e[56 + 2 * j..58 + 2 * j].copy_from_slice(&c.to_le_bytes());
            }
        }
        let mut g = Gpt { hdr, table };
        g.seal();
        g
    }
    /// Entry array CRC, then header CRC.
    fn seal(&mut self) {
        let a = crate::crc32(&self.table);
        self.hdr[88..92].copy_from_slice(&a.to_le_bytes());
        self.hdr[16..20].fill(0);
        let h = crate::crc32(&self.hdr);
        self.hdr[16..20].copy_from_slice(&h.to_le_bytes());
    }
    fn card(&self, name: &str) -> Fake {
        let fk = Fake::new(name, None);
        fk.poke(1, &self.hdr);
        fk.poke(2, &self.table);
        fk
    }
}

fn gpt_card(name: &str, parts: &[(&str, u64, u64)]) -> Fake {
    Gpt::new(parts).card(name)
}

fn uboot_layout(fk: &Fake) -> Result<(), String> {
    let mut c = fk.card();
    c.backend = Backend::Uboot;
    c.check_layout()
}

const GOOD: [(&str, u64, u64); 4] = [
    ("loader1", 64, 8000),
    (GPT_IMAGE, RECOVERY_LBA, IMAGE_SECTORS),
    (GPT_ROLLBACK, SLOT_LBA, IMAGE_SECTORS),
    ("oosdata", OOSDATA_LBA, 0x4000),
];

#[test]
fn a_card_of_our_own_needs_both_image_partitions_on_the_image_regions() {
    assert_eq!(uboot_layout(&gpt_card("gpt-good", &GOOD)), Ok(()));
    // larger partitions are fine: the regions lie inside them
    let larger = [(GPT_IMAGE, RECOVERY_LBA, IMAGE_SECTORS + 8), (GPT_ROLLBACK, SLOT_LBA, IMAGE_SECTORS + 8)];
    assert_eq!(uboot_layout(&gpt_card("gpt-larger", &larger)), Ok(()));

    let missing = [(GPT_IMAGE, RECOVERY_LBA, IMAGE_SECTORS)];
    assert!(uboot_layout(&gpt_card("gpt-missing", &missing)).unwrap_err().contains("GPT without"));
    let moved = [(GPT_IMAGE, RECOVERY_LBA + 2048, IMAGE_SECTORS), (GPT_ROLLBACK, SLOT_LBA, IMAGE_SECTORS)];
    assert!(uboot_layout(&gpt_card("gpt-moved", &moved)).unwrap_err().contains("nothing written"));
    let short = [(GPT_IMAGE, RECOVERY_LBA, IMAGE_SECTORS), (GPT_ROLLBACK, SLOT_LBA, IMAGE_SECTORS - 1)];
    assert!(uboot_layout(&gpt_card("gpt-short", &short)).unwrap_err().contains("nothing written"));
}

/// The good table with one property changed at a time: each is refused.
#[test]
fn a_card_of_our_own_needs_a_sound_gpt() {
    let refused = |fk: &Fake, what: &str| {
        let e = uboot_layout(fk).unwrap_err();
        assert!(e.contains(what) && e.contains("nothing written"), "{}: {}", what, e);
    };
    let mut g = Gpt::new(&GOOD);
    g.hdr[16] ^= 1;
    refused(&g.card("gpt-hdr-crc"), "header CRC");
    let mut g = Gpt::new(&GOOD);
    g.hdr[48] ^= 1;
    refused(&g.card("gpt-hdr-field"), "header CRC");
    let mut g = Gpt::new(&GOOD);
    g.table[40] ^= 1;
    refused(&g.card("gpt-array-crc"), "entry array CRC");

    let mut dup = GOOD.to_vec();
    dup.push((GPT_IMAGE, OOSDATA_LBA + 0x4000, 0x1000));
    refused(&gpt_card("gpt-dup", &dup), "more than one partition oos-image");
    let mut over = GOOD.to_vec();
    over[3] = ("oosdata", SLOT_LBA + IMAGE_SECTORS - 8, 0x4000);
    refused(&gpt_card("gpt-overlap", &over), "overlaps oos-rollback");
    let mut over = GOOD.to_vec();
    over[1] = (GPT_IMAGE, RECOVERY_LBA, SLOT_LBA - RECOVERY_LBA + 1);
    refused(&gpt_card("gpt-overlap-images", &over), "overlaps");
    let mut outside = GOOD.to_vec();
    outside[0] = ("loader1", 16, 8000);
    refused(&gpt_card("gpt-outside", &outside), "outside the usable");

    // a card too small for the table (a truncated image): the end of the rollback region is still on it
    let fk = gpt_card("gpt-small", &GOOD);
    std::fs::OpenOptions::new().write(true).open(fk.dir.join("card")).unwrap().set_len(OOSDATA_LBA * SECTOR).unwrap();
    refused(&fk, "a card too small");

    // an unused entry (type zero) is not a partition, whatever its name
    let mut g = Gpt::new(&GOOD);
    g.table[4 * 128 + 56..4 * 128 + 56 + 18].copy_from_slice(&utf16le(GPT_IMAGE));
    g.seal();
    assert_eq!(uboot_layout(&g.card("gpt-unused")), Ok(()));
}

/// Header fields from the card are refused without arithmetic that panics or wraps: an entry LBA near the end of the
/// u64 range, an entry array beyond the card, zero sizes.
#[test]
fn a_malformed_gpt_header_is_refused_not_wrapped() {
    let refused = |fk: &Fake, what: &str| {
        let e = uboot_layout(fk).unwrap_err();
        assert!(e.contains(what) && e.contains("nothing written"), "{}: {}", what, e);
    };
    let with = |fields: &[(usize, u64)]| {
        let mut g = Gpt::new(&GOOD);
        for &(o, v) in fields {
            g.hdr[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        g.seal();
        g
    };
    // 128 entries of 128 bytes are 32 sectors: these LBAs wrap past zero, the second to LBA 2 itself
    refused(&with(&[(72, u64::MAX)]).card("gpt-lba-max"), "past the end of any card");
    refused(&with(&[(72, u64::MAX - 29)]).card("gpt-lba-wrap"), "past the end of any card");
    // the last LBA whose array end fits: refused by the range check, not as an overflow
    let e = uboot_layout(&with(&[(72, u64::MAX - 32)]).card("gpt-lba-top")).unwrap_err();
    assert!(e.contains("usable LBA") && !e.contains("past the end of any card"), "{}", e);
    // an entry array beyond the card, the usable range after it: the card is too small for it
    let past = OOSDATA_LBA + 0x8000 + 2;
    refused(&with(&[(72, past), (40, past + 32), (48, past + 0x1000)]).card("gpt-lba-past"), "a card too small");
    refused(&with(&[(40, u64::MAX - 1), (48, u64::MAX)]).card("gpt-usable-max"), "a card too small");

    let mut g = Gpt::new(&GOOD);
    g.hdr[80..84].fill(0);
    g.seal();
    refused(&g.card("gpt-no-entries"), "GPT with 0 entries");
    let mut g = Gpt::new(&GOOD);
    g.hdr[84..88].fill(0);
    g.seal();
    refused(&g.card("gpt-entry-size-0"), "entries of 0 bytes");
    let mut g = Gpt::new(&GOOD);
    g.hdr[12..16].fill(0);
    g.seal();
    refused(&g.card("gpt-header-size-0"), "GPT header size 0");
    let fk = gpt_card("gpt-empty", &GOOD);
    std::fs::OpenOptions::new().write(true).open(fk.dir.join("card")).unwrap().set_len(0).unwrap();
    assert!(uboot_layout(&fk).unwrap_err().contains("cannot read the GPT header"));
}

fn utf16le(n: &str) -> Vec<u8> {
    n.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

#[test]
fn the_stock_card_is_not_a_card_of_our_own() {
    // the U-Boot backend refuses the stock layout (no GPT), and the stock backend a card with a GPT only
    assert!(uboot_layout(&Fake::new("gpt-stock", None)).unwrap_err().contains("no GPT"));
    let fk = gpt_card("gpt-only", &[(GPT_IMAGE, RECOVERY_LBA, IMAGE_SECTORS), (GPT_ROLLBACK, SLOT_LBA, IMAGE_SECTORS)]);
    fk.poke(PARM_LBA, &[0u8; 1024]);
    assert!(fk.card().check_layout().is_err());
}

// ---- the way of starting a package is for (`Backend`, `pkg::target`)

/// An image for U-Boot: its device tree raw in `second`.
fn uboot_img(tag: u8) -> Vec<u8> {
    let mut t = dtb(&[("model", b"oos\0")], vec![]);
    t.resize(t.len().div_ceil(4) * 4, 0);
    bootimg_second(tag, t)
}

fn uboot_package(build: &str, img: &[u8]) -> Vec<u8> {
    pkg::build_for(&SEED, Backend::Uboot, build, "6.12.115+", img, &[kexec::LINE]).unwrap()
}

/// A card of our own holding image `tag` in `oos-image`.
fn uboot_card(name: &str) -> Fake {
    let fk = gpt_card(name, &[(GPT_IMAGE, RECOVERY_LBA, IMAGE_SECTORS), (GPT_ROLLBACK, SLOT_LBA, IMAGE_SECTORS)]);
    fk.poke(RECOVERY_LBA, &uboot_img(1));
    fk
}

fn uboot(fk: &Fake) -> Card {
    let mut c = fk.card();
    c.backend = Backend::Uboot;
    c
}

/// A stock package keeps the family's target, as every package before it: old packages still install on the stock card.
#[test]
fn a_stock_package_keeps_the_target_of_old_packages() {
    let p = package(2, "20261105-170000");
    let line = format!("OOS-UPDATE 1\ntarget {}\n", crate::target::ACTIVE.update_target);
    assert!(p.starts_with(line.as_bytes()));
    let f = Fake::new("backend-old", Some(1));
    assert!(install(&mut f.card(), &f.state(), &p, &[pk()], &RUN).unwrap().written);
    assert_eq!(f.region(Region::Recovery), bootimg(2));
}

/// A package for U-Boot on the stock card is refused before anything is written: by install, by the kexec start
/// and by the first install from the stock system.
#[test]
fn a_uboot_package_is_refused_on_the_stock_card() {
    let f = Fake::new("backend-stock", None);
    f.poke(RECOVERY_LBA, &bootimg_dt(1, 7));
    let before = card_bytes(&f);
    let p = uboot_package(KX_BUILD, &uboot_img(2));
    let e = install(&mut f.card(), &f.state(), &p, &[pk()], &RUN).unwrap_err();
    assert!(e.contains(&pkg::target(Backend::Uboot)) && e.contains("U-Boot"), "{}", e);
    let e = stage(&f, &p, Some(&tree(7)), None).unwrap_err();
    assert!(e.contains("U-Boot"), "{}", e);
    assert!(card_bytes(&f) == before, "nothing written");
    assert_eq!(f.st(), State::default(), "no state either");

    let fk = stock_card("backend-gel");
    let before = card_bytes(&fk);
    let e = run(&fk, &p, &opt(true)).unwrap_err();
    assert!(e.contains("U-Boot") && e.contains("not from the stock system"), "{}", e);
    assert!(card_bytes(&fk) == before, "nothing written");
    assert!(!fk.dir.join("save").exists(), "not even the rescue set");
    // nor from a stock system whose card claims U-Boot, with a stock package
    let mut c = Card::open(&fk.dir.join("card"), true).unwrap();
    c.backend = Backend::Uboot;
    let e = first::first_install(
        &mut c,
        &package(2, KX_BUILD),
        &[pk()],
        &fk.dir.join("save"),
        None,
        &opt(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(e.contains("stock card"), "{}", e);
    assert!(card_bytes(&fk) == before);
}

/// A stock package on a card of our own is refused before anything is written, also one of an older build that had
/// only the stock target.
#[test]
fn a_stock_package_is_refused_on_a_card_of_our_own() {
    let f = uboot_card("backend-uboot");
    let before = card_bytes(&f);
    for p in [package(2, "20261105-170000"), kexec_package(2, 7)] {
        let e = install(&mut uboot(&f), &f.state(), &p, &[pk()], &RUN).unwrap_err();
        assert!(e.contains(&pkg::target(Backend::StockRecovery)) && e.contains("stock loader"), "{}", e);
        let e = kexec_stage(&mut uboot(&f), &f.state(), &p, &[pk()], &RUN, Some(&tree(7)), None, None).unwrap_err();
        assert!(e.contains("stock loader"), "{}", e);
    }
    assert!(card_bytes(&f) == before, "oos-image and oos-rollback as they were");
    assert_eq!(f.st(), State::default());
}

/// The image is checked beside the target: a package that names the right target but carries an image of the other
/// kind is refused too.
#[test]
fn the_image_must_suit_the_backend_its_target_names() {
    let f = uboot_card("backend-img-uboot");
    let before = card_bytes(&f);
    let p = uboot_package(KX_BUILD, &bootimg(2));
    let e = install(&mut uboot(&f), &f.state(), &p, &[pk()], &RUN).unwrap_err();
    assert!(e.contains("U-Boot would not start it"), "{}", e);
    assert!(card_bytes(&f) == before);

    let f = Fake::new("backend-img-stock", Some(1));
    let before = card_bytes(&f);
    let p = pkg::build(&SEED, "20261105-170000", "k", &uboot_img(2)).unwrap();
    let e = install(&mut f.card(), &f.state(), &p, &[pk()], &RUN).unwrap_err();
    assert!(e.contains("stock loader would not start it"), "{}", e);
    let fk = stock_card("backend-img-gel");
    let e = run(&fk, &p, &opt(true)).unwrap_err();
    assert!(e.contains("stock loader would not start it"), "{}", e);
    assert!(card_bytes(&f) == before);
    assert!(Backend::StockRecovery.check_startable(&bootimg_second(3, rsce(&dtb(&[], vec![])))).is_ok());
    // a package from before packages named their way of starting: the stock target, an image for U-Boot
    let e = check_package(&p, &[pk()], Backend::StockRecovery).unwrap_err();
    assert!(e.contains("stock loader would not start it"), "{}", e);
    assert!(check_package(&package(2, "20261105-170000"), &[pk()], Backend::StockRecovery).is_ok());
}

/// An image in `recovery` this card cannot start is not kept as the rollback image: the slot keeps what it holds.
#[test]
fn install_does_not_keep_an_image_this_card_cannot_start() {
    let f = Fake::new("backend-keep", None);
    f.poke(RECOVERY_LBA, &uboot_img(1));
    let r = install(&mut f.card(), &f.state(), &package(2, "20261105-170000"), &[pk()], &RUN).unwrap();
    assert!(r.written);
    assert!(r.lines.iter().any(|l| l.contains("cannot start") && l.contains("not kept")), "{:?}", r.lines);
    assert!(f.card().region_empty(Region::Slot).unwrap(), "nothing written to the slot");
    assert_eq!(f.st().previous, None);
    assert_eq!(f.region(Region::Recovery), bootimg(2));

    let f = uboot_card("backend-keep-uboot");
    f.poke(RECOVERY_LBA, &bootimg(1));
    let r = install(&mut uboot(&f), &f.state(), &uboot_package(KX_BUILD, &uboot_img(2)), &[pk()], &RUN).unwrap();
    assert!(r.written && r.lines.iter().any(|l| l.contains("not kept")), "{:?}", r.lines);
    // no stock system to fall back to or to arm OOS against
    assert!(r.lines.iter().any(|l| l.contains("U-Boot starts it at the next power-on")), "{:?}", r.lines);
    assert!(r.lines.iter().any(|l| l.contains("U-Boot has no image to fall back to")), "{:?}", r.lines);
    assert!(!r.lines.iter().any(|l| l.contains("stock Android") || l.contains("arm OOS")), "{:?}", r.lines);
    assert!(f.card().region_empty(Region::Slot).unwrap());
    assert_eq!(f.region(Region::Recovery), uboot_img(2));
}

fn entry(build: &str, img: &[u8]) -> Entry {
    Entry { build: build.into(), sha256: hash::sha256(img), len: img.len() as u64, release: None }
}

/// A rollback slot that holds, with the right SHA-256, an image of the other kind is not written back, by hand or by
/// the start that rolls back; nor is an image of the other kind in `recovery` selected. Primary, state and the boot
/// selection stay as they were.
#[test]
fn rollback_and_arming_refuse_an_image_of_the_other_kind() {
    let f = Fake::new("backend-rollback", None);
    f.poke(RECOVERY_LBA, &bootimg(2));
    f.poke(SLOT_LBA, &uboot_img(1));
    let st = State {
        current: Some(entry("20261105-170000", &bootimg(2))),
        previous: Some(entry("20261101-000000", &uboot_img(1))),
        trial: Some(1),
        ..State::default()
    };
    st.save(&f.state()).unwrap();
    let before = card_bytes(&f);
    let e = rollback(&mut f.card(), &f.state(), "by hand", true, None).unwrap_err();
    assert!(
        e.contains("rollback slot holds build 20261101-000000") && e.contains("stock loader would not start it"),
        "{}",
        e
    );
    // the second start of the image on trial
    assert_eq!(boot_started(&f.state(), Some("20261105-170000")).unwrap(), Boot::Rollback);
    let st = f.st();
    assert!(rollback(&mut f.card(), &f.state(), "second start", true, None).is_err());
    assert!(card_bytes(&f) == before, "recovery and the boot selection as they were");
    assert_eq!(f.st(), st, "the state as it was");
    assert_eq!(&f.magic(), b"KRNL");

    // an image of the other kind in recovery is not selected
    let f = Fake::new("backend-arm", None);
    f.poke(RECOVERY_LBA, &uboot_img(1));
    let before = card_bytes(&f);
    for e in [arm_by_hand(&mut f.card(), &f.state()).unwrap_err(), arm_checked(&mut f.card(), &f.state()).unwrap_err()]
    {
        assert!(e.contains("stock loader would not start it") && e.contains("not armed"), "{}", e);
    }
    assert!(card_bytes(&f) == before);
    assert_eq!(&f.magic(), b"KRNL");

    // on a card of our own: a stock image in oos-rollback does not go over oos-image, nor is one in oos-image selected
    let f = uboot_card("backend-rollback-uboot");
    f.poke(SLOT_LBA, &bootimg(3));
    let st = State {
        current: Some(entry(KX_BUILD, &uboot_img(1))),
        previous: Some(entry("20261101-000000", &bootimg(3))),
        ..State::default()
    };
    st.save(&f.state()).unwrap();
    let before = card_bytes(&f);
    let e = rollback(&mut uboot(&f), &f.state(), "by hand", true, None).unwrap_err();
    assert!(e.contains("U-Boot would not start it"), "{}", e);
    f.poke(RECOVERY_LBA, &bootimg(3));
    assert!(arm_checked(&mut uboot(&f), &f.state()).unwrap_err().contains("U-Boot would not start it"));
    f.poke(RECOVERY_LBA, &uboot_img(1));
    assert!(card_bytes(&f) == before);
    assert_eq!(f.st(), st);
}

/// A package for U-Boot installs on a card of our own: `oos-image` written, the previous image kept in `oos-rollback`.
#[test]
fn a_uboot_package_installs_on_a_card_of_our_own() {
    let f = uboot_card("backend-uboot-ok");
    let img = uboot_img(2);
    let r = install(&mut uboot(&f), &f.state(), &uboot_package(KX_BUILD, &img), &[pk()], &RUN).unwrap();
    assert!(r.written);
    assert_eq!(f.region(Region::Recovery), img);
    assert_eq!(f.region(Region::Slot), uboot_img(1));
    assert_eq!(&f.magic(), b"KRNL", "no boot magic on a card of our own");
}

mod reconcile;
mod staged;
