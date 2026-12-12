// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-fpgad bringup`: the first bring-up step of the MHO900's acquisition board, run by hand (docs/mho.md,
//! "Bring-up, step 1"). The stock order of docs/protocols/mho-acquisition.md, section 1: supplies of the ADCs and front
//! ends, the sample clock (OOS's own table, or the unit's on hardware codes 1 and 2, over the 3-wire bus, after its ID
//! was read back, then the ID and the PLL2 lock read back), the FPGA supply, the
//! FPGA image (the unit's own file, slave serial over spi5), PCIe, a read of the first registers, then the FPGA's clock
//! meter and the ADCs through the FPGA's SPI bridge, read only. Each step says
//! what it saw; the first that fails ends the run. Nothing is written to a file, a flash or a partition.
//! **Verified on the unit** (an MHO984, hardware code 3).
//! Only when named with `--until`, steps beyond the stock start follow: `cycle` switches the
//! ADCs' and front ends' supplies off and on again as the stock system's low-power mode does (hardware code 3 only),
//! with nothing read while they are off, and compares reads before and after; `census` reads every ADC register but
//! the OTP/fuse group twice back to back before and after such a cycle, read only, and with `--census-twice` cycles
//! again and checks that a second census reads the same in every register that is not live (its two reads agreed);
//! `afe` (after `pcie`, hardware code 3 only) sets the four front ends up as the stock start does, from OOS's own image
//! and each chip's efuse read twice, with no ADC transaction; `adc-start` (after `afe` and `adc`, hardware code 3
//! only) starts the ADCs as the stock start does (`adc_start`: OOS's own bootstrap, the processing bootstrap and the
//! DDR readiness test, the unit's cal_adc.hex, the training, OOS's check of every line at its tap, the core alignment and QADC), then reads every ADC register but the
//! OTP group twice; it arms nothing. With `--repeat N` the ADCs are then restarted N times as the stock low-power exit
//! restarts them (the supply cycle of `cycle`, the front ends' set-up, the reads of `adc` and the ADC start), the starts
//! compared and the S4 criteria printed, met or not.

use oos_hal::dho::gpio::Line;
use oos_hal::mho::{acq, adc_start, afe_init, bringup as b, calfiles, first_frame as ff};
use std::time::{Duration, Instant};

/// The quiet report of the start at boot (`mho-start --own`, whose report `oos-mho-live` keeps in /oos, where
/// `oos-mho-report` collects it for posting): set, the steps print no word read from the ADCs, no tap, SYNC code or
/// line run, and no census word; counts, pass or fail and the registers' addresses only (the own start adds its margin
/// report: the narrowest run per ADC and the lines under the margin, which System info shows). The bus sequence is the
/// same.
pub(super) static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn quiet() -> bool {
    QUIET.load(std::sync::atomic::Ordering::Relaxed)
}

/// A named step of the bring-up, for a list run in order.
pub(super) type Stage<'a> = (&'a str, &'a dyn Fn() -> Result<(), String>);

/// The steps in order; `--until` ends after the named one. Without it the run ends after `adc` (`DEFAULT_UNTIL`): the
/// steps after it go beyond the stock start and run only when named. `afe` is where the stock start sets the front
/// ends up (after the PCIe mapping, before anything of the ADCs), and runs only when named too: it writes the front ends.
///
/// `adc-start` is where the stock start writes the ADCs after the front ends: it runs only when named, after `afe` and
/// `adc` (the read-only reads of both ADCs and the clock meter), and writes the ADCs (OOS's own bootstrap, the mode-0
/// corrections from the unit's `cal_adc.hex`, the training, the core alignment, QADC), then reads every ADC register but
/// the OTP group twice (census 3). It arms no acquisition.
///
/// `first-frame` runs only when named, after `adc-start` (and so `afe` and `adc`): the first acquisition
/// (`first_frame`): CH4's front end, the edge trigger and the scope configuration from OOS's formulas and the unit's
/// calibration, with census 4 of both ADCs right after the ADC channel-mode writes (read only), one Single and then
/// continuous Run, each frame read from the card-to-host stream.
const STEPS: [&str; 10] =
    ["power", "clock", "fpga", "pcie", "afe", "adc", "adc-start", "first-frame", "cycle", "census"];
const DEFAULT_UNTIL: &str = "adc";

/// The steps `--until until` runs, in order: those up to the named one, but `census` runs its own supply cycles, so
/// with it the `cycle` step is left out; `afe` runs only with `--until afe`, `adc-start` or `first-frame`, `adc-start`
/// only with `--until adc-start` or `first-frame`, and `first-frame` only as the last step. None for a name that is no
/// step.
fn steps_for(until: &str) -> Option<Vec<&'static str>> {
    let last = STEPS.iter().position(|s| *s == until)?;
    let acquires = until == "first-frame";
    let keep = |s: &&str| {
        !(until == "census" && *s == "cycle")
            && (*s != "afe" || until == "afe" || until == "adc-start" || acquires)
            && (*s != "adc-start" || until == "adc-start" || acquires)
            && (*s != "first-frame" || acquires)
            && !(acquires && (*s == "cycle" || *s == "census"))
    };
    Some(STEPS[..=last].iter().copied().filter(keep).collect())
}

/// The options of a run, checked (`options`).
struct Opts<'a> {
    channel: ff::SingleChannel,
    code: u32,
    until: &'a str,
    plan: Vec<&'static str>,
    twice: bool,
    values: bool,
    settings: Option<(ff::Settings, usize)>,
    overrides: ff::Overrides,
    repeat: usize,
    line_check_us: u64,
}

/// The options of `args`, each checked against the others; Err with the exit code after the message is printed.
fn options(args: &[String]) -> Result<Opts<'_>, i32> {
    let fail = |m: String| {
        eprintln!("oos-fpgad bringup: {}", m);
        2
    };
    let code = super::opt(args, "--hw-code").and_then(|c| c.parse::<u32>().ok()).ok_or_else(|| {
        fail(
            "--hw-code N is needed: the hardware code tools/mho-check.py reported under the stock system (3 on every \
              unit so far)"
                .into(),
        )
    })?;
    let until = super::opt(args, "--until").unwrap_or(DEFAULT_UNTIL);
    let plan = steps_for(until).ok_or_else(|| fail(format!("--until takes one of {:?}", STEPS)))?;
    let twice = args.iter().any(|a| a == "--census-twice");
    let values = args.iter().any(|a| a == "--values");
    if values && !["afe", "adc-start", "first-frame"].contains(&until) {
        return Err(fail("--values needs --until afe, adc-start or first-frame".into()));
    }
    let settings = first_frame_settings(args, until == "first-frame").map_err(fail)?;
    let channel = if until == "first-frame" {
        first_frame_channel(args).map_err(fail)?
    } else {
        ff::SingleChannel::Ch1
    };
    let overrides = afe_overrides(args, until == "first-frame", channel).map_err(fail)?;
    if twice && until != "census" {
        return Err(fail("--census-twice needs --until census".into()));
    }
    let repeat = match super::opt(args, "--repeat").map(|n| n.parse::<usize>()) {
        None => 0,
        Some(Ok(n)) if (1..=MAX_REPEAT).contains(&n) && until == "adc-start" => n,
        Some(_) => {
            return Err(fail(format!("--repeat N takes 1 to {} restarts and needs --until adc-start", MAX_REPEAT)))
        }
    };
    let limit = adc_start::LINE_CHECK_LIMIT_US / 1_000_000;
    let line_check_us = match super::opt(args, "--line-check-seconds").map(|n| n.parse::<u64>()) {
        None => 0,
        Some(Ok(n)) if (1..=limit).contains(&n) && ["adc-start", "first-frame"].contains(&until) => n * 1_000_000,
        Some(_) => {
            return Err(fail(format!(
                "--line-check-seconds N takes 1 to {} seconds and needs --until adc-start or first-frame",
                limit
            )))
        }
    };
    Ok(Opts { code, until, plan, twice, values, settings, overrides, repeat, line_check_us, channel })
}

fn first_frame_channel(args: &[String]) -> Result<ff::SingleChannel, String> {
    use oos_hal::mho::start_inputs;
    if args.iter().filter(|arg| *arg == "--channel").count() > 1 {
        return Err("--channel given twice".into());
    }
    if let Some(ch) = super::opt(args, "--channel") {
        start_inputs::channel(ch)
    } else {
        Ok(start_inputs::read()?.trigger())
    }
}

/// What the dry run says the steps beyond `pcie` would do.
fn beyond(cycles: bool, acquires: bool, starts_adcs: bool, front_ends: bool) -> &'static str {
    if cycles {
        ", then switches the ADCs' and front ends' supplies off for 1 s and on again, as the stock low-power mode does, \
         and writes the clock chip again (twice with --census-twice)"
    } else if acquires {
        ", then sets the four front ends up and starts the ADCs as `--until adc-start` does, then takes the first \
         acquisition: CH4 at 1 MOhm, DC, 50 mV/div, 200 us/div, 10k points, an edge trigger on CH4 (sets CH4's front end \
         and gear lines, the trigger and the acquisition registers from OOS's formulas and the unit's calibration, \
         reads every ADC register but the OTP group right after the ADC channel mode, census 4), one Single, then \
         continuous Run, each frame read over the card-to-host stream and saved under /tmp"
    } else if starts_adcs {
        ", then sets the four front ends up as the stock start does (each chip's efuse read twice), reads both ADCs, and \
         starts the ADCs as the stock start does: OOS's own bootstrap (the OTP control group exactly as stock writes \
         it), the processing bootstrap and the DDR readiness test, the mode-0 corrections from cal_adc.hex, the \
         SYNC-delay scan, the data-line training, OOS's check of every line at its tap, the core alignment twice and \
         QADC; then reads every ADC register but the OTP group; no acquisition is armed. With --repeat N it then \
         restarts N times, each restart switching the ADCs' and front ends' supplies off for 1 s and on again as the \
         stock low-power mode does, writing the clock chip again and repeating the front ends' set-up and the ADC start"
    } else if front_ends {
        ", then sets the four front ends up as the stock start does, from OOS's own image, each chip's efuse read twice \
         through its register 0 (the stock start's read, which writes no efuse) and its correction words; nothing of the \
         ADCs"
    } else {
        ""
    }
}

/// The starts' spread and the S4 criteria printed; 1 when restarts ran and a criterion is unmet, else 0.
fn report_starts(starts: &[adc_start::Summary], repeat: usize) -> i32 {
    for l in adc_start::spread_lines(starts) {
        println!("bringup: {}", l);
    }
    let (line, met) = adc_start::criteria(starts);
    println!("bringup: {}", line);
    if !met && repeat > 0 {
        println!("bringup: S4 criteria not met (above)");
        return 1;
    }
    0
}

