// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's acquisition behind the screen (`oos-ui --hw`, started by `oos-mho-live` after `oos-fpgad mho-start`
//! set the board up from the unit's own snapshot; docs/mho.md "First acquisition"). One acquisition after the other is
//! armed and read whole with the sequences of the DHO800/DHO900 (`snapshot::acquire`), decoded to volts and handed to
//! the screen as frames of the channel measured.
//!
//! With the unit's recording of the stock settings (`/oos/mho-settings.txt`, `tools/mho-settings.py`) the screen's
//! keys set the board: the first channel on, its scale and the time base go to the nearest recorded setting
//! (`settings::Settings::plan`): the FPGA's words, the ADCs' registers, the front end's words and select lines.
//! Without it the board stays at the snapshot's setting. With a recording of `--extended` several channels at once
//! (`plan_many`) and each channel's offset, AC coupling, bandwidth limit and 50 ohm (`vertical`); GND shows 0 V; peak
//! detect and a fixed depth (`Plan::peak`, `Settings::plan_deep`), roll in software (`roll`), the logic analyser
//! (`read_la`), the counter and generator 1 (`units`); none of these verified on hardware yet. The trigger
//! is the edge on the trigger's channel (the first one shown when it is off) at the screen's level and slope
//! (`tpu::edge`, the DHO's TPU, verified on two MHO98). **Verified on the unit** that
//! the board measures at the snapshot's setting (three units, issues #4, #248, #491) and that the keys set the scale
//! and the time base up to 500 MSa/s (two MHO98, #4 and #491); the trigger and 1 GSa/s and above not yet.

use super::frames::publish_as;
use super::{poke, roll, units};
use crate::board::{lock, BasicStats, Frame, HwShared, Shared};
use oos_hal::mho::afe_bus::{AfeBus, GpioAfe, Line};
use oos_hal::mho::bus::{Bar1, Bus, DmaBuf};
use oos_hal::mho::settings::{self, Plan, Settings};
use oos_hal::mho::{acq, datalines, la, record, snapshot, sweep, tpu, vertical};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// The unit's snapshot and its recording of the stock settings, as `oos-mho-live` leaves them.
const SNAPSHOT: &str = "/oos/mho-snapshot.txt";
const SETTINGS: &str = "/oos/mho-settings.txt";
/// 50 ohm at every scale, when it was recorded on its own (`tools/mho-settings.py --fifty-only`)
const FIFTY: &str = "/oos/mho-fifty.txt";
/// With this file there, the time bases up to 20 us/div record at 4 GSa/s, thinned (`settings::plan_fast`), instead of
/// at their own rate (`settings::plan`). On an MHO98 (mho-dev-26, issue #491) their own rate held the trigger better
/// (the edge at the trigger point at every rate, 100 ns/div to 200 us/div), so it is the default.
const FAST: &str = "/oos/mho-fast";
/// With this file there, 0x1000's bit 7 is kept set as the stock system keeps it (`snapshot::S1000`, mho-dev-28),
/// and with the other no ADC sync is pulsed after a setting: to compare on a unit without another build.
const S1000_STOCK: &str = "/oos/mho-s1000-stock";
const NO_ADC_SYNC: &str = "/oos/mho-no-adc-sync";
/// To try on a unit how the arm differs from the stock system's (`snapshot::ArmVariant`): a pause in ms after the stop
/// sequence (the file holds the number), and the stop sequence without the SPU and TX reset pulses.
const ARM_PAUSE: &str = "/oos/mho-arm-pause-ms";
const ARM_NO_RESET: &str = "/oos/mho-arm-no-reset";
/// The ADCs' alignment word 0x1020 to write to both ADCs instead of the recording's (`align_override`).
const ALIGN_FILE: &str = "/oos/mho-adc-align";
/// With this file there, a plan's read-out delays go to the recorded lane only, as up to mho-dev-51
/// (`settings::delays_every_lane`): to compare on a unit.
const DELAY_ONE_LANE: &str = "/oos/mho-delay-one-lane";
/// The ADCs' data lines are calibrated once at the start (`datalines::calibrate`; verified on an MHO934, mho-dev-57,
/// issue #248), unless this file is there.
const ADC_LINES_OFF: &str = "/oos/mho-adc-lines-off";
/// With this file there every line of both ADCs takes its tap at the window of one reference line
/// (`datalines::Rule::Reference`), in place of each ADC's own common window (mho-dev-85): not yet verified on hardware,
/// so not the default (ADR 0010).
const ADC_LINES_REF: &str = "/oos/mho-adc-lines-ref";
/// With this file there the start searches each ADC's sync delay before the data lines' calibration
/// (`datalines::sync_delay`) and every setting keeps it; without it the recording's delay stays (mho-dev-77; not yet
/// verified on hardware, so not the default, ADR 0010).
const ADC_SYNC_DELAY: &str = "/oos/mho-adc-sync-delay";
/// With this file there the start reads the capture of both ADCs' parallel samples after the alignment, with the normal
/// data and the two test patterns, into the log (`datalines::capture`, mho-dev-78): a diagnostic, not yet verified on
/// hardware.
const ADC_CAPTURE: &str = "/oos/mho-adc-capture";
/// With this file there the start runs each ADC core's own calibration after the alignment (`datalines::core_cal`,
/// mho-dev-79) and from mho-dev-86 on measures the alignment again after it, as the stock start was seen to do: not yet
/// verified on hardware, so not the default (ADR 0010).
const ADC_CORE_CAL: &str = "/oos/mho-adc-core-cal";
/// The start searches both ADCs' alignment words from the ADCs' test pattern 9 before the first frame is shown
/// (`datalines::AlignSearch`, from the measured words); with this file there it does not and keeps the measured words.
/// Verified on the unit (an MHO934, mho-dev-94, issue #248): one clean edge of generator 1's square in every record of
/// two starts with the search, 7 and 11 crossings without; the method on an MHO98 too (`tools/mho-test.py
/// --autoalign`, issue #491). Opt-in from mho-dev-88, the default from mho-dev-95.
const ALIGN_SEARCH_OFF: &str = "/oos/mho-adc-align-search-off";
/// The frames the search may take at most, the wait after its setting is applied (the setting writes the ADCs' core
/// registers that differ from the snapshot's) and after each word written, and its time base (4 GSa/s with one
/// channel). `tools/mho-test.py --autoalign`, which found the clean words in every start, waited minutes and 1.5 s.
const SEARCH_FRAMES: u32 = 60;
/// A file whose appearance starts the search at the next trigger change, from the words in use, in whatever setting
/// the screen is (removed when taken; `tools/mho-test.py --searchnow`): the search at the start failed where the
/// tool's found the words minutes later (an MHO934, mho-dev-88 to -92, issue #248).
const ALIGN_SEARCH_NOW: &str = "/oos/mho-adc-align-search-now";
const SEARCH_WAIT: Duration = Duration::from_millis(2000);
const SEARCH_WORD_WAIT: Duration = Duration::from_millis(300);
const SEARCH_TDIV: f64 = 5e-9;
/// With this file there (it holds the ADC mode's pattern field in hex, 0 to f: 5 or 9 for the two test patterns) every
/// plan puts both ADCs' mode register to it, so the records hold the ADCs' test pattern; read again with every plan,
/// and without it the recording's mode comes back (mho-dev-80): a diagnostic, not yet verified on hardware.
const ADC_PATTERN: &str = "/oos/mho-adc-pattern";
/// A plan writes an ADC register only when its value differs from the one OOS wrote last (the snapshot's at first),
/// not whenever the register reads back otherwise: every setting rewrote the registers that read back otherwise, and
/// each such setting drew the ADCs' lanes anew (an MHO934, mho-dev-81, `skip-adc`, issue #248). Verified on an MHO954
/// (mho-dev-82, `--lanes`, issue #4): the lanes stayed over six settings. The default from mho-dev-83; with this file
/// there a plan writes them as up to mho-dev-82, to compare on a unit.
const ADC_ALWAYS: &str = "/oos/mho-adc-always";
/// The ADCs' alignment words are measured once at the start, after the data lines, as the stock start does
/// (`datalines::core_align`), and go to both ADCs after every plan in place of the recording's (verified on an MHO98
/// and an MHO934, mho-dev-70, issues #491 and #4), unless this file is there.
const ADC_CORE_ALIGN_OFF: &str = "/oos/mho-adc-core-align-off";
/// With this file there, every new setting writes its front ends' whole sequence again, as up to mho-dev-59 (`Front`):
/// to compare on a unit.
const AFE_EVERY_WORD: &str = "/oos/mho-afe-every-word";
/// How long one acquisition may take to complete at least (`Now::done_ms` adds twice the record's span: a 1 s limit
/// left 50 and 100 ms/div broken on an MHO98, issue #4), the frames dropped after a change while the board settles (the
/// first two after the set-up came with spikes on an MHO98, issue #491), and the pause between frames.
const DONE_MS: u64 = 1000;
const SETTLE: u32 = 2;
const PERIOD_MS: u64 = 20;
/// The logic analyser's enable bit in 0x4008 and its deskew.
const LA_ON: u32 = 1 << 26;
const LA_DESKEW: u32 = 0x128c;
/// The TPU's word the DHO800/DHO900's edge trigger writes source B to; 0 on the MHO900.
const TPU_SOURCE_B: u32 = 0x2034;
/// The SPU's slope bit in 0x1004.
const SLOPE_1004: u32 = 1 << 14;
/// Points read of a record at most (a deeper record is read from its middle, around the trigger): a recording whose
/// depth the stock system set to 1 M (an MHO934's, issue #248) is read whole, as the DHO800/DHO900 reads its deep
/// records.
const POINTS_MAX: u32 = oos_hal::mho::settings::DEEP_MAX;

/// Starts the thread; its state is the board's `Shared`, as the DHO800/DHO900's thread keeps it.
pub(super) fn spawn() -> HwShared {
    let out: HwShared = std::sync::Arc::new(std::sync::Mutex::new(Shared::default()));
    lock(&out).status = "MHO900: starting".into();
    let shared = out.clone();
    std::thread::spawn(move || run(&shared));
    out
}

/// What the thread measures now: the channels shown, the sample interval, the points read of each channel's record
/// and the samples before the trigger in them, the FSM's channel mask.
struct Now {
    shown: Vec<Shown>,
    dt: f64,
    n: u32,
    /// the record's points and the trigger's point in it (0x4050), and that point at horizontal position 0
    depth: u32,
    pre: u32,
    pre0: u32,
    mask: u32,
    /// every how many points of the record make the frame (`settings::plan_fast`: recorded at 4 GSa/s)
    k: u32,
    /// peak detect on: the record holds the minimum and maximum of each interval in turn (`Frame::envelope`; read as
    /// plain points the measurements counted twice the frequency on an MHO98, mho-dev-35, issue #4)
    peak: bool,
}

/// A channel shown: its number (1 to 4), the hardware's scale in V/div at the BNC, the probe's ratio, the offset at the
/// BNC, GND coupling, the read path's digital gain (the trigger level's conversion, `Plan::gain`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    ch: usize,
    scale: f64,
    probe: f64,
    offset: f64,
    gnd: bool,
    gain: f64,
}

