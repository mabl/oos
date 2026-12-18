// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Calibration file container of the stock system (docs/protocols/self-cal.md 7.1): u32 CRC32 of the
//! 20-byte header, u32 0x14, header (version 0, time, date, payload length, CRC32 of the payload), payload. OOS reads
//! the factory files in /rigol/data and writes its own results with the same layout to its own directory (the /oos
//! data partition). The self-calibration's results are published as one complete set in a folder of its own, named
//! by a selection record (`publish`, self-cal.md 7.3); other files are replaced one at a time (`save`: temporary
//! file, fsync, rename; the previous file kept as .bak). Paths under /rigol are refused.

/// Directory of OOS's own calibration files.
pub const OOS_CAL_DIR: &str = "/oos/cal";

/// zlib / IEEE 802.3 CRC32 (also used by the neutral part of the crate).
pub use crate::crc32;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Short,
    HeaderSize,
    HeaderCrc,
    Length,
    PayloadCrc,
}

/// Time stamp of the header: (year, month, day, hour, minute, second).
pub type Stamp = (u32, u32, u32, u32, u32, u32);

/// The payload of a container, both CRCs and the length checked.
pub fn parse(d: &[u8]) -> Result<&[u8], Error> {
    let (hcrc, hsize) = (
        u32::from_le_bytes(crate::try_bytes_at(d, 0).ok_or(Error::Short)?),
        u32::from_le_bytes(crate::try_bytes_at(d, 4).ok_or(Error::Short)?),
    );
    if hsize != 0x14 {
        return Err(Error::HeaderSize);
    }
    let h = d.get(8..28).ok_or(Error::Short)?;
    if crc32(h) != hcrc {
        return Err(Error::HeaderCrc);
    }
    let len = u32::from_le_bytes(crate::try_bytes_at(d, 20).ok_or(Error::Short)?) as usize;
    let p = d.get(28..28 + len).ok_or(Error::Length)?;
    if crc32(p) != u32::from_le_bytes(crate::try_bytes_at(d, 24).ok_or(Error::Short)?) {
        return Err(Error::PayloadCrc);
    }
    Ok(p)
}

/// The header stamp of a container.
pub fn stamp(d: &[u8]) -> Option<Stamp> {
    let (t, dt) = (u32::from_le_bytes(crate::try_bytes_at(d, 12)?), u32::from_le_bytes(crate::try_bytes_at(d, 16)?));
    Some((dt >> 8, dt & 0xff, t >> 24, (t >> 16) & 0xff, (t >> 8) & 0xff, t & 0xff))
}

/// A container around `payload`.
pub fn build(payload: &[u8], s: Stamp) -> Vec<u8> {
    let mut h = Vec::with_capacity(20);
    for v in [0, s.2 << 24 | s.3 << 16 | s.4 << 8 | s.5, s.0 << 8 | s.1, payload.len() as u32, crc32(payload)] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = crc32(&h).to_le_bytes().to_vec();
    out.extend_from_slice(&0x14u32.to_le_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(payload);
    out
}

/// UTC now as a stamp (the unit has no time zone set under OOS).
pub fn now() -> Stamp {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86400, secs % 86400);
    // civil from days (Howard Hinnant's algorithm)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    (y as u32, m as u32, d as u32, (rem / 3600) as u32, (rem / 60 % 60) as u32, (rem % 60) as u32)
}

/// The calibration files of a real unit for the tests: OOS_CAL_DIR, else `local/cal` of the tree (`full`:
/// `local/cal-full`, the complete set). They are not in the tree; a test that needs them skips itself without them.
#[cfg(test)]
pub fn test_dir(full: bool) -> String {
    let local = if full {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../local/cal-full")
    } else {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../local/cal")
    };
    std::env::var("OOS_CAL_DIR").unwrap_or_else(|_| local.into())
}

