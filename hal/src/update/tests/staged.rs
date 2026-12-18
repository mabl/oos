// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use kexec::staged as slot;

fn candidate() -> Vec<u8> {
    pkg::build_with(&SEED, KX_BUILD, "k", &bootimg_dt(2, 7), &[kexec::LINE, slot::LINE, (slot::KEY, &hex(&pk()))])
        .unwrap()
}

fn header(package: &[u8]) -> &[u8] {
    let h = pkg::verify_header(package, &[pk()]).unwrap();
    &package[..h.data_offset]
}

fn ready(name: &str) -> Fake {
    let f = Fake::new(name, None);
    f.poke(RECOVERY_LBA, &bootimg_dt(1, 7));
    f
}

/// `reconcile` on the fake card.
fn reconciled(f: &Fake) -> Report {
    slot::reconcile(&f.state(), || Ok(f.card())).unwrap()
}

fn receive(f: &Fake, package: &[u8]) -> Result<Report, String> {
    slot::install(&mut f.card(), &f.state(), header(package), KX_BUILD, &[pk()], &RUN)
}

#[test]
fn stage_receive_warm_trial_and_rollback_use_the_original_recovery() {
    let f = ready("slot-success");
    let package = candidate();
    // Sentinels outside both image regions and the boot selector must survive stage and receive.
    let guards = [0, PARM_LBA + 4, BACKUP_LBA, OOSDATA_LBA];
    for lba in guards {
        f.poke(lba, b"protected sentinel");
    }
    let (report, start) = stage(&f, &package, Some(&tree(7)), None).unwrap();
    let start = start.unwrap();
    assert!(start.from_slot);
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    assert_eq!(f.region(Region::Slot), bootimg_dt(2, 7));
    assert!(f.st().previous.is_none());
    assert!(f.st().staged.is_some() && f.st().slot_owned);
    assert_eq!(f.st().kexec_payload, Some(start.kernel.len() + start.initrd.len()));
    assert!(report.lines.iter().any(|l| l.contains("payload")));
    // the report says that staging takes the rollback slot (here it held no rollback image yet)
    assert!(report.lines.iter().any(|l| l.starts_with("staging ") && l.contains("rollback")), "{:?}", report.lines);
    assert!(start.initrd.windows(header(&package).len()).any(|w| w == header(&package)));
    assert!(!start.initrd.windows(package.len()).any(|w| w == package));
    assert!(!start.initrd.windows(kexec::PACKAGE.len()).any(|w| w == kexec::PACKAGE.as_bytes()));
    assert!(start.initrd.windows(slot::HEADER_FILE.len() - 1).any(|w| w == &slot::HEADER_FILE.as_bytes()[1..]));
    let flags = kexec::Flags { downgrade: true, force: false };
    let cmd = kexec::install_cmdline("quiet", flags, start.from_slot);
    // Fake loader accepts only the guarded payload and passes its command line to the receiver.
    let selected = kexec::budget::load(start.kernel.len(), start.initrd.len(), 0, || Ok(kexec::receive(&cmd))).unwrap();
    assert_eq!(selected, Some((flags, true)));
    drop(start); // the old kernel's descriptors close at the jump
    assert!(receive(&f, &package).unwrap().written);
    assert_eq!(f.region(Region::Recovery), bootimg_dt(2, 7));
    assert_eq!(f.region(Region::Slot), bootimg_dt(1, 7));
    assert!(f.st().staged.is_none() && !f.st().slot_owned && f.st().kexec.is_none());
    assert_eq!(f.st().trial, Some(0), "kexec install is not the first card trial");
    assert_eq!(boot_started(&f.state(), Some(KX_BUILD)).unwrap(), Boot::Trial(1));
    assert!(confirm_running(&f.state(), None, Some(KX_BUILD)).unwrap());
    rollback(&mut f.card(), &f.state(), "host test", true, None).unwrap();
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    for lba in guards {
        assert_eq!(f.card().read(lba, 18).unwrap(), b"protected sentinel");
    }
}

