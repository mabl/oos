// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-fpgad mho-start --own`: OOS's own start of the MHO900's acquisition board (docs/mho.md, "OOS's own start").
//! `oos-mho-live` runs it at boot in an image that starts acquisition,
//! and by hand. It is `bringup --until first-frame`'s sequence with the sweep AUTO, without census 4 and with one
//! frame, at the scale `--scale-mv` (whole mV/div at each input, a key of the 1 MOhm grid, 1 to 10000, default 50),
//! offset `--offset-mv` and trigger level `--level-mv` (whole mV at the input, default 0,
//! within the scale's limits: `first_frame::check_settings`, the offset within the data sheet's range of the scale
//! and then within the input limit of its record's input gain), at the time base `--timebase-ns` (whole ns/div, a step
//! of the 1-2-5 grid, default 200000: the first target's 200 us/div) and the depth `--depth` (points, default 10000),
//! a pair that `horizontal::view` covers within the unit's memory limit for the inputs' wire lanes (`start_view`), at
//! position 0: the supplies, the clock (OOS's own table), the FPGA, PCIe, then a
//! check that the FPGA's thermal zone is there with a reading (the fan follows it), the front ends' set-up, the reads
//! of both ADCs, the ADC start with its per-start criteria, census 3 and its margin report (a data line's narrow run is
//! a WARNING line, not a failure), the first target (`first_frame::start`), one
//! Single as a self-test (a frame readable within the limit, of the size asked for, decoded; no signal needed: AUTO
//! triggers by itself), the stop. Then it hands the board's state over in RAM (`handover`) and prints the RESULT line
//! that names it, from which `oos-mho-live` restarts the screen on the board.
//!
//! It resolves the unit's analog identity first, once (`identity::resolve`: the model of vendor.bin, which `--model`
//! may only repeat; its inputs and model selector), then checks the scale, offset, level, time base and depth
//! (`--check` does only that, with no lock and nothing touched: `oos-mho-live` runs it before it takes the board from
//! the screen), then takes the board's lock, before any line is requested.
//! Before anything is switched on it checks: the hardware code (the straps; 3 only, the one code OOS's start covers),
//! the calibration files, the clock table; then, with `--yes`, it deletes an earlier start's hand-over. A refusal there
//! switches nothing on. The FPGA's zone must be there with a valid reading, enabled, governed by `step_wise`, with the
//! fan bound and below its hot trip (`board::check_fpga_zone`). A failure after the supplies are on stops the
//! acquisition if it was configured and switches the ADCs' and front ends' supplies off again in shutdown order
//! (`bringup::power_down`), the FPGA left powered; the RESULT line says where it stopped and why, and System info
//! shows it. `--power-off --yes` switches those supplies off alone, with the lock held and without reading the saved
//! setup: `oos-mho-live` runs it after a start that died without a RESULT line. Its report is quiet (`bringup::QUIET`):
//! `oos-mho-live` keeps it in /oos, where a report for posting collects it. It holds counts and verdicts, no word
//! read from the ADCs, no tap, code, sample or efuse word. The margin report's narrowest runs and warnings are its
//! only training results. Ran on an MHO984
//! (hardware code 3) at boot with the offset and level 0, by hand with `--offset-mv` and `--level-mv`, and `--check`
//! refused a level beyond its limit; `--scale-mv` at the scales from 5 mV/div to 5 V/div; `--timebase-ns`, `--depth`
//! and the failure paths have not run on hardware.

use super::bringup as bu;
use oos_hal::dho::bus::Bus;
use oos_hal::dho::gpio::Line;
use oos_hal::mho::{
    acq, adc_start, afe_init, board, bringup as b, calfiles, first_frame as ff, handover, identity, start_inputs,
};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the FPGA's thermal zone may take to appear with a valid reading after PCIe, and the wait between looks.
const ZONE_LIMIT_MS: u64 = 5000;
const ZONE_POLL_MS: u64 = 100;

/// The start's setting from `--scale-mv` (scale at the input, whole mV/div, once, a key of the 1 MOhm grid; 50
/// when not given), DC, full bandwidth, `--offset-mv` and `--level-mv` (`bringup::offset_level`: the offset and
/// trigger level at its input, whole mV, 0 when not given, each once, within the scale's limits), the sweep AUTO (the
/// self-test needs no signal).
fn settings(args: &[String]) -> Result<ff::Settings, String> {
    if args.iter().filter(|a| *a == "--scale-mv").count() > 1 {
        return Err("--scale-mv given twice".into());
    }
    let scale_nv = match super::opt(args, "--scale-mv") {
        None => ff::SCALE_NV,
        Some(v) => v
            .parse::<i64>()
            .ok()
            .and_then(|mv| mv.checked_mul(1_000_000))
            .filter(|&nv| ff::on_grid(nv))
            .ok_or("--scale-mv takes whole millivolts per division of the 1 MOhm grid, 1 to 10000")?,
    };
    bu::offset_level(args, ff::Sweep::Auto, ff::Vertical { scale_nv, ..ff::FIRST })
}

/// The start's horizontal setting from `--timebase-ns` (whole ns/div, once, a step of the 1-2-5 grid; the first
/// target's 200 us/div when not given) and `--depth` (points, once; 10000 when not given), at position 0, a pair
/// `first_frame::view` covers.
fn horizontal(args: &[String]) -> Result<ff::Horizontal, String> {
    for k in ["--timebase-ns", "--depth"] {
        if args.iter().filter(|a| *a == k).count() > 1 {
            return Err(format!("{} given twice", k));
        }
    }
    let timebase_fs = match super::opt(args, "--timebase-ns") {
        None => ff::TIMEBASE_FS,
        Some(v) => v
            .parse::<i64>()
            .ok()
            .and_then(|ns| ns.checked_mul(1_000_000))
            .filter(|&fs| ff::timebase_on_grid(fs))
            .ok_or("--timebase-ns takes whole nanoseconds per division of the 1-2-5 grid")?,
    };
    let depth = match super::opt(args, "--depth") {
        None => ff::DEPTH,
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|d| ff::DEPTHS.contains(d))
            .ok_or("--depth takes the points 1000, 10000, 100000, 1000000, 10000000, 25000000, 50000000 or 100000000")?,
    };
    let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
    ff::view(&h)?.full_batch(ff::LaneMode::Single)?;
    Ok(h)
}

