// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own start's input and comparator selection: given on the command line, or that of the saved setup.
//!
//! The screen derives a saved setup's selection (only oos-ui parses a setup) and publishes it in a record next to it,
//! `PATH`: the selection, or `none` when the setup has no selection the own start takes, and the SHA-256 of the setup's
//! bytes it was derived from. A reader takes the record only when that digest is the one of the setup as the reader
//! finds it, so a record that a failed write, a crash between the two files or another writer left behind is refused,
//! never used for another setup. Without a saved setup the start takes `FALLBACK`. The writers (`publish`) replace the
//! setup and the record under one lock, the record always from the setup as it is on disk afterwards.

use super::first_frame::{AcquisitionShape, AnalogChannel};
use std::path::{Path, PathBuf};

/// The selection record of the saved setup, in RAM.
pub const PATH: &str = "/tmp/oos-mho-selection";
pub const SAVED_SETUP: &str = "/tmp/oos-ui.setup";
/// rcS removes this guard only after checking the card and completing the restore.
pub fn restore_failed(setup: &Path) -> bool {
    setup.with_file_name("oos-ui.setup.failed").try_exists().unwrap_or(true)
}
pub const FALLBACK: AcquisitionShape = AcquisitionShape::Single(AnalogChannel::Ch1);
/// The record's name next to the setup, and the writers' lock beside it.
const RECORD: &str = "oos-mho-selection";
const LOCK: &str = "oos-mho-selection.lock";
const NOT_READY: &str =
    "the saved setup's selection is not ready; use --channel LIST or start after the screen restores it";

pub fn channel(digit: &str) -> Result<AnalogChannel, String> {
    match digit.as_bytes() {
        [ch @ b'1'..=b'4'] => AnalogChannel::from_index((ch - b'1') as usize),
        _ => Err("expected one channel from 1 to 4".into()),
    }
}

pub fn explicit(list: &str, trigger: Option<AnalogChannel>) -> Result<AcquisitionShape, String> {
    let mut mask = 0u32;
    for item in list.split(',') {
        let bit = channel(item)?.mask();
        if bit <= mask {
            return Err("--channel requires unique channels in ascending order".into());
        }
        mask |= bit;
    }
    let source = trigger.unwrap_or(AnalogChannel::from_index(mask.trailing_zeros() as usize)?);
    AcquisitionShape::from_mask(mask, source).map_err(Into::into)
}

/// `shape` when every input it acquires is one of the unit's `channels` (a 2-channel model has CH1 and CH2), else
/// why not; the source is one of the inputs.
pub fn fitted(shape: AcquisitionShape, channels: usize) -> Result<AcquisitionShape, String> {
    match shape.active().map(|(_, c)| c).find(|c| c.index() >= channels) {
        Some(c) => Err(format!("CH{} is not an input of this model ({} channels)", c.index() + 1, channels)),
        None => Ok(shape),
    }
}

/// `fitted` to the unit's model (`crate::model::platform`).
pub fn on_unit(shape: AcquisitionShape) -> Result<AcquisitionShape, String> {
    fitted(shape, crate::model::platform().caps.channels)
}

pub fn text(shape: AcquisitionShape) -> String {
    let channels = shape.active().map(|(_, c)| (c.index() + 1).to_string()).collect::<Vec<_>>().join(",");
    format!("{channels} {}\n", shape.trigger().index() + 1)
}

/// The record of `setup` (its bytes) with the selection derived from it.
fn record(selection: Option<AcquisitionShape>, setup: &[u8]) -> String {
    let selection = selection.map_or_else(|| "none".into(), |s| text(s).trim_end().to_string());
    format!("{selection} sha256:{}\n", digest(setup))
}

fn digest(setup: &[u8]) -> String {
    crate::update::hash::hex(&crate::update::hash::sha256(setup))
}

/// A record's selection (None: the setup has none the start takes) and the digest of the setup it is of.
fn parse_record(text: &str) -> Result<(Option<AcquisitionShape>, &str), String> {
    let line = text.strip_suffix('\n').filter(|l| !l.contains('\n')).ok_or("not one line")?;
    let (selection, digest) = line.rsplit_once(" sha256:").ok_or("no digest of the setup")?;
    if digest.len() != 64 || !digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err("no digest of the setup".into());
    }
    if selection == "none" {
        return Ok((None, digest));
    }
    let (list, source) = selection.split_once(' ').ok_or("no analog input list and source")?;
    Ok((Some(explicit(list, Some(channel(source)?))?), digest))
}