#[test]
fn dry_run_and_refusals_leave_every_card_region_untouched() {
    let f = ready("slot-dry");
    let package = candidate();
    let opt = InstallOpt { execute: false, ..RUN };
    assert!(kexec_stage(&mut f.card(), &f.state(), &package, &[pk()], &opt, Some(&tree(7)), None, None)
        .unwrap()
        .1
        .is_none());
    assert!(f.st().staged.is_none());
    assert!(f.card().region_empty(Region::Slot).unwrap());
    f.poke(SLOT_LBA, b"unknown owner");
    assert!(stage(&f, &package, Some(&tree(7)), None).unwrap_err().contains("holds data"));
    assert_eq!(f.card().read(SLOT_LBA, 13).unwrap(), b"unknown owner");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    // unmet staging preconditions fall back to the whole-package handoff, with the slot left alone
    let f = Fake::new("slot-no-recovery", None);
    let staged = stage(&f, &package, Some(&tree(7)), None).unwrap().1.expect("a kexec start");
    assert!(!staged.from_slot);
    assert!(f.card().region_empty(Region::Slot).unwrap());
    let f = ready("slot-trial");
    let mut st = f.st();
    st.trial = Some(1);
    st.save(&f.state()).unwrap();
    match stage(&f, &package, Some(&tree(7)), None) {
        Ok((_, staged)) => assert!(!staged.expect("a kexec start").from_slot),
        Err(e) => assert!(!e.contains("staging"), "{e}"),
    }
    assert!(f.card().region_empty(Region::Slot).unwrap());
}

#[test]
fn cut_staging_and_failed_load_leave_recovery_bootable_and_allow_retry() {
    let f = ready("slot-cut-stage");
    let package = candidate();
    let mut card = f.card();
    card.cut = Some(Region::Slot);
    assert!(kexec_stage(&mut card, &f.state(), &package, &[pk()], &RUN, Some(&tree(7)), None, None)
        .unwrap_err()
        .contains("power cut"));
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    assert!(receive(&f, &package).unwrap_err().contains("SHA-256"));
    assert!(f.st().previous.is_none() && f.st().slot_owned);
    assert!(kexec_missed(&f.state(), false).unwrap().is_some());
    assert!(f.st().staged.is_none() && f.st().slot_owned);
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    kexec_clear(&f.state(), "fake loader refused").unwrap();
    assert!(f.st().staged.is_none() && f.st().slot_owned && f.st().kexec.is_none());
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    assert!(receive(&f, &package).unwrap().written);
}

#[test]
fn receiver_checks_its_own_key_target_build_header_and_card_hash() {
    let f = ready("slot-hostile");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let run = |hdr: &[u8], build: &str, keys: &[[u8; 32]]| {
        slot::install(&mut f.card(), &f.state(), hdr, build, keys, &RUN).unwrap_err()
    };
    assert!(run(header(&package), KX_BUILD, &[]).contains("unknown key"));
    assert!(run(header(&package), "other", &[pk()]).contains("running build"));
    assert!(run(&vec![0; pkg::MAX_HEADER + 1], KX_BUILD, &[pk()]).contains("4 KiB"));
    let mut bad = header(&package).to_vec();
    bad.push(0);
    assert!(run(&bad, KX_BUILD, &[pk()]).contains("trailing"));
    let mut bad = header(&package).to_vec();
    bad[0] ^= 1;
    assert!(run(&bad, KX_BUILD, &[pk()]).contains("not an OOS"));
    // Valid signatures cannot authorize a foreign target or an oversized region.
    let h = pkg::verify_header(&package, &[pk()]).unwrap();
    let stock = pkg::target(Backend::StockRecovery);
    for (target, size) in [("foreign", h.manifest.size), (stock.as_str(), IMAGE_MAX as u64 + 1)] {
        let mut m = h.manifest.clone();
        m.target = target.into();
        m.size = size;
        let text = m.signed_text();
        let hdr = format!("{}sig {}\n\n", text, hex(&ed25519::sign(&SEED, text.as_bytes())));
        assert!(slot::install(&mut f.card(), &f.state(), hdr.as_bytes(), KX_BUILD, &[pk()], &RUN).is_err());
    }
    f.poke(SLOT_LBA + 5, b"corrupt");
    assert!(receive(&f, &package).unwrap_err().contains("SHA-256"));
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    assert_eq!(&f.magic(), b"KRNL");
}

#[test]
fn cut_rollback_copy_retries_but_cut_recovery_reconciles_to_previous() {
    for region in [Region::Slot, Region::Recovery] {
        let f = ready(if region == Region::Slot { "slot-cut-keep" } else { "slot-cut-recovery" });
        let package = candidate();
        stage(&f, &package, Some(&tree(7)), None).unwrap();
        let mut card = f.card();
        card.cut = Some(region);
        assert!(slot::install(&mut card, &f.state(), header(&package), KX_BUILD, &[pk()], &RUN)
            .unwrap_err()
            .contains("power cut"));
        if region == Region::Slot {
            assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
            assert!(f.st().slot_owned && f.st().previous.is_none());
            kexec_missed(&f.state(), false).unwrap();
            stage(&f, &package, Some(&tree(7)), None).unwrap();
            assert!(receive(&f, &package).unwrap().written);
        } else {
            assert_eq!(f.st().trial, Some(0));
            assert_eq!(&f.magic(), b"KRNL");
            assert!(reconciled(&f).written);
            assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
            assert_eq!(&f.magic(), b"OOSK", "rollback arms the restored image");
            assert!(f.st().trial.is_none() && f.st().kexec.is_none());
        }
    }
}