/// The start's view of `h` with the inputs of `shape`, its record within the unit's memory limit for the layout's wire
/// lanes (`AcquisitionShape::depth_ceiling` of `limits`): `--check` and the start refuse a deeper one, and a shortened
/// batch (`View::short_batch`), before the lock.
fn start_view(
    shape: ff::AcquisitionShape,
    h: &ff::Horizontal,
    limits: &oos_hal::model::Limits,
    cells: ff::RateCells,
) -> Result<ff::View, String> {
    shape.view_within(h, ff::Processing::Normal, cells, shape.depth_ceiling(limits))?.full_batch(shape.lane_mode())
}

/// The start's rate cells (`RateCells::when`, as the screen and the owner take them) and the Stray table they need:
/// where `h` with the 1 GSa/s cell is at that rate, the cell with the input's Stray table, read once for the check and
/// the start; a table that does not read gives 500 MSa/s with the full bandwidth, as on the screen, and says why. An
/// offline plan reads nothing and plans the cell.
fn start_cells(
    shape: ff::AcquisitionShape,
    h: &ff::Horizontal,
    mode: Mode,
    read: impl FnOnce() -> Result<calfiles::StrayTable, String>,
) -> (ff::RateCells, Option<calfiles::StrayTable>) {
    let high = shape.view(h, ff::Processing::Normal, ff::RateCells::HIGH).is_ok_and(|v| v.rate == ff::SINGLE_HIGH_RATE);
    if !high {
        return (ff::RateCells::STANDARD, None);
    }
    if mode == Mode::Plan {
        return (ff::RateCells::HIGH, None);
    }
    match read() {
        Ok(table) => (ff::RateCells::when(true, true, ff::Processing::Normal), Some(table)),
        Err(e) => {
            println!("mho-start: 1 GSa/s not applied ({}): 500 MSa/s with the full bandwidth", e);
            (ff::RateCells::when(false, true, ff::Processing::Normal), None)
        }
    }
}

/// What the start needs, read and checked before anything is switched on.
struct Inputs {
    shape: ff::AcquisitionShape,
    settings: ff::Settings,
    horizontal: ff::Horizontal,
    code: u32,
    image: &'static str,
    words: Vec<u32>,
    source: String,
    cal: [Option<ff::Cal>; 4],
    files: Vec<String>,
    model: String,
    mode0: adc_start::Mode0,
    stray: Option<calfiles::StrayTable>,
    model_selector: u32,
    boot: String,
    serial: u64,
}

pub(super) fn run(argv: &[String]) -> i32 {
    bu::QUIET.store(true, std::sync::atomic::Ordering::Relaxed);
    dispatch(
        argv,
        run_start,
        || super::take_board("oos-fpgad mho-start --own", "RESULT: refused"),
        || handover::remove(Path::new(handover::STATE)),
        supplies_off,
    )
}

// The board dispatcher passes the executable and subcommand as well as the options.
fn options(argv: &[String]) -> &[String] {
    argv.get(2..).unwrap_or_default()
}

/// Reserve the power-off option even when malformed, so it cannot fall through to either acquisition start.
pub(super) fn power_off_requested(argv: &[String]) -> bool {
    options(argv).iter().any(|a| a == "--power-off" || a.starts_with("--power-off="))
}

fn dispatch<L>(
    argv: &[String],
    run_start: impl FnOnce(&[String]) -> i32,
    take_lock: impl FnOnce() -> Option<L>,
    forget: impl FnOnce() -> Result<(), String>,
    off: impl FnOnce() -> Result<String, String>,
) -> i32 {
    if !power_off_requested(argv) {
        return run_start(argv);
    }
    // Release must not depend on acquisition preflight: an explicit start can have bypassed the saved setup.
    let args = options(argv);
    let count = |flag: &str| args.iter().filter(|a| a.as_str() == flag).count();
    let yes = count("--yes");
    if count("--own") != 1 || count("--power-off") != 1 || yes > 1 || args.len() != 2 + yes {
        println!("RESULT: refused: use mho-start --own --power-off [--yes] with no other arguments");
        return 2;
    }
    let Some(_lock) = take_lock() else { return 2 };
    power_off(args, forget, off)
}

fn run_start(args: &[String]) -> i32 {
    let mode = Mode::of(args);
    let analog = match authority(oos_hal::model::platform(), mode) {
        Ok(a) => a,
        Err(e) => {
            println!("RESULT: refused: {}: {}; nothing switched on", mode.whose(), e);
            return 2;
        }
    };
    let shape = match selection(args, &analog) {
        Ok(ch) => ch,
        Err(e) => {
            println!("RESULT: refused: {}; nothing switched on", e);
            return 2;
        }
    };
    let channel = shape.trigger();
    let ch = channel.index() + 1;
    let inputs_name = shape.active().map(|(_, c)| format!("CH{}", c.index() + 1)).collect::<Vec<_>>().join("+");
    println!(
        "mho-start --own: OOS's own start of the acquisition board: {} at 1 MOhm, DC, edge trigger \
         on CH{}, sweep AUTO", inputs_name, ch
    );
    println!("mho-start: the unit: {}", analog.line());
    let (settings, h, v, stray) = match settings(args).and_then(|s| horizontal(args).map(|h| (s, h))) {
        Ok((s, h)) => {
            let read = || calfiles::StrayTable::read(channel, Path::new(calfiles::DATA_DIR));
            let (cells, stray) = start_cells(shape, &h, mode, read);
            match start_view(shape, &h, &oos_hal::model::platform().limits, cells) {
                Ok(v) => {
                    let mut s = s;
                    if v.rate == ff::SINGLE_HIGH_RATE {
                        s.vertical.band = ff::Band::Limit20;
                    }
                    (s, h, v, stray)
                }
                Err(e) => {
                    println!("RESULT: refused: {}; nothing switched on", e);
                    return 2;
                }
            }
        }
        Err(e) => {
            println!("RESULT: refused: {}; nothing switched on", e);
            return 2;
        }
    };
    println!(
        "mho-start: {} at {} mV/div, offset {} mV, the trigger level {} mV; {}, {} points per channel ({} Sa/s)",
        inputs_name,
        settings.vertical.scale_nv / 1_000_000,
        settings.offset_nv / 1_000_000,
        settings.level_nv / 1_000_000,
        ff::timebase_text(h.timebase_fs),
        ff::depth_text(h.depth),
        v.rate
    );
    if mode != Mode::Start {
        // the selection this check took, for `oos-mho-live` to start with (`start_inputs::text`); a plan's, offline
        print!("SELECTION: {}", start_inputs::text(shape));
        if v.rate == ff::SINGLE_HIGH_RATE {
            println!("mho-start: 1 GSa/s uses the analogue 20 MHz limit and the input's Stray file");
        }
        if mode == Mode::Plan {
            println!(
                "PLANNED: {}; offline, planning only: no start is authorized by it, nothing taken or touched",
                analog.line()
            );
            return 0;
        }
        println!(
            "mho-start --own --check: within the scale's limits (the offset within the data sheet's range; the record's \
             own limit is checked when the calibration is read), a time base and depth covered; nothing taken or touched"
        );
        return 0;
    }
    // the board's lock before the first line is requested (the straps), held for the run
    let Some(lock) = super::take_board("oos-fpgad mho-start --own", "RESULT: refused") else { return 2 };
    let inputs = match inputs(args, (settings, h, stray), shape, &analog) {
        Ok(i) => i,
        Err(e) => {
            println!("RESULT: refused: {}; nothing switched on", e);
            return 2;
        }
    };
    if !args.iter().any(|a| a == "--yes") {
        println!(
            "mho-start --own: this switches on the acquisition board's supplies, writes its clock chip, FPGA, front ends \
             and ADCs, configures the first target, takes one frame as a self-test and hands the board's state over in \
             RAM (volatile: all of it is gone at power-off); a failure after the supplies are on switches the ADCs' and \
             front ends' supplies off again. Run again with --yes to go on."
        );
        return 0;
    }
    if !super::forget_handover("RESULT: refused") {
        return 2;
    }
    let mut session = ff::Session::new(lock);
    let mut configured = None;
    match start(&inputs, &mut session, &mut configured) {
        Ok(()) => {
            println!(
                "{}",
                handover::result_line_for(
                    inputs.serial,
                    inputs.settings.vertical.scale_nv,
                    &inputs.horizontal,
                    shape,
                    v.rate
                )
            );
            0
        }
        Err((step, e)) => {
            let had_target = configured.is_some();
            let off = session.shutdown_releasing(configured.take(), || {
                if had_target {
                    println!("mho-start: the acquisition stopped");
                }
                supplies_off()
            }).unwrap_or_else(|e| e);
            println!("RESULT: the own start stopped at {}: {}; {}", step, e, off);
            1
        }
    }
}