/// Where the record of the setup at `setup` is.
pub fn record_path(setup: &Path) -> PathBuf {
    setup.with_file_name(RECORD)
}

/// The saved setup's selection for the unit (`read_at` of `SAVED_SETUP`, `on_unit`).
pub fn read() -> Result<AcquisitionShape, String> {
    read_at(Path::new(SAVED_SETUP)).and_then(on_unit)
}

/// The selection of the setup at `setup`: `FALLBACK` when there is no setup, else its record's selection when the
/// record is of exactly these bytes. A setup or record that cannot be read, a malformed record, one of other bytes
/// (stale) or none at all (not published yet), and a setup without a selection the start takes are refused.
pub fn read_at(setup: &Path) -> Result<AcquisitionShape, String> {
    if restore_failed(setup) {
        return Err("startup setup restore failed; check the data partition".into());
    }
    let bytes = match std::fs::read(setup) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FALLBACK),
        Err(e) => return Err(format!("the saved setup could not be read: {e}")),
    };
    let text = match std::fs::read_to_string(record_path(setup)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NOT_READY.into()),
        Err(e) => return Err(format!("the saved input selection could not be read: {e}")),
    };
    let (selection, of) = parse_record(&text).map_err(|e| format!("the saved input selection is malformed: {e}"))?;
    if of != digest(&bytes) {
        return Err(NOT_READY.into());
    }
    selection.ok_or_else(|| "the saved setup has no supported analog selection; use --channel LIST".into())
}