/// Stage all calibration files, preserve the live generation, then publish. Separate renames are not a
/// power-cut transaction; a returned error reports every failed rollback.
pub fn save_all(dir: &str, files: &[(&str, &[u8])], stamp: Stamp) -> std::io::Result<()> {
    save_all_with(dir, files, stamp, |from, to| std::fs::rename(from, to))
}

fn save_all_with(
    dir: &str,
    files: &[(&str, &[u8])],
    stamp: Stamp,
    mut rename: impl FnMut(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use crate::fsutil::{self, DirSync, Opts, Prepared};
    let mut paths = std::collections::HashSet::new();
    for (name, _) in files {
        check_destination(dir, name)?;
        for suffix in ["", ".new", ".bak", ".bak.new", ".restore.new"] {
            if !paths.insert(format!("{name}{suffix}")) {
                return Err(std::io::Error::other("overlapping calibration targets or sidecars"));
            }
        }
    }
    std::fs::create_dir_all(dir)?;
    let staged: Vec<_> = files
        .iter()
        .map(|(name, payload)| {
            Prepared::new(
                &std::path::Path::new(dir).join(name),
                &build(payload, stamp),
                &Opts { bak: true, dir_sync: DirSync::Required, ..Default::default() },
            )
        })
        .collect::<Result<_, _>>()?;
    for file in &staged {
        file.backup(&mut rename)?;
    }
    for (index, file) in staged.iter().enumerate() {
        if let Err(error) = file.publish(&mut rename) {
            let mut failures = vec![error.to_string()];
            for old in staged[..index].iter().rev() {
                if let Err(e) = old.rollback() {
                    failures.push(format!("rollback: {e}"));
                }
            }
            return Err(std::io::Error::other(failures.join("; ")));
        }
    }
    if let Some((name, _)) = files.first() {
        fsutil::sync_dir(&std::path::Path::new(dir).join(name))
            .map_err(|e| std::io::Error::other(fsutil::Published(e)))?;
    }
    Ok(())
}

/// Publish one OOS calibration file, retaining its previous generation.
pub fn save(dir: &str, name: &str, payload: &[u8], stamp: Stamp) -> std::io::Result<()> {
    save_all(dir, &[(name, payload)], stamp)
}

fn check_destination(dir: &str, name: &str) -> std::io::Result<()> {
    let refuse = |m: &str| std::io::Error::new(std::io::ErrorKind::PermissionDenied, m.to_string());
    let canon = std::path::Path::new(dir).components().collect::<std::path::PathBuf>();
    if canon.starts_with("/rigol") || dir.contains("..") || name.contains('/') {
        return Err(refuse("calibration files are never written under /rigol"));
    }
    // without the data partition, /oos is a directory of the initramfs: the file would be gone at the next start
    if cfg!(target_os = "linux")
        && canon.starts_with("/oos")
        && !std::fs::read_to_string("/proc/mounts").is_ok_and(|m| oos_mounted(&m))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "/oos is not mounted (see /tmp/oos-data.log): the result would be lost at the next start",
        ));
    }
    if name.is_empty() || name == "." || name == ".." {
        return Err(refuse("invalid calibration filename"));
    }
    // Resolve an existing directory too: a symlink must not bypass the protected stock tree.
    let mut ancestor = std::path::Path::new(dir);
    while !ancestor.exists() {
        ancestor = ancestor.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    }
    if std::fs::canonicalize(ancestor).is_ok_and(|p| p.starts_with("/rigol")) {
        return Err(refuse("calibration files are never written under /rigol"));
    }
    Ok(())
}

/// The data partition is mounted at /oos, by the text of /proc/mounts.
pub fn oos_mounted(mounts: &str) -> bool {
    mounts.lines().any(|l| l.split_whitespace().nth(1) == Some("/oos"))
}

/// The file `name`: OOS's own copy if it is valid, else /rigol/data, else /rigol/data/default (stock order with the
/// OOS directory in front). Returns the bytes and the directory used.
pub fn load_first(name: &str, dirs: &[&str]) -> Option<(Vec<u8>, String)> {
    load_first_with(name, dirs, |bytes| {
        parse(&bytes).ok()?;
        Some(bytes)
    })
}