impl Now {
    /// The board as plan `p` for the channels `chans` sets it, every `k`-th point of its record making the frame.
    fn of(chans: &[super::Chan], p: &Plan, k: u32) -> Now {
        let shown = chans
            .iter()
            .map(|c| Shown {
                ch: c.ch,
                scale: p.scales[c.ch - 1],
                probe: c.probe,
                offset: c.vertical.offset,
                gnd: c.gnd,
                gain: p.gain(c.ch),
            })
            .collect();
        let peak = p.fpga.iter().any(|w| w.0 == 0x1004 && w.1 & oos_hal::mho::settings::PEAK_1004 != 0);
        Now {
            shown,
            dt: k as f64 / p.srate,
            n: p.depth.min(POINTS_MAX),
            depth: p.depth,
            pre: p.pre.min(p.depth),
            pre0: p.pre.min(p.depth),
            mask: p.mask,
            k,
            peak,
        }
    }

    /// The board as the snapshot left it: its channel at its scale, its record of `depth` points with the trigger in
    /// the middle.
    fn recorded(s: &snapshot::Snapshot, depth: u32) -> Now {
        Now {
            shown: vec![Shown { ch: s.channel, scale: s.scale, probe: 1.0, offset: 0.0, gnd: false, gain: 1.0 }],
            dt: 10.0 * s.timebase / depth as f64,
            n: depth,
            depth,
            pre: depth / 2,
            pre0: depth / 2,
            mask: s.fsm_mask(),
            k: 1,
            peak: false,
        }
    }

    /// The points before and after the trigger (0x4050, 0x4054) for horizontal position `delay` when they differ from
    /// what the board records now, which then takes them: none in roll, whose record ends at the trigger.
    fn position(&mut self, delay: f64, roll: bool) -> Option<[(u32, u32); 2]> {
        let pre = if roll { self.pre0 } else { pre_for(self.pre0, self.depth, self.k as f64 / self.dt, delay) };
        (pre != self.pre).then(|| {
            self.pre = pre;
            [(0x4050, pre), (0x4054, self.depth - pre)]
        })
    }

    /// How long an acquisition may take: `DONE_MS` and twice the record's span (the points before the trigger, the wait
    /// for it, the points after it).
    fn done_ms(&self) -> u64 {
        DONE_MS + (2000.0 * self.n as f64 * self.dt / self.k.max(1) as f64) as u64
    }

    /// The channel the trigger is on: `ch` when it is shown, else the first one shown.
    fn trigger_on(&self, ch: usize) -> Option<Shown> {
        self.shown.iter().find(|c| c.ch == ch).or(self.shown.first()).copied()
    }

    /// The read-out of the record: the points around the trigger of every channel recorded (`mask`), interleaved.
    fn window(&self, s: &snapshot::Snapshot) -> record::Window {
        let ratio = record::ratio(self.mask);
        let mut win = s.window(self.n);
        (win.n, win.start, win.ratio, win.fsm) = (self.n * ratio, self.start() * ratio, ratio, self.mask);
        win
    }

    /// The first point read of the channel's record: the record's middle `n` points, so a horizontal position moves
    /// the trigger in the window (`pre`), with the trigger kept inside it.
    fn start(&self) -> u32 {
        (self.depth.saturating_sub(self.n) / 2).min(self.pre).max(self.pre.saturating_sub(self.n.saturating_sub(1)))
    }
}

/// What the front ends and their select lines hold, as this thread wrote them.
#[derive(Default)]
struct Front {
    afe: HashMap<(usize, u8), u16>,
    select: HashMap<u32, bool>,
}

impl Front {
    /// The front-end frames of a plan to send: every one, in order, for a channel this thread has not set yet; for a
    /// channel it set, the last frame of each register, where the register holds another value. Sending the
    /// channel's switch-on set again at every new setting switched the input relays to and fro at each change of
    /// offset or time base (an MHO934, mho-dev-58, issue #248).
    fn frames(&mut self, afe: &[(usize, u8, u16)]) -> Vec<(usize, u8, u16)> {
        let set: Vec<usize> = afe.iter().map(|f| f.0).filter(|&c| self.afe.keys().any(|k| k.0 == c)).collect();
        let last = |i: usize, c: usize, r: u8| !afe[i + 1..].iter().any(|f| (f.0, f.1) == (c, r));
        let out = (afe.iter().enumerate())
            .filter(|&(i, &(c, r, d))| !set.contains(&c) || (last(i, c, r) && self.afe.get(&(c, r)) != Some(&d)))
            .map(|(_, &f)| f)
            .collect();
        self.afe.extend(afe.iter().map(|&(c, r, d)| ((c, r), d)));
        out
    }

    /// The select lines of a plan to set: those at another level than this thread left them.
    fn lines(&mut self, select: &[(u32, bool)]) -> Vec<(u32, bool)> {
        select.iter().filter(|&&(g, v)| self.select.insert(g, v) != Some(v)).copied().collect()
    }
}

/// The status line of a plan set.
fn set_text(p: &Plan, k: u32) -> String {
    let how = if k > 1 { format!("; recorded at 4 GSa/s, every {}th point", k) } else { String::new() };
    let chans: Vec<String> =
        (0..4).filter(|&c| p.scales[c] > 0.0).map(|c| format!("CH{} at {} V/div", c + 1, p.scales[c])).collect();
    format!(
        "MHO900: {}, {} s/div, {:.3e} Sa/s, {} points (recorded settings{})",
        chans.join(", "),
        p.tdiv,
        p.srate / k as f64,
        p.depth / k,
        how
    )
}

/// The plan for what the screen asks: a fixed depth at its rate (`plan_deep`, up to `POINTS_MAX`), else the recorded
/// setting, then each channel's 50 ohm and vertical settings and peak detect laid over it; what could not be set goes
/// to the log.
fn plan_for(st: &Settings, w: &super::Want, fast: bool, roll: bool) -> Result<(Plan, u32), String> {
    let chans: Vec<(usize, f64)> = w.chans.iter().map(|c| (c.ch, c.scale)).collect();
    let (p, k) = if roll { (roll_plan(st, &chans, w.tdiv)?, 1) } else { base_plan(st, w, &chans, fast)? };
    // a record shorter than the screen and a far position's reach: a deeper record at its rate (`record_short`)
    let (mut p, k) = if roll || !record_short(w, p.depth, p.srate) {
        (p, k)
    } else {
        let span = 10.0 * w.tdiv * f64::from(1u32 << reach(w));
        let rate = p.srate / k as f64;
        base_plan(st, &super::Want { depth: Some((rate, (span * rate).ceil() as u32)), ..w.clone() }, &chans, fast)?
    };
    for c in &w.chans {
        let scale = p.scales[c.ch - 1];
        if c.fifty {
            if let Err(e) = vertical::fifty(st, &mut p, c.ch, scale) {
                eprintln!("oos-ui mho: {}", e);
            }
        }
        for m in vertical::apply(st, &mut p, c.ch, scale, c.vertical) {
            eprintln!("oos-ui mho: {}", m);
        }
    }
    if w.peak && (k > 1 || !p.peak()) {
        eprintln!("oos-ui mho: peak detect: the board runs at its highest rate here, nothing to detect over");
    }
    Ok((p, k))
}

/// The horizontal position on its own: only the two words (`Now::position`), between the pulses of the pre-processing
/// reset (`apply`); the log says the points before and after the trigger.
fn set_position(bar: &mut Bar1, s1000: u32, words: [(u32, u32); 2], delay: f64) {
    let (set, clear) = ((0x1000, s1000 | 0x20), (0x1000, s1000 & !0x20));
    bar.apply(&[set, clear, words[0], words[1], set, clear]);
    eprintln!("oos-ui mho: position {} s: {} points before the trigger, {} after", delay, words[0].1, words[1].1);
}

/// The points before the trigger for horizontal position `delay` (s, the screen's centre after the trigger) in a
/// record of `depth` points at `srate` whose setting has `pre` of them at position 0: `pre` less the delay's points,
/// with at least a hundredth of the record before and after the trigger (trigger.md section 4: 0x4050 the points
/// before, 0x4054 after; the DHO800/DHO900's `hz::prep`). With none before or none after, the board no longer
/// triggered (an MHO934, mho-dev-60, issue #248).
fn pre_for(pre: u32, depth: u32, srate: f64, delay: f64) -> u32 {
    let edge = (depth / 100).max(1) as f64;
    (pre as f64 - (delay * srate).round()).clamp(edge, (depth as f64 - edge).max(edge)) as u32
}

/// How often the screen's ten divisions are doubled for a record that reaches from the trigger past the screen at the
/// horizontal position, a division beyond it (the DHO800/DHO900's `delay_depth`: twice the delay and two divisions):
/// 0 up to four divisions from the trigger. With depth Auto only; in steps, so turning the knob does not set the board
/// again at every click.
/// True when the record (`depth` points at `srate`) spans less than the screen with the reach of a far position
/// (`reach`), with the depth Auto. A horizontal position beyond half the auto record takes a deeper record, as the
/// DHO800/DHO900's `delay_depth` (the screen at -1.6 ms of 100 us/div lay outside the 1 ms record: an MHO98,
/// mho-dev-62, issue #491); so does a time base whose channel set holds only the nearest one recorded (2 and 3
/// channels: the time bases of `--quick`): at 2 ms/div CH1 and CH4 took 1 ms/div's 10 ms record and filled half the
/// screen (an MHO934, mho-dev-68, issue #248).
fn record_short(w: &super::Want, depth: u32, srate: f64) -> bool {
    let span = 10.0 * w.tdiv * f64::from(1u32 << reach(w));
    w.depth.is_none() && span > depth as f64 / srate * 1.001
}

fn reach(w: &super::Want) -> u32 {
    let need = (2.0 * w.delay.abs() + 2.0 * w.tdiv) / (10.0 * w.tdiv);
    if w.depth.is_some() || !need.is_finite() || need <= 1.0 {
        return 0;
    }
    need.log2().ceil().min(20.0) as u32
}

/// Roll's plan: one division per record at the slowest recorded setting's rate, no points before the trigger
/// (`roll`).
fn roll_plan(st: &Settings, chans: &[(usize, f64)], tdiv: f64) -> Result<Plan, String> {
    let rate = Plan::slowest_rate(st, chans).ok_or("roll: no time base of these channels recorded")?;
    let depth = ((tdiv * rate).round() as u32).clamp(100, POINTS_MAX);
    let mut p = st.plan_deep(chans, tdiv, rate, depth)?;
    p.set_pre(0);
    Ok(p)
}

