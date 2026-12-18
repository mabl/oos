// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The commands of oos-fpgad for the MHO900 (docs/mho.md, ADR 0028). Nothing starts this board's hardware by itself:
//! the commands below are run by hand by owners who test them, the last two only read files.
//!
//!   oos-fpgad bringup --hw-code N [--until power|clock|fpga|pcie|afe|adc|adc-start|first-frame|cycle|census]
//!                     [--census-twice] [--repeat N] [--offset-mv MV] [--level-mv MV] [--auto-sweep] [--frames N]
//!                     [--model NAME] [--values] [--clock-table FILE] [--afe-words FILE] [--line-check-seconds N]
//!                     [--yes]
//!       the first bring-up step, started by hand by an owner who tests it (docs/mho.md, "Bring-up, step 1"): the
//!       supplies, the sample clock from OOS's own table (hardware code 3 and up; codes 1 and 2, for which OOS has no
//!       table, are refused before anything is switched on; FILE with `--clock-table`, a bench A/B; it goes on only
//!       when
//!       the clock chip reads as an LMK04826 before and after the table and its PLL2 reads locked), the FPGA from the
//!       unit's own image (volatile:
//!       lost at power-off), PCIe, and a read of the first registers; with `--until cycle` (hardware code 3) then the
//!       ADCs' and front ends' supplies off and on again in shutdown order, with `--until
//!       census` every ADC register but the OTP/fuse group read twice back to back before and after such a cycle
//!       (`--census-twice`: a second cycle and census that must read the same in every register whose two reads agreed
//!       in both); with `--until afe` (hardware code 3), after `pcie`, the four front ends set up from OOS's own image
//!       and each chip's efuse read twice (`--values`: the efuse words, the unit's own); with `--until adc-start`
//!       (hardware code 3) then the ADCs started from OOS's own bootstrap, the unit's cal_adc.hex, the training, the
//!       core alignment and QADC, and every ADC register but the OTP group read after it; no
//!       acquisition is armed (`--repeat N`: then N restarts, each a supply cycle, the front ends' set-up and the ADC
//!       start again, compared with each other, and the S4 criteria met or not; `--line-check-seconds N`: the line
//!       check repeated for N seconds in the test pattern and its failed judgements of the training pattern counted);
//!       with `--until first-frame`
//!       then the first acquisition: CH4 at 1 MOhm, DC, 50 mV/div (offset `--offset-mv`), 200 us/div, 10k
//!       points, an edge trigger on CH4 (level `--level-mv`, NORMAL or `--auto-sweep`), one Single and continuous Run
//!       (`--frames`), from OOS's formulas and the unit's calibration (`--model` when vendor.bin cannot be read); the
//!       frames saved under /tmp and measured (`--afe-words FILE`: front-end words laid over the application for a
//!       bench A/B, each line `pre|post REG MASK VALUE [CHIP]` or `gear N`). Run on an MHO984 (hardware code 3)
//!       up to `--until first-frame`, without `--afe-words` and `--line-check-seconds`.
//!
//!   oos-fpgad calfiles [--values] [--dir DIR] [--model NAME]
//!       the unit's calibration files under /rigol/data (and the stock defaults), read only: per file its size,
//!       whether its CRCs and length pass and its record counts, then the record of cal_vertical.hex that CH4 at
//!       1 MOhm, 50 mV/div and full bandwidth selects; the record's values only with `--values` (docs/mho.md).
//!
//!   oos-fpgad clock-table [--compare FILE]
//!       OOS's own table of the clock chip in the units' file format, or (`--compare`) compared register by register
//!       with a unit's table FILE: equal, differs, or written by one only, with the documented reason, and the counts;
//!       never a value of the unit's table. Reads only.
//!
//! `bringup` takes the board's lock (`oos_hal::mho::lock`) before they request a line or switch anything
//! on, and holds it for its run; while another program holds it (another run) it refuses, naming it.
//!
//! Every other command but `model` (answered by the neutral part) and `help` is refused.

#[cfg(target_os = "linux")]
mod bringup;
mod calfiles;
mod clocktable;

/// The board's lock (`oos_hal::mho::lock`) for `who`, held by the caller for its run; None after the refusal is
/// printed after `prefix`, with nothing switched on or written.
#[cfg(target_os = "linux")]
fn take_board(who: &str, prefix: &str) -> Option<oos_hal::mho::lock::Lock> {
    use oos_hal::mho::lock;
    lock::take(std::path::Path::new(lock::LOCK), who)
        .map_err(|e| println!("{}: {}; nothing switched on or written", prefix, e))
        .ok()
}