/// Read candidates in order and return the first one the decoder accepts, with its directory.
pub(crate) fn load_first_with<T>(
    name: &str,
    dirs: &[&str],
    decode: impl Fn(Vec<u8>) -> Option<T>,
) -> Option<(T, String)> {
    dirs.iter().find_map(|d| {
        let b = std::fs::read(format!("{}/{}", d.trim_end_matches('/'), name)).ok()?;
        Some((decode(b)?, d.to_string()))
    })
}

// ---- OOS's calibration set (docs/protocols/self-cal.md 7.3) --------------------------------------------------------

/// The files of OOS's own calibration set: what the self-calibration writes, published and selected together.
pub const SET_FILES: [&str; 3] = ["cal_adc.hex", "cal_afe_zero.hex", "cal_vertical.hex"];

/// The selection record in OOS's directory: one line, the folder name of the selected set (`set-0001`).
pub const RECORD: &str = "selected";

/// The lock file of a publication in OOS's directory (empty; an advisory lock on it, never a calibration file).
pub const LOCK: &str = "publish.lock";

/// A publication pauses for two minutes before the step this variable names (`record-rename`, ...; the names are
/// those of `publish_with`'s steps), so that a test on the unit can cut it there. Unset, nothing pauses.
pub const PAUSE_ENV: &str = "OOS_CAL_PUBLISH_PAUSE";

/// Whether `file` is a usable copy of the calibration file `name`: both CRCs, no byte after the payload, and the
/// payload size and content the readers need. The one check of every reader (`current`) and of the read-back of a publication.
pub fn check(name: &str, file: &[u8]) -> Result<(), String> {
    let p = parse(file).map_err(|e| format!("{name}: {e:?}"))?;
    // the readers take the whole file (`afe::Cal` derives the record size of cal_vertical.hex from its length): bytes
    // after the payload are not covered by a CRC
    if file.len() != 28 + p.len() {
        return Err(format!("{name}: {} bytes after the payload", file.len() - 28 - p.len()));
    }
    let (min, max) = match name {
        "cal_adc.hex" => (crate::dho::adc::PAYLOAD_LEN, crate::dho::adc::PAYLOAD_LEN),
        "cal_lsb.hex" => (128, usize::MAX),
        "cal_afe_zero.hex" | "cal_afe_bandwidth.hex" => (320, usize::MAX),
        "cal_vertical.hex" => (crate::dho::afe::VERTICAL_MIN, usize::MAX),
        _ => (0, usize::MAX),
    };
    if !(min..=max).contains(&p.len()) {
        return Err(format!("{name}: payload of {} bytes", p.len()));
    }
    if name == "cal_vertical.hex" {
        crate::dho::afe::check_vertical(file).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// The calibration set the readers use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected {
    /// the set folder `set-NNNN` the record names
    Set(u32),
    /// no record: the flat files of OOS's directory, as before sets (each file on its own)
    Legacy,
}

/// Where OOS's own calibration files are read from, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub selected: Selected,
    /// the folder of the files: the set's, or OOS's directory itself
    pub dir: String,
    /// why a record was not followed (it cannot be read, or its set is not complete)
    pub note: Option<String>,
}

impl std::fmt::Display for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.selected {
            Selected::Set(_) => write!(f, "calibration set {}", self.dir)?,
            Selected::Legacy => write!(f, "the flat calibration files of {}", self.dir)?,
        }
        self.note.as_ref().map_or(Ok(()), |n| write!(f, " ({n})"))
    }
}

impl Selection {
    /// The warning a reader shows when the record was not followed (`note`): the earlier files are read instead.
    pub fn rejected(&self) -> Option<String> {
        self.note.as_ref().map(|n| format!("calibration selection rejected: {n}; using the earlier files"))
    }
}