#[test]
fn completed_recovery_with_pending_mark_remains_an_unstarted_trial() {
    let f = ready("slot-reconcile-complete");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    receive(&f, &package).unwrap();
    // Simulate loss after successful write/read-back but before the completion state was synced.
    let mut st = f.st();
    st.kexec = Some(KX_BUILD.into());
    st.save(&f.state()).unwrap();
    let r = reconciled(&f);
    assert!(!r.written && !r.lines.is_empty());
    assert_eq!(f.st().trial, Some(0));
    assert!(kexec_missed(&f.state(), false).unwrap().is_none());
    assert_eq!(boot_started(&f.state(), Some(KX_BUILD)).unwrap(), Boot::Trial(1));
    assert!(reconciled(&f).lines.is_empty());
}

/// The receiver of a kexec start (`finish_kexec`) settles a failed install with `settle_failed_install`. A candidate written and
/// read back whole whose state save fails keeps its image, the rollback slot and the pending mark; `reconcile` then
/// counts it as installed instead of writing the previous build back.
#[test]
fn a_failed_state_save_after_the_read_back_keeps_the_image_for_reconcile() {
    let f = ready("slot-receiver-late-save");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    FAIL_INSTALLED_SAVE.with(|x| x.set(true));
    let e = slot::install(&mut f.card(), &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).unwrap_err();
    assert!(e.contains("injected failure"), "{e}");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(2, 7), "the read-back candidate is in recovery");
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD), "the pending mark stays");
    let m = slot::settle_failed_install(&f.state(), KX_BUILD, &e, || Ok(f.card()));
    assert!(m.contains("injected failure") && m.contains("reconciled completed kexec install"), "{m}");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(2, 7), "nothing is written back");
    assert_eq!((f.st().trial, f.st().kexec), (Some(0), None));
    assert_eq!(f.st().previous.map(|p| p.len), Some(bootimg_dt(1, 7).len() as u64), "the rollback slot stays");
}

/// An error before recovery is written: `reconcile` finds nothing pending and leaves recovery and the state alone;
/// `settle_failed_install` (what `finish_kexec` calls) then clears the mark.
#[test]
fn an_error_before_the_recovery_write_leaves_nothing_for_reconcile() {
    let f = ready("slot-receiver-early");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let mut st = f.st();
    st.current = Some(Entry { build: "older".into(), sha256: [1; 32], len: 1000, release: None });
    st.save(&f.state()).unwrap();
    assert!(slot::install(&mut f.card(), &f.state(), header(&package), "other", &[pk()], &RUN).is_err());
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD));
    let m = slot::settle_failed_install(&f.state(), KX_BUILD, "boom", || panic!("no install is pending: no card"));
    assert!(m.contains("boom") && m.contains("starts the previous build"), "{m}");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    assert!(f.st().kexec.is_none() && f.st().trial.is_none());
    assert_eq!(f.st().current.map(|c| c.build).as_deref(), Some("older"));
}

/// A kexec install cut after the recovery write and read-back but before its state save and `arm_oos`: recovery holds
/// the candidate whole, the state still carries the pending mark, the selector is `KRNL`. Then the start the user makes
/// by hand runs rcS in its ordinary order: `oos-oneshot` disarms, the update state is reconciled, the start is counted.
fn cut_before_arm_then_started_by_hand(name: &str, persist: bool) -> Fake {
    let f = ready(name);
    let package = candidate();
    set_mode(&f.state(), persist).unwrap();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    receive(&f, &package).unwrap();
    let mut st = f.st();
    st.kexec = Some(KX_BUILD.into());
    st.save(&f.state()).unwrap();
    f.card().disarm_oos().unwrap();
    assert_eq!(f.region(Region::Recovery), bootimg_dt(2, 7));
    // rcS: `oos-oneshot`, then `oos-update boot`
    f.card().disarm_oos().unwrap();
    let r = reconciled(&f);
    assert!(!r.written);
    assert_eq!(&f.magic(), b"KRNL", "reconciling on an ordinary start never writes the selector");
    assert!(f.st().kexec.is_none());
    assert_eq!(boot_started(&f.state(), Some(KX_BUILD)).unwrap(), Boot::Trial(1));
    f
}