/// What `mho-start --own` was asked for: an offline plan (`--plan`, `mod::identity_refusal` keeps it apart from
/// `--check`, `--yes` and the release), the check before a start (`--check`), or the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Plan,
    Check,
    Start,
}

impl Mode {
    fn of(args: &[String]) -> Mode {
        if args.iter().any(|a| a == "--plan") {
            Mode::Plan
        } else if args.iter().any(|a| a == "--check") {
            Mode::Check
        } else {
            Mode::Start
        }
    }

    fn whose(self) -> &'static str {
        if self == Mode::Plan {
            "the planned model"
        } else {
            "the unit's identity"
        }
    }
}

/// The run's analog identity, resolved once before anything else: for a check and a start the unit's own
/// (`identity::Purpose::Acquire`, the resolution the screen's own path takes too), so that a check names a selection
/// only for an identity a start takes; for a plan the model named (`identity::planned`), which authorizes nothing.
fn authority(p: &oos_hal::model::Platform, mode: Mode) -> Result<identity::Analog, String> {
    match mode {
        Mode::Plan => identity::planned(p),
        Mode::Check | Mode::Start => identity::resolve(p, identity::Purpose::Acquire),
    }
}

/// The inputs and trigger source of `--channel` and `--trigger-channel`, else the saved setup's, fitted to the inputs
/// of `analog`.
fn selection(args: &[String], analog: &identity::Analog) -> Result<ff::AcquisitionShape, String> {
    for k in ["--channel", "--trigger-channel"] {
        if args.iter().filter(|a| *a == k).count() > 1 {
            return Err(format!("{k} given twice"));
        }
    }
    let trigger = super::opt(args, "--trigger-channel").map(start_inputs::channel).transpose()?;
    if let Some(list) = super::opt(args, "--channel") {
        start_inputs::explicit(list, trigger).and_then(|s| analog.fit(s))
    } else if trigger.is_some() {
        Err("--trigger-channel requires --channel".into())
    } else {
        start_inputs::read_at(Path::new(start_inputs::SAVED_SETUP)).and_then(|s| analog.fit(s))
    }
}

/// The ADCs' and front ends' supplies switched off in shutdown order (`bringup::power_down`),
/// the FPGA's left on: what the RESULT line says about it, Err when a supply did not switch.
fn supplies_off() -> Result<String, String> {
    b::power_down(
        &mut |n, on| {
            let l = Line::output(n, on).map_err(|e| format!("{}: {}", n, e))?;
            drop(l); // the line keeps its level
            println!("mho-start: {} = {}", n, on as u8);
            Ok(())
        },
        &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
    )
}

/// `--power-off` (with the lock held): the ADCs' and front ends' supplies switched off, for `oos-mho-live` after a
/// start that ended without a RESULT line (the process died): nothing else is written, no acquisition is stopped (the
/// shadows a stop is composed from died with the start). Without `--yes` it says what it would do. With it, after the
/// hand-over removal is attempted (`forget`), it switches (`off`) even if removal failed. It exits 0 only when the
/// hand-over is gone and every supply switched off, else 1 with the
/// reason in its RESULT line, so that its caller does not take a board still (partly) powered for one switched off.
fn power_off(args: &[String], forget: impl FnOnce() -> Result<(), String>, off: impl FnOnce() -> Result<String, String>) -> i32 {
    if !args.iter().any(|a| a == "--yes") {
        println!("mho-start --own --power-off: switches the ADCs' and front ends' supplies off; run again with --yes");
        return 0;
    }
    let forgotten = forget();
    let off = off();
    let ok = forgotten.is_ok() && off.is_ok();
    let said = off.unwrap_or_else(|e| e);
    match forgotten {
        Ok(()) => println!("RESULT: the own start's supplies: {}", said),
        Err(e) => println!("RESULT: the own start's supplies: {}; earlier hand-over could not be removed: {}; power the unit off", said, e),
    }
    if ok { 0 } else { 1 }
}