/// The folder name of set `n`.
pub fn set_name(n: u32) -> String {
    format!("set-{n:04}")
}

/// The number of a set's folder name; None for any other name.
fn set_number(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("set-")?;
    (!digits.is_empty() && digits.len() <= 9 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|&n| n > 0)
}

/// The set the record in `oos_dir` names when every file of it passes `check`; else the flat files (legacy). A
/// set is only ever named after it was read back complete, so a set that fails here means the card lost data: the
/// note says so.
pub fn selection(oos_dir: &str) -> Selection {
    let oos = oos_dir.trim_end_matches('/');
    let legacy = |note: Option<String>| Selection { selected: Selected::Legacy, dir: oos.to_string(), note };
    let text = match std::fs::read_to_string(format!("{oos}/{RECORD}")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return legacy(None),
        Err(e) => return legacy(Some(format!("{RECORD}: {e}"))),
    };
    let Some(n) = set_number(text.trim_end_matches('\n')) else {
        return legacy(Some(format!("{RECORD}: no set name")));
    };
    let dir = format!("{oos}/{}", set_name(n));
    for name in SET_FILES {
        let ok = std::fs::read(format!("{dir}/{name}")).map_err(|e| format!("{name}: {e}"));
        if let Err(e) = ok.and_then(|b| check(name, &b)) {
            return legacy(Some(format!("{} not complete: {e}", set_name(n))));
        }
    }
    Selection { selected: Selected::Set(n), dir, note: None }
}

/// The folder OOS's own calibration files are read from (`selection`).
pub fn own_dir(oos_dir: &str) -> String {
    selection(oos_dir).dir
}

/// The copy of `name` the readers use, with its folder: OOS's selected copy in `own` (`own_dir`), else `factory`,
/// else `factory/default`, the first that passes `check`. A file of the set in a set folder has no fallback: a set is
/// read whole or not at all (a set removed after `own_dir` resolved it gives None, never a mix).
pub fn current_in(name: &str, own: &str, factory: &str) -> Option<(Vec<u8>, String)> {
    let def = format!("{}/default", factory.trim_end_matches('/'));
    let in_set = SET_FILES.contains(&name)
        && std::path::Path::new(own).file_name().and_then(|n| n.to_str()).and_then(set_number).is_some();
    let dirs: &[&str] = if in_set { &[own] } else { &[own, factory, &def] };
    load_first_with(name, dirs, |b| check(name, &b).ok().map(|_| b))
}

/// `current_in` with OOS's directory `oos_dir`, resolved through its record.
pub fn current(name: &str, oos_dir: &str, factory: &str) -> Option<(Vec<u8>, String)> {
    current_in(name, &own_dir(oos_dir), factory)
}

/// A publication that completed: the set now selected.
#[derive(Debug)]
pub struct Published {
    pub set: u32,
    pub dir: String,
    /// the files with new results
    pub new: Vec<&'static str>,
    /// the files that complete the set, unchanged, with the folder they were copied from
    pub kept: Vec<(&'static str, String)>,
}

impl std::fmt::Display for Published {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "set {} ({} new", self.dir, self.new.join(", "))?;
        for (name, from) in &self.kept {
            write!(f, ", {name} kept from {from}")?;
        }
        write!(f, ")")
    }
}

/// A publication that did not complete, and what the readers use after it.
#[derive(Debug)]
pub struct Failed {
    pub error: String,
    pub selected: Selection,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}; selected: {}", self.error, self.selected)
    }
}

