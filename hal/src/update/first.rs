// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! First install from the running stock system, without opening the scope (docs/install-usb.md): an update file
//! of the stock system starts `oos-update gel-install`, which puts OOS beside stock on the only card there is.
//!
//! The order keeps stock startable to the end:
//! 1. every check, nothing written;
//! 2. a rescue set on the USB stick: what is about to change, and what the scope cannot start without;
//! 3. `boot` selects stock (only a reinstall changes anything here), the stock copy goes to `backup`, the image to
//!    `recovery`, each read back from the card;
//! 4. last, one sector: `boot` selects OOS.
//!
//! Only `boot` (its magic), `recovery` and the start of `backup` are written. A failure or a power cut before step 4
//! leaves a card that starts stock as before.
//!
//! Run again on a card that already has OOS (to start it once more in one-shot mode, or to update it), it keeps what
//! `recovery` holds when that is an image the loader takes and not older than the stick's build (the builds are read
//! from the images' initramfs, `inflate::image_build`): a newer build installed over the network since stays, an older
//! one is updated. `reinstall` (`oos-reinstall.txt` on the stick) writes the stick's build in any case. A damaged OOS image in `recovery` (an update
//! cut by a power loss) is replaced by the rollback image when that one is whole, else by the stick's build. An image
//! the stock loader does not start (one for a card of our own, `card::Backend::check_startable`) counts as damaged, in
//! `recovery` and in the slot alike.

use super::card::{check_image_for, Backend, Card, Region, BOOT_LBA, RECOVERY_LBA, SECTOR};
use super::hash::{hex, Sha256};
use super::pkg;
use std::borrow::Cow;
use std::io::{Read, Write};
use std::path::Path;

/// Models of a hardware variant OOS has run on (`Target::variants`). Only a card in a host computer helps if the
/// kernel hangs on another one, and that means opening the scope: docs/install-usb.md.
pub fn verified_models() -> Vec<&'static str> {
    crate::target::ACTIVE.verified_models()
}

/// The file on the stick, and the flag of `oos-update gel-install`, that let the install go on on any model.
pub const ANY_MODEL_FILE: &str = "oos-any-model.txt";
pub const ANY_MODEL_FLAG: &str = "--any-model";
/// `boot`, and the part of `backup` that holds its stock copy.
pub const BOOT_BYTES: usize = crate::target::ACTIVE.layout.boot_bytes;
/// Everything in front of the `kernel` partition: loader, vendor storage, `parameter`, `uboot`, `trust`, `misc`, `resource`.
const HEAD_SECTORS: u64 = crate::target::ACTIVE.layout.head_sectors;
/// The rescue set is complete when this file exists.
pub const SUMS: &str = "SHA256SUMS";
/// The serial of the unit a rescue set is from.
pub const UNIT: &str = "unit.txt";

#[derive(Clone, Copy, Debug, Default)]
pub struct FirstOpt {
    pub execute: bool,
    /// a model that OOS never ran on
    pub any_model: bool,
    /// write the stick's build to `recovery` also over a valid OOS image there
    pub reinstall: bool,
}

/// The model of `/rigol/data/vendor.bin`, if it may be installed on: what the log says about it. A refusal says which
/// models are verified, what the risk is and how to go on anyway (the install log on the stick is all a user sees).
pub fn check_model(vendor: Option<&[u8]>, any: bool) -> Result<String, String> {
    let t = &crate::target::ACTIVE;
    let name = vendor.and_then(|v| crate::model::decode_vendor(v).ok()).and_then(|v| v.model);
    let Some(n) = name else {
        return if any {
            Ok("unknown (accepted by request)".into())
        } else {
            Err(refusal("cannot read the model from /rigol/data/vendor.bin"))
        };
    };
    let known = crate::target::installable_model(&n);
    match t.variant(&n) {
        Some(v) if v.verified() => {
            let ran = v.ran_on.iter().map(|r| r.0).collect::<Vec<_>>();
            if ran.iter().any(|r| r.eq_ignore_ascii_case(&n)) {
                Ok(n)
            } else {
                Ok(format!(
                    "{} (hardware variant \"{}\": the same hardware as the {}, which OOS has run on)",
                    n,
                    v.name,
                    ran.join(", ")
                ))
            }
        }
        _ if any && known => {
            Ok(format!("{} (OOS has not run on this hardware variant yet; accepted by request, {})", n, ANY_MODEL_FILE))
        }
        Some(v) => Err(refusal(&format!(
            "OOS has not run on a {} yet (hardware variant \"{}\": no unit of it has run OOS so far)",
            n, v.name
        ))),
        None if known => Err(refusal(&format!("OOS has not run on a {} yet", n))),
        None => Err(format!("unknown model {} (not in the model table of the {}): nothing written", n, t.family_name)),
    }
}