/// The inputs from the options and the unit, each checked, with the checked offset and level `settings`, the
/// horizontal setting `horizontal` and the Stray table of its 1 GSa/s cell (`start_cells`): the hardware
/// code (`--hw-code` for a bench run, else the straps'; the front ends' set-up and the supply cycle must both take it),
/// the calibration files of the first target and `cal_adc.hex`, the clock table, the boot's ID and a new serial.
fn inputs(
    args: &[String],
    (settings, horizontal, stray): (ff::Settings, ff::Horizontal, Option<calfiles::StrayTable>),
    shape: ff::AcquisitionShape,
    analog: &identity::Analog,
) -> Result<Inputs, String> {
    let given = match super::opt(args, "--hw-code") {
        Some(c) => Some(c.parse::<u32>().map_err(|_| "--hw-code takes a number")?),
        None => None,
    };
    let straps = bu::straps();
    let code = given.or(straps).ok_or("the hardware-code straps could not be read")?;
    afe_init::check_code(code, straps)?;
    b::check_cycle_code(code, straps)?;
    let Some(image) = acq::fpga_image(code) else {
        return Err(format!("no FPGA image for hardware code {}", code));
    };
    let dirs = [calfiles::DATA_DIR, calfiles::DEFAULT_DIR];
    if stray.as_ref().is_some_and(calfiles::StrayTable::uncorrected) {
        println!("mho-start: {}", calfiles::STRAY_UNCORRECTED);
    }
    let bu::FirstFrameFiles { channels: cal, description, model, selector: model_selector, paths: mut files } =
        bu::first_frame_files_for(analog, &dirs, &settings.vertical, shape)?;
    for c in cal.iter().flatten() {
        ff::check_settings(&settings, c.offset_limit_nv())?;
    }
    println!("mho-start: the start's calibration: {}", description);
    let (mode0, adc_from) = bu::cal_adc(&dirs)?;
    println!("mho-start: {}: passed, its mode-0 fields within their ranges", adc_from);
    let (words, source) = bu::clock_source(code, None)?;
    files.push(adc_from);
    Ok(Inputs {
        shape,
        settings,
        horizontal,
        code,
        image,
        words,
        source,
        cal,
        files,
        model,
        mode0,
        stray,
        model_selector,
        boot: handover::boot_id()?,
        serial: handover::new_serial()?,
    })
}

/// The steps in order, each announced. Shutdown is owed before the first supply request, and the I/O
/// mapping is available for a stop once there is a configured target to stop.
fn start(
    i: &Inputs,
    session: &mut ff::Session,
    configured: &mut Option<bu::FirstIo>,
) -> Result<(), (&'static str, String)> {
    let step = |name: &'static str| {
        println!("---- {}", name);
        move |e: String| (name, e)
    };
    let e = step("power");
    session.require_power_cleanup().map_err(|why| e(why.into()))?;
    bu::power(&[b::line::ADC_POWER, b::line::AFE_POWER]).map_err(e)?;
    let e = step("clock");
    bu::clock(&i.words, &i.source).map_err(e)?;
    let e = step("fpga");
    bu::power(&[b::line::FPGA_POWER]).and_then(|_| bu::fpga(i.image)).map_err(e)?;
    let e = step("pcie");
    let fpga_version = bu::pcie_version().map_err(e)?;
    let e = step("fpga-zone");
    println!("mho-start: {}", wait_zone().map_err(e)?);
    let e = step("afe");
    let chips = bu::afe(&mut afe_init::GpioBus::open().map_err(&e)?, false).map_err(e)?;
    let e = step("adc");
    bu::adc(i.code, true).map_err(e)?;
    let e = step("adc-start");
    let (mut starts, mut started) = (Vec::new(), None);
    let mut adc_io = bu::AdcIo::open().map_err(&e)?;
    let r = bu::adc_start_step(&mut adc_io, &i.mode0, false, 0, &mut starts, &mut started);
    if let Some(s) = starts.last() {
        println!("mho-start: {}", adc_start::start_line(s));
        // the margin report; its warnings unprefixed, for oos-mho-live to hand to System info
        for l in adc_start::margin_lines(s) {
            if l.starts_with("WARNING:") {
                println!("{}", l);
            } else {
                println!("mho-start: {}", l);
            }
        }
    }
    r.map_err(&e)?;
    let (mut shadows, mut fpga) = started.ok_or("the ADC start left no state".to_string()).map_err(e)?;
    let e = step("first-target");
    let ch = i.shape.trigger().index();
    let mut io = bu::FirstIo {
        adc: bu::AdcIo::open().map_err(&e)?,
        afe: afe_init::GpioBus::open().map_err(&e)?,
        gear: std::array::from_fn(|_| None),
    };
    let (view, afe) = first_target(session, i, &mut io, &chips, &mut shadows, &mut fpga).map_err(&e)?;
    let io = configured.insert(io);
    let e = step("self-test");
    let (frames, us) = self_test(session, io, &view).map_err(&e)?;
    let status = io.rd(ff::spu::SCU_MASK);
    session.request_stop(io).map_err(|why| e(why.into()))?;
    println!(
        "mho-start: self-test frame: {} of 1 readable {} ms after the arm, {} bytes, decoded; the acquisition stopped",
        frames.len(),
        us / 1000,
        ff::frame_bytes(view.points, session.snapshot().lanes())
    );
    println!(
        "mho-start: 0x4020 with the sweep AUTO reads bit 7 {} and bit 11 {} (read back following the sweep on the unit; \
         never written)",
        (status & ff::spu::SWEEP_STATUS_AUTO != 0) as u8,
        (status & ff::spu::SWEEP_STATUS_NORMAL != 0) as u8
    );
    let e = step("hand-over");
    let cal_for = |c: usize| {
        let lane = i.shape.wire_lane(ff::AnalogChannel::from_index(c).expect("physical input"))?;
        i.cal[lane].as_ref()
    };
    let primary = cal_for(ch).expect("active trigger");
    let gain_and_dac = |c: &ff::Cal| (ff::wpu(c.record.gain).effective, ff::OffsetDac::of(c));
    session.publish(|scope| handover::write(Path::new(handover::STATE), &handover::State {
        boot: i.boot.clone(),
        serial: i.serial,
        hw_code: i.code,
        fpga_version,
        model: i.model.clone(),
        selector: i.model_selector,
        cal: i.files.clone(),
        settings: i.settings,
        horizontal: i.horizontal,
        gain: ff::wpu(primary.record.gain).effective,
        dac: ff::OffsetDac::of(primary),
        extra_cal: std::array::from_fn(|c| if c == ch { None } else { cal_for(c).map(gain_and_dac) }),
        scope,
        adc: shadows,
        afe,
        gear: std::array::from_fn(|c| cal_for(c).map(|cal| ff::GEAR_HIZ[cal.input() + 1])),
        taken: None,
    })).map_err(e)?;
    println!("mho-start: the board's state handed over in {} (RAM, root's alone)", handover::STATE);
    Ok(())
}