/// The value after option `k` in `args`.
fn opt<'a>(args: &'a [String], k: &str) -> Option<&'a str> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

/// The options of the commands here that take a value.
const VALUED: [&str; 12] = [
    "--hw-code",
    "--repeat",
    "--line-check-seconds",
    "--offset-mv",
    "--level-mv",
    "--frames",
    "--until",
    "--clock-table",
    "--afe-words",
    "--compare",
    "--dir",
    "--model",
];

/// The first option of `VALUED` in `args` without its value (last, or followed by another option): such a command
/// line is refused rather than run with the default in place of the missing value.
fn missing_value(args: &[String]) -> Option<&str> {
    args.iter().enumerate().find_map(|(i, a)| {
        let next = args.get(i + 1).map(|s| s.as_str());
        (VALUED.contains(&a.as_str()) && next.is_none_or(|n| n.starts_with("--"))).then_some(a.as_str())
    })
}

/// `--clock-table FILE` only for `bringup`, a bench A/B.
fn clock_refusal(cmd: &str, args: &[String]) -> Option<&'static str> {
    (cmd != "bringup" && args.iter().any(|a| a == "--clock-table" || a.starts_with("--clock-table=")))
        .then_some("--clock-table is only for bringup (a bench A/B)")
}

/// Runs `cmd`: `help` prints what this build does; `bringup` the step above; every other command is refused with exit
/// code 3.
pub(crate) fn run(cmd: &str, args: &[String]) {
    let family = oos_hal::target::ACTIVE.family_name;
    if let Some(o) = missing_value(args) {
        eprintln!("oos-fpgad {}: {} needs a value", cmd, o);
        std::process::exit(2);
    }
    if let Some(why) = clock_refusal(cmd, args) {
        eprintln!("oos-fpgad {}: {}", cmd, why);
        std::process::exit(2);
    }
    match cmd {
        "help" | "--help" | "-h" => {
            println!(
                "oos-fpgad for the {}: `model` prints the unit; `bringup --hw-code N [--until power|clock|fpga|pcie|afe|adc|adc-start|first-frame|cycle|census] \
                 [--census-twice] [--repeat N] [--offset-mv MV] [--level-mv MV] [--auto-sweep] [--frames N] [--values] [--clock-table FILE] [--afe-words FILE] [--line-check-seconds N] [--yes]` is the first bring-up step \
                 (docs/mho.md); `calfiles [--values]` checks the unit's calibration \
                 files, `clock-table [--compare FILE]` prints OOS's clock table or compares a unit's with it, both read \
                 only. Nothing else drives {} hardware.",
                family, family
            );
        }
        "bringup" => {
            #[cfg(target_os = "linux")]
            std::process::exit(bringup::run(args));
            #[cfg(not(target_os = "linux"))]
            {
                let _ = args;
                eprintln!("oos-fpgad: bringup runs on the scope only");
                std::process::exit(3);
            }
        }
        "calfiles" => std::process::exit(calfiles::run(args)),
        "clock-table" => std::process::exit(clocktable::run(args)),
        _ => {
            eprintln!("oos-fpgad: OOS drives no {} hardware (docs/mho.md)", family);
            std::process::exit(3);
        }
    }
}

#[cfg(test)]
mod tests {
    // Break it catches: `--clock-table` or `--compare` without a file taken as no option (the default table used).
    #[test]
    fn an_option_without_its_value_is_refused() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::missing_value(&a(&["--hw-code", "3", "--clock-table"])), Some("--clock-table"));
        assert_eq!(super::missing_value(&a(&["--compare", "--yes"])), Some("--compare"));
        assert_eq!(super::missing_value(&a(&["--hw-code", "3", "--clock-table", "f", "--yes"])), None);
        assert_eq!(super::missing_value(&a(&["--values"])), None);
    }

    // Break it catches: a clock table from a file taken by another command, or the bench A/B of the bring-up refused.
    #[test]
    fn only_the_bring_up_takes_a_clock_table_file() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = |cmd: &str, v: &[&str]| super::clock_refusal(cmd, &a(v));
        assert_eq!(r("bringup", &["--hw-code", "3", "--clock-table", "f"]), None);
        assert!(r("calfiles", &["--clock-table", "f"]).is_some());
        assert!(r("clock-table", &["--clock-table=f"]).is_some());
    }
}