pub(super) fn run(args: &[String]) -> i32 {
    let Opts { code, until, plan, twice, values, settings, overrides, repeat, line_check_us, channel } = match options(args) {
        Ok(o) => o,
        Err(c) => return c,
    };
    let (Some(table), Some(image)) = (b::clock_table(code), acq::fpga_image(code)) else {
        eprintln!("oos-fpgad bringup: no clock table or FPGA image is known for hardware code {}", code);
        return 2;
    };
    println!("bringup: hardware code {} (given), FPGA image {}", code, image);
    let (words, source) = match clock_source(code, super::opt(args, "--clock-table"), table) {
        Ok(t) => t,
        Err(e) => {
            println!("bringup: clock FAILED: {}", e);
            return 1;
        }
    };
    // the board's lock before the first line is requested (the straps): another driver's run is never touched
    let Some(_lock) = super::take_board("oos-fpgad bringup", "bringup: refused") else { return 2 };
    let straps = straps();
    let cycles = plan.contains(&"cycle") || plan.contains(&"census");
    if cycles || repeat > 0 {
        if let Err(e) = b::check_cycle_code(code, straps) {
            println!("bringup: the supply cycle is refused: {}; nothing switched on or written", e);
            return 2;
        }
    }
    let front_ends = plan.contains(&"afe");
    if front_ends {
        if let Err(e) = afe_init::check_code(code, straps) {
            println!("bringup: the front ends' set-up is refused: {}; nothing switched on or written", e);
            return 2;
        }
    }
    let starts_adcs = plan.contains(&"adc-start");
    let acquires = plan.contains(&"first-frame");
    let inputs = if acquires {
        match first_frame_inputs(super::opt(args, "--model"), &[calfiles::DATA_DIR, calfiles::DEFAULT_DIR], channel) {
            Ok((c, from)) => {
                println!("bringup: the first acquisition's calibration: {}", from);
                Some(c)
            }
            Err(e) => {
                println!("bringup: the first acquisition is refused: {}; nothing switched on or written", e);
                return 2;
            }
        }
    } else {
        None
    };
    let cal = if starts_adcs {
        match cal_adc(&[calfiles::DATA_DIR, calfiles::DEFAULT_DIR]) {
            Ok((m, from)) => {
                println!("bringup: {}: passed, its mode-0 fields within their ranges", from);
                Some(m)
            }
            Err(e) => {
                println!("bringup: the ADC start is refused: {}; nothing switched on or written", e);
                return 2;
            }
        }
    } else {
        None
    };
    if !args.iter().any(|a| a == "--yes") {
        println!("bringup: steps {}", plan.join(", "));
        println!(
            "bringup: this switches on the acquisition board's supplies and writes its clock chip and FPGA (volatile: \
             all of it is gone at power-off){}. Run again with --yes to go on.",
            beyond(cycles, acquires, starts_adcs, front_ends)
        );
        if line_check_us > 0 {
            println!(
                "bringup: --line-check-seconds: in each ADC start the line check (the test pattern, each line at its \
                 tap) is repeated for {} s and its failed judgements of the training pattern counted, before the core \
                 alignment",
                line_check_us / 1_000_000
            );
        }
        return 0;
    }
    if !super::forget_handover("bringup: refused") {
        return 2;
    }
    let starts = std::cell::RefCell::new(Vec::new());
    let started = std::cell::RefCell::new(None);
    let chips = std::cell::RefCell::new(Vec::new());
    let start_adcs = || {
        let m = cal.as_ref().ok_or("no cal_adc.hex was read")?;
        let mut io = AdcIo::open().map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
        adc_start_step(&mut io, m, values, line_check_us, &mut starts.borrow_mut(), &mut started.borrow_mut())
    };
    let set_up_afe = || {
        *chips.borrow_mut() = afe(&mut afe_init::GpioBus::open()?, values)?;
        Ok(())
    };
    let acquire = || {
        let c = inputs.as_ref().ok_or("no calibration was read")?;
        let s = settings.as_ref().ok_or("no settings")?;
        let afe = chips.borrow().get(channel.index()).map(|c: &afe_init::Chip| c.words)
            .ok_or_else(|| format!("CH{} was not set up", channel.index() + 1))?;
        let mut state = started.borrow_mut().take().ok_or("the ADC start left no state")?;
        first_frame_step(c, s, &mut state, &afe, values, &overrides)
    };
    let steps: [Stage; 10] = [
        ("power", &|| power(&[b::line::ADC_POWER, b::line::AFE_POWER])),
        ("clock", &|| clock(&words, &source)),
        ("fpga", &|| power(&[b::line::FPGA_POWER]).and_then(|_| fpga(image))),
        ("pcie", &pcie),
        ("afe", &set_up_afe),
        ("adc", &|| adc(code, starts_adcs)),
        ("adc-start", &start_adcs),
        ("first-frame", &acquire),
        ("cycle", &|| cycle(&mut Hw::open(&words, &source)?, code).map(|_| ())),
        ("census", &|| census(&mut Hw::open(&words, &source)?, twice, code)),
    ];
    let mut failed = steps.iter().filter(|(n, _)| plan.contains(n)).find_map(|(name, step)| {
        println!("---- {}", name);
        step().err().map(|e| println!("bringup: {} FAILED: {}", name, e))
    });
    if failed.is_none() && repeat > 0 {
        let mut hw: Option<Hw> = None;
        let restart = |i: usize| -> Result<(), String> {
            println!("---- restart {} of {}: cycle", i, repeat);
            let hw = match &mut hw {
                Some(h) => h,
                None => hw.insert(Hw::open(&words, &source).map_err(|e| format!("{}; {}", e, b::POWER_OFF))?),
            };
            cycle(hw, code).map_err(|e| format!("cycle: {}; {}", e, b::POWER_OFF))?;
            println!("---- restart {} of {}: afe", i, repeat);
            afe(&mut afe_init::GpioBus::open().map_err(|e| format!("{}; {}", e, b::POWER_OFF))?, values)?;
            println!("---- restart {} of {}: adc", i, repeat);
            adc(code, true).map_err(|e| format!("adc: {}; {}", e, b::POWER_OFF))?;
            println!("---- restart {} of {}: adc-start", i, repeat);
            start_adcs()
        };
        failed = restarts(repeat, restart);
    }
    let criteria = if starts_adcs && !acquires { report_starts(&starts.borrow(), repeat) } else { 0 };
    if failed.is_some() || criteria != 0 {
        return 1;
    }
    println!(
        "bringup: done up to {}{}",
        until,
        if repeat > 0 { format!(" and {} restarts", repeat) } else { String::new() }
    );
    0
}

/// The most restarts `--repeat` takes in one run.
const MAX_REPEAT: usize = 50;

/// Restarts 1 to `n` with `restart(i)` (which opens the board the supply cycles drive at the first and holds it for the
/// rest, so the supply lines stay taken, `Supplies`); the first that fails ends them: Some(()) after its failure is
/// printed, None when all ran.
fn restarts(n: usize, mut restart: impl FnMut(usize) -> Result<(), String>) -> Option<()> {
    (1..=n).find_map(|i| restart(i).err().map(|e| println!("bringup: restart {} of {} FAILED: {}", i, n, e)))
}

/// The hardware code straps as they read (inputs only), printed, and the code they give (`bringup::strap_code`); None
/// when one of them could not be read.
pub(super) fn straps() -> Option<u32> {
    let read: Vec<Result<bool, String>> =
        b::line::HD_CODE.iter().map(|n| Line::input(n).and_then(|l| l.get()).map_err(|e| e.to_string())).collect();
    let v: Vec<String> =
        read.iter().map(|r| r.as_ref().map_or_else(|e| format!("? ({})", e), |l| (*l as u8).to_string())).collect();
    let levels: Option<Vec<bool>> = read.into_iter().map(Result::ok).collect();
    let code = levels.and_then(|l| <[bool; 4]>::try_from(l).ok()).map(b::strap_code);
    let what = code.map_or("not known: a strap could not be read".to_string(), |c| format!("hardware code {}", c));
    println!("bringup: straps hd_code0..3 = {} ({})", v.join(" "), what);
    code
}