/// Runs `change` (a write of the setup at `setup`, or nothing) and then publishes the record of the setup as it is on
/// disk, whether `change` succeeded or not, with `derive` giving its selection; both under the writers' lock, so the
/// last record written is of the last setup written. Without a setup the record is removed. Err: `change`'s error,
/// else the record's.
pub fn publish(
    setup: &Path,
    change: impl FnOnce() -> std::io::Result<()>,
    derive: impl FnOnce(&[u8]) -> Option<AcquisitionShape>,
) -> std::io::Result<()> {
    let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(setup.with_file_name(LOCK))?;
    lock.lock()?;
    let changed = change();
    let path = record_path(setup);
    let published = match std::fs::read(setup) {
        Ok(bytes) => {
            let text = record(derive(&bytes), &bytes);
            crate::fsutil::write_atomic(&path, text.as_bytes(), &Default::default())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Err(e) => {
            // A reader cannot take the record without reading the setup either.
            let _ = std::fs::remove_file(&path);
            Err(e)
        }
    };
    changed.and(published)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oos-start-inputs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The selection a test derives: CH`n` alone for a setup `n`, none for anything else.
    fn derive(b: &[u8]) -> Option<AcquisitionShape> {
        let n = std::str::from_utf8(b).ok()?.trim().parse::<usize>().ok()?;
        Some(AcquisitionShape::Single(AnalogChannel::from_index(n.checked_sub(1)?).ok()?))
    }

    fn save(setup: &Path, text: &str) -> std::io::Result<()> {
        publish(setup, || std::fs::write(setup, text), derive)
    }

    #[test]
    fn a_failed_restore_never_uses_the_first_boot_default_or_a_stale_setup() {
        let d = dir("restore");
        let path = d.join("oos-ui.setup");
        let guard = d.join("oos-ui.setup.failed");
        std::fs::write(&guard, "").unwrap();
        assert!(read_at(&path).is_err());
        save(&path, "2").unwrap();
        assert!(read_at(&path).is_err());
        std::fs::remove_file(guard).unwrap();
        assert_eq!(read_at(&path).map(text), Ok("2 2\n".into()));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_saved_selection_preserves_every_active_comparator() {
        let setup = b"setup";
        for mask in 1..16 {
            for source in 0..4 {
                let ch = AnalogChannel::from_index(source).unwrap();
                if mask & ch.mask() == 0 {
                    assert!(AcquisitionShape::from_mask(mask, ch).is_err());
                } else {
                    let shape = AcquisitionShape::from_mask(mask, ch).unwrap();
                    let text = record(Some(shape), setup);
                    assert_eq!(parse_record(&text), Ok((Some(shape), digest(setup).as_str())));
                }
            }
        }
        let d = digest(setup);
        for bad in ["", "2,3 4", "1,4,4 1", "1 1\n4 4", "1 1 sha256:00", "0 1", "1 5", "1,2 9", "1 bad"] {
            assert!(parse_record(&format!("{bad} sha256:{d}\n")).is_err(), "{bad}");
        }
        for without_digest in ["1 1", "none", "1,3,4 4"] {
            assert!(parse_record(&format!("{without_digest}\n")).is_err(), "{without_digest}");
        }
        assert_eq!(parse_record(&format!("none sha256:{d}\n")), Ok((None, d.as_str())));
        assert!(parse_record(&format!("1 1 sha256:{}\n", d.to_uppercase())).is_err());
        assert!(parse_record(&format!("1 1 sha256:{d}")).is_err(), "a whole line");
        assert_eq!(FALLBACK.mask(), 1);
        assert_eq!(record_path(Path::new(SAVED_SETUP)), Path::new(PATH));
    }

    #[test]
    fn only_the_inputs_of_the_model_are_fitted() {
        for mask in 1u32..16 {
            for source in (0..4).filter(|i| mask & (1 << i) != 0) {
                let shape = AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).unwrap()).unwrap();
                assert_eq!(fitted(shape, 4), Ok(shape));
                assert_eq!(fitted(shape, 2).is_ok(), mask < 4, "{mask:#x}");
            }
        }
        let e = fitted(explicit("1,3", None).unwrap(), 2).unwrap_err();
        assert_eq!(e, "CH3 is not an input of this model (2 channels)");
    }

    // Break it catches: a record taken for another setup (a stale one after a promotion, a crash between the files or
    // a failed write), a missing record taken as no setup, a setup without a selection taken as the fallback.
    #[test]
    fn a_record_is_taken_only_for_the_setup_it_was_derived_from() {
        let d = dir("read");
        let setup = d.join("oos-ui.setup");
        assert_eq!(read_at(&setup), Ok(FALLBACK), "no setup");
        std::fs::write(record_path(&setup), record(derive(b"3"), b"3")).unwrap();
        assert_eq!(read_at(&setup), Ok(FALLBACK), "a record without its setup does not matter");
        std::fs::remove_file(record_path(&setup)).unwrap();
        std::fs::write(&setup, "2").unwrap();
        assert_eq!(read_at(&setup).unwrap_err(), NOT_READY, "not published yet");
        save(&setup, "2").unwrap();
        assert_eq!(read_at(&setup), Ok(AcquisitionShape::Single(AnalogChannel::Ch2)));
        std::fs::write(&setup, "3").unwrap();
        assert_eq!(read_at(&setup).unwrap_err(), NOT_READY, "the setup replaced behind the record");
        std::fs::write(&setup, "x").unwrap();
        publish(&setup, || Ok(()), derive).unwrap();
        assert!(read_at(&setup).unwrap_err().contains("no supported analog selection"));
        std::fs::write(record_path(&setup), "1 1\n").unwrap();
        assert!(read_at(&setup).unwrap_err().contains("malformed"), "the format without a digest");
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Break it catches: a failed write leaving the record of the setup before it (or of the one it did not write),
    // a record left after the setup is gone, the writers' lock not taken.
    #[test]
    fn a_record_follows_the_setup_on_disk_after_every_write() {
        let d = dir("publish");
        let setup = d.join("oos-ui.setup");
        save(&setup, "1").unwrap();
        let failed = publish(&setup, || Err(std::io::Error::other("card full")), derive);
        assert_eq!(failed.unwrap_err().to_string(), "card full");
        assert_eq!(read_at(&setup), Ok(AcquisitionShape::Single(AnalogChannel::Ch1)), "the setup that stays");
        let written_then_failed = publish(
            &setup,
            || {
                std::fs::write(&setup, "4")?;
                Err(std::io::Error::other("directory sync"))
            },
            derive,
        );
        assert!(written_then_failed.is_err());
        assert_eq!(read_at(&setup), Ok(AcquisitionShape::Single(AnalogChannel::Ch4)), "the setup that is there");
        std::fs::remove_file(&setup).unwrap();
        publish(&setup, || Ok(()), derive).unwrap();
        assert!(!record_path(&setup).exists());
        // the lock is held for the whole change: another writer cannot take it meanwhile
        save(&setup, "2").unwrap();
        let (entered, inside) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let first = {
            let setup = setup.clone();
            std::thread::spawn(move || {
                let change = || {
                    entered.send(()).unwrap();
                    gate.recv().unwrap();
                    std::fs::write(&setup, "3")
                };
                publish(&setup, change, derive)
            })
        };
        inside.recv().unwrap();
        let other = std::fs::File::open(d.join(LOCK)).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        release.send(()).unwrap();
        first.join().unwrap().unwrap();
        assert_eq!(read_at(&setup), Ok(AcquisitionShape::Single(AnalogChannel::Ch3)));
        other.try_lock().unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }
}
