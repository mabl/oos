// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The commands of oos-fpgad for the MHO900 (docs/mho.md, ADR 0028). Nothing starts this board's hardware by itself
//! but `oos-mho-live` at boot in an image that starts acquisition (`mho-start --own`, the image's binary; docs/mho.md,
//! "OOS's own start"); otherwise the commands below are run by hand by owners who test them, the last two only read
//! files. Where `--limits FILE` or `--model NAME` selects the unit's profile, a missing value or an unreadable
//! explicit limits file is refused before starting; each is taken once, as its own word (a second one or
//! `--model=NAME` is refused).
//!
//!   oos-fpgad bringup --hw-code N [--until power|clock|fpga|pcie|afe|adc|adc-start|first-frame|cycle|census]
//!                     [--census-twice] [--repeat N] [--offset-mv MV] [--level-mv MV] [--auto-sweep] [--frames N]
//!                     [--model NAME] [--values] [--clock-table FILE] [--afe-words FILE] [--line-check-seconds N]
//!                     [--yes]
//!       the first bring-up step, started by hand by an owner who tests it (docs/mho.md, "Bring-up, step 1"): the
//!       supplies, the sample clock from OOS's own table (hardware code 3 and up, compared with the unit's table first;
//!       the unit's table on codes 1 and 2; FILE with `--clock-table`; it goes on only when the clock chip reads as an
//!       LMK04826 before and after the table and its PLL2 reads locked), the FPGA from the unit's own image (volatile:
//!       lost at power-off), PCIe, and a read of the first registers; with `--until cycle` (hardware code 3) then the
//!       ADCs' and front ends' supplies off and on again as the stock low-power mode switches them, with `--until
//!       census` every ADC register but the OTP/fuse group read twice back to back before and after such a cycle
//!       (`--census-twice`: a second cycle and census that must read the same in every register whose two reads agreed
//!       in both); with `--until afe` (hardware code 3), after `pcie`, the four front ends set up from OOS's own image
//!       and each chip's efuse read twice (`--values`: the efuse words, the unit's own); with `--until adc-start`
//!       (hardware code 3) then the ADCs started from OOS's own bootstrap, the unit's cal_adc.hex, the training, the
//!       core alignment and QADC as the stock start does, and every ADC register but the OTP group read after it; no
//!       acquisition is armed (`--repeat N`: then N restarts, each a supply cycle, the front ends' set-up and the ADC
//!       start again, compared with each other, and the S4 criteria met or not; `--line-check-seconds N`: the line
//!       check repeated for N seconds in the test pattern and its failed judgements of the training pattern counted);
//!       with `--until first-frame`
//!       then the first acquisition without a recording: CH4 at 1 MOhm, DC, 50 mV/div (offset `--offset-mv`), 200 us/div, 10k
//!       points, an edge trigger on CH4 (level `--level-mv`, NORMAL or `--auto-sweep`), one Single and continuous Run
//!       (`--frames`), from OOS's formulas and the unit's calibration, for the unit's own model from vendor.bin
//!       (resolved before the lock; `--model` may only repeat it); the
//!       frames saved under /tmp and measured (`--afe-words FILE`: front-end words laid over the application for a
//!       bench A/B, each line `pre|post REG MASK VALUE [CHIP]` or `gear N`). Run on an MHO984 (hardware code 3)
//!       up to `--until first-frame`, without `--afe-words` and `--line-check-seconds`.
//!
//!   oos-fpgad mho-start --own [--offset-mv MV] [--level-mv MV] [--check] [--hw-code N] [--model NAME]
//!                             [--clock-table FILE] [--yes]
//!       OOS's own start of the board, without a recording (docs/mho.md, "OOS's own start"; `own`): run by
//!       `oos-mho-live` at boot in an image that starts acquisition, and by hand. `bringup --until first-frame`'s steps
//!       with the sweep AUTO and one frame, CH4's offset and the trigger level `--offset-mv` and `--level-mv` (whole
//!       mV, default 0, each once, within the first target's limits or refused before the lock is taken; `--check`
//!       does only that and names the input selection it took in a line `SELECTION: LIST SOURCE`), the unit's model
//!       from its vendor.bin alone (`oos_hal::mho::identity`: `--model` may only repeat it; `--check` resolves it as the
//!       start does and names no selection without it), the inputs of
//!       `--channel` or else the saved setup's (`oos_hal::mho::start_inputs`), each one this model has, a check of the
//!       FPGA's thermal zone after PCIe, no census 4; then the
//!       board's state handed over in RAM for oos-ui (`oos_hal::mho::handover`) and a RESULT line that names it. The
//!       hardware code from the straps, 3 only. A failure after the supplies are on switches the ADCs' and front ends'
//!       supplies off again. Its report holds no word read from
//!       the ADCs, tap, code or efuse word. Not yet verified on hardware.
//!
//!   oos-fpgad mho-start --own --plan [--model NAME] [--channel LIST [--trigger-channel N]] [--scale-mv MV]
//!                             [--offset-mv MV] [--level-mv MV] [--timebase-ns NS] [--depth N]
//!       Offline: the own start's options checked for the model named (or vendor.bin's), a label of the stock
//!       firmware too, with no lock and nothing touched; `SELECTION: LIST SOURCE` and a `PLANNED:` line. It authorizes
//!       nothing: never with `--check`, `--yes` or `--power-off`, and on no other command.
//!
//!   oos-fpgad mho-start --own --power-off [--yes]
//!       Clean up after a start that died, without checking acquisition settings. The release requires `--yes`.
//!
//!   oos-fpgad mho-start [--snapshot FILE] [--init FILE] [--capture FILE] [--recipe FILE] [--hw-code N] [--n POINTS]
//!                       [--no-bringup] [--dry] [--yes]
//!       the first acquisition, by hand (docs/mho.md, "First acquisition"): the bring-up, then the ADCs, the FPGA's
//!       configuration (not the generators' words) and one front end set from the unit's own snapshot of the stock
//!       system (`tools/mho-check.py --snapshot`, default /oos/mho-snapshot.txt), the front ends' set-up of the stock
//!       program's start before it (`--afe-init`, default /oos/mho-afe-init.txt, if there), all read back, then one
//!       acquisition of the
//!       probe compensation signal with the read-out of the DHO800/DHO900. With the capture of the stock system's cold
//!       start (`--capture-all`, default /oos/mho-capture.txt) or a recipe (default /oos/mho-recipe.txt) it runs the
//!       recipe instead (hal/src/mho/recipe.rs). Volatile. Not yet verified on hardware.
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
//! `bringup` and `mho-start` take the board's lock (`oos_hal::mho::lock`) before they request a line or switch anything
//! on, and hold it for their run; while another program holds it (oos-ui acquiring, another run) they refuse, naming it.
//!
//! Every other command but `model` (answered by the neutral part) and `help` is refused.

