// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Set-up words to try on a unit without another build: the file `FILE`, read again and written whenever a plan is
//! applied and after every trigger setting (read again there from mho-dev-81 on), so a test can change it between two
//! time bases or two trigger levels
//! (`tools/mho-test.py --pokes`). One word per line, `#` starts a comment:
//!
//! ```text
//! 0x1574 = 0x10        # the value
//! 0x1004 ^ 0x4000      # the word as it reads back, with these bits flipped
//! 0x1004 & 0xfffffffb  # ... with only these bits kept
//! 0x205c | 0x1000      # ... with these bits set
//! ```
//!
//! Only the SPU's and the TPU's set-up words can be written (`RANGES`): not the ADCs' SPI bridge, not the SCU. Every
//! write goes to the screen's log with the word read back after it. Without the file nothing is written.

use oos_hal::mho::bus::Bus;

pub(super) const FILE: &str = "/oos/mho-poke";

/// The words a poke may write: the SPU's 0x1000 to 0x15fc and the TPU's 0x2000 to 0x227c
/// (protocols/mho-acquisition.md, the register map).
const RANGES: [(u32, u32); 2] = [(0x1000, 0x15fc), (0x2000, 0x227c)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Op {
    Set(u32),
    And(u32),
    Or(u32),
    Xor(u32),
}

fn number(s: &str) -> Result<u32, String> {
    let r = match s.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    };
    r.map_err(|_| format!("not a number: {:?}", s))
}

/// The pokes of `text`, in order; Err names the first line that is not one.
pub(super) fn parse(text: &str) -> Result<Vec<(u32, Op)>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let l = line.split('#').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        let bad = |why: &str| format!("{} line {}: {}: {:?}", FILE, n + 1, why, line);
        let f: Vec<&str> = l.split_whitespace().collect();
        let [a, op, v] = f[..] else {
            return Err(bad("not `address op value`"));
        };
        let (a, v) = (number(a).map_err(|e| bad(&e))?, number(v).map_err(|e| bad(&e))?);
        if a % 4 != 0 || !RANGES.iter().any(|r| (r.0..=r.1).contains(&a)) {
            return Err(bad("not a word of the SPU's or the TPU's set-up"));
        }
        let op = match op {
            "=" => Op::Set(v),
            "&" => Op::And(v),
            "|" => Op::Or(v),
            "^" => Op::Xor(v),
            _ => return Err(bad("the op is one of = & | ^")),
        };
        out.push((a, op));
    }
    Ok(out)
}

/// The pokes of `FILE`: none without it; none, and the reason in the log, when a line is wrong.
pub(super) fn read() -> Vec<(u32, Op)> {
    let Ok(t) = std::fs::read_to_string(FILE) else {
        return Vec::new();
    };
    parse(&t).unwrap_or_else(|e| {
        eprintln!("oos-ui mho: poke: {}; nothing written", e);
        Vec::new()
    })
}

/// ADC registers to write on a unit without another build (mho-dev-82): the file `ADC_FILE`, read and written like
/// `FILE`, one register per line: `0`, `1` or `both` for the ADC, the register in hex, and the value in hex or nothing
/// for the snapshot's (`both 0x07`, `1 0x68 0x1000`): a diagnostic, to find which write puts the ADCs' lanes out of
/// step. From mho-dev-84 a line `reset` gives the pre-processing reset pulse (0x1000 bit 5) and a line `sync` the ADC
/// sync pulse (0x1000 bit 1) at that place, as applying a setting does around its writes.
pub(super) const ADC_FILE: &str = "/oos/mho-adc-poke";

/// One step of `ADC_FILE`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AdcStep {
    /// ADC, register, value or None for the snapshot's
    Reg(usize, u8, Option<u16>),
    /// 0x1000 bit 5 set and cleared
    Reset,
    /// 0x1000 bit 1 cleared, set and cleared
    Sync,
}

/// The steps of `text`, in order; Err names the first line that is not one.
pub(super) fn parse_adc(text: &str) -> Result<Vec<AdcStep>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let l = line.split('#').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        let bad = |why: &str| format!("{} line {}: {}: {:?}", ADC_FILE, n + 1, why, line);
        let f: Vec<&str> = l.split_whitespace().collect();
        match f[..] {
            ["reset"] => {
                out.push(AdcStep::Reset);
                continue;
            }
            ["sync"] => {
                out.push(AdcStep::Sync);
                continue;
            }
            _ => {}
        }
        let (adcs, reg, val) = match f[..] {
            [a, r] => (a, r, None),
            [a, r, v] => (a, r, Some(v)),
            _ => return Err(bad("not `adc register [value]`, `reset` or `sync`")),
        };
        let adcs: &[usize] = match adcs {
            "0" => &[0],
            "1" => &[1],
            "both" => &[0, 1],
            _ => return Err(bad("the ADC is 0, 1 or both")),
        };
        let reg = number(reg).map_err(|e| bad(&e))?;
        if reg > 0x7f {
            return Err(bad("an ADC register is 0x00 to 0x7f"));
        }
        let val = match val.map(number).transpose().map_err(|e| bad(&e))? {
            Some(v) if v > 0xffff => return Err(bad("an ADC register holds 16 bits")),
            v => v.map(|v| v as u16),
        };
        out.extend(adcs.iter().map(|&a| AdcStep::Reg(a, reg as u8, val)));
    }
    Ok(out)
}

/// The ADC writes of `ADC_FILE`: none without it; none, and the reason in the log, when a line is wrong.
pub(super) fn read_adc() -> Vec<AdcStep> {
    let Ok(t) = std::fs::read_to_string(ADC_FILE) else {
        return Vec::new();
    };
    parse_adc(&t).unwrap_or_else(|e| {
        eprintln!("oos-ui mho: ADC poke: {}; nothing written", e);
        Vec::new()
    })
}