#[test]
fn a_reconciled_install_that_hangs_before_confirmation_leaves_stock_selected() {
    for persist in [false, true] {
        let f = cut_before_arm_then_started_by_hand(
            if persist { "slot-cut-arm-hang-p" } else { "slot-cut-arm-hang" },
            persist,
        );
        // the start hangs: no confirmation, no arming; the next power-on starts stock
        assert_eq!(&f.magic(), b"KRNL");
        assert_eq!(f.st().trial, Some(1));
        // a second start by hand without a confirmation rolls the candidate back
        f.card().disarm_oos().unwrap();
        assert!(reconciled(&f).lines.is_empty());
        assert_eq!(boot_started(&f.state(), Some(KX_BUILD)).unwrap(), Boot::Rollback);
        rollback(&mut f.card(), &f.state(), "host test", true, None).unwrap();
        assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
    }
}

#[test]
fn a_reconciled_install_confirmed_reaches_the_selection_of_the_boot_mode() {
    for (persist, magic) in [(false, b"KRNL"), (true, b"OOSK")] {
        let f =
            cut_before_arm_then_started_by_hand(if persist { "slot-cut-arm-ok-p" } else { "slot-cut-arm-ok" }, persist);
        // the watcher's good verdict: confirm the trial, then persist mode arms OOS (`oos-update watch`)
        assert!(confirm_running(&f.state(), None, Some(KX_BUILD)).unwrap());
        if f.st().persist {
            assert!(arm_checked(&mut f.card(), &f.state()).unwrap());
        }
        assert_eq!(&f.magic(), magic, "persist {}", persist);
        assert!(f.st().trial.is_none() && f.st().kexec.is_none());
        assert_eq!(f.region(Region::Recovery), bootimg_dt(2, 7));
    }
}

#[test]
fn capability_and_command_line_cannot_fall_back_to_the_wrong_receiver() {
    let package = candidate();
    let mut m = pkg::verify_header(&package, &[pk()]).unwrap().manifest;
    assert!(slot::supported(&m, &pk()));
    assert!(!slot::supported(&m, &[0; 32]));
    m.extra.push((slot::KEY.into(), hex(&pk())));
    assert!(!slot::supported(&m, &pk()));
    for cmd in [
        "oos.kexec=install,unknown",
        "oos.kexec=install,staged,staged",
        "oos.kexec=install,force,force",
        "oos.kexec=install oos.kexec=install,staged",
        "oos.kexec=install,",
        "oos.kexec=staged,install",
    ] {
        assert_eq!(kexec::receive(cmd), None, "{cmd}");
    }
    assert_eq!(kexec::receive("oos.kexec=install"), Some((kexec::Flags::default(), false)));
    let mut rd = inflate::tests::gzip_stored(&kexec::newc(&[(slot::KEYS_FILE, 0o100644, hex(&pk()).as_bytes())]));
    rd.resize(rd.len().div_ceil(4) * 4, 0);
    let image = bootimg_parts(1, rd, tree(7));
    assert_eq!(slot::image_keys(&image), vec![pk()]);
    assert!(slot::image_keys(&bootimg_dt(1, 7)).is_empty());
}

#[test]
fn staged_changed_tree_keeps_the_loader_adjustments() {
    let f = Fake::new("slot-changed-tree", None);
    let old = rsce(&dtb(&[("model", b"DHO\0")], vec![chosen(b"a\0")]));
    f.poke(RECOVERY_LBA, &bootimg_second(1, old.clone()));
    let new = rsce(&dtb(&[("model", b"DHO\0"), ("test", b"okay\0")], vec![chosen(b"a\0")]));
    let package = pkg::build_with(
        &SEED,
        KX_BUILD,
        "k",
        &bootimg_second(2, new.clone()),
        &[kexec::LINE, slot::LINE, (slot::KEY, &hex(&pk()))],
    )
    .unwrap();
    let live = dtb(&[("model", b"DHO\0")], vec![chosen(b"a loader\0")]);
    let (_, start) =
        kexec_stage(&mut f.card(), &f.state(), &package, &[pk()], &RUN, Some(&old), None, Some(&live)).unwrap();
    let start = start.unwrap();
    assert!(start.from_slot);
    let tree = fdt::Fdt::parse(start.tree.as_deref().unwrap()).unwrap();
    assert_eq!(tree.root.prop("test"), Some(&b"okay\0"[..]));
    assert_eq!(tree.root.kids[0].prop("bootargs"), Some(&b"a loader\0"[..]));
    assert_eq!(
        f.st().kexec_payload,
        Some(start.kernel.len() + start.initrd.len() + start.tree.as_ref().unwrap().len())
    );
    drop(start);
    receive(&f, &package).unwrap();
    assert_eq!(kexec::parts(&f.region(Region::Recovery)).unwrap().2, new);
}

