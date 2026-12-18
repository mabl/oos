// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A signed candidate in the existing rollback region. The ordinary install remains the only recovery writer.

use crate::update::card::{check_image_for, Region};
use crate::update::{hash, install_locked, io, lock, pkg, rollback_locked, short};
use crate::update::{Card, Entry, InstallOpt, Lock, Report, State};
use std::path::Path;

pub const LINE: (&str, &str) = ("handoff", "slot-v1");
pub const KEY: &str = "staged-key";
pub const HEADER_FILE: &str = "/oos-kexec.hdr";
/// Built into a new image, so a newer packer cannot advertise staging for an older receiver.
pub const KEYS_FILE: &str = "etc/oos-staged-keys";

/// The receiver explicitly promises to trust the exact signing key. Key rotation can still use the legacy handoff.
pub fn supported(m: &pkg::Manifest, key: &[u8; 32]) -> bool {
    let mut keys = m.extra.iter().filter(|(k, _)| k == KEY);
    m.extra.iter().any(|(k, v)| k == LINE.0 && v == LINE.1)
        && keys.next().is_some_and(|(_, v)| *v == hash::hex(key))
        && keys.next().is_none()
}

/// The handoff this card state can use, shared by staging and its load/unload preflight.
/// Ineligible staging uses the whole-package handoff; errors explain that fallback.
pub fn eligible(card: &mut Card, st: &State, m: &pkg::Manifest, key: &[u8; 32]) -> Result<(), String> {
    if !supported(m, key) {
        return Err("candidate does not support a staged handoff".into());
    }
    check_recovery(card, st, &m.sha256)
}

/// Small handoff appended to the candidate ramdisk. No image bytes are duplicated.
pub fn initrd(ramdisk: &[u8], header: &[u8], key: &[u8; 32], dt: &[u8]) -> Vec<u8> {
    super::handoff(ramdisk, HEADER_FILE, header, key, dt)
}

/// Read the receiver's built-in capability, not the packer's own key configuration.
pub fn image_keys(img: &[u8]) -> Vec<[u8; 32]> {
    let read = || {
        let (_, rd, _) = super::parts(img).ok()?;
        let cpio = crate::update::inflate::gunzip(rd, 512 << 20).ok()?;
        let text = crate::update::inflate::cpio_file(&cpio, KEYS_FILE)?;
        Some(pkg::parse_keys(std::str::from_utf8(text).ok()?))
    };
    read().unwrap_or_default()
}

/// Staging displaces any older rollback image, so recovery itself must be safe to keep after the jump.
pub(in crate::update) fn check_recovery(card: &mut Card, st: &State, candidate: &[u8; 32]) -> Result<(), String> {
    if st.trial.is_some() {
        return Err("confirm or roll back the current trial before staging another update".into());
    }
    let h = card
        .header(Region::Recovery)
        .map_err(io("reading recovery"))?
        .ok_or("staging needs a valid image in recovery to keep for rollback")?;
    let (image, sha) = card.read_image(Region::Recovery, h.len).map_err(io("reading recovery"))?;
    check_image_for(&image, card.backend)?;
    if sha == *candidate {
        return Err("staging needs a different image in recovery to keep for rollback".into());
    }
    Ok(())
}

pub(in crate::update) fn write_candidate(
    card: &mut Card,
    path: &Path,
    st: &mut State,
    m: &pkg::Manifest,
    image: &[u8],
) -> Result<(), String> {
    // Never appropriate unrelated slot contents, including a partial image not previously recorded as ours.
    if !st.slot_owned
        && card.header(Region::Slot).map_err(io("reading the rollback slot"))?.is_none()
        && !card.region_empty(Region::Slot).map_err(io("reading the rollback slot"))?
    {
        return Err("rollback slot holds unknown data: nothing staged".into());
    }
    st.previous = None;
    st.staged = Some(Entry::of(m));
    st.slot_owned = true;
    st.event = format!("staging build {} in the rollback slot", crate::update::short(&m.build));
    // Persist ownership before the first write. Even a torn header is then safe to overwrite on retry.
    st.save(path).map_err(io("recording slot ownership before staging"))?;
    card.write_image(Region::Slot, image)
}