/// Parts of applying a plan to leave out (`SKIP_FILE`, words separated by blanks: `pre-reset`, `align`, `delays`,
/// `adc`), to find on a unit which of them puts the ADCs' lanes out of step anew (mho-dev-81): a diagnostic.
pub(super) const SKIP_FILE: &str = "/oos/mho-apply-skip";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Skip {
    /// the pre-processing reset pulses (0x1000 bit 5) before and after the plan's words
    pub pre_reset: bool,
    /// the alignment words into both ADCs (`settings::align_each`)
    pub align: bool,
    /// the read-out delays into every lane (`settings::delays_every_lane`)
    pub delays: bool,
    /// the ADC registers of the plan, and the ADC pattern when it did not change
    pub adc: bool,
}

impl Skip {
    /// The parts `text` names; unknown words are left out of it and named in the second value.
    pub(super) fn parse(text: &str) -> (Skip, Vec<String>) {
        let (mut s, mut unknown) = (Skip::default(), Vec::new());
        for w in text.split_whitespace() {
            match w {
                "pre-reset" => s.pre_reset = true,
                "align" => s.align = true,
                "delays" => s.delays = true,
                "adc" => s.adc = true,
                _ => unknown.push(w.to_string()),
            }
        }
        (s, unknown)
    }

    /// The parts of `SKIP_FILE`; none without it.
    pub(super) fn read() -> Skip {
        let Ok(t) = std::fs::read_to_string(SKIP_FILE) else {
            return Skip::default();
        };
        let (s, unknown) = Skip::parse(&t);
        if !unknown.is_empty() {
            eprintln!("oos-ui mho: {}: unknown words {:?}", SKIP_FILE, unknown);
        }
        if s != Skip::default() {
            eprintln!("oos-ui mho: plan applied without {:?}", s);
        }
        s
    }
}

/// Writes `pokes` in order; each line of the result says what was written and what reads back.
pub(super) fn apply(bus: &mut impl Bus, pokes: &[(u32, Op)]) -> Vec<String> {
    pokes
        .iter()
        .map(|&(a, op)| {
            let v = match op {
                Op::Set(v) => v,
                Op::And(m) => bus.rd(a) & m,
                Op::Or(m) => bus.rd(a) | m,
                Op::Xor(m) => bus.rd(a) ^ m,
            };
            bus.wr(a, v);
            format!("0x{:04x} = 0x{:08x} (reads 0x{:08x})", a, v, bus.rd(a))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake(HashMap<u32, u32>, Vec<(u32, u32)>);

    impl Bus for Fake {
        fn wr(&mut self, off: u32, v: u32) {
            self.0.insert(off, v);
            self.1.push((off, v));
        }
        fn rd(&mut self, off: u32) -> u32 {
            self.0.get(&off).copied().unwrap_or(0)
        }
    }

    // Break it catches: a poke that reaches a word outside the SPU's and the TPU's set-up (the ADCs' SPI bridge 0x3000,
    // the SCU 0x4000), or an op that writes something else than it says.
    #[test]
    fn pokes_write_what_they_say_and_only_set_up_words() {
        let p = parse("# a test\n0x1574 = 0x10\n0x1004 ^ 0x4000  # slope\n\n0x1004 & 0xfffffffb\n0x205c | 0x1000\n")
            .unwrap();
        assert_eq!(
            p,
            vec![(0x1574, Op::Set(0x10)), (0x1004, Op::Xor(0x4000)), (0x1004, Op::And(!4)), (0x205c, Op::Or(0x1000))]
        );
        let mut bus = Fake::default();
        bus.0.insert(0x1004, 0x0400_c284);
        let log = apply(&mut bus, &p);
        assert_eq!(bus.1, vec![(0x1574, 0x10), (0x1004, 0x0400_8284), (0x1004, 0x0400_8280), (0x205c, 0x1000)]);
        assert_eq!(log[1], "0x1004 = 0x04008284 (reads 0x04008284)");
        for bad in ["0x3000 = 1", "0x4080 = 1", "0x1002 = 1", "0x1004 + 1", "0x1004 = x", "0x1004 1"] {
            assert!(parse(bad).is_err(), "{}", bad);
        }
        assert_eq!(parse("").unwrap(), vec![]);
    }

    // Break it catches: a word of the skip file that sets another part than it names, or an unknown word taken.
    #[test]
    fn the_skip_file_names_the_parts_left_out() {
        assert_eq!(Skip::parse(""), (Skip::default(), vec![]));
        let (s, unknown) = Skip::parse("pre-reset adc\nalign  sync\n");
        assert_eq!(s, Skip { pre_reset: true, align: true, delays: false, adc: true });
        assert_eq!(unknown, vec!["sync".to_string()]);
        assert_eq!(Skip::parse("delays").0, Skip { delays: true, ..Skip::default() });
    }

    // Break it catches: an ADC write to another ADC or register than the line names, or a line out of range taken.
    #[test]
    fn adc_pokes_name_the_adc_the_register_and_the_value() {
        use AdcStep::*;
        let p = parse_adc("both 0x07  # sync\n1 0x68 0x1000\nreset\n\n0 0x0d\nsync\n").unwrap();
        assert_eq!(
            p,
            vec![Reg(0, 0x07, None), Reg(1, 0x07, None), Reg(1, 0x68, Some(0x1000)), Reset, Reg(0, 0x0d, None), Sync]
        );
        for bad in ["2 0x07", "both 0x80", "0 0x07 0x10000", "0", "0 0x07 1 2", "both x", "sync 1", "resets"] {
            assert!(parse_adc(bad).is_err(), "{}", bad);
        }
    }
}
