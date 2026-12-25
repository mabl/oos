// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The board's state as OOS's own start leaves it, handed from `oos-fpgad mho-start --own` to oos-ui's acquisition
//! thread (docs/mho.md). The start composes every later word from shadows: the first acquisition's
//! (`first_frame::Scope`), the ADCs' (`adc_start::Shadows`) and the front ends'. Those cannot be read back from the
//! board (status bits, training results, the OTP group that is never read) nor recomputed in another process, so the
//! start writes them here and the screen goes on from them.
//!
//! **Unit data, in RAM only.** The file holds words derived from the unit's calibration and its front ends' efuse,
//! the training's taps and trims: it lives in `lock::RUN_DIR` (0700), the file 0600, written whole by a rename, and is
//! never copied to `/oos`, logged or collected for a report.
//!
//! **Never stale.** Every start deletes it before it touches the board (`remove`) and writes it only after its
//! self-test passed; it names the boot it was made in and a serial that the start's RESULT line names too. oos-ui takes
//! it (`take`) only in the same boot, with the serial of the last RESULT line, and only once: taking marks it taken,
//! since from then on the screen's own writes move the board away from it. A file that is malformed in any way, of
//! another boot or start, or taken already is refused, never guessed at. An oos-ui that ends in order replaces it with
//! the record of that release (`release`), which is never taken and which the next start removes.

use super::adc_start::{Fpga, Shadows, UNITS};
use super::first_frame::{
    check_settings, depth_of_text, depth_text, rate_of_text, rate_text, timebase_of_text, timebase_text,
    AcquisitionShape, Band, Coupling, Gear, Horizontal, OffsetDac, Processing, RateCells, Scope, Settings,
    SingleChannel, Sweep, Vertical, View, OFFSET_DAC,
};
use std::path::Path;

/// The hand-over file.
pub const STATE: &str = "/run/oos-mho/start.state";
/// The first line, with the format's number.
pub const FORMAT: &str = "oos-mho-start-state 8";
/// The registers of a front end the state holds, in order: 6, 7 and the image's 0x20 to 0x37.
pub const AFE_REGS: [u8; 26] = [
    6, 7, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f, 0x30, 0x31,
    0x32, 0x33, 0x34, 0x35, 0x36, 0x37,
];
/// Where the kernel gives the boot's ID.
pub const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// The state of the board after the own start.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub boot: String,
    pub serial: u64,
    pub hw_code: u32,
    /// the FPGA's version word as the start's first reads after PCIe gave it (`bringup::FPGA_VERSION`)
    pub fpga_version: u32,
    /// the model of the unit's identity (`identity::Analog::name`) and its full-bandwidth selector
    /// (`identity::Analog::selector`), the one form of the selector here, whatever the setting's effective one
    pub model: String,
    pub selector: u32,
    /// the calibration files the start read
    pub cal: Vec<String>,
    /// the setting the first target was configured with, and the startup comparator's waveform gain's
    /// effective gain (`first_frame::Wpu`)
    pub settings: Settings,
    /// the horizontal setting the first target was configured with (time base, depth, position)
    pub horizontal: Horizontal,
    pub gain: f64,
    /// the offset DAC's inputs from the calibration the start read at its scale (`first_frame::OffsetDac`)
    pub dac: OffsetDac,
    /// Startup gain and DAC by physical input, excluding the master.
    pub extra_cal: [Option<(f64, OffsetDac)>; 4],
    pub scope: Scope,
    pub adc: Shadows,
    /// per front end, CH1 first, the words of `AFE_REGS`
    pub afe: [[u16; 26]; 4],
    /// per channel the gear code last set, None where the start set none
    pub gear: [Option<Gear>; 4],
    /// the process ID of the oos-ui that took the state
    pub taken: Option<u32>,
}

#[cfg(test)]
pub(super) fn result_line(serial: u64, scale_nv: i64, h: &Horizontal) -> String {
    channel_result_line(serial, scale_nv, h, SingleChannel::Ch4)
}

/// The RESULT line of a start at `h` on `channel` alone, at the rate of its view without the 1 GSa/s cell.
#[cfg(test)]
fn channel_result_line(serial: u64, scale_nv: i64, h: &Horizontal, channel: SingleChannel) -> String {
    let shape = AcquisitionShape::Single(channel);
    let rate = shape.view(h, Processing::Normal, RateCells::STANDARD).map_or(0, |v| v.rate);
    result_line_for(serial, scale_nv, h, shape, rate)
}

/// The canonical RESULT line for the acquisition shape and settings handed to the screen.
/// The rate is the start's view's (`rate`): 500 MSa/s where the 1 GSa/s cell was not taken (its Stray file refused), so
/// that a run meant for the cell cannot pass as it.
pub fn result_line_for(serial: u64, scale_nv: i64, h: &Horizontal, shape: AcquisitionShape, rate: u64) -> String {
    let channels = shape.active().map(|(_, ch)| format!("CH{}", ch.index() + 1)).collect::<Vec<_>>().join("+");
    let points = if shape.lanes() != 1 { "points/channel" } else { "points" };
    format!(
        "RESULT: acquiring {} at 1 MOhm, DC, {} mV/div, {}, {} {}, {}, edge trigger on CH{} (own start {:016x})",
        channels,
        scale_nv as f64 / 1e6,
        timebase_text(h.timebase_fs),
        depth_text(h.depth),
        points,
        rate_text(rate),
        shape.trigger().index() + 1,
        serial
    )
}

/// The serial a RESULT line of a start that handed over its state names: the line must be exactly `result_line_for` of
/// it at a scale of the grid, a time base and depth `view` covers and the rate of a view of them with or without the
/// 1 GSa/s cell; None for any other line.
pub fn serial_of(line: &str) -> Option<u64> {
    let line = line.trim();
    let s = line.strip_suffix(')')?.rsplit_once("(own start ")?.1;
    let n = hex(s, 16)?;
    let (channels, rest) = line.strip_prefix("RESULT: acquiring ")?.split_once(" at 1 MOhm, DC, ")?;
    let mask = channels.split('+').try_fold(0, |mask, c| {
        let ch = SingleChannel::from_index(c.strip_prefix("CH")?.parse::<usize>().ok()?.checked_sub(1)?).ok()?;
        (mask & ch.mask() == 0).then_some(mask | ch.mask())
    })?;
    let (_, source) = rest.split_once("edge trigger on CH")?;
    let channel = super::start_inputs::channel(source.split_once(' ')?.0).ok()?;
    let shape = AcquisitionShape::from_mask(mask, channel).ok()?;
    let (mv, rest) = rest.split_once(" mV/div, ")?;
    let (tb, rest) = rest.split_once(", ")?;
    let (depth, rest) = rest.split_once(" points")?;
    let rest = rest.strip_prefix("/channel").unwrap_or(rest);
    let rate = rate_of_text(rest.strip_prefix(", ")?.split_once(", edge trigger")?.0)?;
    let nv = (mv.parse::<f64>().ok()? * 1e6).round() as i64;
    let h = Horizontal { timebase_fs: timebase_of_text(tb)?, depth: depth_of_text(depth)?, delay_fs: 0 };
    let rated = [RateCells::STANDARD, RateCells::HIGH]
        .into_iter()
        .any(|cells| start_view(shape, &h, cells).is_ok_and(|v| v.rate == rate));
    (super::first_frame::on_grid(nv) && rated && line == result_line_for(n, nv, &h, shape, rate)).then_some(n)
}