#[test]
fn a_staged_handoff_keeps_the_update_lock_until_the_jump() {
    let f = ready("slot-lock-lifetime");
    let package = candidate();
    let start = stage(&f, &package, Some(&tree(7)), None).unwrap().1.unwrap();
    let other = std::fs::File::open(f.state().with_extension("lock")).unwrap();
    assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
    assert_eq!(f.region(Region::Slot), bootimg_dt(2, 7));
    // The lock itself is read-only, so data-close can remount while exclusion remains in force.
    assert!(start.lock.as_ref().unwrap().0.set_len(1).is_err());
    drop(start);
    other.try_lock().unwrap();
    other.unlock().unwrap();
}

#[test]
fn preflight_and_staging_select_the_same_handoff_for_the_card_state() {
    for (name, recovery, trial, same) in [
        ("eligible", true, false, false),
        ("trial", true, true, false),
        ("missing", false, false, false),
        ("same", true, false, true),
    ] {
        let f = Fake::new(&format!("preflight-{name}"), None);
        if recovery {
            f.poke(RECOVERY_LBA, &bootimg_dt(if same { 2 } else { 1 }, 7));
        }
        if trial {
            let mut st = f.st();
            st.trial = Some(0);
            st.save(&f.state()).unwrap();
        }
        let package = candidate();
        let h = pkg::verify_header(&package, &[pk()]).unwrap();
        let expected = slot::eligible(&mut f.card(), &f.st(), &h.manifest, &pk()).is_ok();
        assert_eq!(expected, recovery && !trial && !same, "{name}");
        let opt = InstallOpt { force: same, ..RUN };
        let staged = kexec_stage(&mut f.card(), &f.state(), &package, &[pk()], &opt, Some(&tree(7)), None, None)
            .unwrap()
            .1
            .unwrap();
        assert_eq!(staged.from_slot, expected, "{name}");
    }
}

#[test]
fn reconciliation_failure_keeps_pending_evidence_and_never_arms_damaged_recovery() {
    let f = ready("slot-reconcile-refusal");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let mut card = f.card();
    card.cut = Some(Region::Recovery);
    assert!(slot::install(&mut card, &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).is_err());
    f.poke(SLOT_LBA + 5, b"bad rollback");
    assert!(slot::reconcile(&f.state(), || Ok(f.card())).unwrap_err().pending);
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD));
    assert_eq!(f.st().trial, Some(0));
    assert_eq!(&f.magic(), b"KRNL");
}

/// An install of the receiver cut in its write of `recovery` (incomplete): `settle_failed_install` writes the previous
/// build back and clears the mark. When the card cannot be opened, or the rollback copy is damaged, it settles
/// nothing: the mark and the evidence stay and the message says so (the next OOS start tries again).
#[test]
fn an_incomplete_write_is_rolled_back_and_a_failed_settlement_keeps_the_mark() {
    let cut = |name: &str| {
        let f = ready(name);
        let package = candidate();
        stage(&f, &package, Some(&tree(7)), None).unwrap();
        let mut card = f.card();
        card.cut = Some(Region::Recovery);
        let e = slot::install(&mut card, &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).unwrap_err();
        (f, e)
    };
    let (f, e) = cut("slot-settle-incomplete");
    let m = slot::settle_failed_install(&f.state(), KX_BUILD, &e, || Ok(f.card()));
    assert!(m.contains("power cut") && !m.contains("FAILED"), "{m}");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7), "the previous build is back");
    assert!(f.st().trial.is_none() && f.st().kexec.is_none());

    let (f, e) = cut("slot-settle-no-card");
    let m = slot::settle_failed_install(&f.state(), KX_BUILD, &e, || Err("no card".into()));
    assert!(m.contains("settling it FAILED (no card)") && m.contains("tries again"), "{m}");
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD), "the mark stays");
    assert_eq!(f.st().trial, Some(0));

    let (f, e) = cut("slot-settle-bad-rollback");
    f.poke(SLOT_LBA + 5, b"bad rollback");
    let m = slot::settle_failed_install(&f.state(), KX_BUILD, &e, || Ok(f.card()));
    assert!(m.contains("settling it FAILED"), "{m}");
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD), "the mark stays");
    assert_eq!(&f.magic(), b"KRNL");
}

