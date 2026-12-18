// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-fpgad calfiles`: the unit's calibration files read and checked (hal/src/mho/calfiles.rs), read only. Per file
//! its size, whether its CRCs and lengths pass and its record counts; then the record of `cal_vertical.hex` that CH4
//! at 1 MOhm, 50 mV/div and full bandwidth selects (bank, channel, index). The values of a unit's records are printed
//! only with `--values`: they are the unit's calibration and stay on it.

use oos_hal::mho::calfiles as c;
use oos_hal::mho::identity;
use std::io::Write;

/// The setting whose record is shown: CH4 alone at 1 MOhm, 50 mV/div, full bandwidth (the first target of the
/// acquisition, docs/protocols/mho-calibration.md).
const CHANNEL: usize = 3;
const SCALE_NV: i64 = 50_000_000;

pub(super) fn run(args: &[String]) -> i32 {
    let dirs: Vec<String> = match super::opt(args, "--dir") {
        Some(d) => vec![d.to_string()],
        None => vec![c::DATA_DIR.into(), c::DEFAULT_DIR.into()],
    };
    let p = oos_hal::model::platform();
    let model = match super::opt(args, "--model") {
        Some(m) => match identity::profile(m).filter(|p| p.standing == identity::Standing::Known) {
            Some(p) => (p.name.to_string(), p.rated_mhz, "given"),
            None => {
                eprintln!("oos-fpgad calfiles: --model takes one of {}", identity::known_names());
                return 2;
            }
        },
        None => (p.caps.name.clone(), p.caps.rated_bw_mhz, source(&p.source)),
    };
    let record = record_refusal(&model.0, p.caps.channels);
    let model = (model.0, model.1, model.2, record);
    let dirs: Vec<&str> = dirs.iter().map(|d| d.as_str()).collect();
    let ok = report(&dirs, &model, args.iter().any(|a| a == "--values"), &mut std::io::stdout());
    if ok {
        0
    } else {
        1
    }
}

/// Why no CH4 record is selected for `model` with `channels` inputs: an unconfirmed model label or a name that is
/// no model (the family's) is reported apart, and a unit without CH4 has no CH4 record. None: the record is selected.
fn record_refusal(model: &str, channels: usize) -> Option<&'static str> {
    match identity::profile(model).map(|p| p.standing) {
        None => Some("not a model (the family's name): file checks only, no record selected"),
        Some(identity::Standing::Label) => Some("an unconfirmed model label: file checks only, no record selected"),
        Some(identity::Standing::Known) if channels <= CHANNEL => Some("no CH4 on this unit: no record selected"),
        Some(identity::Standing::Known) => None,
    }
}

fn source(s: &oos_hal::model::Source) -> &'static str {
    match s {
        oos_hal::model::Source::Vendor => "vendor.bin",
        oos_hal::model::Source::Forced => "forced",
        oos_hal::model::Source::Assumed => "assumed: no readable vendor.bin",
    }
}