/// Whether a start covers `h` in `shape`, with or without the 1 GSa/s cell (which the start took is the snapshot's,
/// `Session::accept_handover`).
fn covered(shape: AcquisitionShape, h: &Horizontal) -> bool {
    [RateCells::STANDARD, RateCells::HIGH].into_iter().any(|cells| start_view(shape, h, cells).is_ok())
}

/// A start's view: Normal with a full batch, whatever the screen's switches are (`View::full_batch`).
fn start_view(shape: AcquisitionShape, h: &Horizontal, cells: RateCells) -> Result<View, String> {
    shape.view(h, Processing::Normal, cells)?.full_batch(shape.lane_mode())
}

/// The number of exactly `width` hexadecimal digits `s` (no sign, no prefix), None for anything else.
fn hex(s: &str, width: usize) -> Option<u64> {
    (s.len() == width && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u64::from_str_radix(s, 16).ok()).flatten()
}

/// A new serial from the kernel's random source (`/proc/sys/kernel/random/uuid`).
pub fn new_serial() -> Result<u64, String> {
    let u = std::fs::read_to_string("/proc/sys/kernel/random/uuid").map_err(|e| format!("a serial: {}", e))?;
    let hex: String = u.chars().filter(char::is_ascii_hexdigit).take(16).collect();
    u64::from_str_radix(&hex, 16).map_err(|e| format!("a serial: {}", e))
}

/// The boot's ID.
pub fn boot_id() -> Result<String, String> {
    std::fs::read_to_string(BOOT_ID).map(|s| s.trim().to_string()).map_err(|e| format!("{}: {}", BOOT_ID, e))
}

fn hex_words<T: std::fmt::LowerHex>(v: impl IntoIterator<Item = T>, width: usize) -> String {
    v.into_iter().map(|x| format!("{:0w$x}", x, w = width)).collect::<Vec<_>>().join(" ")
}

fn scope_words(s: &Scope) -> [u32; 21] {
    [
        s.s1004,
        s.s1080,
        s.s1084,
        s.s1098,
        s.s1154,
        s.s1328,
        s.s201c,
        s.s2034,
        s.s205c,
        s.s2088,
        s.s208c,
        s.s2264,
        s.s226c,
        s.s4008,
        s.s400c,
        s.s4020,
        s.s4034,
        s.s4080,
        s.s611c,
        s.delay,
        s.channel().index() as u32,
    ]
}

fn scope_of(f: Fpga, w: [u32; 21]) -> Result<Scope, String> {
    let [s1004, s1080, s1084, s1098, s1154, s1328, s201c, s2034, s205c, s2088, s208c, s2264, s226c, s4008, s400c, s4020, s4034, s4080, s611c, delay, channel] =
        w;
    Ok(Scope {
        shape: AcquisitionShape::Single(SingleChannel::from_index(channel as usize)?),
        edge_filter: Default::default(),
        holdoff: None,
        fpga: f,
        s1004,
        s1080,
        s1084,
        s1098,
        s1154,
        s1328,
        s201c,
        s2034,
        s205c,
        s2088,
        s208c,
        s2264,
        s226c,
        s4008,
        s400c,
        s4020,
        s4034,
        s4080,
        s611c,
        delay,
    })
}

/// The state as the file's text.
pub fn text(s: &State) -> String {
    let f = &s.scope.fpga;
    let mut out = vec![
        FORMAT.to_string(),
        format!("boot {}", s.boot),
        format!("serial {:016x}", s.serial),
        format!("hw-code {}", s.hw_code),
        format!("fpga-version {:08x}", s.fpga_version),
        format!("model {}", s.model),
        format!("selector {}", s.selector),
        format!("cal {}", s.cal.join(" ")),
        format!(
            "settings {} {} {} {} {} {}",
            s.settings.offset_nv,
            s.settings.level_nv,
            if s.settings.sweep == Sweep::Auto { "auto" } else { "normal" },
            s.settings.vertical.scale_nv,
            match s.settings.vertical.coupling {
                Coupling::Dc => "dc",
                Coupling::Ac => "ac",
                Coupling::Gnd => "gnd",
            },
            if s.settings.vertical.band == Band::Full { "full" } else { "20mhz" }
        ),
        format!("horizontal {} {} {}", s.horizontal.timebase_fs, s.horizontal.depth, s.horizontal.delay_fs),
        format!("gain {:016x}", s.gain.to_bits()),
        format!("offset-dac {} {} {:016x} {}", s.dac.key, s.dac.zero, s.dac.lsb.to_bits(), s.dac.input),
        format!("fpga {}", hex_words([f.s1000, f.s1010, f.select, f.align, f.s105c, f.adjust, f.s4004], 8)),
        format!("scope {}", hex_words(scope_words(&s.scope), 8)),
    ];
    for (ch, cal) in s.extra_cal.iter().enumerate() {
        if let Some((gain, dac)) = cal {
            out.push(format!(
                "input-cal {} {:016x} {} {} {:016x} {}",
                ch,
                gain.to_bits(),
                dac.key,
                dac.zero,
                dac.lsb.to_bits(),
                dac.input
            ));
        }
    }
    for u in 0..UNITS {
        out.push(format!("adc-logical {} {}", u, hex_words(s.adc.logical[u], 4)));
        let w: Vec<String> = s.adc.written[u].iter().map(|x| x.map_or("-".into(), |v| format!("{:04x}", v))).collect();
        out.push(format!("adc-written {} {}", u, w.join(" ")));
    }
    for (c, words) in s.afe.iter().enumerate() {
        out.push(format!("afe {} {}", c, hex_words(*words, 4)));
    }
    let g: Vec<String> = s.gear.iter().map(|x| x.map_or("-".into(), |v| v.code().to_string())).collect();
    out.push(format!("gear {}", g.join(" ")));
    if let Some(p) = s.taken {
        out.push(format!("taken {}", p));
    }
    out.join("\n") + "\n"
}