/// A successor that stages a new handoff while the receiver settles a failed install waits for the update lock until
/// the settlement and its refusal are both done, so the refusal never clears the successor's handoff. The successor
/// starts at the injected boundary `open`, inside the settlement, and blocks on the lock there.
#[test]
fn a_handoff_staged_during_the_settlement_survives_it() {
    let f = ready("slot-settle-successor");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let mut card = f.card();
    card.cut = Some(Region::Recovery);
    let e = slot::install(&mut card, &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).unwrap_err();
    let path = f.state();
    let mut successor = None;
    let m = slot::settle_failed_install(&path, KX_BUILD, &e, || {
        assert!(try_lock(&path).unwrap().is_none(), "the settlement holds the update lock");
        let p = path.clone();
        successor = Some(std::thread::spawn(move || {
            let _held = lock(&p).unwrap();
            let mut st = State::load(&p).unwrap();
            st.kexec = Some("successor".into());
            st.staged = Some(Entry { build: "successor".into(), sha256: [2; 32], len: 1000, release: None });
            st.save(&p).unwrap();
        }));
        Ok(f.card())
    });
    successor.expect("the card was opened").join().unwrap();
    assert!(m.contains("power cut") && !m.contains("FAILED"), "{m}");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7), "the previous build is back");
    let st = f.st();
    assert_eq!(st.kexec.as_deref(), Some("successor"), "the successor's handoff survives");
    assert_eq!(st.staged.map(|s| s.build).as_deref(), Some("successor"));
    assert!(st.trial.is_none());
}

/// The install of the receiver releases the update lock when it returns its error, and the settlement takes it again.
/// A successor that stages its handoff in between (a newer build, so the whole package rides along: recovery is on
/// trial) either leaves it in the state (`refused: false`: its process ended without a jump or a refusal) or refuses
/// it at once. Either way the cut install of the receiver's build is settled, and only its own handoff is cleared.
#[test]
fn a_handoff_staged_between_the_install_error_and_the_settlement_is_left_alone() {
    const NEXT: &str = "20261109-090000";
    for refused in [false, true] {
        let f = ready(if refused { "slot-gap-refused" } else { "slot-gap-staged" });
        let package = candidate();
        stage(&f, &package, Some(&tree(7)), None).unwrap();
        let mut card = f.card();
        card.cut = Some(Region::Recovery);
        let e = slot::install(&mut card, &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).unwrap_err();
        assert_eq!(f.st().current.map(|c| c.build).as_deref(), Some(KX_BUILD), "the cut write is pending");
        // the gap: another updater stages build NEXT and lets the lock go
        let next = pkg::build_with(&SEED, NEXT, "6.12.115+", &bootimg_dt(3, 7), &[kexec::LINE]).unwrap();
        let start = stage(&f, &next, Some(&tree(7)), None).unwrap().1.expect("a kexec start");
        assert!(!start.from_slot);
        drop(start);
        if refused {
            kexec_clear(&f.state(), "fake loader refused").unwrap();
        }
        assert_eq!(f.st().kexec.as_deref(), if refused { None } else { Some(NEXT) });
        let m = slot::settle_failed_install(&f.state(), KX_BUILD, &e, || Ok(f.card()));
        assert!(m.contains("power cut") && !m.contains("FAILED"), "{m}");
        assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7), "the previous build is back");
        assert_eq!(&f.magic(), b"OOSK", "rollback arms the restored image");
        let st = f.st();
        assert!(st.trial.is_none() && st.staged.is_none());
        assert_eq!(st.current.map(|c| c.len), Some(bootimg_dt(1, 7).len() as u64));
        if refused {
            assert!(st.kexec.is_none() && !m.contains("left alone"), "{m}");
        } else {
            assert_eq!(st.kexec.as_deref(), Some(NEXT), "the successor's handoff stays");
            assert!(m.contains(&format!("handoff of build {} is not this build's: left alone", NEXT)), "{m}");
        }
    }
}