#[cfg(target_os = "linux")]
mod bringup;
mod calfiles;
mod clocktable;
#[cfg(target_os = "linux")]
mod own;
#[cfg(target_os = "linux")]
mod start;

/// The board's lock (`oos_hal::mho::lock`) for `who`, held by the caller for its run; None after the refusal is
/// printed after `prefix`, with nothing switched on or written.
#[cfg(target_os = "linux")]
fn take_board(who: &str, prefix: &str) -> Option<oos_hal::mho::lock::Lock> {
    use oos_hal::mho::lock;
    lock::take(std::path::Path::new(lock::LOCK), who)
        .map_err(|e| println!("{}: {}; nothing switched on or written", prefix, e))
        .ok()
}

/// The hand-over of an earlier start removed (`oos_hal::mho::handover`), with the lock held, once a run is confirmed
/// and before it touches the board: from then on it no longer describes the board. Whether it is gone; when not, the
/// reason is printed after `prefix`, with nothing switched on or written.
#[cfg(target_os = "linux")]
fn forget_handover(prefix: &str) -> bool {
    use oos_hal::mho::handover;
    handover::remove(std::path::Path::new(handover::STATE))
        .map_err(|e| {
            println!("{}: the earlier start's hand-over cannot be removed: {}; nothing switched on or written", prefix, e)
        })
        .is_ok()
}