/// The state from the file's text, every line checked: the format line first, then each key once (`adc-logical`,
/// `adc-written` once per ADC, `afe` once per front end), none missing but `taken`, no other key, every word of its
/// width. Err names the line and the reason, never a word of it.
pub fn parse(text: &str) -> Result<State, String> {
    let mut lines = text.lines();
    if lines.next() != Some(FORMAT) {
        return Err(format!("the first line is not `{}`", FORMAT));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut st = State {
        boot: String::new(),
        serial: 0,
        hw_code: 0,
        fpga_version: 0,
        model: String::new(),
        selector: 0,
        cal: Vec::new(),
        settings: Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: super::first_frame::FIRST },
        horizontal: super::first_frame::FIRST_HORIZONTAL,
        gain: 0.0,
        dac: OffsetDac { key: 0, zero: 0, lsb: 0.0, input: 0 },
        extra_cal: [None; 4],
        scope: Scope::default(),
        adc: Shadows { logical: [[0; 0x80]; UNITS], written: [[None; 0x80]; UNITS] },
        afe: [[0; 26]; 4],
        gear: [None; 4],
        taken: None,
    };
    for (n, line) in lines.enumerate() {
        let n = n + 2;
        let e = |why: &str| format!("line {}: {}", n, why);
        let (key, rest) = line.split_once(' ').ok_or_else(|| e("no value"))?;
        let t: Vec<&str> = rest.split(' ').collect();
        let index = |k: usize| -> Result<usize, String> {
            t.first().and_then(|x| x.parse::<usize>().ok()).filter(|&i| i < k).ok_or_else(|| e("no valid index"))
        };
        let id = match key {
            "adc-logical" | "adc-written" => format!("{} {}", key, index(UNITS)?),
            "afe" | "input-cal" => format!("{} {}", key, index(4)?),
            _ => key.to_string(),
        };
        if seen.contains(&id) {
            return Err(e("a key given twice"));
        }
        seen.push(id);
        let hex32 = |x: &str| hex(x, 8).map(|v| v as u32);
        let hex16 = |x: &str| hex(x, 4).map(|v| v as u16);
        let words32 = |k: usize| -> Result<Vec<u32>, String> {
            let v: Option<Vec<u32>> = t.iter().map(|x| hex32(x)).collect();
            v.filter(|v| v.len() == k).ok_or_else(|| e(&format!("not {} words of 8 hexadecimal digits", k)))
        };
        let words16 = |k: usize| -> Result<Vec<u16>, String> {
            let v: Option<Vec<u16>> = t.iter().skip(1).map(|x| hex16(x)).collect();
            v.filter(|v| v.len() == k).ok_or_else(|| e(&format!("not {} words of 4 hexadecimal digits", k)))
        };
        let one = || -> Result<&str, String> {
            (t.len() == 1 && !t[0].is_empty()).then_some(t[0]).ok_or_else(|| e("not one value"))
        };
        match key {
            "boot" => {
                let b = one()?;
                if b.len() != 36 || !b.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
                    return Err(e("not a boot ID"));
                }
                st.boot = b.into();
            }
            "serial" => st.serial = hex(one()?, 16).ok_or_else(|| e("not 16 hexadecimal digits"))?,
            "hw-code" => st.hw_code = one()?.parse().map_err(|_| e("not a number"))?,
            "fpga-version" => st.fpga_version = hex32(one()?).ok_or_else(|| e("not 8 hexadecimal digits"))?,
            "model" => st.model = one()?.into(),
            "selector" => st.selector = one()?.parse().map_err(|_| e("not a number"))?,
            "cal" => {
                if t.iter().any(|p| !p.starts_with('/')) {
                    return Err(e("not absolute paths"));
                }
                st.cal = t.iter().map(|p| p.to_string()).collect();
            }
            "settings" => st.settings = settings_of(&t).map_err(e)?,
            "horizontal" => st.horizontal = horizontal_of(&t).map_err(e)?,
            "gain" => {
                let g = hex(one()?, 16).map(f64::from_bits);
                st.gain = g.filter(|g| g.is_finite() && *g > 0.0).ok_or_else(|| e("not a finite positive gain"))?;
            }
            "offset-dac" => st.dac = offset_dac_of(&t).map_err(e)?,
            "input-cal" => {
                let i = index(4)?;
                let [_, gain, rest @ ..] = &t[..] else {
                    return Err(e("missing gain and offset DAC"));
                };
                let gain = hex(gain, 16)
                    .map(f64::from_bits)
                    .filter(|x| x.is_finite() && *x > 0.0)
                    .ok_or_else(|| e("not a finite positive gain"))?;
                st.extra_cal[i] = Some((gain, offset_dac_of(rest).map_err(e)?));
            }
            "fpga" => {
                let w: [u32; 7] = words32(7)?.try_into().map_err(|_| e("not 7 words"))?;
                let [s1000, s1010, select, align, s105c, adjust, s4004] = w;
                st.scope.fpga = Fpga { s1000, s1010, select, align, s105c, adjust, s4004 };
            }
            "scope" => {
                let w: [u32; 21] = words32(21)?.try_into().map_err(|_| e("not 21 words"))?;
                st.scope = scope_of(st.scope.fpga, w).map_err(|why| e(&why))?;
            }
            "adc-logical" => {
                let u = index(UNITS)?;
                st.adc.logical[u] = words16(0x80)?.try_into().map_err(|_| e("not 128 words"))?;
            }
            "adc-written" => {
                let u = index(UNITS)?;
                let v: Option<Vec<Option<u16>>> =
                    t.iter().skip(1).map(|x| if *x == "-" { Some(None) } else { hex16(x).map(Some) }).collect();
                st.adc.written[u] = v
                    .filter(|v| v.len() == 0x80)
                    .and_then(|v| v.try_into().ok())
                    .ok_or_else(|| e("not 128 words of 4 hexadecimal digits or -"))?;
            }
            "afe" => {
                let c = index(4)?;
                st.afe[c] = words16(26)?.try_into().map_err(|_| e("not 26 words"))?;
            }
            "gear" => {
                let v: Option<Vec<Option<Gear>>> = t
                    .iter()
                    .map(|x| if *x == "-" { Some(None) } else { Gear::try_from(x.parse::<u8>().ok()?).ok().map(Some) })
                    .collect();
                st.gear = v
                    .filter(|v| v.len() == 4)
                    .and_then(|v| v.try_into().ok())
                    .ok_or_else(|| e("not four valid gear codes or -"))?;
            }
            "taken" => st.taken = Some(one()?.parse().map_err(|_| e("not a process ID"))?),
            _ => return Err(e("an unknown key")),
        }
    }
    check_keys(&seen)?;
    prepare_shape(&mut st)?;
    consistent(&st)?;
    Ok(st)
}

fn prepare_shape(st: &mut State) -> Result<(), String> {
    let master = st.scope.channel();
    let mask =
        st.extra_cal.iter().enumerate().fold(master.mask(), |m, (i, c)| m | if c.is_some() { 1 << i } else { 0 });
    st.scope.shape = AcquisitionShape::from_mask(mask, master)?;
    Ok(())
}

fn check_keys(seen: &[String]) -> Result<(), String> {
    let at = |k: &str| seen.iter().position(|s| s == k);
    let need = [
        "boot",
        "serial",
        "hw-code",
        "fpga-version",
        "model",
        "selector",
        "cal",
        "settings",
        "horizontal",
        "gain",
        "offset-dac",
        "fpga",
        "scope",
        "gear",
    ];
    let mut missing: Vec<String> = need.iter().filter(|k| at(k).is_none()).map(|k| k.to_string()).collect();
    for u in 0..UNITS {
        for k in ["adc-logical", "adc-written"] {
            if at(&format!("{} {}", k, u)).is_none() {
                missing.push(format!("{} {}", k, u));
            }
        }
    }
    missing.extend((0..4).filter(|c| at(&format!("afe {}", c)).is_none()).map(|c| format!("afe {}", c)));
    if !missing.is_empty() {
        return Err(format!("missing: {}", missing.join(", ")));
    }
    Ok(())
}