/// Why it stops, the verified models, the risk, and the way on.
fn refusal(why: &str) -> String {
    format!(
        "{}. Nothing written.\n\
         Verified (OOS has run on a model with the same hardware): {}.\n\
         The risk on another model: if the OOS kernel hangs before its first program runs, every power-on starts it\n\
         again, and the only way back is to open the scope and put its SD card into a computer (docs/install-usb.md 4).\n\
         To install anyway: put an empty file {} into the top folder of the USB stick, next to the .GEL\n\
         file, and run the update again (oos-update gel-install: {}). A dry run first (oos-dry-run.txt) is wise.\n\
         Please report how it went, so the model can be listed as verified: https://github.com/dekajoule/oos/issues",
        why,
        verified_models().join(", "),
        ANY_MODEL_FILE,
        ANY_MODEL_FLAG
    )
}

fn kind(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"KRNL") {
        Some("stock recovery")
    } else if head.starts_with(b"ANDROID!") {
        Some("an OOS image")
    } else if head.iter().all(|&b| b == 0) {
        Some("nothing")
    } else {
        None
    }
}

/// One region of the card into a file on the stick, its hash into `sums`.
fn save_region(
    card: &mut Card,
    dir: &Path,
    name: &str,
    lba: u64,
    sectors: u64,
    sums: &mut String,
) -> Result<(), String> {
    let path = dir.join(name);
    let e = |x: std::io::Error| format!("{}: {}", path.display(), x);
    let mut f = std::fs::File::create(&path).map_err(e)?;
    let mut s = Sha256::new();
    let step = 8192u64;
    let mut at = 0;
    while at < sectors {
        let n = step.min(sectors - at);
        let b = card.read(lba + at, (n * SECTOR) as usize).map_err(|x| format!("reading the card: {}", x))?;
        s.update(&b);
        f.write_all(&b).map_err(e)?;
        at += n;
    }
    f.sync_all().map_err(e)?;
    drop(f);
    let want = s.finish();
    // and what the stick gives back
    let mut f = std::fs::File::open(&path).map_err(e)?;
    let mut s = Sha256::new();
    let mut b = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut b).map_err(e)?;
        if n == 0 {
            break;
        }
        s.update(&b[..n]);
    }
    if s.finish() != want {
        return Err(format!("{}: the stick does not give back what was saved", path.display()));
    }
    sums.push_str(&format!("{}  {}\n", hex(&want), name));
    Ok(())
}