/// Publishes new results as a new complete set in `oos_dir` (self-cal.md 7.3): `new` holds payloads of
/// `SET_FILES`; the other files of the set are the copies the readers use now (`current`, `factory` behind OOS's
/// own). The set is written to a new folder, synced, read back through `check`, and only then named in the record
/// (temporary file, fsync, rename, directory fsync). Until the rename the previous set stays selected; the flat files
/// of `oos_dir` are never written. Sets other than the new and the previous one are removed afterwards.
///
/// `based_on` is the selection the caller read its tables from before it measured (`selection(..).selected`): when
/// another publication changed it meanwhile, nothing is published, so that no result of that one is overwritten.
pub fn publish(
    oos_dir: &str,
    factory: &str,
    new: &[(&str, &[u8])],
    stamp: Stamp,
    based_on: Selected,
) -> Result<Published, Failed> {
    let pause = std::env::var(PAUSE_ENV).ok();
    publish_with(oos_dir, factory, new, stamp, based_on, &mut |step| {
        if pause.as_deref() == Some(step) {
            eprintln!("calibration publish: paused before {step} for 120 s ({PAUSE_ENV}), pid {}", std::process::id());
            std::thread::sleep(std::time::Duration::from_secs(120));
        }
        Ok(())
    })
}

/// `publish`, with `at` called before every step that changes the card (its name); an error of `at` ends the
/// publication there, as a power cut would.
fn publish_with(
    oos_dir: &str,
    factory: &str,
    new: &[(&str, &[u8])],
    stamp: Stamp,
    based_on: Selected,
    at: &mut dyn FnMut(&str) -> std::io::Result<()>,
) -> Result<Published, Failed> {
    let oos = oos_dir.trim_end_matches('/');
    publish_steps(oos, factory, new, stamp, based_on, at).map_err(|error| Failed { error, selected: selection(oos) })
}

fn publish_steps(
    oos: &str,
    factory: &str,
    new: &[(&str, &[u8])],
    stamp: Stamp,
    based_on: Selected,
    at: &mut dyn FnMut(&str) -> std::io::Result<()>,
) -> Result<Published, String> {
    use std::{io::Write, path::Path};
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    check_destination(oos, RECORD).map_err(|e| e.to_string())?;
    if let Some((name, _)) = new.iter().find(|(n, _)| !SET_FILES.contains(n)) {
        return Err(format!("{name} is no file of the calibration set"));
    }
    if new.is_empty() {
        return Err("no new results: nothing published".into());
    }
    // one publication at a time (oos-ui and oos-fpgad may both publish): the lock is held until this function
    // returns, and the kernel drops it with the process
    std::fs::create_dir_all(oos).map_err(|e| io(oos, e))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(Path::new(oos).join(LOCK))
        .map_err(|e| io(LOCK, e))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err("another calibration publication is running".into()),
        Err(std::fs::TryLockError::Error(e)) => return Err(io(LOCK, e)),
    }
    // the complete set in memory first: the new results, and the copies in use now for the rest
    let prior = selection(oos);
    if prior.selected != based_on {
        return Err(format!("another publication changed the selection since the results' tables were read: {prior}"));
    }
    let (mut files, mut fresh, mut kept) = (Vec::new(), Vec::new(), Vec::new());
    for name in SET_FILES {
        let bytes = match new.iter().find(|(n, _)| *n == name) {
            Some((_, payload)) => {
                fresh.push(name);
                build(payload, stamp)
            }
            None => {
                let (b, from) = current_in(name, &prior.dir, factory)
                    .ok_or_else(|| format!("no valid {name} to complete the set"))?;
                kept.push((name, from));
                b
            }
        };
        check(name, &bytes)?;
        files.push((name, bytes));
    }
    let n = next_set(oos)?;
    let dir = Path::new(oos).join(set_name(n));
    at("mkdir").map_err(|e| io("mkdir", e))?;
    std::fs::create_dir(&dir).map_err(|e| io(&set_name(n), e))?;
    for (name, bytes) in &files {
        at(&format!("write-{name}")).map_err(|e| io(name, e))?;
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))
            .and_then(|mut f| f.write_all(bytes).map(|_| f))
            .map_err(|e| io(name, e))?;
        at(&format!("fsync-{name}")).map_err(|e| io(name, e))?;
        f.sync_all().map_err(|e| io(name, e))?;
    }
    // a folder synced by itself (`fsutil::sync_dir` syncs the folder a path is in)
    let sync = |folder: &Path| std::fs::File::open(folder).and_then(|f| f.sync_all());
    at("fsync-set").map_err(|e| io("fsync-set", e))?;
    sync(&dir).map_err(|e| io(&set_name(n), e))?;
    at("fsync-dir").map_err(|e| io("fsync-dir", e))?;
    sync(Path::new(oos)).map_err(|e| io(oos, e))?;
    // read back: what a reader will find, through the readers' own check
    at("read-back").map_err(|e| io("read-back", e))?;
    for (name, bytes) in &files {
        let back = std::fs::read(dir.join(name)).map_err(|e| io(name, e))?;
        if &back != bytes {
            return Err(format!("{}/{name}: read back different", set_name(n)));
        }
        check(name, &back)?;
    }
    // the commit: the record names the new set
    let record = Path::new(oos).join(RECORD);
    let tmp = Path::new(oos).join(format!("{RECORD}.new"));
    at("record-write").map_err(|e| io("record-write", e))?;
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io("record-write", e)),
        _ => {}
    }
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(format!("{}\n", set_name(n)).as_bytes()).map(|_| f))
        .map_err(|e| io("record-write", e))?;
    at("record-fsync").map_err(|e| io("record-fsync", e))?;
    f.sync_all().map_err(|e| io("record-fsync", e))?;
    at("record-rename").map_err(|e| io("record-rename", e))?;
    std::fs::rename(&tmp, &record).map_err(|e| io("record-rename", e))?;
    at("record-dir-fsync").map_err(|e| io("record-dir-fsync", e))?;
    sync(Path::new(oos)).map_err(|e| {
        format!(
            "{} named in the record, but syncing {oos} failed ({e}): after a power cut the set before may be selected",
            set_name(n)
        )
    })?;
    let keep = match prior.selected {
        Selected::Set(p) => p,
        Selected::Legacy => n,
    };
    prune(oos, &[n, keep]);
    Ok(Published { set: n, dir: dir.to_string_lossy().into_owned(), new: fresh, kept })
}