/// The parsed state's parts agree: the model is a known profile (`identity`) and the selector its full-bandwidth one,
/// the inputs of the shape are the model's; the offset DAC's record is of the setting's scale, the setting is within
/// its limits, the horizontal setting one that `view` covers at position 0 (the start's, which the RESULT line does not
/// name), the scope's shadows those of a stopped rising edge on the selected channel (`Scope::check_handover`), the
/// channel's gear code is its input gain's, and the offset DAC's inputs give the code the start wrote to the channel at
/// its offset.
fn consistent(st: &State) -> Result<(), String> {
    let profile = super::identity::profile(&st.model)
        .filter(|p| p.name == st.model && p.standing == super::identity::Standing::Known)
        .ok_or("the model is not one the own start takes")?;
    if st.selector != profile.selector() {
        return Err("the selector is not the model's full-bandwidth selector".into());
    }
    super::start_inputs::fitted(st.scope.shape, profile.channels)?;
    if !covered(st.scope.shape, &st.horizontal) {
        return Err("the horizontal setting is not one covered".into());
    }
    if st.horizontal.delay_fs != 0 {
        return Err("the horizontal position is not the start's 0".into());
    }
    st.scope.check_handover()?;
    check_dac(st, st.scope.channel(), st.dac)?;
    check_group_cal(st)?;
    Ok(())
}

fn check_group_cal(st: &State) -> Result<(), String> {
    let shape = st.scope.shape;
    let master = shape.trigger();
    for i in 0..4 {
        let ch = SingleChannel::from_index(i)?;
        let active = shape.wire_lane(ch).is_some();
        if st.gear[i].is_some() != active {
            return Err("the gear states do not match the capture mask".into());
        }
        let needs_cal = active && ch != master;
        if st.extra_cal[i].is_some() != needs_cal {
            return Err("the input calibration does not match the capture mask".into());
        }
        if let Some((_, dac)) = st.extra_cal[i] {
            check_dac(st, ch, dac)?;
        }
    }
    Ok(())
}

fn check_dac(st: &State, channel: SingleChannel, dac: OffsetDac) -> Result<(), String> {
    if dac.key != st.settings.vertical.scale_nv {
        return Err("the offset DAC's record is not of the setting's scale".into());
    }
    check_settings(&st.settings, dac.limit_nv()).map_err(|_| "the setting is outside its limits".to_string())?;
    let ch = channel.index();
    if st.gear[ch] != Some(super::first_frame::GEAR_HIZ[dac.input + 1]) {
        return Err(format!("CH{}'s gear code is not the one of the offset DAC record's input gain", ch + 1));
    }
    let dac_word = AFE_REGS.iter().position(|&r| r == OFFSET_DAC).map(|i| st.afe[ch][i]);
    if dac_word != Some(dac.code(st.settings.offset_nv)) {
        return Err(format!(
            "the offset DAC's inputs do not give CH{}'s offset DAC word at the setting's offset",
            ch + 1
        ));
    }
    Ok(())
}

/// The `settings` line's values: the offset and the level in whole nanovolts, the sweep, the scale (a key of the grid,
/// whole nV/div), coupling and bandwidth; the limits are checked with the offset DAC's (`parse`).
fn settings_of(t: &[&str]) -> Result<Settings, &'static str> {
    let [o, l, w, sc, c, b] = t[..] else { return Err("not offset, level, sweep, scale, coupling and bandwidth") };
    let sweep = match w {
        "auto" => Sweep::Auto,
        "normal" => Sweep::Normal,
        _ => return Err("the sweep is not auto or normal"),
    };
    let coupling = match c {
        "dc" => Coupling::Dc,
        "ac" => Coupling::Ac,
        "gnd" => Coupling::Gnd,
        _ => return Err("the coupling is not dc, ac or gnd"),
    };
    let band = match b {
        "full" => Band::Full,
        "20mhz" => Band::Limit20,
        _ => return Err("the bandwidth is not full or 20mhz"),
    };
    let nv = |x: &str| x.parse::<i64>().map_err(|_| "not whole nanovolts");
    let scale_nv = nv(sc)?;
    if !super::first_frame::on_grid(scale_nv) {
        return Err("the scale is not on the 1 MOhm grid");
    }
    Ok(Settings { offset_nv: nv(o)?, level_nv: nv(l)?, sweep, vertical: Vertical { scale_nv, coupling, band } })
}

/// The `horizontal` line's values: the time base (whole fs/div), the depth (points) and the position (whole fs);
/// whether they are covered is checked with the rest (`parse`).
fn horizontal_of(t: &[&str]) -> Result<Horizontal, &'static str> {
    let [s, d, p] = t[..] else { return Err("not time base, depth and position") };
    Ok(Horizontal {
        timebase_fs: s.parse().map_err(|_| "not a whole time base")?,
        depth: d.parse().map_err(|_| "not a whole depth")?,
        delay_fs: p.parse().map_err(|_| "not a whole position")?,
    })
}

/// The `offset-dac` line's values: the record's key, its zero code, the volts per count (the bits of a binary64) and
/// the input-gain selector, as a setting's calibration must give them (`OffsetDac::check`: the key a scale of the grid,
/// the zero a DAC code, the codes of the offset limits inside the DAC's range).
fn offset_dac_of(t: &[&str]) -> Result<OffsetDac, &'static str> {
    let [k, z, l, i] = t[..] else { return Err("not key, zero, coefficient and input gain") };
    let key = k.parse::<i64>().map_err(|_| "not a whole key")?;
    let zero = z.parse::<i32>().map_err(|_| "not a whole zero code")?;
    let lsb = hex(l, 16).map(f64::from_bits).ok_or("not a coefficient of 16 hexadecimal digits")?;
    let input = i.parse::<usize>().map_err(|_| "not an input gain")?;
    let d = OffsetDac { key, zero, lsb, input };
    d.check().map_err(|_| "not a setting's offset DAC inputs")?;
    Ok(d)
}

/// Writes the state to `path` whole: a new file beside it (0600), then a rename over `path`; its folder made first
/// (`lock::run_dir`, 0700).
pub fn write(path: &Path, s: &State) -> Result<(), String> {
    write_text(path, &text(s))
}

fn write_text(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().ok_or("the state's path has no folder")?;
    super::lock::run_dir(dir)?;
    let tmp = path.with_extension("new");
    let _ = std::fs::remove_file(&tmp);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {}", path.display(), e))
}

/// The first line of a hand-over its taker released in order (`release`).
pub const RELEASED: &str = "oos-mho-start-released 2";

/// The variable in which rcS's supervisor (`oos-ui-loop`) gives oos-ui the generation of its launch: a whole number,
/// unique in the boot, under which the supervisor publishes the launch and, after its wait, the exit status.
pub const GENERATION_ENV: &str = "OOS_UI_GENERATION";

/// The generation of this launch from `GENERATION_ENV`'s value: `none` for an oos-ui the supervisor did not start (or
/// anything but a whole number), which no caller takes for a confirmed release.
pub fn generation(value: Option<&str>) -> String {
    value.filter(|v| !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit())).unwrap_or("none").into()
}

/// Replaces the state at `path` with the record that the process `pid` of the supervisor's launch `generation`
/// released the board in order in the boot `boot`, its supplies left on: no oos-ui takes it again (`take` refuses
/// it), and one started again with the same arguments finds it (`released`) and leaves the board alone. A caller
/// (`oos-mho-live`) confirms the release with the supervisor's exit status of that generation. A new start or the
/// power-off removes it (`remove`).
pub fn release(path: &Path, boot: &str, pid: u32, generation: &str) -> Result<(), String> {
    write_text(path, &format!("{RELEASED}\nboot {boot}\npid {pid}\ngeneration {generation}\n"))
}