/// Switches the named supplies on, in order, 100 ms apart (the stock script writes them one after the other).
pub(super) fn power(lines: &[&str]) -> Result<(), String> {
    for n in lines {
        let l = Line::output(n, true).map_err(|e| e.to_string())?;
        drop(l); // the line keeps its level
        println!("bringup: {} = 1", n);
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The clock chip's 3-wire bus, driven bit by bit, and its `sysref_reset` line.
struct Pll {
    sclk: Line,
    cs: Line,
    sdio: Option<Line>,
    sysref: Line,
}

impl Pll {
    fn open() -> Result<Pll, String> {
        let e = |e: std::io::Error| e.to_string();
        Ok(Pll {
            sclk: Line::output(b::line::PLL_SCLK, false).map_err(e)?,
            cs: Line::output(b::line::PLL_CS, true).map_err(e)?,
            sdio: Some(Line::output(b::line::PLL_SDIO, false).map_err(e)?),
            // the line the stock system leaves at 0 while the clock runs
            sysref: Line::output(b::line::SYSREF_RESET, false).map_err(e)?,
        })
    }

    /// `sysref_reset` 1, `SYSREF_PULSE_US`, 0: what the stock start sends before the table.
    fn sysref_pulse(&self) -> Result<(), String> {
        let e = |e: std::io::Error| format!("{}: {}", b::line::SYSREF_RESET, e);
        self.sysref.set(true).map_err(e)?;
        std::thread::sleep(Duration::from_micros(b::SYSREF_PULSE_US));
        self.sysref.set(false).map_err(e)
    }

    fn clock_out(&self, bits: &[bool]) -> std::io::Result<()> {
        for &bit in bits {
            if let Some(d) = &self.sdio {
                d.set(bit)?;
            }
            self.sclk.set(true)?;
            self.sclk.set(false)?;
        }
        Ok(())
    }

    fn write(&self, word: u32) -> std::io::Result<()> {
        self.cs.set(false)?;
        let r = self.clock_out(&b::frame_bits(word));
        let c = self.cs.set(true);
        r.and(c)
    }

    /// A read: 16 bits out, then the data line turns to an input for 8 bits, each read before its rising edge.
    fn read(&mut self, addr: u16) -> Result<u8, String> {
        let e = |e: std::io::Error| e.to_string();
        self.cs.set(false).map_err(e)?;
        let out = self.clock_out(&b::frame_bits(b::read_word(addr))[..16]);
        drop(self.sdio.take());
        let r = out.and_then(|_| Line::input(b::line::PLL_SDIO)).and_then(|d| {
            let mut v = 0u8;
            for _ in 0..8 {
                v = v << 1 | d.get()? as u8;
                self.sclk.set(true)?;
                self.sclk.set(false)?;
            }
            Ok(v)
        });
        let c = self.cs.set(true);
        self.sdio = Some(Line::output(b::line::PLL_SDIO, false).map_err(e)?);
        c.map_err(e)?;
        r.map_err(e)
    }
}

/// The clock table to write and what it is: the file given with `--clock-table` (it must read and parse); else for
/// hardware code 3 and up OOS's own table (hal/src/mho/lmk04826.rs), after the unit's table was read and compared with
/// it register by register (counts and the registers whose difference is not documented, no values); for codes 1 and
/// 2 the unit's own table, as OOS's covers code 3 and up only. Any error (the unit's file missing, unreadable or
/// malformed, or a difference beyond the documented ones) stops the bring-up before anything is switched on.
pub(super) fn clock_source(code: u32, given: Option<&str>, table: &str) -> Result<(Vec<u32>, String), String> {
    use oos_hal::mho::lmk04826 as lmk;
    if let Some(f) = given {
        return Ok((super::clocktable::unit_table(f)?, format!("the table {} (given)", f)));
    }
    let unit = format!("{}/{}", b::CLOCK_DIR, table);
    let own = (3..=11).contains(&code);
    let needed = if own { "for the comparison" } else { "on this hardware code" };
    let words =
        super::clocktable::unit_table(&unit).map_err(|e| format!("the unit's table, needed {}: {}", needed, e))?;
    if !own {
        return Ok((words, format!("the unit's table {} (OOS's own is for hardware code 3 and up)", unit)));
    }
    if !super::clocktable::report(&unit, &words, false, &mut std::io::stdout()) {
        return Err(format!(
            "the unit's table differs from OOS's beyond the documented differences (above); nothing switched on or \
             written. `--clock-table {}` writes the unit's table instead",
            unit
        ));
    }
    Ok((lmk::table(), "OOS's own table (hal/src/mho/lmk04826.rs)".into()))
}

/// The sample clock from the unit's table `table` in `b::CLOCK_DIR` (mho-start).
pub(super) fn clock_file(table: &str) -> Result<(), String> {
    let path = format!("{}/{}", b::CLOCK_DIR, table);
    clock(&super::clocktable::unit_table(&path)?, &path)
}

/// The sample clock: the chip's five ID registers first (a wrong bus, line or chip stops here, before anything is
/// written), the `sysref_reset` pulse, the table `words` (`source` says which) with register 0 keeping the 3-wire
/// mode, then the ID again and the PLL2 lock read-back; the step fails unless both are as an LMK04826 with a locked
/// PLL2 reads them.
pub(super) fn clock(words: &[u32], source: &str) -> Result<(), String> {
    println!("bringup: {}: {} register words", source, words.len());
    let mut pll = Pll::open()?;
    let id = |pll: &mut Pll| -> Result<Vec<u8>, String> {
        let mut v = Vec::new();
        for (a, what, _) in b::ID_REGS {
            let x = pll.read(a)?;
            println!("bringup: clock chip {:#05x} {} = {:#04x}", a, what, x);
            v.push(x);
        }
        Ok(v)
    };
    b::check_id(&id(&mut pll)?).map_err(|e| format!("{}: nothing written to it", e))?;
    pll.sysref_pulse()?;
    println!("bringup: {} = 1 for {} us, then 0", b::line::SYSREF_RESET, b::SYSREF_PULSE_US);
    let mut cleared = 0;
    for (i, w) in words.iter().enumerate() {
        let c = b::chip_word(*w);
        cleared += (c != *w) as usize;
        pll.write(c).map_err(|e| e.to_string())?;
        if i == 0 {
            // the first word is the chip's reset (R0): let it settle
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    println!(
        "bringup: {} words written; {} of them register 0 with SPI_3WIRE_DIS (bit 4) cleared, as the stock start does",
        words.len(),
        cleared
    );
    std::thread::sleep(Duration::from_millis(100));
    b::check_id(&id(&mut pll)?).map_err(|e| format!("after the table: {} (the read-back over the 3-wire bus)", e))?;
    let (r15f, r16e) = (pll.read(b::PLL1_LD_MUX)?, pll.read(b::PLL2_LD_MUX)?);
    let locked = b::pll2_lock(pll.read(b::PLL2_LOCK)?, r15f, r16e)?;
    println!("bringup: {}", locked);
    Ok(())
}

/// The line's level for the log: 0 or 1, `?` when it cannot be read.
fn level(l: &Line) -> String {
    l.get().map_or_else(|e| format!("? ({})", e), |v| (v as u8).to_string())
}

/// Waits up to `ms` for line `l` to read `level` (a line that cannot be read waits until the time is up).
fn wait(l: &Line, level: bool, ms: u64) -> bool {
    let t = Instant::now();
    while l.get().ok() != Some(level) {
        if t.elapsed() > Duration::from_millis(ms) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

/// The FPGA in slave serial mode (Xilinx UG470): PROGRAM_B low, INIT_B high again, the bitstream over spi5, then
/// DONE. Then the 5 s the stock script waits.
pub(super) fn fpga(image: &str) -> Result<(), String> {
    use std::io::Write;
    let path = format!("{}/{}", b::FPGA_DIR, image);
    let file = std::fs::read(&path).map_err(|e| format!("{}: {}", path, e))?;
    let (part, data) = b::bit_payload(&file).map_err(|e| format!("{}: {}", path, e))?;
    println!("bringup: {} for part {:?}, {} bytes", path, part, data.len());
    let e = |e: std::io::Error| e.to_string();
    // a second run: the FPGA must not reconfigure behind a bound endpoint
    crate::pcie::pcie_down().map_err(e)?;
    let init = Line::input(b::line::INIT_B).map_err(e)?;
    let done = Line::input(b::line::DONE).map_err(e)?;
    println!("bringup: before: INIT_B {} DONE {}", level(&init), level(&done));
    let prog = Line::output(b::line::PROGRAM_B, false).map_err(e)?;
    std::thread::sleep(Duration::from_millis(1));
    if !wait(&init, false, 100) {
        println!("bringup: INIT_B did not go low with PROGRAM_B low (going on)");
    }
    prog.set(true).map_err(e)?;
    if !wait(&init, true, 1000) {
        return Err("INIT_B stayed low after PROGRAM_B: the FPGA is not ready for its image (supply?)".into());
    }
    let mut spi = std::fs::OpenOptions::new()
        .write(true)
        .open(b::FPGA_SPI)
        .map_err(|e| format!("{}: {} (spidevs here: {})", b::FPGA_SPI, e, spidevs()))?;
    let t = Instant::now();
    for c in data.chunks(b::SPI_CHUNK) {
        spi.write_all(c).map_err(|e| format!("{}: {}", b::FPGA_SPI, e))?;
    }
    println!(
        "bringup: image sent in {:.1} s; INIT_B {} DONE {}",
        t.elapsed().as_secs_f32(),
        level(&init),
        level(&done)
    );
    // extra clocks for the start-up sequence
    let _ = spi.write_all(&[0xff; 64]);
    if !wait(&done, true, 1000) {
        return Err(format!("DONE stayed low (INIT_B {}: low means a CRC error in the stream)", level(&init)));
    }
    println!("bringup: DONE high, waiting 5 s as the stock system does");
    std::thread::sleep(Duration::from_secs(5));
    Ok(())
}

/// The spidevs there are and the controller each belongs to (spi5 of the RK3399 is ff200000.spi), for the error when
/// the FPGA's port is missing.
fn spidevs() -> String {
    let Ok(dir) = std::fs::read_dir("/sys/class/spidev") else {
        return "none".into();
    };
    let mut v: Vec<String> = dir
        .flatten()
        .map(|e| {
            // .../ff200000.spi/spi_master/spi2/spi2.0: the first ancestor named *.spi is the controller
            let dev = std::fs::canonicalize(e.path().join("device")).unwrap_or_default();
            let ctl = dev
                .ancestors()
                .filter_map(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .find(|n| n.ends_with(".spi"))
                .unwrap_or_else(|| "?".into());
            format!("{} on {}", e.file_name().to_string_lossy(), ctl)
        })
        .collect();
    v.sort();
    if v.is_empty() {
        "none".into()
    } else {
        v.join(", ")
    }
}

/// PCIe host and xdma (the helper of the DHO800/DHO900, with its retries), then the first registers.
pub(super) fn pcie() -> Result<(), String> {
    use oos_hal::dho::bus::Bus;
    let mut bar = crate::pcie::pcie_up().map_err(|e| e.to_string())?;
    let id = std::fs::read_to_string("/sys/bus/pci/devices/0000:01:00.0/device").unwrap_or_default();
    println!("bringup: PCIe endpoint 0000:01:00.0, device {}", id.trim());
    for (off, name) in b::FIRST_READS {
        println!("bringup: {:#06x} {} = {:#010x}", off, name, bar.rd(off));
    }
    Ok(())
}

/// The FPGA's clock meter and the ADCs through the FPGA's SPI bridge, read only (nothing is written to an ADC
/// register): the ADC clock count (`bringup::ADC_CLOCK_COUNT`, a ratio of two clocks) and what it says for hardware code
/// `code`, then registers `ADC_READ_REGS` of ADC 0 and ADC 1 as raw words, each with whether the bridge marked it valid.
/// The step fails when the meter never latched or reads a wrong ratio (`bringup::check_clock_meter`), after the reads,
/// which tell a silent bridge from a missing clock; or when no read came back valid. Before the ADC start
/// (`before_start`) every read must be valid (`adc_start::check_prerequisite`), and a failure says to power off.
pub(super) fn adc(code: u32, before_start: bool) -> Result<(), String> {
    let mut bar = crate::pcie::pcie_up().map_err(|e| e.to_string())?;
    let meter = clock_meter(&mut bar, code);
    let reads = read_both(&mut bar, "raw")?;
    meter?;
    if valid(&reads) == 0 {
        return Err("no read came back marked valid (bit 16 of 0x3004): the bridge or the ADCs did not answer".into());
    }
    if before_start {
        adc_start::check_prerequisite(&reads).map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
    }
    Ok(())
}

/// The clock meter's word, printed with what it says for hardware code `code` (`bringup::check_clock_meter`).
fn clock_meter(bar: &mut impl oos_hal::dho::bus::Bus, code: u32) -> Result<(), String> {
    let count = bar.rd(b::ADC_CLOCK_COUNT);
    println!("bringup: {:#06x} ADC clock count = {}", b::ADC_CLOCK_COUNT, count);
    match b::check_clock_meter(code, count) {
        Ok(m) => {
            println!("bringup: {}", m);
            Ok(())
        }
        Err(e) => {
            println!("bringup: clock meter FAILED: {}", e);
            Err(e)
        }
    }
}

/// Registers `ADC_READ_REGS` of both ADCs, printed as raw words under `label`: the reads, ADC 0's then ADC 1's.
fn read_both(bar: &mut impl oos_hal::dho::bus::Bus, label: &str) -> Result<Vec<(u32, u32)>, String> {
    let mut all = Vec::new();
    for a in 0..2 {
        let reads = read_regs(bar, a, b::ADC_READ_REGS)?;
        let seen: Vec<String> = reads.iter().map(|&(r, w)| b::read_token(r, w)).collect();
        if !quiet() {
            println!("bringup: ADC {} {}: {}", a, label, seen.join(" "));
        }
        all.extend(reads);
    }
    println!("bringup: {} of {} reads valid", valid(&all), all.len());
    Ok(all)
}

/// How many of `reads` came back valid.
fn valid(reads: &[(u32, u32)]) -> usize {
    reads.iter().filter(|(_, w)| b::bridge_value(*w).is_some()).count()
}

/// Read transfers through the FPGA's SPI bridge for registers `regs` of ADC `adc`, nothing written to an ADC register:
/// each register with the bridge's whole answer word (`bringup::bridge_value` takes its data when valid).
fn read_regs(
    bar: &mut impl oos_hal::dho::bus::Bus,
    adc: u32,
    regs: impl IntoIterator<Item = u32>,
) -> Result<Vec<(u32, u32)>, String> {
    regs.into_iter().map(|r| Ok((r, read_reg(bar, adc, r)?))).collect()
}

/// One read transfer through the FPGA's SPI bridge for register `reg` of ADC `adc`: the bridge's whole answer word.
fn read_reg(bar: &mut impl oos_hal::dho::bus::Bus, adc: u32, reg: u32) -> Result<u32, String> {
    let words =
        acq::adc_read(adc, reg).ok_or_else(|| format!("no read transfer for ADC {} register {:#04x}", adc, reg))?;
    for (off, w) in words {
        bar.wr(off, w);
        std::thread::sleep(Duration::from_micros(acq::ADC_SPI_WAIT_US));
    }
    Ok(bar.rd(acq::ADC_SPI_READ))
}

/// The front ends' set-up (`afe_init::set_up_all`), CH1 to CH4, each completely before the next, on `bus` alone (no
/// ADC transaction, no FPGA register): register 0 of each chip read and reported first, then per chip the efuse read twice, the two
/// compared and the correction words written, a line per chip that passed (counts; the efuse words only with
/// `values`); then register 0 of each chip again, reported. The first chip that fails ends the step, before its
/// correction words, with no set-up write to the chips after it; every failed access ends with `bringup::POWER_OFF`.
pub(super) fn afe(bus: &mut impl afe_init::Bus, values: bool) -> Result<Vec<afe_init::Chip>, String> {
    let before = statuses(bus).map_err(|e| format!("{}, before any set-up write; {}", e, b::POWER_OFF))?;
    println!("bringup: front ends' register 0 before: {}", afe_init::status_line(&before, values));
    println!(
        "bringup: OOS's own image: {} fields named, {} carried from the stock image in the efuse read's selection \
         registers, {} at the stock image's value with their meaning unknown, {} stock placeholders the efuse replaces",
        count(afe_init::Class::Named),
        count(afe_init::Class::Carried),
        count(afe_init::Class::Stock),
        count(afe_init::Class::Efuse)
    );
    let chips = afe_init::set_up_all(bus, |chip| println!("bringup: {}", afe_init::chip_line(chip, values))).map_err(
        |(c, e)| {
            let rest = if c + 1 < afe_init::CHIPS {
                format!("; no set-up write to CH{} to CH{}", c + 2, afe_init::CHIPS)
            } else {
                String::new()
            };
            format!(
                "front end CH{}: {}{}; the front ends are partly set up (a failed access can leave CH{}'s efuse read \
             selected); {}",
                c + 1,
                e,
                rest,
                c + 1,
                b::POWER_OFF
            )
        },
    )?;
    let after = statuses(bus).map_err(|e| format!("{}, after the four set-ups; {}", e, b::POWER_OFF))?;
    println!("bringup: front ends' register 0 after: {}", afe_init::status_line(&after, values));
    println!("bringup: {} of {} front ends set up", afe_init::CHIPS, afe_init::CHIPS);
    Ok(chips)
}

/// Register 0 of each front end, CH1 first.
fn statuses(bus: &mut impl afe_init::Bus) -> Result<Vec<u16>, String> {
    (0..afe_init::CHIPS)
        .map(|c| bus.read(c, afe_init::STATUS_REG).map_err(|e| format!("CH{} register 0: {}", c + 1, e)))
        .collect()
}

/// How many fields of OOS's front-end image are of class `class`, its registers 6 and 7 included.
fn count(class: afe_init::Class) -> usize {
    let all = afe_init::IMAGE.iter().chain(&afe_init::REG6_FIELDS).chain(&afe_init::REG7_FIELDS);
    all.filter(|f| f.class == class).count()
}

/// The unit's `cal_adc.hex` from the first of `dirs` where it passes its checks (the stock system tries
/// `/rigol/data`, then `/rigol/data/default`), its mode-0 fields checked against their ranges
/// (`adc_start::mode0`): the fields and where they came from. Err names each file and why it failed, never a value.
pub(super) fn cal_adc(dirs: &[&str]) -> Result<(adc_start::Mode0, String), String> {
    let file = calfiles::FILES.iter().find(|f| f.name == "cal_adc.hex").ok_or("no cal_adc.hex in calfiles::FILES")?;
    let mut why = Vec::new();
    for d in dirs {
        let path = format!("{}/{}", d, file.name);
        match std::fs::read(&path) {
            Ok(bytes) => match calfiles::check(file, &bytes) {
                Ok(c) => return adc_start::mode0(c.payload).map(|m| (m, path)),
                Err(e) => why.push(format!("{}: {}", path, e)),
            },
            Err(e) => why.push(format!("{}: {}", path, e)),
        }
    }
    Err(format!("no cal_adc.hex passed ({})", why.join("; ")))
}

/// The ADC start's access to the FPGA: the register window, waits, a monotonic clock.
pub(super) struct AdcIo {
    bar: oos_hal::dho::bus::Bar1,
    t0: Instant,
}

impl AdcIo {
    pub(super) fn open() -> Result<AdcIo, String> {
        Ok(AdcIo { bar: crate::pcie::pcie_up().map_err(|e| e.to_string())?, t0: Instant::now() })
    }
}

impl oos_hal::dho::bus::Bus for AdcIo {
    fn wr(&mut self, off: u32, v: u32) {
        self.bar.wr(off, v)
    }
    fn rd(&mut self, off: u32) -> u32 {
        self.bar.rd(off)
    }
}

impl adc_start::Io for AdcIo {
    fn sleep_us(&mut self, us: u64) {
        std::thread::sleep(Duration::from_micros(us));
    }
    fn now_us(&mut self) -> u64 {
        self.t0.elapsed().as_micros() as u64
    }
}

/// The ADC start (`adc_start::run_with`, the line check repeated for `line_check_us` when above 0) with the mode-0
/// fields `m`, its report printed (`adc_start::report_lines`), then
/// census 3 of both ADCs, compared with the words the start wrote (`adc_start::after_start`, counts and the registers
/// that differ, no words). A failure of the start ends the step with `bringup::POWER_OFF`; so does a census read not
/// valid. The start's summary goes to `starts` (also of a start that failed), for the S4 criteria.
pub(super) fn adc_start_step(
    io: &mut impl adc_start::Io,
    m: &adc_start::Mode0,
    values: bool,
    line_check_us: u64,
    starts: &mut Vec<adc_start::Summary>,
    started: &mut Option<(adc_start::Shadows, adc_start::Fpga)>,
) -> Result<(), String> {
    let [named, stock, zero, otp] = adc_start::counts();
    println!(
        "bringup: OOS's own ADC bootstrap: 110 words to both ADCs in the stock start's order, raw: {} named, {} at the \
         stock value (G-ACQ-1), {} stock value 0, {} the OTP control group exactly as stock writes it (G-ACQ-11); \
         then its tail (registers 0, 9, 8)",
        named, stock, zero, otp
    );
    if line_check_us > 0 {
        println!(
            "bringup: the line check is repeated for {} s and its failed judgements of the training pattern counted \
             (--line-check-seconds: the test pattern, before the core alignment)",
            line_check_us / 1_000_000
        );
    }
    let (report, result) = adc_start::run_with(io, m, line_check_us);
    // quiet: the counts' line alone (the first)
    for l in adc_start::report_lines(&report, values).into_iter().take(if quiet() { 1 } else { usize::MAX }) {
        println!("bringup: {}", l);
    }
    if let Err(e) = result {
        starts.push(adc_start::summary(&report, false, false));
        return Err(format!("{}; {}", e, b::POWER_OFF));
    }
    println!("bringup: ADC start done: the ADCs in data mode 4 with the taps, the alignment and QADC; nothing armed");
    println!("bringup: {}", b::status_bits_line());
    census_header(3, "after the ADC start");
    let census = adc_start::census_after(io).and_then(|reads| census_report(3, &reads).map(|_| reads));
    starts.push(adc_start::summary(&report, census.is_ok(), census.is_ok()));
    let reads = census.map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
    let c = adc_start::after_start(&report.shadows.written, &reads)?;
    println!("bringup: {}", against_written(3, &c));
    if let Some(s) = starts.last() {
        adc_start::start_ok(s).map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
    }
    *started = Some((report.shadows.clone(), report.fpga));
    Ok(())
}

/// A census against the words written (`adc_start::after_start`), for the log: counts and the registers that differ.
fn against_written(pass: u32, c: &adc_start::AfterStart) -> String {
    format!(
        "census {} against the words written: {} of {} registers written and not live read as written ({} live, {} \
         not written; the status bits and the bits known to read otherwise left out){}",
        pass,
        c.equal,
        c.equal + c.differ.len(),
        c.live,
        c.not_written,
        if c.differ.is_empty() { String::new() } else { format!("; differ: {}", c.differ.join(", ")) }
    )
}

/// The first acquisition's settings from `--offset-mv`, `--level-mv` (the vertical offset and the trigger level at
/// CH4's input, whole mV, default 0: the traced case; within the first target's limits, `first_frame::check_settings`),
/// `--auto-sweep` (AUTO instead of NORMAL) and `--frames` (the Run's frames, 1 to 100, default 10), None without
/// `--until first-frame` (where the options are refused).
fn first_frame_settings(args: &[String], acquires: bool) -> Result<Option<(ff::Settings, usize)>, String> {
    let given = ["--offset-mv", "--level-mv", "--frames", "--auto-sweep"].iter().any(|o| args.iter().any(|a| a == o));
    if !acquires {
        return if given {
            Err("--offset-mv, --level-mv, --frames and --auto-sweep need --until first-frame".into())
        } else {
            Ok(None)
        };
    }
    let frames = match super::opt(args, "--frames").map(|v| v.parse::<usize>()) {
        None => FIRST_RUN_FRAMES,
        Some(Ok(n)) if (1..=100).contains(&n) => n,
        Some(_) => return Err("--frames takes 1 to 100".into()),
    };
    let sweep = if args.iter().any(|a| a == "--auto-sweep") { ff::Sweep::Auto } else { ff::Sweep::Normal };
    Ok(Some((offset_level(args, sweep, ff::FIRST)?, frames)))
}

/// CH4's offset and the trigger level from `--offset-mv` and `--level-mv` (whole mV at CH4's input, 0 when not given,
/// each at most once), with the sweep `sweep` and CH4's vertical setting `vertical`; Err for a value that is not whole
/// millivolts, an option given twice or a setting outside its limits (`first_frame::check_settings` with the data
/// sheet's offset range of the scale, `nominal_offset_limit_nv`: the record's own limit is checked when it is read).
pub(super) fn offset_level(args: &[String], sweep: ff::Sweep, vertical: ff::Vertical) -> Result<ff::Settings, String> {
    let nv = |k: &str| -> Result<i64, String> {
        if args.iter().filter(|a| *a == k).count() > 1 {
            return Err(format!("{} given twice", k));
        }
        super::opt(args, k).map_or(Ok(0), |v| {
            v.parse::<i64>().map(|mv| mv.saturating_mul(1_000_000)).map_err(|_| format!("{} takes whole millivolts", k))
        })
    };
    let s = ff::Settings { offset_nv: nv("--offset-mv")?, level_nv: nv("--level-mv")?, sweep, vertical };
    ff::check_settings(&s, ff::nominal_offset_limit_nv(s.vertical.scale_nv))?;
    Ok(s)
}

/// The bench overrides of the front-end words from `--afe-words FILE` (`first_frame::parse_overrides`), read and
/// checked before anything is switched on; none without the option, which needs `--until first-frame`.
fn afe_overrides(args: &[String], acquires: bool, channel: ff::SingleChannel) -> Result<ff::Overrides, String> {
    match super::opt(args, "--afe-words") {
        None => Ok(ff::Overrides::default()),
        Some(_) if !acquires => Err("--afe-words needs --until first-frame".into()),
        Some(f) => ff::parse_overrides_for(&std::fs::read_to_string(f).map_err(|e| format!("{}: {}", f, e))?, channel)
            .map_err(|e| format!("{}: {}", f, e)),
    }
}


/// A frame's codes as one line: extremes, mean and standard deviation (for an A/B: a cut input reads a constant).
fn code_stats(codes: &[u16]) -> String {
    let n = codes.len().max(1) as f64;
    let mean = codes.iter().map(|&c| c as f64).sum::<f64>() / n;
    let sd = (codes.iter().map(|&c| (c as f64 - mean).powi(2)).sum::<f64>() / n).sqrt();
    let (lo, hi) = (codes.iter().min().copied().unwrap_or(0), codes.iter().max().copied().unwrap_or(0));
    format!("min {} max {} mean {:.1} sd {:.1}", lo, hi, mean, sd)
}

/// The Run's frames by default.
const FIRST_RUN_FRAMES: usize = 10;
/// Where the first acquisition leaves its raw frames (as read: prefix and words), for the owner.
/// Each run makes a new folder `FRAMES_DIR-<seconds>-<pid>` (refused if it exists, readable by root alone) with the
/// files `single.bin` and `run.bin`.
const FRAMES_DIR: &str = "/tmp/oos-mho-frames";

/// Saves the frames as read (prefix and words) in a new private folder: its path. Err when it cannot be made or a file
/// not written whole.
fn save_frames(base: &str, single: &[ff::Frame], run: &[ff::Frame]) -> Result<String, String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = format!("{}-{}-{}", base, secs, std::process::id());
    std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("{}: {}", dir, e))?;
    for (name, f) in [("single.bin", single), ("run.bin", run)] {
        let path = format!("{}/{}", dir, name);
        let raw: Vec<u8> = f
            .iter()
            .flat_map(|x| x.prefix.iter().copied().chain(x.codes.iter().flat_map(|c| c.to_le_bytes())))
            .collect();
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut h| h.write_all(&raw))
            .map_err(|e| format!("{}: {}", path, e))?;
    }
    Ok(dir)
}

/// The first acquisition's calibration inputs (`first_frame::cal`) from the unit's files, each from the first of `dirs`
/// where it passes its checks, for the model given (`--model`) or the unit's from vendor.bin (refused when only
/// assumed): the inputs and where they came from. Err names each file and why it failed, never a value.
pub(super) fn first_frame_inputs(model: Option<&str>, dirs: &[&str], channel: ff::SingleChannel) -> Result<(ff::Cal, String), String> {
    first_frame_files(model, dirs, &ff::FIRST, channel.index()).map(|(c, what, _, _)| (c, what))
}

/// `first_frame_inputs` for CH4's vertical setting `vertical`, with the model's name and the files read beside what it
/// says.
pub(super) fn first_frame_files(
    model: Option<&str>,
    dirs: &[&str],
    vertical: &ff::Vertical,
    channel: usize,
) -> Result<(ff::Cal, String, String, Vec<String>), String> {
    let c = first_frame_files_for(model, dirs, vertical, channel, false)?;
    Ok((c.first, c.description, c.model, c.paths))
}

pub(super) struct FirstFrameFiles {
    pub first: ff::Cal,
    pub other: Option<ff::Cal>,
    pub description: String,
    pub model: String,
    pub paths: Vec<String>,
}

pub(super) fn first_frame_files_for(
    model: Option<&str>,
    dirs: &[&str],
    vertical: &ff::Vertical,
    channel: usize,
    pair: bool,
) -> Result<FirstFrameFiles, String> {
    let (name, mhz) = match model {
        Some(m) => oos_hal::mho::target::MODEL_TABLE
            .iter()
            .find(|e| e.0.eq_ignore_ascii_case(m))
            .map(|e| (e.0.to_string(), e.1))
            .ok_or("--model takes one of MHO934, MHO954, MHO984, MHO98")?,
        None => {
            let p = oos_hal::model::platform();
            if matches!(p.source, oos_hal::model::Source::Assumed) {
                return Err("the model is only assumed (no readable vendor.bin): give it with --model".into());
            }
            (p.caps.name.clone(), p.caps.rated_bw_mhz)
        }
    };
    let selector = calfiles::model_selector(mhz).ok_or_else(|| format!("no bandwidth selector for {}", name))?;
    let mut from = Vec::new();
    let mut load = |file: &str| -> Result<Vec<u8>, String> {
        let f = calfiles::FILES.iter().find(|f| f.name == file).ok_or_else(|| format!("{}: not a known file", file))?;
        let mut why = Vec::new();
        for d in dirs {
            let path = format!("{}/{}", d, f.name);
            match std::fs::read(&path) {
                Ok(bytes) => match calfiles::check(f, &bytes) {
                    Ok(c) => {
                        from.push(path);
                        return Ok(c.payload.to_vec());
                    }
                    Err(e) => why.push(format!("{}: {}", path, e)),
                },
                Err(e) => why.push(format!("{}: {}", path, e)),
            }
        }
        Err(format!("no {} passed ({})", file, why.join("; ")))
    };
    let v = load("cal_vertical.hex")?;
    let l = load("cal_lsb.hex")?;
    let z = load("cal_afe_zero.hex")?;
    let b = load("cal_afe_bandwidth.hex")?;
    let a = load("cal_adc.hex")?;
    let (c, other) = if pair {
        let [first, second] = ff::pair_books(&v, &l, &z, &b, &a, selector)?;
        (first.cal(vertical)?, Some(second.cal(vertical)?))
    } else {
        (ff::channel_book(&v, &l, &z, &b, &a, selector, channel)?.cal(vertical)?, None)
    };
    let what = format!(
        "model {}, {} (CH{} {} mV/div: bank {} record {})",
        name,
        from.join(", "),
        channel + 1,
        vertical.scale_nv as f64 / 1e6,
        c.selection.bank,
        c.selection.slot
    );
    Ok(FirstFrameFiles { first: c, other, description: what, model: name, paths: from })
}

/// The first acquisition's access to the board: the ADC start's (register window, waits, clock), the front ends' bus,
/// CH4's three gear lines (held for the step), the card-to-host stream.
pub(super) struct FirstIo {
    pub(super) adc: AdcIo,
    pub(super) afe: afe_init::GpioBus,
    pub(super) gear: [Option<[Line; 3]>; 4],
}

/// Gear outputs must fall before any rises, including when the prior code is unknown.
fn gear_order(code: u8) -> [usize; 3] {
    let mut order = [0, 1, 2];
    order.sort_by_key(|&k| code >> k & 1);
    order
}

impl oos_hal::dho::bus::Bus for FirstIo {
    fn wr(&mut self, off: u32, v: u32) {
        self.adc.wr(off, v)
    }
    fn rd(&mut self, off: u32) -> u32 {
        self.adc.rd(off)
    }
}

impl adc_start::Io for FirstIo {
    fn sleep_us(&mut self, us: u64) {
        self.adc.sleep_us(us)
    }
    fn now_us(&mut self) -> u64 {
        self.adc.now_us()
    }
}

impl ff::Io for FirstIo {
    fn afe_write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
        afe_init::Bus::write(&mut self.afe, chip, reg, value)
    }
    /// The gear byte's outputs of channel `chip`: code bit 0 on its select line a, bit 1 on b, bit 2 on c (the gear
    /// byte's bits 4, 5, 6; CH4: GPIO122, 123, 124).
    fn gear(&mut self, chip: usize, code: u8) -> Result<(), String> {
        use acq::afe::{select_name, SELECT_A, SELECT_B, SELECT_C};
        let lines = [SELECT_A[chip], SELECT_B[chip], SELECT_C[chip]];
        let names: Vec<String> = lines.iter().map(|&g| select_name(g).unwrap_or_default()).collect();
        let level = |k: usize| code >> k & 1 != 0;
        if code > 7 || code.count_ones() > 1 {
            return Err("not a stock gear code".into());
        }
        let order = gear_order(code);
        match &self.gear[chip] {
            Some(held) => {
                for k in order {
                    held[k].set(level(k)).map_err(|e| format!("{}: {}", names[k], e))?;
                }
            }
            None => {
                let mut held = [None, None, None];
                for k in order {
                    held[k] = Some(Line::output(&names[k], level(k)).map_err(|e| format!("{}: {}", names[k], e))?);
                }
                let [Some(a), Some(b), Some(c)] = held else { return Err("a gear line was not requested".into()) };
                self.gear[chip] = Some([a, b, c]);
            }
        }
        Ok(())
    }
    fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String> {
        let f = std::fs::File::open(acq::C2H_DEVICE).map_err(|e| format!("{}: {}", acq::C2H_DEVICE, e))?;
        ff::read_once(f, bytes).map_err(|e| format!("{}: {}", acq::C2H_DEVICE, e))
    }
}

/// The first acquisition (`first_frame::run`) from the ADC start's state `state` and CH4's efuse words `ch4`, its
/// report printed (`first_frame::report_lines`; calibration-derived words only with `values`); the Single's frame and
/// the Run's frames saved in a new private folder (`save_frames`), converted to volts at CH4's input and measured
/// (`first_frame::analyze`: the values of the measured signal, not of the unit). Err (with `bringup::POWER_OFF`) when the
/// acquisition failed, the frames could not be saved, the Single holds no two-level signal with edges or its frequency
/// is not within 1 % of the probe compensation output's 1 kHz, or a Run frame disagrees with the Single
/// (`first_frame::consistent`).
fn first_frame_step(
    cal: &ff::Cal,
    settings: &(ff::Settings, usize),
    state: &mut (adc_start::Shadows, adc_start::Fpga),
    afe: &[u16; 6],
    values: bool,
    overrides: &ff::Overrides,
) -> Result<(), String> {
    let (s, frames) = settings;
    let channel = cal.selection.channel + 1;
    if overrides.writes() > 0 || overrides.gear.is_some() {
        println!(
            "bringup: bench overrides of the front-end words (--afe-words): {} before the range, {} after it, gear {}",
            overrides.pre.len(),
            overrides.post.len(),
            overrides.gear.map_or("as the record selects".into(), |g| g.to_string())
        );
    }
    println!(
        "bringup: CH{channel} alone, 1 MOhm, DC, 50 mV/div, offset {} mV, 200 us/div, 10000 points, Normal; edge trigger on CH{channel}, \
         rising, level {} mV, sweep {}; one Single, then Run for {} frames (volts at CH4's input: with a 10:1 probe the \
         tip sees ten times as much)",
        s.offset_nv / 1_000_000,
        s.level_nv / 1_000_000,
        if s.sweep == ff::Sweep::Auto { "AUTO" } else { "NORMAL" },
        frames
    );
    let mut io = FirstIo {
        adc: AdcIo::open().map_err(|e| format!("{}; {}", e, b::POWER_OFF))?,
        afe: afe_init::GpioBus::open().map_err(|e| format!("{}; {}", e, b::POWER_OFF))?,
        gear: std::array::from_fn(|_| None),
    };
    let (shadows, fpga) = state;
    let (report, res) = ff::run(&mut io, cal, s, shadows, fpga, &ff::afe_shadows(afe), *frames, overrides);
    for l in ff::report_lines(&report, values) {
        println!("bringup: {}", l);
    }
    if report.overrides > 0 {
        println!("bringup: {} override writes", report.overrides);
    }
    if values && !report.afe_input.is_empty() {
        let w: Vec<String> = report.afe_input.iter().map(|(r, v)| format!("{:#04x}={:#06x}", r, v)).collect();
        println!("bringup: CH{channel}'s front-end shadows after the application: {}", w.join(" "));
    }
    if let Some(reads) = &report.census {
        census_header(ff::CENSUS, "after the ADC channel-mode writes, before the arm");
        census_report(ff::CENSUS, reads).map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
        let c = adc_start::after_start(&shadows.written, reads).map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
        println!("bringup: {}", against_written(ff::CENSUS, &c));
    }
    let got = res.map_err(|e| format!("{}; {}", e, b::POWER_OFF))?;
    let dir = save_frames(FRAMES_DIR, &got.single, &got.run)
        .map_err(|e| format!("frames not saved: {}; {}", e, b::POWER_OFF))?;
    println!(
        "bringup: frames saved in {}: single.bin ({} frame), run.bin ({} frames), {} bytes a frame",
        dir,
        got.single.len(),
        got.run.len(),
        ff::frame_bytes(10_000, 1)
    );
    let (g, inc) = (ff::ground(s.offset_nv, ff::SCALE_NV), ff::increment(ff::SCALE_NV));
    let dt = 1e-15 * ff::dt_fs(ff::rate(ff::DEPTH, ff::TIMEBASE_FS)) as f64;
    let measure = |f: &ff::Frame| ff::analyze(&ff::volts(&f.codes, g, inc), dt);
    if overrides.writes() > 0 || overrides.gear.is_some() {
        for (k, f) in got.single.iter().chain(&got.run).enumerate() {
            println!("bringup: frame {} codes: {}", k, code_stats(&f.codes));
        }
    }
    let single = got.single.first().map(measure).ok_or("the Single returned no frame")?;
    println!("bringup: Single: {}", ff::analysis_line(&single));
    let (Some(freq), Some(_)) = (single.freq_hz, single.duty) else {
        return Err(format!(
            "the Single's frame holds no two-level signal with edges (is the probe compensation output on CH{channel}?); {}",
            b::POWER_OFF
        ));
    };
    let near = (freq - 1000.0).abs() <= 10.0;
    println!(
        "bringup: the probe compensation output is 1 kHz: the Single's {:.2} Hz is {} 1 %",
        freq,
        if near { "within" } else { "NOT within" }
    );
    let mut agree = 0;
    for (k, f) in got.run.iter().enumerate() {
        let a = measure(f);
        let ok = ff::consistent(&a, &single);
        agree += ok as usize;
        println!(
            "bringup: Run frame {}: {}, levels {:.4} V and {:.4} V, duty {}{}",
            k + 1,
            a.freq_hz.map_or("no frequency".into(), |x| format!("{:.2} Hz", x)),
            a.low,
            a.high,
            a.duty.map_or("-".into(), |d| format!("{:.1} %", 100.0 * d)),
            if ok { "" } else { "; NOT consistent with the Single" }
        );
    }
    println!(
        "bringup: Run: {} of {} frames consistent with the Single (frequency within 1 %, levels within 3 % of its swing)",
        agree,
        got.run.len()
    );
    if agree != got.run.len() {
        return Err(format!("{} Run frame(s) disagree with the Single; {}", got.run.len() - agree, b::POWER_OFF));
    }
    if !near {
        return Err(format!("the Single's frequency is not within 1 % of 1 kHz; {}", b::POWER_OFF));
    }
    println!(
        "bringup: first acquisition done; the stop sequence followed the last read (no check that the board is idle)"
    );
    Ok(())
}

/// What the supply cycle drives besides the FPGA's registers, so that its order can be checked off the scope.
trait CycleIo: oos_hal::dho::bus::Bus {
    /// DONE as it reads.
    fn done(&mut self) -> Result<bool, String>;
    /// Takes both supply lines (`bringup::CYCLE_OFF`) at the level the `power` step left them, 1, before either is
    /// switched, so that a line that cannot be taken stops the cycle with nothing switched; a line an earlier cycle of
    /// the run took is kept, not requested again (`Supplies`).
    fn take_supplies(&mut self) -> Result<(), String>;
    /// Switches supply line `line` (one of those taken) to `on`.
    fn supply(&mut self, line: &str, on: bool) -> Result<(), String>;
    fn sleep_ms(&mut self, ms: u64);
    /// The `clock` step again.
    fn clock(&mut self) -> Result<(), String>;
}

/// A supply line as the cycle switches it.
trait SupplyLine {
    fn set(&self, on: bool) -> std::io::Result<()>;
}

impl SupplyLine for Line {
    fn set(&self, on: bool) -> std::io::Result<()> {
        Line::set(self, on)
    }
}

/// The supply lines (`bringup::CYCLE_OFF`) as the cycles of one run hold them. The GPIO character device grants a line
/// to one request at a time and refuses a second request while the first is held (EBUSY), so each line is requested
/// once, by the first cycle, and held for the run: a later cycle switches the handles it holds, which a cycle that
/// finished left at 1 (one that did not ends the run).
struct Supplies<L> {
    held: Vec<(&'static str, L)>,
}

impl<L: SupplyLine> Supplies<L> {
    fn new() -> Supplies<L> {
        Supplies { held: Vec::new() }
    }
    /// Requests each line not yet held with `request`, both before either is switched; a line that cannot be taken
    /// stops with nothing switched.
    fn take(&mut self, mut request: impl FnMut(&'static str) -> std::io::Result<L>) -> Result<(), String> {
        for n in b::CYCLE_OFF {
            if self.held.iter().all(|(h, _)| *h != n) {
                let l = request(n).map_err(|e| format!("{}: {}; nothing switched", n, e))?;
                self.held.push((n, l));
            }
        }
        Ok(())
    }
    fn set(&self, line: &str, on: bool) -> Result<(), String> {
        let (_, l) = self.held.iter().find(|(n, _)| *n == line).ok_or_else(|| format!("{}: not taken", line))?;
        l.set(on).map_err(|e| format!("{}: {}", line, e))
    }
}

/// The board as the cycle drives it: the register window, the supply lines once taken, the clock table.
struct Hw<'a> {
    bar: oos_hal::dho::bus::Bar1,
    supplies: Supplies<Line>,
    words: &'a [u32],
    source: &'a str,
}

impl<'a> Hw<'a> {
    fn open(words: &'a [u32], source: &'a str) -> Result<Hw<'a>, String> {
        let bar = crate::pcie::pcie_up().map_err(|e| e.to_string())?;
        Ok(Hw { bar, supplies: Supplies::new(), words, source })
    }
}

impl oos_hal::dho::bus::Bus for Hw<'_> {
    fn wr(&mut self, off: u32, v: u32) {
        self.bar.wr(off, v)
    }
    fn rd(&mut self, off: u32) -> u32 {
        self.bar.rd(off)
    }
}

impl CycleIo for Hw<'_> {
    fn done(&mut self) -> Result<bool, String> {
        let l = Line::input(b::line::DONE).map_err(|e| format!("{}: {}", b::line::DONE, e))?;
        l.get().map_err(|e| format!("{}: {}", b::line::DONE, e))
    }
    fn take_supplies(&mut self) -> Result<(), String> {
        self.supplies.take(|n| Line::output(n, true))
    }
    fn supply(&mut self, line: &str, on: bool) -> Result<(), String> {
        self.supplies.set(line, on)
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn clock(&mut self) -> Result<(), String> {
        clock(self.words, self.source)
    }
}

/// Switches `lines` to `on` one after the other without a wait (the stock low-power mode writes them so); `switched`
/// counts the switches of the cycle so far. A failure before any switch leaves the supplies as they were; one after a
/// switch leaves the board partly powered (`bringup::PARTIAL_POWER`), and the cycle stops there.
fn switch(io: &mut impl CycleIo, lines: &[&str], on: bool, switched: &mut usize) -> Result<(), String> {
    for n in lines {
        if let Err(e) = io.supply(n, on) {
            return Err(if *switched == 0 {
                format!("{}; nothing switched, the supplies stay on", e)
            } else {
                println!("bringup: {}", b::PARTIAL_POWER);
                format!("{}: {}", e, b::PARTIAL_POWER)
            });
        }
        *switched += 1;
        println!("bringup: {} = {}", n, on as u8);
    }
    Ok(())
}

/// The ADCs' and front ends' supplies switched off and on again as the stock system's low-power mode does
/// (`bringup::CYCLE_OFF` and the waits beside it), the FPGA's supply and the FPGA left as they are, then the clock
/// table again and the clock meter for hardware code `code`. Before anything is switched: DONE must read high (which
/// says the image is loaded, not that the FPGA's outputs are idle or that nothing back-powers the ADCs), every read of
/// `ADC_READ_REGS` on both ADCs must be valid, and the acquisition must read stopped (`bringup::check_idle`: in this
/// bring-up nothing armed one), as stock stops it before its low-power entry; both supply lines are taken, then the
/// stock entry's `CYCLE_IDLE_MS`. Between the first switch off and the clock table nothing else is done: no register
/// read, no bridge transfer. Afterwards every read must be valid again; the reads before and after are compared
/// (`bringup::cycle_evidence`: differences are evidence that the cycle reached the ADCs, none is inconclusive), which
/// is what the step returns. Nothing is written to an ADC register.
fn cycle(io: &mut impl CycleIo, code: u32) -> Result<String, String> {
    if !io.done()? {
        return Err("DONE reads low: the FPGA is not configured, and its SPI bridge is needed".into());
    }
    let before = read_both(io, "before the cycle")?;
    if valid(&before) != before.len() {
        return Err("not every read came back valid before the cycle: nothing switched".into());
    }
    let (r4030, r4034) = (io.rd(acq::scu::STATUS2), io.rd(acq::scu::STATUS));
    println!("bringup: {}", b::check_idle(r4030, r4034)?);
    io.take_supplies()?;
    io.sleep_ms(b::CYCLE_IDLE_MS);
    let mut switched = 0;
    switch(io, &b::CYCLE_OFF, false, &mut switched)?;
    io.sleep_ms(b::CYCLE_OFF_MS);
    switch(io, &b::CYCLE_ON, true, &mut switched)?;
    io.sleep_ms(b::CYCLE_ON_MS);
    io.clock()?;
    io.sleep_ms(b::CYCLE_CLOCK_MS);
    clock_meter(io, code)?;
    let after = read_both(io, "after the cycle")?;
    if valid(&after) != after.len() {
        return Err("not every read came back valid after the cycle".into());
    }
    let evidence = b::cycle_evidence(&before, &after)?;
    println!("bringup: {}", evidence);
    Ok(evidence)
}

/// The census: every ADC register of both ADCs (`bringup::census_regs`) read twice back to back through the bridge,
/// nothing written, every read valid (`bringup::check_census`); a register whose two reads differ is live
/// (`bringup::CensusRead::live`) and is compared with no other census. Census 0 before the supply cycle (before
/// anything is switched), then `cycle`, census 1, compared with census 0 (`bringup::census_evidence`: differences are
/// evidence that the cycle reached the ADCs, none is inconclusive). With `twice` then `cycle` again and census 2,
/// which must read the same as census 1 in every register live in neither, the status bits by role
/// (`bringup::STATUS_BITS`) and the registers by role (`bringup::ADC_ROLES`) left out (`bringup::compare_census`).
/// Census 1 and 2 are the state after the cycle; census 0 is the state after the bring-up's own power-on.
fn census(io: &mut impl CycleIo, twice: bool, code: u32) -> Result<(), String> {
    println!("bringup: {}", b::status_bits_line());
    println!("bringup: {}", b::adc_roles_line());
    let before = census_pass(io, 0, "before the cycle")?;
    println!("---- cycle (census 1 follows)");
    cycle(io, code)?;
    let first = census_pass(io, 1, "after the cycle")?;
    println!("bringup: census 1 against census 0: {}", b::census_evidence(&before, &first)?);
    if !twice {
        return Ok(());
    }
    println!("---- cycle (census 2 follows)");
    cycle(io, code)?;
    let second = census_pass(io, 2, "after the second cycle")?;
    println!("bringup: census 2 against census 1: {}", b::compare_census(&first, &second)?);
    Ok(())
}

/// One census of both ADCs, `what` saying when, printed as `census <pass> ADC <n>: ...` lines (raw words, for the
/// owner's terminal or log only), with the OTP/fuse group named as not read and the live registers named; Err when a
/// read came back not valid.
fn census_pass(bar: &mut impl oos_hal::dho::bus::Bus, pass: u32, what: &str) -> Result<[b::CensusReads; 2], String> {
    census_header(pass, what);
    let reads = [read_census(bar, 0)?, read_census(bar, 1)?];
    census_report(pass, &reads)?;
    Ok(reads)
}

/// The line that opens census `pass`, before its first read, `what` saying when.
fn census_header(pass: u32, what: &str) {
    println!(
        "bringup: census {} ({}): registers {:#04x} to {:#04x} of both ADCs, each read twice back to back; {:#04x} to \
         {:#04x} not read (the OTP/fuse group)",
        pass,
        what,
        b::ADC_REGS.start,
        b::ADC_REGS.end - 1,
        acq::OTP_REGS.start(),
        acq::OTP_REGS.end()
    );
}

/// Census `pass` as read: its `census <pass> ADC <n>: ...` lines, then Err when a read came back not valid or a
/// register is missing (`bringup::check_census`), else the count of reads and the live registers.
fn census_report(pass: u32, reads: &[b::CensusReads; 2]) -> Result<(), String> {
    for (a, r) in reads.iter().enumerate().filter(|_| !quiet()) {
        for l in b::census_lines(pass, a as u32, r) {
            println!("bringup: {}", l);
        }
    }
    let n = 2 * (reads[0].len() + reads[1].len());
    let errs: Vec<String> =
        [b::check_census(0, &reads[0]), b::check_census(1, &reads[1])].into_iter().filter_map(Result::err).collect();
    if !errs.is_empty() {
        return Err(format!("census {}: {}", pass, errs.join("; ")));
    }
    println!("bringup: census {}: {} of {} reads valid (every register read twice, back to back)", pass, n, n);
    println!("bringup: census {}: {}", pass, b::census_live(reads));
    Ok(())
}

/// The census of ADC `adc`: each register of `bringup::census_regs` read twice, the second read right after the first.
fn read_census(bar: &mut impl oos_hal::dho::bus::Bus, adc: u32) -> Result<b::CensusReads, String> {
    b::census_regs()
        .map(|r| Ok(b::CensusRead { reg: r, words: [read_reg(bar, adc, r)?, read_reg(bar, adc, r)?] }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oos_hal::dho::bus::Bus;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    #[test]
    fn startup_gear_requests_low_lines_before_high_lines() {
        for from in [0, 1, 2, 4] {
            for to in [0, 1, 2, 4] {
                let mut current = from;
                for k in gear_order(to) {
                    current = (current & !(1 << k)) | (to & (1 << k));
                    assert!(current.count_ones() <= 1);
                }
                assert_eq!(current, to);
            }
        }
    }

    #[derive(Debug, PartialEq)]
    enum Ev {
        Bus,
        Take,
        Supply(String, bool),
        Sleep(u64),
        Clock,
    }

    /// A GPIO chip as the character device behaves: a line is granted to one request at a time, a request of a line
    /// that is held is refused with EBUSY, and dropping the handle releases the line. Holds the held lines' levels and
    /// counts the requests granted.
    #[derive(Clone, Default)]
    struct Chip(Rc<RefCell<(BTreeMap<&'static str, bool>, usize)>>);

    struct ChipLine {
        name: &'static str,
        chip: Chip,
    }

    impl Chip {
        fn output(&self, name: &'static str, value: bool) -> std::io::Result<ChipLine> {
            let mut c = self.0.borrow_mut();
            if c.0.contains_key(name) {
                return Err(std::io::Error::from_raw_os_error(libc::EBUSY));
            }
            c.0.insert(name, value);
            c.1 += 1;
            Ok(ChipLine { name, chip: self.clone() })
        }
        fn held(&self) -> Vec<(&'static str, bool)> {
            self.0.borrow().0.iter().map(|(n, v)| (*n, *v)).collect()
        }
        fn requests(&self) -> usize {
            self.0.borrow().1
        }
    }

    impl SupplyLine for ChipLine {
        fn set(&self, on: bool) -> std::io::Result<()> {
            self.chip.0.borrow_mut().0.insert(self.name, on);
            Ok(())
        }
    }

    impl Drop for ChipLine {
        fn drop(&mut self) {
            self.chip.0.borrow_mut().0.remove(self.name);
        }
    }

    /// A board that answers every bridge read valid, with data that change once the supplies came back on
    /// (`changes`), reads `status` at 0x4034 and 49999 at the clock meter; `fail_supply` makes the n-th switch fail. Its
    /// supply lines are taken from `chip` as `Hw` takes them from the GPIO character device.
    struct Recorder {
        ev: Vec<Ev>,
        chip: Chip,
        lines: Supplies<ChipLine>,
        status: u32,
        changes: bool,
        invalid: bool,
        fail_supply: Option<usize>,
        switches: usize,
        cycled: bool,
        /// the data change with every cycle, not only with the first
        drift: bool,
        ons: u32,
        /// the (ADC, register) the last bridge transfer addressed
        last: (u32, u32),
        /// an (ADC, register) that reads another value at every read (a counter)
        counter: Option<(u32, u32)>,
        reads: u32,
        /// an (ADC, register) that holds its value between reads but changes with every cycle
        settles: Option<(u32, u32)>,
        /// the (ADC, register) of every bridge answer read, in order
        answered: Vec<(u32, u32)>,
    }

    impl Recorder {
        fn new() -> Recorder {
            Recorder {
                ev: Vec::new(),
                chip: Chip::default(),
                lines: Supplies::new(),
                status: 0,
                changes: true,
                invalid: false,
                fail_supply: None,
                switches: 0,
                cycled: false,
                drift: false,
                ons: 0,
                last: (0, 0),
                counter: None,
                reads: 0,
                settles: None,
                answered: Vec::new(),
            }
        }
        fn supplies(&self) -> Vec<&Ev> {
            self.ev.iter().filter(|e| !matches!(e, Ev::Bus)).collect()
        }
    }

    impl Bus for Recorder {
        fn wr(&mut self, off: u32, v: u32) {
            self.ev.push(Ev::Bus);
            if off == acq::ADC_SPI {
                self.last = ((v >> 25) & 1, (v >> 16) & 0x7f);
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            self.ev.push(Ev::Bus);
            if off == acq::ADC_SPI_READ {
                self.answered.push(self.last);
            }
            match off {
                acq::ADC_SPI_READ if self.invalid => 0x1234,
                acq::ADC_SPI_READ if self.counter == Some(self.last) => {
                    self.reads += 1;
                    acq::ADC_SPI_VALID | self.reads
                }
                acq::ADC_SPI_READ if self.drift || self.settles == Some(self.last) => acq::ADC_SPI_VALID | self.ons,
                acq::ADC_SPI_READ => acq::ADC_SPI_VALID | (self.cycled && self.changes) as u32,
                acq::scu::STATUS => self.status,
                b::ADC_CLOCK_COUNT => b::CLOCK_METER_COUNT,
                _ => 0,
            }
        }
    }

    impl CycleIo for Recorder {
        fn done(&mut self) -> Result<bool, String> {
            Ok(true)
        }
        fn take_supplies(&mut self) -> Result<(), String> {
            self.ev.push(Ev::Take);
            let chip = self.chip.clone();
            self.lines.take(|n| chip.output(n, true))
        }
        fn supply(&mut self, line: &str, on: bool) -> Result<(), String> {
            self.switches += 1;
            if self.fail_supply == Some(self.switches) {
                return Err(format!("{}: refused", line));
            }
            self.lines.set(line, on)?;
            self.ev.push(Ev::Supply(line.into(), on));
            self.cycled |= on;
            self.ons += on as u32;
            Ok(())
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.ev.push(Ev::Sleep(ms));
        }
        fn clock(&mut self) -> Result<(), String> {
            self.ev.push(Ev::Clock);
            Ok(())
        }
    }

    // Break it catches: a bridge transfer or a register read while the supplies are off, the stock order or waits
    // changed, the lines taken after the first switch, no idle wait before the supplies go off, the clock table
    // before the supplies are back.
    #[test]
    fn nothing_touches_the_bus_while_the_supplies_are_off() {
        let mut r = Recorder::new();
        let evidence = cycle(&mut r, 3).unwrap();
        assert!(evidence.contains("evidence that it reached the ADCs"), "{}", evidence);
        let (afe, adc) = (b::line::AFE_POWER.to_string(), b::line::ADC_POWER.to_string());
        let want = [
            Ev::Take,
            Ev::Sleep(100),
            Ev::Supply(afe.clone(), false),
            Ev::Supply(adc.clone(), false),
            Ev::Sleep(1000),
            Ev::Supply(adc, true),
            Ev::Supply(afe, true),
            Ev::Sleep(100),
            Ev::Clock,
            Ev::Sleep(100),
        ];
        assert_eq!(r.supplies(), want.iter().collect::<Vec<_>>());
        let first_off = r.ev.iter().position(|e| matches!(e, Ev::Supply(_, false))).unwrap();
        let clock = r.ev.iter().position(|e| *e == Ev::Clock).unwrap();
        assert!(r.ev[first_off..clock].iter().all(|e| *e != Ev::Bus), "the off window is free of bus accesses");
        assert!(r.ev[..first_off].contains(&Ev::Bus) && r.ev[clock..].contains(&Ev::Bus));
    }

    // Break it catches: equal reads before and after reported as proof of the cycle.
    #[test]
    fn unchanged_reads_are_inconclusive() {
        let mut r = Recorder::new();
        r.changes = false;
        assert!(cycle(&mut r, 3).unwrap().contains("inconclusive"));
    }

    // Break it catches: the supplies switched with the acquisition not reading stopped, or with a baseline read that
    // was not valid.
    #[test]
    fn the_cycle_needs_valid_reads_and_a_stopped_acquisition_before_anything_is_switched() {
        let mut r = Recorder::new();
        r.status = b::STATUS_TOP;
        assert!(cycle(&mut r, 3).unwrap_err().contains("not stopped"));
        assert!(r.supplies().is_empty());
        let mut r = Recorder::new();
        r.invalid = true;
        assert!(cycle(&mut r, 3).unwrap_err().contains("before the cycle"));
        assert!(r.supplies().is_empty());
    }

    // Break it catches: a failed switch retried or passed over, the board left half powered without the power-off
    // instruction, the instruction given when nothing had switched.
    #[test]
    fn a_partial_switch_stops_with_the_power_off_instruction() {
        for n in [2, 3, 4] {
            let mut r = Recorder::new();
            r.fail_supply = Some(n);
            let e = cycle(&mut r, 3).unwrap_err();
            assert!(e.contains("power the whole unit off now"), "switch {}: {}", n, e);
            assert_eq!(r.ev.iter().filter(|e| matches!(e, Ev::Supply(..))).count(), n - 1);
            assert!(!r.ev.contains(&Ev::Clock));
        }
        let mut r = Recorder::new();
        r.fail_supply = Some(1);
        let e = cycle(&mut r, 3).unwrap_err();
        assert!(e.contains("nothing switched") && !e.contains("power the whole unit off"), "{}", e);
    }

    // Break it catches: a later cycle of the run requesting the supply lines again while the first cycle's handles
    // hold them (EBUSY, "nothing switched", as on unit 2's second cycle), a cycle that releases the lines and so
    // leaves their level to the kernel between cycles.
    #[test]
    fn every_cycle_of_a_run_switches_the_lines_the_first_took() {
        let mut r = Recorder::new();
        let both_on = vec![(b::line::ADC_POWER, true), (b::line::AFE_POWER, true)];
        for n in 1..=3 {
            cycle(&mut r, 3).unwrap_or_else(|e| panic!("cycle {}: {}", n, e));
            assert_eq!(r.chip.held(), both_on, "cycle {}", n);
            assert_eq!(r.ev.iter().filter(|e| matches!(e, Ev::Supply(..))).count(), 4 * n);
        }
        assert_eq!(r.chip.requests(), 2, "each line requested once");
        let mut fresh = Recorder::new();
        let held = fresh.chip.output(b::line::AFE_POWER, true).unwrap();
        let e = cycle(&mut fresh, 3).unwrap_err();
        assert!(e.contains("nothing switched") && e.contains("os error 16"), "{}", e);
        assert!(fresh.supplies().iter().all(|e| !matches!(e, Ev::Supply(..))));
        drop(held);
    }

    // Break it catches: the census run without a census before the cycle, a second cycle not run or with bus accesses
    // while the supplies are off, the second cycle refused its supply lines (EBUSY: the first cycle holds them), the
    // separate cycle step run besides the census's own.
    #[test]
    fn the_census_reads_before_and_after_each_cycle_and_never_while_off() {
        let mut r = Recorder::new();
        census(&mut r, true, 3).unwrap();
        assert_eq!(r.chip.requests(), 2, "the second cycle switches the lines the first took");
        let offs: Vec<usize> =
            r.ev.iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, Ev::Supply(n, false) if n == b::line::AFE_POWER))
                .map(|(i, _)| i)
                .collect();
        let clocks: Vec<usize> = r.ev.iter().enumerate().filter(|(_, e)| **e == Ev::Clock).map(|(i, _)| i).collect();
        assert_eq!((offs.len(), clocks.len()), (2, 2), "two cycles");
        for (o, c) in offs.iter().zip(&clocks) {
            assert!(r.ev[*o..*c].iter().all(|e| *e != Ev::Bus));
        }
        let reads_before = r.ev[..offs[0]].iter().filter(|e| **e == Ev::Bus).count();
        assert!(reads_before > 2 * 3 * 121, "census 0 before the first switch: {}", reads_before);
        assert_eq!(steps_for("census").unwrap(), ["power", "clock", "fpga", "pcie", "adc", "census"]);
        assert_eq!(steps_for("cycle").unwrap(), ["power", "clock", "fpga", "pcie", "adc", "cycle"]);
        assert_eq!(steps_for("adc").unwrap().len(), 5);
        assert!(steps_for("off").is_none());
    }

    // Break it catches: a second census that reads other data passed as the same.
    #[test]
    fn a_second_census_that_differs_fails() {
        let mut r = Recorder::new();
        r.drift = true;
        let e = census(&mut r, true, 3).unwrap_err();
        assert!(e.contains("241 of 241 compared registers differ between the two censuses"), "{}", e);
        assert!(e.contains("1 by role not compared: ADC 0 0x37"), "{}", e);
    }

    // Break it catches: the census reading each register once (or its two reads apart, another register between),
    // a register that changes between back-to-back reads failing the comparison of the censuses, a register that holds
    // between reads but differs between the censuses passed because another one is live.
    #[test]
    fn a_live_register_is_left_out_and_a_settled_one_still_fails() {
        let mut r = Recorder::new();
        r.counter = Some((0, 0x6d));
        census(&mut r, true, 3).unwrap();
        let mut rec = Recorder::new();
        let c = read_census(&mut rec, 1).unwrap();
        let want: Vec<(u32, u32)> = b::census_regs().flat_map(|r| [(1, r), (1, r)]).collect();
        assert_eq!(rec.answered, want, "each register read twice, the second read right after the first");
        assert!(c.iter().all(|c| !c.live()));
        let mut r = Recorder::new();
        r.counter = Some((0, 0x6d));
        r.settles = Some((1, 0x7a));
        let e = census(&mut r, true, 3).unwrap_err();
        assert!(
            e.ends_with(
                "1 of 240 compared registers differ between the two censuses (1 live in either census left out; 1 \
                 by role not compared: ADC 0 0x37): ADC 1 0x7a"
            ),
            "{}",
            e
        );
    }

    /// A front-end bus: records every access, answers register 0 with 0x0440 and bit 0 from a fixed pattern; fails at
    /// access `fail_at`.
    #[derive(Default)]
    struct AfeBus {
        ops: Vec<(usize, Option<(u8, u16)>)>,
        fail_at: Option<usize>,
    }

    impl afe_init::Bus for AfeBus {
        fn write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
            if self.fail_at == Some(self.ops.len()) {
                return Err("line failed".into());
            }
            self.ops.push((chip, Some((reg, value))));
            Ok(())
        }
        fn read(&mut self, chip: usize, reg: u8) -> Result<u16, String> {
            assert_eq!(reg, 0, "only register 0 is read");
            if self.fail_at == Some(self.ops.len()) {
                return Err("line failed".into());
            }
            self.ops.push((chip, None));
            Ok(0x0440 | chip as u16 & 1)
        }
    }

    // Break it catches: `afe` in a run that does not name it (the default, `adc`, `cycle`, `census`), `--until afe`
    // with the ADC step, a chip set up before register 0 of all was read, another order, no read after.
    #[test]
    fn the_front_ends_are_set_up_only_when_named_and_in_the_stock_order() {
        assert_eq!(steps_for("afe").unwrap(), ["power", "clock", "fpga", "pcie", "afe"]);
        for until in ["adc", "cycle", "census", "pcie"] {
            assert!(!steps_for(until).unwrap().contains(&"afe"), "{}", until);
        }
        let mut bus = AfeBus::default();
        afe(&mut bus, false).unwrap();
        let n = bus.ops.len();
        assert_eq!(n, 4 + 4 * (2 * (321 + 85) + 6) + 4);
        assert_eq!(bus.ops[..4], [(0, None), (1, None), (2, None), (3, None)], "register 0 of each first");
        assert_eq!(bus.ops[n - 4..], [(0, None), (1, None), (2, None), (3, None)], "and after");
        let chips: Vec<usize> = bus.ops[4..n - 4].iter().map(|(c, _)| *c).collect();
        assert!(chips.windows(2).all(|w| w[0] <= w[1]) && chips[0] == 0 && chips[chips.len() - 1] == 3);
        let ch1: Vec<Option<(u8, u16)>> = bus.ops.iter().filter(|(c, _)| *c == 0).map(|(_, o)| *o).collect();
        assert_eq!(ch1[1], Some((0x20, afe_init::image_word(0x20))), "the image first");
    }

    // Break it catches: `adc-start` in a run that does not name it, without the front ends' set-up and the reads
    // before it, or before `afe` (the stock start sets the front ends up first).
    #[test]
    fn the_adcs_are_started_only_when_named_after_the_front_ends() {
        assert_eq!(steps_for("adc-start").unwrap(), ["power", "clock", "fpga", "pcie", "afe", "adc", "adc-start"]);
        for until in ["afe", "adc", "cycle", "census"] {
            assert!(!steps_for(until).unwrap().contains(&"adc-start"), "{}", until);
        }
    }

    // Break it catches: `first-frame` in a run that does not name it, without the steps it continues from, with a
    // supply cycle or census in its run.
    #[test]
    fn the_first_acquisition_runs_only_when_named_after_the_adc_start() {
        assert_eq!(
            steps_for("first-frame").unwrap(),
            ["power", "clock", "fpga", "pcie", "afe", "adc", "adc-start", "first-frame"]
        );
        for until in ["adc-start", "afe", "adc", "cycle", "census"] {
            assert!(!steps_for(until).unwrap().contains(&"first-frame"), "{}", until);
        }
        assert_eq!(steps_for("cycle").unwrap(), ["power", "clock", "fpga", "pcie", "adc", "cycle"]);
    }

    // Break it catches: the traced defaults lost (offset and level 0, NORMAL, 10 frames), an option taken without
    // `--until first-frame`, millivolts beyond the offset or level limits taken, a fraction taken as a whole.
    #[test]
    fn the_first_acquisitions_options_are_checked() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (s, n) = first_frame_settings(&a(&[]), true).unwrap().unwrap();
        assert_eq!((s.offset_nv, s.level_nv, s.sweep, n), (0, 0, ff::Sweep::Normal, 10));
        let (s, n) = first_frame_settings(
            &a(&["--offset-mv", "-150", "--level-mv", "150", "--auto-sweep", "--frames", "3"]),
            true,
        )
        .unwrap()
        .unwrap();
        assert_eq!((s.offset_nv, s.level_nv, s.sweep, n), (-150_000_000, 150_000_000, ff::Sweep::Auto, 3));
        assert!(first_frame_settings(&a(&["--offset-mv", "-150"]), false).is_err());
        assert_eq!(first_frame_settings(&a(&[]), false), Ok(None));
        assert!(first_frame_settings(&a(&["--offset-mv", "1001"]), true).is_err());
        let e = first_frame_settings(&a(&["--level-mv", "226"]), true).unwrap_err();
        assert!(e.contains("outside -225 to 225 mV"), "{}", e);
        assert!(first_frame_settings(&a(&["--offset-mv", "-150", "--level-mv", "375"]), true).is_ok());
        assert!(first_frame_settings(&a(&["--offset-mv", "-99999999999999"]), true).is_err());
        let e = first_frame_settings(&a(&["--level-mv", "0", "--level-mv", "350"]), true).unwrap_err();
        assert!(e.contains("--level-mv given twice"), "{}", e);
        assert!(first_frame_settings(&a(&["--level-mv", "1.5"]), true).is_err());
        assert!(first_frame_settings(&a(&["--frames", "0"]), true).is_err());
    }

    // Break it catches: `--line-check-seconds` taken without a step that starts the ADCs, 0 or more than the limit
    // taken, a fraction taken as whole seconds.
    #[test]
    fn the_line_check_seconds_option_is_checked() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = |v: &[&str]| options(&a(v)).map(|o| o.line_check_us);
        assert_eq!(o(&["--hw-code", "3", "--until", "adc-start"]), Ok(0));
        assert_eq!(o(&["--hw-code", "3", "--until", "adc-start", "--line-check-seconds", "60"]), Ok(60_000_000));
        assert_eq!(o(&["--hw-code", "3", "--until", "first-frame", "--line-check-seconds", "600"]), Ok(600_000_000));
        for until in ["adc", "census", "afe"] {
            assert_eq!(o(&["--hw-code", "3", "--until", until, "--line-check-seconds", "5"]), Err(2), "{}", until);
        }
        assert_eq!(o(&["--hw-code", "3", "--until", "adc-start", "--line-check-seconds", "0"]), Err(2));
        assert_eq!(o(&["--hw-code", "3", "--until", "adc-start", "--line-check-seconds", "601"]), Err(2));
        assert_eq!(o(&["--hw-code", "3", "--until", "adc-start", "--line-check-seconds", "1.5"]), Err(2));
    }

    // Break it catches: `--afe-words` taken without `--until first-frame`, an unreadable or malformed file taken as no
    // overrides (it must stop the run before anything is switched on), a good file not read.
    #[test]
    fn the_override_file_is_read_before_anything() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let dir = std::env::temp_dir().join(format!("oos-afe-words-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (good, bad) = (dir.join("good.txt"), dir.join("bad.txt"));
        std::fs::write(&good, "pre 2e 003f 000b\n").unwrap();
        std::fs::write(&bad, "pre 08 ffff 0\n").unwrap();
        let p = |f: &std::path::Path| f.to_str().unwrap().to_string();
        assert_eq!(afe_overrides(&a(&[]), false, ff::SingleChannel::Ch4), Ok(ff::Overrides::default()));
        assert!(afe_overrides(&a(&["--afe-words", &p(&good)]), false, ff::SingleChannel::Ch4)
            .unwrap_err()
            .contains("needs --until first-frame"));
        assert_eq!(afe_overrides(&a(&["--afe-words", &p(&good)]), true, ff::SingleChannel::Ch4).unwrap().pre, [(3, 0x2e, 0x003f, 0x000b)]);
        assert!(afe_overrides(&a(&["--afe-words", &p(&bad)]), true, ff::SingleChannel::Ch4).unwrap_err().contains("override line 1"));
        assert!(afe_overrides(&a(&["--afe-words", &p(&dir.join("none"))]), true, ff::SingleChannel::Ch4).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(code_stats(&[10, 10, 10]), "min 10 max 10 mean 10.0 sd 0.0");
    }

    // Break it catches: a calibration file that fails its checks taken, the default directory not tried, the model
    // only assumed taken, another model's record, a value in the message.
    #[test]
    fn the_first_acquisitions_calibration_is_read_and_checked() {
        let dir = std::env::temp_dir().join(format!("oos-first-frame-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().into_owned();
        let size = |n: &str| calfiles::FILES.iter().find(|f| f.name == n).unwrap().payload;
        let write = |n: &str, p: &[u8]| {
            std::fs::write(format!("{}/{}", d, n), oos_hal::dho::calfile::build(p, (2026, 12, 6, 0, 0, 0))).unwrap()
        };
        let mut v = vec![0u8; size("cal_vertical.hex")];
        let sel = calfiles::select(17, false, 3, 50_000_000).unwrap();
        let o = calfiles::vertical_offset(sel.bank, sel.channel, sel.slot).unwrap();
        v[o..o + 8].copy_from_slice(&50_000_000i64.to_le_bytes());
        v[o + 12..o + 16].copy_from_slice(&1i32.to_le_bytes());
        v[o + 40..o + 48].copy_from_slice(&1.25f64.to_le_bytes());
        v[o + 48..o + 52].copy_from_slice(&32_768i32.to_le_bytes());
        write("cal_vertical.hex", &v);
        let mut l = vec![0u8; size("cal_lsb.hex")];
        l[96..104].copy_from_slice(&1e-4f64.to_le_bytes());
        write("cal_lsb.hex", &l);
        for n in ["cal_afe_zero.hex", "cal_afe_bandwidth.hex", "cal_adc.hex"] {
            write(n, &vec![0u8; size(n)]);
        }
        let (c, what) = first_frame_inputs(Some("MHO984"), &["/nonexistent", &d], ff::SingleChannel::Ch4).unwrap();
        assert_eq!((c.selection.slot, c.record.gain), (430, 1.25));
        assert!(what.contains("model MHO984") && what.contains("bank 3 record 430"), "{}", what);
        let e = first_frame_inputs(Some("MHO934"), &[&d], ff::SingleChannel::Ch4).unwrap_err();
        assert!(e.contains("bank 2 record 430 holds another key"), "the MHO934's bank: {}", e);
        assert!(first_frame_inputs(Some("XYZ"), &[&d], ff::SingleChannel::Ch4).is_err());
        std::fs::write(format!("{}/cal_lsb.hex", d), b"short").unwrap();
        let e = first_frame_inputs(Some("MHO984"), &[&d], ff::SingleChannel::Ch4).unwrap_err();
        assert!(e.starts_with("no cal_lsb.hex passed"), "{}", e);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Break it catches: a short C2H read completed by a second read (it would hide a short batch), a whole read refused.
    #[test]
    fn the_stream_is_read_once_and_a_short_read_fails() {
        struct Chunks(Vec<Vec<u8>>);
        impl std::io::Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let c = if self.0.is_empty() { Vec::new() } else { self.0.remove(0) };
                buf[..c.len()].copy_from_slice(&c);
                Ok(c.len())
            }
        }
        let frame = vec![5u8; 20_016];
        assert_eq!(ff::read_once(Chunks(vec![[frame.clone(), frame.clone()].concat()]), 40_032).unwrap().len(), 40_032);
        let e = ff::read_once(Chunks(vec![frame.clone(), frame.clone()]), 40_032).unwrap_err();
        assert!(e.contains("one read"), "{}", e);
        let base = std::env::temp_dir().join("oos-frames-test").to_string_lossy().into_owned();
        let saved = save_frames(&base, &[], &[]).unwrap();
        assert!(std::path::Path::new(&format!("{}/single.bin", saved)).exists());
        // a folder that exists is refused (here: the same second and process)
        let again = save_frames(&base, &[], &[]);
        assert!(again.is_err() || again.as_deref() != Ok(saved.as_str()));
        let _ = std::fs::remove_dir_all(&saved);
    }

    // Break it catches: a restart after one that failed, a restart left out, the restarts counted from 0.
    #[test]
    fn the_restarts_run_in_order_and_stop_at_the_first_failure() {
        let mut seen = Vec::new();
        let all = restarts(4, |i| {
            seen.push(i);
            Ok(())
        });
        assert_eq!(all, None);
        assert_eq!(seen, [1, 2, 3, 4]);
        seen.clear();
        let failed = restarts(10, |i| {
            seen.push(i);
            if i == 3 {
                Err("cycle: not every read came back valid".into())
            } else {
                Ok(())
            }
        });
        assert_eq!((failed, seen.as_slice()), (Some(()), &[1, 2, 3][..]));
    }

    // Break it catches: a cal_adc.hex that fails its CRC taken, the default directory not tried after the preferred
    // fails, a field out of range taken, a value in the message.
    #[test]
    fn cal_adc_is_read_and_checked() {
        let dir = |n: &str| {
            let d = std::env::temp_dir().join(format!("oos-adc-start-{}-{}", n, std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            d.to_string_lossy().into_owned()
        };
        let (pref, def) = (dir("data"), dir("default"));
        let file = |d: &str, p: &[u8]| {
            std::fs::write(format!("{}/cal_adc.hex", d), oos_hal::dho::calfile::build(p, (2026, 12, 6, 0, 0, 0)))
                .unwrap()
        };
        let mut p = vec![0u8; 1936];
        p[0x050] = 32;
        file(&def, &p);
        std::fs::write(format!("{}/cal_adc.hex", pref), b"short").unwrap();
        let (m, from) = cal_adc(&[&pref, &def]).unwrap();
        assert_eq!((m.refs[0], from), (32, format!("{}/cal_adc.hex", def)));
        p[0x020] = 200;
        file(&pref, &p);
        let e = cal_adc(&[&pref, &def]).unwrap_err();
        assert!(e.contains("core gain 0 outside -64 to 63") && !e.contains("200"), "{}", e);
        std::fs::remove_file(format!("{}/cal_adc.hex", def)).unwrap();
        std::fs::write(format!("{}/cal_adc.hex", pref), b"short").unwrap();
        assert!(cal_adc(&[&pref, &def]).unwrap_err().starts_with("no cal_adc.hex passed"));
    }

    // Break it catches: a failed access passed over, a later chip touched after a failure, no power-off instruction.
    #[test]
    fn a_failed_front_end_ends_the_step_before_the_next() {
        let mut bus = AfeBus { fail_at: Some(4 + 818 + 500), ..Default::default() };
        let e = afe(&mut bus, false).unwrap_err();
        assert!(e.starts_with("front end CH2: second efuse read: "), "{}", e);
        assert!(e.contains("no set-up write to CH3 to CH4") && e.ends_with(b::POWER_OFF), "{}", e);
        assert!(bus.ops[4..].iter().all(|(c, _)| *c <= 1), "after register 0 of each: CH1 and CH2 only");
        assert_eq!(bus.ops.len(), 4 + 818 + 500);
    }

    // Break it catches: a failed read of register 0 after the set-ups (or before them) without the power-off line.
    #[test]
    fn a_failed_status_read_says_to_power_off_too() {
        let n = 4 + 4 * 818;
        let mut bus = AfeBus { fail_at: Some(n + 2), ..Default::default() };
        let e = afe(&mut bus, false).unwrap_err();
        assert!(
            e.starts_with("CH3 register 0: line failed, after the four set-ups") && e.ends_with(b::POWER_OFF),
            "{}",
            e
        );
        let mut bus = AfeBus { fail_at: Some(1), ..Default::default() };
        let e = afe(&mut bus, false).unwrap_err();
        assert!(
            e.starts_with("CH2 register 0: line failed, before any set-up write") && e.ends_with(b::POWER_OFF),
            "{}",
            e
        );
        assert!(bus.ops.iter().all(|(_, o)| o.is_none()), "nothing written");
    }
}