/// A fixed depth at its rate, else the recorded setting (at 4 GSa/s, thinned, with `fast`).
fn base_plan(st: &Settings, w: &super::Want, chans: &[(usize, f64)], fast: bool) -> Result<(Plan, u32), String> {
    let deep = match w.depth {
        Some((rate, depth)) => {
            // more than POINTS_MAX are not read: the same span in POINTS_MAX points, at a lower rate
            let fit = depth.min(POINTS_MAX);
            if fit < depth {
                eprintln!(
                    "oos-ui mho: depth {} points: more than {} are not read; {} over the same span",
                    depth, fit, fit
                );
            }
            st.plan_deep(chans, w.tdiv, rate * fit as f64 / depth as f64, fit).map_err(|e| {
                eprintln!("oos-ui mho: depth {} points: {}; the recorded depth instead", depth, e);
            })
        }
        None => Err(()),
    };
    Ok(match (deep, chans) {
        (Ok(p), _) => (p, 1),
        (Err(()), [(ch, scale)]) if fast => st.plan_fast(*ch, w.tdiv, *scale)?,
        (Err(()), _) => (st.plan_many(chans, w.tdiv)?, 1),
    })
}

/// What the thread starts from: the snapshot, the recording of the stock settings (None without one or when it cannot
/// be read: the board stays at the snapshot's setting), the register window and the read-out stream. None, with the
/// reason in the status line, when one of the others is missing.
fn open(
    analog: &oos_hal::mho::identity::Analog,
    status: &dyn Fn(String),
) -> Option<(snapshot::Snapshot, Option<Settings>, Bar1, std::fs::File)> {
    let s = match std::fs::read_to_string(SNAPSHOT)
        .map_err(|e| e.to_string())
        .and_then(|t| snapshot::Snapshot::parse(&t))
    {
        Ok(s) => s,
        Err(e) => {
            status(format!("{}: {} (oos-mho-live)", SNAPSHOT, e));
            return None;
        }
    };
    let mut settings = match std::fs::read_to_string(SETTINGS).ok().map(|t| Settings::parse(&t)) {
        Some(Ok(st)) => Some(st),
        Some(Err(e)) => {
            status(format!("{}: {}; the board stays at the snapshot's setting", SETTINGS, e));
            None
        }
        None => None,
    };
    if let Err(e) = recording_allowed(analog, &s, settings.as_ref()) {
        status(format!("MHO900: the snapshot is not replayed: {}", e));
        return None;
    }
    // Check the separate settings before merging: the merge loses their model.
    if let (Some(st), Some(t)) = (settings.as_mut(), std::fs::read_to_string(FIFTY).ok()) {
        match Settings::parse(&t) {
            Ok(f) => {
                if let Err(e) = settings_allowed(analog, FIFTY, &f) {
                    status(e);
                    return None;
                }
                st.list.extend(f.list.into_iter().filter(|x| x.name.contains("_impedance=FIFTy")));
            }
            Err(e) => status(format!("{}: {}; 50 ohm as {} has it", FIFTY, e, SETTINGS)),
        }
    }
    let bar = match Bar1::open_len(acq::WINDOW_USED) {
        Ok(b) => b,
        Err(e) => {
            status(format!("{}: {} (oos-fpgad mho-start first)", acq::BAR_DEVICE, e));
            return None;
        }
    };
    match std::fs::File::open(acq::C2H_DEVICE) {
        Ok(c2h) => Some((s, settings, bar, c2h)),
        Err(e) => {
            status(format!("{}: {}", acq::C2H_DEVICE, e));
            None
        }
    }
}

/// Calibrates the ADCs' data lines against their test pattern (`datalines`), with the recording's 0x1014 and ADC mode
/// registers; the scan and the taps go to the log. Nothing with `ADC_LINES_OFF`.
fn adc_lines(bar: &mut Bar1, s: &snapshot::Snapshot, status: &dyn Fn(String)) {
    if std::path::Path::new(ADC_LINES_OFF).exists() {
        return status("MHO900: ADC data lines not calibrated (/oos/mho-adc-lines-off)".into());
    }
    let base = s.fpga.get(&datalines::SELECT).copied();
    let mode = [0, 1].map(|n| s.adc[n].get(&(datalines::ADC_MODE as u8)).copied());
    let (Some(base), [Some(m0), Some(m1)]) = (base, mode) else {
        status("MHO900: ADC data lines: 0x1014 or the ADC mode register not in the snapshot; not calibrated".into());
        return;
    };
    let rule =
        if std::path::Path::new(ADC_LINES_REF).exists() { datalines::Rule::Reference } else { datalines::Rule::Own };
    let sleep = &mut |us| std::thread::sleep(Duration::from_micros(us));
    match datalines::calibrate(bar, base, [m0, m1], rule, sleep) {
        Ok(o) => {
            for l in o.lines() {
                eprintln!("oos-ui mho: {}", l);
            }
            let set = o.taps.iter().flatten().filter(|t| t.is_some()).count();
            status(format!("MHO900: ADC data lines calibrated ({:?}), {} of 56 lines set", rule, set));
        }
        Err(e) => status(format!("MHO900: ADC data lines: {}", e)),
    }
}

/// Each ADC core's own calibration when `ADC_CORE_CAL` is there (`datalines::core_cal`); the polls go to the log.
/// True when it ran.
fn adc_core_cal(bar: &mut Bar1, s: &snapshot::Snapshot, status: &dyn Fn(String)) -> bool {
    if !std::path::Path::new(ADC_CORE_CAL).exists() {
        return false;
    }
    let start = [0, 1].map(|n| {
        let r: [Option<u16>; 8] = std::array::from_fn(|k| s.adc[n].get(&(0x13 + 8 * k as u8)).copied());
        r
    });
    if start.iter().flatten().any(|v| v.is_none()) {
        status("MHO900: ADC core calibration: registers 0x13 + 8k not in the snapshot".into());
        return false;
    }
    let start = start.map(|r| r.map(|v| v.unwrap_or(0)));
    let c = datalines::core_cal(bar, start, &mut |us| std::thread::sleep(Duration::from_micros(us)));
    eprintln!("oos-ui mho: {}", c.line());
    let done = c.polls.iter().flatten().filter(|p| p.is_some()).count();
    status(format!("MHO900: ADC core calibration: {} of 16 cores done", done));
    true
}

/// The capture of both ADCs' parallel samples into the log when `ADC_CAPTURE` is there (`datalines::capture`).
fn adc_capture(bar: &mut Bar1, s: &snapshot::Snapshot, status: &dyn Fn(String)) {
    if !std::path::Path::new(ADC_CAPTURE).exists() {
        return;
    }
    let base = s.fpga.get(&datalines::SELECT).copied();
    let mode = [0, 1].map(|n| s.adc[n].get(&(datalines::ADC_MODE as u8)).copied());
    let (Some(base), [Some(m0), Some(m1)]) = (base, mode) else {
        return status("MHO900: ADC capture: 0x1014 or the ADC mode register not in the snapshot".into());
    };
    match datalines::capture(bar, base, [m0, m1], &mut |us| std::thread::sleep(Duration::from_micros(us))) {
        Ok(c) => {
            for l in c.iter().flat_map(datalines::capture_lines) {
                eprintln!("oos-ui mho: {}", l);
            }
            status("MHO900: ADC capture read into the log".into());
        }
        Err(e) => status(format!("MHO900: ADC capture: {}", e)),
    }
}

/// Each ADC's sync delay searched as the stock start is assumed to (`datalines::sync_delay`) when `ADC_SYNC_DELAY` is
/// there; what it read and chose goes to the log. None (the recording's delay) otherwise.
fn sync_delay(bar: &mut Bar1, s: &snapshot::Snapshot, s1000: u32, status: &dyn Fn(String)) -> Option<[u16; 2]> {
    if !std::path::Path::new(ADC_SYNC_DELAY).exists() {
        return None;
    }
    let reg = datalines::SYNC_DELAY as u8;
    let [Some(&a), Some(&b)] = [0, 1].map(|n| s.adc[n].get(&reg)) else {
        status("MHO900: ADC sync delay: register 0x06 not in the snapshot; the recording's".into());
        return None;
    };
    let r = datalines::sync_delay(bar, [a, b], s1000, &mut |us| std::thread::sleep(Duration::from_micros(us)));
    eprintln!("oos-ui mho: {}", r.line());
    status(format!("MHO900: ADC sync delay searched: {:?} {:?}", r.chosen[0], r.chosen[1]));
    Some(r.words)
}

/// The ADCs' alignment words measured as the stock start does (`datalines::core_align`), unless `ADC_CORE_ALIGN_OFF`
/// is there; the codes and the words go to the log.
fn core_align(bar: &mut Bar1, s: &snapshot::Snapshot, status: &dyn Fn(String)) -> Option<[u32; 2]> {
    if std::path::Path::new(ADC_CORE_ALIGN_OFF).exists() {
        status("MHO900: ADC core alignment off (/oos/mho-adc-core-align-off); the recording's 0x1020".into());
        return None;
    }
    let Some(&base) = s.fpga.get(&datalines::SELECT) else {
        status("MHO900: ADC core alignment: 0x1014 not in the snapshot; the recording's 0x1020".into());
        return None;
    };
    let c = datalines::core_align(bar, base);
    eprintln!("oos-ui mho: {}", c.line());
    status(format!("MHO900: ADC core alignment measured: 0x1020 = {:#06x} {:#06x}", c.words[0], c.words[1]));
    Some(c.words)
}

/// The recording with the front ends' bus it needs: without the bus a setting would set the FPGA and the ADCs but not
/// the front ends, so then the keys set nothing (the board stays at the snapshot's setting) and the status says why.
fn with_afe(settings: Option<Settings>, status: &dyn Fn(String)) -> (Option<Settings>, Option<GpioAfe>) {
    match settings.map(|st| (st, GpioAfe::open())) {
        Some((st, Ok(a))) => (Some(st), Some(a)),
        Some((_, Err(e))) => {
            status(format!("MHO900: the front ends' bus: {}; the keys don't set the board", e));
            (None, None)
        }
        None => (None, None),
    }
}

/// The unit's own snapshot `s` and its settings file may drive this unit (`identity::Analog::check_recording`): its
/// model and input; settings recorded on another model are refused with it.
fn recording_allowed(
    analog: &oos_hal::mho::identity::Analog,
    s: &snapshot::Snapshot,
    settings: Option<&Settings>,
) -> Result<(), String> {
    analog.check_recording(&s.model, s.channel)?;
    settings.map_or(Ok(()), |st| settings_allowed(analog, SETTINGS, st))
}

fn settings_allowed(analog: &oos_hal::mho::identity::Analog, file: &str, st: &Settings) -> Result<(), String> {
    if !st.model.trim().eq_ignore_ascii_case(analog.name()) {
        return Err(format!("{}: recorded model {:?} does not match {}", file, st.model, analog.name()));
    }
    Ok(())
}