/// Reconstruct the package from a bounded signed header and the candidate region, using only receiver-trusted keys.
/// A carried key is deliberately not added to this key set.
fn package(card: &mut Card, header: &[u8], running: &str, keys: &[[u8; 32]]) -> Result<Vec<u8>, String> {
    if header.len() > pkg::MAX_HEADER {
        return Err("staged header exceeds 4 KiB".into());
    }
    let h = pkg::verify_header(header, keys)?;
    let m = &h.manifest;
    if h.data_offset != header.len()
        || m.target != pkg::target(card.backend)
        || m.build != running.trim()
        || running.trim().is_empty()
    {
        return Err("staged header must name this target and running build, with no trailing data".into());
    }
    let key = keys.iter().find(|k| pkg::key_id(k) == m.key).ok_or("no signing key")?;
    if !supported(m, key) || !super::announced(m) {
        return Err("header does not announce the staged receiver and signing key".into());
    }
    let len = usize::try_from(m.size)
        .ok()
        .filter(|n| (1..=Region::Slot.max()).contains(n))
        .ok_or("staged image does not fit the rollback slot")?;
    card.check_layout()?;
    let (image, sha) = card.read_image(Region::Slot, len).map_err(io("reading staged image"))?;
    if sha != m.sha256 {
        return Err("staged image SHA-256 mismatch".into());
    }
    check_image_for(&image, card.backend)?;
    let mut package = header.to_vec();
    package.extend_from_slice(&image);
    Ok(package)
}

/// After rcS finds the card: buffer and verify the candidate, then reuse the normal install transaction. That saves
/// recovery into the slot before replacing recovery. A cut in either write keeps stock bootable and is recoverable.
pub fn install(
    card: &mut Card,
    path: &Path,
    header: &[u8],
    running: &str,
    keys: &[[u8; 32]],
    opt: &InstallOpt,
) -> Result<Report, String> {
    let _lock = if opt.execute { Some(lock(path)?) } else { None };
    let package = package(card, header, running, keys)?;
    let (h, _) = pkg::verify(&package, keys, card.backend)?;
    let st = State::load(path).map_err(io("reading the update state"))?;
    check_recovery(card, &st, &h.manifest.sha256)?;
    install_locked(card, path, &package, keys, opt)
}

/// Why `reconcile` failed: before a pending install was known (the lock or the state: nothing about recovery, and
/// with a read-only /oos on every start), or with one pending (`pending`: the card, the check or the rollback).
#[derive(Debug)]
pub struct Failed {
    pub pending: bool,
    pub why: String,
}

/// Before counting an ordinary start: a complete recovery write with a pending kexec mark is an installed trial,
/// not a missed jump. An incomplete write is rolled back through the same verified transaction as a normal rollback,
/// which leaves recovery alone when it already holds the previous image. The card is opened (`open`) only when an
/// install by kexec is pending. The caller reports a failure and counts the start all the same: the running OOS
/// started from recovery, and a trial not counted is never rolled back by itself. A failed check is retried even
/// after that count or confirmation: neither settles the pending kexec mark. A complete image keeps the boot selection
/// from `oos-oneshot`. While the image is on trial, only the watcher's successful verdict in persist mode can arm that
/// image through `arm_checked`. If rollback rewrites recovery, it selects stock before the write and can arm the
/// previous image after verified read-back.
pub fn reconcile(path: &Path, open: impl FnOnce() -> Result<Card, String>) -> Result<Report, Failed> {
    let held = lock(path).map_err(|why| Failed { pending: false, why })?;
    reconcile_locked(&held, path, None, open)
}

/// `reconcile` under a lock the caller holds, so a refusal can follow before any other updater runs. `failed`: the
/// build whose install the receiver of a kexec start saw fail; it is pending also when the mark no longer names it.
fn reconcile_locked(
    _held: &Lock,
    path: &Path,
    failed: Option<&str>,
    open: impl FnOnce() -> Result<Card, String>,
) -> Result<Report, Failed> {
    let before = |why: String| Failed { pending: false, why };
    let st = State::load(path).map_err(io("reading the update state")).map_err(before)?;
    let pending =
        st.current.clone().filter(|e| st.kexec.as_deref() == Some(&e.build) || failed == Some(e.build.as_str()));
    let Some(cur) = pending else { return Ok(Report::default()) };
    settle(path, st, &cur, open).map_err(|why| Failed { pending: true, why })
}