/// Whether `path` holds the record of an orderly release (`release`) in the boot `boot`. Not there, another file, a
/// malformed record or one of another boot: false, and `take` decides as before.
pub fn released(path: &Path, boot: &str) -> Result<bool, String> {
    let t = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{}: {}", path.display(), e)),
    };
    let mut lines = t.lines();
    let pid = |l: Option<&str>| l.and_then(|l| l.strip_prefix("pid ")).is_some_and(|p| p.parse::<u32>().is_ok());
    let gen = |l: Option<&str>| l.and_then(|l| l.strip_prefix("generation ")).is_some_and(|g| generation(Some(g)) == g);
    Ok(lines.next() == Some(RELEASED)
        && lines.next().and_then(|l| l.strip_prefix("boot ")) == Some(boot)
        && pid(lines.next())
        && gen(lines.next())
        && lines.next().is_none())
}

/// Deletes the state at `path`; one that is not there is no error.
pub fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {}", path.display(), e)),
        _ => Ok(()),
    }
}

/// Whether the state `s` may be taken in the boot `boot` after the start whose RESULT text (`acq::START_RESULT`) is
/// `result`: the same boot, the serial, the scale, the time base, the depth and the rate (of the state's view with the
/// cells its start took, `Scope::start_cells`) of the last RESULT line, not taken before.
pub fn check(s: &State, boot: &str, result: &str) -> Result<(), String> {
    if s.boot != boot {
        return Err("the hand-over is of another boot".into());
    }
    let last = result.lines().rev().find(|l| l.trim().starts_with("RESULT:"));
    let rate = s.scope.shape.view(&s.horizontal, Processing::Normal, s.scope.start_cells()).map_or(0, |v| v.rate);
    match last.and_then(serial_of) {
        Some(n)
            if n == s.serial
                && last.map(str::trim)
                    == Some(&result_line_for(n, s.settings.vertical.scale_nv, &s.horizontal, s.scope.shape, rate)) => {}
        Some(n) if n == s.serial => {
            return Err(
                "the last start's RESULT line names another scale, time base, depth or rate than the hand-over".into()
            )
        }
        Some(_) => return Err("the hand-over is not of the last start".into()),
        None => return Err("the last start handed nothing over (its RESULT line)".into()),
    }
    if let Some(p) = s.taken {
        return Err(format!(
            "the hand-over was taken by an oos-ui before (pid {}), whose writes moved the board on from it: \
             `oos-mho-live` again starts the board anew",
            p
        ));
    }
    Ok(())
}