fn first_target(
    session: &mut ff::Session,
    i: &Inputs,
    io: &mut bu::FirstIo,
    chips: &[afe_init::Chip],
    shadows: &mut adc_start::Shadows,
    fpga: &mut adc_start::Fpga,
) -> Result<(ff::View, [[u16; 26]; 4]), String> {
    let ch = i.shape.trigger().index();
    let shadow = |c: usize| {
        chips.get(c).map(|c| ff::afe_shadows(&c.words)).ok_or_else(|| format!("CH{} was not set up", c + 1))
    };
    if i.shape.lanes() != 1 {
        let mut active = [None; 4];
        for (lane, input) in i.shape.active() {
            active[lane] = Some(ff::AfeShadow::from_registers(input, &shadow(input.index())?));
        }
        let channels = std::array::from_fn(|lane| i.cal[lane].as_ref().map(|cal| (cal, &i.settings)));
        let view = session.start_group(io, i.shape, channels, &i.horizontal, (shadows, fpga), &mut active)?;
        let mut all = afe_words(chips, &[], ch);
        for (lane, channel) in i.shape.active() {
            let shadow = active[lane].as_ref().expect("configured AFE");
            all[channel.index()] = handover::AFE_REGS.map(|r| shadow.words()[r as usize]);
        }
        return Ok((view, all));
    }
    let afe = ff::AfeShadow::from_registers(i.shape.trigger(), &shadow(ch)?);
    let cal = i.cal[0].as_ref().expect("single calibration");
    let (report, res) = session.start_single_calibrated(
        io,
        (cal, &i.settings, &i.horizontal, i.stray.as_ref()),
        (shadows, fpga),
        &afe,
    );
    for l in ff::report_lines(&report, false) {
        println!("mho-start: {}", l);
    }
    Ok((res?, afe_words(chips, &report.afe_input, ch)))
}

/// The front ends' words of `handover::AFE_REGS`, CH1 first: each chip's after its set-up (`afe_init::shadows_after`
/// of its efuse words), CH4's after the first target's application (`ch4`).
fn afe_words(chips: &[afe_init::Chip], selected: &[(u8, u16)], channel: usize) -> [[u16; 26]; 4] {
    std::array::from_fn(|c| {
        let set: Vec<(u8, u16)> = if c == channel {
            selected.to_vec()
        } else {
            chips.get(c).map(|x| afe_init::shadows_after(&x.words)).unwrap_or_default()
        };
        handover::AFE_REGS.map(|r| set.iter().find(|x| x.0 == r).map_or(0, |x| x.1))
    })
}

/// One Single from frame 0 on the configured first target: the capture, the poll (AUTO triggers within its timeout,
/// so a frame must come within the poll's limit whatever the input), the read of
/// exactly one frame of the view's points.
fn self_test(session: &mut ff::Session, io: &mut bu::FirstIo, v: &ff::View) -> Result<(Vec<ff::Frame>, u64), String> {
    let range = ff::CaptureRange::new(v.cap, 0, std::num::NonZeroU32::MIN)?;
    session.arm(io, range)?;
    let mut armed = session.armed()?;
    let (n, us) = armed.poll(io)?;
    let frames = armed.read(io, n)?;
    if frames.len() != 1 || frames[0].codes.len() != v.points as usize * session.snapshot().lanes() as usize {
        return Err(format!("the Single gave {} frame(s), not one of {} points", frames.len(), v.points));
    }
    Ok((frames, us))
}