/// What the receiver of a kexec start (`oos-update`, `finish_kexec`) says about the install of `build` (the build the
/// handoff's signed header names, which its mark and a cut install recorded) that returned an error: `reconcile`
/// decides from the card, not from the error text. A complete recovery stays, an incomplete write goes back to the
/// previous build, nothing pending leaves the card alone. The handoff of `build` is refused only when that settled;
/// when `reconcile` failed the mark stays, so the next OOS start tries again. Settlement and refusal run under one
/// update lock, but the install released it when it returned its error: another updater may have staged a handoff,
/// or staged and refused one, in between. The install of `build` is settled all the same, and only its own handoff
/// is cleared; a handoff of another build stays, and the message says so. `open` gives the card, opened only when an
/// install is pending.
pub fn settle_failed_install(
    path: &Path,
    build: &str,
    error: &str,
    open: impl FnOnce() -> Result<Card, String>,
) -> String {
    let build = build.trim();
    let head = format!("Update {} ran when started by kexec, but its install failed: {}", short(build), error);
    let held = match lock(path) {
        Ok(l) => l,
        Err(why) => return format!("{}; settling it FAILED ({}): the next OOS start tries again", head, why),
    };
    let back = match reconcile_locked(&held, path, Some(build), open) {
        Ok(r) if r.lines.is_empty() => "the next power-on starts the previous build (or stock in one-shot mode)".into(),
        Ok(r) => r.lines.join("; "),
        Err(f) => return format!("{}; settling it FAILED ({}): the next OOS start tries again", head, f.why),
    };
    let m = format!("{}; {}", head, back);
    match refuse_own(&held, path, build, &m) {
        Ok(None) => m,
        Ok(Some(other)) => format!("{}; the handoff of build {} is not this build's: left alone", m, short(&other)),
        Err(why) => format!("{}; clearing the handoff FAILED ({})", m, why),
    }
}

/// `kexec_refused` for the handoff of `build` alone, under the caller's lock. Some(build) of a handoff that stays:
/// another updater's, staged after the install of `build` returned its error.
fn refuse_own(_held: &Lock, path: &Path, build: &str, event: &str) -> Result<Option<String>, String> {
    let mut st = State::load(path).map_err(io("reading the update state"))?;
    let kexec = st.kexec.take_if(|b| *b == build).is_some();
    let staged = st.staged.take_if(|e| e.build == build).is_some();
    if kexec || staged {
        st.event = event.into();
        st.save(path).map_err(io("writing the update state"))?;
    }
    Ok(st.kexec.or(st.staged.map(|e| e.build)))
}

/// `reconcile` with the install `cur` pending: the card checked, recovery kept or rolled back, the handoff of `cur`
/// cleared.
fn settle(
    path: &Path,
    mut st: State,
    cur: &Entry,
    open: impl FnOnce() -> Result<Card, String>,
) -> Result<Report, String> {
    let mut card = open()?;
    let mut report = Report::default();
    if pending_complete(&mut card, cur)? {
        st.event = "reconciled completed kexec install".into();
        report.say(&st.event);
    } else {
        report = rollback_locked(&mut card, path, "interrupted kexec install", true, None)?;
        st = State::load(path).map_err(io("reading restored update state"))?;
    }
    // only the handoff of `cur`: one another updater staged since stays (`kexec_missed` reports it when it is stale)
    if st.kexec.as_deref() == Some(&cur.build) {
        st.kexec = None;
    }
    if st.staged.as_ref().is_some_and(|e| e.build == cur.build) {
        st.staged = None;
    }
    st.save(path).map_err(io("recording the reconciled kexec install"))?;
    Ok(report)
}

/// Whether recovery holds the pending image `cur` whole (its SHA-256 and a valid image).
fn pending_complete(card: &mut Card, cur: &Entry) -> Result<bool, String> {
    let len = usize::try_from(cur.len)
        .ok()
        .filter(|n| (1..=Region::Recovery.max()).contains(n))
        .ok_or("pending recovery image length is invalid")?;
    let (image, sha) = card.read_image(Region::Recovery, len).map_err(io("reading pending recovery"))?;
    Ok(sha == cur.sha256 && check_image_for(&image, card.backend).is_ok())
}
