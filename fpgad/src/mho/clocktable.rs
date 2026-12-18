// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-fpgad clock-table [--compare FILE]`: OOS's own table of the clock chip (hal/src/mho/lmk04826.rs), printed in
//! the units' file format, or compared register by register with a unit's table: per register whether both write the
//! same values, differ, or only one writes it, and the counts. A unit's values are never printed. Reads only.

use oos_hal::mho::{bringup as b, lmk04826 as lmk};
use std::io::Write;

pub(super) fn run(args: &[String]) -> i32 {
    let mut out = std::io::stdout();
    let Some(path) = super::opt(args, "--compare") else {
        for w in lmk::table() {
            let _ = writeln!(out, "R{}\t0x{:06x}", w >> 8, w);
        }
        return 0;
    };
    match unit_table(path) {
        Ok(unit) => {
            if report(path, &unit, true, &mut out) {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("oos-fpgad clock-table: {}", e);
            2
        }
    }
}

/// The words of a unit's table file.
pub(super) fn unit_table(path: &str) -> Result<Vec<u32>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {}", path, e))?;
    b::parse_clock_table(&text).map_err(|e| format!("{}: {}", path, e))
}

/// Prints the comparison of OOS's table with the unit's `unit` (read from `name`): one line per register (`all`), or
/// only for those whose difference is not documented, then the counts. True when every difference is one
/// `lmk::DIFFERENCES` allows: in its documented fields only, or a register only the unit's table writes where that is
/// documented. Never a value: a difference names the register, and whether it stays in the documented fields.
pub(super) fn report(name: &str, unit: &[u32], all: bool, out: &mut impl Write) -> bool {
    use lmk::Cmp;
    let cmp = lmk::compare(&lmk::table(), unit);
    let _ = writeln!(
        out,
        "clock-table: OOS's table against {} ({} words), per register (register 0 as sent, bit 4 cleared); no values",
        name,
        unit.len()
    );
    for &(a, c) in &cmp {
        let ok = lmk::documented(a, c);
        let what = match c {
            Cmp::Equal => "equal".to_string(),
            Cmp::Differs { .. } if ok => "differs in the documented fields only".into(),
            Cmp::Differs { .. } => "differs beyond the documented fields".into(),
            Cmp::Count { own, unit } => format!("written {} times in OOS's table, {} in the unit's", own, unit),
            Cmp::OnlyOwn => "only in OOS's table".into(),
            Cmp::OnlyUnit => "only in the unit's table".into(),
        };
        let why = match (c, ok, lmk::why(a)) {
            (Cmp::Equal, ..) => String::new(),
            (_, true, Some(w)) => format!(" (documented: {})", w),
            (_, false, Some(w)) => format!(" (NOT as documented: {})", w),
            (_, _, None) => " (NOT documented)".into(),
        };
        if all || !ok {
            let _ = writeln!(out, "R{} {:#06x}: {}{}", a, a, what, why);
        }
    }
    let n = |f: &dyn Fn(&Cmp) -> bool| cmp.iter().filter(|c| f(&c.1)).count();
    let bad = lmk::unexpected(&cmp);
    let _ = writeln!(
        out,
        "clock-table: {} registers: {} equal, {} differ, {} written another number of times, {} only in OOS's table, {} \
         only in the unit's; {} beyond the documented differences",
        cmp.len(),
        n(&|c| *c == Cmp::Equal),
        n(&|c| matches!(c, Cmp::Differs { .. })),
        n(&|c| matches!(c, Cmp::Count { .. })),
        n(&|c| *c == Cmp::OnlyOwn),
        n(&|c| *c == Cmp::OnlyUnit),
        bad.len()
    );
    bad.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a unit's value in the output, an undocumented difference passed, a difference not counted.
    #[test]
    fn the_comparison_prints_registers_and_counts_never_values() {
        let own = lmk::table();
        let mut out = Vec::new();
        assert!(report("same", &own, true, &mut out));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!("{} equal, 0 differ, 0 written another", own.len() - 1)), "{}", text);

        // a made-up unit table: register 0x161 with another value, 0x1f0 written, 0x145 left out, and 0x003 written
        // (read-only: a documented difference)
        let mut unit: Vec<u32> = own.iter().copied().filter(|w| w >> 8 != 0x145).collect();
        let at = unit.iter().position(|w| w >> 8 == 0x161).unwrap();
        unit[at] = 0x0161ab;
        unit.extend([0x01f001, 0x000306]);
        let mut out = Vec::new();
        let ok = report("unit", &unit, true, &mut out);
        let text = String::from_utf8(out).unwrap();
        assert!(!ok, "{}", text);
        assert!(text.contains("R353 0x0161: differs beyond the documented fields (NOT documented)"), "{}", text);
        assert!(text.contains("R496 0x01f0: only in the unit's table (NOT documented)"), "{}", text);
        assert!(text.contains("R3 0x0003: only in the unit's table (documented: read-only"), "{}", text);
        assert!(text.contains("R325 0x0145: only in OOS's table"), "{}", text);
        assert!(
            text.contains("1 differ, 0 written another number of times, 1 only in OOS's table, 2 only in the unit's; 3 \
                           beyond the documented differences"),
            "{}",
            text
        );
        assert!(!text.contains("0xab") && !text.contains("0161ab"), "no unit value: {}", text);
        // the bring-up's short form: only the undocumented registers and the counts
        let mut out = Vec::new();
        report("unit", &unit, false, &mut out);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 5, "{}", text);
        assert!(!text.contains(": equal"), "{}", text);

        // 0x162 with its prescaler changed: a documented register, but not a documented field; 0x168 written twice
        let mut unit = own.clone();
        let at = unit.iter().position(|w| w >> 8 == 0x162).unwrap();
        unit[at] ^= 1 << 5;
        unit.push(own[own.iter().position(|w| w >> 8 == 0x168).unwrap()]);
        let mut out = Vec::new();
        assert!(!report("unit", &unit, false, &mut out));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("R354 0x0162: differs beyond the documented fields (NOT as documented: OSCin_FREQ"), "{}", text);
        assert!(text.contains("R360 0x0168: written 1 times in OOS's table, 2 in the unit's (NOT documented)"), "{}", text);
    }
}