/// The rescue set. A complete set is kept: after the first install `recovery` holds OOS, and the stock one is only here.
///
/// A set from another scope is no rescue for this one, and the install overwrites `recovery`: it stops there.
fn save_set(card: &mut Card, dir: &Path, serial: Option<&str>, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    if dir.join(SUMS).exists() {
        let unit = std::fs::read_to_string(dir.join(UNIT)).unwrap_or_default();
        if let Some(s) = serial.filter(|s| *s != unit.trim()) {
            return Err(format!(
                "the rescue set on this stick is from unit '{}', this is {}: use another stick. Nothing written",
                unit.trim(),
                s
            ));
        }
        log(&format!("rescue set in {} kept", dir.display()));
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let mut sums = String::new();
    save_region(card, dir, "card-head.bin", 0, HEAD_SECTORS, &mut sums)?;
    save_region(card, dir, "boot.bin", BOOT_LBA, BOOT_BYTES as u64 / SECTOR, &mut sums)?;
    save_region(card, dir, "recovery.bin", RECOVERY_LBA, Region::Recovery.max() as u64 / SECTOR, &mut sums)?;
    if let Some(s) = serial {
        std::fs::write(dir.join(UNIT), s).map_err(|e| format!("{}: {}", UNIT, e))?;
    }
    let p = dir.join(SUMS);
    let e = |x: std::io::Error| format!("{}: {}", p.display(), x);
    let mut f = std::fs::File::create(&p).map_err(e)?;
    f.write_all(sums.as_bytes()).map_err(e)?;
    f.sync_all().map_err(e)?;
    log(&format!("rescue set saved to {}", dir.display()));
    Ok(())
}

const BAD_RECOVERY_SLOT: &str =
    "recovery holds a damaged OOS image or one the stock loader does not start: the rollback image goes back there";
const BAD_RECOVERY_STICK: &str =
    "recovery holds a damaged OOS image or one the stock loader does not start: the stick's build goes here";

/// The package and its image for the stock card, before anything is written: the stock system starts from the stock
/// card, so a card opened for U-Boot and a package for a card of our own are refused, and the image must be one the
/// stock loader starts (its kind and its kernel's: an x86_64 one never goes to a scope).
fn verify_for_stock<'a>(card: &Card, package: &'a [u8], keys: &[[u8; 32]]) -> Result<(pkg::Header, &'a [u8]), String> {
    if card.backend != Backend::StockRecovery {
        return Err(format!(
            "the first install is for the stock card, started by {}: nothing written",
            Backend::StockRecovery.describe()
        ));
    }
    let (h, img) = pkg::verify(package, keys, Backend::StockRecovery).map_err(|e| {
        let target = pkg::verify_header(package, keys).map(|h| h.manifest.target).unwrap_or_default();
        match pkg::backend_of(&target) {
            Some(Backend::Uboot) => format!(
                "{}. A card of our own is written whole from a computer, not from the stock system: nothing written",
                e
            ),
            _ => e,
        }
    })?;
    check_image_for(img, Backend::StockRecovery)?;
    Ok((h, img))
}