/// The number for a new set: above every set folder (complete or not) and the record.
fn next_set(oos: &str) -> Result<u32, String> {
    let mut top = std::fs::read_to_string(format!("{oos}/{RECORD}"))
        .ok()
        .and_then(|t| set_number(t.trim_end_matches('\n')))
        .unwrap_or(0);
    for entry in std::fs::read_dir(oos).map_err(|e| format!("{oos}: {e}"))? {
        let entry = entry.map_err(|e| format!("{oos}: {e}"))?;
        if let Some(k) = entry.file_name().to_str().and_then(set_number) {
            top = top.max(k);
        }
    }
    top.checked_add(1).ok_or_else(|| "no set number left".into())
}

/// Removes the set folders of `oos` other than `keep` (left over by cut publications, or older than the previous
/// set). Only names of the form `set-NNNN`; a failure is left for the next publication.
fn prune(oos: &str, keep: &[u32]) {
    let Ok(entries) = std::fs::read_dir(oos) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_str().and_then(set_number).is_some_and(|k| !keep.contains(&k))
            && entry.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
#[cfg(oos_board = "dho")]
mod tests {
    use super::*;

    /// The header fields read through `try_bytes_at` as the old `u32_at` did, at every offset of a real-sized container
    /// (cal_adc.hex) and of short ones: the same value, `None` at the same places.
    #[test]
    fn header_reader_matches_the_old_one() {
        let old = |d: &[u8], o: usize| -> Option<u32> { Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?)) };
        for n in [0, 1, 3, 4, 7, 8, 27, 28, 29, 0x738 + 28] {
            let d: Vec<u8> = (0..n).map(|i| (i * 89 + 5) as u8).collect();
            for o in 0..n + 6 {
                let new = crate::try_bytes_at(&d, o).map(u32::from_le_bytes);
                assert_eq!(new, old(&d, o), "at {} of {}", o, n);
                assert_eq!(new.is_some(), o + 4 <= n);
            }
        }
    }

    #[test]
    fn data_partition_mounted() {
        assert!(oos_mounted("rootfs / rootfs rw 0 0\n/dev/mmcblk0p1 /oos ext4 rw,noatime 0 0\n"));
        assert!(!oos_mounted(
            "rootfs / rootfs rw 0 0\n/dev/sda1 /oos/usb vfat rw 0 0\n/dev/mmcblk0p9 /rigol ext4 ro 0 0\n"
        ));
    }

    fn unit_dir() -> String {
        crate::dho::calfile::test_dir(true)
    }

    #[test]
    fn unit_files_parse_and_rebuild_byte_for_byte() {
        let dir = unit_dir();
        let mut n = 0;
        for f in [
            "cal_adc.hex",
            "cal_afe_bandwidth.hex",
            "cal_afe_zero.hex",
            "cal_lsb.hex",
            "cal_vertical.hex",
            "cal_ddr.hex",
            "cal_la.hex",
            "cal_afg.hex",
        ] {
            let Ok(b) = std::fs::read(format!("{}/{}", dir, f)) else { continue };
            let p = parse(&b).unwrap_or_else(|e| panic!("{}: {:?}", f, e));
            assert_eq!(build(p, stamp(&b).unwrap()), b, "{}", f);
            n += 1;
        }
        if n == 0 {
            eprintln!("calfile: no unit files in {}, skipped", dir);
        }
    }

    #[test]
    fn errors_and_save_refuses_rigol() {
        let b = build(&[1, 2, 3, 4], (2026, 11, 3, 21, 5, 9));
        assert_eq!(parse(&b), Ok(&[1u8, 2, 3, 4][..]));
        assert_eq!(stamp(&b), Some((2026, 11, 3, 21, 5, 9)));
        let mut bad = b.clone();
        bad[30] ^= 1;
        assert_eq!(parse(&bad), Err(Error::PayloadCrc));
        bad = b.clone();
        bad[12] ^= 1;
        assert_eq!(parse(&bad), Err(Error::HeaderCrc));
        assert_eq!(parse(&b[..20]), Err(Error::Short));
        assert!(save("/rigol/data", "cal_vertical.hex", &[0], now()).is_err());
        assert!(save("/rigol//data/", "x", &[0], now()).is_err());
        assert!(save("/tmp/../rigol/data", "x", &[0], now()).is_err());
        // atomic save with .bak
        let d = std::env::temp_dir().join(format!("oos-calfile-{}", std::process::id()));
        let ds = d.to_str().unwrap();
        save(ds, "c.hex", &[7; 10], now()).unwrap();
        save(ds, "c.hex", &[8; 10], now()).unwrap();
        assert_eq!(parse(&std::fs::read(d.join("c.hex")).unwrap()), Ok(&[8u8; 10][..]));
        assert_eq!(parse(&std::fs::read(d.join("c.hex.bak")).unwrap()), Ok(&[7u8; 10][..]));
        let (_, from) = load_first("c.hex", &["/nonexistent", ds]).unwrap();
        assert_eq!(from, ds);
        std::fs::remove_dir_all(&d).unwrap();
        let (y, m, day, ..) = now();
        assert!(y >= 2026 && (1..=12).contains(&m) && (1..=31).contains(&day));
    }
}