/// `take_board`, then `forget_handover`, for a run that is confirmed already: the lock, None after a refusal.
#[cfg(target_os = "linux")]
fn claim_board(who: &str, prefix: &str) -> Option<oos_hal::mho::lock::Lock> {
    let lock = take_board(who, prefix)?;
    forget_handover(prefix).then_some(lock)
}

/// The value after option `k` in `args`.
fn opt<'a>(args: &'a [String], k: &str) -> Option<&'a str> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

/// The options of the commands here that take a value.
const VALUED: [&str; 23] = [
    "--hw-code",
    "--repeat",
    "--line-check-seconds",
    "--scale-mv",
    "--channel",
    "--trigger-channel",
    "--offset-mv",
    "--level-mv",
    "--timebase-ns",
    "--depth",
    "--frames",
    "--until",
    "--clock-table",
    "--afe-words",
    "--compare",
    "--dir",
    "--model",
    "--limits",
    "--snapshot",
    "--init",
    "--capture",
    "--recipe",
    "--n",
];

/// The first option of `VALUED` in `args` without its value (last, or followed by another option): such a command
/// line is refused rather than run with the default in place of the missing value.
fn missing_value(args: &[String]) -> Option<&str> {
    args.iter().enumerate().find_map(|(i, a)| {
        let next = args.get(i + 1).map(|s| s.as_str());
        (VALUED.contains(&a.as_str()) && next.is_none_or(|n| n.starts_with("--"))).then_some(a.as_str())
    })
}

/// Read an explicit profile once: the own start resolves its identity and fits the inputs to exactly this file
/// (`oos_hal::mho::identity`).
pub(crate) fn with_limits(path: &str, force: Option<&str>) -> Result<oos_hal::model::Platform, String> {
    if path.starts_with("--") {
        return Err("--limits needs a value".into());
    }
    let conf = std::fs::read_to_string(path).map_err(|e| format!("--limits {}: {}", path, e))?;
    Ok(oos_hal::model::Platform::detect_with_limits(&crate::cal_dir(), path, Some(&conf), force))
}

/// The channel options select the own start, or a single input for first-frame bringup.
/// Reject `--channel=N` instead of silently running with the restored selection.
fn channel_refusal(cmd: &str, args: &[String]) -> Option<&'static str> {
    let has = |k: &str| args.iter().any(|a| a == k);
    if args.iter().any(|a| a.starts_with("--channel=") || a.starts_with("--trigger-channel=")) {
        return Some("--channel takes its value as the next word, not after =");
    }
    let own = cmd == "mho-start" && has("--own") && !has("--snapshot") && !has("--power-off");
    let first = cmd == "bringup" && opt(args, "--until") == Some("first-frame");
    ((has("--channel") && !(own || first)) || (has("--trigger-channel") && !own))
        .then_some("--channel is only for mho-start --own or bringup --until first-frame")
}

/// `--model` and `--limits` once each, as their own words (`model::identity_option`); `--plan` once, only for an
/// offline `mho-start --own` that neither checks, starts nor releases anything.
fn identity_refusal(cmd: &str, args: &[String]) -> Option<String> {
    for k in ["--model", "--limits"] {
        if let Err(e) = oos_hal::model::identity_option(args, k) {
            return Some(e);
        }
    }
    let count = |k: &str| args.iter().filter(|a| *a == k).count();
    if args.iter().any(|a| a.starts_with("--plan=")) {
        return Some("--plan takes no value".into());
    }
    let plan = count("--plan");
    let offline = cmd == "mho-start"
        && count("--own") == 1
        && ["--yes", "--check", "--power-off", "--snapshot"].iter().all(|k| count(k) == 0);
    (plan > 1 || (plan == 1 && !offline))
        .then(|| "--plan is only for mho-start --own, once, without --check, --yes, --power-off or --snapshot".into())
}