/// See the module text. `save` is the rescue directory on the stick; `opt.execute` false stops before the card is written.
pub fn first_install(
    card: &mut Card,
    package: &[u8],
    keys: &[[u8; 32]],
    save: &Path,
    vendor: Option<&[u8]>,
    opt: &FirstOpt,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    log(&format!("model {}", check_model(vendor, opt.any_model)?));
    let (h, img) = verify_for_stock(card, package, keys)?;
    log(&format!("package ok: build {}", h.manifest.build));
    // a false release statement is refused here too (ADR 0106); the stock system has no switch for releases only
    log(&super::release::provenance(&h.manifest, &super::release_keys())?.line());
    card.check_layout()?;
    log("partition table: stock layout");

    let io = |e: std::io::Error| format!("reading the card: {}", e);
    let magic = card.boot_magic().map_err(io)?;
    if &magic != b"KRNL" && &magic != b"OOSK" {
        return Err(format!(
            "boot magic is '{}', neither KRNL nor OOSK: nothing written",
            String::from_utf8_lossy(&magic)
        ));
    }
    log(&format!("selected now: {}", if &magic == b"KRNL" { "stock" } else { "OOS" }));

    // the fallback: `boot` with the stock magic, whatever is selected now
    let mut copy = card.read(BOOT_LBA, BOOT_BYTES).map_err(io)?;
    copy[..4].copy_from_slice(b"KRNL");
    let head = card.read(Region::Fallback.lba(), BOOT_BYTES).map_err(io)?;
    // empty, or the first part of the copy from an interrupted install, or the copy with a test magic in front
    let same_to = head.iter().zip(&copy).take_while(|(a, b)| a == b).count();
    let partial = head[same_to..].iter().all(|&b| b == 0);
    let need_copy = if head == copy {
        log("backup already holds the stock copy");
        false
    } else if partial || (head.starts_with(b"BAKK") && head[4..] == copy[4..]) {
        log("backup: the stock copy goes here");
        true
    } else {
        return Err("`backup` holds something else than a stock copy: nothing written".into());
    };

    let current = card.read(RECOVERY_LBA, 4096).map_err(io)?;
    let what = kind(&current).ok_or("`recovery` holds something unknown: nothing written")?;
    log(&format!("recovery holds {}", what));
    let (on_card, _) = card.read_image(Region::Recovery, img.len()).map_err(io)?;
    // what goes to recovery: None keeps what is there
    let put: Option<(Cow<[u8]>, &str)> = if on_card == img {
        log("recovery already holds this image");
        None
    } else if what == "an OOS image" {
        let valid = card
            .header(Region::Recovery)
            .map_err(io)?
            .map(|h| card.read_image(Region::Recovery, h.len))
            .transpose()
            .map_err(io)?;
        // the builds' time stamps (`YYYYMMDD-HHMMSS kernel ...`) sort as text
        let stamp = |b: &str| b.split_whitespace().next().unwrap_or("").to_string();
        let card_build = valid.as_ref().and_then(|(b, _)| super::inflate::image_build(b));
        let stick_build = super::inflate::image_build(img).unwrap_or_else(|| h.manifest.build.clone());
        let older = card_build.as_deref().map(stamp).filter(|c| *c < stamp(&stick_build));
        if let (Some(c), false) = (&older, opt.reinstall) {
            log(&format!("recovery holds build {}, the stick has the newer {}", c, stamp(&stick_build)));
        }
        // an image is kept or written back only when the stock loader starts it: one for a card of our own (a raw
        // device tree, written there by an install before packages named their way of starting) counts as damaged
        let stock = Backend::StockRecovery;
        match valid.as_ref().map(|(b, _)| check_image_for(b, stock)) {
            Some(Ok(_)) if older.is_some() && !opt.reinstall => {
                Some((Cow::Borrowed(img), "recovery: the stick's newer build goes here"))
            }
            Some(Ok(i)) if !opt.reinstall => {
                log(&format!(
                    "recovery holds a valid OOS image ('{}', {} bytes, build {}), not older than the stick's: kept, only selected (oos-reinstall.txt on the stick writes the stick's build)",
                    i.name,
                    i.len,
                    card_build.as_deref().map(stamp).unwrap_or_else(|| "unknown".into())
                ));
                None
            }
            Some(Ok(_)) => Some((Cow::Borrowed(img), "recovery: the stick's build goes here (oos-reinstall.txt)")),
            bad => {
                if let Some(Err(e)) = &bad {
                    log(&format!("recovery: {}", e));
                }
                match card.header(Region::Slot).map_err(io)? {
                    Some(h) => {
                        let (b, _) = card.read_image(Region::Slot, h.len).map_err(io)?;
                        match check_image_for(&b, stock) {
                            Ok(_) if !opt.reinstall => Some((Cow::Owned(b), BAD_RECOVERY_SLOT)),
                            checked => {
                                if let Err(e) = checked {
                                    log(&format!("rollback slot: {}: not written back", e));
                                }
                                Some((Cow::Borrowed(img), BAD_RECOVERY_STICK))
                            }
                        }
                    }
                    None => Some((Cow::Borrowed(img), BAD_RECOVERY_STICK)),
                }
            }
        }
    } else {
        Some((Cow::Borrowed(img), "recovery: the image goes here"))
    };
    if let Some((_, why)) = &put {
        log(why);
    }

    let serial = vendor.and_then(|v| crate::model::decode_vendor(v).ok()).and_then(|v| v.serial);
    save_set(card, save, serial.as_deref(), log)?;

    if !opt.execute {
        log("dry run: the card was not written");
        return Ok(());
    }
    // a power cut in the write must start stock, not the half-written image
    if put.is_some() {
        card.disarm_oos()?;
    }
    if need_copy {
        card.write_image(Region::Fallback, &copy)?;
        log("backup: stock copy written and read back");
    }
    if let Some((b, _)) = &put {
        card.write_image(Region::Recovery, b)?;
        log("recovery: image written and read back");
    }
    card.arm_oos()?;
    log("OOS selected for the next power-on");
    Ok(())
}