// they read the made-up set of the DHO800/DHO900 (`madeup::file`)
#[cfg(oos_board = "dho")]
#[cfg(test)]
mod set_tests;

#[cfg(test)]
mod save_failures {
    use super::*;
    use std::{fs, path::PathBuf};

    fn dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("oos-cal-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(p.join(name), b"old").unwrap();
            fs::write(p.join(format!("{name}.bak")), b"previous").unwrap();
        }
        p
    }

    #[test]
    fn overlapping_targets_and_sidecars_are_rejected_before_staging() {
        // a.restore also overlaps a's rollback sidecar through its own .new file.
        for suffix in ["", ".new", ".bak", ".bak.new", ".restore.new", ".restore"] {
            for reverse in [false, true] {
                let p = dir("overlap");
                let other = format!("a{suffix}");
                let mut names = ["a", other.as_str()];
                if reverse {
                    names.reverse();
                }
                for name in names {
                    for sidecar in ["", ".new", ".bak", ".bak.new", ".restore.new"] {
                        let name = format!("{name}{sidecar}");
                        fs::write(p.join(&name), name.as_bytes()).unwrap();
                    }
                }
                let before: Vec<_> = fs::read_dir(&p)
                    .unwrap()
                    .map(|entry| {
                        let path = entry.unwrap().path();
                        let bytes = fs::read(&path).unwrap();
                        (path, bytes)
                    })
                    .collect();
                let files: Vec<_> = names.into_iter().map(|name| (name, b"new".as_slice())).collect();
                assert!(save_all(p.to_str().unwrap(), &files, now()).is_err(), "{names:?}");
                assert_eq!(fs::read_dir(&p).unwrap().count(), before.len());
                for (path, bytes) in before {
                    assert_eq!(fs::read(path).unwrap(), bytes);
                }
                fs::remove_dir_all(p).unwrap();
            }
        }
    }

    #[test]
    fn every_file_is_staged_before_publication() {
        let p = dir("staging");
        fs::create_dir(p.join("b.new")).unwrap();
        assert!(save_all(p.to_str().unwrap(), &[("a", b"new"), ("b", b"new")], now()).is_err());
        assert_eq!(fs::read(p.join("a")).unwrap(), b"old");
        assert_eq!(fs::read(p.join("a.bak")).unwrap(), b"previous");
        assert!(!p.join("a.new").exists());
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn failed_later_publication_restores_every_published_file() {
        let p = dir("rollback");
        let files: Vec<(&str, &[u8])> = vec![("a", b"new"), ("b", b"new"), ("c", b"new")];
        let result = save_all_with(p.to_str().unwrap(), &files, now(), |from, to| {
            if to == p.join("c") {
                Err(std::io::Error::other("injected failure"))
            } else {
                fs::rename(from, to)
            }
        });
        assert!(result.is_err());
        for name in ["a", "b", "c"] {
            assert_eq!(fs::read(p.join(name)).unwrap(), b"old");
        }
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn failed_rollback_does_not_skip_other_restores() {
        let p = dir("rollback-errors");
        fs::create_dir(p.join("b.restore.new")).unwrap();
        let result =
            save_all_with(p.to_str().unwrap(), &[("a", b"new"), ("b", b"new"), ("c", b"new")], now(), |from, to| {
                if to == p.join("c") {
                    Err(std::io::Error::other("publish"))
                } else {
                    fs::rename(from, to)
                }
            });
        assert!(result.unwrap_err().to_string().contains("rollback"));
        assert_eq!(fs::read(p.join("a")).unwrap(), b"old");
        assert_eq!(fs::read(p.join("b.bak")).unwrap(), b"old");
        fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn stale_backup_staging_is_removed_and_backup_failure_keeps_previous_backup() {
        let p = dir("backup");
        fs::write(p.join("a.bak.new"), b"stale").unwrap();
        save_all(p.to_str().unwrap(), &[("a", b"new")], now()).unwrap();
        assert_eq!(fs::read(p.join("a.bak")).unwrap(), b"old");
        fs::create_dir(p.join("b.bak.new")).unwrap();
        assert!(save_all(p.to_str().unwrap(), &[("b", b"new")], now()).is_err());
        assert_eq!(fs::read(p.join("b")).unwrap(), b"old");
        assert_eq!(fs::read(p.join("b.bak")).unwrap(), b"previous");
        fs::remove_dir_all(p).unwrap();
    }
}