/// Reports every file of `c::FILES` in each of `dirs` (a file absent from a directory other than the first is left
/// out: the stock defaults hold only some; the other directories are advisory and do not count), then the CH4 record.
/// True when every required file of the first directory is there and passes, an optional one there is absent or
/// passes (a file that is there but cannot be read fails, optional or not), and the record's key is the grid's.
fn report(
    dirs: &[&str],
    model: &(String, u32, &str, Option<&str>),
    values: bool,
    out: &mut impl Write,
) -> bool {
    let _ = writeln!(
        out,
        "calfiles: the calibration files in {}, read only (nothing is written){}",
        dirs.join(" and "),
        if values { "" } else { "; no values without --values" }
    );
    let (mut good, mut bad) = (0, 0);
    let mut first: Vec<Option<Vec<u8>>> = Vec::new();
    for (i, d) in dirs.iter().enumerate() {
        for f in &c::FILES {
            let path = format!("{}/{}", d, f.name);
            let bytes = std::fs::read(&path);
            let absent = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
            let line = match &bytes {
                Err(e) if i > 0 && absent(e) => None,
                Err(e) if i > 0 => Some(format!("{}: unreadable ({}; advisory: the defaults do not count)", path, e.kind())),
                Err(e) if !f.required && absent(e) => Some(format!("{}: absent (optional: no unit seen has it)", path)),
                Err(e) => {
                    bad += 1;
                    Some(format!("{}: {} ({})", path, if absent(e) { "MISSING" } else { "UNREADABLE" }, e.kind()))
                }
                Ok(b) => Some(match c::check(f, b) {
                    Ok(k) => {
                        good += (i == 0 && f.required) as usize;
                        let mut what: Vec<String> = f.records.iter().map(|r| format!("{} {}", r.0, r.2)).collect();
                        if f.spare() > 0 {
                            what.push(format!("{} bytes without a known use", f.spare()));
                        }
                        if k.trailing > 0 {
                            what.push(format!("{} bytes after the payload (accepted)", k.trailing));
                        }
                        format!("{}: {} bytes, CRC ok, {}", path, b.len(), what.join(", "))
                    }
                    Err(e) => {
                        bad += (i == 0) as usize;
                        let note = if i > 0 { " (advisory: the defaults do not count)" } else { "" };
                        format!("{}: {} bytes, FAILED: {}{}", path, b.len(), e, note)
                    }
                }),
            };
            if let Some(l) = line {
                let _ = writeln!(out, "{}", l);
            }
            if i == 0 {
                first.push(bytes.ok().filter(|b| c::check(f, b).is_ok()));
            }
        }
    }
    let required = c::FILES.iter().filter(|f| f.required).count();
    let _ = writeln!(
        out,
        "calfiles: {} of {} required files in {} pass; {} failed or missing",
        good, required, dirs[0], bad
    );
    if let Some(why) = model.3 {
        let _ = writeln!(out, "calfiles: model {} ({}): {}", model.0, model.2, why);
        return bad == 0;
    }
    let Some(sel) = c::model_selector(model.1) else {
        let _ = writeln!(out, "calfiles: model {} ({}): no bandwidth selector known", model.0, model.2);
        return false;
    };
    let _ = writeln!(out, "calfiles: model {} ({}), full-bandwidth selector {}", model.0, model.2, sel);
    let s = c::select(sel, false, CHANNEL, SCALE_NV).expect("CH4 at 50 mV/div is in the table");
    let _ = write!(
        out,
        "calfiles: CH4, 1 MOhm, 50 mV/div, full bandwidth: selector {}, bank {}, channel {}, record {} (grid key {} nV/div)",
        s.selector, s.bank, s.channel, s.slot, s.key_nv
    );
    let vertical = first[0].as_deref().and_then(|b| c::record(&b[c::PREFIX..], &s));
    match vertical {
        Some(r) => {
            let _ = writeln!(out, "; the record's key {} the grid's", if r.key == s.key_nv { "is" } else { "is NOT" });
            if values {
                let _ = writeln!(
                    out,
                    "calfiles: record: input gain {}, VGA {}, ATT {}, SGA {}, SGAR {}, MUX {}, MUXR {}, digital gain {}, \
                     offset-DAC zero {}",
                    r.g[0], r.g[1], r.g[2], r.g[3], r.g[4], r.g[5], r.g[6], r.gain, r.zero
                );
                let lsb = first[1].as_deref().and_then(|b| c::lsb(&b[c::PREFIX..], false, CHANNEL, r.g[0] as usize));
                let _ = writeln!(
                    out,
                    "calfiles: cal_lsb.hex for that input gain: {}",
                    lsb.map_or("-".into(), |v| format!("{} V per count", v))
                );
            }
            bad == 0 && r.key == s.key_nv
        }
        None => {
            let _ = writeln!(out, "; no checked cal_vertical.hex in {} to read it from", dirs[0]);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> String {
        let d = std::env::temp_dir().join(format!("oos-calfiles-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    }

    /// Synthetic files of the right sizes (a counter, nothing of a unit's), and the CH4 record with the grid's key and
    /// marker values that must not appear without --values.
    fn fill(d: &str) {
        for f in &c::FILES {
            let mut p: Vec<u8> = (0..f.payload).map(|i| (i % 13) as u8).collect();
            if f.name == "cal_vertical.hex" {
                let s = c::select(17, false, CHANNEL, SCALE_NV).unwrap();
                let o = c::vertical_offset(s.bank, s.channel, s.slot).unwrap();
                p[o..o + 8].copy_from_slice(&SCALE_NV.to_le_bytes());
                p[o + 0x30..o + 0x34].copy_from_slice(&31337i32.to_le_bytes());
            }
            std::fs::write(format!("{}/{}", d, f.name), oos_hal::dho::calfile::build(&p, (2026, 12, 6, 0, 0, 0)))
                .unwrap();
        }
    }

    fn run_report(dirs: &[&str], values: bool) -> (bool, String) {
        let mut out = Vec::new();
        let ok = report(dirs, &("MHO984".into(), 800, "given", None), values, &mut out);
        (ok, String::from_utf8(out).unwrap())
    }

    // Break it catches: a CH4 record reported for a label, the family's name or a unit without CH4, as if it were a
    // known model's.
    #[test]
    fn labels_and_non_models_are_reported_apart() {
        assert_eq!(record_refusal("MHO984", 4), None);
        assert!(record_refusal("MHO982", 2).unwrap().contains("unconfirmed model label"));
        assert!(record_refusal("MHO994", 4).unwrap().contains("unconfirmed model label"));
        assert!(record_refusal("MHO900", 4).unwrap().contains("not a model"));
        assert!(record_refusal("MHO984", 2).unwrap().contains("no CH4 on this unit"));
        let d = dir("label");
        fill(&d);
        let mut out = Vec::new();
        let why = record_refusal("MHO982", 2);
        assert!(report(&[&d], &("MHO982".into(), 800, "vendor.bin", why), false, &mut out));
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("MHO982 (vendor.bin): an unconfirmed model label") && !text.contains("CH4, 1 MOhm"),
            "{text}"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Break it catches: a unit's value printed without --values, a bad file counted as good, a missing file not
    // reported, the record not checked against the grid.
    #[test]
    fn the_report_names_each_file_and_the_record_without_values() {
        let d = dir("good");
        fill(&d);
        let (ok, text) = run_report(&[&d], false);
        assert!(ok, "{}", text);
        assert!(text.contains("6 of 6 required files") && text.contains("0 failed"), "{}", text);
        assert!(text.contains("bank 3, channel 3, record 430") && text.contains("key is the grid's"), "{}", text);
        assert!(!text.contains("31337"), "no values without --values: {}", text);
        let (_, text) = run_report(&[&d], true);
        assert!(text.contains("offset-DAC zero 31337"), "{}", text);

        let mut b = std::fs::read(format!("{}/cal_adc.hex", d)).unwrap();
        b[40] ^= 1;
        std::fs::write(format!("{}/cal_adc.hex", d), b).unwrap();
        std::fs::remove_file(format!("{}/AdcStray2.hex", d)).unwrap();
        std::fs::remove_file(format!("{}/cal_la.hex", d)).unwrap();
        let (ok, text) = run_report(&[&d], false);
        assert!(!ok);
        assert!(text.contains("cal_adc.hex: 1964 bytes, FAILED: payload CRC bad"), "{}", text);
        assert!(text.contains("AdcStray2.hex: absent (optional"), "{}", text);
        assert!(text.contains("cal_la.hex: MISSING"), "{}", text);
        assert!(text.contains("4 of 6 required files") && text.contains("2 failed or missing"), "{}", text);
        // an optional file missing is no failure
        let d2 = dir("optional");
        fill(&d2);
        std::fs::remove_file(format!("{}/cal_ddr.hex", d2)).unwrap();
        assert!(run_report(&[&d2], false).0);
        // an optional file that is there but cannot be read (a folder in its place) fails
        std::fs::create_dir(format!("{}/cal_ddr.hex", d2)).unwrap();
        let (ok, text) = run_report(&[&d2], false);
        assert!(!ok && text.contains("cal_ddr.hex: UNREADABLE"), "{}", text);
        std::fs::remove_dir_all(&d2).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_record_whose_key_is_not_the_grids_fails_and_an_empty_default_directory_is_quiet() {
        let d = dir("key");
        fill(&d);
        let path = format!("{}/cal_vertical.hex", d);
        let mut p = std::fs::read(&path).unwrap()[c::PREFIX..].to_vec();
        let o = c::vertical_offset(3, 3, 430).unwrap();
        p[o..o + 8].copy_from_slice(&49_000_000i64.to_le_bytes());
        std::fs::write(&path, oos_hal::dho::calfile::build(&p, (2026, 12, 6, 0, 0, 0))).unwrap();
        let empty = dir("empty");
        let (ok, text) = run_report(&[&d, &empty], false);
        assert!(!ok && text.contains("key is NOT the grid's"), "{}", text);
        assert!(!text.lines().any(|l| l.starts_with(&empty)), "files missing from the defaults are not listed: {}", text);
        std::fs::remove_dir_all(&d).unwrap();
        std::fs::remove_dir_all(&empty).unwrap();
    }
}