/// Runs `cmd`: `help` prints what this build does; `bringup` the step above; every other command is refused with exit
/// code 3.
pub(crate) fn run(cmd: &str, args: &[String]) {
    let family = oos_hal::target::ACTIVE.family_name;
    if let Some(o) = missing_value(args) {
        eprintln!("oos-fpgad {}: {} needs a value", cmd, o);
        std::process::exit(2);
    }
    if let Some(why) = channel_refusal(cmd, args).map(String::from).or_else(|| identity_refusal(cmd, args)) {
        eprintln!("oos-fpgad {}: {}", cmd, why);
        std::process::exit(2);
    }
    match cmd {
        "help" | "--help" | "-h" => {
            println!(
                "oos-fpgad for the {}: `model` prints the unit; `bringup --hw-code N [--until power|clock|fpga|pcie|afe|adc|adc-start|first-frame|cycle|census] \
                 [--census-twice] [--repeat N] [--channel N] [--offset-mv MV] [--level-mv MV] [--auto-sweep] [--frames N] [--values] [--clock-table FILE] [--afe-words FILE] [--line-check-seconds N] [--yes]` is the first bring-up step, `mho-start --own [--channel LIST [--trigger-channel N]] [--scale-mv MV] [--offset-mv MV] [--level-mv MV] [--timebase-ns NS] [--depth N] [--check | --plan --model NAME] [--yes]` OOS's own start of the board for the screen (`--plan`: offline only) \
                 (at boot in an image that starts acquisition, or by hand), `mho-start --snapshot FILE [--dry] [--yes]` the \
                 first acquisition from the unit's snapshot, by hand (docs/mho.md); `calfiles [--values]` checks the unit's calibration \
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
        "mho-start" => {
            #[cfg(target_os = "linux")]
            std::process::exit(if args.iter().any(|a| a == "--own") || own::power_off_requested(args) {
                own::run(args)
            } else {
                start::run(args)
            });
            #[cfg(not(target_os = "linux"))]
            {
                let _ = args;
                eprintln!("oos-fpgad: mho-start runs on the scope only");
                std::process::exit(3);
            }
        }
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
        assert_eq!(super::missing_value(&a(&["--own", "--check", "--scale-mv"])), Some("--scale-mv"));
        assert_eq!(super::missing_value(&a(&["--own", "--scale-mv", "--offset-mv", "5"])), Some("--scale-mv"));
        assert_eq!(super::missing_value(&a(&["--own", "--timebase-ns"])), Some("--timebase-ns"));
        assert_eq!(super::missing_value(&a(&["--own", "--depth", "--yes"])), Some("--depth"));
        // the model profile the start's selection is fitted to (`main`'s platform): not dropped for a missing file
        assert_eq!(super::missing_value(&a(&["--own", "--limits", "--check"])), Some("--limits"));
        assert_eq!(super::missing_value(&a(&["--own", "--model", "--check"])), Some("--model"));
        assert_eq!(super::missing_value(&a(&["--own", "--limits", "/oos/limits.conf", "--check"])), None);
        assert_eq!(super::missing_value(&a(&["--own", "--power-off", "--yes"])), None, "the release as it is");
        let missing = std::env::temp_dir().join(format!("oos-fpgad-no-limits-{}", std::process::id()));
        assert!(super::with_limits(missing.to_str().unwrap(), None).is_err());
        assert!(super::with_limits("--check", None).is_err());
    }

    // Break it catches: `--plan` reaching a start, its check, the release or another command; a second `--model` or
    // `--limits`, or `--model=X`, silently dropped.
    #[test]
    fn the_plan_is_offline_and_identity_options_are_given_once() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = |cmd: &str, v: &[&str]| super::identity_refusal(cmd, &a(v));
        assert_eq!(r("mho-start", &["--own", "--plan", "--model", "MHO984", "--channel", "1"]), None);
        assert_eq!(r("mho-start", &["--own", "--yes"]), None);
        assert_eq!(r("mho-start", &["--own", "--check", "--model", "MHO984"]), None);
        let plan = "--plan is only for mho-start --own, once, without --check, --yes, --power-off or --snapshot";
        for (cmd, v) in [
            ("mho-start", &["--own", "--plan", "--yes"][..]),
            ("mho-start", &["--own", "--plan", "--check"]),
            ("mho-start", &["--own", "--plan", "--power-off", "--yes"]),
            ("mho-start", &["--own", "--plan", "--plan"]),
            ("mho-start", &["--plan", "--snapshot", "f"]),
            ("mho-start", &["--plan"]),
            ("bringup", &["--hw-code", "3", "--plan"]),
            ("calfiles", &["--plan"]),
            ("clock-table", &["--plan"]),
        ] {
            assert_eq!(r(cmd, v).as_deref(), Some(plan), "{cmd} {v:?}");
        }
        assert_eq!(r("mho-start", &["--own", "--plan=yes"]).as_deref(), Some("--plan takes no value"));
        assert_eq!(r("mho-start", &["--own", "--model", "A", "--model", "A"]).as_deref(), Some("--model given twice"));
        assert!(r("mho-start", &["--own", "--model=MHO984", "--check"]).unwrap().contains("not after ="));
        assert!(r("bringup", &["--limits=/oos/limits.conf"]).unwrap().contains("not after ="));
        assert_eq!(r("calfiles", &["--limits", "a", "--limits", "b"]).as_deref(), Some("--limits given twice"));
    }

    // Break it catches: `--channel=2` taken as no option, `--channel` let through to the
    // power-off, the bring-up or the snapshot's start, which take no channel; the own start and its check refused.
    #[test]
    fn the_channel_is_only_for_the_own_start() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = |cmd: &str, v: &[&str]| super::channel_refusal(cmd, &a(v));
        assert_eq!(r("mho-start", &["--own", "--channel", "2", "--yes"]), None);
        assert_eq!(r("mho-start", &["--own", "--channel", "1", "--check"]), None);
        assert_eq!(r("mho-start", &["--own", "--yes"]), None, "no channel: the default");
        assert_eq!(r("mho-start", &["--snapshot", "f", "--yes"]), None);
        assert_eq!(r("bringup", &["--hw-code", "3"]), None);
        let only = Some("--channel is only for mho-start --own or bringup --until first-frame");
        assert_eq!(r("mho-start", &["--own", "--power-off", "--channel", "2", "--yes"]), only);
        assert_eq!(r("mho-start", &["--own", "--snapshot", "f", "--channel", "2"]), only);
        assert_eq!(r("mho-start", &["--snapshot", "f", "--channel", "2"]), only);
        assert_eq!(r("mho-start", &["--channel", "2"]), only);
        assert_eq!(r("bringup", &["--hw-code", "3", "--channel", "2"]), only);
        assert_eq!(r("bringup", &["--hw-code", "3", "--until", "first-frame", "--channel", "2"]), None);
        assert_eq!(r("calfiles", &["--channel", "2"]), only);
        let eq = Some("--channel takes its value as the next word, not after =");
        for cmd in ["mho-start", "bringup", "calfiles", "clock-table"] {
            assert_eq!(r(cmd, &["--own", "--channel=2", "--yes"]), eq, "{}", cmd);
            assert_eq!(r(cmd, &["--own", "--channel="]), eq, "{}", cmd);
        }
    }
}
