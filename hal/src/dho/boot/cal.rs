// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Calibration files the cold boot reads (never writes): `cal_adc.hex` (ADC parameters of mode 0) and `cal_ddr.hex`
//! (DDR skip taps). `cal_adc.hex` is OOS's own copy first, as its selection record in /oos/cal resolves it
//! (`calfile::selection`, self-cal.md 7.3): the selected set's file only, with no fallback; without a selected set, the
//! flat file in /oos/cal, then `<dir>/<name>`, then `<dir>/default/<name>`. `cal_ddr.hex` (OOS never makes one):
//! `<dir>/<name>`, then `<dir>/default/<name>` (cold-boot.md 1.3.1). Container: 20-byte header, u32 payload length,
//! u32 crc32 (zlib/IEEE) of the payload, payload.
//! Only `std::fs::read` is used here: nothing under /rigol/data is ever created or modified.

use crate::dho::adc::CalAdc;

pub use crate::crc32;

/// Payload of a cal container if the length and the crc32 are right.
pub fn payload(d: &[u8]) -> Option<&[u8]> {
    let p = crate::dho::adc::container(d)?;
    let crc = u32::from_le_bytes(d.get(24..28)?.try_into().ok()?);
    (crc32(p) == crc).then_some(p)
}

/// `cal_ddr.hex`: 48-byte payload (cold-boot.md 3.2) [N].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DdrCal {
    /// wrlvl_coarse, wrlvl_cpt, mpr_cpt, prbs_final_dqs, dq_idelay, (always 0): the values for 0x1470, 0x1474, 0x147c,
    /// 0x1484, 0x148c, 0x1494
    pub taps: [u32; 6],
}

impl DdrCal {
    pub fn from_file_bytes(d: &[u8]) -> Option<DdrCal> {
        let p = payload(d)?;
        if p.len() != 48 {
            return None;
        }
        // u32 (+4 pad), four u64 (only the low word matters for the 12-bit fields), u32 (+4 pad)
        let (rows, _) = p.as_chunks::<8>();
        let mut taps = [0u32; 6];
        for (t, r) in taps.iter_mut().zip(rows) {
            *t = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
        }
        Some(DdrCal { taps })
    }
}

/// The calibration data of the cold boot, with what the loader said.
#[derive(Default)]
pub struct CalFiles {
    pub adc: Option<CalAdc>,
    pub ddr: Option<DdrCal>,
    /// one line per file (path used, or why it was skipped)
    pub notes: Vec<String>,
}

fn read_first(dir: &str, name: &str, parse: impl Fn(&[u8]) -> bool, notes: &mut Vec<String>) -> Option<Vec<u8>> {
    let dir = dir.trim_end_matches('/');
    for path in [format!("{}/{}", dir, name), format!("{}/default/{}", dir, name)] {
        match std::fs::read(&path) {
            Ok(d) if parse(&d) => {
                notes.push(format!("{}: {} bytes, crc ok", path, d.len()));
                return Some(d);
            }
            Ok(d) => notes.push(format!("{}: {} bytes, bad container or crc, ignored", path, d.len())),
            Err(_) => {}
        }
    }
    notes.push(format!("{}: not found in {} or {}/default", name, dir, dir));
    None
}

impl CalFiles {
    /// Reads `cal_adc.hex` (OOS's own self-cal result first, as `adc::CalAdc::load` does: from a selected set only,
    /// else its flat file, `dir`, `dir/default`) and `cal_ddr.hex` (OOS never makes one) from `dir` (on the unit
    /// `/rigol/data`), read only.
    pub fn load(dir: &str) -> CalFiles {
        Self::load_with(&crate::dho::calfile::selection(crate::dho::calfile::OOS_CAL_DIR), dir)
    }

    /// `load` with OOS's selection `sel` already resolved.
    fn load_with(sel: &crate::dho::calfile::Selection, dir: &str) -> CalFiles {
        use crate::dho::calfile::{current_in, Selected};
        let mut notes = Vec::new();
        let adc = match current_in("cal_adc.hex", &sel.dir, dir) {
            Some((d, from)) => {
                notes.push(format!("{}/cal_adc.hex: {} bytes, crc ok", from.trim_end_matches('/'), d.len()));
                CalAdc::from_file_bytes(&d)
            }
            None => {
                notes.push(match sel.selected {
                    Selected::Set(_) => format!("cal_adc.hex: no valid copy in {} (a set is read whole)", sel.dir),
                    Selected::Legacy => format!("cal_adc.hex: no valid copy in {}, {dir} or {dir}/default", sel.dir),
                });
                None
            }
        };
        let ddr = read_first(dir, "cal_ddr.hex", |d| DdrCal::from_file_bytes(d).is_some(), &mut notes)
            .and_then(|d| DdrCal::from_file_bytes(&d));
        CalFiles { adc, ddr, notes }
    }
}