/// Takes the state at `path` for the process `pid` in the boot `boot`, with the start's RESULT text `result`: read,
/// parsed and checked (`check`), then written back marked taken. Err names why it was refused.
pub fn take(path: &Path, boot: &str, result: &str, pid: u32) -> Result<State, String> {
    let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut s = parse(&t).map_err(|e| format!("{}: {}", path.display(), e))?;
    check(&s, boot, result)?;
    s.taken = Some(pid);
    write(path, &s)?;
    s.taken = None;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::super::first_frame::FIRST_HORIZONTAL;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const BOOT: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";

    fn state() -> State {
        let mut adc = Shadows { logical: [[0; 0x80]; UNITS], written: [[None; 0x80]; UNITS] };
        for u in 0..UNITS {
            for r in 0..0x80 {
                adc.logical[u][r] = (u as u16) << 12 | r as u16;
                adc.written[u][r] = (r % 3 != 0).then_some(0x8000 | r as u16);
            }
        }
        // a stopped rising edge on CH4 (`Scope::check_handover`), with bits beside its fields that it does not own
        let f = Fpga { s1000: 1, s1010: 2, select: 3, align: 4, s105c: 5, adjust: 6, s4004: 6 };
        let w: [u32; 21] = std::array::from_fn(|i| match i {
            0 => 0x1000_4000,
            6 => 0x18aa_4706,
            8 => 0x1000_0140,
            10 => 0x1004_800c,
            13 => 0x1000_0008,
            20 => 3,
            _ => 0x1000_0000 + i as u32,
        });
        State {
            boot: BOOT.into(),
            serial: 0x0123_4567_89ab_cdef,
            hw_code: 3,
            fpga_version: 0x2026_0110,
            model: "MHO984".into(),
            selector: 17,
            cal: vec!["/rigol/data/cal_vertical.hex".into(), "/rigol/data/cal_adc.hex".into()],
            settings: Settings {
                offset_nv: -150_000_000,
                level_nv: 0,
                sweep: Sweep::Normal,
                vertical: super::super::first_frame::FIRST,
            },
            horizontal: FIRST_HORIZONTAL,
            gain: 1.018_16,
            dac: OffsetDac { key: 50_000_000, zero: 32_768, lsb: -1.0 / 16_384.0, input: 0 },
            extra_cal: [None; 4],
            scope: scope_of(f, w).unwrap(),
            adc,
            // CH4's 0x28 (index 10): the code of -150 mV with a coefficient of -2^-14 V, 32768 - 2457.6 truncated
            afe: std::array::from_fn(|c| {
                std::array::from_fn(|i| if (c, i) == (3, 10) { 30_310 } else { (c * 100 + i) as u16 })
            }),
            gear: [None, None, None, Some(Gear::Released)],
            taken: None,
        }
    }

    #[test]
    fn channel_selection_is_bound_to_the_result_and_its_own_dac() {
        use super::super::first_frame::trig;
        for ch in 0..4 {
            let mut s = state();
            s.scope.shape = AcquisitionShape::Single(SingleChannel::from_index(ch).unwrap());
            s.scope.s4008 = s.scope.channel().mask();
            let a = 2 * ch as u32;
            s.scope.s201c = (s.scope.s201c & !trig::SOURCE) | trig::source(a, 0, a + 1, 1);
            s.scope.s208c = (s.scope.s208c & trig::IIR_KEEP) | trig::iir(0, ch as u32, 0x800);
            s.gear = std::array::from_fn(|i| (i == ch).then_some(Gear::Released));
            s.afe[ch][10] = s.dac.code(s.settings.offset_nv);
            let parsed = parse(&text(&s)).unwrap();
            assert_eq!(parsed, s);
            let result = channel_result_line(s.serial, s.settings.vertical.scale_nv, &s.horizontal, s.scope.channel());
            assert_eq!(serial_of(&result), Some(s.serial));
            check(&parsed, BOOT, &result).unwrap();
            let other = SingleChannel::from_index((ch + 1) % 4).unwrap();
            assert!(check(
                &parsed,
                BOOT,
                &channel_result_line(s.serial, s.settings.vertical.scale_nv, &s.horizontal, other)
            )
            .is_err());
            let mut wrong = s.clone();
            wrong.scope.s4008 = other.mask();
            assert!(parse(&text(&wrong)).unwrap_err().contains("capture mask"));
            wrong = s.clone();
            wrong.scope.s201c ^= 1;
            assert!(parse(&text(&wrong)).unwrap_err().contains("trigger route"));
            wrong = s.clone();
            wrong.scope.s208c = (wrong.scope.s208c & trig::IIR_KEEP) | trig::iir(0, other.index() as u32, 0x800);
            assert!(parse(&text(&wrong)).unwrap_err().contains("IIR word is not DC on the selected channel"));
            s.gear[ch] = None;
            assert!(parse(&text(&s)).is_err());
        }
    }

    // Break it catches: a hand-over taken from a board still running, or whose trigger is not the start's rising edge
    // (a falling or either-slope pattern, the peak output of a falling edge, an event selector left set, another mode,
    // the processing bypass, an IIR word of AC, of another channel or coefficient); a check of whole words that refuses
    // a state for a bit beside the fields the start owns.
    #[test]
    fn the_scope_is_a_stopped_rising_edge_field_by_field() {
        use super::super::first_frame::{spu, trig, SCU_RUN};
        let s = state();
        s.scope.check_handover().unwrap();
        let mut beside = s.clone();
        beside.scope.fpga.s4004 ^= !SCU_RUN;
        beside.scope.s4008 ^= !0xf;
        beside.scope.s201c ^= !(trig::SOURCE | trig::PATTERN | trig::EVENT);
        beside.scope.s2034 ^= !trig::EVENT;
        beside.scope.s1004 ^= !spu::TRIGGER_PEAK_RISING;
        beside.scope.s205c ^= !(trig::TRIGGER_MODE | trig::PROCESSING_BYPASS | trig::FORCE);
        beside.scope.s208c ^= trig::IIR_KEEP;
        assert_eq!(parse(&text(&beside)).unwrap(), beside, "only the owned fields are compared");
        type Break = fn(&mut Scope);
        let cases: [(Break, &str); 14] = [
            (|c| c.fpga.s4004 |= SCU_RUN, "run request is not clear"),
            (|c| c.s4008 |= 1, "capture mask"),
            (|c| c.s201c = (c.s201c & !trig::PATTERN) | trig::pattern(2, 0, 2, 0), "pattern is not the rising"),
            (|c| c.s201c ^= trig::pattern(0, 0, 0, 1), "pattern is not the rising"),
            (|c| c.s1004 &= !spu::TRIGGER_PEAK_RISING, "peak output is not the rising"),
            (|c| c.s201c |= 1 << 24, "engine A's event selector"),
            (|c| c.s201c |= 4 << 24, "engine A's event selector"),
            (|c| c.s2034 |= 2 << 24, "engine B's event selector"),
            (|c| c.s205c |= 1, "trigger mode is not the edge"),
            (|c| c.s205c |= trig::FORCE, "FORCE request is set"),
            (|c| c.s205c |= trig::PROCESSING_BYPASS, "processing bypass is set"),
            (|c| c.s208c |= 1, "IIR word is not DC"),
            (|c| c.s208c ^= 1 << 2, "IIR word is not DC on the selected channel"),
            (|c| c.s208c ^= 1 << 4, "IIR word is not DC"),
        ];
        for (break_it, why) in cases {
            let mut wrong = s.clone();
            break_it(&mut wrong.scope);
            assert!(wrong.scope.check_handover().unwrap_err().contains(why), "{}", why);
            let e = parse(&text(&wrong)).unwrap_err();
            assert!(e.contains(why), "{}: {}", why, e);
            assert!(!e.contains("0x"), "no word in the message: {}", e);
        }
    }

    #[test]
    fn three_inputs_bind_each_gear_and_dac_to_the_started_mask() {
        let mut s = state();
        s.scope.shape = AcquisitionShape::from_mask(0b1110, SingleChannel::Ch4).unwrap();
        s.scope.s4008 = 0b1110;
        s.scope.s201c = 0x00aa_4706;
        s.scope.s208c = 0x800c;
        let dac = s.dac;
        for c in 1..4 {
            s.gear[c] = Some(Gear::Released);
            let dac = OffsetDac { zero: dac.zero + 30 * c as i32, ..dac };
            if c == 3 {
                s.dac = dac;
            } else {
                s.extra_cal[c] = Some((1.0, dac));
            }
            s.afe[c][10] = dac.code(s.settings.offset_nv);
        }
        let result = state_line(&s);
        assert_eq!(parse(&text(&s)).unwrap(), s);
        assert_eq!(serial_of(&result), Some(s.serial));
        check(&s, BOOT, &result).unwrap();
        assert!(check(&s, BOOT, &result.replace("CH2+CH3+CH4", "CH1+CH2+CH4")).is_err());
        assert!(check(&s, BOOT, &result.replace("on CH4", "on CH2")).is_err());
        s.afe[2][10] ^= 1;
        assert!(parse(&text(&s)).unwrap_err().contains("CH3's offset DAC word"));
    }

    /// The RESULT line of the start that handed `s` over: its view's rate with the cells the start took.
    fn state_line(s: &State) -> String {
        let rate = s.scope.shape.view(&s.horizontal, Processing::Normal, s.scope.start_cells()).unwrap().rate;
        result_line_for(s.serial, s.settings.vertical.scale_nv, &s.horizontal, s.scope.shape, rate)
    }

    #[test]
    fn pair_handover_binds_both_inputs_and_the_requested_route() {
        let mut s = state();
        s.scope.shape = AcquisitionShape::from_mask(9, SingleChannel::Ch1).unwrap();
        s.scope.s4008 = 9;
        s.scope.s201c = 0x00aa_4100;
        s.scope.s208c = 0x8000;
        let dac4 = s.dac;
        s.dac.zero += 100;
        s.extra_cal[3] = Some((1.2, dac4));
        s.afe[0][10] = s.dac.code(s.settings.offset_nv);
        s.gear[0] = Some(Gear::Released);
        let line = state_line(&s);
        assert_eq!(parse(&text(&s)).unwrap(), s);
        check(&s, BOOT, &line).unwrap();
        // the rate its start took: a line of another rate is not of this hand-over, one no view has is no line
        let fast = line.replace(", 5 MSa/s,", ", 500 MSa/s,");
        assert!(check(&s, BOOT, &fast).is_err() && serial_of(&fast).is_none());
        assert!(serial_of(&line.replace(", 5 MSa/s,", ",")).is_none(), "a line without its rate");
        assert!(check(&s, BOOT, &line.replace("CH1+CH4", "CH1").replace("points/channel", "points")).is_err());
        let mut bad = s.clone();
        bad.afe[3][10] ^= 1;
        assert!(parse(&text(&bad)).unwrap_err().contains("CH4's offset DAC word"));
        let mut bad = s.clone();
        bad.gear[1] = Some(Gear::Released);
        assert!(parse(&text(&bad)).unwrap_err().contains("gear states"));
        let mut bad = s.clone();
        bad.scope.fpga.adjust |= 1;
        assert!(parse(&text(&bad)).unwrap_err().contains("correction bypass"));
        s.extra_cal[3] = None;
        assert!(parse(&text(&s)).unwrap_err().contains("capture mask"));
    }

    // Break it catches: a field lost or swapped on the way through the file (a scope word, an ADC word not written,
    // the gain's bits, the sweep), a serial line another start's RESULT names.
    #[test]
    fn the_state_comes_back_as_it_was_written() {
        let s = state();
        let t = text(&s);
        assert_eq!(parse(&t).unwrap(), s);
        let mut a = s.clone();
        a.settings.sweep = Sweep::Auto;
        a.taken = Some(77);
        assert_eq!(parse(&text(&a)).unwrap(), a);
        a.settings.vertical = Vertical { scale_nv: 100_000_000, coupling: Coupling::Gnd, band: Band::Limit20 };
        a.dac = OffsetDac { key: 100_000_000, zero: 32_768, lsb: -1.0 / 1024.0, input: 1 };
        a.afe[3][10] = a.dac.code(a.settings.offset_nv);
        a.gear[3] = Some(Gear::C);
        assert_eq!(parse(&text(&a)).unwrap(), a, "another scale, coupling and bandwidth");
        assert!(text(&a).contains("settings -150000000 0 auto 100000000 gnd 20mhz\nhorizontal 200000000000 10000 0\n"));
        a.horizontal = Horizontal { timebase_fs: 2_000_000_000, depth: 1_000, delay_fs: 0 };
        assert_eq!(parse(&text(&a)).unwrap(), a, "another time base and depth");
        assert!(text(&a).contains(" 1\nfpga "), "the input gain last on the offset-dac line");
        assert_eq!(serial_of(&result_line(s.serial, 50_000_000, &FIRST_HORIZONTAL)), Some(s.serial));
        assert_eq!(serial_of(&result_line(s.serial, 1_020_000, &FIRST_HORIZONTAL)), Some(s.serial), "a fine scale");
        assert!(result_line(1, 10_000_000_000, &FIRST_HORIZONTAL).contains("DC, 10000 mV/div, 200 us/div"));
        assert_eq!(serial_of(&result_line(s.serial, 50_000_001, &FIRST_HORIZONTAL)), None, "off the grid");
        assert_eq!(serial_of("RESULT: acquiring CH4 (own start 12)"), None);
        assert_eq!(serial_of("RESULT: acquiring CH4 (own start 0123456789abcdef)"), None, "not the whole line");
        assert_eq!(
            serial_of(&result_line(5, 50_000_000, &FIRST_HORIZONTAL).replace("0000000000000005", "+000000000000005")),
            None
        );
        assert_eq!(serial_of("RESULT: IT MEASURES: the probe compensation signal on CH4"), None);
        assert!(result_line(1, 50_000_000, &FIRST_HORIZONTAL).contains("own start 0000000000000001"));
        // other time bases and depths of the grid, by their screen's names
        let fast = Horizontal { timebase_fs: 200_000_000, depth: 1_000, delay_fs: 0 };
        assert!(result_line(1, 50_000_000, &fast).contains("50 mV/div, 200 ns/div, 1k points, 500 MSa/s, edge"));
        assert_eq!(serial_of(&result_line(7, 50_000_000, &fast)), Some(7));
        let deep = Horizontal { timebase_fs: 20_000_000_000_000, depth: 1_000_000, delay_fs: 0 };
        assert!(result_line(1, 50_000_000, &deep).contains("20 ms/div, 1M points"));
        assert_eq!(serial_of(&result_line(7, 50_000_000, &deep)), Some(7));
        let high = Horizontal { timebase_fs: 1_000_000_000, depth: 10_000, delay_fs: 0 };
        assert_eq!(serial_of(&result_line(7, 50_000_000, &high)), Some(7));
        // the 1 GSa/s setting names the rate its start took: the cell's, or 500 MSa/s with the Stray file refused
        let one = AcquisitionShape::Single(SingleChannel::Ch4);
        let cell = result_line_for(7, 50_000_000, &high, one, super::super::first_frame::SINGLE_HIGH_RATE);
        assert!(cell.contains("10k points, 1 GSa/s, edge") && serial_of(&cell) == Some(7), "{cell}");
        assert!(result_line(7, 50_000_000, &high).contains("10k points, 500 MSa/s, edge"));
        let kept = Horizontal { timebase_fs: 500_000_000, ..high };
        assert_eq!(serial_of(&result_line(7, 50_000_000, &kept)), Some(7), "2 GSa/s: covered at 500 MSa/s");
        let refused = Horizontal { timebase_fs: 50_000_000, depth: 1000, delay_fs: 0 };
        assert_eq!(serial_of(&result_line(7, 50_000_000, &refused)), None, "a capture's frames beyond one read");
        assert_eq!(serial_of(&result_line(7, 50_000_000, &fast).replace("1k points", "1000 points")), None);
        assert_eq!(serial_of(&result_line(7, 50_000_000, &fast).replace("200 ns/div", "0.2 us/div")), None);
    }

    // Break it catches: a malformed file taken (each form below), a word of the file in a message.
    #[test]
    fn every_malformed_state_is_refused() {
        let good = text(&state());
        let lines: Vec<&str> = good.lines().collect();
        let without = |k: &str| lines.iter().filter(|l| !l.starts_with(k)).copied().collect::<Vec<_>>().join("\n");
        let replace = |k: &str, by: &str| {
            lines.iter().map(|l| if l.starts_with(k) { by } else { l }).collect::<Vec<_>>().join("\n")
        };
        let cases: Vec<(String, &str)> = vec![
            (good.replacen(FORMAT, "oos-mho-start-state 1", 1), "first line"),
            (String::new(), "first line"),
            (without("boot "), "missing: boot"),
            (without("adc-written 1"), "missing: adc-written 1"),
            (without("afe 3"), "missing: afe 3"),
            (without("gear"), "missing: gear"),
            (good.clone() + "boot " + BOOT + "\n", "twice"),
            (good.clone() + "extra 1\n", "unknown key"),
            (replace("serial", "serial 123"), "16 hexadecimal"),
            (replace("serial", "serial +123456789abcdef"), "16 hexadecimal"),
            (replace("fpga ", "fpga +0000001 00000002 00000003 00000004 00000005 00000006 00000007"), "7 words"),
            (replace("boot", "boot ../../etc/passwd"), "not a boot ID"),
            (replace("settings", "settings 0 0 single 50000000 dc full"), "auto or normal"),
            (replace("settings", "settings 0.5 0 auto 50000000 dc full"), "nanovolts"),
            (replace("settings", "settings 0 0 auto"), "scale, coupling and bandwidth"),
            (replace("settings", "settings -150000000 0 normal 50000001 dc full"), "not on the 1 MOhm grid"),
            (replace("settings", "settings -150000000 0 normal 50000000 dcc full"), "dc, ac or gnd"),
            (replace("settings", "settings -150000000 0 normal 50000000 dc 20"), "full or 20mhz"),
            (replace("settings", "settings -1000000001 0 auto 50000000 dc full"), "outside its limits"),
            (replace("settings", "settings -150000000 375000001 auto 50000000 dc full"), "outside its limits"),
            (replace("settings", "settings -150000000 0 normal 100000000 dc full"), "not of the setting's scale"),
            (without("horizontal"), "missing: horizontal"),
            (replace("horizontal", "horizontal 200000000000 10000"), "time base, depth and position"),
            (replace("horizontal", "horizontal 2e11 10000 0"), "whole time base"),
            (replace("horizontal", "horizontal 200000000000 10k 0"), "whole depth"),
            (replace("horizontal", "horizontal 200000000000 10000 x"), "whole position"),
            (replace("horizontal", "horizontal 50000000 1000 0"), "horizontal setting is not one covered"),
            (replace("horizontal", "horizontal 200000000000 5000000 0"), "horizontal setting is not one covered"),
            (replace("horizontal", "horizontal 200000000000 10000 1000000000000000"), "not one covered"),
            (replace("horizontal", "horizontal 200000000000 10000 -400000000000"), "position is not the start's 0"),
            (without("offset-dac"), "missing: offset-dac"),
            (replace("offset-dac", "offset-dac 50000000 32768 bf10000000000000"), "key, zero, coefficient and input"),
            (replace("offset-dac", "offset-dac 5e7 32768 bf10000000000000 0"), "whole key"),
            (replace("offset-dac", "offset-dac 50000000 0.5 bf10000000000000 0"), "zero code"),
            (replace("offset-dac", "offset-dac 50000000 32768 bf1 0"), "16 hexadecimal"),
            (replace("offset-dac", "offset-dac 50000000 32768 bf10000000000000 x"), "not an input gain"),
            (replace("offset-dac", "offset-dac 50000001 32768 bf10000000000000 0"), "a setting's offset DAC"),
            (replace("offset-dac", "offset-dac 50000000 32768 bf10000000000000 4"), "a setting's offset DAC"),
            (replace("offset-dac", "offset-dac 50000000 32768 bf10000000000000 1"), "gear code is not"),
            (replace("gear", "gear - - - 4"), "gear code is not"),
            (replace("gear", "gear - - - -"), "gear code is not"),
            (replace("offset-dac", "offset-dac 50000000 70000 bf10000000000000 0"), "a setting's offset DAC"),
            (replace("offset-dac", "offset-dac 50000000 32768 0000000000000000 0"), "a setting's offset DAC"),
            (replace("offset-dac", "offset-dac 50000000 32768 7ff8000000000000 0"), "a setting's offset DAC"),
            (replace("offset-dac", "offset-dac 50000000 32768 bed0000000000000 0"), "a setting's offset DAC"),
            (replace("offset-dac", "offset-dac 50000000 32769 bf10000000000000 0"), "CH4's offset DAC word"),
            (replace("gain", "gain 7ff0000000000000"), "finite positive"),
            (replace("gain", "gain 0000000000000000"), "finite positive"),
            (replace("fpga ", "fpga 1 2 3"), "7 words"),
            (without("fpga-version"), "missing: fpga-version"),
            (replace("fpga-version", "fpga-version 2026011"), "8 hexadecimal"),
            (replace("fpga-version", "fpga-version 0x202601"), "8 hexadecimal"),
            (replace("scope", "scope 00000000"), "21 words"),
            (replace("adc-logical 0", "adc-logical 0 0000"), "128 words"),
            (replace("adc-logical 0", "adc-logical 2 0000"), "valid index"),
            (replace("afe 0", "afe 0 zzzz"), "26 words"),
            (replace("gear", "gear 0 0 0 9"), "gear codes"),
            (replace("cal", "cal data/cal_adc.hex"), "absolute"),
            (good.clone() + "taken x\n", "process ID"),
            (good.replace("hw-code 3", "hw-code"), "no value"),
            (replace("model", "model MHO982"), "not one the own start takes"),
            (replace("model", "model MHO900"), "not one the own start takes"),
            (replace("model", "model mho984"), "not one the own start takes"),
            (replace("selector", "selector 14"), "not the model's full-bandwidth selector"),
            (replace("model", "model MHO954"), "not the model's full-bandwidth selector"),
        ];
        for (t, why) in cases {
            let e = parse(&t).unwrap_err();
            assert!(e.contains(why), "{}: {}", why, e);
            assert!(!e.contains("cal_adc") && !e.contains("0123456789abcdef"), "{}", e);
        }
    }

    // Break it catches: a state of another boot or start taken, one taken twice, a taken state not marked in the file,
    // a file others can read, a removal that fails on a missing file.
    #[test]
    fn a_state_is_taken_once_in_its_boot_after_its_start() {
        let d = std::env::temp_dir().join(format!("oos-mho-handover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let path = d.join("run/start.state");
        let s = state();
        write(&path, &s).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        let result = format!("RESULT: refused before\n{}\n", result_line(s.serial, 50_000_000, &FIRST_HORIZONTAL));
        let other = "1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
        assert!(take(&path, other, &result, 9).unwrap_err().contains("another boot"));
        assert!(take(&path, BOOT, &result_line(5, 50_000_000, &FIRST_HORIZONTAL), 9)
            .unwrap_err()
            .contains("not of the last start"));
        let other_scale = format!("{}\n", result_line(s.serial, 100_000_000, &FIRST_HORIZONTAL));
        assert!(take(&path, BOOT, &other_scale, 9).unwrap_err().contains("names another scale"));
        let deep = Horizontal { depth: 100_000, ..FIRST_HORIZONTAL };
        let other_depth = format!("{}\n", result_line(s.serial, 50_000_000, &deep));
        assert!(take(&path, BOOT, &other_depth, 9).unwrap_err().contains("time base, depth or rate"));
        let failed =
            format!("{}\nRESULT: the clock meter: no count\n", result_line(s.serial, 50_000_000, &FIRST_HORIZONTAL));
        assert!(take(&path, BOOT, &failed, 9).unwrap_err().contains("handed nothing over"));
        assert_eq!(take(&path, BOOT, &result, 9).unwrap(), s);
        assert_eq!(parse(&std::fs::read_to_string(&path).unwrap()).unwrap().taken, Some(9));
        assert!(take(&path, BOOT, &result, 10).unwrap_err().contains("taken by an oos-ui before (pid 9)"));
        remove(&path).unwrap();
        remove(&path).unwrap();
        assert!(take(&path, BOOT, &result, 9).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Break it catches: a released hand-over taken again, a release of another boot or a malformed record (or the
    // state itself, or none) taken for one, a release record others can read, one a removal leaves behind.
    #[test]
    fn a_release_record_is_found_in_its_boot_and_never_taken() {
        let d = std::env::temp_dir().join(format!("oos-mho-handover-release-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let path = d.join("run/start.state");
        let s = state();
        assert!(!released(&path, BOOT).unwrap(), "none");
        write(&path, &s).unwrap();
        assert!(!released(&path, BOOT).unwrap(), "the state");
        let result = format!("{}\n", result_line(s.serial, 50_000_000, &FIRST_HORIZONTAL));
        take(&path, BOOT, &result, 9).unwrap();
        release(&path, BOOT, 9, "3").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(released(&path, BOOT).unwrap());
        assert!(!released(&path, "1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0").unwrap(), "another boot");
        assert!(take(&path, BOOT, &result, 10).is_err(), "never taken again");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{RELEASED}\nboot {BOOT}\npid 9\ngeneration 3\n"));
        release(&path, BOOT, 9, "none").unwrap();
        assert!(released(&path, BOOT).unwrap(), "an oos-ui the supervisor did not start releases too");
        assert_eq!(
            [generation(Some("12")), generation(None), generation(Some("")), generation(Some("1 2"))],
            ["12", "none", "none", "none"]
        );
        assert_eq!(generation(Some(&"9".repeat(21))), "none");
        for bad in [
            "oos-mho-start-released 2\nboot x\npid 9\n",
            "oos-mho-start-released 1\nboot x\npid 9\ngeneration 3\n",
            "oos-mho-start-released 2\nboot x\npid 9\ngeneration 3x\n",
            "oos-mho-start-released 2\nboot x\npid 9\ngeneration 3\nmore\n",
        ] {
            std::fs::write(&path, bad.replace('x', BOOT)).unwrap();
            assert!(!released(&path, BOOT).unwrap(), "{bad}");
        }
        release(&path, BOOT, 9, "3").unwrap();
        remove(&path).unwrap();
        assert!(!released(&path, BOOT).unwrap(), "a new start removes it");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