/// The zone the fan follows (`board::fan_zone`: the FPGA's, or the CPU's in OOS's kernel, which has no FPGA zone),
/// looked at every `ZONE_POLL_MS` until it has a reading or `ZONE_LIMIT_MS` passed, then checked
/// (`board::check_zone`): the start goes on only when the fan follows that zone and it is below its limit.
fn wait_zone() -> Result<String, String> {
    let dir = Path::new("/sys/class/thermal");
    let t = Instant::now();
    loop {
        let (name, z) = board::fan_zone(dir, board::fpga_zone_described());
        let reading = matches!(z, board::FpgaZone::Reading { .. });
        if reading || t.elapsed() >= Duration::from_millis(ZONE_LIMIT_MS) {
            return board::check_zone(name, &z).map_err(|e| format!("{} within {} s of PCIe", e, ZONE_LIMIT_MS / 1000));
        }
        std::thread::sleep(Duration::from_millis(ZONE_POLL_MS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn own_argv(args: &[&str]) -> Vec<String> {
        ["oos-fpgad", "mho-start"].into_iter().chain(args.iter().copied()).map(str::to_string).collect()
    }

    #[test]
    fn power_off_does_not_run_acquisition_preflight() {
        struct Lock<'a>(&'a RefCell<Vec<&'static str>>);
        impl Drop for Lock<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().push("unlock");
            }
        }

        // every saved selection the start refuses: none the start takes, a stale or missing record, CH3 on a
        // 2-channel model
        for saved in [
            Err::<(), String>("the saved setup has no supported analog selection".into()),
            Err("the saved setup's selection is not ready".into()),
            start_inputs::fitted(start_inputs::explicit("3", None).unwrap(), 2).map(drop),
        ] {
            let trace = RefCell::new(Vec::new());
            let run = |argv: Vec<String>, lock: bool| {
                trace.borrow_mut().clear();
                dispatch(
                    &argv,
                    |args| {
                        assert_eq!(args, argv);
                        trace.borrow_mut().push("preflight");
                        if saved.is_err() { 2 } else { 0 }
                    },
                    || {
                        trace.borrow_mut().push("lock");
                        lock.then(|| Lock(&trace))
                    },
                    || {
                        trace.borrow_mut().push("forget");
                        Ok(())
                    },
                    || {
                        trace.borrow_mut().push("off");
                        Ok("supplies off".into())
                    },
                )
            };
            for args in [["--own", "--yes"], ["--own", "--check"]] {
                assert_eq!(run(own_argv(&args), true), 2);
                assert_eq!(*trace.borrow(), ["preflight"]);
            }
            assert_eq!(run(own_argv(&["--own", "--power-off", "--yes"]), true), 0);
            assert_eq!(*trace.borrow(), ["lock", "forget", "off", "unlock"]);
            assert_eq!(run(own_argv(&["--own", "--power-off"]), true), 0);
            assert_eq!(*trace.borrow(), ["lock", "unlock"]);
            let mut unconfirmed = own_argv(&["--own", "--power-off"]);
            unconfirmed[0] = "--yes".into();
            assert_eq!(run(unconfirmed, true), 0);
            assert_eq!(*trace.borrow(), ["lock", "unlock"]);
            assert_eq!(run(own_argv(&["--own", "--power-off", "--yes"]), false), 2);
            assert_eq!(*trace.borrow(), ["lock"]);
        }
    }

    // Break it catches: a forced, unknown or label model taken for a start or its check, `--check` and the start
    // disagreeing on the identity without saying so, a selection fitted to more inputs than the identity has.
    #[test]
    fn the_start_and_its_check_take_the_one_identity() {
        use oos_hal::model::Platform;
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Mode::of(&a(&["--own", "--plan", "--model", "MHO984"])), Mode::Plan);
        assert_eq!(Mode::of(&a(&["--own", "--check", "--model", "MHO984"])), Mode::Check);
        assert_eq!(Mode::of(&a(&["--own", "--yes"])), Mode::Start);
        let forced = Platform::build(None, None, Some("MHO984"));
        for mode in [Mode::Start, Mode::Check] {
            let e = authority(&forced, mode).unwrap_err();
            assert!(e.contains("not read from the unit's vendor.bin"), "{mode:?}: {e}");
        }
        let planned = authority(&forced, Mode::Plan).unwrap();
        assert_eq!((planned.name(), planned.proof, planned.selector()), ("MHO984", identity::Proof::Forced, 17));
        let label = authority(&Platform::build(None, None, Some("MHO982")), Mode::Plan).unwrap();
        assert_eq!((label.name(), label.channels), ("MHO982", 2), "a label is planned on its two inputs");
        for name in ["MHO900", "XYZ"] {
            assert!(authority(&Platform::build(None, None, Some(name)), Mode::Plan).is_err(), "{name}");
        }
        assert!(authority(&Platform::build(None, None, None), Mode::Plan).unwrap_err().contains("only assumed"));
        let two = identity::Analog { channels: 2, ..planned };
        assert!(selection(&a(&["--channel", "1,2"]), &two).is_ok());
        let e = selection(&a(&["--channel", "2,3"]), &two).unwrap_err();
        assert_eq!(e, "CH3 is not an input of this model (2 channels)");
    }

    #[test]
    fn malformed_power_off_never_takes_the_lock_or_runs_a_start() {
        for args in [
            &["--own", "--power-off", "--yes", "--check"][..],
            &["--own", "--power-off", "--yes", "--input-file", "file"],
            &["--own", "--power-off", "--yes", "--channel", "2"],
            &["--own", "--power-off", "--yes", "--offset-mv"],
            &["--own", "--power-off", "--yes", "--unexpected"],
            &["--own", "--power-off", "--yes", "extra"],
            &["--own", "--power-off", "--yes", "--yes"],
            &["--own", "--power-off", "--yes", "--own"],
            &["--own", "--power-off", "--yes", "--power-off"],
            &["--own", "--power-off=yes", "--yes"],
            &["--power-off", "--yes"],
        ] {
            let argv = own_argv(args);
            assert_eq!(
                dispatch::<()>(
                    &argv,
                    |_| panic!("unexpected acquisition preflight"),
                    || panic!("unexpected lock request"),
                    || panic!("unexpected hand-over removal"),
                    || panic!("unexpected supply release"),
                ),
                2,
                "{args:?}",
            );
        }
    }

    // Break it catches: a channel taken from a value that is not the literal digit ("+1", "04"), the default not CH4.
    #[test]
    fn own_channel_option_is_one_based_and_checks_the_requested_source() {
        let four = identity::Analog {
            profile: identity::profile("MHO984").unwrap(),
            channels: 4,
            policy: oos_hal::model::LimitsPolicy::Model,
            proof: identity::Proof::Vendor,
        };
        let selection = |args: &[String]| selection(args, &four);
        assert_eq!(selection(&["--channel".into(), "1,4".into()]).unwrap().pair_inputs(), Some(ff::PairInputs::Ch1Ch4));
        for n in 1..=4 {
            let args = ["--channel".to_owned(), n.to_string()];
            assert_eq!(selection(&args).unwrap().trigger().index(), n - 1);
        }
        for n in ["0", "5", "1+4", "bad", "+1", "01", "04", " 1", "1 ", "", "1,1", "4,1", "1,4,", "1,,4"] {
            assert!(selection(&["--channel".into(), n.into()]).is_err());
        }
        for mask in 1u32..=15 {
            let list = (0..4).filter(|i| mask & (1 << i) != 0).map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(",");
            let shape = selection(&["--channel".into(), list]).unwrap();
            assert_eq!(shape.mask(), mask);
            assert_eq!(shape.trigger().index(), mask.trailing_zeros() as usize);
        }
        assert!(selection(&["--channel".into(), "1".into(), "--channel".into(), "4".into()]).is_err());
        let args = ["--channel", "1,4", "--trigger-channel", "4"].map(str::to_string);
        assert_eq!(selection(&args).unwrap().trigger(), ff::AnalogChannel::Ch4);
    }

    // Break it catches: `--power-off --yes` exiting 0 when a supply write failed, or 1 when both switched; a switch
    // without `--yes`, or failing to switch supplies off after the hand-over could not be deleted.
    #[test]
    fn the_power_off_fails_when_a_supply_did_not_switch() {
        let yes = ["--power-off".to_string(), "--yes".to_string()];
        let run = |args: &[String], forget: bool, bad: Option<&'static str>| {
            let tried = std::cell::RefCell::new(Vec::new());
            let code = power_off(
                args,
                || if forget { Ok(()) } else { Err("remove failed".into()) },
                || {
                    b::power_down(
                        &mut |n, _| {
                            tried.borrow_mut().push(n.to_string());
                            if Some(n) == bad {
                                Err(format!("{}: write failed", n))
                            } else {
                                Ok(())
                            }
                        },
                        &mut |_| {},
                    )
                },
            );
            (code, tried.into_inner().join(" "))
        };
        let both = "afe_power adc_power".to_string();
        assert_eq!(run(&yes, true, None), (0, both.clone()));
        assert_eq!(run(&yes, true, Some(b::line::ADC_POWER)), (1, both.clone()), "the second line failing");
        assert_eq!(run(&yes, true, Some(b::line::AFE_POWER)), (1, both.clone()), "the first line failing");
        assert_eq!(run(&yes[..1], true, None), (0, String::new()), "without --yes nothing is switched");
        assert_eq!(run(&yes, false, None), (1, both), "a hand-over that stays: both supplies still switched off");
    }

    // Break it catches: a value in other units than whole millivolts taken, the defaults not 0 and AUTO, a setting
    // outside the first target's limits taken (the offset's ±1 V, the level's 4.5 divisions about the screen's centre),
    // an option given twice taken by its first value.
    #[test]
    fn the_offset_and_level_are_whole_millivolts_within_the_limits() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(settings(&a(&["--yes"])).unwrap(), ff::Settings { offset_nv: 0, level_nv: 0, sweep: ff::Sweep::Auto, vertical: ff::FIRST });
        let s = settings(&a(&["--offset-mv", "-150", "--level-mv", "150", "--yes"])).unwrap();
        assert_eq!((s.offset_nv, s.level_nv, s.sweep), (-150_000_000, 150_000_000, ff::Sweep::Auto));
        assert!(settings(&a(&["--offset-mv", "1000", "--level-mv", "-1225"])).is_ok());
        for (bad, why) in [
            (a(&["--level-mv", "1.5"]), "--level-mv takes whole millivolts"),
            (a(&["--offset-mv", "x"]), "--offset-mv takes whole millivolts"),
            (a(&["--offset-mv", "1001"]), "beyond ±1000 mV"),
            (a(&["--offset-mv", "-99999999999999"]), "beyond ±1000 mV"),
            (a(&["--level-mv", "226"]), "outside -225 to 225 mV"),
            (a(&["--offset-mv", "-150", "--level-mv", "-76"]), "outside -75 to 375 mV"),
            (a(&["--level-mv", "0", "--level-mv", "350"]), "--level-mv given twice"),
            (a(&["--scale-mv", "0"]), "--scale-mv takes whole millivolts per division"),
            (a(&["--scale-mv", "20000"]), "--scale-mv takes whole millivolts per division"),
            (a(&["--scale-mv", "0.5"]), "--scale-mv takes whole millivolts per division"),
            (a(&["--scale-mv", "-50"]), "--scale-mv takes whole millivolts per division"),
            (a(&["--scale-mv", "99999999999999"]), "--scale-mv takes whole millivolts per division"),
            (a(&["--scale-mv", "50", "--scale-mv", "100"]), "--scale-mv given twice"),
            (a(&["--scale-mv", "65", "--offset-mv", "1001"]), "beyond ±1000 mV at 65 mV/div"),
            (a(&["--scale-mv", "66", "--offset-mv", "10001"]), "beyond ±10000 mV at 66 mV/div"),
            (a(&["--scale-mv", "100", "--level-mv", "451"]), "outside -450 to 450 mV"),
        ] {
            assert!(settings(&bad).unwrap_err().contains(why), "{:?}", bad);
        }
        // the scale's limits: the data sheet's offset ranges, the level within 4.5 divisions of the scale
        let s = settings(&a(&["--scale-mv", "100", "--offset-mv", "-2000", "--level-mv", "2450"])).unwrap();
        assert_eq!((s.vertical.scale_nv, s.offset_nv, s.level_nv), (100_000_000, -2_000_000_000, 2_450_000_000));
        assert_eq!((s.vertical.coupling, s.vertical.band), (ff::Coupling::Dc, ff::Band::Full));
        for (mv, offset, level) in [
            ("1", "1000", "-1000"),
            ("270", "10000", "-10000"),
            ("275", "20000", "-20000"),
            ("2750", "20000", "-20000"),
            ("10000", "-100000", "100000"),
        ] {
            let args = a(&["--scale-mv", mv, "--offset-mv", offset, "--level-mv", level]);
            assert!(settings(&args).is_ok(), "{} mV/div", mv);
        }
    }

    // Break it catches: a time base in other units than whole ns/div or off the 1-2-5 grid taken, a depth other than
    // the covered ones taken, a pair the view refuses taken (beyond one read, beyond 20 ms/div), one it covers refused
    // (a fraction of a sample per pixel, 5 us/div at 10k; a stock rate above 500 MSa/s, taken at 500 MSa/s),
    // the defaults not the first target's, an option given twice taken by its first value, a position other than 0.
    #[test]
    fn the_time_base_and_depth_are_whole_values_the_view_covers() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(horizontal(&a(&["--yes"])).unwrap(), ff::FIRST_HORIZONTAL);
        let h = horizontal(&a(&["--timebase-ns", "2000", "--depth", "10000"])).unwrap();
        assert_eq!(h, ff::Horizontal { timebase_fs: 2_000_000_000, depth: 10_000, delay_fs: 0 });
        assert_eq!(horizontal(&a(&["--timebase-ns", "200", "--depth", "1000"])).unwrap().timebase_fs, 200_000_000);
        assert_eq!(horizontal(&a(&["--depth", "1000000"])).unwrap().depth, 1_000_000, "1M at 200 us/div");
        assert_eq!(horizontal(&a(&["--timebase-ns", "20000000"])).unwrap().timebase_fs, 20_000_000_000_000);
        assert_eq!(horizontal(&a(&["--timebase-ns", "5000"])).unwrap().timebase_fs, 5_000_000_000, "125 MSa/s");
        assert_eq!(horizontal(&a(&["--timebase-ns", "500"])).unwrap().timebase_fs, 500_000_000, "2 GSa/s");
        for (bad, why) in [
            (a(&["--timebase-ns", "0.2"]), "--timebase-ns takes whole nanoseconds per division of the 1-2-5 grid"),
            (a(&["--timebase-ns", "300"]), "--timebase-ns takes whole nanoseconds"),
            (a(&["--timebase-ns", "-200000"]), "--timebase-ns takes whole nanoseconds"),
            (a(&["--timebase-ns", "99999999999999999"]), "--timebase-ns takes whole nanoseconds"),
            (a(&["--depth", "10k"]), "--depth takes the points"),
            (a(&["--depth", "5000000"]), "--depth takes the points"),
            (a(&["--depth", "0"]), "--depth takes the points"),
            (a(&["--timebase-ns", "50", "--depth", "1000"]), "50 ns/div at 1k points: a capture's frames do not fit"),
            (a(&["--timebase-ns", "50000000"]), "the record and AUTO's timeout take longer"),
            (a(&["--timebase-ns", "2000", "--timebase-ns", "200000"]), "--timebase-ns given twice"),
            (a(&["--depth", "1000", "--depth", "10000"]), "--depth given twice"),
        ] {
            assert!(horizontal(&bad).unwrap_err().contains(why), "{:?}: {:?}", bad, horizontal(&bad));
        }
    }

    // Break it catches: the start reading the Stray file where its setting is not at 1 GSa/s, or not reading it where
    // it is; a file that does not read refusing the start (the screen and the owner take 500 MSa/s with the full
    // bandwidth there) or leaving the 1 GSa/s cell; an offline plan reading a file; grouped inputs given the cell.
    #[test]
    fn the_start_takes_the_one_gigasample_cell_only_with_the_stray_table() {
        let one = ff::AcquisitionShape::from_mask(1, ff::AnalogChannel::Ch1).unwrap();
        let pair = ff::AcquisitionShape::from_mask(9, ff::AnalogChannel::Ch1).unwrap();
        let high = ff::Horizontal { timebase_fs: 1_000_000_000, depth: 10_000, delay_fs: 0 };
        let table = || {
            let stream = oos_hal::dho::calfile::build(&[0; 3648], (2026, 12, 6, 12, 0, 0));
            calfiles::StrayTable::from_stream(ff::AnalogChannel::Ch1, &stream).map_err(|e| e.to_string())
        };
        let unread = || -> Result<calfiles::StrayTable, String> { panic!("read where it is not needed") };
        let missing = || -> Result<calfiles::StrayTable, String> { Err("no Stray file".into()) };
        let limits = oos_hal::model::Limits::standard();
        let rate = |shape, cells| start_view(shape, &high, &limits, cells).map(|v| v.rate);
        let (cells, stray) = start_cells(one, &high, Mode::Start, table);
        assert_eq!((cells, stray.is_some(), rate(one, cells)), (ff::RateCells::HIGH, true, Ok(ff::SINGLE_HIGH_RATE)));
        let (cells, stray) = start_cells(one, &high, Mode::Check, missing);
        assert_eq!((cells, stray.is_some(), rate(one, cells)), (ff::RateCells::STANDARD, false, Ok(ff::RATE_MAX)));
        assert_eq!(start_cells(one, &high, Mode::Plan, unread).0, ff::RateCells::HIGH);
        assert_eq!(start_cells(pair, &high, Mode::Start, unread).0, ff::RateCells::STANDARD);
        assert_eq!(start_cells(one, &ff::FIRST_HORIZONTAL, Mode::Start, unread).0, ff::RateCells::STANDARD);
    }

    // Break it catches: a start at a shortened batch, which the screen takes only where it is switched on.
    #[test]
    fn the_start_refuses_a_shortened_batch_on_every_layout() {
        let limits = oos_hal::model::Limits::standard();
        for mask in [1, 3, 7, 15] {
            let shape = ff::AcquisitionShape::from_mask(mask, ff::AnalogChannel::Ch1).unwrap();
            for cells in [ff::RateCells::STANDARD, ff::RateCells::HIGH] {
                let at = |ns: i64| {
                    let h = ff::Horizontal { timebase_fs: ns * 1_000_000, depth: 1000, delay_fs: 0 };
                    start_view(shape, &h, &limits, cells)
                };
                assert!(at(50).unwrap_err().contains("frames do not fit one read"), "{mask}");
                assert!(at(1).is_err() && at(100).is_ok(), "{mask}");
            }
        }
    }

    // Break it catches: `--check` or the start taking a record above a lowered memory limit (an explicit depth, the
    // default 10k or a limit between two depths), three inputs judged by their count instead of their four wire lanes,
    // a raised limit admitting a depth the layout does not cover, the standard limits refusing a covered one.
    #[test]
    fn the_start_refuses_a_record_above_the_units_memory_limit() {
        let standard = oos_hal::model::Limits::standard();
        let mut raised = standard.clone();
        raised.max_mem = [1 << 40; 3];
        let mut lowered = standard.clone();
        lowered.max_mem = [1000, 10_000, 100_000];
        let mut between = standard.clone();
        between.max_mem = [2500, 99_999, 999_999];
        for mask in 1u32..=15 {
            for source in (0..4).filter(|c| mask & (1 << c) != 0) {
                let trigger = ff::AnalogChannel::from_index(source).unwrap();
                let shape = ff::AcquisitionShape::from_mask(mask, trigger).unwrap();
                let lane = [0, 0, 1, 1, 2][shape.lanes() as usize];
                for depth in ff::DEPTHS {
                    for timebase_fs in [ff::TIMEBASE_FS, 10 * ff::TIMEBASE_FS, 100 * ff::TIMEBASE_FS] {
                        let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
                        let covered = shape.view(&h, ff::Processing::Normal, ff::RateCells::STANDARD);
                        assert_eq!(start_view(shape, &h, &standard, ff::RateCells::STANDARD), covered, "{mask} {depth}");
                        assert_eq!(start_view(shape, &h, &raised, ff::RateCells::STANDARD), covered, "{mask} {depth}");
                        for limits in [&lowered, &between] {
                            let got = start_view(shape, &h, limits, ff::RateCells::STANDARD);
                            if u64::from(depth) > limits.max_mem[lane] && covered.is_ok() {
                                assert!(got.unwrap_err().contains("above this unit's memory limit"), "{mask} {depth}");
                            } else {
                                assert_eq!(got, covered, "{mask} {depth}");
                            }
                        }
                    }
                }
                let default = horizontal(&[]).unwrap();
                assert!(start_view(shape, &default, &lowered, ff::RateCells::STANDARD).is_ok() == (shape.lanes() != 1), "{mask}");
            }
        }
    }

    // Break it catches: a front end's words taken from another chip, CH4's set-up words instead of the application's,
    // a register missing.
    #[test]
    fn the_front_ends_words_are_handed_over_per_chip() {
        let chips: Vec<afe_init::Chip> = (0..4)
            .map(|c| afe_init::Chip {
                chip: c,
                words: [c as u16 + 1; 6],
                status_rest: 0,
                writes: 0,
                reads: 0,
            })
            .collect();
        let ch4: Vec<(u8, u16)> = handover::AFE_REGS.iter().map(|&r| (r, 0x4000 | r as u16)).collect();
        let w = afe_words(&chips, &ch4, ff::AnalogChannel::Ch4.index());
        assert_eq!(w[3], handover::AFE_REGS.map(|r| 0x4000 | r as u16));
        for c in 0..3 {
            let after = afe_init::shadows_after(&chips[c].words);
            assert_eq!(w[c].to_vec(), handover::AFE_REGS.map(|r| after.iter().find(|x| x.0 == r).unwrap().1).to_vec());
        }
        assert_ne!(w[0], w[1]);
    }
}