fn run(out: &HwShared) {
    let status = |s: String| {
        eprintln!("oos-ui mho: {}", s);
        lock(out).status = s;
    };
    let analog = match oos_hal::mho::identity::live() {
        Ok(a) => a,
        Err(e) => return status(format!("MHO900: no acquisition: the unit's identity: {}", e)),
    };
    let Some(_lock) = super::board_lock(&status) else { return };
    let Some((s, settings, mut bar, mut c2h)) = open(&analog, &status) else { return };
    let (settings, mut afe) = with_afe(settings, &status);
    let mut sh = s.shadows();
    if std::path::Path::new(S1000_STOCK).exists() {
        sh.s1000 = snapshot::S1000;
    }
    let sync = sync_delay(&mut bar, &s, sh.s1000, &status);
    adc_lines(&mut bar, &s, &status);
    let mut core = core_align(&mut bar, &s, &status);
    if adc_core_cal(&mut bar, &s, &status) {
        // The stock start measures the alignment again after the cores' calibration (protocols/mho-acquisition.md).
        core = core_align(&mut bar, &s, &status).or(core);
    }
    adc_capture(&mut bar, &s, &status);
    // the alignment words searched from test pattern 9 before the first frame is shown, from the measured ones
    let mut search = core.filter(|_| !std::path::Path::new(ALIGN_SEARCH_OFF).exists()).map(Search::new);
    let mut keep_1014: Option<u32> = None;
    let fast = std::path::Path::new(FAST).exists();
    let depth = s.fpga.get(&snapshot::DEPTH).copied().unwrap_or(4000);
    let (mut now, mut front) = (Now::recorded(&s, depth), Front::default());
    let adc_sync = !std::path::Path::new(NO_ADC_SYNC).exists();
    let variant = arm_variant();
    let mut applied: Option<super::Want> = None;
    status(format!(
        "MHO900: CH{} at {} V/div (snapshot){}",
        s.channel,
        s.scale_text,
        if settings.is_some() { "; the keys set the board" } else { "; no settings file: the keys don't" }
    ));
    let mut buf = DmaBuf::new();
    let (mut seq, mut settle) = (0u64, SETTLE);
    // the status words of the last acquisitions, how often each, in the screen's log every 50 frames
    let mut statuses: BTreeMap<u32, u32> = BTreeMap::new();
    // the TPU's shadows (the MHO900's stock 0x201c is the DHO's) and the trigger last set, with the scale it was for
    let mut tsh = tpu::Shadows::APP;
    let mut trig_set: Option<(super::Trig, Shown)> = None;
    let mut edges = EdgeLog::default();
    // the stock system's upper bits of 0x1154 for the pass-through: the snapshot's, then each plan's
    let mut keep_1154 = s.fpga.get(&0x1154).copied().unwrap_or(0);
    // the plan's 0x1004, whose bit 14 the trigger sets with its slope
    let mut keep_1004 = None;
    // the ADC registers as OOS wrote them last (`ADC_ALWAYS`), the snapshot's at first
    let mut adc_shadow = s.adc.clone();
    // the ADC test pattern `ADC_PATTERN` set by the last plan
    let mut pattern: Option<u16> = None;
    // after a setting, the levels of every channel recorded go to the log once (which word holds which channel)
    let mut show = false;
    let mut units = units::Units::default();
    if analog.generators > 0 {
        units.start(&s.fpga);
    }
    // roll (`roll`): the ring, and the TPU's sweep words before roll set its own
    let (mut ring, mut tpu_before): (Option<roll::Ring>, Option<[u32; 3]>) = (None, None);
    let mut la_was = None;
    // the sweep last set (AUTO, s/div, holdoff), and the plan's 0x4020 under its sweep bits
    let (mut sweep_set, mut keep_4020): (Option<(bool, f64, f64)>, u32) = (None, 0x6000);
    loop {
        let asked = asked(out);
        units.tick(&mut bar, out);
        let Some(Asked { screen, roll, stamp }) = asked else {
            std::thread::sleep(Duration::from_millis(PERIOD_MS));
            continue;
        };
        let (w, roll) = if search.is_some() { (search_want(&screen), false) } else { (screen.clone(), roll) };
        if let Some(st) = &settings {
            let key =
                |a: &super::Want| (a.chans.clone(), a.tdiv, a.peak, a.depth, a.la, if roll { 0 } else { reach(a) });
            if applied.as_ref().map(key) != Some(key(&w)) || roll != ring.is_some() {
                ring = None;
                if !w.chans.is_empty() {
                    match plan_for(st, &w, fast, roll) {
                        Ok((p, k)) => {
                            let skip = poke::Skip::read();
                            let on_change = !std::path::Path::new(ADC_ALWAYS).exists();
                            let shadow = on_change.then_some(&mut adc_shadow);
                            apply(
                                &mut bar,
                                afe.as_mut(),
                                &mut front,
                                &p,
                                (sh.s1000, adc_sync, skip),
                                core,
                                (sync, shadow),
                            );
                            // the plan wrote the recorded level words (the stock level, 0 V): the screen's again
                            trig_set = None;
                            keep_1154 = p.fpga.iter().find(|w| w.0 == 0x1154).map_or(keep_1154, |w| w.1);
                            keep_1004 = p.fpga.iter().find(|w| w.0 == 0x1004).map(|w| w.1);
                            keep_4020 = p.fpga.iter().find(|w| w.0 == sweep::MODE_4020).map_or(keep_4020, |w| w.1);
                            log_pokes(poke::apply(&mut bar, &poke::read()));
                            let adc_list = poke::read_adc();
                            adc_pokes(&mut bar, &s, sh.s1000, &adc_list, None);
                            pattern =
                                adc_pattern(&mut bar, &s, pattern, (skip.adc || on_change) && adc_list.is_empty());
                            keep_1014 = p.fpga.iter().find(|w| w.0 == 0x1014).map(|w| w.1);
                            if let Some(sr) = search.as_mut() {
                                // the pattern goes on once the ADCs settled after the setting's register writes
                                (sr.pattern_on, sr.until) = (false, Instant::now() + SEARCH_WAIT);
                            }
                            // the plan wrote the recorded sweep and LA words too (the LA's rate block 0x12a4 = 0x8001 of
                            // the stock recording: words other than the probes' on an MHO98, mho-dev-60, issue #491)
                            (sweep_set, la_was) = (None, None);
                            now = Now::of(&w.chans, &p, k);
                            ring = roll.then(|| roll::Ring::new(w.tdiv, now.dt));
                            status(set_text(&p, k) + if roll { ", roll" } else { "" });
                            (settle, show) = (SETTLE, true);
                        }
                        Err(e) => status(format!("MHO900: {}", e)),
                    }
                }
                applied = Some(w.clone());
            }
            if let Some(words) = now.position(w.delay, ring.is_some()) {
                set_position(&mut bar, sh.s1000, words, w.delay);
                settle = SETTLE;
            }
            if let Some(c) = now.trigger_on(w.trig.ch) {
                if trig_set != Some((w.trig, c)) {
                    trigger(&mut bar, &mut tsh, c, w.trig, keep_1004);
                    // read again, so a test can write a word at a trigger change without a new plan
                    log_pokes(poke::apply(&mut bar, &poke::read()));
                    let adc_list = poke::read_adc();
                    if !adc_list.is_empty() {
                        pattern = adc_pokes(&mut bar, &s, sh.s1000, &adc_list, pattern);
                    }
                    trig_set = Some((w.trig, c));
                    if let (None, Some(c), Ok(())) = (&search, core, std::fs::remove_file(ALIGN_SEARCH_NOW)) {
                        eprintln!("oos-ui mho: ADC alignment search asked for ({})", ALIGN_SEARCH_NOW);
                        search = Some(Search::new(c));
                    }
                }
            }
        }
        roll_sweep(&mut bar, ring.is_some(), &mut tpu_before);
        let sweep_want =
            if search.is_some() { (true, SEARCH_TDIV, 0.0) } else { (screen.auto, screen.tdiv, screen.holdoff) };
        set_sweep(&mut bar, sweep_want, ring.is_some(), &mut sweep_set, keep_4020);
        let la = la_enable(&mut bar, &mut sh, screen.la, now.k as f64 / now.dt, &mut la_was) && ring.is_none();
        sh.s4008 = snapshot::mode_word(sh.s4008, now.mask);
        let win = now.window(&s);
        let pass = snapshot::passthrough_keeping(keep_1154);
        let r = snapshot::acquire_variant(
            &mut bar,
            &mut sh,
            &win,
            now.done_ms(),
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &pass,
            variant,
        );
        let a = match r {
            Ok(a) => a,
            Err(a) => {
                status(format!("MHO900: no acquisition within {} ms (status {:#x})", a.ms, a.status));
                continue;
            }
        };
        // which status words the acquisitions ended with (0x4034 bit 6, the DHO's "trigger fired", was set on every
        // one of an MHO98's, issue #491: another bit has to tell the trigger from the auto trigger's timeout)
        tally(&mut statuses, a.status, seq);
        let bytes = match buf.read(&mut c2h, 2 * win.n as usize, |_, _| {}) {
            Ok(b) => b,
            Err(e) => {
                status(format!("MHO900: read-out: {}", e));
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        seq += 1;
        if settle > 0 {
            settle -= 1;
            continue;
        }
        if let Some(sr) = search.as_mut() {
            // one frame of test pattern 9 per word tried, taken once the words had time to settle; none is shown
            if Instant::now() < sr.until {
                continue;
            }
            if !sr.pattern_on {
                pattern = write_pattern(&mut bar, &s, Some(datalines::PATTERN9));
                // the ADC sync (0x1000 bit 1) starts both ADCs' pattern counters together: without it ADC 1's pattern
                // lay 16 to 112 samples off ADC 0's from start to start; mho-test --autoalign, which found the words
                // every time, switched the pattern on with a setting, and the next setting's pulse followed
                for v in [sh.s1000 & !2, sh.s1000 | 2, sh.s1000 & !2] {
                    bar.wr(0x1000, v);
                    std::thread::sleep(Duration::from_micros(200));
                }
                (sr.pattern_on, sr.until) = (true, Instant::now() + SEARCH_WORD_WAIT);
                eprintln!("oos-ui mho: ADC alignment search: 0x1014 of the setting {:x?}", keep_1014);
                continue;
            }
            let words = split(bytes, now.mask, now.shown[0].scale, false);
            let ch = now.shown[0].ch.saturating_sub(1).min(3);
            let times = datalines::pattern9_times(&words[ch], acq::CODE_CENTRE);
            let hit = times.map(|t| datalines::lanes_match(&t));
            eprintln!(
                "oos-ui mho: ADC alignment search: {:#06x} {:#06x}: {:?} of 16 phases; rising edges {:?}",
                sr.tried[0],
                sr.tried[1],
                hit,
                times.map(|t| t.map(|x| (x + 128 - t[0]) % 128)),
            );
            sr.frames += 1;
            let next = if sr.frames >= SEARCH_FRAMES { None } else { sr.a.next(hit) };
            match (next, keep_1014) {
                (Some(t), Some(w1014)) => {
                    bar.apply(&settings::align_each_latched(w1014, t));
                    (sr.tried, sr.until) = (t, Instant::now() + SEARCH_WORD_WAIT);
                }
                _ => {
                    status(format!(
                        "MHO900: ADC core alignment from test pattern 9: 0x1020 = {:#06x} {:#06x}, {} of 16 phases \
                         as the clean ones, {} frames",
                        sr.a.words[0], sr.a.words[1], sr.a.best, sr.frames
                    ));
                    core = Some(sr.a.words);
                    search = None;
                    // the screen's setting again, with the words found, the pattern off and the sweep as set
                    (applied, sweep_set) = (None, None);
                }
            }
            continue;
        }
        let words = split(bytes, now.mask, now.shown[0].scale, std::mem::take(&mut show));
        let mut f = frame(&words, &now);
        if la {
            f.la = read_la(&mut bar, &mut sh, &mut c2h, &mut buf, &now, seq % 50 == 1);
        }
        if let Some(r) = ring.as_mut() {
            r.push(&f);
            f = r.frame();
        } else if let Some((t, c)) = trig_set {
            if !edges.align(&mut f, c.ch - 1, t, c.scale * c.probe, seq) {
                continue;
            }
        }
        publish_as(out, f, seq, stamp);
        std::thread::sleep(Duration::from_millis(PERIOD_MS));
    }
}

/// The logic analyser's enable (0x4008 bit 26), deskew (0x128c = 283 with one channel) and thresholds (0x12d4,
/// `la::threshold_word`), as an MHO98 under the stock system set them (protocols/mho-acquisition.md section 12.4).
/// Returns whether the LA is on.
fn la_enable(
    bar: &mut Bar1,
    sh: &mut la::Shadows,
    want: Option<[f64; 2]>,
    rate: f64,
    was: &mut Option<([f64; 2], f64)>,
) -> bool {
    let now = want.map(|v| (v, rate));
    if now != *was {
        if let Some((v, rate)) = now {
            if was.is_none() {
                bar.wr(LA_DESKEW, 283);
            }
            bar.wr(la::THRESHOLD, la::threshold_word(v));
            bar.apply(&la::rate_block(rate));
            eprintln!(
                "oos-ui mho: logic analyser on, thresholds {} V / {} V ({:#010x}), {:.4e} Sa/s ({:?})",
                v[0],
                v[1],
                la::threshold_word(v),
                rate / la::LA_PER_ANALOG as f64,
                la::rate_block(rate)
            );
        }
        *was = now;
    }
    sh.s4008 = (sh.s4008 & !LA_ON) | if want.is_some() { LA_ON } else { 0 };
    want.is_some()
}

/// Sets the sweep the screen asks for (`w`) when it changed, with 0x4020's sweep bits over the plan's `keep_4020`; in
/// roll the sweep is roll's (`roll_sweep`) and set again after it.
fn set_sweep(bar: &mut Bar1, w: (bool, f64, f64), roll: bool, set: &mut Option<(bool, f64, f64)>, keep_4020: u32) {
    if roll {
        *set = None;
        return;
    }
    if *set != Some(w) {
        bar.apply(&sweep::words(w.0, w.1, w.2));
        bar.wr(sweep::MODE_4020, sweep::word_4020(keep_4020, w.0));
        eprintln!("oos-ui mho: sweep {}", if w.0 { "AUTO" } else { "NORMAL" });
        *set = Some(w);
    }
}

/// A value for the ADCs' alignment word 0x1020 from `ALIGN_FILE` (hex), in place of the recording's: the best one
/// differs from start to start (an MHO98, issue #4: 0x1313 put the four sample phases within 10 samples at 4 GSa/s
/// where the recording's 0x1111 left 29), to try on a unit.
fn align_override() -> Option<u32> {
    let t = std::fs::read_to_string(ALIGN_FILE).ok()?;
    u32::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok()
}

/// Both ADCs' mode register with the pattern field of `ADC_PATTERN` (`datalines::mode_pattern`), or back at the
/// recording's when the file went away after a pattern was set (`was`); the pattern set, to the log. With `keep` (the
/// plan left the ADC registers alone) a pattern that did not change is not written again.
fn adc_pattern(bar: &mut Bar1, s: &snapshot::Snapshot, was: Option<u16>, keep: bool) -> Option<u16> {
    let want = std::fs::read_to_string(ADC_PATTERN).ok().and_then(|t| u16::from_str_radix(t.trim(), 16).ok());
    if want.is_none() && was.is_none() || keep && want == was {
        return want;
    }
    write_pattern(bar, s, want)
}

/// Both ADCs' mode register with the test pattern `want` (`datalines::mode_pattern`), or the recording's for none.
fn write_pattern(bar: &mut Bar1, s: &snapshot::Snapshot, want: Option<u16>) -> Option<u16> {
    let reg = datalines::ADC_MODE as u8;
    for n in 0..2 {
        let Some(&v) = s.adc[n].get(&reg) else {
            eprintln!("oos-ui mho: ADC pattern: the mode register not in the snapshot");
            return None;
        };
        let v = want.map_or(v, |p| datalines::mode_pattern(v, p));
        for (off, w) in acq::adc_write(n as u32, reg as u32, v).into_iter().flatten() {
            bar.wr(off, w);
            std::thread::sleep(Duration::from_micros(acq::ADC_SPI_WAIT_US));
        }
    }
    match want {
        Some(p) => eprintln!("oos-ui mho: ADC pattern 0x{:x} in both ADCs' mode register", p & 0xf),
        None => eprintln!("oos-ui mho: ADC pattern off, the recording's mode register"),
    }
    want
}

/// Writes the ADC registers of `poke::ADC_FILE` (the snapshot's value where a line names none) and logs each with what
/// reads back; `reset` and `sync` give 0x1000's pulses as `apply` does (`s1000`: the start's 0x1000). Then the ADC
/// test pattern again (`was`), as a poke of the mode register would have taken it off.
fn adc_pokes(
    bar: &mut Bar1,
    s: &snapshot::Snapshot,
    s1000: u32,
    list: &[poke::AdcStep],
    was: Option<u16>,
) -> Option<u16> {
    let wait = || std::thread::sleep(Duration::from_micros(acq::ADC_SPI_WAIT_US));
    for step in list {
        let (n, r, v) = match *step {
            poke::AdcStep::Reset => {
                bar.wr(0x1000, s1000 | 0x20);
                bar.wr(0x1000, s1000 & !0x20);
                eprintln!("oos-ui mho: ADC poke: reset pulse");
                continue;
            }
            poke::AdcStep::Sync => {
                for v in [s1000 & !2, s1000 | 2, s1000 & !2] {
                    bar.wr(0x1000, v);
                }
                eprintln!("oos-ui mho: ADC poke: sync pulse");
                continue;
            }
            poke::AdcStep::Reg(n, r, v) => (n, r, v),
        };
        let Some(v) = v.or_else(|| s.adc[n].get(&r).copied()) else {
            eprintln!("oos-ui mho: ADC poke {}:{:02x}: not in the snapshot; not written", n, r);
            continue;
        };
        for (off, w) in acq::adc_write(n as u32, r as u32, v).into_iter().flatten() {
            bar.wr(off, w);
            wait();
        }
        for (off, w) in acq::adc_read(n as u32, r as u32).into_iter().flatten() {
            bar.wr(off, w);
            wait();
        }
        eprintln!("oos-ui mho: ADC poke {}:{:02x} = {:04x} (reads {:08x})", n, r, v, bar.rd(acq::ADC_SPI_READ));
    }
    if was.is_some() {
        adc_pattern(bar, s, was, false)
    } else {
        was
    }
}

/// The words `poke::apply` wrote, to the screen's log.
fn log_pokes(lines: Vec<String>) {
    for l in lines {
        eprintln!("oos-ui mho: poke {}", l);
    }
}

/// The arm's variant from `ARM_PAUSE` and `ARM_NO_RESET`, logged when it is not the plain one.
fn arm_variant() -> snapshot::ArmVariant {
    let pause_ms = std::fs::read_to_string(ARM_PAUSE).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    let v = snapshot::ArmVariant { pause_ms, no_spu_reset: std::path::Path::new(ARM_NO_RESET).exists() };
    if v != snapshot::ArmVariant::default() {
        eprintln!("oos-ui mho: arm variant: {:?}", v);
    }
    v
}

/// What the screen asks of the thread, taken in one lock: its request (`Shared::want`, the settings, the sweep and the
/// logic analyser of one publication), roll, and the stamp of that request (`Shared::stamp`), which the frames of the
/// acquisitions armed for it carry.
struct Asked {
    screen: super::Want,
    roll: bool,
    stamp: u64,
}

/// What the screen asks now; None while it holds the thread (STOP, the memory latch of a source started in STOP: the
/// STOP's request for its final frame answered, `Shared::final_ack`: every frame this thread read before is queued)
/// or before its first request, so nothing is armed then.
fn asked(out: &HwShared) -> Option<Asked> {
    let mut g = lock(out);
    if g.hold {
        g.final_ack = g.final_req;
        return None;
    }
    let screen = g.want.clone()?;
    Some(Asked { screen, roll: g.slow == crate::board::Slow::Roll, stamp: g.stamp })
}

/// The LA's words of the record just read: the DHO800/DHO900's raw LA window (protocols/la.md 4.2: pass-through, the LA
/// stream, one read), **assumed** the same on the MHO900; the analog stream again after it. The LA samples at a quarter
/// of the analog rate (`la::rate_block`, verified under the stock system), so the first quarter of the words spans the
/// record from its first point read (**assumed**). None when the read fails (logged).
fn read_la(
    bar: &mut Bar1,
    sh: &mut la::Shadows,
    c2h: &mut std::fs::File,
    buf: &mut oos_hal::mho::bus::DmaBuf,
    now: &Now,
    log: bool,
) -> Option<crate::logic::LaRec> {
    // the play engine idle first (la.md 4.2 step 5: 0x4034 bit 13)
    for _ in 0..20 {
        if bar.rd(0x4034) & (1 << 13) != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    bar.apply(&la::passthrough());
    bar.apply(&la::readout(sh, now.n, now.start(), record::ratio(now.mask), now.mask));
    let r = buf.read(c2h, la::read_bytes(now.n), |_, _| {}).map(|b| {
        b.as_chunks::<2>().0.iter().take(now.n as usize).map(|x| u16::from_le_bytes(*x)).collect::<Vec<u16>>()
    });
    bar.apply(&la::restore(sh));
    if let (true, Ok(w)) = (log, &r) {
        la_log(bar, w);
    }
    match r {
        Ok(mut words) => {
            // a quarter of the analog rate (la::LA_PER_ANALOG): the record's span in a quarter of the words
            let per = la::LA_PER_ANALOG;
            words.truncate((now.n / per) as usize);
            let board_dt = now.dt / now.k.max(1) as f64;
            Some(crate::logic::LaRec {
                words: std::sync::Arc::new(words),
                t0: -((now.pre - now.start()) as f64) * board_dt,
                dt: board_dt * per as f64,
            })
        }
        Err(e) => {
            eprintln!("oos-ui mho: logic analyser read-out: {}", e);
            None
        }
    }
}

/// Once every 50 frames with the LA on: what its words hold (how many differ, how often each line changes, the first
/// ones) and the board's LA words (enable, rate block 0x12a4..0x12ac, deskew, thresholds): on an MHO98 the LA showed a
/// trace at another time base, then a flat line after the time base changed (mho-dev-41, issue #491).
fn la_log(bar: &mut Bar1, w: &[u16]) {
    let mut seen = std::collections::BTreeSet::new();
    let mut flips = [0u32; 16];
    for (i, &x) in w.iter().enumerate() {
        seen.insert(x);
        if i > 0 {
            let d = x ^ w[i - 1];
            for (b, f) in flips.iter_mut().enumerate() {
                *f += (d >> b) as u32 & 1;
            }
        }
    }
    let first: Vec<String> = w.iter().take(8).map(|x| format!("{:04x}", x)).collect();
    let regs: Vec<String> = [0x4008, 0x12a4, 0x12a8, 0x12ac, 0x128c, 0x12d4]
        .iter()
        .map(|&a| format!("{:#x}={:#x}", a, bar.rd(a)))
        .collect();
    eprintln!(
        "oos-ui mho: logic analyser: {} words, {} different, changes per line D0..D15 {:?}, first {}; {}",
        w.len(),
        seen.len(),
        flips,
        first.join(" "),
        regs.join(" ")
    );
}

/// Roll's sweep: the TPU's auto trigger with a 1 ms timeout while `roll`, so each record ends without an edge; the
/// words before it again after roll (`before`, read when roll began).
fn roll_sweep(bar: &mut Bar1, roll: bool, before: &mut Option<[u32; 3]>) {
    let words = [roll::SWEEP, roll::T1, roll::T2];
    match (roll, *before) {
        (true, None) => *before = Some(words.map(|a| bar.rd(a))),
        (false, Some(b)) => {
            for (a, v) in words.into_iter().zip(b) {
                bar.wr(a, v);
            }
            *before = None;
        }
        _ => {}
    }
    if let (true, Some(b)) = (roll, *before) {
        bar.wr(roll::SWEEP, b[0] | 1);
        bar.wr(roll::T1, roll::AUTO_TICKS);
        bar.wr(roll::T2, roll::AUTO_TICKS);
    }
}

/// Both ADCs' registers by address.
type AdcRegs = [BTreeMap<u8, u16>; 2];

/// Sets the board to a plan: the ADCs' registers that read otherwise, the FPGA's words, the front end's words and
/// select lines (the MHO900's channel n on the bus's chip select 4 - n).
fn apply(
    bar: &mut Bar1,
    afe: Option<&mut GpioAfe>,
    front: &mut Front,
    p: &Plan,
    (s1000, adc_sync, skip): (u32, bool, poke::Skip),
    core: Option<[u32; 2]>,
    (sync, mut shadow): (Option<[u16; 2]>, Option<&mut AdcRegs>),
) {
    let wait = || std::thread::sleep(Duration::from_micros(acq::ADC_SPI_WAIT_US));
    let adc = if skip.adc { &[][..] } else { &p.adc[..] };
    let mut written = Vec::new();
    for (n, regs) in adc.iter().enumerate() {
        for (&r, &v) in regs {
            // the searched sync delay, not the recording's (`ADC_SYNC_DELAY`)
            let v = match sync {
                Some(w) if r as u32 == datalines::SYNC_DELAY => w[n],
                _ => v,
            };
            // without `ADC_ALWAYS`: only a value other than the one written last
            if let Some(sh) = shadow.as_deref_mut() {
                if sh[n].insert(r, v) != Some(v) {
                    for (off, w) in acq::adc_write(n as u32, r as u32, v).into_iter().flatten() {
                        bar.wr(off, w);
                        wait();
                    }
                    written.push(format!("{}:{:02x}={:04x}", n, r, v));
                }
                continue;
            }
            let read = |bar: &mut Bar1| {
                for (off, w) in acq::adc_read(n as u32, r as u32).into_iter().flatten() {
                    bar.wr(off, w);
                    wait();
                }
                let x = bar.rd(acq::ADC_SPI_READ);
                (x & acq::ADC_SPI_VALID != 0).then_some(x as u16)
            };
            if read(bar) != Some(v) {
                for (off, w) in acq::adc_write(n as u32, r as u32, v).into_iter().flatten() {
                    bar.wr(off, w);
                    wait();
                }
                written.push(format!("{}:{:02x}={:04x}", n, r, v));
            }
        }
    }
    if !written.is_empty() {
        eprintln!("oos-ui mho: ADC registers written: {}", written.join(" "));
    }
    // the pre-processing reset of the DHO800/DHO900's horizontal set-up (0x1000 bit 5, horizontal-config.md section
    // 4.1 steps 13-14) before the words and again after them: once the board ran at 4 GSa/s, the trigger and the record
    // of a slower rate no longer met without it (an MHO98, mho-dev-24, issue #491). **Assumed** to be what resyncs them.
    let reset = |bar: &mut Bar1| {
        if !skip.pre_reset {
            bar.wr(0x1000, s1000 | 0x20);
            bar.wr(0x1000, s1000 & !0x20);
        }
    };
    reset(bar);
    for &(a, v) in &p.fpga {
        bar.wr(a, v);
    }
    // the alignment word into both ADCs, not only into the one the recording's 0x1014 selects (settings::align_both):
    // the file's, else the words measured at the start, else the recording's
    let word = |a: u32| p.fpga.iter().find(|w| w.0 == a).map(|w| w.1);
    let align = align_override().map(|v| [v, v]).or(core).or(word(settings::ALIGN).map(|v| [v, v]));
    if let (Some(w1014), Some(v), false) = (word(0x1014), align, skip.align) {
        bar.apply(&settings::align_each(w1014, v));
    }
    // the read-out delays into every lane in use, not only into the one the recording names
    if !std::path::Path::new(DELAY_ONE_LANE).exists() && !skip.delays {
        bar.apply(&settings::delays_every_lane(&p.fpga));
    }
    reset(bar);
    // the ADC sync of the DHO800/DHO900's cold boot (0x1000 bit 1: clear, set, clear; cold-boot.md, `spu_adc_sync`),
    // which the MHO900's start never pulsed: whether the slower rates met the trigger changed from one start of the
    // board to the next (an MHO98, mho-dev-24 to -28, issue #491), as a phase that settles at random would. **Assumed**
    // to fix that phase. `NO_ADC_SYNC` leaves it out.
    if adc_sync {
        for v in [s1000 & !2, s1000 | 2, s1000 & !2] {
            bar.wr(0x1000, v);
        }
    }
    if std::path::Path::new(AFE_EVERY_WORD).exists() {
        *front = Front::default();
    }
    if let Some(afe) = afe {
        for (c, r, d) in front.frames(&p.afe) {
            afe.write(4 - c, r, d);
        }
    }
    for (g, v) in front.lines(&p.select) {
        if let Some(name) = acq::afe::select_name(g) {
            if let Err(e) = Line::output(&name, v) {
                eprintln!("oos-ui mho: {}: {}", name, e);
            }
        }
    }
}

/// The alignment search's state (`ALIGN_SEARCH_OFF`): the search of the words field by field (`datalines::AlignSearch`),
/// the words written last, the frames read and the time before which a frame is not taken. The words go in as the
/// start's measurement writes them (`settings::align_each_latched`), with the pattern switched on once, 2 s after the
/// setting wrote the ADCs' registers (switched on right after them, ADC 1's pattern lay half a period off in nearly
/// every record, an MHO934, mho-dev-91, issue #248; never in the tool's records), as
/// `tools/mho-test.py --autoalign` did: switching it off and on starts its counters anew, and the same words then
/// matched 16 and 8 phases (an MHO934, mho-dev-90, issue #248).
struct Search {
    a: datalines::AlignSearch,
    tried: [u32; 2],
    frames: u32,
    until: Instant,
    pattern_on: bool,
}

impl Search {
    fn new(words: [u32; 2]) -> Search {
        let mut a = datalines::AlignSearch::new(words);
        let tried = a.next(None).unwrap_or(words);
        Search { a, tried, frames: 0, until: Instant::now() + SEARCH_WAIT, pattern_on: false }
    }
}

/// The setting the alignment search records in (`ALIGN_SEARCH_OFF`): the first channel of `w` alone at `SEARCH_TDIV`,
/// no peak detect, no LA, the trigger free running, the trigger point in the middle.
fn search_want(w: &super::Want) -> super::Want {
    super::Want {
        chans: w.chans.iter().take(1).cloned().collect(),
        tdiv: SEARCH_TDIV,
        peak: false,
        depth: None,
        la: None,
        auto: true,
        holdoff: 0.0,
        delay: 0.0,
        ..w.clone()
    }
}

/// The words of each channel from a read-out of the channels in `mask`, interleaved as on the DHO800/DHO900 (verified
/// on an MHO98 for CH2, CH3 and CH4 recorded with CH1, mho-dev-30, issue #4). With `show`, the levels of each channel
/// at the first shown channel's `scale` go to the screen's log once after a setting.
fn split(bytes: &[u8], mask: u32, scale: f64, show: bool) -> [Vec<u16>; 4] {
    let all = record::deinterleave(bytes, mask);
    if show && record::ratio(mask) > 1 {
        let text: Vec<String> = (0..4)
            .filter_map(|c| snapshot::Levels::of(&all[c], scale).map(|l| (c, l)))
            .map(|(c, l)| format!("CH{} {:.3} V..{:.3} V, mean {:.3} V", c + 1, l.min, l.max, l.mean))
            .collect();
        eprintln!("oos-ui mho: record of the channels {:#x} at {} V/div: {}", mask, scale, text.join("; "));
    }
    if show {
        // the longest run of one word in each channel's record: a part of the record the board did not write shows as
        // one (at 50 ms/div an MHO98 showed 0 V for 23.4 ms after the trigger point, mho-dev-40, issue #4)
        for (c, w) in all.iter().enumerate().filter(|(_, w)| w.len() > 1000) {
            let (mut best, mut at, mut run) = ((0, 0), 0, 1);
            for i in 1..w.len() {
                run = if w[i] == w[i - 1] { run + 1 } else { 1 };
                if run > best.0 {
                    (best, at) = ((run, w[i]), i + 1 - run);
                }
            }
            eprintln!(
                "oos-ui mho: CH{} record of {} words: the longest run of one word {} x {:#06x} from word {}",
                c + 1,
                w.len(),
                best.0,
                best.1,
                at
            );
        }
    }
    all
}

/// Counts the status word an acquisition ended with; every 50 frames the counts go to the screen's log.
fn tally(statuses: &mut BTreeMap<u32, u32>, status: u32, seq: u64) {
    *statuses.entry(status).or_default() += 1;
    if seq % 50 == 49 {
        let list: Vec<String> = statuses.iter().map(|(s, n)| format!("{:#010x} x{}", s, n)).collect();
        eprintln!("oos-ui mho: status of the last 50 acquisitions: {}", list.join(", "));
        statuses.clear();
    }
}

/// Where the trigger's edge lies in the frames against the record's trigger point, in the screen's log every 50
/// frames. From 500 MSa/s on the edge was not at the trigger point although the board's trigger fired (an MHO98,
/// mho-dev-23, issue #491): until that offset is known, the screen's trigger point is put on the edge nearest to it
/// (a software trigger on the board's frames; a frame without such an edge keeps the record's trigger point). A frame
/// whose nearest edge lies farther than `FAR` from the trigger point is dropped: on an MHO98 (mho-dev-40, issue #4)
/// such frames came at 50 to 200 us/div with the edge half a period of the 1 kHz signal away, so moved onto it the
/// screen showed their first 0.5 ms empty. A frame without the slope's edge but with the other slope's edge at the
/// trigger point is dropped too: below 1 GSa/s about half the frames came so, at every level between the signal's
/// base and top with both edges in reach (an MHO98, mho-dev-71 and mho-dev-72, issue #491), and none of the set-up
/// words tried changed it. Returns whether to show the frame.
#[derive(Default)]
struct EdgeLog {
    offsets: Vec<i64>,
    missing: u32,
    /// frames without the set slope's edge but with the other one within 4 points of the trigger point
    other: u32,
    /// where the edge lay in the frames dropped with it far from the trigger point, and of them those with the other
    /// slope's edge at it
    far: Vec<i64>,
    far_other: u32,
    /// the last frame's points and its trigger point
    at: (usize, usize),
}

/// How far the edge may lie from the trigger point: 1 % of the frame, at least 16 points.
fn far(len: usize) -> usize {
    (len / 100).max(16)
}

impl EdgeLog {
    fn align(&mut self, f: &mut Frame, ch: usize, t: super::Trig, scale_tip: f64, seq: u64) -> bool {
        let h = (0.3 * scale_tip) as f32;
        let e = edge_near(&f.ch[ch], f.pre, t.level as f32, h, t.slope);
        let flip = match t.slope {
            tpu::Slope::Rising => tpu::Slope::Falling,
            _ => tpu::Slope::Rising,
        };
        let mut show = true;
        match e {
            Some(i) if i.abs_diff(f.pre) > far(f.ch[ch].len()) => {
                self.far.push(i as i64 - f.pre as i64);
                let o = edge_near(&f.ch[ch], f.pre, t.level as f32, h, flip);
                self.far_other += o.is_some_and(|j| j.abs_diff(f.pre) <= 4) as u32;
                show = false;
            }
            Some(i) => {
                self.offsets.push(i as i64 - f.pre as i64);
                f.pre = i;
            }
            None => {
                self.missing += 1;
                let o = edge_near(&f.ch[ch], f.pre, t.level as f32, h, flip);
                if o.is_some_and(|i| i.abs_diff(f.pre) <= 4) {
                    self.other += 1;
                    show = false;
                }
            }
        }
        self.at = (f.ch[ch].len(), f.pre);
        if seq % 50 == 49 {
            self.offsets.sort_unstable();
            self.far.sort_unstable();
            let at = |k: usize| self.offsets.get(k).copied().unwrap_or(0);
            let far_at = |k: usize| self.far.get(k).copied().unwrap_or(0);
            let (n, m) = (self.offsets.len(), self.far.len());
            eprintln!(
                "oos-ui mho: edge against the trigger point, last 50 frames: {} found (min {}, median {}, max {} \
                 samples of {:.3e} s), {} without ({} of them with the other slope's edge at the trigger point), {} \
                 dropped with the edge far from it (min {}, median {}, max {}; {} with the other slope's edge at it), \
                 frames of {} points with the trigger point at {}",
                n,
                at(0),
                at(n / 2),
                at(n.saturating_sub(1)),
                f.dt,
                self.missing,
                self.other,
                m,
                far_at(0),
                far_at(m / 2),
                far_at(m.saturating_sub(1)),
                self.far_other,
                self.at.0,
                self.at.1
            );
            *self = EdgeLog::default();
        }
        show
    }
}

/// The crossing of `level` in the slope's direction nearest to sample `pre`: a crossing counts after the signal was
/// `h` beyond the level on the other side (the hysteresis of the board's trigger).
fn edge_near(v: &[f32], pre: usize, level: f32, h: f32, slope: tpu::Slope) -> Option<usize> {
    let (rise, fall) = match slope {
        tpu::Slope::Rising => (true, false),
        tpu::Slope::Falling => (false, true),
        tpu::Slope::Either => (true, true),
    };
    let (mut below, mut above) = (false, false);
    let mut best: Option<usize> = None;
    for (i, &x) in v.iter().enumerate() {
        let hit = (rise && below && x >= level) || (fall && above && x <= level);
        if hit && best.is_none_or(|b| i.abs_diff(pre) < b.abs_diff(pre)) {
            best = Some(i);
        }
        if x >= level {
            below = false;
        }
        if x <= level {
            above = false;
        }
        below |= x < level - h;
        above |= x > level + h;
    }
    best
}

/// The edge trigger on channel `c` at the screen's level (V at the probe tip) for the hardware's scale and offset (at
/// the BNC): the DHO800/DHO900's sequence (`tpu::edge`), the level converted with the channel's digital gain as the
/// stock system does it (with 1.0 the comparator sat 17 mV above a 0.15 V level at 100 mV/div, an MHO98, issue #4),
/// hysteresis by the scale as there, holdoff the shortest. The auto trigger's timeout stays the stock system's. The
/// SPU's 0x1004 bit 14 (`s1004`, the plan's word) follows the slope as the stock system sets it: 1 rising, 0 falling
/// (an MHO98, issue #4).
fn trigger(bar: &mut Bar1, sh: &mut tpu::Shadows, c: Shown, t: super::Trig, s1004: Option<u32>) {
    if let Some(v) = s1004 {
        bar.wr(0x1004, if t.slope == tpu::Slope::Falling { v & !SLOPE_1004 } else { v | SLOPE_1004 });
    }
    let nv = |v: f64| v * 1e9;
    let level = t.level / c.probe;
    let noise = tpu::noise_hysteresis(nv(c.scale), false);
    for (a, v) in tpu::edge(sh, c.ch as u32, t.slope, nv(level), nv(c.offset), nv(c.scale), c.gain, noise, 8_000_000) {
        // the MHO900's stock system holds 0x2034 at 0 for the edge trigger, both slopes, where the DHO800/DHO900's
        // sequence writes its source B (0x6060): an event B taking part would trigger on the other edge (an MHO98,
        // issue #4: frames triggered half a period away at 50 to 200 us/div)
        bar.wr(a, if a == TPU_SOURCE_B { 0 } else { v });
    }
    eprintln!("oos-ui mho: trigger: CH{} {:?} at {} V ({} V at the BNC)", c.ch, t.slope, t.level, level);
}

/// Every `k`-th point of a record whose trigger is at `pre`, the trigger among them: the points and the trigger's index
/// in them.
fn thin(words: &[u16], pre: u32, k: u32) -> (Vec<u16>, u32) {
    let (pre, k) = (pre as usize, k.max(1) as usize);
    let first = pre % k;
    (words.iter().skip(first).step_by(k).copied().collect(), ((pre - first) / k) as u32)
}

/// A frame of the channels shown from their read-out `words`: volts as the stock system decodes them (section 5, the
/// screen's offset at mid-code) times the probe's ratio, 0 V with GND coupling, every `k`-th point, the trigger at its
/// sample of the window.
fn frame(words: &[Vec<u16>; 4], now: &Now) -> Frame {
    let mut f = Frame { dt: now.dt, envelope: now.peak, ..Frame::default() };
    for c in &now.shown {
        let (w, pre) = thin(&words[c.ch - 1], now.pre - now.start(), now.k);
        let volt = |x: u16| if c.gnd { 0.0 } else { (acq::volts(x, c.scale, c.offset) * c.probe) as f32 };
        f.ch[c.ch - 1] = w.iter().map(|&x| volt(x)).collect();
        (f.pre, f.acq) = (pre as usize, (1.0 / now.dt, w.len()));
    }
    f.basic = std::array::from_fn(|c| BasicStats::of(&f.ch[c]));
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: an acquisition armed before the screen's first request or while it holds the thread, the
    // STOP's request for its final frame left unanswered, a hold answered for a request it had not raised yet, the
    // sweep, logic analyser, roll or stamp read apart from the request they belong to.
    #[test]
    fn the_screens_request_and_its_stamp_are_taken_together_and_only_unheld() {
        use crate::board::Board;
        let out: HwShared = Default::default();
        assert!(asked(&out).is_none(), "nothing before the screen's first request");
        {
            let mut g = lock(&out);
            (g.hold, g.final_req) = (true, 3);
        }
        assert!(asked(&out).is_none(), "the memory latch holds the thread before its first request");
        assert_eq!(lock(&out).final_ack, 3);
        let mut m = crate::model::Model::default();
        m.ch[0].on = true;
        let mut w = super::super::Mho.want(&m);
        (w.auto, w.la) = (false, Some([1.4, 1.4]));
        {
            let mut g = lock(&out);
            (g.want, g.stamp, g.slow, g.final_req) = (Some(w.clone()), 5, crate::board::Slow::Roll, 4);
        }
        assert!(asked(&out).is_none(), "held with a request");
        assert_eq!(lock(&out).final_ack, 4);
        lock(&out).final_req = 5;
        lock(&out).hold = false;
        let a = asked(&out).unwrap();
        assert_eq!((a.screen, a.roll, a.stamp), (w, true, 5));
        assert_eq!(lock(&out).final_ack, 4, "only a hold answers the STOP's request");
    }

    // Break it catches: a snapshot or settings file of another model, or a snapshot of an input the unit lacks,
    // replayed by the screen.
    #[test]
    fn only_the_units_own_recording_is_replayed() {
        use oos_hal::mho::identity;
        let a = identity::Analog {
            profile: identity::profile("MHO984").unwrap(),
            channels: 2,
            generators: 2,
            policy: oos_hal::model::LimitsPolicy::Model,
            proof: identity::Proof::Vendor,
        };
        let s = |model: &str, channel| snapshot::Snapshot { model: model.into(), channel, ..Default::default() };
        let st = |model: &str| Settings { model: model.into(), list: Vec::new() };
        assert_eq!(recording_allowed(&a, &s("MHO984", 2), None), Ok(()));
        assert_eq!(recording_allowed(&a, &s("MHO984", 1), Some(&st("MHO984"))), Ok(()));
        assert!(recording_allowed(&a, &s("MHO984", 1), Some(&st(""))).is_err());
        assert!(settings_allowed(&a, FIFTY, &st("MHO954")).unwrap_err().contains(FIFTY));
        assert!(recording_allowed(&a, &s("MHO98", 1), None).unwrap_err().contains("MHO98"));
        assert!(recording_allowed(&a, &s("MHO984", 3), None).unwrap_err().contains("CH3 is not an input"));
        assert!(recording_allowed(&a, &s("MHO984", 1), Some(&st("MHO954"))).unwrap_err().contains("MHO954"));
    }

    // Break it catches: the trace on another channel than the one measured, volts off by the scale or the probe,
    // the trigger point off.
    #[test]
    fn a_frame_holds_the_channels_in_volts_at_the_probe_tip() {
        // the board at -0.2 V offset: 0 V reads 0.2 V above mid-code
        let code = |v: f64| (32768.0 + (v - 0.2) / 0.1 * 7500.0) as u16;
        let words: [Vec<u16>; 4] = [
            vec![],
            (0..10_000).map(|i| code(if i < 5000 { 0.0 } else { 0.3 })).collect(),
            vec![],
            vec![32768; 10_000],
        ];
        let shown = |ch, gnd| Shown { ch, scale: 0.1, probe: 10.0, offset: -0.2, gnd, gain: 1.1 };
        let now = Now {
            shown: vec![shown(2, false), shown(4, true)],
            dt: 2e-7,
            n: 10_000,
            depth: 10_000,
            pre: 5000,
            pre0: 5000,
            mask: 0xb,
            k: 1,
            peak: false,
        };
        let f = frame(&words, &now);
        assert!(f.ch[0].is_empty() && f.ch[2].is_empty());
        assert_eq!((f.ch[1].len(), f.ch[3].len()), (10_000, 10_000));
        assert!((f.ch[1][0] - 0.0).abs() < 1e-3 && (f.ch[1][9999] - 3.0).abs() < 1e-3);
        assert!(f.ch[3].iter().all(|&v| v == 0.0), "GND reads 0 V");
        assert_eq!((f.pre, f.dt, f.acq.1), (5000, 2e-7, 10_000));
    }

    // Break it catches: CH1's words taken for CH2 when both are recorded, a single channel's words split.
    #[test]
    fn a_channel_recorded_with_ch1_is_taken_from_the_odd_words() {
        let bytes: Vec<u8> = [1u16, 2, 1, 2, 1, 2].iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(split(&bytes, 3, 1.0, false)[1], [2, 2, 2]);
        assert_eq!(split(&bytes, 9, 1.0, false)[0], [1, 1, 1]);
        assert_eq!(split(&bytes, 1, 1.0, false)[0], [1, 2, 1, 2, 1, 2]);
    }

    // Break it catches: the trigger's point dropped by the thinning, the trigger's index off by the points before it.
    #[test]
    fn thinning_keeps_the_trigger_point() {
        let w: Vec<u16> = (0..80).collect();
        assert_eq!(thin(&w, 43, 8), ((3..80).step_by(8).collect::<Vec<u16>>(), 5));
        assert_eq!(thin(&w, 43, 1), (w.clone(), 43));
    }

    // Break it catches: the edge taken in the wrong direction, a noise wiggle around the level taken for an edge, the
    // crossing farther from the trigger point taken.
    // Break it catches: the horizontal position not moving the trigger in the record, moving it the wrong way, or past
    // the record's ends or onto them (no points before or after the trigger); the read window off the record's middle
    // or losing the trigger.
    // A change of the position alone left unwritten.
    #[test]
    fn the_horizontal_position_moves_the_trigger_in_the_record() {
        // 1 M points at 1 GSa/s, 1 ms: 100 us later on screen is 100 000 points fewer before the trigger
        assert_eq!(pre_for(500_000, 1_000_000, 1e9, 100e-6), 400_000);
        assert_eq!(pre_for(500_000, 1_000_000, 1e9, -100e-6), 600_000);
        assert_eq!(pre_for(500_000, 1_000_000, 1e9, 1.0), 10_000);
        assert_eq!(pre_for(500_000, 1_000_000, 1e9, -1.0), 990_000);
        let mut now =
            Now { shown: vec![], dt: 1e-9, n: 1_000, depth: 1_000, pre: 200, pre0: 200, mask: 1, k: 1, peak: false };
        assert_eq!(now.start(), 0);
        (now.depth, now.pre) = (4_000, 2_000);
        assert_eq!(now.start(), 1_500);
        now.pre = 100;
        assert_eq!(now.start(), 100);
        now.pre = 3_900;
        assert_eq!(now.start(), 2_901);
        // a change of the position alone writes the two words once, roll none (mho-dev-58 replanned only on a new
        // time base, issue #248)
        let mut now =
            Now { shown: vec![], dt: 1e-9, n: 1_000, depth: 1_000, pre: 500, pre0: 500, mask: 1, k: 1, peak: false };
        assert_eq!(now.position(0.0, false), None);
        assert_eq!(now.position(100e-9, false), Some([(0x4050, 400), (0x4054, 600)]));
        assert_eq!(now.position(100e-9, false), None);
        assert_eq!(now.position(100e-9, true), Some([(0x4050, 500), (0x4054, 500)]));
    }

    // Break it catches: a screen far from the trigger left outside the record (100 us/div at -1.6 ms, issue #491),
    // a record of the nearest recorded time base filling half the screen (issue #248), the board set again at every
    // click of the knob, a fixed depth made deeper.
    #[test]
    fn a_far_horizontal_position_doubles_the_record_in_steps() {
        use crate::board::Board;
        let mut m = crate::model::Model::default();
        m.ch[0].on = true;
        let mut w = super::super::Mho.want(&m);
        let at = |w: &mut super::super::Want, tdiv: f64, delay: f64| {
            (w.tdiv, w.delay) = (tdiv, delay);
            reach(w)
        };
        assert_eq!(at(&mut w, 100e-6, 0.0), 0);
        assert_eq!(at(&mut w, 100e-6, -400e-6), 0);
        // 3.2 ms and two divisions in 1 ms records: 4 ms
        assert_eq!(at(&mut w, 100e-6, -1.6e-3), 2);
        assert_eq!(at(&mut w, 100e-6, 1.6e-3), 2);
        assert_eq!(at(&mut w, 100e-6, -1.7e-3), 2);
        assert_eq!(at(&mut w, 100e-6, -1.95e-3), 3);
        assert_eq!(at(&mut w, 1e-9, 1e3), 20);
        // the record the screen asks for, from the model's f32 time base: not short; 1 ms/div's 10 ms record taken
        // at 2 ms/div (CH1 and CH4 of an MHO934, issue #248): short
        assert!(!record_short(&w_at(&mut w, 1e-3_f32 as f64, 0.0), 10_000, 1e6));
        assert!(record_short(&w_at(&mut w, 2e-3_f32 as f64, 0.0), 10_000, 1e6));
        assert!(record_short(&w_at(&mut w, 100e-6, -1.6e-3), 125_000, 125e6));
        w.depth = Some((1e9, 1_000_000));
        assert_eq!(at(&mut w, 100e-6, -1.6e-3), 0);
        assert!(!record_short(&w_at(&mut w, 2e-3, 0.0), 10_000, 1e6), "a fixed depth stays");
    }

    // Break it catches: 2 V/div at 50 ohm left standing, where no 50 ohm setting is recorded and the input stayed at
    // 1 Mohm (a 50 ohm source read double: an MHO934, issue #248); 1 V/div or 1 Mohm changed.
    #[test]
    fn fifty_ohm_takes_one_volt_per_division_at_most() {
        use crate::model::{Coupling, Model, VSCALES};
        use crate::platform::Platform;
        let mut m = Model::default();
        m.ch[0].coupling = Coupling::Dc50;
        m.ch[0].vscale = VSCALES.iter().position(|&s| s == 2.0).unwrap();
        m.ch[1].vscale = m.ch[0].vscale;
        assert!(m.fit_platform());
        assert_eq!((VSCALES[m.ch[0].vscale], m.ch[0].vfine), (1.0, 1.0));
        assert_eq!(VSCALES[m.ch[1].vscale], 2.0, "1 Mohm keeps its scale");
        assert!(!m.fit_platform());
    }

    fn w_at(w: &mut super::super::Want, tdiv: f64, delay: f64) -> super::super::Want {
        (w.tdiv, w.delay) = (tdiv, delay);
        w.clone()
    }

    // Break it catches: the switch-on set sent again at a new setting (the input relays click at each change), a
    // register that changed left unsent, a channel set for the first time sent without its switch-on set.
    #[test]
    fn a_new_setting_sends_the_front_ends_only_what_changed() {
        let mut f = Front::default();
        // CH1 for the first time: the switch-on set (coupling 0x8440), then the scale's words, all of them
        let first = [(1, 0x07, 0x8440), (1, 0x2e, 0x5fcb), (1, 0x07, 0x0440), (1, 0x28, 0x7fd0)];
        assert_eq!(f.frames(&first), first);
        // the offset changed: only its word, not the switch-on set's coupling and back
        let offset = [(1, 0x07, 0x8440), (1, 0x2e, 0x5fcb), (1, 0x07, 0x0440), (1, 0x28, 0x7e11)];
        assert_eq!(f.frames(&offset), [(1, 0x28, 0x7e11)]);
        assert_eq!(f.frames(&offset), []);
        // another range: the coupling's last word; CH2 for the first time: all of its own
        let both = [(1, 0x07, 0x8440), (1, 0x07, 0x8540), (2, 0x07, 0x8440), (2, 0x07, 0x0440)];
        assert_eq!(f.frames(&both), [(1, 0x07, 0x8540), (2, 0x07, 0x8440), (2, 0x07, 0x0440)]);
        assert_eq!(f.lines(&[(149, true), (131, false)]), [(149, true), (131, false)]);
        assert_eq!(f.lines(&[(149, true), (131, true)]), [(131, true)]);
    }

    #[test]
    fn the_edge_nearest_the_trigger_point_is_found_in_its_direction() {
        // low 0..100, high 100..300, low 300..500, high 500..; noise around the level on the rising edge at 100
        let mut v: Vec<f32> = (0..600).map(|i| if (100..300).contains(&i) || i >= 500 { 0.3 } else { 0.0 }).collect();
        v[100..104].copy_from_slice(&[0.16, 0.14, 0.16, 0.14]);
        let r = |pre| edge_near(&v, pre, 0.15, 0.03, tpu::Slope::Rising);
        assert_eq!((r(103), r(450), r(0)), (Some(100), Some(500), Some(100)));
        assert_eq!(edge_near(&v, 250, 0.15, 0.03, tpu::Slope::Falling), Some(300));
        assert_eq!(edge_near(&v, 280, 0.15, 0.03, tpu::Slope::Either), Some(300));
        assert_eq!(edge_near(&[0.3; 50], 25, 0.15, 0.03, tpu::Slope::Rising), None);
    }

    // Break it catches: a frame the board triggered on the other slope's edge shown as if it were the set one (below
    // 1 GSa/s on an MHO98, issue #491), or a frame without any edge at the trigger point (the auto trigger's) dropped.
    #[test]
    fn a_frame_with_the_other_slopes_edge_at_the_trigger_point_is_dropped() {
        let t = super::super::Trig {
            ch: 1,
            level: 0.0,
            slope: tpu::Slope::Rising,
            filter: Default::default(),
            pulse: None,
        };
        let at = |v: Vec<f32>| Frame {
            dt: 1e-8,
            pre: 500,
            ch: std::array::from_fn(|c| if c == 0 { v.clone() } else { vec![] }),
            ..Frame::default()
        };
        let mut log = EdgeLog::default();
        let mut rising = at((0..1000).map(|i| if i < 501 { -0.5 } else { 0.5 }).collect());
        assert!(log.align(&mut rising, 0, t, 1.0, 0));
        assert_eq!(rising.pre, 501);
        let mut falling = at((0..1000).map(|i| if i < 501 { 0.5 } else { -0.5 }).collect());
        assert!(!log.align(&mut falling, 0, t, 1.0, 1));
        let mut flat = at(vec![0.5; 1000]);
        assert!(log.align(&mut flat, 0, t, 1.0, 2));
        assert_eq!((log.missing, log.other), (2, 1));
    }
}