/// An error before anything was written, and a successor that staged its handoff in the gap from the rollback slot
/// (recovery is not on trial then): nothing is pending, and the receiver's refusal clears nothing of the successor's.
#[test]
fn a_refusal_after_an_early_error_leaves_a_successor_staged_in_the_slot() {
    const NEXT: &str = "20261109-090000";
    let f = ready("slot-gap-early");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    f.poke(SLOT_LBA + 5, b"corrupt");
    let e = receive(&f, &package).unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");
    let next =
        pkg::build_with(&SEED, NEXT, "k", &bootimg_dt(3, 7), &[kexec::LINE, slot::LINE, (slot::KEY, &hex(&pk()))])
            .unwrap();
    let start = stage(&f, &next, Some(&tree(7)), None).unwrap().1.expect("a kexec start");
    assert!(start.from_slot);
    drop(start);
    let m = slot::settle_failed_install(&f.state(), KX_BUILD, &e, || panic!("no install is pending: no card"));
    assert!(m.contains("starts the previous build") && m.contains("left alone"), "{m}");
    let st = f.st();
    assert_eq!(st.kexec.as_deref(), Some(NEXT));
    assert_eq!(st.staged.map(|s| s.build).as_deref(), Some(NEXT));
    assert_eq!(f.region(Region::Slot), bootimg_dt(3, 7), "the successor's candidate stays");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7));
}

/// A build id as `boot/build-dev-image.sh` writes it (`<time> kernel <release>`): several words, so its short form
/// (`short`) is not the id the state's mark and entries carry. The receiver's own handoff is refused after an early
/// error, and a cut write is settled while a successor's handoff came and went in the gap.
#[test]
fn a_build_id_of_several_words_settles_and_refuses_its_own_handoff() {
    const BUILD: &str = "20261108-090000 kernel 6.12.115+";
    const NEXT: &str = "20261109-090000 kernel 6.12.115+";
    let capable = |build: &str, tag: u8| {
        pkg::build_with(
            &SEED,
            build,
            "6.12.115+",
            &bootimg_dt(tag, 7),
            &[kexec::LINE, slot::LINE, (slot::KEY, &hex(&pk()))],
        )
        .unwrap()
    };
    let install = |f: &Fake, card: &mut Card, package: &[u8]| {
        slot::install(card, &f.state(), header(package), BUILD, &[pk()], &RUN).unwrap_err()
    };
    // an early error: nothing pending, the own handoff (mark and staged entry) refused
    let f = ready("slot-words-early");
    let package = capable(BUILD, 2);
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    assert_eq!(f.st().kexec.as_deref(), Some(BUILD));
    f.poke(SLOT_LBA + 5, b"corrupt");
    let e = install(&f, &mut f.card(), &package);
    let m = slot::settle_failed_install(&f.state(), BUILD, &e, || panic!("no install is pending: no card"));
    assert!(m.starts_with("Update 20261108-090000 ran") && !m.contains("left alone"), "{m}");
    assert!(f.st().kexec.is_none() && f.st().staged.is_none());
    // a cut write, and a successor that staged and refused its handoff in the gap: the previous build is back
    let f = ready("slot-words-cut");
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let mut card = f.card();
    card.cut = Some(Region::Recovery);
    let e = install(&f, &mut card, &package);
    let next = pkg::build_with(&SEED, NEXT, "6.12.115+", &bootimg_dt(3, 7), &[kexec::LINE]).unwrap();
    drop(stage(&f, &next, Some(&tree(7)), None).unwrap());
    kexec_clear(&f.state(), "fake loader refused").unwrap();
    let m = slot::settle_failed_install(&f.state(), BUILD, &e, || Ok(f.card()));
    assert!(m.contains("power cut") && !m.contains("FAILED"), "{m}");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7), "the previous build is back");
    assert!(f.st().trial.is_none() && f.st().kexec.is_none());
}

/// An ordinary start settles a cut kexec install that its mark names, while a staged entry of another build is in
/// the state (a staging whose process ended before its mark was written): the settlement clears only the mark of
/// the settled build, and `kexec_missed` in the same start reports the other build's entry and clears it.
#[test]
fn an_ordinary_settlement_leaves_a_stale_staged_entry_to_kexec_missed() {
    let f = ready("slot-stale-staged");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let mut card = f.card();
    card.cut = Some(Region::Recovery);
    slot::install(&mut card, &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).unwrap_err();
    let mut st = f.st();
    assert_eq!((st.kexec.as_deref(), st.trial), (Some(KX_BUILD), Some(0)));
    st.staged =
        Some(Entry { build: "20261109-090000 kernel 6.12.115+".into(), sha256: [2; 32], len: 1000, release: None });
    st.save(&f.state()).unwrap();
    assert!(reconciled(&f).written);
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7), "the previous build is back");
    let st = f.st();
    assert!(st.kexec.is_none() && st.trial.is_none());
    assert_eq!(st.staged.map(|e| e.build).as_deref(), Some("20261109-090000 kernel 6.12.115+"));
    let m = kexec_missed(&f.state(), false).unwrap().expect("the stale entry is reported");
    assert!(m.contains("20261109-090000") && m.contains("not installed"), "{m}");
    assert!(f.st().staged.is_none());
}