#[cfg(test)]
#[cfg(oos_board = "dho")]
mod tests {
    use super::*;

    /// A container as found on the unit (header words of the unit's cal_ddr.hex).
    pub fn container(p: &[u8]) -> Vec<u8> {
        let mut d = Vec::new();
        for w in [0xad2b_9fefu32, 0x14, 0, 0x1209_0c2e, 0x0007_dd01, p.len() as u32, crc32(p)] {
            d.extend(w.to_le_bytes());
        }
        d.extend(p);
        d
    }

    #[test]
    fn crc_and_ddr_payload() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let mut p = vec![0u8; 48];
        for (k, v) in [0x12u32, 0x4d6, 0x8a2, 0x924, 0x1ef, 0].iter().enumerate() {
            p[8 * k..8 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        let d = container(&p);
        assert_eq!(DdrCal::from_file_bytes(&d).unwrap().taps, [0x12, 0x4d6, 0x8a2, 0x924, 0x1ef, 0]);
        let mut bad = d.clone();
        bad[30] ^= 1;
        assert!(DdrCal::from_file_bytes(&bad).is_none());
        assert!(DdrCal::from_file_bytes(&d[..60]).is_none());
    }

    /// The unit's files (device data, not in the tree); skipped when missing.
    #[test]
    fn unit_files() {
        let dir = crate::dho::calfile::test_dir(false);
        let c = CalFiles::load(&dir);
        if let Some(d) = c.ddr {
            assert_eq!(d.taps, [0x12, 0x4d6, 0x8a2, 0x924, 0x1ef, 0]); // = oos-hw ddr-cal, cold-boot.md 3.2
        } else {
            eprintln!("cal_ddr.hex not found, skipped");
        }
        let none = CalFiles::load("/nonexistent-oos-dir");
        assert!(none.adc.is_none() && none.ddr.is_none() && none.notes.len() == 2);
    }

    /// A selected set whose cal_adc.hex is broken gives no ADC table: the factory's is not taken in its place
    /// (self-cal.md 7.3); without a record the stock order holds.
    #[test]
    fn a_selected_set_is_read_whole() {
        use crate::dho::calfile::{build, selection, RECORD};
        let root = std::env::temp_dir().join(format!("oos-bootcal-set-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (oos, factory) = (root.join("oos"), root.join("factory"));
        std::fs::create_dir_all(oos.join("set-0001")).unwrap();
        std::fs::create_dir_all(factory.join("default")).unwrap();
        for (name, p) in crate::dho::madeup::payloads([0, 1, 2, 3]) {
            let file = build(&p, crate::dho::madeup::STAMP);
            std::fs::write(factory.join(name), &file).unwrap();
            std::fs::write(oos.join("set-0001").join(name), file).unwrap();
        }
        let (oos, factory) = (oos.to_str().unwrap(), factory.to_str().unwrap());
        let legacy = CalFiles::load_with(&selection(oos), factory);
        assert!(legacy.adc.is_some() && legacy.notes[0].starts_with(&format!("{factory}/cal_adc.hex")));
        std::fs::write(format!("{oos}/{RECORD}"), "set-0001\n").unwrap();
        let sel = selection(oos);
        let set = CalFiles::load_with(&sel, factory);
        assert!(set.adc.is_some() && set.notes[0].starts_with(&format!("{oos}/set-0001/cal_adc.hex")));
        // the file breaks after the record was resolved (as when the set is pruned under a reader)
        let adc = format!("{oos}/set-0001/cal_adc.hex");
        let mut broken = std::fs::read(&adc).unwrap();
        *broken.last_mut().unwrap() ^= 1;
        std::fs::write(&adc, broken).unwrap();
        let set = CalFiles::load_with(&sel, factory);
        assert!(set.adc.is_none() && set.notes[0].contains("a set is read whole"), "{:?}", set.notes);
        std::fs::remove_file(&adc).unwrap();
        assert!(CalFiles::load_with(&sel, factory).adc.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