// Break it catches: an error of the refusal dropped. The message then claimed a settled install while the handoff
// stayed in the state. A directory where the state's temporary file goes makes the save fail, also for root.
#[test]
fn a_refusal_that_cannot_save_keeps_the_handoff_and_says_so() {
    let f = ready("slot-settle-refusal-fails");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    let path = f.state();
    let blocker = path.with_extension("new");
    std::fs::create_dir(&blocker).unwrap();
    let m = slot::settle_failed_install(&path, KX_BUILD, "boom", || panic!("no install is pending: no card"));
    std::fs::remove_dir(&blocker).unwrap();
    assert!(m.contains("boom") && m.contains("clearing the handoff FAILED"), "{m}");
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD), "the handoff stays");
    assert_eq!(f.region(Region::Recovery), bootimg_dt(1, 7), "recovery is untouched");
}

// Break it catches: a state that cannot be read taken for an unrestored recovery. `oos-update boot` then returned
// before counting the start, and a build on trial was never counted or rolled back.
#[test]
fn an_unreadable_state_is_an_error_not_an_unrestored_recovery() {
    let f = ready("slot-reconcile-state");
    std::fs::remove_file(f.state()).unwrap_or_default();
    std::fs::create_dir_all(f.state()).unwrap();
    // before anything is known to be pending: no card opened, and not reported as a pending install
    assert!(
        !slot::reconcile(&f.state(), || panic!("the card is opened only for a pending install")).unwrap_err().pending
    );
}

// Break it catches: the card opened on every ordinary start. Opening it can fail (`open_card` ends the program), and
// then the start is never counted: a bad build is never rolled back by itself.
#[test]
fn the_card_is_opened_only_for_a_pending_kexec_install() {
    let f = ready("slot-reconcile-idle");
    assert!(slot::reconcile(&f.state(), || panic!("nothing is pending")).unwrap().lines.is_empty());
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    receive(&f, &package).unwrap();
    let mut st = f.st();
    st.kexec = Some(KX_BUILD.into());
    st.save(&f.state()).unwrap();
    let failed = slot::reconcile(&f.state(), || Err("no card".into())).unwrap_err();
    assert!(failed.pending && failed.why.contains("no card"));
    assert_eq!(f.st().kexec.as_deref(), Some(KX_BUILD), "a failed reconciliation keeps the mark");
}

// Break it catches: an interrupted install rolled back by writing recovery again although recovery already holds the
// previous image's bytes (a cut before the recovery write began): a needless write of the card
#[test]
fn a_pending_install_with_the_previous_image_in_recovery_writes_nothing() {
    let f = ready("slot-reconcile-kept");
    let package = candidate();
    stage(&f, &package, Some(&tree(7)), None).unwrap();
    receive(&f, &package).unwrap();
    let mut st = f.st();
    st.kexec = Some(KX_BUILD.into());
    st.save(&f.state()).unwrap();
    // recovery back at the previous image, as if the recovery write had not begun
    f.poke(RECOVERY_LBA, &bootimg_dt(1, 7));
    let r = reconciled(&f);
    assert!(!r.written, "{:?}", r.lines);
    assert!(r.lines.iter().any(|l| l.contains("already holds")), "{:?}", r.lines);
    assert!(f.st().kexec.is_none() && f.st().trial.is_none());
}

/// On a card of our own the candidate is staged in `oos-rollback` and installed from there as on the stock card; the
/// receiver takes only a header that names the card's own way of starting.
#[test]
fn a_card_of_our_own_stages_and_receives_a_uboot_candidate() {
    let f = uboot_card("slot-uboot");
    let img = uboot_img(2);
    let extra = [kexec::LINE, slot::LINE, (slot::KEY, &hex(&pk()))];
    let package = pkg::build_for(&SEED, Backend::Uboot, KX_BUILD, "k", &img, &extra).unwrap();
    let booted = kexec::parts(&uboot_img(1)).unwrap().2.to_vec();
    let (_, start) =
        kexec_stage(&mut uboot(&f), &f.state(), &package, &[pk()], &RUN, Some(&booted), None, None).unwrap();
    assert!(start.expect("a kexec start").from_slot);
    assert_eq!(f.region(Region::Slot), img);
    assert!(receive(&f, &package).unwrap_err().contains("target"), "a stock receiver refuses it");
    assert!(slot::install(&mut uboot(&f), &f.state(), header(&package), KX_BUILD, &[pk()], &RUN).unwrap().written);
    assert_eq!(f.region(Region::Recovery), img);
    assert_eq!(f.region(Region::Slot), uboot_img(1));
}
