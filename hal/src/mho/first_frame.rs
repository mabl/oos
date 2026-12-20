// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The first acquisition (protocols/mho-acquisition.md, section 1.4): after the ADC start
//! (`adc_start`), the selected input at 1 MOhm, DC, 50 mV/div, full bandwidth, 200 µs/div, 10,000 points,
//! Normal acquisition, with an edge on that input; one Single, then continuous Run. Every word comes from its formula
//! and the unit's calibration (the formulas for this setting), in
//! startup order: the start's tail (the AFE offsets, the bit range, the
//! processing enables), the selected front end (`afe_input`), the edge trigger (`trigger`), the scope configuration
//! (ADC channel mode 3, acquisition, horizontal, waveform gain, mask unit, system), then the capture cycle and one read
//! of the card-to-host stream.
//!
//! **Every word with its meaning.** A named field is written with its name's value; the formula's inputs are the
//! setting and the unit's files. The registers and fields are named constants: the trigger's in `trig`, the sample
//! processing's in `spu`, the SCU's beside the sequence. Where a field's meaning is not known the word carries the
//! value specified here (`AVERAGE_COMPANION`, `EARLY_HIGH`, `DELAY_OPTION`, `COMPRESSION_FIXED`,
//! `MASK_COMPRESSION_FIXED`; gap G-ACQ-9). Only bits whose value differs between initialization writes have no fixed
//! value (0x10d0, 0x10dc, the Sinc controls, 0x610c bits 29:28): no bit of them is set in every initialization write,
//! so they are 0 (G-ACQ-4); read residue is never written back (0x226c bit 1, 0x4080's read bits). K = 0 in the
//! processing window, as set at startup (where its value comes from is not established); the inactive zoom
//! view a copy of the main view, a stored average count of 2 and channel and probe delays of 0 (defaults). Writes this
//! setting does not use are left out (G-ACQ-10): the logic analyzer, the mask reset and configuration, the generator,
//! Bode, the DVM, the Sinc preload, CH1 to CH3.
//!
//! **The state outlives one run.** `start` configures the first target, at the horizontal setting it is given, and arms
//! nothing; the shadows it leaves (`Scope`, every word the sequence owns) go on with captures, looks at the
//! readable-frame gate, reads, stops and sweep changes (`Scope::capture`, `gate`, `read`, `stop`, `sweep`), each the
//! same operation `run` makes, with another vertical setting (`Scope::change`): the offset, the trigger level, every
//! scale of the 1 MOhm grid (1 mV/div to 10 V/div at the input), DC, AC or GND coupling and the 20 MHz limit, each word
//! from the same formulas as the start's and the unit's calibration record of the setting (`Book::cal`), and with
//! another horizontal setting (`Scope::horizontal`): a time base, depth and position that `horizontal::view` covers
//! (with 10k points 2 µs/div to 20 ms/div, rates up to 500 MSa/s, and the trigger point inside the record),
//! written as the scope configuration of a start at it. `run` is `start` at the first target's 200 µs/div and 10k
//! points (with census 4), one Single, the Run and the stop.
//!
//! **Vertical settings** (`Vertical`) use the records of their own inputs. The record of a scale is the
//! first key of the grid at or above it in the bank of the bandwidth class (`calfiles::select`; the 20 MHz limit
//! selects bank 0); its fields select the front end's range (`afe_range`: input gain, VGA, ATT, SGA, SGAR, MUX, MUXR,
//! in register order), the gear code of its input gain (`GEAR_HIZ`), the zero corrections of its pairing
//! of input gain and VGA and the bandwidth corrections of its input gain (`cal_afe_zero.hex`, `cal_afe_bandwidth.hex`);
//! its gain the waveform gain (`wpu`) and the trigger level's codes; its zero code with the coefficient of its input
//! gain the offset DAC's code (`OffsetDac`), whose limit is the input limit of that input gain at that scale
//! (`offset_limit_nv`). The coupling is register 7's bit 15 (DC 1, AC 0); GND leaves the front end as it is and makes
//! the waveform gain 0 with the offset word at the ground code, as the waveform setting does (`wpu_of`).
//! The 20 MHz limit is the filter triplet of selector 2, the records of bank 0 and the lane filter flags of 0x1004; no
//! FIR is enabled at the rates of this module (the selection rule enables none below 1 GSa/s).
//!
//! **What OOS adds** (stop where carries on): the inputs are checked before the first write (the record's key
//! and selectors, the gain, the coefficient and the offset DAC's codes at the offset limits, the mode-3 fields, the
//! offset and level within the setting's limits); a trigger that does not come within the limit stops the step, and so
//! does a read that returns another size than the frames asked for. Right after the ADC channel-mode writes it reads
//! every ADC register but the OTP group twice (census 4, read only, `CENSUS`), so that the ADCs' state in this channel
//! mode can be compared with the expected values in the same mode; a read without its valid bit stops the step. Nothing
//! writes to clean up after a failure.
//!
//! **Verified on the unit** (an MHO984, hardware code 3, warm, without overrides), with 0x4020 written 0: the specified
//! word (`spu::SCU_MASK_OFF`) has not run.

use super::adc_start::{self as start, Fpga, Shadows, SingleMode};
pub use super::horizontal::*;
pub use super::range::*;
use super::{acq, afe_init};
use super::{adc_start::stray::SingleStray, calfiles::StrayTable};
use std::num::NonZeroU32;

mod capture_range;
pub use capture_range::CaptureRange;
mod conversion;
pub use conversion::{Conversion, Error as ConversionError, PlannedInput};
mod edge;
mod pulse;
pub use crate::mho::pulse_width::{Pulse, PulsePolarity, PulseWhen};
pub use edge::{level_code, level_words, ComparatorLevels, EdgeCoupling, EdgeFilter, LevelClip, LevelCode};
pub use pulse::Trigger;
use pulse::TriggerLoad;
pub(crate) mod fir;
mod gear;
pub use gear::Gear;
mod grouped;
mod mode;
mod pair;
mod retained;
pub use retained::{check_retained_page, check_retained_page_for};
mod horizontal_apply;
mod input;
mod session;
#[cfg(any(test, feature = "sim"))]
pub use session::transition::SimulatedIo;
#[cfg(any(test, feature = "sim"))]
pub use session::CarriedDifferences;
pub use session::{Armed, Configured, Session};
mod shape;
#[cfg(test)]
use shape::test_shape;
pub use shape::AnalogChannel as SingleChannel;
pub use shape::{AcquisitionShape, AnalogChannel, PairRoute};
mod timing;
mod words;
pub use grouped::{GroupWave, GroupWaves};
#[cfg(test)]
pub(crate) use pair::own_fine_codes;
#[cfg(test)]
use pair::start_pair;
pub use pair::Wave;
pub(crate) use pair::{fine_numerator, lane_residuals, nearest_away};
pub use shape::PairInputs;
pub use timing::{check_holdoff, HOLDOFF_LIVE_MAX_FS, HOLDOFF_STOCK_MAX_FS};
use words::{AcquisitionDelay, ProcessingPulse, ReadoutDelay, ScuControl};

/// The initial vertical scale in nanovolts per division at the input.
pub const SCALE_NV: i64 = 50_000_000;
pub const SELECTOR: u32 = 14;
/// The board's ADC-delay value and channel-delay point time of the series 900, fs (both the same value).
pub const BOARD_DELAY_FS: i64 = 250_000;
/// The FPGA clock cycle (4 ns), fs: the divisor of the trigger's and the SCU's timers.
pub const CLOCK_CYCLE_FS: i64 = 4_000_000;
/// The trigger level's limit around the screen's centre, tenths of a division: the MHO900 Programming Guide gives the
/// edge trigger's level range on an analog channel as (-4.5 x scale - offset) to (4.5 x scale - offset).
pub const LEVEL_LIMIT_TENTHS: i64 = 45;
/// The stored noise-rejection width with noise rejection off (the default's 0.3 divisions, as binary32).
pub const NOISE_OFF_DIV: f32 = 0.3;
/// The holdoff the CPU starts with (8 ns), its type (4, the only one the CPU writes) and the stored
/// average count (2) that the Average parameter takes even in Normal.
pub const HOLDOFF_FS: i64 = 8_000_000;
pub const HOLDOFF_TYPE: u32 = 4;
pub const AVERAGE_COUNT: u32 = 2;
/// The reset time the mask configuration requests with mask testing off (15 ms).
pub const MASK_OFF_RESET_FS: i64 = 15_000_000_000_000;
/// The pass number of the census right after the ADC channel-mode writes (census 3 follows the ADC start).
pub const CENSUS: u32 = 4;
/// The limit on one capture: the poll for readable frames gives up after it.
pub const TRIGGER_LIMIT_US: u64 = 2_000_000;
/// The wait between two polls (the Single loop's 10 ms).
pub const POLL_WAIT_US: u64 = 10_000;

/// The word written to 0x1148 after the stored average count: no field of it is known
/// (gap G-ACQ-9).
pub const AVERAGE_COMPANION: u32 = 0xc0;
/// The early-control word 0x131c's bits 31:16 beside the two early codes in bits 7:0:
/// meaning unknown (G-ACQ-9).
pub const EARLY_HIGH: u32 = 0x0578 << 16;
/// Bit 30 of the delay words 0x1120 to 0x112c, the delay option: 1 in the main view's coarse and fine delays, with the
/// bit enabled; what it selects is not known (G-ACQ-9).
pub const DELAY_OPTION: u32 = 1 << 30;
/// Bit 30 of the compression words 0x1170 and 0x1174: set in every write; meaning unknown
/// (G-ACQ-9).
pub const COMPRESSION_FIXED: u32 = 1 << 30;
/// Bit 30 of the mask unit's compression word 0x610c: set in every write; meaning unknown
/// (G-ACQ-9).
pub const MASK_COMPRESSION_FIXED: u32 = 1 << 30;

/// The sweep: AUTO (code 0) triggers by itself after its timeout; NORMAL (code 1) only on the edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sweep {
    Auto,
    Normal,
}

/// One input's offset and trigger level (both at the input, nV), sweep, and vertical setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub offset_nv: i64,
    pub level_nv: i64,
    pub sweep: Sweep,
    pub vertical: Vertical,
}

// ---- the delays of the setting (the bus timing formulas)

/// Coarse delay and residual relative to the selected single-channel trigger source.
pub fn single_residuals(channel: SingleChannel) -> ([i64; 4], [i64; 4]) {
    let a = BOARD_DELAY_FS;
    let j = channel.index();
    let start = [0, -2 * a, -a, -3 * a];
    let board: [i64; 4] = std::array::from_fn(|i| start[i] - start[j]);
    let g = 4 * BOARD_DELAY_FS;
    let coarse: [i64; 4] = std::array::from_fn(|i| board[i] / g * g);
    let r: [i64; 4] = std::array::from_fn(|i| board[i] - coarse[i]);
    (coarse, std::array::from_fn(|i| r[i] - r[j]))
}

/// The channel-delay code of lane mode 1: the coarse time over the point time, plus 480, low 16 bits.
pub fn channel_delay_code(coarse_fs: i64) -> u32 {
    ((coarse_fs / BOARD_DELAY_FS + 480) as u32) & 0xffff
}

/// The main fine-delay code (ordinary configuration: Normal, FIR off, Sinc 1, linear 1:1, fractional start 0):
/// `(7 * dt + post_fine + residual) / dt`.
pub fn fine_code(v: &View, residual: i64) -> u32 {
    let (numerator, period) = (fine_numerator(v.dt, v.post_fine, residual), v.dt);
    // At these rates the bandwidth-specific filter fraction is zero. HighRes
    // still subtracts half the main point period before assigning fine codes.
    let numerator = if matches!(v.processing, Processing::HighRes(_)) {
        ((numerator - period / 2) as f32) as i64
    } else {
        numerator
    };
    (numerator / period) as u32
}

fn single_stray<'a>(
    v: &View,
    channel: AnalogChannel,
    vertical: Vertical,
    table: Option<&'a StrayTable>,
) -> Result<Option<SingleStray<'a>>, String> {
    if v.rate != SINGLE_HIGH_RATE {
        return Ok(None);
    }
    if vertical.band != Band::Limit20 {
        return Err("1 GSa/s requires the analogue 20 MHz limit".into());
    }
    let table =
        table.filter(|table| table.input() == channel).ok_or("1 GSa/s requires this input's Stray calibration")?;
    let (coarse, _) = single_residuals(channel);
    Ok(Some(SingleStray::new(table, vertical.scale_nv, coarse[channel.index()] as u64)))
}

// ---- the unit's calibration (S1's reader)

// ---- vertical arithmetic (sample conversion)

/// 0x105c for code 1 or 2 in lane mode 1 (the sample packer: the byte 85 * code in all four bytes).
pub fn coarse_gain_word(code: u8) -> u32 {
    (85 * (code as u32 % 4)) * 0x0101_0101
}

/// The offset-DAC code, not inverted, position 0.
pub fn offset_dac(key: i64, scale: i64, offset_nv: i64, zero_code: i32, volts_per_count: f64) -> u16 {
    let mut code = zero_code;
    if volts_per_count != 0.0 {
        let s = scale as f64;
        let ratio = (key as f64 - s) / s + 1.0;
        let scaled_nv = (offset_nv as f64 * ratio) as i64;
        let volts = scaled_nv.wrapping_neg() as f64 / 1e9;
        code = (f64::from(zero_code) + volts / volts_per_count) as i32;
    }
    code.clamp(0, 65535) as u16
}

/// The ground code of the ordinary waveform: `32768 + O * 7500 / S`.
pub fn ground(offset_nv: i64, scale: i64) -> i64 {
    32768 + offset_nv.wrapping_mul(7500) / scale
}

/// The waveform increment, V per code, binary32 (probe 1: the base 10^-9; `S / 7500` reduced to M/N).
pub fn increment(scale: i64) -> f32 {
    let gcd = |mut a: i64, mut b: i64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let k = gcd(scale, 7500);
    let (m, n) = (scale / k, 7500 / k);
    let base = 1e-9f64 as f32;
    (base * m as f32) / n as f32
}

/// The noise width in nV: `FCVTZS64(f32(scale) * width)`.
pub fn noise_delta(scale: i64, width: f32) -> i64 {
    (scale as f32 * width) as i64
}

/// The level words of the setting's edge with the waveform gain's effective gain `gain`: centred on the level plus the
/// offset (the comparator compares codes, whose ground the offset moves), with the default DC filter and noise off.
pub fn levels(s: &Settings, gain: f64) -> (u32, u32) {
    EdgeFilter::default().levels(s, gain).words()
}

/// The trigger level's range at the offset `offset_nv` and the scale `scale_nv`, nV at the input: `LEVEL_LIMIT_TENTHS`
/// of a division either side of the screen's centre, which is at minus the offset.
pub fn level_limits(offset_nv: i64, scale_nv: i64) -> (i64, i64) {
    let half = scale_nv.saturating_mul(LEVEL_LIMIT_TENTHS) / 10;
    (-half - offset_nv, half - offset_nv)
}

/// The setting within its limits: the scale on the grid, the offset within ±`limit_nv` (the setting's offset limit,
/// `Cal::offset_limit_nv`, or before the records are read `nominal_offset_limit_nv`), the level within `level_limits`
/// of that offset and scale. Err names the limit (the setting's values, no unit data).
pub fn check_settings(s: &Settings, limit_nv: i64) -> Result<(), String> {
    EdgeCoupling::Dc.check(s, limit_nv)
}

/// The front-end register of the offset DAC, written whole.
pub const OFFSET_DAC: u8 = 0x28;

/// The offset DAC's inputs from the unit's calibration (`Cal`): the record's key (the setting's scale, a key of the
/// grid) and zero code, the record's input-gain selector and the volts per count of CH4 at it. A process that goes on
/// from a handed-over board composes its codes from them as the first acquisition does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OffsetDac {
    pub key: i64,
    pub zero: i32,
    pub lsb: f64,
    pub input: usize,
}

impl OffsetDac {
    pub fn of(cal: &Cal) -> OffsetDac {
        OffsetDac { key: cal.record.key, zero: cal.record.zero, lsb: cal.lsb, input: cal.input() }
    }

    /// The DAC code of `offset_nv` at the record's scale (`offset_dac` with the key as the scale: a ratio of 1).
    pub fn code(&self, offset_nv: i64) -> u16 {
        offset_dac(self.key, self.key, offset_nv, self.zero, self.lsb)
    }

    /// The offset limit of the record's scale and input gain (`setting_limit_nv`).
    pub fn limit_nv(&self) -> i64 {
        setting_limit_nv(self.key, self.input)
    }

    /// The inputs as a setting's calibration must give them: the record's key a key of the grid (the setting's scale,
    /// so that the key ratio is 1), the input gain 0 to 3, the zero code within the DAC's range, the coefficient finite
    /// and nonzero, and the codes of the offset limits (±`limit_nv`) inside the DAC's range before its clamp, so that
    /// every offset within the limits has a code of its own. Err names the check, no value.
    pub fn check(&self) -> Result<(), String> {
        if !on_grid(self.key) {
            return Err("the offset DAC's record key is not a scale of the grid".into());
        }
        if self.input > 3 {
            return Err("the offset DAC's input gain is not 0 to 3".into());
        }
        if !(0..=0xffff).contains(&self.zero) {
            return Err("the offset DAC's zero code is outside the DAC's range".into());
        }
        if !self.lsb.is_finite() || self.lsb == 0.0 {
            return Err("the offset DAC's coefficient is 0 or not finite".into());
        }
        let limit = self.limit_nv() as f64 / 1e9;
        let inside = |v: f64| (0.0..=65535.0).contains(&(f64::from(self.zero) - v / self.lsb));
        if !inside(limit) || !inside(-limit) {
            return Err("the offset DAC's codes at the offset limits fall outside the DAC's range".into());
        }
        Ok(())
    }
}

// ---- The front end (the range application of a record on the 1 MOhm path)

/// One front-end operation: a whole-register write, the 0x1000 bit 8 bracket, or a gear code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfeOp {
    Write(u8, u16),
    Bracket(bool),
    Gear(u8),
    /// A whole-register write to another channel's chip (bench overrides only, `Overrides`).
    WriteChip(usize, u8, u16),
}

/// Front-end words a bench run lays over the application, for A/B comparisons of single fields (`oos-fpgad bringup
/// --afe-words FILE`), so that a candidate value is tried without a build. `pre`: (chip, register, mask, value), on
/// CH4's chip laid into its shadows and written before the application starts (the application's read-modify-writes
/// keep them outside its own fields); on another chip a whole word, written there. `post`: the same after the whole
/// application, in a bracket of its own. `gear`: the gear code instead of the record's. No override may touch the
/// efuse read's fields (`EFUSE_FIELDS`), refused with the file before anything is switched on, nor 0x2a or 0x2b of
/// another chip than CH4 (a whole word there would replace that chip's selects); and every override passes
/// `check_before` like OOS's own writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    pub pre: Vec<(usize, u8, u16, u16)>,
    pub post: Vec<(usize, u8, u16, u16)>,
    pub gear: Option<u8>,
}

impl Overrides {
    /// How many front-end writes the overrides add.
    pub fn writes(&self) -> usize {
        self.pre.len() + self.post.len()
    }
}

/// The efuse read's fields of the selection registers, by register: 0x2a bit 9 and its bit select [2:0]; 0x2b bit 12,
/// the fuse type [9:8], the word select [6:4] and the bit select [3:0] (`afe_init`).
pub const EFUSE_FIELDS: [(u8, u16); 2] = [
    (afe_init::SEL_A, afe_init::A_READ_CLEAR | afe_init::BIT_SELECT_A),
    (afe_init::SEL_B, afe_init::B_READ_CLEAR | afe_init::FUSE_TYPE | afe_init::WORD_SELECT | afe_init::BIT_SELECT_B),
];

/// Parses an override file: one entry a line, `pre|post REG MASK VALUE [CHIP]` (REG, MASK and VALUE hexadecimal,
/// with or without 0x; CHIP 0 to 3, CH1 first, default the selected input; for another chip only a whole word) or
/// `gear N` (a code of the high-impedance gear table); `#` starts a comment. Registers 6, 7 and 0x20 to 0x37 only,
/// never the efuse read's fields (`EFUSE_FIELDS`). Err names the line by its number and the reason, never its words.
#[cfg(test)]
fn parse_overrides(text: &str) -> Result<Overrides, String> {
    parse_overrides_for(text, AnalogChannel::Ch4)
}

pub fn parse_overrides_for(text: &str, selected: AnalogChannel) -> Result<Overrides, String> {
    let mut o = Overrides::default();
    let hex = |t: &str| u16::from_str_radix(t.trim_start_matches("0x"), 16).ok();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let e = |why: &str| format!("override line {}: {}", n + 1, why);
        let t: Vec<&str> = line.split_whitespace().collect();
        match (t[0], t.len()) {
            ("gear", 2) => {
                let g = t[1]
                    .parse::<u8>()
                    .ok()
                    .filter(|&g| Gear::try_from(g).is_ok())
                    .ok_or_else(|| e("not a gear code"))?;
                o.gear = Some(g);
            }
            ("pre" | "post", 4 | 5) => {
                let (Some(reg), Some(mask), Some(value)) = (hex(t[1]), hex(t[2]), hex(t[3])) else {
                    return Err(e("REG, MASK and VALUE are hexadecimal 16-bit numbers"));
                };
                let chip = match t.get(4) {
                    Some(c) => {
                        c.parse::<usize>().ok().filter(|&c| c < afe_init::CHIPS).ok_or_else(|| e("CHIP is 0 to 3"))?
                    }
                    None => selected.index(),
                };
                if !(reg == 6 || reg == 7 || (0x20..=0x37).contains(&reg)) {
                    return Err(e("only registers 6, 7 and 0x20 to 0x37"));
                }
                if chip != selected.index() && mask != 0xffff {
                    return Err(e("a chip outside the selected input takes a whole word (MASK ffff)"));
                }
                let efuse = EFUSE_FIELDS.iter().find(|f| f.0 == reg as u8).map_or(0, |f| f.1);
                if mask & efuse != 0 || (chip != selected.index() && efuse != 0) {
                    return Err(e(
                        "the efuse read's fields (0x2a bit 9 and bits 2:0, 0x2b bit 12, bits 9:8 and 6:0) are never \
                         overridden, nor 0x2a or 0x2b of another chip",
                    ));
                }
                let entry = (chip, reg as u8, mask, value & mask);
                if t[0] == "pre" {
                    o.pre.push(entry)
                } else {
                    o.post.push(entry)
                }
            }
            _ => return Err(e("not `pre|post REG MASK VALUE [CHIP]` or `gear N`")),
        }
    }
    Ok(o)
}

/// Merge overrides into the selected chip's shadows and compose their writes.
fn lay(s: &mut [u16; 0x40], selected: usize, entries: &[(usize, u8, u16, u16)]) -> Vec<AfeOp> {
    entries
        .iter()
        .map(|&(chip, reg, mask, value)| {
            if chip == selected {
                s[reg as usize] = (s[reg as usize] & !mask) | value;
                AfeOp::Write(reg, s[reg as usize])
            } else {
                AfeOp::WriteChip(chip, reg, value)
            }
        })
        .collect()
}

/// `afe_input` with the overrides `o` laid in: `pre` into the shadows and written before the application's first write
/// (so that every word on the wire is composed from the shadow at its own place), the gear code replaced, `post` in a
/// bracket of its own at the end. Without overrides it is `afe_input`.
pub fn afe_input_with(s: &mut [u16; 0x40], cal: &Cal, dac: u16, o: &Overrides) -> Result<Vec<AfeOp>, String> {
    let pre = lay(s, cal.selection.channel, &o.pre);
    let mut ops = afe_input(s, cal, dac)?;
    if let Some(g) = o.gear {
        for op in ops.iter_mut() {
            if let AfeOp::Gear(_) = op {
                *op = AfeOp::Gear(g);
            }
        }
    }
    ops.splice(0..0, pre);
    if !o.post.is_empty() {
        ops.push(AfeOp::Bracket(true));
        ops.extend(lay(s, cal.selection.channel, &o.post));
        ops.push(AfeOp::Bracket(false));
    }
    Ok(ops)
}

// ---- the frames (the analog frame format, from the setting to the samples)

/// One frame: its opaque prefix (kept, not decoded) and its unsigned words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub prefix: [u8; 16],
    pub codes: Vec<u16>,
}

/// The `n` frames of a read of exactly `n * frame_bytes(points, 1)` bytes; Err for another length.
pub fn decode(bytes: &[u8], n: usize, points: u32) -> Result<Vec<Frame>, String> {
    decode_lanes(bytes, n, points, LANES)
}

fn decode_lanes(bytes: &[u8], n: usize, points: u32, lanes: u32) -> Result<Vec<Frame>, String> {
    let size = frame_bytes(points, lanes);
    if bytes.len() != n * size {
        return Err(format!("the read returned {} bytes, not the {} of {} frame(s)", bytes.len(), n * size, n));
    }
    Ok(bytes
        .chunks(size)
        .map(|f| Frame {
            prefix: f[..16].try_into().unwrap_or([0; 16]),
            codes: f[16..].chunks(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect(),
        })
        .collect())
}

/// A reader that passes on one `read()` and then reports the end of the stream: the frames of one capture come in one
/// read of the card-to-host stream, and a short one is not completed by a second read (the reader judges the
/// count it returns).
struct OneRead<R> {
    inner: R,
    done: bool,
}

impl<R: std::io::Read> std::io::Read for OneRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if std::mem::replace(&mut self.done, true) {
            return Ok(0);
        }
        let count = self.inner.read(buf)?;
        if count > buf.len() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "C2H returned more bytes than requested"));
        }
        Ok(count)
    }
}

/// One read of `bytes` from the card-to-host stream `c2h` into a page-aligned buffer (`bus::DmaBuf`); Err when it
/// returns fewer (no second read) or `bytes` do not fit one read.
pub fn read_once(c2h: impl std::io::Read, bytes: usize) -> Result<Vec<u8>, String> {
    if bytes > READ_MAX {
        return Err(format!("{} bytes do not fit one read", bytes));
    }
    let mut r = OneRead { inner: c2h, done: false };
    super::bus::read_dma(&mut r, bytes, |_, _| {}).map_err(|e| format!("{} ({} bytes asked, one read)", e, bytes))
}

/// Volts of the codes: `f32(code - ground) * increment` (no second gain, probe or offset).
pub fn volts(codes: &[u16], ground: i64, increment: f32) -> Vec<f32> {
    codes.iter().map(|&c| (c as i64 - ground) as f32 * increment).collect()
}

/// What a frame of a two-level signal shows: extremes and mean; the two levels (the means of the points clear of the
/// threshold on either side); the frequency and duty cycle from the crossings of the threshold (half way between the
/// 5th and 95th percentile, with a hysteresis of a tenth of their distance), None without enough edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Analysis {
    pub points: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub low: f64,
    pub high: f64,
    pub rising: usize,
    pub falling: usize,
    pub freq_hz: Option<f64>,
    pub duty: Option<f64>,
}

pub fn analyze(v: &[f32], dt_s: f64) -> Analysis {
    let n = v.len();
    let x: Vec<f64> = v.iter().map(|&a| a as f64).collect();
    let mut sorted = x.clone();
    sorted.sort_by(f64::total_cmp);
    let pct = |p: f64| if n == 0 { 0.0 } else { sorted[((n - 1) as f64 * p) as usize] };
    let (p05, p95) = (pct(0.05), pct(0.95));
    let mid = (p05 + p95) / 2.0;
    let h = (p95 - p05) / 10.0;
    let mean_of = |f: &dyn Fn(f64) -> bool| {
        let s: Vec<f64> = x.iter().copied().filter(|&a| f(a)).collect();
        if s.is_empty() {
            mid
        } else {
            s.iter().sum::<f64>() / s.len() as f64
        }
    };
    let (mut rising, mut falling) = (Vec::new(), Vec::new());
    if h > 0.0 {
        let mut state: Option<bool> = None;
        let mut last = 0usize;
        for (i, &a) in x.iter().enumerate() {
            let now = if a > mid + h {
                Some(true)
            } else if a < mid - h {
                Some(false)
            } else {
                None
            };
            if let (Some(s), Some(t)) = (state, now) {
                if s != t {
                    // the crossing of `mid` between the last point on the old side and this one, interpolated
                    let k = (last..i).rev().find(|&k| (x[k] > mid) != t).unwrap_or(last);
                    let at = k as f64 + (mid - x[k]) / (x[k + 1] - x[k]);
                    if t {
                        rising.push(at)
                    } else {
                        falling.push(at)
                    }
                }
            }
            if now.is_some() {
                state = now;
                last = i;
            }
        }
    }
    let periods: Vec<f64> = rising.windows(2).chain(falling.windows(2)).map(|w| w[1] - w[0]).collect();
    let freq_hz = (!periods.is_empty()).then(|| 1.0 / (periods.iter().sum::<f64>() / periods.len() as f64 * dt_s));
    let mut duties = Vec::new();
    for w in rising.windows(2) {
        if let Some(f) = falling.iter().find(|&&f| f > w[0] && f < w[1]) {
            duties.push((f - w[0]) / (w[1] - w[0]));
        }
    }
    for w in falling.windows(2) {
        if let Some(r) = rising.iter().find(|&&r| r > w[0] && r < w[1]) {
            duties.push((w[1] - r) / (w[1] - w[0]));
        }
    }
    Analysis {
        points: n,
        min: sorted.first().copied().unwrap_or(0.0),
        max: sorted.last().copied().unwrap_or(0.0),
        mean: if n == 0 { 0.0 } else { x.iter().sum::<f64>() / n as f64 },
        low: mean_of(&|a| a < mid - h),
        high: mean_of(&|a| a > mid + h),
        rising: rising.len(),
        falling: falling.len(),
        freq_hz,
        duty: (!duties.is_empty()).then(|| duties.iter().sum::<f64>() / duties.len() as f64),
    }
}

/// Whether `a` agrees with the reference `r`: the frequency within 1 % and both levels within 3 % of the reference's
/// swing.
pub fn consistent(a: &Analysis, r: &Analysis) -> bool {
    let swing = (r.high - r.low).abs();
    let f = match (a.freq_hz, r.freq_hz) {
        (Some(x), Some(y)) => (x - y).abs() <= 0.01 * y,
        _ => false,
    };
    f && (a.low - r.low).abs() <= 0.03 * swing && (a.high - r.high).abs() <= 0.03 * swing
}

/// One line of an analysis for the log (values of the measured signal, not of the unit).
pub fn analysis_line(a: &Analysis) -> String {
    format!(
        "{} points, min {:.4} V, max {:.4} V, mean {:.4} V, levels {:.4} V and {:.4} V, {} rising and {} falling edges, \
         frequency {}, duty cycle {}",
        a.points,
        a.min,
        a.max,
        a.mean,
        a.low,
        a.high,
        a.rising,
        a.falling,
        a.freq_hz.map_or("not measured".to_string(), |f| format!("{:.2} Hz", f)),
        a.duty.map_or("not measured".to_string(), |d| format!("{:.1} %", 100.0 * d)),
    )
}

// ---- the sequence

/// What the first acquisition drives besides the FPGA's registers: CH4's front end and gear lines, the card-to-host
/// stream.
pub trait Io: start::Io {
    fn afe_write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String>;
    /// The gear code `code` for CPU channel `chip` (the gear byte's three outputs, bits 4 to 6 of the code).
    fn gear(&mut self, chip: usize, code: u8) -> Result<(), String>;
    /// One read of `bytes` from the card-to-host stream.
    fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String>;
}

/// 0x1000 bit 8, the preprocessing-valid reset control the front end's range and offset are bracketed with.
pub const BRACKET: u32 = 1 << 8;
/// 0x1000 bit 5, the preprocessing reset of the acquisition configuration (1, then 0).
pub const PREPROCESSING_RESET: u32 = 1 << 5;
/// The SCU's channel-mask and enables word 0x4008: Roll, Scan, analog and LA processing, zoom, LA acquisition.
const ROLL: u32 = 1 << 17;
const SCAN: u32 = 1 << 22;
const ANALOG_PROCESSING: u32 = 1 << 23;
const LA_PROCESSING: u32 = 1 << 24;
const ZOOM: u32 = 1 << 25;
const LA_ACQUISITION: u32 = 1 << 26;
/// The readable-frame gate (0x4080 bit 30, read), the fine-trigger enable (bit 28) and the playback-information clear
/// request (bit 31).
const GATE: u32 = 1 << 30;
const FINE_TRIGGER: u32 = 1 << 28;
const PLAYINFO_CLEAR: u32 = 1 << 31;
/// 0x4004 bit 0, the SCU's run request: set by the dispatch of a capture or a playback, cleared by the stop.
pub const SCU_RUN: u32 = 1 << 0;
/// 0x4034 bit 13, the stop status the stop sequence polls; bits 31 and 30 the status clear.
const STOP_STATUS: u32 = 1 << 13;
const STATUS_CLEAR: u32 = 3 << 30;
/// 0x400c: range being written (28), its selection (29), record sequence (25), bit 26, playback (30).
const RANGE_WRITE: u32 = 1 << 28;
const RANGE_SELECT: u32 = 1 << 29;
const RECORD_SEQUENCE: u32 = 1 << 25;
const BIT26: u32 = 1 << 26;
const PLAYBACK: u32 = 1 << 30;
/// The hardware-version word whose value 0xf complements the lane inversion flags.
pub const HW_VERSION: u32 = 0x401c;
/// 0x4008's physical analog input mask, bits 3:0.
const CHANNEL_MASK: u32 = 0xf;
/// 0x4080: the playback and fine-trigger control (`GATE`, `FINE_TRIGGER`, `PLAYINFO_CLEAR`).
const PLAY_CONTROL: u32 = 0x4080;
/// 0x4068: the record sequence's interval and the mask unit's reset time (one register); 0x406c: the record
/// sequence's timeout.
const SCU_INTERVAL: u32 = acq::scu::RECORD_EXTRA[0];
const SCU_TIMEOUT: u32 = acq::scu::RECORD_EXTRA[1];

/// The edge trigger's registers and fields.
pub mod trig {
    /// Comparator bank A addresses in physical input order. Bank B is at +4.
    pub const LEVEL_A: [u32; 4] = [0x2004, 0x200c, 0x20b8, 0x20c0];
    /// Engine A's source, pattern and event word, then its three event-time words; engine B's the same.
    pub const ENGINE_A: u32 = 0x201c;
    pub const ENGINE_A_TIMES: [u32; 3] = [0x2020, 0x2024, 0x2028];
    pub const ENGINE_B: u32 = 0x2034;
    pub const ENGINE_B_TIMES: [u32; 3] = [0x2038, 0x203c, 0x2040];
    /// An engine word's fields: the two sources, each with its qualifier (bits 5:0, 7:6, 13:8, 15:14), the two
    /// pattern codes, each with its polarity code (bits 18:16, 19, 22:20, 23), the event selector (bits 26:24); bits
    /// 31:27 are kept. The names say what the fields are for; what each code selects in the FPGA is not known.
    pub const SOURCE: u32 = 0x0000_ffff;
    pub const PATTERN: u32 = 0x00ff_0000;
    pub const EVENT: u32 = 0x0700_0000;
    /// The source field from source 0 and its qualifier, source 1 and its qualifier.
    pub const fn source(s0: u32, q0: u32, s1: u32, q1: u32) -> u32 {
        (s0 & 0x3f) | (q0 & 3) << 6 | (s1 & 0x3f) << 8 | (q1 & 3) << 14
    }
    /// The pattern field from pattern 0 and its polarity code, pattern 1 and its polarity code.
    pub const fn pattern(p0: u32, pol0: u32, p1: u32, pol1: u32) -> u32 {
        (p0 & 7) << 16 | (pol0 & 1) << 19 | (p1 & 7) << 20 | (pol1 & 1) << 23
    }
    /// The edge's route on engine A: CH4's bank A code (twice the channel index) with qualifier 0, its bank B code
    /// (the next code) with qualifier 1; and the pattern codes 2 and 2 with polarity codes 1 and 1, for a rising edge.
    pub const BANK_A_QUALIFIER: u32 = 0;
    pub const BANK_B_QUALIFIER: u32 = 1;
    pub const EDGE_PATTERN: u32 = pattern(2, 1, 2, 1);
    /// The shared mode word: the trigger mode (bits 4:0; 0 for an edge) and the trigger processing bypass (bit 12;
    /// cleared for an analog source with DC coupling).
    pub const MODE: u32 = 0x205c;
    pub const TRIGGER_MODE: u32 = 0x1f;
    /// Software FORCE request; the CPU sets then immediately clears it in the shared mux word.
    pub const FORCE: u32 = 1 << 5;
    pub const PROCESSING_BYPASS: u32 = 1 << 12;
    /// The trigger's IIR filter word: the selector (bits 1:0; 0 for DC), the source (bits 3:2), the coefficient code
    /// (bits 17:4; 0x800, the code the coupling setting writes); bits 31:18 kept.
    pub const IIR: u32 = 0x208c;
    pub const IIR_KEEP: u32 = 0xfffc_0000;
    pub const IIR_DC: u32 = 0;
    pub const IIR_COEFFICIENT: u32 = 0x800;
    /// The IIR word's fields from the selector, the source (CPU channel index) and the coefficient code.
    pub const fn iir(selector: u32, source: u32, coefficient: u32) -> u32 {
        (selector & 3) | (source & 3) << 2 | (coefficient & 0x3fff) << 4
    }
    /// The holdoff: the time's low word, then the type (bits 18:16) and the time's bits 47:32 (bits 15:0) in one word.
    pub const HOLDOFF_LOW: u32 = 0x2084;
    pub const HOLDOFF: u32 = 0x2088;
    pub const HOLDOFF_TYPE_SHIFT: u32 = 16;
    pub const HOLDOFF_TYPE_FIELD: u32 = 0x7 << HOLDOFF_TYPE_SHIFT;
    pub const HOLDOFF_HIGH: u32 = 0x0000_ffff;
    /// The external trigger's word and its hysteresis bit (16), cleared.
    pub const EXTERNAL: u32 = 0x2264;
    pub const EXTERNAL_HYSTERESIS: u32 = 1 << 16;
    /// AUTO's enable word (bit 0 the enable, bit 4 an auxiliary control written 0, bit 1 a status read back, never
    /// written back), its interval and its timeout in timer ticks.
    pub const AUTO: u32 = 0x226c;
    pub const AUTO_ENABLE: u32 = 1 << 0;
    pub const AUTO_AUXILIARY: u32 = 1 << 4;
    pub const AUTO_INTERVAL: u32 = 0x2274;
    pub const AUTO_TIMEOUT: u32 = 0x2270;
}

/// The acquisition's and the horizontal configuration's registers and fields (the sample processing) for this setting.
pub mod spu {
    /// 0x1004, acquisition processing and ADC selection: Peak (bit 1), the Average/Sinc rate selection (bit 2),
    /// Average (bit 3), a mode control without a name (bit 12, cleared with the mode), the trigger's peak-output
    /// selection (bit 14, 1 for a rising edge), the lane inversion flags (bits 19:16), the lane filter flags (bits
    /// 23:20), the ADC ordering control (bit 26, 1).
    pub const ACQUISITION: u32 = 0x1004;
    pub const PEAK: u32 = 1 << 1;
    pub const AVERAGE_SINC_RATE: u32 = 1 << 2;
    pub const AVERAGE: u32 = 1 << 3;
    pub const MODE_UNNAMED: u32 = 1 << 12;
    pub const TRIGGER_PEAK_RISING: u32 = 1 << 14;
    pub const INVERSION_SHIFT: u32 = 16;
    pub const INVERSION: u32 = 0xf << INVERSION_SHIFT;
    /// The hardware-version word's value (`HW_VERSION`) with which all four lanes' inversion flags are set.
    pub const INVERTING_VERSION: u32 = 0xf;
    /// The lane filter flags: with CH4 alone the acquisition configuration sets all four for CH4's 20 MHz limit
    /// and clears them otherwise (`filter_flags`).
    pub const FILTER_FLAGS: u32 = 0xf << 20;
    pub const ADC_ORDERING: u32 = 1 << 26;
    /// The four AFE offset words and their midscale.
    pub const AFE_OFFSETS: u32 = 0x1418;
    pub const AFE_OFFSET_MIDSCALE: u32 = 0x8000;
    /// The channel sample-delay codes, two 16-bit entries a word; for mask 0x8 the CPU replaces 0x1080's
    /// bits 31:16 and write 0x1084 as it is.
    pub const CHANNEL_DELAY: [u32; 2] = [0x1080, 0x1084];
    pub const CHANNEL_DELAY_HIGH_SHIFT: u32 = 16;
    pub const CHANNEL_DELAY_LOW: u32 = 0x0000_ffff;
    /// The sample rate: 0x10d0 the path (bit 15, the high-rate path above `LOW_RATE_BASE`) and the high-rate divider
    /// (bits 7:0), 0x10d8 the low-rate divider (`LOW_RATE_BASE` over the rate; 1 on the high-rate path), 0x10d4 a
    /// companion word written 0, in that order.
    pub const RATE: u32 = 0x10d0;
    pub const RATE_LOW: u32 = 0x10d8;
    pub const RATE_COMPANION: u32 = 0x10d4;
    pub const HIGH_RATE_PATH: u32 = 1 << 15;
    pub const HIGH_RATE_DIVIDER: u32 = 0xff;
    pub const LOW_RATE_BASE: u64 = 250_000_000;
    /// The acquisition delay: the code (bits 15:4) and its enable (bit 16, set for a code other than 0); bits 31:17
    /// and 3:0 kept.
    pub const ACQUISITION_DELAY: u32 = 0x1328;
    pub const ACQUISITION_DELAY_KEEP: u32 = 0xfffe_000f;
    pub const ACQUISITION_DELAY_ENABLE: u32 = 1 << 16;
    pub const ACQUISITION_DELAY_CODE: u32 = 0xfff;
    pub const ACQUISITION_DELAY_SHIFT: u32 = 4;
    /// The Average parameter (the stored count less 1, at least 1) and the word after it (`AVERAGE_COMPANION`).
    pub const AVERAGE_PARAMETER: u32 = 0x10b0;
    pub const AVERAGE_CLEAR: u32 = 0x10b4;
    pub const AVERAGE_COMPANION_WORD: u32 = 0x1148;
    /// The pre-sample compensation parameter: 10 in Average, 5 otherwise.
    pub const PRE_SAMPLE_COMPENSATION: u32 = 0x404c;
    pub const PRE_SAMPLE_COMPENSATION_NORMAL: u32 = 5;
    pub const PRE_SAMPLE_COMPENSATION_AVERAGE: u32 = 10;
    /// The anti-alias parameter (bits 15:0): 1 with anti-alias off, by default.
    pub const ANTI_ALIAS: u32 = 0x10dc;
    pub const ANTI_ALIAS_OFF: u32 = 1;
    /// The record depth, the pre- and post-trigger points, the allocation per frame.
    pub const DEPTH: u32 = 0x10e4;
    pub const PRE: u32 = 0x4050;
    pub const POST: u32 = 0x4054;
    pub const ALLOCATION: u32 = 0x10e0;
    /// Processing lengths and starts. Each view adds its compression divisor and a fixed extra to the
    /// native memory length. OOS has no LA contribution.
    pub const MAIN_WINDOW_LENGTH: u32 = 0x1100;
    pub const ZOOM_WINDOW_LENGTH: u32 = 0x1104;
    pub const MAIN_WINDOW_START: u32 = 0x1108;
    pub const ZOOM_WINDOW_START: u32 = 0x110c;
    pub const MAIN_AVERAGE_ALIGNMENT: u32 = 0x1110;
    pub const ZOOM_AVERAGE_ALIGNMENT: u32 = 0x1114;
    pub const MAIN_WINDOW_EXTRA: u32 = 720;
    pub const ZOOM_WINDOW_EXTRA: u32 = 592;
    /// The FIR control (bit 0 the bypass, bit 1 the coefficient load; bits 31:2 kept) and its output count, written
    /// 64 after every control write and after the early control.
    pub const FIR: u32 = 0x1098;
    pub const FIR_BYPASS: u32 = 1 << 0;
    pub const FIR_LOAD: u32 = 1 << 1;
    pub const FIR_COEFFICIENT: u32 = 0x109c;
    pub const FIR_OUTPUT: u32 = 0x10a0;
    pub const FIR_OUTPUT_COUNT: u32 = 64;
    /// The Sinc input lengths of main and zoom (the memory length + `SINC_INPUT_EXTRA`), their controls, and the
    /// control of selectors 2 and 3.
    pub const SINC_LENGTH_MAIN: u32 = 0x1118;
    pub const SINC_LENGTH_ZOOM: u32 = 0x111c;
    pub const SINC_MAIN: u32 = 0x1130;
    pub const SINC_ZOOM: u32 = 0x1134;
    pub const SINC_23: u32 = 0x1138;
    pub const SINC_INPUT_EXTRA: u32 = 56;
    /// A Sinc control word: the enable (bit 31) and the factor in each of the three low bytes; bits 30:24 0 (G-ACQ-4).
    pub const fn sinc_control(enable: bool, factor: u32) -> u32 {
        ((enable as u32) << 31) | ((factor & 0xff) * 0x0001_0101)
    }
    /// The factor selectors 2 and 3 are written with while off (200).
    pub const SINC_23_FACTOR: u32 = 200;
    /// The shared interpolation word: the main and zoom linear bypasses (bits 0, 1), the shared Sinc enable (bit 2),
    /// the main and zoom Intx2 enables (bits 8, 9), the fine-trigger enable (bit 10).
    pub const INTERPOLATION: u32 = 0x1154;
    pub const MAIN_LINEAR_BYPASS: u32 = 1 << 0;
    pub const ZOOM_LINEAR_BYPASS: u32 = 1 << 1;
    pub const SINC_ENABLE: u32 = 1 << 2;
    pub const INTX2: u32 = 3 << 8;
    pub const FINE_TRIGGER_ENABLE: u32 = 1 << 10;
    /// The linear interpolation's word pairs of main and zoom: an auxiliary word (0) and the ratio (all ones when off).
    pub const LINEAR_MAIN: [u32; 2] = [0x1158, 0x115c];
    pub const LINEAR_ZOOM: [u32; 2] = [0x1160, 0x1164];
    pub const LINEAR_OFF_RATIO: u32 = 0xffff_ffff;
    /// The early waveform control: the first code (bits 3:0) and the second (bits 11:4), both 8 alongside `EARLY_HIGH`.
    pub const EARLY: u32 = 0x131c;
    pub const EARLY_CODE: u32 = 8;
    /// The early control's two code fields.
    pub const fn early(first: u32, second: u32) -> u32 {
        (first & 0xf) | (second & 0xff) << 4
    }
    /// The main view's coarse and fine lane delays: the code (bits 15:0), the lane selector (bits 19:16; all lanes,
    /// 0xf, in the coarse prefix), bits 29:20 kept, the option (bit 30, `DELAY_OPTION`), the enable and prefix level
    /// (bit 31).
    pub const COARSE_DELAY_MAIN: u32 = 0x1120;
    pub const FINE_DELAY_MAIN: u32 = 0x1128;
    pub const DELAY_KEEP: u32 = 0x3ff0_0000;
    pub const DELAY_ENABLE: u32 = 1 << 31;
    pub const DELAY_SELECTOR_SHIFT: u32 = 16;
    pub const DELAY_SELECTOR: u32 = 0xf << DELAY_SELECTOR_SHIFT;
    pub const DELAY_CODE: u32 = 0xffff;
    pub const ALL_LANES: u32 = 0xf;
    /// The fine delay's lane selector for CH4 in lane mode 1 (the coarse delay's is the channel mask).
    pub const FINE_LANE: u32 = 1;
    /// The compression words of main and zoom: the factor (bits 27:0; 1 is off) and the enable (bit 31, 0) beside
    /// `COMPRESSION_FIXED`.
    pub const COMPRESSION_MAIN: u32 = 0x1170;
    pub const COMPRESSION_ZOOM: u32 = 0x1174;
    pub const COMPRESSION_ENABLE: u32 = 1 << 31;
    /// The transmit counts: the auxiliary analog count (1000, for this setting), main
    /// and zoom (the points rounded up to eight).
    pub const TRANSMIT_AUX: u32 = 0x11fc;
    pub const TRANSMIT_AUX_COUNT: u32 = 1000;
    pub const TRANSMIT_MAIN: u32 = 0x11f0;
    pub const TRANSMIT_ZOOM: u32 = 0x11f4;
    /// The interpolation multipliers: main (bits 7:0), zoom (bits 15:8), the enable (bit 16).
    pub const MULTIPLIER: u32 = 0x1168;
    pub const fn multipliers(enable: bool, zoom: u32, main: u32) -> u32 {
        (enable as u32) << 16 | (zoom & 0xff) << 8 | (main & 0xff)
    }
    /// The waveform gain words of the four lanes: main gains, main offsets, zoom gains, zoom offsets.
    pub const MAIN_GAINS: [u32; 4] = [0x14c8, 0x14d4, 0x14e0, 0x14ec];
    pub const MAIN_OFFSETS: [u32; 4] = [0x14d0, 0x14dc, 0x14e8, 0x14f4];
    pub const ZOOM_GAINS: [u32; 4] = [0x1508, 0x150c, 0x1510, 0x1514];
    pub const ZOOM_OFFSETS: [u32; 4] = [0x14f8, 0x14fc, 0x1500, 0x1504];
    /// The mask unit: its compression word (factor 1 beside `MASK_COMPRESSION_FIXED`), the SCU's mask enable (0x4020
    /// bit 15) and the output selection (0x611c bit 29), both cleared with mask testing off.
    pub const MASK_COMPRESSION: u32 = 0x610c;
    pub const MASK_COMPRESSION_OFF: u32 = 1;
    pub const SCU_MASK: u32 = 0x4020;
    pub const SCU_MASK_ENABLE: u32 = 1 << 15;
    /// 0x4020's other fields on write: the mask unit's save on pass
    /// (bit 14) and save on fail (bit 13), which the CPU sets with every mask action and carries in every
    /// later write of the word; its stop on pass or fail (bit 12), set for one action only and 0 in every
    /// read of the word; the zone trigger (bit 1); the SCU's own auto trigger (bit 0), which the CPU on
    /// this board never enables (its sweep is the trigger unit's, `trig::AUTO`). No other bit is assigned by the
    /// write: the word's bits 7 and 11, which read back set with the sweep AUTO and NORMAL respectively
    /// (`SWEEP_STATUS_AUTO`, `SWEEP_STATUS_NORMAL`), are never written; that they are the board's status is inferred
    /// from that, not shown on a unit.
    pub const MASK_SAVE_PASS: u32 = 1 << 14;
    pub const MASK_SAVE_FAIL: u32 = 1 << 13;
    pub const MASK_STOP: u32 = 1 << 12;
    pub const ZONE_TRIGGER: u32 = 1 << 1;
    pub const SCU_AUTO: u32 = 1 << 0;
    pub const SWEEP_STATUS_AUTO: u32 = 1 << 7;
    pub const SWEEP_STATUS_NORMAL: u32 = 1 << 11;
    /// The word with mask testing off at the first target: the save bits its earlier
    /// writes carry, nothing else.
    pub const SCU_MASK_OFF: u32 = MASK_SAVE_PASS | MASK_SAVE_FAIL;
    pub const MASK_OUTPUT: u32 = 0x611c;
    pub const MASK_OUTPUT_SELECT: u32 = 1 << 29;
}

/// What the first acquisition did and saw.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub channel: SingleChannel,
    pub fpga_writes: usize,
    pub fpga_reads: usize,
    pub afe_writes: usize,
    pub hw_version: u32,
    pub mode3: Option<start::Mode3>,
    pub wpu: Option<Wpu>,
    pub dac: u16,
    pub levels: (u32, u32),
    /// Per capture: the frames asked for, the frames readable at the poll, the time to it (µs).
    pub captures: Vec<(u32, u32, u64)>,
    /// The front-end writes the bench overrides added, and CH4's shadows after the application (registers 6, 7 and
    /// 0x20 to 0x37; from the unit's calibration and efuse: printed only on request).
    pub overrides: usize,
    pub afe_input: Vec<(u8, u16)>,
    /// Census 4: every ADC register but the OTP group of both ADCs, read twice back to back right after the ADC
    /// channel-mode writes (raw words: for the owner's terminal or log only). Its bridge accesses are not in the
    /// counts.
    pub census: Option<[super::bringup::CensusReads; start::UNITS]>,
}

/// Copyable register snapshot: the ADC start's FPGA words (`Fpga`) and the acquisition, trigger and SCU shadows.
/// It carries whole words and the settings used to compose them, not ownership of the board (`Session`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub shape: AcquisitionShape,
    /// The edge settings that produced the active source's comparator words.
    pub edge_filter: EdgeFilter,
    /// The programmed holdoff in fs; a default shadow uses the stock minimum.
    pub holdoff: Option<i64>,
    pub fpga: Fpga,
    pub s1004: u32,
    pub s1080: u32,
    pub s1084: u32,
    pub s1098: u32,
    pub s1154: u32,
    pub s1328: u32,
    pub s201c: u32,
    pub s2034: u32,
    pub s205c: u32,
    pub s2088: u32,
    pub s208c: u32,
    pub s2264: u32,
    pub s226c: u32,
    pub s4008: u32,
    pub s400c: u32,
    pub s4020: u32,
    pub s4034: u32,
    pub s4080: u32,
    pub s611c: u32,
    pub delay: u32,
}

/// The sequence over an `Io`: the shadows (`Scope`) and the report of what it did.
struct Seq<'a, I: Io> {
    io: &'a mut I,
    r: Report,
    s: Scope,
}

impl<I: Io> Seq<'_, I> {
    fn w(&mut self, off: u32, v: u32) {
        self.io.wr(off, v);
        self.r.fpga_writes += 1;
    }
    fn rd(&mut self, off: u32) -> u32 {
        self.r.fpga_reads += 1;
        self.io.rd(off)
    }
    fn w1000(&mut self, v: u32) {
        self.s.fpga.s1000 = v;
        self.w(start::SYNC, v);
    }
    fn w1004(&mut self, v: u32) {
        self.s.s1004 = v;
        self.w(spu::ACQUISITION, v);
    }
    fn w4008(&mut self, v: u32) {
        self.s.s4008 = v;
        self.w(acq::scu::MODE, v);
    }
    fn w400c(&mut self, v: u32) {
        self.s.s400c = v;
        self.w(acq::scu::RECORD, v);
    }
    fn w4004(&mut self, v: u32) {
        self.s.fpga.s4004 = v;
        self.w(acq::scu::CTRL, v);
    }
    fn w1154(&mut self, v: u32) {
        self.s.s1154 = v;
        self.w(spu::INTERPOLATION, v);
    }
    /// The start's tail after the ADC start (three steps the start sequence makes next):
    /// the hardware-version word read; the four AFE offsets 0x1418 to 0x1424 at midscale 0x8000; the bit-range
    /// programming of 0x1014 again; 0x4008 written three times: LA acquisition off, LA processing off, analog
    /// processing on.
    fn tail(&mut self) {
        self.r.hw_version = self.rd(HW_VERSION);
        for k in 0..4 {
            self.w(spu::AFE_OFFSETS + 4 * k, spu::AFE_OFFSET_MIDSCALE);
        }
        self.s.fpga.select = (self.s.fpga.select & start::BIT_RANGE_KEEP) | start::BIT_RANGE;
        self.w(super::datalines::SELECT, self.s.fpga.select);
        self.w4008(self.s.s4008 & !LA_ACQUISITION);
        self.w4008(self.s.s4008 & !LA_PROCESSING);
        self.w4008(self.s.s4008 | ANALOG_PROCESSING);
    }

    /// The selected front end: the operations of `afe_input`, the brackets on the one 0x1000 shadow.
    fn front_end(&mut self, channel: SingleChannel, ops: &[AfeOp]) -> Result<(), String> {
        if self.s.fpga.s1000 & BRACKET != 0 {
            return Err("0x1000 bit 8 is set before the front end's bracket".into());
        }
        let ch = channel.index();
        for op in ops {
            match *op {
                AfeOp::Write(reg, v) => {
                    self.io.afe_write(ch, reg, v).map_err(|e| format!("CH{} register {:#04x}: {}", ch + 1, reg, e))?;
                    self.r.afe_writes += 1;
                }
                AfeOp::Bracket(on) => {
                    self.processing_pulse(ProcessingPulse::AfeBracket, on);
                }
                AfeOp::Gear(code) => self.io.gear(ch, code).map_err(|e| format!("CH{} gear: {}", ch + 1, e))?,
                AfeOp::WriteChip(chip, reg, v) => {
                    self.io
                        .afe_write(chip, reg, v)
                        .map_err(|e| format!("CH{} register {:#04x}: {}", chip + 1, reg, e))?;
                    self.r.afe_writes += 1;
                }
            }
        }
        Ok(())
    }

    /// `front_end` of `ops`; after a failure with 0x1000's bit 8 left set, 0x1000 written back as before them.
    fn bracketed(&mut self, ops: &[AfeOp]) -> Result<(), String> {
        self.bracketed_for(self.s.channel(), ops)
    }

    fn bracketed_for(&mut self, channel: SingleChannel, ops: &[AfeOp]) -> Result<(), String> {
        let before = self.s.fpga.s1000;
        self.front_end(channel, ops).map_err(|e| {
            if self.s.fpga.s1000 != before {
                self.w1000(before);
                format!("{}; the bracket closed again", e)
            } else {
                e
            }
        })
    }

    /// The edge trigger on CH4, rising, noise rejection off, DC, holdoff 8 ns (when programming
    /// it, 24 writes and one read): the level pairs of CH4's banks A and B, the peak-output selection (0x1004
    /// bit 14 = rising); the event clears of engines A and B; the processing bypass cleared (an analog source with DC);
    /// engine A's route (CH4's bank A code 6, qualifier 0; bank B code 7, qualifier 1) and pattern (2, 1, 2, 1), a read
    /// of 0x201c that is only diagnostic; mode 0 twice; the IIR word (selector 0 for DC, source CH4, coefficient
    /// 0x800); holdoff type 4 and time; the external hysteresis bit cleared; AUTO's enable for the sweep; its interval
    /// and timeout at the time base `timebase_fs`.
    fn trigger(&mut self, a: u32, b: u32, sweep: Sweep, timebase_fs: i64) {
        self.levels(a, b);
        self.edge(crate::mho::tpu::Slope::Rising);
        self.w(trig::MODE, self.s.s205c);
        self.edge_iir();
        self.holdoff(HOLDOFF_FS);
        self.s.s2264 &= !trig::EXTERNAL_HYSTERESIS;
        self.w(trig::EXTERNAL, self.s.s2264);
        self.auto(sweep, timebase_fs);
    }

    /// Analog edge routing with the current trigger coupling.
    fn edge(&mut self, slope: crate::mho::tpu::Slope) {
        use crate::mho::tpu::Slope;
        let rising = slope == Slope::Rising;
        let either = slope == Slope::Either;
        self.w1004((self.s.s1004 & !spu::TRIGGER_PEAK_RISING) | if rising { spu::TRIGGER_PEAK_RISING } else { 0 });
        self.s.s201c &= !trig::EVENT;
        self.w(trig::ENGINE_A, self.s.s201c);
        for o in trig::ENGINE_A_TIMES {
            self.w(o, 0);
        }
        self.s.s2034 &= !trig::EVENT;
        self.w(trig::ENGINE_B, self.s.s2034);
        for o in trig::ENGINE_B_TIMES {
            self.w(o, 0);
        }
        self.edge_bypass();
        let ca = 2 * self.s.channel().index() as u32;
        let cb = ca + 1;
        let rise = trig::source(ca, trig::BANK_A_QUALIFIER, cb, trig::BANK_B_QUALIFIER);
        let fall = trig::source(cb, trig::BANK_B_QUALIFIER, ca, trig::BANK_A_QUALIFIER);
        let route = if rising { rise } else { fall };
        self.s.s201c = (self.s.s201c & !trig::SOURCE) | route;
        self.w(trig::ENGINE_A, self.s.s201c);
        if either {
            self.s.s2034 = (self.s.s2034 & !trig::SOURCE) | rise;
            self.w(trig::ENGINE_B, self.s.s2034);
        }
        self.s.s201c =
            (self.s.s201c & !trig::PATTERN) | if rising { trig::EDGE_PATTERN } else { trig::pattern(2, 0, 2, 0) };
        self.w(trig::ENGINE_A, self.s.s201c);
        let _ = self.rd(trig::ENGINE_A);
        if either {
            self.s.s2034 = (self.s.s2034 & !trig::PATTERN) | trig::EDGE_PATTERN;
            self.w(trig::ENGINE_B, self.s.s2034);
        }
        self.s.s205c = (self.s.s205c & !trig::TRIGGER_MODE) | u32::from(either);
        self.w(trig::MODE, self.s.s205c);
    }

    /// CH4's level pairs, bank A then bank B (`level_words`).
    fn levels(&mut self, a: u32, b: u32) {
        self.levels_for(self.s.channel(), a, b);
    }

    fn levels_for(&mut self, channel: SingleChannel, a: u32, b: u32) {
        // The four comparator banks are not contiguous: CH1/2 precede the extended CH3/4 banks.
        let bank_a = channel.comparator_a();
        self.w(bank_a, a);
        self.w(bank_a + 4, b);
    }

    /// Apply the selected single-channel ADC mode at the prepared rate (bypass branch), then census 4 when asked.
    fn single_adc(
        &mut self,
        s: &mut Shadows,
        mode: &SingleMode,
        census: bool,
        stray: Option<&SingleStray<'_>>,
    ) -> Result<(), String> {
        let done = start::apply_single_mode_with_stray(self.io, s, &mut self.s.fpga, mode, stray)?;
        self.r.fpga_writes += done.fpga_writes;
        self.r.mode3 = Some(done);
        // census 4 (OOS's addition, read only): the ADCs as the channel mode leaves them, before anything is armed
        if census {
            self.r.census = Some(start::census(&mut *self.io, CENSUS)?);
        }
        Ok(())
    }

    /// The rest of the scope configuration for the view `v`: the acquisition, the horizontal words, the waveform gain
    /// `w`, the mask unit off and the system words, in the required order (timing preparation, acquisition control,
    /// sample processing), with the lane filter flags of `band` and the lane inversion flags `inversion` (all four with
    /// the hardware-version word's inverting value).
    fn configuration_lanes(&mut self, v: &View, waves: [Option<Wave>; 4], inversion: u32) {
        self.configure_view(v, waves, inversion, None);
    }

    fn configure_view(&mut self, v: &View, waves: [Option<Wave>; 4], inversion: u32, stray: Option<&SingleStray<'_>>) {
        // the acquisition: ADC ordering, analog processing on and LA processing off, Average/Sinc rate selection,
        // channel delays and the preprocessing reset, inversion, filter flags, rate, the Stray step again, the
        // acquisition delay, the mode, the Average parameter and its companion, pre-sample compensation, anti-alias
        // off, depth, pre and post, allocation
        self.w1004(self.s.s1004 | spu::ADC_ORDERING);
        self.w4008(self.s.s4008 | ANALOG_PROCESSING);
        self.w4008(self.s.s4008 & !LA_PROCESSING);
        let lane_max = self.s.shape.lane_mode().max_rate();
        let average_sinc = if v.rate < lane_max / 8 { spu::AVERAGE_SINC_RATE } else { 0 };
        self.w1004((self.s.s1004 & !spu::AVERAGE_SINC_RATE) | average_sinc);
        let residual = self.channel_delays();
        self.processing_pulse(ProcessingPulse::PreprocessingReset, true);
        self.processing_pulse(ProcessingPulse::PreprocessingReset, false);
        self.w1004((self.s.s1004 & !spu::INVERSION) | (inversion << spu::INVERSION_SHIFT & spu::INVERSION));
        let filters = waves.iter().enumerate().fold(0, |flags, (lane, wave)| {
            flags | wave.map_or(0, |(_, band)| filter_flags(band) & self.s.filter_mask(lane))
        });
        self.w1004((self.s.s1004 & !spu::FILTER_FLAGS) | filters);
        let (control, low) = if v.rate > spu::LOW_RATE_BASE {
            (spu::HIGH_RATE_PATH | (lane_max / v.rate) as u32 & spu::HIGH_RATE_DIVIDER, 1)
        } else {
            (0, (spu::LOW_RATE_BASE / v.rate) as u32)
        };
        self.w(spu::RATE, control);
        self.w(spu::RATE_LOW, low);
        self.w(spu::RATE_COMPANION, 0);
        let grouped = self.s.lanes() != 1;
        self.r.fpga_writes += start::stray::configure(self.io, &mut self.s.fpga.adjust, grouped, stray);
        self.configure_mode(v, lane_max);
        self.w(spu::ANTI_ALIAS, spu::ANTI_ALIAS_OFF);
        self.w(spu::DEPTH, v.depth);
        self.w(spu::PRE, v.pre);
        self.w(spu::POST, v.post);
        self.w(spu::ALLOCATION, v.q);
        // Disabled zoom copies main's memory window and compression.
        let length = v.memory_length + v.compression;
        self.w(spu::MAIN_WINDOW_LENGTH, length + spu::MAIN_WINDOW_EXTRA);
        self.w(spu::MAIN_WINDOW_START, v.memory_start);
        self.average_window(v, spu::MAIN_AVERAGE_ALIGNMENT);
        self.w(spu::ZOOM_WINDOW_LENGTH, length + spu::ZOOM_WINDOW_EXTRA);
        self.w(spu::ZOOM_WINDOW_START, v.memory_start);
        self.average_window(v, spu::ZOOM_AVERAGE_ALIGNMENT);
        self.configure_fir(v.processing);
        // 3: the Sinc input length and control of zoom, then main: factor 1, off, no coefficients
        for (len, ctl) in [(spu::SINC_LENGTH_ZOOM, spu::SINC_ZOOM), (spu::SINC_LENGTH_MAIN, spu::SINC_MAIN)] {
            self.w(len, v.memory_length + spu::SINC_INPUT_EXTRA);
            self.w1154(self.s.s1154 & !spu::SINC_ENABLE);
            self.w(ctl, spu::sinc_control(false, 1));
        }
        // 4: linear interpolation of main, then zoom: off (bypass = 1), the ratio all ones
        for (bypass, [a, b]) in
            [(spu::MAIN_LINEAR_BYPASS, spu::LINEAR_MAIN), (spu::ZOOM_LINEAR_BYPASS, spu::LINEAR_ZOOM)]
        {
            self.w1154(self.s.s1154 | bypass);
            self.w(a, 0);
            self.w(b, spu::LINEAR_OFF_RATIO);
        }
        // 5: Intx2 off for both views; 6: Sinc selector 2 at factor 200, off, no load
        self.w1154(self.s.s1154 & !spu::INTX2);
        self.w1154(self.s.s1154 & !spu::SINC_ENABLE);
        self.w(spu::SINC_23, spu::sinc_control(false, spu::SINC_23_FACTOR));
        // 7: early control (both codes 8), the FIR output count, the main coarse and fine delays
        self.w(spu::EARLY, EARLY_HIGH | spu::early(spu::EARLY_CODE, spu::EARLY_CODE));
        self.w(spu::FIR_OUTPUT, spu::FIR_OUTPUT_COUNT);
        self.s.delay = ReadoutDelay(self.s.delay).enable(spu::ALL_LANES);
        self.w(spu::COARSE_DELAY_MAIN, self.s.delay);
        self.s.delay = ReadoutDelay(self.s.delay).clear();
        self.w(spu::COARSE_DELAY_MAIN, self.s.delay);
        let coarse_select = match self.s.shape.lane_mode() {
            LaneMode::Single => &[self.s.mask()][..],
            LaneMode::Pair => &[1, 2],
            LaneMode::Quad => &[1, 2, 4, 8],
        };
        for &selector in coarse_select {
            self.delay_word(spu::COARSE_DELAY_MAIN, selector, 0);
        }
        self.fine_delay(v, residual);
        // 8: main and zoom use the same prepared divisor (zoom is dormant); enable only above one.
        let compression = compression_word(v.compression);
        self.w(spu::COMPRESSION_MAIN, compression);
        self.w(spu::COMPRESSION_ZOOM, compression);
        self.w(spu::TRANSMIT_AUX, spu::TRANSMIT_AUX_COUNT);
        self.w(spu::TRANSMIT_MAIN, tx8(v.points));
        self.w(spu::TRANSMIT_ZOOM, tx8(v.points));
        self.w(spu::MULTIPLIER, spu::multipliers(false, 1, 1));
        self.configure_wpu(waves);
        // the mask unit, testing off: compression factor 1 off, the reset time, mask disabled, output selection clear
        self.w(spu::MASK_COMPRESSION, MASK_COMPRESSION_FIXED | spu::MASK_COMPRESSION_OFF);
        self.w(SCU_INTERVAL, TimerTicks::from_fs(Femtoseconds(MASK_OFF_RESET_FS)).0 as u32);
        self.s.s4020 = (self.s.s4020 & !spu::SCU_MASK_ENABLE) | spu::SCU_MASK_OFF;
        self.w(spu::SCU_MASK, self.s.s4020);
        self.s.s611c &= !spu::MASK_OUTPUT_SELECT;
        self.w(spu::MASK_OUTPUT, self.s.s611c);
        // system: zoom off, AUTO, the fine-trigger enable in 0x4080 and 0x1154
        self.w4008(self.s.s4008 & !ZOOM);
    }

    fn scu(&mut self, sweep: Sweep, timebase_fs: i64) {
        self.auto(sweep, timebase_fs);
        self.s.s4080 |= FINE_TRIGGER;
        self.w(PLAY_CONTROL, self.s.s4080);
        self.w1154(self.s.s1154 | spu::FINE_TRIGGER_ENABLE);
    }

    /// The stop operation: bits 31 and 0 cleared, bit 31 to `level`, bits 31 and 2 cleared; a write each.
    fn stop_op(&mut self, level: bool) {
        self.w4004(ScuControl(self.s.fpga.s4004).clear_run());
        self.w4004(ScuControl(self.s.fpga.s4004).init(level));
        self.w4004(ScuControl(self.s.fpga.s4004).clear_init_and_play_last());
    }

    fn processing_pulse(&mut self, pulse: ProcessingPulse, on: bool) {
        self.w1000(pulse.level(self.s.fpga.s1000, on));
    }

    /// The full stop sequence.
    fn stop(&mut self) {
        for _ in 0..10 {
            if self.rd(acq::scu::STATUS) & STOP_STATUS != 0 {
                break;
            }
            self.io.sleep_us(1000);
        }
        self.stop_op(false);
        self.io.sleep_us(1);
        self.stop_op(true);
        self.io.sleep_us(1);
        for v in [self.s.s4080 & !PLAYINFO_CLEAR, self.s.s4080 | PLAYINFO_CLEAR, self.s.s4080 & !PLAYINFO_CLEAR] {
            self.s.s4080 = v;
            self.w(PLAY_CONTROL, v);
        }
        self.processing_pulse(ProcessingPulse::AcquisitionReset, true);
        self.processing_pulse(ProcessingPulse::AcquisitionReset, false);
        self.io.sleep_us(1);
        self.processing_pulse(ProcessingPulse::TransmitReset, false);
        self.processing_pulse(ProcessingPulse::TransmitReset, true);
        self.processing_pulse(ProcessingPulse::TransmitReset, false);
        self.io.sleep_us(1);
        self.stop_op(false);
        self.io.sleep_us(1);
    }

    /// The range programming of 0x400c and the frame indices, with `last` the final selection's bits set and `clear`
    /// cleared.
    fn range(&mut self, current: u32, base: u32, upper: u32, set: u32, clear: u32) {
        self.w400c((self.s.s400c | RANGE_WRITE | RANGE_SELECT) & !(RECORD_SEQUENCE | BIT26 | PLAYBACK));
        self.w(acq::scu::WINDOW[0], current);
        self.w(acq::scu::WINDOW[1], base);
        self.w(acq::scu::WINDOW[2], upper);
        self.w400c(self.s.s400c & !RANGE_WRITE);
        self.w400c((self.s.s400c | set) & !clear);
    }

    /// The dispatcher around a capture or a playback: Roll and Scan off (a write each), the operation, the mask, run.
    fn dispatch(&mut self, op: impl FnOnce(&mut Self)) {
        self.w4008(self.s.s4008 & !ROLL);
        self.w4008(self.s.s4008 & !SCAN);
        op(self);
        self.w4008((self.s.s4008 & !CHANNEL_MASK) | self.s.mask());
        self.w4004(ScuControl(self.s.fpga.s4004).run());
    }

    /// A capture of `frames` from frame index `base` (run code 2 or 3: record sequence, timeout 0, interval 0), after
    /// the status clear and the full stop.
    fn capture(&mut self, range: CaptureRange) {
        self.capture_with_trigger(range, None);
    }

    fn capture_with_trigger(&mut self, range: CaptureRange, load: Option<(TriggerLoad, i64)>) {
        let _ = self.prepare_capture(range, load, false);
    }

    /// Polls the readable-frame gate and the current and base indices every `POLL_WAIT_US` until the gate is set,
    /// for the capture armed at `base` with `frames` frames: the frames readable (at most `frames`); Err after
    /// `TRIGGER_LIMIT_US` (checked before the gate is taken), or when the base read is not `base` or the current index
    /// lies outside the armed range (a gate of another capture).
    fn poll(&mut self, range: CaptureRange) -> Result<(u32, u64), String> {
        let t0 = self.io.now_us();
        loop {
            let g = self.gate_read();
            let us = self.io.now_us().saturating_sub(t0);
            if g.0 && us <= TRIGGER_LIMIT_US {
                return Ok((Self::readable(range, g)?.unwrap_or(0), us));
            }
            if us > TRIGGER_LIMIT_US {
                return Err(format!(
                    "no frame readable within {} s of the arm (no trigger: is the signal on CH{}, and the level within \
                     it?); the acquisition stays armed",
                    TRIGGER_LIMIT_US / 1_000_000,
                    self.s.channel().index() + 1
                ));
            }
            self.io.sleep_us(POLL_WAIT_US);
        }
    }

    /// The readable-frame gate (0x4080 bit 30), then the current and the base frame index.
    fn gate_read(&mut self) -> (bool, u32, u32) {
        let gate = self.rd(PLAY_CONTROL) & GATE != 0;
        let current = self.rd(acq::scu::WINDOW[0]);
        let seen = self.rd(acq::scu::WINDOW[1]);
        (gate, current, seen)
    }

    /// The frames readable for the capture armed at `base` with `frames` from a look at the gate `(gate, current,
    /// base read)`: None while the gate is clear; Err when the base read is not `base` or the current index lies
    /// outside the armed range (a gate of another capture).
    fn readable(range: CaptureRange, (gate, current, seen): (bool, u32, u32)) -> Result<Option<u32>, String> {
        if !gate {
            return Ok(None);
        }
        let base = range.base();
        if seen != base || !range.contains(current) {
            return Err(format!(
                "the readable-frame gate is set with indices outside the armed range (base {:#x}, current {:#x}; armed \
                 {:#x} to {:#x})",
                seen, current, base, range.end()
            ));
        }
        Ok(Some(current - base + 1))
    }

    /// The full stop and the playback of frames `base` to `base + n - 1` (run code 4: bit 26 clear, bit 29 set), then
    /// one read of the n frames.
    fn read(&mut self, range: CaptureRange, points: u32) -> Result<Vec<Frame>, String> {
        let n = range.count();
        let lanes = self.s.lanes();
        let frame = PerLanePoints(points).aggregate(lanes).framed_bytes();
        let bytes = frame.read_len(n).filter(|_| points != 0).ok_or("playback frames do not fit one read")?;
        self.stop();
        self.play(range);
        let data = self.io.c2h(bytes)?;
        decode_lanes(&data, n as usize, points, lanes)
    }

    fn play(&mut self, range: CaptureRange) {
        self.dispatch(|s| {
            s.w(SCU_INTERVAL, 0);
            s.w(SCU_TIMEOUT, 0);
            s.range(range.base(), range.base(), range.end(), RANGE_SELECT | PLAYBACK, BIT26);
        });
    }
}

fn compression_word(divisor: u32) -> u32 {
    COMPRESSION_FIXED | (if divisor > 1 { spu::COMPRESSION_ENABLE } else { 0 }) | divisor
}

/// What a whole first acquisition hands back: the report, and the Single's frame with the Run's frames.
#[derive(Clone, Debug, Default)]
pub struct Acquired {
    pub single: Vec<Frame>,
    pub run: Vec<Frame>,
}

/// The first acquisition after the ADC start, from the shadows and FPGA words the start left (`shadows`, `fpga`,
/// updated as it goes) and CH4's front-end shadows `afe` (`afe_init::shadows_after` of its efuse words), at the first
/// target's horizontal setting (`FIRST_HORIZONTAL`): the start's tail, CH4's front end, the edge trigger, the
/// scope configuration (`start`, with census 4), one Single (one
/// frame from frame 0), then continuous Run until `run_frames` frames are read (each capture `View::run_frames`
/// frames, the banks alternating at the frame cap), then the stop. The report so far and the frames, or Err with the
/// reason after a failure.
pub fn run(
    io: &mut impl Io,
    cal: &Cal,
    settings: &Settings,
    shadows: &mut Shadows,
    fpga: &mut Fpga,
    afe: &[(u8, u16)],
    run_frames: usize,
    overrides: &Overrides,
) -> (Report, Result<Acquired, String>) {
    let mut seq = Seq { io, r: Report::default(), s: Scope { fpga: *fpga, ..Scope::default() } };
    let res = acquire(&mut seq, cal, settings, shadows, afe, run_frames, overrides);
    *fpga = seq.s.fpga;
    (seq.r, res)
}

/// The first target configured at the horizontal setting `h` and nothing armed: the start's tail, CH4's front
/// end, the edge trigger and the scope configuration, the same operations `run` makes before its Single (census 4 only
/// with `census`), at `h`'s view. The report, and the shadows with the view to go on from (`Scope`), or Err with the
/// reason after a failure (a horizontal setting that `view` refuses before any write). `fpga` follows the start's
/// words as `run` updates them.
#[cfg(test)]
fn start(
    io: &mut impl Io,
    cal: &Cal,
    settings: &Settings,
    h: &Horizontal,
    shadows: &mut Shadows,
    fpga: &mut Fpga,
    afe: &[(u8, u16)],
    overrides: &Overrides,
    census: bool,
) -> (Report, Result<(Scope, View), String>) {
    start_with_stray(io, cal, settings, (h, None), shadows, fpga, afe, overrides, census)
}

fn start_with_stray(
    io: &mut impl Io,
    cal: &Cal,
    settings: &Settings,
    request: (&Horizontal, Option<&StrayTable>),
    shadows: &mut Shadows,
    fpga: &mut Fpga,
    afe: &[(u8, u16)],
    overrides: &Overrides,
    census: bool,
) -> (Report, Result<(Scope, View), String>) {
    let mut seq = Seq { io, r: Report::default(), s: Scope { fpga: *fpga, ..Scope::default() } };
    let res = configure_first_target(&mut seq, cal, settings, request, shadows, afe, overrides, census);
    *fpga = seq.s.fpga;
    let s = seq.s;
    (seq.r, res.map(|v| (s, v)))
}

impl Scope {
    pub fn channel(&self) -> AnalogChannel {
        self.shape.trigger()
    }

    pub fn pair(&self) -> bool {
        self.shape.is_pair()
    }

    /// Change the edge slope with no capture armed, retaining the current trigger coupling and levels.
    fn slope(&mut self, io: &mut impl Io, slope: crate::mho::tpu::Slope) {
        self.with(io, |s| s.edge(slope));
    }

    /// One operation of the sequence over `io` from these shadows, which it updates.
    fn with<I: Io, T>(&mut self, io: &mut I, op: impl FnOnce(&mut Seq<I>) -> T) -> T {
        let mut seq = Seq { io, r: Report::default(), s: *self };
        let out = op(&mut seq);
        *self = seq.s;
        out
    }

    /// A capture of `frames` from frame index `base` (the status clear, the full stop, then the record sequence and
    /// run), as each capture of `run`.
    fn capture(&mut self, io: &mut impl Io, range: CaptureRange) {
        self.with(io, |s| s.capture(range))
    }

    /// One look at the readable-frame gate for the capture armed at `base` with `frames`: the frames readable (Some,
    /// at most `frames`), None while the gate is clear, Err for a gate with indices outside the armed range (`poll`'s
    /// check, without its wait or limit).
    fn gate<I: Io>(&mut self, io: &mut I, range: CaptureRange) -> Result<Option<u32>, String> {
        self.with(io, |s| Seq::<I>::readable(range, s.gate_read()))
    }

    /// The poll of `run`: the gate looked at every `POLL_WAIT_US` until frames are readable, Err after
    /// `TRIGGER_LIMIT_US`.
    fn poll(&mut self, io: &mut impl Io, range: CaptureRange) -> Result<(u32, u64), String> {
        self.with(io, |s| s.poll(range))
    }

    /// The full stop, the playback of frames `base` to `base + n - 1` and one read of them, as `run` reads.
    fn read(&mut self, io: &mut impl Io, range: CaptureRange, points: u32) -> Result<Vec<Frame>, String> {
        self.with(io, |s| s.read(range, points))
    }

    /// The rate cells a start took (`RateCells`): the 1 GSa/s cell where it set the high-rate control, which it does
    /// only with the input's Stray table.
    pub fn start_cells(&self) -> RateCells {
        RateCells::when(start::stray::high_control(self.fpga.adjust), true, Processing::Normal)
    }

    /// Whether these shadows are those of a stopped first target with its rising edge, as the start hands them over
    /// (`handover::parse`), each field the start owns compared alone and every other bit of its word not looked at:
    /// the SCU's run request clear (`SCU_RUN`, as the stop leaves it), the capture mask the channel's alone, engine A's
    /// route the channel's rising one with the rising pattern (`trig::EDGE_PATTERN`) and 0x1004's rising peak output,
    /// the event selectors of engines A and B clear, the edge mode (0) without the processing bypass, and the IIR word
    /// DC on the channel with the start's coefficient. Err names the field, never a word.
    pub fn check_handover(&self) -> Result<(), String> {
        let ch = self.channel().index() as u32;
        let a = 2 * ch;
        let iir = trig::iir(trig::IIR_DC, ch, trig::IIR_COEFFICIENT);
        let checks = [
            (self.fpga.s4004 & SCU_RUN == 0, "the SCU's run request is not clear (the acquisition is not stopped)"),
            (self.s4008 & CHANNEL_MASK == self.mask(), "the capture mask is not of the selected channel(s)"),
            (self.lanes() == 1 || self.fpga.adjust & start::OFFSET_BYPASS == 0, "the grouped correction bypass is set"),
            (
                self.s201c & trig::SOURCE == trig::source(a, trig::BANK_A_QUALIFIER, a + 1, trig::BANK_B_QUALIFIER),
                "the rising trigger route is not of the selected channel",
            ),
            (self.s201c & trig::PATTERN == trig::EDGE_PATTERN, "engine A's pattern is not the rising edge's"),
            (self.s1004 & spu::TRIGGER_PEAK_RISING != 0, "the trigger's peak output is not the rising edge's"),
            (self.s201c & trig::EVENT == 0, "engine A's event selector is not clear"),
            (self.s2034 & trig::EVENT == 0, "engine B's event selector is not clear"),
            (self.s205c & trig::TRIGGER_MODE == 0, "the trigger mode is not the edge"),
            (self.s205c & trig::FORCE == 0, "the FORCE request is set"),
            (self.s205c & trig::PROCESSING_BYPASS == 0, "the trigger processing bypass is set"),
            (self.s208c & !trig::IIR_KEEP == iir, "the trigger's IIR word is not DC on the selected channel"),
        ];
        match checks.into_iter().find(|c| !c.0) {
            Some((_, why)) => Err(why.into()),
            None => Ok(()),
        }
    }

    /// The sweep: AUTO's enable (0x226c bit 0) and its interval and timeout at the view `v`'s time base, as the
    /// configuration writes them before an arm.
    fn sweep(&mut self, io: &mut impl Io, sweep: Sweep, v: &View) {
        self.with(io, |s| s.auto(sweep, v.h.timebase_fs))
    }

    /// CH4's horizontal setting `h` (time base, depth and position) on the configured board, as a configuration
    /// pass writes it: the scope configuration of a start at `h` without the ADC channel mode (the channel mask does
    /// not change) and census 4: the acquisition, the horizontal words, the waveform gain `w` (the board's, `wpu_of` of
    /// the setting on it), the mask unit off and the system words, then AUTO's enable for `sweep` with the timers of
    /// the new time base and the fine-trigger enable; the lane filter flags of the setting's `band`, the lane
    /// inversion flags as the start set them in the shadow of 0x1004. Nothing is written when `view` refuses `h` or
    /// the shadow of 0x1000 holds bit 8 or a bit the start does not own (`check_before`). Call it with no capture
    /// armed. The view of `h`, to capture and read with from then on (its frame cap and frames per capture change with
    /// the depth: the next capture starts at bank 0), or Err with the reason.
    #[cfg(test)]
    fn horizontal(
        &mut self,
        io: &mut impl Io,
        h: &Horizontal,
        w: &Wpu,
        band: Band,
        sweep: Sweep,
    ) -> Result<View, String> {
        self.horizontal_for(io, h, (*w, band), None, sweep)
    }

    #[cfg(test)]
    fn horizontal_for(
        &mut self,
        io: &mut impl Io,
        h: &Horizontal,
        first: Wave,
        second: Option<Wave>,
        sweep: Sweep,
    ) -> Result<View, String> {
        self.horizontal_for_mode(io, (h, Processing::Normal), first, second, sweep)
    }

    /// CH4's offset `s.offset_nv` at the configured scale, as the application ends: the DAC code
    /// (`OffsetDac::code`) to CH4's `OFFSET_DAC` in a bracket of 0x1000 bit 8 of its own; then CH4's level pairs again
    /// for `s.level_nv` (`levels`, with the waveform gain's effective gain `gain`), since their codes are composed from
    /// the offset. Nothing is written when `s` is outside its limits (`check_settings` with the DAC's limit), its scale
    /// is not the DAC record's or bit 8 is set. Call it with no capture armed: 0x1000 is the acquisition's word too.
    /// The DAC code, or Err with the reason: after a failed DAC write the bracket is closed again (0x1000 as before the
    /// change) and no level is written, and the caller stops the board.
    #[cfg(test)]
    fn set_offset(&mut self, io: &mut impl Io, dac: &OffsetDac, gain: f64, s: &Settings) -> Result<u16, String> {
        if dac.key != s.vertical.scale_nv {
            return Err("the offset DAC's record is not of the setting's scale".into());
        }
        self.edge_filter.coupling.check(s, dac.limit_nv())?;
        let code = dac.code(s.offset_nv);
        let (a, b) = self.edge_filter.levels(s, gain).words();
        self.with(io, |q| {
            q.bracketed(&[AfeOp::Bracket(true), AfeOp::Write(OFFSET_DAC, code), AfeOp::Bracket(false)])?;
            q.levels(a, b);
            Ok(code)
        })
    }

    /// The trigger level `s.level_nv` at the offset `s.offset_nv`: CH4's level pairs (`levels`, with the effective gain
    /// `gain`). Nothing is written when `s` is outside its limits
    /// (`check_settings` with `limit_nv`). The words written.
    #[cfg(test)]
    fn set_level(&mut self, io: &mut impl Io, gain: f64, limit_nv: i64, s: &Settings) -> Result<(u32, u32), String> {
        self.edge_filter.coupling.check(s, limit_nv)?;
        let (a, b) = self.edge_filter.levels(s, gain).words();
        self.with(io, |q| q.levels(a, b));
        Ok((a, b))
    }

    /// CH4's vertical setting from `from` (configured on the board, with its calibration inputs `from_cal`) to `to`
    /// (`to_cal`, `Book::cal` of its vertical setting), with CH4's front-end shadows `afe` (updated when it succeeds),
    ///: with another scale or bandwidth the range application of the new record
    /// (`afe_range`; the filter triplet first with another bandwidth) with the offset DAC's code; with the offset alone
    /// the DAC code in its bracket; with another coupling register 7's coupling bit (`coupling_op`, nothing for GND);
    /// the waveform gain's words when they differ (`wpu_of`: another record's gain, GND entered or left, GND's offset
    /// word); with another bandwidth 0x1004's lane filter flags; then CH4's level pairs (`levels`) with the new
    /// effective gain, when the DAC was written (their codes hold the offset, as `set_offset` writes them) or their
    /// words differ. During a range application the DAC holds the previous record's code until the application's own
    /// DAC bracket, re-sending the offset after the range. Nothing is written when `to` is
    /// outside its limits (`check_settings` with `to_cal`'s offset limit), `to_cal` is not the record of `to`'s scale
    /// and bandwidth, the range application refuses or a front-end write would be refused by `check_before` (bit 8 of
    /// 0x1000 set among them). Call it with no capture armed. Err with the reason: after a failed front-end write or
    /// gear line the bracket is closed again, nothing more is written, and the caller stops the board.
    #[cfg(test)]
    fn change(
        &mut self,
        io: &mut impl Io,
        afe: &mut [u16; 0x40],
        (from, from_cal): (&Settings, &Cal),
        (to, to_cal): (&Settings, &Cal),
    ) -> Result<(), String> {
        self.change_channel(io, self.channel(), afe, (from, from_cal), (to, to_cal))
    }

    /// As `change`, for one of the configured inputs. Pair writes preserve the other input's vertical words.
    #[cfg(test)]
    fn change_channel(
        &mut self,
        io: &mut impl Io,
        channel: SingleChannel,
        afe: &mut [u16; 0x40],
        (from, from_cal): (&Settings, &Cal),
        (to, to_cal): (&Settings, &Cal),
    ) -> Result<(), String> {
        let filter = if channel == self.channel() { self.edge_filter } else { EdgeFilter::default() };
        self.change_channel_filtered(io, channel, afe, (from, from_cal), (to, to_cal, filter))
    }

    /// Apply a vertical change to the physical input that owns the AFE shadow.
    fn change_input(
        &mut self,
        io: &mut impl Io,
        afe: &mut AfeShadow,
        from: (&Settings, &Cal),
        to: (&Settings, &Cal, EdgeFilter),
    ) -> Result<(), String> {
        self.change_channel_filtered(io, afe.channel, &mut afe.words, from, to)
    }

    /// Apply a vertical change in the destination trigger's coordinates. The caller follows with the trigger update
    /// if its source or filter changed; it alone refreshes the comparator words in that case.
    fn change_channel_filtered(
        &mut self,
        io: &mut impl Io,
        channel: SingleChannel,
        afe: &mut [u16; 0x40],
        (from, from_cal): (&Settings, &Cal),
        (to, to_cal, filter): (&Settings, &Cal, EdgeFilter),
    ) -> Result<(), String> {
        let lane = self
            .shape
            .wire_lane(channel)
            .filter(|_| from_cal.selection.channel == channel.index() && to_cal.selection.channel == channel.index());
        let Some(lane) = lane else {
            return Err("the calibration inputs are not of the configured channel".into());
        };
        let (vf, vt) = (from.vertical, to.vertical);
        let mut s = *afe;
        let ops = input::prepare(&self.fpga, &mut s, Some(from), to, to_cal, filter)?;
        let w_from = wpu_of(from_cal.record.gain, vf.coupling, from.offset_nv, vf.scale_nv);
        let w_to = wpu_of(to_cal.record.gain, vt.coupling, to.offset_nv, vt.scale_nv);
        let (a, b) = filter.levels(to, w_to.effective).words();
        let dac_written = ops.iter().any(|o| matches!(o, AfeOp::Write(OFFSET_DAC, _)));
        let old_filter = if channel == self.channel() { self.edge_filter } else { EdgeFilter::default() };
        let level_words =
            filter == old_filter && (dac_written || (a, b) != filter.levels(from, w_from.effective).words());
        self.with(io, |q| {
            q.bracketed_for(channel, &ops)?;
            if (w_from.code, w_from.gain_word, w_from.offset_word) != (w_to.code, w_to.gain_word, w_to.offset_word) {
                if q.s.lanes() != 1 {
                    q.grouped_coarse_gain(lane, &w_to);
                    for (regs, word) in [
                        (spu::MAIN_GAINS, w_to.gain_word),
                        (spu::MAIN_OFFSETS, w_to.offset_word),
                        (spu::ZOOM_GAINS, w_to.gain_word),
                        (spu::ZOOM_OFFSETS, w_to.offset_word),
                    ] {
                        q.w(regs[lane], word);
                        if q.s.pair() {
                            q.w(regs[lane + 2], word);
                        }
                    }
                } else {
                    q.wpu(&w_to);
                }
            }
            if vf.band != vt.band {
                let mask = q.s.filter_mask(lane);
                q.w1004((q.s.s1004 & !mask) | (filter_flags(vt.band) & mask));
            }
            if level_words {
                q.levels_for(channel, a, b);
            }
            Ok::<(), String>(())
        })?;
        *afe = s;
        Ok(())
    }
}

#[cfg(test)]
mod peak_tests {
    use super::*;

    #[test]
    fn peak_delay_and_mode_follow_the_rate_and_restore_normal() {
        let w = (wpu(1.0), Band::Full);
        for pair in [false, true] {
            for (timebase_fs, depth, rate, normal, peak_code) in [
                (2_000_000_000, 10_000, 500_000_000, 6, if pair { 7 } else { 9 }),
                (200_000_000_000, 10_000, 5_000_000, 13, 15),
            ] {
                let mut board = super::tests::Board::default();
                let mut scope = Scope { shape: test_shape(pair, SingleChannel::Ch4), ..Scope::default() };
                let h = Horizontal { timebase_fs, depth, ..FIRST_HORIZONTAL };
                for peak in [false, true, false] {
                    let processing = if peak { Processing::Peak } else { Processing::Normal };
                    let v = scope
                        .horizontal_for_mode(&mut board, (&h, processing), w, pair.then_some(w), Sweep::Auto)
                        .unwrap();
                    assert_eq!(v.rate, rate);
                    let mode = super::tests::writes_to(&board, 0x1004).pop().unwrap();
                    assert_eq!(mode & (spu::MODE_UNNAMED | spu::PEAK | spu::AVERAGE), u32::from(peak) << 1);
                    let delay = super::tests::writes_to(&board, 0x1328).pop().unwrap();
                    assert_eq!(delay, 0x10000 | (if peak { peak_code } else { normal }) << 4);
                    assert_eq!(frame_bytes(v.points, scope.lanes()), 16 + (2 * v.points * scope.lanes()) as usize);
                }
            }
        }
    }

    #[test]
    fn pairs_stay_in_each_lane_and_frame() {
        let mut bytes = Vec::new();
        for words in [[1u16, 11, 2, 12, 3, 13, 4, 14], [21, 31, 22, 32, 23, 33, 24, 34]] {
            bytes.extend([0u8; 16]);
            bytes.extend(words.into_iter().flat_map(u16::to_le_bytes));
        }
        let frames = decode_lanes(&bytes, 2, 4, 2).unwrap();
        assert_eq!(frames[0].pair_codes(), [vec![1, 2, 3, 4], vec![11, 12, 13, 14]]);
        assert_eq!(frames[1].pair_codes(), [vec![21, 22, 23, 24], vec![31, 32, 33, 34]]);
        bytes.pop();
        assert!(decode_lanes(&bytes, 2, 4, 2).is_err());
    }
}

/// The checked first target's inputs: the calibration inputs of the setting's scale and bandwidth, the coupling DC
/// (the start configures the front end with the image's DC bit; AC and GND are a later change), the setting within
/// its limits.
fn check_start(cal: &Cal, s: &Settings) -> Result<(), String> {
    let v = s.vertical;
    if cal.selection.key_nv != v.scale_nv || (cal.selection.selector == 2) != (v.band == Band::Limit20) {
        return Err("the calibration inputs are not of the setting's scale and bandwidth".into());
    }
    if v.coupling != Coupling::Dc {
        return Err("the start configures DC coupling; AC and GND are a change after it".into());
    }
    cal.check_gain(v.coupling)?;
    check_settings(s, cal.offset_limit_nv())
}

fn configure_first_target<I: Io>(
    seq: &mut Seq<I>,
    cal: &Cal,
    settings: &Settings,
    (h, table): (&Horizontal, Option<&StrayTable>),
    shadows: &mut Shadows,
    afe: &[(u8, u16)],
    overrides: &Overrides,
    census: bool,
) -> Result<View, String> {
    let channel = SingleChannel::from_index(cal.selection.channel)?;
    let adc = cal.single_adc(channel)?;
    seq.s.shape = AcquisitionShape::Single(channel);
    seq.r.channel = channel;
    // the 1 GSa/s cell only with the Stray table to apply it
    let v = view_at(h, LaneMode::Single, Processing::Normal, RateCells { high: table.is_some() })?;
    check_start(cal, settings)?;
    let stray = single_stray(&v, channel, settings.vertical, table)?;
    let w = wpu(cal.record.gain);
    let dac = OffsetDac::of(cal).code(settings.offset_nv);
    let levels = levels(settings, w.effective);
    seq.r.wpu = Some(w);
    seq.r.dac = dac;
    seq.r.levels = levels;
    let mut s = [0u16; 0x40];
    for &(reg, word) in afe {
        if let Some(x) = s.get_mut(reg as usize) {
            *x = word;
        }
    }
    let ops = afe_input_with(&mut s, cal, dac, overrides)?;
    seq.r.overrides = overrides.writes();
    seq.r.afe_input = [6u8, 7].into_iter().chain(0x20..=0x37).map(|r| (r, s[r as usize])).collect();
    check_before(&seq.s.fpga, &ops)?;
    seq.tail();
    seq.bracketed(&ops)?;
    seq.trigger(levels.0, levels.1, settings.sweep, h.timebase_fs);
    seq.single_adc(shadows, adc, census, stray.as_ref())?;
    let inversion = if seq.r.hw_version == spu::INVERTING_VERSION { 0xf } else { 0 };
    seq.configure_view(&v, [Some((w, settings.vertical.band)), None, None, None], inversion, stray.as_ref());
    seq.scu(settings.sweep, h.timebase_fs);
    Ok(v)
}

fn acquire<I: Io>(
    seq: &mut Seq<I>,
    cal: &Cal,
    settings: &Settings,
    shadows: &mut Shadows,
    afe: &[(u8, u16)],
    run_frames: usize,
    overrides: &Overrides,
) -> Result<Acquired, String> {
    let v = configure_first_target(seq, cal, settings, (&FIRST_HORIZONTAL, None), shadows, afe, overrides, true)?;
    // Single: one frame from frame 0
    let range = CaptureRange::new(v.cap, 0, NonZeroU32::MIN)?;
    seq.capture(range);
    let (n, us) = seq.poll(range)?;
    seq.r.captures.push((1, n, us));
    let single = seq.read(range.prefix(n)?, v.points)?;
    // Run: captures of `run_frames` frames, the banks alternating
    let mut run = Vec::new();
    let mut bank = 0;
    while run.len() < run_frames {
        let base = if bank == 0 { 0 } else { v.cap };
        let range = CaptureRange::new(v.cap, base, NonZeroU32::new(v.run_frames).ok_or("empty capture")?)?;
        seq.capture(range);
        let (n, us) = seq.poll(range)?;
        seq.r.captures.push((v.run_frames, n, us));
        run.extend(seq.read(range.prefix(n)?, v.points)?);
        bank ^= 1;
    }
    run.truncate(run_frames);
    seq.stop();
    Ok(Acquired { single, run })
}

/// The bits of 0x1000 the start's owner may have set (`adc_start`: resets, synchronization, memory resets,
/// preprocessing reset, the preprocessing-valid control).
pub const OWNED_1000: u32 = 0x0000_013f;

/// The checks before the first write: the 0x1000 shadow the start left holds only owned bits and bit 8 clear; every
/// front-end write (bench overrides on any chip included) is to a register of the image or registers 6 and 7, none
/// selects an efuse read or a fuse type (0x2a bit 9, 0x2b bit 12 and bits 9:8: the efuse is permanent), and none leaves
/// 0x2e's filter code [5:0] at 0 (no filter path: the input does not reach the ADC, `afe_init::Triplet`).
pub fn check_before(fpga: &Fpga, ops: &[AfeOp]) -> Result<(), String> {
    if fpga.s1000 & !OWNED_1000 != 0 || fpga.s1000 & BRACKET != 0 {
        return Err(format!(
            "the 0x1000 shadow {:#x} holds bits the start does not own or bit 8; nothing written",
            fpga.s1000
        ));
    }
    for op in ops {
        if let AfeOp::Write(reg, v) | AfeOp::WriteChip(_, reg, v) = *op {
            let bad = match reg {
                0x2a => v & afe_init::A_READ_CLEAR != 0,
                0x2b => v & (afe_init::B_READ_CLEAR | afe_init::FUSE_TYPE) != 0,
                0x06 | 0x07 | 0x20..=0x37 => false,
                _ => true,
            };
            if bad {
                return Err(format!(
                    "a front-end write of register {:#04x} would select an efuse read or reach a register outside the image; \
                     nothing written",
                    reg
                ));
            }
            if reg == afe_init::FILTER_REG && v & afe_init::FILTER_PATH == 0 {
                return Err(
                    "a front-end write of register 0x2e would select no filter path (bits 5:0 at 0: the input would not reach \
                     the ADC); nothing written"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

/// The report's lines for the log: counts, and with `values` the words derived from the unit's calibration (the
/// waveform gain and offset words, the DAC code, the trigger's level words).
pub fn report_lines(r: &Report, values: bool) -> Vec<String> {
    let mut out = vec![format!(
        "{} FPGA writes and {} FPGA reads, {} writes to CH{}'s front end; hardware-version word {:#x}",
        r.fpga_writes,
        r.fpga_reads,
        r.afe_writes,
        r.channel.index() + 1,
        r.hw_version
    )];
    if let Some(m) = &r.mode3 {
        out.push(format!(
            "ADC channel mode {}: {} ADC writes and {} reads through the bridge; clock delay read back {}",
            r.channel.index(),
            m.adc_writes,
            m.adc_reads,
            if m.clock_delay.iter().all(Option::is_some) { "on both ADCs" } else { "not on both" }
        ));
    }
    if let Some(w) = r.wpu {
        out.push(if values {
            format!(
                "waveform gain applied: ADC gain code {}, gain word {:#010x}, offset word {:#010x}, effective gain {}",
                w.code, w.gain_word, w.offset_word, w.effective
            )
        } else {
            "waveform gain applied (its words only with --values)".into()
        });
    }
    if values {
        out.push(format!(
            "offset DAC code {:#06x}; trigger level words {:#010x} (bank A) {:#010x} (bank B)",
            r.dac, r.levels.0, r.levels.1
        ));
    }
    for (k, (asked, got, us)) in r.captures.iter().enumerate() {
        out.push(format!("capture {}: {} of {} frame(s) readable {} ms after the arm", k + 1, got, asked, us / 1000));
    }
    out
}

/// The CH4 front-end shadows after the set-up with efuse words `words`
/// (`afe_init::shadows_after`), as `run` takes them.
pub fn afe_shadows(words: &[u16; 6]) -> Vec<(u8, u16)> {
    afe_init::shadows_after(words)
}

#[cfg(test)]
mod tests {
    mod high_rate;
    mod roll;
    mod transition;
    const CHANNEL: usize = 3; // physical input of the CH4 bench fixture
    const PAIR_MASK: u32 = 0b1001; // CH1 and CH4 fixture
    use super::*;
    use crate::dho::afe::Rec;
    use crate::dho::bus::Bus;
    use crate::mho::calfiles;

    // Break it catches: a formula of the setting changed (rate, depth, allocation, bank cap, frame budget, pre and
    // post, the windows' operands), the transmit count rounded down, the delay table's default lost.
    #[test]
    fn the_view_of_the_first_target_is_the_formulas() {
        let v = view(&FIRST_HORIZONTAL).unwrap();
        assert_eq!((v.rate, v.dt), (5_000_000, 200_000_000));
        assert_eq!((v.memory_start, v.memory_length, v.points), (0, 10_000, 10_000));
        assert_eq!((v.pre, v.post, v.post_fine), (5000, 5000, 0));
        assert_eq!((v.q, v.cap, v.run_frames), (512, 30_720, 9));
        assert_eq!(frame_bytes(v.points, LANES), 20_016);
        assert_eq!((tx8(10_000), tx8(10_001)), (10_000, 10_008));
        assert_eq!(delay_code(v.rate), 13);
        assert_eq!(250_000_000 / v.rate, 50, "0x10d8");
        assert_eq!(auto_ticks(TIMEBASE_FS, HOLDOFF_FS), (0x1312d0, 0x2faf080), "5 ms and 200 ms");
        // other worked examples of the same formulas
        assert_eq!(allocation(1000, 1), 64);
        assert_eq!(allocation(1000, 2), 128);
        assert_eq!(allocation(50_000_000, 1), 1_562_624);
        assert_eq!(frame_cap(0x00f0_0000), 1);
        assert_eq!(frame_cap(0x00f8_0000), 1);
        assert_eq!(run_frames(2_000_000, 2_000_000_000, 10_000, 1, 30_720), 100, "CH4 at 2 µs/div");
        assert_eq!(rate(10_000, 2_000_000_000), 500_000_000);
    }

    // Break it catches: the residuals rebased on another channel than the master source, the coarse quantum, the
    // channel-delay base, the fine code's 7 dt term.
    #[test]
    fn the_delays_of_ch4_are_the_formulas() {
        let (coarse, residual) = single_residuals(SingleChannel::Ch4);
        assert_eq!(coarse, [0; 4]);
        assert_eq!(residual, [750_000, 250_000, 500_000, 0]);
        assert_eq!(channel_delay_code(coarse[CHANNEL]), 480);
        assert_eq!(fine_code(&view(&FIRST_HORIZONTAL).unwrap(), residual[CHANNEL]), 7);
    }

    // Break it catches: the gain code's threshold, the effective gain halved at code 1, the offset word from the capped
    // gain's truncation, the packer's byte (worked examples).
    #[test]
    fn the_waveform_words_are_the_formulas() {
        let w = wpu(1.5);
        assert_eq!((w.code, w.gain_word, w.offset_word), (1, 0x600, 0xffff_c000));
        let w = wpu(1.25);
        assert_eq!((w.gain_word, w.offset_word), (0x500, 0xffff_e000));
        let w = wpu(3.0);
        assert_eq!((w.code, w.effective), (2, 1.5));
        assert_eq!(wpu(2000.0).gain_word, 508 * 1024, "capped at 508");
        assert_eq!((coarse_gain_word(1), coarse_gain_word(2)), (0x5555_5555, 0xaaaa_aaaa));
        assert_eq!(increment(50_000_000).to_bits(), 0x36df_b23b);
        assert_eq!(increment(100_000_000).to_bits(), 0x375f_b23b);
        assert_eq!(ground(0, SCALE_NV), 32768);
        assert_eq!(ground(-150_000_000, SCALE_NV), 32768 - 22_500);
        let v = volts(&[40268, 32768], 32768, increment(100_000_000));
        assert_eq!(v, [0.1f32, 0.0]);
    }

    // Break it catches: the DAC's zero not clamped as a signed value, the offset's sign, the key ratio dropped.
    #[test]
    fn the_offset_dac_code_is_the_formulas() {
        assert_eq!(offset_dac(SCALE_NV, SCALE_NV, 0, 50_000, 1e-4), 50_000);
        assert_eq!(offset_dac(SCALE_NV, SCALE_NV, 0, -5, 1e-4), 0);
        assert_eq!(offset_dac(SCALE_NV, SCALE_NV, 0, 70_000, 1e-4), 65_535);
        assert_eq!(offset_dac(SCALE_NV, SCALE_NV, -150_000_000, 30_000, 1e-4), 31_500);
        assert_eq!(offset_dac(SCALE_NV, SCALE_NV, -150_000_000, 30_000, -1e-4), 28_500, "a negative coefficient");
        assert_eq!(offset_dac(2 * SCALE_NV, SCALE_NV, -100_000_000, 30_000, 1e-4), 32_000, "the key ratio");
    }

    // Break it catches: the noise width in binary64 (15000000), the banks' directions swapped, the gain not divided,
    // a negative code wrapped instead of saturated (worked examples).
    #[test]
    fn the_trigger_levels_are_the_formulas() {
        let d = noise_delta(SCALE_NV, NOISE_OFF_DIV);
        assert_eq!(d, 15_000_001);
        assert_eq!(level_words(0, d, SCALE_NV, 1.0).words(), (0x7735_8000, 0x8000_88ca));
        assert_eq!(level_words(0, d, SCALE_NV, 1.01816).words(), (0x775e_8000, 0x8000_88a1));
        assert_eq!(level_code(-1_000_000_000, SCALE_NV, 1.0).word, 1, "saturated at 0, then 1");
        assert_eq!(level_code(1_000_000_000, SCALE_NV, 1.0).word, 65_534);
    }

    /// OOS's front-end image after a set-up with made-up efuse words, as the bring-up leaves CH4.
    fn shadows() -> [u16; 0x40] {
        let mut s = [0u16; 0x40];
        for (r, w) in afe_shadows(&[1, 2, 3, 4, 5, 6]) {
            s[r as usize] = w;
        }
        s
    }

    fn rec(g: [i32; 8]) -> Rec {
        Rec { key: SCALE_NV, g, gain: 1.25, zero: 30_000, last: 0 }
    }

    fn test_cal() -> Cal {
        Cal {
            selection: calfiles::select(17, false, CHANNEL, SCALE_NV).unwrap(),
            record: rec([0, 1, 1, 1, 0, 3, 0, 0]),
            lsb: 1e-4,
            zero: [1, 0x155, 0x2a, 0x11, 0x22, 0x33, 0x44],
            bandwidth: [0x123, 0x0ff, 0, 0, 0],
            adc: ChannelAdc::Single(SingleMode::fixture(SingleChannel::Ch4, test_adc_fields())),
        }
    }

    fn test_adc_fields() -> start::Mode0 {
        start::Mode0 {
            offsets: [5; 16],
            gains: [-3; 16],
            clocks: [90; 8],
            refs: [20, 21],
            delay: [400, 2, 0, 0],
            fine_gain: [2; 16],
        }
    }

    // Break it catches: the triplet inside the bracket, a range update in another order or with other fields (the
    // range application for input 0, VGA 1, ATT 1, SGA 1, SGAR 0, MUX 3, MUXR 0), the gear before the range, a
    // correction field of another width, the offset DAC in the range's bracket; the totals 26 writes, one gear, four
    // brackets.
    #[test]
    fn the_front_end_application_is_the_required_order() {
        let mut s = shadows();
        let before = s;
        let ops = afe_input(&mut s, &test_cal(), 0x7654).unwrap();
        let writes: Vec<(u8, u16)> =
            ops.iter().filter_map(|o| if let AfeOp::Write(r, v) = o { Some((*r, *v)) } else { None }).collect();
        assert_eq!(writes.len(), 26);
        assert_eq!(ops.iter().filter(|o| matches!(o, AfeOp::Bracket(_))).count(), 4);
        assert_eq!(ops[1], AfeOp::Bracket(true), "the triplet first, outside the bracket");
        assert_eq!(ops[19], AfeOp::Gear(0), "after the 17 range updates");
        let table: [(u8, u16, u16); 17] = [
            (0x2f, 0x0001, 0),
            (0x2c, 0, 0xcc00),
            (0x2d, 0, 0xc000),
            (0x23, 0x3800, 0x1000),
            (0x29, 0x0300, 0x0200),
            (0x2a, 0xf000, 0x2000),
            (0x07, 0x6000, 0x4000),
            (0x23, 0x3800, 0x2800),
            (0x07, 0x6000, 0x4000),
            (0x29, 0x0300, 0x0100),
            (0x29, 0x00c0, 0x0040),
            (0x07, 0x6000, 0x4000),
            (0x2a, 0x3000, 0x1000),
            (0x2a, 0xc000, 0),
            (0x2e, 0x3800, 0x1800),
            (0x2e, 0xc000, 0),
            (0x2b, 0, 0x4c00),
        ];
        let mut shadow = before;
        shadow[0x2e] = (shadow[0x2e] & !0x06ff) | 0x06cb; // the class's triplet 3, 3, 11
        assert_eq!(writes[0], (0x2e, shadow[0x2e]));
        for (k, (reg, clear, set)) in table.iter().enumerate() {
            shadow[*reg as usize] = (shadow[*reg as usize] & !clear) | set;
            assert_eq!(writes[1 + k], (*reg, shadow[*reg as usize]), "range update {}", k + 1);
        }
        let corr: Vec<u8> = writes[18..25].iter().map(|w| w.0).collect();
        assert_eq!(corr, [0x23, 0x29, 0x35, 0x27, 0x06, 0x24, 0x25]);
        assert_eq!(writes[18].1 & 0x07ff, 1 << 10 | 0x155);
        assert_eq!(writes[19].1 >> 10, 0x2a >> 3);
        assert_eq!(writes[20].1 >> 9 & 7, 0x2a & 7);
        assert_eq!(writes[21].1 & 0x7f7f, 0x11 << 8 | 0x22);
        assert_eq!(writes[22].1 & 0x7f7f, 0x33 | 0x44 << 8);
        assert_eq!((writes[23].1 & 0x3ff, writes[24].1 & 0x3ff), (0x123, 0x0ff));
        assert_eq!(writes[25], (0x28, 0x7654));
        assert_eq!(
            ops[ops.len() - 4..],
            [AfeOp::Bracket(false), AfeOp::Bracket(true), AfeOp::Write(0x28, 0x7654), AfeOp::Bracket(false)]
        );
        assert_eq!(s[0x27] & 0x8080, 0x8080, "the DAC enable kept");
        let mut bad = shadows();
        bad[7] |= 1 << 13;
        assert!(afe_input(&mut bad, &test_cal(), 0).is_err());
        // the efuse is permanent (S3's gate): no write of the application selects a read or a fuse type
        for (reg, v) in &writes {
            match reg {
                0x2a => assert_eq!(v & afe_init::A_READ_CLEAR, 0, "0x2a bit 9"),
                0x2b => assert_eq!(v & (afe_init::B_READ_CLEAR | afe_init::FUSE_TYPE), 0, "0x2b bit 12, bits 9:8"),
                _ => {}
            }
        }
        assert!(writes.iter().all(|w| (0x06..=0x07).contains(&w.0) || (0x20..=0x37).contains(&w.0)));
    }

    fn cal_with(g: [i32; 7], key: i64, zero: [u32; 7], bandwidth: [u32; 5]) -> Cal {
        let mut c = test_cal();
        c.record = Rec { key, g: [g[0], g[1], g[2], g[3], g[4], g[5], g[6], 0], gain: 1.25, zero: 30_000, last: 0 };
        c.selection.key_nv = key;
        (c.zero, c.bandwidth) = (zero, bandwidth);
        c
    }

    fn writes_of(ops: &[AfeOp]) -> Vec<(u8, u16)> {
        ops.iter().filter_map(|o| if let AfeOp::Write(r, v) = o { Some((*r, *v)) } else { None }).collect()
    }

    // Break it catches: the input-gain step of inputs 1 to 3 without its 0x20 write or with another code (0x20 bits 2:0
    // 0/4/6, bits 15:13 = 5 for input 1 only, then 0x23 bits 13:11 = 2), register 7's mode left at 0x4000 for them, the
    // gear of another input gain, the zero group of another pairing or written into the input-0 registers, a bandwidth
    // field of another place or the file's MHF low trim instead of the fixed code, the writes counted otherwise (28 for
    // input 1 / VGA 2 when programming 100 mV/div, 25 for input 0 / VGA 0 without the triplet).
    #[test]
    fn each_input_gain_path_takes_its_range_words() {
        let zero = [1, 0x368, 0, 0x51, 0, 0x1f, 0];
        let bw = [0, 3, 15, 0x7f, 0];
        let c = cal_with([1, 2, 2, 3, 0, 3, 0], 100_000_000, zero, bw);
        let mut s = shadows();
        let before = s;
        let ops = afe_range(&mut s, &c, 0x7fdf, true).unwrap();
        let w = writes_of(&ops);
        assert_eq!(w.len(), 28);
        let regs: Vec<u8> = w.iter().map(|x| x.0).collect();
        assert_eq!(
            regs,
            [
                0x2e, 0x2f, 0x2c, 0x2d, 0x23, 0x29, 0x2a, 0x07, 0x20, 0x23, 0x07, 0x29, 0x29, 0x07, 0x2a, 0x2a, 0x2e,
                0x2e, 0x2b, 0x26, 0x27, 0x06, 0x22, 0x20, 0x21, 0x21, 0x21, 0x28
            ]
        );
        assert!(ops.contains(&AfeOp::Gear(4)), "input gain 1: gear 4");
        assert_eq!(w[8].1, (before[0x20] & !0xe007) | 0xa000, "0x20: input 1's code");
        assert_eq!(w[9].1 >> 11 & 7, 2, "0x23: inputs 1 to 3");
        assert_eq!(s[7] & 0x6000, 0, "the last mode write: SGA 3");
        let modes: Vec<u16> = w.iter().filter(|x| x.0 == 7).map(|x| x.1 & 0x6000).collect();
        assert_eq!(modes, [0, 0, 0], "input gain 1, VGA 2, SGA 3: mode 0 each");
        let mut s = shadows();
        let ops = afe_range(&mut s, &cal_with([1, 2, 2, 1, 0, 3, 0], 100_000_000, zero, bw), 0, false).unwrap();
        let modes: Vec<u16> = writes_of(&ops).iter().filter(|x| x.0 == 7).map(|x| x.1 & 0x6000).collect();
        assert_eq!(modes, [0, 0, 0x4000], "input gain 1, VGA 2, then SGA 1");
        assert_eq!(w[19].1 & 0x07ff, 1 << 10 | 0x368);
        assert_eq!((w[20].1 & 0x7f7f, w[21].1 & 0x7f7f), (0x51, 0x1f << 8));
        assert_eq!(w[22].1 >> 8, 0);
        assert_eq!(w[23].1 >> 4 & 7, 3);
        assert_eq!(w[26].1, 15 << 7 | MHF_LOW_TRIM, "0x0791 then 0x07f3: the three fields fill the word");
        assert_eq!(w[24].1 >> 7 & 0x1f, 15);
        assert_eq!(w[25].1 & 0x7f, 0x73, "the fixed code, not the file's 0x7f");
        assert_eq!((s[0x24], s[0x25], s[0x35]), (before[0x24], before[0x25], before[0x35]), "input 0's registers kept");
        // input 3: gear 1, 0x20 bits 2:0 = 6 with bits 15:13 kept
        let c = cal_with([3, 2, 0, 3, 0, 3, 0], 5_000_000_000, zero, bw);
        let mut s = shadows();
        s[0x20] |= 0x6000;
        let ops = afe_range(&mut s, &c, 0x8000, false).unwrap();
        assert!(
            ops.contains(&AfeOp::Gear(1))
                && !writes_of(&ops).iter().any(|w| w.0 == 0x2e && w.1 & 0x06ff != s[0x2e] & 0x06ff)
        );
        assert_eq!(s[0x20] & 0xe007, 0x6006);
        assert_eq!(ops[0], AfeOp::Bracket(true), "no triplet");
        // input 2: gear 0, 0x20 bits 2:0 = 4
        let mut s = shadows();
        let ops = afe_range(&mut s, &cal_with([2, 2, 0, 3, 0, 3, 0], 500_000_000, zero, bw), 0x8000, false).unwrap();
        assert!(ops.contains(&AfeOp::Gear(0)));
        assert_eq!(s[0x20] & 7, 4);
        // input 0 / VGA 0: the first stage in 0x23, the VGA code in 0x35 bits 8:0, then SGA and MUX
        let c = cal_with(
            [0, 0, 0, 0, 0, 3, 0],
            2_000_000,
            [0, 0x155, 0x1ab, 0x11, 0x22, 0x33, 0x44],
            [0x12, 0x34, 0, 0, 0],
        );
        let mut s = shadows();
        let ops = afe_range(&mut s, &c, 0x8000, false).unwrap();
        let w = writes_of(&ops);
        assert_eq!(w.len(), 24);
        let corr: Vec<u8> = w[17..23].iter().map(|x| x.0).collect();
        assert_eq!(corr, [0x23, 0x35, 0x27, 0x06, 0x24, 0x25]);
        assert_eq!((w[18].1 & 0x1ff, w[17].1 & 0x7ff), (0x1ab, 0x155));
        assert!(ops.contains(&AfeOp::Gear(0)));
        assert!(check_before(&Fpga::default(), &ops).is_ok());
        // a pairing without a zero group is refused before anything
        assert!(afe_range(&mut shadows(), &cal_with([0, 2, 0, 0, 0, 3, 0], SCALE_NV, zero, bw), 0, true).is_err());
    }

    // Break it catches: GND's gain word not 0 or its offset word not the ground code of the offset (binary32, as the
    // setting), the ADC gain code or the saved gain changed by GND, DC and AC not the ordinary words.
    #[test]
    fn gnd_makes_the_waveform_gain_0_at_the_ground_code() {
        assert_eq!(wpu_of(1.25, Coupling::Dc, -150_000_000, SCALE_NV), wpu(1.25));
        assert_eq!(wpu_of(1.25, Coupling::Ac, -150_000_000, SCALE_NV), wpu(1.25));
        let g = wpu_of(3.0, Coupling::Gnd, -150_000_000, SCALE_NV);
        assert_eq!((g.code, g.effective, g.gain_word, g.offset_word), (2, 1.5, 0, 32768 - 22500));
        assert_eq!(wpu_of(1.25, Coupling::Gnd, 0, SCALE_NV).offset_word, 32768);
        let ground_code = [g.offset_word as u16];
        assert_eq!(
            volts(&ground_code, ground(-150_000_000, SCALE_NV), increment(SCALE_NV)),
            [0.0],
            "0 V on the screen"
        );
        assert_eq!(wpu_of(1.25, Coupling::Gnd, 1_000_000_000_000, 1_000_000).offset_word, i32::MAX as u32, "saturated");
        assert_eq!(filter_flags(Band::Limit20), 0x00f0_0000);
        assert_eq!(filter_flags(Band::Full), 0);
    }

    /// Synthetic payloads of the five files: CH4's record at `scale_nv` in the bank of `band` (model 17) with the
    /// selectors `g`, the gain 1.25 and the zero 32768, every other record of CH4 with its grid key on input gain 0 /
    /// VGA 1; the coefficients 1e-4 V a count for input gain 0, 1e-3 for 1, 2e-3 for 2, 1e-2 for 3; zero and bandwidth
    /// blocks of counters.
    pub(super) fn payloads(scale_nv: i64, band: Band, g: [i32; 7]) -> [Vec<u8>; 5] {
        let f = |n: &str| calfiles::FILES.iter().find(|x| x.name == n).unwrap().payload;
        let mut v = vec![0u8; f("cal_vertical.hex")];
        let ladder = crate::dho::afe::scale_ladder();
        for bank in [0, 2, 3] {
            for (slot, key) in ladder.iter().enumerate() {
                let o = calfiles::vertical_offset(bank, CHANNEL, slot).unwrap();
                let gs = if *key == scale_nv && (bank == 0) == (band == Band::Limit20) && bank != 2 {
                    g
                } else {
                    [0, 1, 1, 1, 0, 3, 0]
                };
                v[o..o + 8].copy_from_slice(&key.to_le_bytes());
                for (k, x) in gs.iter().enumerate() {
                    v[o + 8 + 4 * k..o + 12 + 4 * k].copy_from_slice(&x.to_le_bytes());
                }
                v[o + 40..o + 48].copy_from_slice(&1.25f64.to_le_bytes());
                v[o + 48..o + 52].copy_from_slice(&32_768i32.to_le_bytes());
            }
        }
        let mut l = vec![0u8; f("cal_lsb.hex")];
        for (k, c) in [1e-4f64, 1e-3, 2e-3, 1e-2].iter().enumerate() {
            l[96 + 8 * k..104 + 8 * k].copy_from_slice(&c.to_le_bytes());
        }
        let z: Vec<u8> = (0..f("cal_afe_zero.hex") / 4).flat_map(|i| (i as u32).to_le_bytes()).collect();
        let b: Vec<u8> = (0..f("cal_afe_bandwidth.hex") / 4).flat_map(|i| (0x100 + i as u32).to_le_bytes()).collect();
        [v, l, z, b, vec![0u8; f("cal_adc.hex")]]
    }

    fn cal_of(p: &[Vec<u8>; 5], model: u32, v: &Vertical) -> Result<Cal, String> {
        cal(&p[0], &p[1], &p[2], &p[3], &p[4], model, v)
    }

    #[test]
    fn only_ground_can_use_a_gain_outside_the_waveform_encoding() {
        let mut p = payloads(SCALE_NV, Band::Full, [0, 1, 1, 1, 0, 3, 0]);
        let at = calfiles::vertical_offset(3, CHANNEL, calfiles::slot(SCALE_NV).unwrap()).unwrap();
        for (raw, word) in
            [(2f64.powi(-20), None), (1016.25, None), (2f64.powi(-10), Some(1)), (1016.0, Some(508 * 1024))]
        {
            p[0][at + 40..at + 48].copy_from_slice(&raw.to_le_bytes());
            for coupling in [Coupling::Dc, Coupling::Ac] {
                let result = cal_of(&p, 17, &Vertical { coupling, ..FIRST });
                if let Some(word) = word {
                    let c = result.unwrap();
                    assert_eq!(c.record.gain, raw);
                    assert_eq!(wpu(c.record.gain).gain_word, word);
                } else {
                    assert!(result.unwrap_err().contains("cannot be encoded"));
                }
            }
            let c = cal_of(&p, 17, &Vertical { coupling: Coupling::Gnd, ..FIRST }).unwrap();
            assert_eq!(wpu_of(c.record.gain, Coupling::Gnd, 0, SCALE_NV).gain_word, 0);
            assert_eq!(c.check_gain(Coupling::Dc).is_ok(), word.is_some());
            if word.is_none() {
                let mut board = Board::default();
                let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
                let mut fpga = Fpga::default();
                let (_, result) =
                    run(&mut board, &c, &settings(), &mut shadows, &mut fpga, &[], 1, &Overrides::default());
                assert!(result.unwrap_err().contains("cannot be encoded"));
                assert!(board.log.is_empty() && board.afe.is_empty() && board.gears.is_empty());
            }
        }
    }

    #[test]
    fn binary32_origin_and_ground_quantization_are_distinct_from_the_cpu_codes() {
        let w = wpu(1.000976);
        assert_eq!((w.gain_word, w.offset_word as i32), (1024, -31));
        // Model the affine transform, not a claim about FPGA rounding or clipping.
        let affine = |raw| raw * w.gain_word as i32 / 1024 + w.offset_word as i32;
        assert_eq!([32668, 32768, 32868].map(affine), [32637, 32737, 32837]);
        for (offset, cpu, wpu) in
            [(-10_000, 32767, 32767), (-5_000, 32768, 32767), (5_000, 32768, 32768), (10_000, 32769, 32769)]
        {
            let scale = 75_000_000;
            assert_eq!(ground(offset, scale), cpu);
            assert_eq!(wpu_of(1.0, Coupling::Gnd, offset, scale).offset_word, wpu);
        }
        assert_eq!(ground(-1_000_000, 66_000_000), 32655);
        assert_eq!(wpu_of(1.0, Coupling::Gnd, -1_000_000, 66_000_000).offset_word, 32654);
    }

    #[test]
    fn a_channel_book_reads_only_that_channels_records_and_blocks() {
        let mut p = payloads(SCALE_NV, Band::Full, [0, 1, 1, 1, 0, 3, 0]);
        let slot = calfiles::slot(SCALE_NV).unwrap();
        for ch in 0..4 {
            for bank in [0, 3] {
                let from = calfiles::vertical_offset(bank, CHANNEL, slot).unwrap();
                let to = calfiles::vertical_offset(bank, ch, slot).unwrap();
                p[0].copy_within(from..from + 52, to);
                let gain = 1.0 + 0.125 * ch as f64 + if bank == 0 { 0.5 } else { 0.0 };
                p[0][to + 40..to + 48].copy_from_slice(&gain.to_le_bytes());
            }
            let lsb = 1e-4 * (ch + 1) as f64;
            p[1][32 * ch..32 * ch + 8].copy_from_slice(&lsb.to_le_bytes());
            let adc = 0x70 * ch;
            p[4][adc..adc + 2].copy_from_slice(&(ch as i16).to_le_bytes());
        }
        for ch in 0..4 {
            let book = channel_book(&p[0], &p[1], &p[2], &p[3], &p[4], 17, ch).unwrap();
            for band in [Band::Full, Band::Limit20] {
                let c = book.cal(&Vertical { band, ..FIRST }).unwrap();
                assert_eq!(c.selection.channel, ch);
                assert_eq!(c.record.gain, 1.0 + 0.125 * ch as f64 + if band == Band::Limit20 { 0.5 } else { 0.0 });
                assert_eq!(c.lsb, 1e-4 * (ch + 1) as f64);
                assert_eq!(c.zero[0], ((zero::BLOCK * ch + zero::at(0, 1).unwrap().0) / 4) as u32);
                assert_eq!(c.bandwidth[0], 0x100 + ((BANDWIDTH_BLOCK * ch + bandwidth_at(0).0) / 4) as u32);
                assert!(c.single_adc(SingleChannel::from_index(ch).unwrap()).is_ok());
            }
        }
        assert!(channel_book(&p[0], &p[1], &p[2], &p[3], &p[4], 17, 4).is_err());
    }

    #[test]
    fn pair_books_do_not_validate_unused_single_channel_clock_delays() {
        let [v, l, z, b, mut a] = payloads(SCALE_NV, Band::Full, [0, 1, 0, 0, 0, 3, 0]);
        a[0x350..0x352].copy_from_slice(&1024i16.to_le_bytes());
        assert!(channel_book(&v, &l, &z, &b, &a, 14, CHANNEL).is_err());
        assert!(pair_books(&v, &l, &z, &b, &a, 14).is_ok());
        a[0x200..0x202].copy_from_slice(&1024i16.to_le_bytes());
        assert!(pair_books(&v, &l, &z, &b, &a, 14).is_err());
    }

    // Break it catches: another bank or record selected (the 800 MHz model's 1 MOhm demotion, the 20 MHz limit's bank
    // 0), a scale off the grid taken, a record whose key is not the grid's, selectors outside their fields or a pairing
    // without a zero group taken, a gain or coefficient that cannot be used, offset-DAC codes outside the range at the
    // record's limit, a mode-3 field out of range, the wrong zero or bandwidth words; a value in a message.
    #[test]
    fn the_calibration_inputs_are_checked_before_anything() {
        let first = payloads(SCALE_NV, Band::Full, [0, 1, 1, 1, 0, 3, 0]);
        let c = cal_of(&first, 17, &FIRST).unwrap();
        assert_eq!((c.selection.selector, c.selection.bank, c.selection.slot, c.lsb), (14, 3, 430, 1e-4));
        // CH4's block of zero words starts at word 3 * 35; input 0 / VGA 1 at its word 22, the bandwidth at 3 * 20 + 18
        assert_eq!(c.zero, std::array::from_fn(|k| 105 + 22 + k as u32));
        assert_eq!(c.bandwidth, [0x100 + 78, 0x100 + 79, 0, 0, 0]);
        assert_eq!((c.input(), c.offset_limit_nv()), (0, 1_000_000_000));
        assert_eq!(cal_of(&first, 12, &FIRST).unwrap().selection.bank, 2, "the MHO934's selector 12 and bank 2");
        let m20 = Vertical { band: Band::Limit20, ..FIRST };
        assert_eq!(cal_of(&first, 17, &m20).map(|c| (c.selection.selector, c.selection.bank)), Ok((2, 0)));
        let e = cal_of(&first, 17, &Vertical { scale_nv: 50_010_000, ..FIRST }).unwrap_err();
        assert!(e.contains("not a scale of the 1 MOhm grid"), "{}", e);
        assert!(cal_of(&first, 17, &Vertical { scale_nv: 500_000, ..FIRST }).is_err(), "below 1 mV/div");
        // 100 mV/div on input gain 1, VGA 2: its zero group of six words at 0x74, its bandwidth row from 0x04
        let p = payloads(100_000_000, Band::Full, [1, 2, 2, 3, 0, 3, 0]);
        let c = cal_of(&p, 17, &Vertical { scale_nv: 100_000_000, ..FIRST }).unwrap();
        assert_eq!(c.zero, [105 + 29, 105 + 30, 105 + 31, 105 + 32, 105 + 33, 105 + 34, 0]);
        assert_eq!(c.bandwidth, std::array::from_fn(|k| 0x100 + 60 + 1 + k as u32));
        assert_eq!((c.lsb, c.offset_limit_nv()), (1e-3, 10_000_000_000));
        let p = payloads(SCALE_NV, Band::Full, [1, 2, 2, 3, 0, 3, 0]);
        let c = cal_of(&p, 17, &FIRST).unwrap();
        assert_eq!(c.offset_limit_nv(), 1_000_000_000, "input gain 1 at 50 mV/div: the data sheet's ±1 V");
        let p = payloads(5_000_000_000, Band::Full, [3, 2, 0, 3, 0, 3, 0]);
        let c = cal_of(&p, 17, &Vertical { scale_nv: 5_000_000_000, ..FIRST }).unwrap();
        assert_eq!((c.bandwidth[0], c.lsb, c.offset_limit_nv()), (0x100 + 60 + 2 * 6 + 1, 1e-2, 100_000_000_000));
        let p = payloads(2_000_000, Band::Full, [0, 0, 0, 0, 0, 3, 0]);
        let c = cal_of(&p, 17, &Vertical { scale_nv: 2_000_000, ..FIRST }).unwrap();
        assert_eq!(c.zero, std::array::from_fn(|k| 105 + 15 + k as u32), "input 0 / VGA 0 at 0x3c");
        for (g, why) in [
            ([0, 2, 1, 1, 0, 3, 0], "input gain 0 with VGA 2"),
            ([1, 1, 1, 1, 0, 3, 0], "input gain 1 with VGA 1"),
            ([0, 1, 1, 1, 0, 9, 0], "outside its field"),
            ([4, 2, 1, 1, 0, 3, 0], "outside its field"),
        ] {
            let p = payloads(SCALE_NV, Band::Full, g);
            let e = cal_of(&p, 17, &FIRST).unwrap_err();
            assert!(e.contains(why), "{:?}: {}", g, e);
        }
        let mut w = first.clone();
        let o = calfiles::vertical_offset(3, CHANNEL, 430).unwrap();
        w[0][o..o + 8].copy_from_slice(&(SCALE_NV + 1).to_le_bytes());
        assert!(cal_of(&w, 17, &FIRST).unwrap_err().contains("another key"));
        let mut w = first.clone();
        w[0][o + 40..o + 48].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(cal_of(&w, 17, &FIRST).unwrap_err().contains("gain is not usable"));
        let mut w = first.clone();
        w[1] = vec![0u8; 192];
        assert!(cal_of(&w, 17, &FIRST).unwrap_err().contains("coefficient is 0"));
        let mut w = first.clone();
        w[1][96..104].copy_from_slice(&1e-6f64.to_le_bytes());
        let e = cal_of(&w, 17, &FIRST).unwrap_err();
        assert!(e.contains("codes at the offset limits fall outside") && !e.contains("1e-6"), "{}", e);
        let mut w = first.clone();
        w[0][o + 48..o + 52].copy_from_slice(&70_000i32.to_le_bytes());
        assert!(cal_of(&w, 17, &FIRST).unwrap_err().contains("zero code is outside"));
        let mut w = first.clone();
        w[4][0x170..0x172].copy_from_slice(&100i16.to_le_bytes());
        let e = cal_of(&w, 17, &FIRST).unwrap_err();
        assert!(e.contains("core gain 0 outside -64 to 63") && !e.contains("100"), "{}", e);
        let mut w = first.clone();
        w[2].truncate(100);
        assert!(cal_of(&w, 17, &FIRST).unwrap_err().contains("too short"));
        // the screen's limits: every scale of the grid, the refused ones None
        let book = book(&first[0], &first[1], &first[2], &first[3], &first[4], 17).unwrap();
        let limits = book.offset_limits(Band::Full);
        assert_eq!(limits.len(), crate::mho::board::scale_ladder().len());
        assert!(limits.iter().all(|&(_, l)| l == Some(1_000_000_000)), "every record on input gain 0");
    }

    // Break it catches: a limit by another rule than the input-gain rule (by the record's input gain, 20 V for input
    // gain 3 above 50 up to 200 mV/div), the data sheet's ranges not what the selection rule gives with the calibration
    // records' input gains, a scale off the grid taken, a screen's binary32 scale not taken as its key.
    #[test]
    fn the_offset_limits_and_the_grid_are_the_calibrated_rules() {
        assert_eq!(offset_limit_nv(50_000_000, 0), 1_000_000_000);
        assert_eq!(offset_limit_nv(100_000_000, 1), 10_000_000_000);
        assert_eq!(offset_limit_nv(500_000_000, 2), 20_000_000_000);
        assert_eq!(offset_limit_nv(5_000_000_000, 3), 100_000_000_000);
        assert_eq!(offset_limit_nv(100_000_000, 3), 20_000_000_000);
        assert_eq!(offset_limit_nv(50_000_000, 3), 100_000_000_000);
        assert_eq!(setting_limit_nv(50_000_000, 1), 1_000_000_000, "within the data sheet's range of the scale");
        assert_eq!(setting_limit_nv(100_000_000, 1), 10_000_000_000);
        assert_eq!(setting_limit_nv(100_000_000, 3), 10_000_000_000);
        // the calibration records switch input gain at 66 mV/div, 275 mV/div and 2.8 V/div
        let input = |s: i64| match s {
            ..66_000_000 => 0,
            66_000_000..275_000_000 => 1,
            275_000_000..2_800_000_000 => 2,
            _ => 3,
        };
        let ladder = crate::mho::board::scale_ladder();
        assert_eq!((ladder[0], *ladder.last().unwrap(), ladder.len()), (SCALE_MIN_NV, SCALE_MAX_NV, 641));
        for &s in &ladder {
            assert_eq!(offset_limit_nv(s, input(s)), nominal_offset_limit_nv(s), "{}", s);
        }
        assert!(on_grid(1_000_000) && on_grid(1_020_000) && on_grid(10_000_000_000) && on_grid(65_000_000));
        assert!(!on_grid(500_000) && !on_grid(50_000_001) && !on_grid(20_000_000_000));
        assert_eq!(grid_key(0.05f32 as f64), Some(50_000_000));
        assert_eq!(grid_key(1.02e-3f32 as f64), Some(1_020_000));
        assert_eq!(grid_key(10.0), Some(10_000_000_000));
        assert_eq!((grid_key(0.0505), grid_key(0.5e-3)), (None, None));
    }

    /// A synthetic square wave of `hz` at the first target's rate, levels `lo` and `hi` volts, with the offset
    /// `offset_nv`: the codes a frame would hold.
    fn square(hz: f64, lo: f32, hi: f32, offset_nv: i64, phase: usize) -> Vec<u16> {
        let (g, inc) = (ground(offset_nv, SCALE_NV), increment(SCALE_NV));
        let period = 5_000_000.0 / hz;
        (0..DEPTH as usize)
            .map(|i| {
                let t = ((i + phase) as f64 % period) / period;
                let v = if t < 0.5 { hi } else { lo };
                (g + (v / inc).round() as i64).clamp(0, 65535) as u16
            })
            .collect()
    }

    // Break it catches: the frequency off by a factor (dt), the duty from one edge type only, levels taken from the
    // extremes, edges counted on noise.
    #[test]
    fn a_square_wave_is_measured() {
        let codes = square(1000.0, 0.0, 0.3, -150_000_000, 1234);
        let v = volts(&codes, ground(-150_000_000, SCALE_NV), increment(SCALE_NV));
        let a = analyze(&v, 200e-9);
        assert!((a.freq_hz.unwrap() - 1000.0).abs() < 1.0, "{:?}", a);
        assert!((a.duty.unwrap() - 0.5).abs() < 0.01, "{:?}", a);
        assert!(a.low.abs() < 1e-3 && (a.high - 0.3).abs() < 1e-3, "{:?}", a);
        assert!((a.mean - 0.15).abs() < 0.02);
        assert_eq!(a.points, 10_000);
        let b = analyze(
            &volts(&square(1005.0, 0.0, 0.3, -150_000_000, 0), ground(-150_000_000, SCALE_NV), increment(SCALE_NV)),
            200e-9,
        );
        assert!(consistent(&b, &a), "0.5 % apart");
        let c = analyze(
            &volts(&square(1020.0, 0.0, 0.3, -150_000_000, 0), ground(-150_000_000, SCALE_NV), increment(SCALE_NV)),
            200e-9,
        );
        assert!(!consistent(&c, &a), "2 % apart");
        let flat = analyze(&[0.1f32; 100], 200e-9);
        assert_eq!((flat.freq_hz, flat.duty, flat.rising), (None, None, 0));
        assert!(analysis_line(&a).contains("frequency 1000"));
        assert!(decode(&[0u8; 20_015], 1, 10_000).is_err());
        let mut bytes = vec![7u8; 16];
        bytes.extend(codes.iter().flat_map(|c| c.to_le_bytes()));
        let f = decode(&bytes, 1, 10_000).unwrap();
        assert_eq!((f[0].prefix, f[0].codes.len(), f[0].codes[5]), ([7; 16], 10_000, codes[5]));
    }

    /// A board for the whole sequence: answers bridge reads valid, the hardware-version word, the stop status; makes
    /// frames readable after `gate_after` polls of the gate (`frames` per capture, from the base written); answers a
    /// read of the stream with frames of a square wave (or `short` bytes fewer).
    #[derive(Default)]
    pub(super) struct Board {
        pub(super) log: Vec<(char, u32, u32)>,
        afe: Vec<(usize, u8, u16)>,
        gears: Vec<(usize, u8)>,
        reads: Vec<usize>,
        stream: Option<Vec<u8>>,
        now: u64,
        base: u32,
        upper: Option<u32>,
        /// the current index runs past the armed range
        overrun: bool,
        polls: usize,
        gate_after: usize,
        never: bool,
        frames: u32,
        short: usize,
        answer: u32,
        invalid_clock: bool,
        /// bridge reads after the channel mode's last write answer not valid from this read on
        invalid_after: Option<usize>,
        census_reads: usize,
        mode3_done: bool,
        /// a front-end write of this register fails
        afe_fail: Option<u8>,
        /// the gear lines fail
        gear_fail: bool,
        /// the hardware-version word reads the inverting value 0xf
        inverting: bool,
    }

    impl Bus for Board {
        fn wr(&mut self, off: u32, v: u32) {
            self.log.push(('w', off, v));
            match off {
                0x4014 => {
                    self.base = v;
                    self.polls = 0;
                }
                0x4018 if !self.overrun => self.upper = Some(v),
                0x3000 if v & 1 << 23 == 0 && v >> 16 & 0x7f == 0x01 => self.mode3_done = true,
                0x3000 if v & 1 << 26 == 0 && v & 1 << 23 != 0 => {
                    let invalid = self.mode3_done
                        && v >> 16 & 0x7f != 0x01
                        && self.invalid_after.is_some_and(|n| self.census_reads >= n);
                    self.census_reads += self.mode3_done as usize;
                    // a distinct word per unit and register
                    let word = (v >> 25 & 1) << 8 | (v >> 16 & 0x7f);
                    self.answer = if invalid || (self.invalid_clock && word & 0xff == 1) { 0 } else { 1 << 16 | word };
                }
                _ => {}
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            self.log.push(('r', off, 0));
            match off {
                0x3004 => self.answer,
                HW_VERSION if self.inverting => spu::INVERTING_VERSION,
                HW_VERSION => 0x101,
                0x4034 => STOP_STATUS,
                0x4080 => {
                    self.polls += 1;
                    if !self.never && self.polls > self.gate_after {
                        GATE | 0xab00
                    } else {
                        0
                    }
                }
                0x4010 => {
                    let filled = self.base + if self.polls > self.gate_after { self.frames.max(1) - 1 } else { 0 };
                    filled.min(self.upper.unwrap_or(u32::MAX))
                }
                0x4014 => self.base,
                _ => 0,
            }
        }
    }

    impl start::Io for Board {
        fn sleep_us(&mut self, us: u64) {
            self.log.push(('s', us as u32, 0));
            self.now += us;
        }
        fn now_us(&mut self) -> u64 {
            self.now += 1;
            self.now
        }
    }

    impl Io for Board {
        fn afe_write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
            if self.afe_fail == Some(reg) {
                return Err("the bus did not answer".into());
            }
            self.afe.push((chip, reg, value));
            self.log.push(('a', reg as u32, value as u32));
            Ok(())
        }
        fn gear(&mut self, chip: usize, code: u8) -> Result<(), String> {
            if self.gear_fail {
                return Err("the line did not switch".into());
            }
            self.gears.push((chip, code));
            self.log.push(('g', code as u32, 0));
            Ok(())
        }
        fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String> {
            self.reads.push(bytes);
            self.log.push(('c', bytes as u32, 0));
            if let Some(data) = self.stream.take() {
                return Ok(data);
            }
            let codes = square(1000.0, 0.0, 0.3, -150_000_000, 0);
            let mut frame = vec![0u8; 16];
            frame.extend(codes.iter().flat_map(|c| c.to_le_bytes()));
            let n = bytes / frame.len();
            let mut out: Vec<u8> = frame.iter().copied().cycle().take(n * frame.len()).collect();
            out.truncate(out.len() - self.short.min(out.len()));
            Ok(out)
        }
    }

    fn settings() -> Settings {
        Settings { offset_nv: -150_000_000, level_nv: 150_000_000, sweep: Sweep::Normal, vertical: FIRST }
    }

    #[test]
    fn edge_slopes_keep_other_fields_and_engine_b_when_unused() {
        use crate::mho::tpu::Slope;
        let mut b = Board::default();
        let mut s = Scope {
            shape: AcquisitionShape::Single(AnalogChannel::Ch4),
            s1004: 0x04004000,
            s205c: 0x140,
            ..Scope::default()
        };
        s.slope(&mut b, Slope::Either);
        assert_eq!((s.s201c, s.s2034, s.s205c, s.s1004), (0x220647, 0xaa4706, 0x141, 0x04000000));
        let n = b.log.len();
        s.slope(&mut b, Slope::Falling);
        assert_eq!((s.s201c, s.s2034, s.s205c), (0x220647, 0xaa4706, 0x140));
        assert_eq!(writes_to_from(&b, n, trig::ENGINE_B), [0xaa4706]);
        s.slope(&mut b, Slope::Rising);
        assert_eq!((s.s201c, s.s2034, s.s205c, s.s1004), (0xaa4706, 0xaa4706, 0x140, 0x04004000));
    }

    #[test]
    fn edge_filters_program_the_selected_bank_and_preserve_shared_fields() {
        let s = Settings {
            offset_nv: 5_000_000,
            level_nv: 0,
            vertical: Vertical { scale_nv: 10_000_000, ..FIRST },
            ..settings()
        };
        use EdgeCoupling::*;
        for (i, bank) in [0x2004, 0x200c, 0x20b8, 0x20c0].into_iter().enumerate() {
            let mut scope = Scope {
                shape: AcquisitionShape::Single(SingleChannel::from_index(i).unwrap()),
                s205c: 0x8000_0041,
                s208c: 0xabcc_0000,
                ..Scope::default()
            };
            for (coupling, selector) in [(Ac, 3), (LfReject, 2), (HfReject, 1), (Dc, 0)] {
                let mut io = Board::default();
                scope.set_edge_filter(&mut io, EdgeFilter { coupling, noise_reject: false }, &s, 1.0);
                let (a, b) = if coupling == Ac { (0x7736_8000, 0x8000_88ca) } else { (0x85dc_8ea6, 0x8ea6_9770) };
                let bypass = if coupling == Dc { 0 } else { 0x1000 };
                assert_eq!(
                    io.log,
                    [
                        ('w', 0x205c, 0x8000_0041 | bypass),
                        ('w', 0x208c, 0xabcc_8000 | (i as u32) << 2 | selector),
                        ('w', bank, a),
                        ('w', bank + 4, b),
                    ]
                );
                scope.slope(&mut io, crate::mho::tpu::Slope::Either);
                assert_eq!(scope.s205c, 0x8000_0041 | bypass);
                assert_eq!(writes_to(&io, 0x208c).len(), 1);
                assert_eq!(writes_to(&io, bank), [a]);
            }
        }
    }

    #[test]
    fn noise_changes_only_the_hysteresis_pairs_including_the_small_scales() {
        let mut io = Board::default();
        let mut scope = Scope { shape: AcquisitionShape::Single(AnalogChannel::Ch4), ..Scope::default() };
        for (scale_nv, off, on) in
            [(1_000_000, 7500, 7500), (1_500_000, 7500, 7500), (2_000_000, 3750, 5250), (10_000_000, 2250, 5250)]
        {
            let s = Settings { vertical: Vertical { scale_nv, ..FIRST }, ..settings() };
            for (noise_reject, codes) in [(true, on), (false, off)] {
                io.log.clear();
                scope.set_edge_filter(&mut io, EdgeFilter { noise_reject, ..EdgeFilter::default() }, &s, 1.0);
                assert_eq!(
                    io.log,
                    [('w', 0x20c0, (0x8000 - codes) << 16 | 0x8000), ('w', 0x20c4, 0x8000 << 16 | (0x8000 + codes)),]
                );
            }
        }
    }

    #[test]
    fn holdoff_splits_the_tick_count_and_keeps_unassigned_bits() {
        let mut io = Board::default();
        let mut scope = Scope { s2088: 0xabad_1357, ..Scope::default() };
        // A synthetic payload exercising the high half, outside the UI's supported time domain.
        let ticks = 0x0123_89ab_cdefi64;
        scope.with(&mut io, |q| q.holdoff(ticks * CLOCK_CYCLE_FS + CLOCK_CYCLE_FS - 1));
        assert_eq!(io.log, [('w', 0x2088, 0xabac_1357), ('w', 0x2084, 0x89ab_cdef), ('w', 0x2088, 0xabac_0123)]);
    }

    #[test]
    fn holdoff_recomputes_auto_and_survives_sweep_and_timebase_changes() {
        let mut io = Board::default();
        let mut scope = Scope::default();
        let v = view(&FIRST_HORIZONTAL).unwrap();
        for invalid in [0, HOLDOFF_FS - 1, HOLDOFF_LIVE_MAX_FS + 1, HOLDOFF_STOCK_MAX_FS + 1] {
            assert!(scope.set_holdoff(&mut io, invalid, Sweep::Auto, &v).is_err());
        }
        assert!(io.log.is_empty() && scope.holdoff.is_none());
        assert!(check_holdoff(HOLDOFF_LIVE_MAX_FS).is_ok());
        assert_eq!(
            check_holdoff(HOLDOFF_STOCK_MAX_FS),
            Err("holdoff exceeds the own capture wait budget (990 ms maximum)")
        );
        scope.set_holdoff(&mut io, 10_000_000_000_000, Sweep::Normal, &v).unwrap();
        assert_eq!(
            io.log,
            [
                ('w', 0x2088, 0x40000),
                ('w', 0x2084, 2_500_000),
                ('w', 0x2088, 0x40000),
                ('w', 0x226c, 0),
                ('w', 0x2274, 2_500_000),
                ('w', 0x2270, 50_000_000),
            ]
        );
        io.log.clear();
        scope.set_holdoff(&mut io, 10_000_000_000_001, Sweep::Normal, &v).unwrap();
        assert!(io.log.is_empty(), "the same tick does not rewrite the timers");
        scope.sweep(&mut io, Sweep::Auto, &v);
        assert_eq!(io.log, [('w', 0x226c, 1), ('w', 0x2274, 2_500_000), ('w', 0x2270, 50_000_000)]);
        let h = Horizontal { timebase_fs: 20_000_000_000_000, ..v.h };
        scope.horizontal(&mut io, &h, &wpu(1.0), Band::Full, Sweep::Auto).unwrap();
        assert_eq!(
            &io.log[io.log.len() - 4..io.log.len() - 2],
            &[('w', 0x2274, 50_000_000), ('w', 0x2270, 100_000_000)]
        );
        io.log.clear();
        scope.set_holdoff(&mut io, HOLDOFF_FS, Sweep::Auto, &v).unwrap();
        assert_eq!(writes_to(&io, 0x2084), [2]);
        assert_eq!(writes_to(&io, 0x2274), [1_250_000]);
    }

    fn go(board: &mut Board, frames: usize) -> (Report, Result<Acquired, String>, Fpga) {
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
        let (r, res) = run(
            board,
            &test_cal(),
            &settings(),
            &mut shadows,
            &mut fpga,
            &afe_shadows(&[1, 2, 3, 4, 5, 6]),
            frames,
            &Overrides::default(),
        );
        (r, res, fpga)
    }

    pub(super) fn writes_to(board: &Board, off: u32) -> Vec<u32> {
        board.log.iter().filter(|x| x.0 == 'w' && x.1 == off).map(|x| x.2).collect()
    }

    fn writes_to_from(board: &Board, from: usize, off: u32) -> Vec<u32> {
        board.log[from..].iter().filter(|x| x.0 == 'w' && x.1 == off).map(|x| x.2).collect()
    }

    // Break it catches: the phases out of the required order (tail, front end, trigger, mode 3, acquisition,
    // horizontal, waveform, mask, system, capture), the gear for another channel, a read of the stream before the gate,
    // a read of another size, the playback before the stop, a write to the OTP group,
    // a 0x1000 bit outside the owner's fields.
    #[test]
    fn a_single_then_run_in_the_required_order() {
        let mut board = Board { gate_after: 2, frames: 3, ..Default::default() };
        let (r, res, fpga) = go(&mut board, 10);
        let got = res.unwrap();
        assert_eq!(got.single.len(), 1);
        assert_eq!(got.run.len(), 10);
        assert_eq!(board.afe.len(), 26);
        assert!(board.afe.iter().all(|a| a.0 == CHANNEL));
        assert_eq!(board.gears, [(CHANNEL, 0)]);
        let first = |off: u32| board.log.iter().position(|x| x.0 == 'w' && x.1 == off).unwrap();
        let afe0 = board.log.iter().position(|x| x.0 == 'a').unwrap();
        assert!(first(0x1418) < afe0, "the start's tail first");
        assert!(afe0 < first(0x20c0) && first(0x20c0) < first(0x3000), "front end, trigger, then mode 3");
        assert!(first(0x3000) < first(0x10d0) && first(0x10d0) < first(0x1100) && first(0x1100) < first(0x14c8));
        assert!(first(0x14c8) < first(0x610c) && first(0x610c) < first(0x4010));
        let c1 = board.log.iter().position(|x| x.0 == 'c').unwrap();
        let playback = board.log.iter().position(|x| x.0 == 'w' && x.1 == 0x400c && x.2 == 0x6000_0000).unwrap();
        let gate_seen = board.log.iter().position(|x| x.0 == 'r' && x.1 == 0x4080).unwrap() + 2 * 3;
        assert!(gate_seen < playback && playback < c1, "poll, stop and playback, then the read");
        assert_eq!(board.reads[0], 20_016, "the Single: one frame");
        assert!(board.reads[1..].iter().all(|&b| b == 3 * 20_016), "{:?}", board.reads);
        let bases = writes_to(&board, 0x4014);
        assert_eq!(bases[..4], [0, 0, 0, 0], "the Single's capture and playback, the first Run capture and playback");
        assert_eq!(bases[4..6], [30_720, 30_720], "the second Run capture in bank 1");
        let uppers = writes_to(&board, 0x4018);
        assert_eq!(uppers[..4], [0, 0, 8, 2], "Single 1 frame; Run 9 frames asked, 3 played back");
        for v in writes_to(&board, 0x1000) {
            assert_eq!(v & !(1 | 1 << 1 | 1 << 4 | 1 << 5 | BRACKET), 0, "{:#x}", v);
        }
        assert_eq!(fpga.s1000 & BRACKET, 0, "the bracket closed");
        let last_read = board.log.iter().rposition(|x| x.0 == 'c').unwrap();
        let after: Vec<u32> = board.log[last_read..].iter().filter(|x| x.0 == 'w').map(|x| x.1).collect();
        assert!(after.contains(&0x4080) && after.last() == Some(&0x4004), "the stop sequence after the last read");
        let mux: Vec<u32> = board
            .log
            .iter()
            .filter(|x| {
                x.0 == 'w'
                    && x.1 == 0x3000
                    && x.2 & 1 << 26 != 0
                    && x.2 & 1 << 23 == 0
                    && x.2 >> 16 & 0x7f >= 0x54
                    && x.2 >> 16 & 0x7f <= 0x55
            })
            .map(|x| x.2 & 0x00ff_ffff)
            .collect();
        assert_eq!(mux, [0x5400c5, 0x550006, 0x5400c5, 0x550006], "mode 3's mux words to unit 0, then unit 1");
        assert!(board
            .log
            .iter()
            .all(|x| !(x.0 == 'w' && x.1 == 0x3000 && (0x5f..=0x65).contains(&(x.2 >> 16 & 0x7f)))));
        // the words of the setting
        assert_eq!(writes_to(&board, 0x10d8), [50]);
        assert_eq!(writes_to(&board, 0x1328), [0x0001_00d0]);
        assert_eq!(writes_to(&board, 0x1100), [10_721]);
        assert_eq!(writes_to(&board, 0x1118), [10_056]);
        assert_eq!(writes_to(&board, 0x10e0), [512]);
        assert_eq!((writes_to(&board, 0x4050), writes_to(&board, 0x4054)), (vec![5000], vec![5000]));
        assert_eq!(writes_to(&board, 0x1128), [0xc000_0000, 0xc001_0007]);
        assert_eq!(writes_to(&board, 0x1120), [0xc00f_0000, 0x4000_0000, 0x4008_0000]);
        assert_eq!(writes_to(&board, 0x1080), [480 << 16]);
        assert_eq!(writes_to(&board, 0x201c), [0, 0x4706, 0x00aa_4706]);
        assert_eq!(writes_to(&board, 0x208c), [0x800c]);
        assert_eq!(writes_to(&board, 0x2084), [2]);
        assert_eq!(writes_to(&board, 0x14c8), [0x500]);
        assert_eq!(writes_to(&board, 0x14f8), [0xffff_e000]);
        assert_eq!(writes_to(&board, 0x105c), [0x5555_5555]);
        assert!(writes_to(&board, 0x1004).iter().all(|v| v & 1 << 14 != 0 || *v == 0));
        assert_eq!(*writes_to(&board, 0x1004).last().unwrap(), 1 << 26 | 1 << 14 | 1 << 2);
        assert!(writes_to(&board, 0x4080).iter().all(|v| v & 0x00ff_ff00 == 0), "no read residue written back");
        assert_eq!(writes_to(&board, 0x226c), [0, 0], "NORMAL: AUTO off, twice");
        // the fixed values of the fields whose meaning is not known
        assert_eq!(writes_to(&board, 0x1148), [0xc0]);
        assert_eq!(writes_to(&board, 0x131c), [0x0578_0088]);
        assert_eq!((writes_to(&board, 0x1170), writes_to(&board, 0x1174)), (vec![0x4000_0001], vec![0x4000_0001]));
        assert_eq!(writes_to(&board, 0x610c), [0x4000_0001]);
        assert_eq!(writes_to(&board, 0x4020), [0x6000], "the mask unit's save bits, nothing else");
        // the capture: record sequence, timeout then interval, the mask, run; playback: interval then timeout
        let records = writes_to(&board, 0x400c);
        assert_eq!(records[..3], [0x3000_0000, 0x2000_0000, 0x2200_0000]);
        assert_eq!(records[3..6], [0x3000_0000, 0x2000_0000, 0x6000_0000]);
        assert_eq!(r.captures[0], (1, 1, r.captures[0].2));
        assert_eq!(r.captures.len(), 5, "the Single and four Run captures of 3 frames");
        let text = report_lines(&r, false).join("\n");
        assert!(text.contains("26 writes to CH4's front end") && !text.contains("gain word"), "{}", text);
        assert!(report_lines(&r, true).join("\n").contains("gain word 0x00000500"));
    }

    // Break it catches: the configured first target not the operations `run` makes before its Single, a capture, poll,
    // read or stop from the handed shadows that differs from `run`'s, census 4 made without being asked, the gate's
    // look not the poll's three reads, a sweep change without its interval and timeout.
    #[test]
    fn the_first_target_goes_on_from_its_shadows() {
        let mut whole = Board { gate_after: 2, frames: 3, ..Default::default() };
        let (_, res, _) = go(&mut whole, 1);
        res.unwrap();
        let mut board = Board { gate_after: 2, frames: 3, ..Default::default() };
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
        let afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
        let (r, res) = start(
            &mut board,
            &test_cal(),
            &settings(),
            &FIRST_HORIZONTAL,
            &mut shadows,
            &mut fpga,
            &afe,
            &Overrides::default(),
            true,
        );
        let (mut scope, v) = res.unwrap();
        assert!(r.census.is_some() && r.captures.is_empty());
        assert_eq!(scope.fpga, fpga);
        let single = CaptureRange::new(v.cap, 0, NonZeroU32::MIN).unwrap();
        scope.capture(&mut board, single);
        let (n, _) = scope.poll(&mut board, single).unwrap();
        assert_eq!(scope.read(&mut board, single.prefix(n).unwrap(), v.points).unwrap().len(), 1);
        let run = CaptureRange::new(v.cap, 0, NonZeroU32::new(v.run_frames).unwrap()).unwrap();
        scope.capture(&mut board, run);
        let before = board.log.len();
        assert_eq!(scope.gate(&mut board, run).unwrap(), None);
        assert_eq!(scope.gate(&mut board, run).unwrap(), None);
        assert_eq!(scope.gate(&mut board, run).unwrap(), Some(3));
        let looks: Vec<u32> = board.log[before..].iter().map(|x| x.1).collect();
        assert_eq!(looks, [0x4080, 0x4010, 0x4014].repeat(3), "three reads a look, nothing written");
        // the same reads as `run`'s poll makes, with its waits, for the comparison below
        board.log.truncate(before);
        board.polls = 0;
        scope.poll(&mut board, run).unwrap();
        assert_eq!(scope.read(&mut board, run.prefix(3).unwrap(), v.points).unwrap().len(), 3);
        scope.stop(&mut board);
        assert_eq!(board.log, whole.log, "the same bus events as the whole run");
        // without census 4: the whole run's events less the census's bridge transfers
        let mut quiet = Board { gate_after: 2, frames: 3, ..Default::default() };
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
        let (r, res) = start(
            &mut quiet,
            &test_cal(),
            &settings(),
            &FIRST_HORIZONTAL,
            &mut shadows,
            &mut fpga,
            &afe,
            &Overrides::default(),
            false,
        );
        let (mut s2, _) = res.unwrap();
        assert!(r.census.is_none());
        let configured = whole.log.iter().position(|x| x.0 == 'w' && x.1 == 0x4034).unwrap();
        let i = quiet.log.iter().zip(&whole.log).position(|(a, b)| a != b).unwrap();
        let d = configured - quiet.log.len();
        assert_eq!(quiet.log[i..], whole.log[i + d..configured]);
        let reads = whole.log[i..i + d].iter().filter(|x| x.0 == 'w' && x.1 == 0x3000).count();
        let regs = crate::mho::bringup::census_regs().count();
        assert_eq!(
            reads,
            2 * 2 * 2 * regs,
            "the census's reads (two transfers a read, two reads a register), nothing else"
        );
        assert!(whole.log[i..i + d].iter().all(|x| (x.0 == 'w' && x.1 == 0x3000 && x.2 & 1 << 23 != 0)
            || (x.0 == 'r' && x.1 == 0x3004)
            || x.0 == 's'));
        // a sweep change: AUTO's enable, then its interval and timeout
        let at = quiet.log.len();
        s2.sweep(&mut quiet, Sweep::Auto, &v);
        let w: Vec<(u32, u32)> = quiet.log[at..].iter().map(|x| (x.1, x.2)).collect();
        assert_eq!(w, [(0x226c, 1), (0x2274, 0x1312d0), (0x2270, 0x2faf080)]);
        assert_eq!(s2.s226c, 1);
    }

    /// The first target configured on `board` with `s`, nothing armed: the shadows and the board's events so far.
    fn configured(board: &mut Board, s: &Settings) -> Scope {
        configured_at(board, s, &FIRST_HORIZONTAL)
    }

    /// `configured` at the horizontal setting `h`.
    fn configured_at(board: &mut Board, s: &Settings, h: &Horizontal) -> Scope {
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
        let afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
        start(board, &test_cal(), s, h, &mut shadows, &mut fpga, &afe, &Overrides::default(), false).1.unwrap().0
    }

    #[test]
    fn each_single_channel_routes_its_own_front_end_trigger_and_capture() {
        for (ch, level_a) in [0x2004, 0x200c, 0x20b8, 0x20c0].into_iter().enumerate() {
            let mut board = Board::default();
            let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
            let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
            let mut cal = test_cal();
            cal.selection.channel = ch;
            cal.adc =
                ChannelAdc::Single(SingleMode::fixture(SingleChannel::from_index(ch).unwrap(), test_adc_fields()));
            let afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
            let s = settings();
            let (mut scope, v) = start(
                &mut board,
                &cal,
                &s,
                &FIRST_HORIZONTAL,
                &mut shadows,
                &mut fpga,
                &afe,
                &Overrides::default(),
                false,
            )
            .1
            .unwrap();
            assert_eq!(scope.channel().index(), ch);
            assert!(board.afe.iter().all(|a| a.0 == ch) && !board.afe.is_empty());
            assert!(board.gears.iter().all(|g| g.0 == ch) && !board.gears.is_empty());
            assert_eq!(writes_to(&board, level_a).len(), 1);
            assert_eq!(writes_to(&board, level_a + 4).len(), 1);
            let a = ch as u32 * 2;
            let route = trig::source(a, trig::BANK_A_QUALIFIER, a + 1, trig::BANK_B_QUALIFIER);
            assert_eq!(scope.s201c & trig::SOURCE, route);
            assert_eq!(scope.s208c & !trig::IIR_KEEP, trig::iir(trig::IIR_DC, ch as u32, trig::IIR_COEFFICIENT));
            assert_eq!(scope.s1080 >> 16, 480);
            assert_eq!(scope.delay & spu::DELAY_CODE, fine_code(&v, 0));
            assert!(scope.check_handover().unwrap_err().contains("capture mask"), "no mask before the first capture");
            // the capture: the status clear, the full stop, the record sequence, the mask, run
            let at = board.log.len();
            let range = CaptureRange::new(v.cap, 0, NonZeroU32::MIN).unwrap();
            scope.capture(&mut board, range);
            assert_eq!(scope.s4008 & CHANNEL_MASK, 1 << ch);
            assert_eq!(writes_to_from(&board, at, 0x400c).last(), Some(&(RECORD_SEQUENCE | RANGE_SELECT)));
            assert_eq!(writes_to_from(&board, at, acq::scu::CTRL).last().map(|w| w & SCU_RUN), Some(SCU_RUN));
            assert!(scope.check_handover().unwrap_err().contains("run request"), "a running capture is no hand-over");
            let (n, _) = scope.poll(&mut board, range).unwrap();
            assert_eq!(n, 1);
            // the read: the full stop, the playback of the frame, run, one read of its bytes
            let at = board.log.len();
            assert_eq!(scope.read(&mut board, range.prefix(n).unwrap(), v.points).unwrap().len(), 1);
            let ctrl = writes_to_from(&board, at, acq::scu::CTRL);
            assert_eq!(ctrl[0] & SCU_RUN, 0, "the stop before the playback");
            assert_eq!(ctrl.last().map(|w| w & SCU_RUN), Some(SCU_RUN));
            assert_eq!(writes_to_from(&board, at, 0x400c).last(), Some(&(RANGE_SELECT | PLAYBACK)));
            assert_eq!(*board.reads.last().unwrap(), frame_bytes(v.points, 1));
            assert!(scope.check_handover().unwrap_err().contains("run request"), "a playback is no hand-over");
            // the stop: run cleared last, the start's rising edge on the channel left as it was
            let at = board.log.len();
            scope.stop(&mut board);
            assert_eq!(writes_to_from(&board, at, acq::scu::CTRL).last().map(|w| w & SCU_RUN), Some(0));
            assert_eq!(scope.fpga.s4004 & SCU_RUN, 0);
            assert!(board
                .log
                .iter()
                .all(|x| !(x.0 == 'w' && x.1 == acq::scu::MODE) || x.2 & CHANNEL_MASK & !(1 << ch) == 0));
            assert_eq!(scope.s201c & trig::PATTERN, trig::EDGE_PATTERN);
            assert_eq!((scope.s201c & trig::EVENT, scope.s2034 & trig::EVENT), (0, 0));
            assert_eq!(scope.s205c & (trig::TRIGGER_MODE | trig::PROCESSING_BYPASS), 0);
            assert_ne!(scope.s1004 & spu::TRIGGER_PEAK_RISING, 0);
            scope.check_handover().unwrap();
            for c in 0..4 {
                let mut other = scope;
                other.shape = AcquisitionShape::Single(SingleChannel::from_index(c).unwrap());
                assert_eq!(other.check_handover().is_ok(), c == ch, "CH{}'s shadows as CH{}'s", ch + 1, c + 1);
            }
        }
    }

    #[test]
    fn ch1_ch4_start_with_two_distinct_front_ends_and_read_one_interleaved_frame() {
        let mut io = Board::default();
        let mut adc = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { adjust: 1, ..Fpga::default() };
        let mut a = test_cal();
        a.selection.channel = 0;
        let s1 = settings();
        let s4 = Settings { offset_nv: -100_000_000, level_nv: 50_000_000, ..s1 };
        let mut b = test_cal();
        b.record.gain = 2.75;
        b.record.zero += 100;
        let mut afe = PairInputs::Ch1Ch4.channels().map(|ch| AfeShadow::new(ch, shadows()));
        let h = Horizontal { timebase_fs: 2_000_000_000, ..FIRST_HORIZONTAL };
        let mode = start::PairMode::fixture(PairInputs::Ch1Ch4, test_adc_fields());
        let (mut scope, v) =
            start_pair(&mut io, [(&a, &s1), (&b, &s4)], &h, (&mut adc, &mut fpga), &mut afe, &mode).unwrap();
        assert_eq!((v.rate, v.q, v.points, v.trigger_index()), (500_000_000, 1024, 10_000, 5000));
        assert_eq!(writes_to(&io, spu::RATE), [0x8004]);
        assert_eq!(writes_to(&io, spu::TRANSMIT_MAIN), [10_000], "the transmit count is per lane");
        assert_eq!(writes_to(&io, start::ADJUST), [0, 0]);
        assert!(!io.log.iter().any(|e| e == &('s', start::BYPASS_WAIT_US as u32, 0)));
        assert_eq!(scope.s1080, 0x00f0_00f0);
        assert_eq!(&writes_to(&io, spu::FINE_DELAY_MAIN)[1..], &[0xc001_0007, 0xc002_0007]);
        assert_eq!(scope.fpga.s105c, 0xaaaa_5555);
        assert_eq!(writes_to(&io, spu::MAIN_GAINS[0]), writes_to(&io, spu::MAIN_GAINS[2]),);
        assert_ne!(writes_to(&io, spu::MAIN_GAINS[0]), writes_to(&io, spu::MAIN_GAINS[1]));
        assert_eq!(writes_to(&io, spu::MAIN_GAINS[1]), writes_to(&io, spu::MAIN_GAINS[3]));
        assert_eq!(io.gears.iter().map(|g| g.0).collect::<Vec<_>>(), [0, 3]);
        assert_eq!(
            io.afe.iter().filter(|x| x.1 == OFFSET_DAC).map(|x| (x.0, x.2)).collect::<Vec<_>>(),
            [(0, OffsetDac::of(&a).code(s1.offset_nv)), (3, OffsetDac::of(&b).code(s4.offset_nv))],
        );
        assert_ne!(writes_to(&io, 0x2004), writes_to(&io, 0x20c0));
        let range = CaptureRange::new(v.cap, 0, NonZeroU32::MIN).unwrap();
        scope.capture(&mut io, range);
        assert_eq!(scope.poll(&mut io, range).unwrap().0, 1);
        let mut wire = vec![0xdb; 16];
        for i in 0..10_000u16 {
            wire.extend(i.to_le_bytes());
            wire.extend((60_000 - i).to_le_bytes());
        }
        io.stream = Some(wire);
        let frames = scope.read(&mut io, range, v.points).unwrap();
        scope.stop(&mut io);
        scope.check_handover().unwrap();
        assert_eq!(io.reads, [40_016]);
        assert_eq!(frames[0].prefix, [0xdb; 16]);
        let [first, second] = frames[0].pair_codes();
        assert_eq!(first, (0..10_000).collect::<Vec<_>>());
        assert_eq!(second, (0..10_000).map(|i| 60_000 - i).collect::<Vec<_>>());
        assert_eq!(scope.mask(), 9);

        let at = io.log.len();
        let waves = [(wpu(a.record.gain), s1.vertical.band), (wpu(b.record.gain), s4.vertical.band)];
        scope
            .pair_trigger(
                &mut io,
                (AnalogChannel::Ch4, crate::mho::tpu::Slope::Rising, EdgeFilter::default(), [&s1, &s4]),
                &h,
                waves,
                s1.sweep,
            )
            .unwrap();
        assert_eq!(scope.s201c & trig::SOURCE, 0x4706);
        assert_eq!(scope.s208c & !trig::IIR_KEEP, 0x800c);
        assert_eq!(&writes_to_from(&io, at, spu::FINE_DELAY_MAIN)[1..], &[0xc001_0007, 0xc002_0007]);
        assert!(writes_to_from(&io, at, 0x2004).is_empty());
        assert_eq!(writes_to_from(&io, at, 0x20c0).len(), 1);
        assert_eq!(scope.mask(), 9);
    }

    #[test]
    fn grouped_normal_keeps_active_inputs_at_their_wire_slots() {
        use crate::mho::{range::ChannelAdc, tpu::Slope};
        let payload = vec![0; 0x790];
        let h = Horizontal { timebase_fs: 2_000_000_000, ..FIRST_HORIZONTAL };
        for mask in [3u32, 5, 6, 9, 10, 12, 7, 11, 13, 14, 15] {
            let first = AnalogChannel::from_index(mask.trailing_zeros() as usize).unwrap();
            let shape = AcquisitionShape::from_mask(mask, first).unwrap();
            let mut io = Board::default();
            let mut adc = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
            let mut fpga = Fpga { adjust: 0x11, s105c: 0x5555_5555, ..Fpga::default() };
            let mode = if let Some(inputs) = shape.pair_inputs() {
                ChannelAdc::Pair(start::pair_fields(&payload, inputs).unwrap())
            } else {
                ChannelAdc::Quad(start::quad_fields(&payload).unwrap())
            };
            let cal = |lane| {
                shape.physical_input(lane).map(|ch| {
                    let mut c = test_cal();
                    c.selection.channel = ch.index();
                    c.adc = mode.clone();
                    c.record.gain = 1.0 + ch.index() as f64 * 0.6;
                    c
                })
            };
            let cal = [cal(0), cal(1), cal(2), cal(3)];
            let settings = std::array::from_fn::<_, 4, _>(|lane| Settings {
                offset_nv: -(lane as i64) * 10_000_000,
                ..settings()
            });
            let channels = std::array::from_fn(|i| cal[i].as_ref().map(|c| (c, &settings[i])));
            let mut afe = std::array::from_fn(|i| shape.physical_input(i).map(|ch| AfeShadow::new(ch, shadows())));
            let (mut scope, v) =
                grouped::start_group(&mut io, shape, channels, &h, (&mut adc, &mut fpga), &mut afe).unwrap();
            let quad = shape.lanes() == 4;
            if quad {
                let at = io.log.len();
                let old = (wpu(1.0), Band::Full);
                assert!(scope.horizontal_for(&mut io, &h, old, (!quad).then_some(old), Sweep::Auto).is_err());
                assert_eq!(io.log.len(), at);
            }
            assert_eq!(v.rate, 500_000_000);
            assert_eq!(writes_to(&io, spu::RATE), [if quad { 0x8002 } else { 0x8004 }]);
            assert_eq!(writes_to(&io, start::ADJUST), [0x10, 0x10]);
            assert!(!io.log.iter().any(|e| e == &('s', start::BYPASS_WAIT_US as u32, 0)));
            assert_eq!(
                io.gears.iter().map(|g| g.0).collect::<Vec<_>>(),
                shape.active().map(|(_, ch)| ch.index()).collect::<Vec<_>>()
            );
            assert_eq!(scope.s1080, if quad { 0x0078_0078 } else { 0x00f0_00f0 });
            assert_eq!(scope.s1084, if quad { 0x0078_0078 } else { 0 });
            let range = CaptureRange::new(v.cap, 0, NonZeroU32::MIN).unwrap();
            scope.capture(&mut io, range);
            let mut wire = vec![0xdb; 16];
            for i in 0..v.points as u16 {
                for lane in 0..shape.lanes() as u16 {
                    wire.extend((i + 10_000 * lane).to_le_bytes());
                }
            }
            io.stream = Some(wire);
            let frames = scope.read(&mut io, range, v.points).unwrap();
            scope.stop(&mut io);
            assert_eq!(frames[0].prefix, [0xdb; 16]);
            assert_eq!(io.reads, [frame_bytes(v.points, shape.lanes())]);
            let waves = std::array::from_fn(|i| {
                cal[i]
                    .as_ref()
                    .map(|c| GroupWave { settings: settings[i], wave: (wpu(c.record.gain), settings[i].vertical.band) })
            });
            for (lane, master) in shape.active() {
                let selected = shape.with_trigger(master).unwrap();
                let mut init = Board::default();
                let mut adc = adc.clone();
                let mut fpga = Fpga::default();
                let (started, _) =
                    grouped::start_group(&mut init, selected, channels, &h, (&mut adc, &mut fpga), &mut afe).unwrap();
                assert_eq!(started.channel(), master);
                assert_eq!(writes_to(&init, master.comparator_a()).len(), 1);
                let words = frames[0].lane_codes(shape.lane_mode(), lane).unwrap();
                assert_eq!((words[0], words[1]), ((lane * 10_000) as u16, (lane * 10_000 + 1) as u16));
                let at = io.log.len();
                scope
                    .group_trigger(
                        &mut io,
                        (master, Some((Slope::Rising, EdgeFilter::default()))),
                        (&h, Processing::Normal),
                        waves,
                        Sweep::Auto,
                    )
                    .unwrap();
                scope.check_handover().unwrap();
                assert_eq!(scope.channel(), master);
                assert_eq!(scope.mask(), mask);
                let delay = writes_to_from(&io, at, spu::FINE_DELAY_MAIN);
                assert_eq!(
                    &delay[1..],
                    if quad {
                        &[0xc001_0007, 0xc002_0007, 0xc004_0007, 0xc008_0007][..]
                    } else {
                        &[0xc001_0007, 0xc002_0007]
                    }
                );
                assert!(
                    writes_to_from(&io, at, start::FINE_GAIN).is_empty(),
                    "a source switch does not replay the ADC"
                );
                let off_center = Horizontal { delay_fs: 1_000_000, ..h };
                let at = io.log.len();
                let moved = scope
                    .group_trigger(
                        &mut io,
                        (master, Some((Slope::Rising, EdgeFilter::default()))),
                        (&off_center, Processing::Normal),
                        waves,
                        Sweep::Auto,
                    )
                    .unwrap();
                // At a half-sample phase the master rounds up. A negative
                // channel residual falls below the boundary and rounds down.
                assert_eq!(moved.post_fine, -moved.dt / 2);
                let reference = master.index();
                let quad_phase = [0, -2, -1, -3];
                for (wire, word) in writes_to_from(&io, at, spu::FINE_DELAY_MAIN).into_iter().skip(1).enumerate() {
                    let c = if quad { wire } else { shape.physical_input(wire).unwrap().index() };
                    let nonnegative = if quad {
                        quad_phase[c] >= quad_phase[reference]
                    } else {
                        c == reference
                            || match reference {
                                0 => false,
                                1 => c == 0,
                                2 => c != 3,
                                _ => true,
                            }
                    };
                    assert_eq!(
                        word & 0xffff,
                        if nonnegative { 7 } else { 6 },
                        "mask {mask:#x}, master {reference}, input {c}"
                    );
                }
            }
        }
    }

    #[test]
    fn pair_source_switch_reprograms_each_delay_stage_for_the_requested_rate() {
        use crate::mho::tpu::Slope;
        // The channel and coarse words match at centred 10k and zero
        // deskew. Both main fine codes round to 7, whichever input triggers.
        let vectors = [
            (2_000_000_000, SingleChannel::Ch4, 500_000_000, 0x8004, 1, 0x10060),
            (20_000_000_000, SingleChannel::Ch1, 50_000_000, 0, 5, 0x100d0),
            (20_000_000_000, SingleChannel::Ch4, 50_000_000, 0, 5, 0x100d0),
            (100_000_000_000, SingleChannel::Ch1, 10_000_000, 0, 25, 0x100d0),
            (100_000_000_000, SingleChannel::Ch4, 10_000_000, 0, 25, 0x100d0),
            (2_000_000_000, SingleChannel::Ch1, 500_000_000, 0x8004, 1, 0x10060),
        ];
        let settings = settings();
        let waves = [(wpu(1.0), Band::Full); 2];
        let mut scope = Scope { shape: test_shape(true, AnalogChannel::Ch1), s4008: PAIR_MASK, ..Scope::default() };
        for (fs, source, rate, ctrl, low, delay) in vectors {
            let h = Horizontal { timebase_fs: fs, ..FIRST_HORIZONTAL };
            let mut io = Board::default();
            let v = scope
                .pair_trigger(
                    &mut io,
                    (source, Slope::Rising, EdgeFilter::default(), [&settings; 2]),
                    &h,
                    waves,
                    Sweep::Normal,
                )
                .unwrap();
            assert_eq!((v.rate, v.memory_start, v.post_fine), (rate, 0, 0));
            let timing = io
                .log
                .iter()
                .filter_map(|&(op, reg, word)| {
                    (op == 'w' && matches!(reg, 0x1080 | 0x1084 | 0x10d0 | 0x10d8 | 0x1328 | 0x1120 | 0x1128))
                        .then_some((reg, word))
                })
                .collect::<Vec<_>>();
            assert_eq!(
                timing,
                [
                    (0x1080, 0x00f0_00f0),
                    (0x1084, 0),
                    (0x10d0, ctrl),
                    (0x10d8, low),
                    (0x1328, delay),
                    (0x1120, 0xc00f_0000),
                    (0x1120, 0x4000_0000),
                    (0x1120, 0x4001_0000),
                    (0x1120, 0x4002_0000),
                    (0x1128, 0xc000_0000),
                    (0x1128, 0xc001_0007),
                    (0x1128, 0xc002_0007),
                ]
            );
            assert!(io.afe.is_empty() && io.gears.is_empty());
            assert!(!io.log.iter().any(|e| e.1 == acq::ADC_SPI || e == &('s', start::BYPASS_WAIT_US as u32, 0)));
            assert_eq!(scope.channel(), source);
            assert_eq!(scope.mask(), PAIR_MASK);
            assert_eq!(scope.s226c & trig::AUTO_ENABLE, 0);
            scope.check_handover().unwrap();
        }
    }

    #[test]
    fn pair_readout_lengths_do_not_let_frames_share_a_prefix_or_accept_a_short_frame() {
        let mut wire = Vec::new();
        for frame in 1..=2u16 {
            wire.extend([frame as u8; 16]);
            wire.extend([frame * 100, frame, frame * 200, frame * 2].into_iter().flat_map(u16::to_le_bytes));
        }
        let got = decode_lanes(&wire, 2, 2, 2).unwrap();
        assert_eq!((got[0].prefix, got[1].prefix), ([1; 16], [2; 16]));
        assert_eq!(got[0].pair_codes(), [vec![100, 200], vec![1, 2]]);
        assert_eq!(got[1].pair_codes(), [vec![200, 400], vec![2, 4]]);
        assert!(decode_lanes(&wire[..wire.len() - 2], 2, 2, 2).is_err());
    }

    // Break it catches: a horizontal change that writes another register order or another last word to a register
    // than a start at that setting does from its acquisition words on (the acquisition, the horizontal words, the
    // waveform gain, the mask unit, the system words, AUTO's timers of the new time base, the fine-trigger enable), the
    // shadows left otherwise than by such a start, the ADC channel mode or a census written again, the lane inversion
    // or filter flags of the board lost, a refused setting or an open bracket that writes, a view other than `view`'s.
    #[test]
    fn a_horizontal_change_is_the_configuration_of_a_start_at_it() {
        let s = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let w = wpu(test_cal().record.gain);
        let us = 1_000_000_000;
        for to in [
            Horizontal { timebase_fs: 2 * us, depth: 10_000, delay_fs: -4 * us },
            Horizontal { timebase_fs: 50 * us, depth: 10_000, delay_fs: 0 },
            Horizontal { timebase_fs: 500 * us, depth: 1_000_000, delay_fs: 100 * us },
            Horizontal { timebase_fs: 200_000_000, depth: 1000, delay_fs: 0 },
            FIRST_HORIZONTAL,
        ] {
            for inverting in [false, true] {
                let mut want = Board { inverting, ..Default::default() };
                let started = configured_at(&mut want, &s, &to);
                let mut b = Board { inverting, ..Default::default() };
                let mut scope = configured(&mut b, &s);
                let n = b.log.len();
                let v = scope.horizontal(&mut b, &to, &w, Band::Full, Sweep::Auto).unwrap();
                assert_eq!(v, view(&to).unwrap());
                assert_eq!(scope, started, "{:?}: the shadows of a start at it", to);
                let change = &b.log[n..];
                let k = want.log.iter().rposition(|x| x.1 == 0x3000 || x.1 == 0x3004).unwrap();
                let k = k + want.log[k..].iter().position(|x| x.0 == 'w' && x.1 == spu::ACQUISITION).unwrap();
                let pass = &want.log[k..];
                assert_eq!(pass[0].2 & spu::ADC_ORDERING, spu::ADC_ORDERING, "the acquisition's first word");
                let order = |l: &[(char, u32, u32)]| l.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>();
                assert_eq!(order(change), order(pass), "{:?}", to);
                for &(_, reg, _) in pass {
                    let last = |l: &[(char, u32, u32)]| l.iter().rev().find(|x| x.0 == 'w' && x.1 == reg).map(|x| x.2);
                    assert_eq!(last(change), last(pass), "{:?}: {:#x}", to, reg);
                }
                assert!(!change.iter().any(|x| x.1 == 0x3000 || x.0 == 'a' || x.0 == 'g'));
                let inv = writes_to_from(&b, n, spu::ACQUISITION).last().map(|x| x & spu::INVERSION);
                assert_eq!(inv, Some(if inverting { spu::INVERSION } else { 0 }));
            }
        }
        // the board's 20 MHz flags stay; a refused setting or an open bracket writes nothing
        let mut b = Board::default();
        let mut scope = configured(&mut b, &s);
        let to = Horizontal { timebase_fs: 2 * us, depth: 10_000, delay_fs: 0 };
        let n = b.log.len();
        scope.horizontal(&mut b, &to, &w, Band::Limit20, Sweep::Normal).unwrap();
        assert_eq!(
            writes_to_from(&b, n, spu::ACQUISITION).last().map(|x| x & spu::FILTER_FLAGS),
            Some(spu::FILTER_FLAGS)
        );
        assert_eq!(writes_to_from(&b, n, trig::AUTO), [0], "NORMAL");
        assert_eq!(writes_to_from(&b, n, trig::AUTO_TIMEOUT), [auto_ticks(2 * us, HOLDOFF_FS).1]);
        let before = (b.log.len(), scope);
        let e =
            scope.horizontal(&mut b, &Horizontal { depth: 5_000_000, ..to }, &w, Band::Full, Sweep::Auto).unwrap_err();
        assert!(e.contains("not covered"), "{}", e);
        scope.fpga.s1000 |= BRACKET;
        assert!(scope.horizontal(&mut b, &to, &w, Band::Full, Sweep::Auto).unwrap_err().contains("bit 8"));
        assert_eq!(b.log.len(), before.0);
    }

    // Break it catches: an offset change whose DAC code or level words differ from what a start with that setting
    // writes, the DAC write outside its own bracket of 0x1000 bit 8 or with another bit of 0x1000 changed, the level
    // pairs not rewritten after the offset (their codes hold it), another chip or register written, a level change
    // writing more than the two pairs.
    #[test]
    fn the_offset_and_level_change_as_a_start_with_them_writes_them() {
        let first = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let bench = Settings { offset_nv: -150_000_000, level_nv: 150_000_000, sweep: Sweep::Auto, vertical: FIRST };
        let mut want = Board::default();
        configured(&mut want, &bench);
        let dac = want.afe.iter().rev().find(|a| a.1 == 0x28).unwrap().2;
        let level_a = trig::LEVEL_A[3];
        let level_b = level_a + 4;
        let pairs = (writes_to(&want, level_a)[0], writes_to(&want, level_b)[0]);
        let mut board = Board::default();
        let mut scope = configured(&mut board, &first);
        let s1000 = scope.fpga.s1000;
        let (n, afe) = (board.log.len(), board.afe.len());
        let gain = wpu(test_cal().record.gain).effective;
        let code = scope.set_offset(&mut board, &OffsetDac::of(&test_cal()), gain, &bench).unwrap();
        assert_eq!(code, dac);
        let ev: Vec<(char, u32, u32)> = board.log[n..].to_vec();
        assert_eq!(
            ev,
            [
                ('w', 0x1000, s1000 | BRACKET),
                ('a', 0x28, dac as u32),
                ('w', 0x1000, s1000),
                ('w', level_a, pairs.0),
                ('w', level_b, pairs.1),
            ]
        );
        assert_eq!(board.afe[afe..], [(CHANNEL, 0x28, dac)]);
        assert_eq!(scope.fpga.s1000, s1000);
        // the level alone: the two pairs, as a start at that level writes them
        let level = Settings { level_nv: 100_000_000, ..bench };
        let mut want = Board::default();
        configured(&mut want, &level);
        let n = board.log.len();
        let words = scope.set_level(&mut board, gain, OFFSET_LIMITS_NV[0], &level).unwrap();
        let ev: Vec<(u32, u32)> = board.log[n..].iter().map(|x| (x.1, x.2)).collect();
        assert_eq!(ev, [(level_a, writes_to(&want, level_a)[0]), (level_b, writes_to(&want, level_b)[0])]);
        assert_eq!(words, (ev[0].1, ev[1].1));
        // back at the first target's offset: its DAC code again
        let mut back = Board::default();
        configured(&mut back, &first);
        let zero = back.afe.iter().rev().find(|a| a.1 == 0x28).unwrap().2;
        assert_eq!(scope.set_offset(&mut board, &OffsetDac::of(&test_cal()), gain, &first).unwrap(), zero);
    }

    // Break it catches: the level words not centred on the level plus the offset (the comparator compares codes, whose
    // ground the offset moves), the noise halves swapped or of another width, the gain not divided: worked words for
    // CH4 at level 150 mV with the gain 1.25, before and after an offset of -150 mV alone.
    #[test]
    fn an_offset_alone_moves_the_level_words_by_its_codes() {
        let at = |offset_nv| Settings { offset_nv, level_nv: 150_000_000, sweep: Sweep::Auto, vertical: FIRST };
        let mut board = Board::default();
        let mut scope = configured(&mut board, &at(0));
        let level_a = scope.channel().comparator_a();
        let first = (writes_to(&board, level_a), writes_to(&board, level_a + 4));
        // 32768 + 22500 / 1.25 = 50768 at the level, its noise halves (15000001 nV) at 48967 and 52568
        assert_eq!(first, (vec![0xbf47_c650], vec![0xc650_cd58]));
        let n = board.log.len();
        scope.set_offset(&mut board, &OffsetDac::of(&test_cal()), 1.25, &at(-150_000_000)).unwrap();
        let w: Vec<(u32, u32)> =
            board.log[n..].iter().filter(|x| x.1 != 0x1000 && x.0 == 'w').map(|x| (x.1, x.2)).collect();
        // the level plus the offset is 0: 32768, the halves at 30967 and 34568
        assert_eq!(w, [(level_a, 0x78f7_8000), (level_a + 4, 0x8000_8708)]);
    }

    // Break it catches: a failed DAC write leaving 0x1000 bit 8 set (on the board or in the shadow the stop sequence
    // composes from), the level pairs written after it, the error not passed on.
    #[test]
    fn a_failed_dac_write_closes_its_bracket_and_writes_no_level() {
        let mut board = Board::default();
        let mut scope =
            configured(&mut board, &Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST });
        let s1000 = scope.fpga.s1000;
        board.afe_fail = Some(OFFSET_DAC);
        let n = board.log.len();
        let bench = Settings { offset_nv: -150_000_000, level_nv: 150_000_000, sweep: Sweep::Auto, vertical: FIRST };
        let e = scope.set_offset(&mut board, &OffsetDac::of(&test_cal()), 1.25, &bench).unwrap_err();
        assert!(e.contains("register 0x28") && e.contains("the bracket closed again"), "{}", e);
        assert_eq!(board.log[n..], [('w', 0x1000, s1000 | BRACKET), ('w', 0x1000, s1000)]);
        assert_eq!(scope.fpga.s1000, s1000);
    }

    // Break it catches: the limits of another scale or a level range not around the screen's centre (minus the
    // offset), a boundary value refused or one beyond it taken, a refused setting or an open bracket that writes.
    #[test]
    fn an_offset_or_level_beyond_the_limits_writes_nothing() {
        assert_eq!(level_limits(0, SCALE_NV), (-225_000_000, 225_000_000));
        assert_eq!(level_limits(-150_000_000, SCALE_NV), (-75_000_000, 375_000_000));
        let s = |offset_nv, level_nv| Settings { offset_nv, level_nv, sweep: Sweep::Normal, vertical: FIRST };
        for ok in [s(1_000_000_000, -1_225_000_000), s(-1_000_000_000, 1_225_000_000), s(-150_000_000, -75_000_000)] {
            assert!(check_settings(&ok, OFFSET_LIMITS_NV[0]).is_ok(), "{:?}", ok);
        }
        for (bad, why) in [
            (s(1_000_000_001, -1_000_000_000), "offset is beyond ±1000 mV"),
            (s(-1_000_000_001, 1_000_000_000), "offset is beyond ±1000 mV"),
            (s(-150_000_000, 375_000_001), "outside -75 to 375 mV at the offset -150 mV"),
            (s(0, -225_000_001), "outside -225 to 225 mV"),
            (s(i64::MIN, 0), "offset is beyond"),
            (s(0, i64::MIN), "outside -225 to 225 mV"),
        ] {
            assert!(check_settings(&bad, OFFSET_LIMITS_NV[0]).unwrap_err().contains(why), "{:?}", bad);
            let mut board = Board::default();
            let mut scope = configured(&mut board, &s(0, 0));
            let n = (board.log.len(), board.afe.len());
            assert!(scope.set_offset(&mut board, &OffsetDac::of(&test_cal()), 1.25, &bad).is_err());
            assert!(scope.set_level(&mut board, 1.25, OFFSET_LIMITS_NV[0], &bad).is_err());
            assert_eq!((board.log.len(), board.afe.len()), n, "nothing written");
        }
        let mut board = Board::default();
        let mut scope = configured(&mut board, &s(0, 0));
        scope.fpga.s1000 |= BRACKET;
        let n = board.log.len();
        let e = scope.set_offset(&mut board, &OffsetDac::of(&test_cal()), 1.25, &s(0, 0)).unwrap_err();
        assert!(e.contains("bit 8 is set"), "{}", e);
        assert_eq!(board.log.len(), n);
        // at the limits a made-up coefficient of 61 µV a count (2^-14 V) keeps the DAC code inside its range
        let dac = OffsetDac { key: SCALE_NV, zero: 32_768, lsb: 1.0 / 16_384.0, input: 0 };
        assert_eq!((dac.code(1_000_000_000), dac.code(-1_000_000_000)), (16_384, 49_152));
    }

    // Break it catches: a sweep bit of 0x4020 (7 or 11, which no initialization write sets), the SCU's own auto
    // trigger, the zone trigger or the mask's stop written, or the save bits lost, with either sweep.
    #[test]
    fn the_0x4020_word_is_the_expected_word_whatever_the_sweep() {
        for sweep in [Sweep::Auto, Sweep::Normal] {
            let mut board = Board { gate_after: 1, frames: 1, ..Default::default() };
            let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
            let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
            let s = Settings { sweep, ..settings() };
            let afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
            let (_, res) = run(&mut board, &test_cal(), &s, &mut shadows, &mut fpga, &afe, 1, &Overrides::default());
            res.unwrap();
            let w = writes_to(&board, spu::SCU_MASK);
            assert_eq!(w, [spu::MASK_SAVE_PASS | spu::MASK_SAVE_FAIL], "{:?}", sweep);
            let never = spu::SWEEP_STATUS_AUTO
                | spu::SWEEP_STATUS_NORMAL
                | spu::SCU_AUTO
                | spu::ZONE_TRIGGER
                | spu::MASK_STOP
                | spu::SCU_MASK_ENABLE;
            assert!(w.iter().all(|v| v & never == 0));
            let auto = writes_to(&board, trig::AUTO);
            assert!(auto.iter().all(|&v| v == if sweep == Sweep::Auto { 1 } else { 0 }), "the sweep is 0x226c's");
        }
    }

    /// The first target configured on `board` with `s`: the shadows, and CH4's front-end shadows as it left them.
    fn configured_afe(board: &mut Board, s: &Settings) -> (Scope, [u16; 0x40]) {
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
        let afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
        let (r, res) = start(
            board,
            &test_cal(),
            s,
            &FIRST_HORIZONTAL,
            &mut shadows,
            &mut fpga,
            &afe,
            &Overrides::default(),
            false,
        );
        let mut a = [0u16; 0x40];
        for (reg, w) in r.afe_input {
            a[reg as usize] = w;
        }
        (res.unwrap().0, a)
    }

    // Break it catches: an offset or level change through `change` writing other events than `set_offset` and
    // `set_level` (the start's words), a change writing anything when nothing but the level changed beyond the pairs.
    #[test]
    fn a_change_of_the_offset_or_level_alone_is_set_offset_and_set_level() {
        let first = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let bench = Settings { offset_nv: -150_000_000, level_nv: 150_000_000, ..first };
        let c = test_cal();
        let mut a = Board::default();
        let mut sa = configured(&mut a, &first);
        let n = a.log.len();
        sa.set_offset(&mut a, &OffsetDac::of(&c), wpu(c.record.gain).effective, &bench).unwrap();
        let mut b = Board::default();
        let (mut sb, mut afe) = configured_afe(&mut b, &first);
        sb.change(&mut b, &mut afe, (&first, &c), (&bench, &c)).unwrap();
        assert_eq!(a.log[n..], b.log[n..]);
        assert_eq!(afe[0x28], OffsetDac::of(&c).code(-150_000_000));
        let level = Settings { level_nv: 100_000_000, ..bench };
        let m = b.log.len();
        sb.change(&mut b, &mut afe, (&bench, &c), (&level, &c)).unwrap();
        let w: Vec<u32> = b.log[m..].iter().map(|x| x.1).collect();
        let a = sb.channel().comparator_a();
        assert_eq!(w, [a, a + 4]);
    }

    // Break it catches: a scale change with the triplet (the CPU writes none for a scale), without the gear,
    // the new record's DAC code or waveform words, the level words of the old scale or gain, the 0x1004 flags written;
    // a bandwidth change without its triplet first or its flags; the shadows not following.
    #[test]
    fn a_scale_or_bandwidth_change_applies_the_new_record() {
        let first = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let c = test_cal();
        let mut b = Board::default();
        let (mut scope, mut afe) = configured_afe(&mut b, &first);
        let mut to_cal = cal_with([1, 2, 2, 3, 0, 3, 0], 100_000_000, [1, 2, 3, 4, 5, 6, 0], [0, 3, 15, 0, 0]);
        to_cal.record.gain = 2.5;
        let to = Settings {
            offset_nv: -2_000_000_000,
            level_nv: 2_100_000_000,
            vertical: Vertical { scale_nv: 100_000_000, ..FIRST },
            ..first
        };
        let (n, na) = (b.log.len(), b.afe.len());
        scope.change(&mut b, &mut afe, (&first, &c), (&to, &to_cal)).unwrap();
        let afe_writes: Vec<u8> = b.afe[na..].iter().map(|x| x.1).collect();
        assert_eq!(afe_writes.len(), 27);
        assert_ne!(afe_writes[0], 0x2e, "no triplet with the scale alone");
        assert_eq!(b.gears.last(), Some(&(CHANNEL, 4)));
        let dac = OffsetDac::of(&to_cal).code(to.offset_nv);
        assert_eq!(b.afe.last(), Some(&(CHANNEL, 0x28, dac)));
        assert_eq!(afe[0x28], dac);
        let w = wpu(2.5);
        let ev: Vec<(u32, u32)> =
            b.log[n..].iter().filter(|x| x.0 == 'w' && x.1 != 0x1000).map(|x| (x.1, x.2)).collect();
        assert_eq!(ev[0], (start::COARSE_GAIN, 0xaaaa_aaaa), "the waveform words after the front end");
        assert_eq!(
            ev[1..5],
            [(0x14c8, w.gain_word), (0x14d4, w.gain_word), (0x14e0, w.gain_word), (0x14ec, w.gain_word)]
        );
        let (la, lb) = levels(&to, w.effective);
        let a = scope.channel().comparator_a();
        assert_eq!(ev[ev.len() - 2..], [(a, la), (a + 4, lb)]);
        assert_eq!(ev.len(), 17 + 2, "no 0x1004 with the bandwidth unchanged");
        // the 20 MHz limit at 100 mV/div: the triplet (0, 0, 5) first, then the range; the flags set
        let mut m20 = to_cal.clone();
        m20.selection.selector = 2;
        let lim = Settings { vertical: Vertical { band: Band::Limit20, ..to.vertical }, ..to };
        let s1004 = scope.s1004;
        let (n, na) = (b.log.len(), b.afe.len());
        scope.change(&mut b, &mut afe, (&to, &to_cal), (&lim, &m20)).unwrap();
        assert_eq!(b.afe[na].1, 0x2e);
        assert_eq!(b.afe[na].2 & afe_init::FILTER_MASK, 0x0005);
        let f: Vec<u32> = b.log[n..].iter().filter(|x| x.0 == 'w' && x.1 == spu::ACQUISITION).map(|x| x.2).collect();
        assert_eq!(f, [(s1004 & !spu::FILTER_FLAGS) | spu::FILTER_FLAGS], "the flags set, every other bit kept");
        assert_ne!(s1004 & !spu::FILTER_FLAGS, 0);
        // a calibration of another setting, an offset beyond the new scale's limit: nothing written
        let n = (b.log.len(), b.afe.len(), afe);
        assert!(scope.change(&mut b, &mut afe, (&lim, &m20), (&to, &m20)).unwrap_err().contains("not of the setting"));
        let beyond = Settings { offset_nv: -10_000_000_001, ..lim };
        assert!(scope
            .change(&mut b, &mut afe, (&lim, &m20), (&beyond, &m20))
            .unwrap_err()
            .contains("beyond ±10000 mV"));
        assert_eq!((b.log.len(), b.afe.len(), afe), n);
    }

    // Break it catches: AC not register 7's bit 15 cleared alone (in a bracket, or with another write), DC not setting
    // it, GND writing the front end or keeping the waveform gain, an offset change in GND not moving GND's offset word,
    // leaving GND not restoring the gain.
    #[test]
    fn the_coupling_is_register_7_bit_15_and_gnd_the_waveform_gain() {
        let dc = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let c = test_cal();
        let mut b = Board::default();
        let (mut scope, mut afe) = configured_afe(&mut b, &dc);
        assert_ne!(afe[7] & DC_COUPLING, 0, "the start's DC");
        let ac = Settings { vertical: Vertical { coupling: Coupling::Ac, ..FIRST }, ..dc };
        let n = b.log.len();
        scope.change(&mut b, &mut afe, (&dc, &c), (&ac, &c)).unwrap();
        let ev: Vec<(char, u32, u32)> = b.log[n..].to_vec();
        assert_eq!(ev[0], ('a', 7, (afe[7]) as u32));
        assert_eq!(afe[7] & DC_COUPLING, 0);
        assert_eq!(ev.len(), 1, "AC alone: the coupling bit, the level words unchanged and not written: {:?}", ev);
        let gnd = Settings { vertical: Vertical { coupling: Coupling::Gnd, ..FIRST }, ..dc };
        let (n, na) = (b.log.len(), b.afe.len());
        scope.change(&mut b, &mut afe, (&ac, &c), (&gnd, &c)).unwrap();
        assert_eq!(b.afe.len(), na, "GND writes no front-end register");
        assert!(writes_to_from(&b, n, 0x14c8).iter().all(|&v| v == 0));
        assert_eq!(writes_to_from(&b, n, 0x14d0), [32768]);
        let moved = Settings { offset_nv: -150_000_000, ..gnd };
        let n = b.log.len();
        scope.change(&mut b, &mut afe, (&gnd, &c), (&moved, &c)).unwrap();
        assert_eq!(writes_to_from(&b, n, 0x14d0), [32768 - 22500], "GND's offset word follows the offset");
        assert_eq!(b.afe.last().map(|x| x.1), Some(0x28));
        let back = Settings { vertical: FIRST, ..moved };
        let n = b.log.len();
        scope.change(&mut b, &mut afe, (&moved, &c), (&back, &c)).unwrap();
        assert_eq!(b.log[n], ('a', 7, afe[7] as u32));
        assert_ne!(afe[7] & DC_COUPLING, 0);
        assert_eq!(writes_to_from(&b, n, 0x14c8), [wpu(c.record.gain).gain_word]);
    }

    // Break it catches: a failed front-end write during a range application leaving 0x1000 bit 8 set, the waveform or
    // level words written after it, the shadows taken as written.
    #[test]
    fn a_failed_range_write_closes_its_bracket_and_writes_nothing_more() {
        let first = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let mut b = Board::default();
        let (mut scope, mut afe) = configured_afe(&mut b, &first);
        let s1000 = scope.fpga.s1000;
        let before = afe;
        b.afe_fail = Some(0x23);
        let to_cal = cal_with([1, 2, 2, 3, 0, 3, 0], 100_000_000, [0; 7], [0; 5]);
        let to = Settings { vertical: Vertical { scale_nv: 100_000_000, ..FIRST }, ..first };
        let n = b.log.len();
        let e = scope.change(&mut b, &mut afe, (&first, &test_cal()), (&to, &to_cal)).unwrap_err();
        assert!(e.contains("register 0x23") && e.contains("the bracket closed again"), "{}", e);
        assert_eq!(b.log.last(), Some(&('w', 0x1000, s1000)));
        assert!(!b.log[n..].iter().any(|x| x.1 == 0x14c8 || x.1 == scope.channel().comparator_a()));
        assert_eq!((afe, scope.fpga.s1000), (before, s1000));
    }

    // Break it catches: a failed gear line during the start's or a change's range application leaving 0x1000 bit 8
    // set, a DAC, trigger or waveform write after it.
    #[test]
    fn a_failed_gear_line_closes_the_bracket() {
        let mut board = Board { frames: 1, gear_fail: true, ..Default::default() };
        let (_, res, fpga) = go(&mut board, 1);
        assert!(res.unwrap_err().contains("CH4 gear: the line did not switch"));
        assert_eq!(board.log.last(), Some(&('w', 0x1000, 0)), "0x1000 back as before the bracket");
        assert_eq!(fpga.s1000 & BRACKET, 0);
        assert!(!board.log.iter().any(|x| x.1 == trig::LEVEL_A[3] || x.1 == 0x14c8 || (x.0 == 'a' && x.1 == 0x28)));
        let first = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let mut b = Board::default();
        let (mut scope, mut afe) = configured_afe(&mut b, &first);
        b.gear_fail = true;
        let s1000 = scope.fpga.s1000;
        let to_cal = cal_with([1, 2, 2, 3, 0, 3, 0], 100_000_000, [0; 7], [0; 5]);
        let to = Settings { vertical: Vertical { scale_nv: 100_000_000, ..FIRST }, ..first };
        let n = b.log.len();
        assert!(scope.change(&mut b, &mut afe, (&first, &test_cal()), (&to, &to_cal)).is_err());
        assert_eq!(b.log.last(), Some(&('w', 0x1000, s1000)));
        assert!(!b.log[n..]
            .iter()
            .any(|x| x.1 == scope.channel().comparator_a() || x.1 == 0x14c8 || (x.0 == 'a' && x.1 == 0x28)));
    }

    fn with_lock<T>(name: &str, run: impl FnOnce(crate::mho::lock::Lock, &std::path::Path) -> T) -> T {
        let dir = std::env::temp_dir().join(format!("oos-mho-session-{name}-{}", std::process::id()));
        let path = dir.join("board.lock");
        let lock = crate::mho::lock::take(&path, name).unwrap();
        let result = run(lock, &path);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        result
    }

    fn stop_for_handover(scope: &mut Scope, board: &mut Board, view: &View) {
        scope.capture(board, CaptureRange::new(view.cap, 0, NonZeroU32::MIN).unwrap());
        scope.stop(board);
    }

    #[test]
    fn cleanup_is_owed_before_configure_and_until_publication_succeeds() {
        use crate::mho::{bringup, lock};
        with_lock("cleanup", |board_lock, path| {
            let mut session = Session::new(board_lock);
            session.require_power_cleanup().unwrap();
            let original = "the first rail request failed";
            let mut rails = Vec::new();
            let off = session.shutdown(None::<&mut Board>, || {
                assert!(lock::take(path, "another writer").is_err());
                bringup::power_down(
                    &mut |rail, on| {
                        assert!(!on);
                        rails.push(rail.to_string());
                        Err(format!("{rail} failure"))
                    },
                    &mut |_| {},
                )
            });
            let detail = off.unwrap_err();
            let outcome = format!("{original}; {detail}");
            assert_eq!(rails, bringup::CYCLE_OFF);
            for why in [original, bringup::CYCLE_OFF[0], bringup::CYCLE_OFF[1]] {
                assert!(outcome.contains(why), "{outcome}");
            }
            assert!(session.shutdown(None::<&mut Board>, || panic!("no second shutdown")).is_err());
            assert!(session.configured().is_err());
        });

        for publish in [false, true] {
            with_lock("publish", |board_lock, path| {
                let mut session = Session::new(board_lock);
                session.require_power_cleanup().unwrap();
                assert!(session.accept_handover(Scope::default(), &FIRST_HORIZONTAL).is_err());
                let mut board = Board::default();
                let mut scope = configured(&mut board, &settings());
                stop_for_handover(&mut scope, &mut board, &view(&FIRST_HORIZONTAL).unwrap());
                session.accept_handover(scope, &FIRST_HORIZONTAL).unwrap();
                let result = session.publish(|_| {
                    assert!(lock::take(path, "another writer").is_err());
                    if publish {
                        Ok(())
                    } else {
                        Err("publish failure".into())
                    }
                });
                let mut board = Board::default();
                let mut rails = Vec::new();
                let off = session.shutdown(Some(&mut board), || {
                    bringup::power_down(
                        &mut |rail, _| {
                            rails.push(rail.to_string());
                            (rail != bringup::CYCLE_OFF[0]).then_some(()).ok_or("first off failure".into())
                        },
                        &mut |_| {},
                    )
                });
                assert!(off.is_err());
                if publish {
                    assert!(result.is_ok() && rails.is_empty() && board.log.is_empty());
                } else {
                    assert_eq!(result.unwrap_err(), "publish failure");
                    assert_eq!(rails, bringup::CYCLE_OFF);
                    assert!(off.unwrap_err().contains("first off failure"));
                    assert_eq!(writes_to(&board, acq::scu::CTRL).last(), Some(&0));
                }
            });
        }
    }

    // Break it catches: an orderly retirement that requests a supply, skips the stop of a configured acquisition,
    // releases the lock, leaves the session usable, or lets a hand-over, a second disposition or a shutdown follow it.
    #[test]
    fn retirement_stops_without_a_supply_request_and_closes_the_session() {
        use crate::mho::lock;
        with_lock("retire", |board_lock, path| {
            let mut session = Session::new(board_lock);
            session.require_power_cleanup().unwrap();
            let mut board = Board::default();
            let mut scope = configured(&mut board, &settings());
            stop_for_handover(&mut scope, &mut board, &view(&FIRST_HORIZONTAL).unwrap());
            session.accept_handover(scope, &FIRST_HORIZONTAL).unwrap();
            let mut board = Board::default();
            assert_eq!(session.retire(&mut board), Ok("the stop sequence was requested"));
            assert_eq!(writes_to(&board, acq::scu::CTRL).last(), Some(&0));
            assert!(lock::take(path, "another writer").is_err(), "the lock stays with the session");
            assert!(session.configured().is_err());
            assert!(session.arm(&mut board, CaptureRange::new(1, 0, NonZeroU32::MIN).unwrap()).is_err());
            assert!(session.publish(|_| panic!("no hand-over after a retirement")).is_err());
            assert!(session.retire(&mut board).is_err());
            let off = session.shutdown(Some(&mut board), || panic!("no supply request after a retirement"));
            assert!(off.unwrap_err().contains("left on"));
        });
        with_lock("retire-unconfigured", |board_lock, _| {
            let mut session = Session::new(board_lock);
            session.require_power_cleanup().unwrap();
            let mut board = Board::default();
            assert_eq!(session.retire(&mut board), Ok("no acquisition was configured"));
            assert!(board.log.is_empty());
            assert!(session.shutdown(None::<&mut Board>, || panic!("no supply request")).is_err());
        });
    }

    #[test]
    fn an_afe_or_gear_error_retires_the_session_before_cleanup() {
        use crate::mho::bringup;
        let from = settings();
        let to = Settings { vertical: Vertical { scale_nv: 100_000_000, ..FIRST }, ..from };
        let cal = test_cal();
        let to_cal = cal_with([1, 2, 2, 3, 0, 3, 0], 100_000_000, [0; 7], [0; 5]);
        for gear in [false, true] {
            with_lock("failed-input", |board_lock, _| {
                let mut board = Board::default();
                let (mut scope, afe) = configured_afe(&mut board, &from);
                stop_for_handover(&mut scope, &mut board, &view(&FIRST_HORIZONTAL).unwrap());
                let mut afe = AfeShadow::new(AnalogChannel::Ch4, afe);
                let mut session = Session::new(board_lock);
                session.require_power_cleanup().unwrap();
                session.accept_handover(scope, &FIRST_HORIZONTAL).unwrap();
                board.afe_fail = (!gear).then_some(0x23);
                board.gear_fail = gear;
                let e = session
                    .configured()
                    .unwrap()
                    .change_input(&mut board, &mut afe, (&from, &cal), (&to, &to_cal, EdgeFilter::default()))
                    .unwrap_err();
                assert!(e.contains(if gear { "gear:" } else { "register 0x23" }));
                assert!(e.contains("the bracket closed again"));
                assert!(session.configured().is_err());
                assert!(session.publish(|_| panic!("no hand-over after a failed AFE or gear write")).is_err());
                let mut rails = Vec::new();
                let off = session.shutdown(Some(&mut board), || {
                    bringup::power_down(
                        &mut |rail, _| {
                            rails.push(rail.to_string());
                            Ok(())
                        },
                        &mut |_| {},
                    )
                });
                assert!(off.is_ok());
                assert_eq!(rails, bringup::CYCLE_OFF);
                assert_eq!(writes_to(&board, acq::scu::CTRL).last(), Some(&0));
            });
        }
    }

    #[test]
    fn owned_startup_io_is_stopped_and_released_before_rail_cleanup() {
        struct OwnedIo<'a>(Board, &'a std::cell::Cell<bool>);
        impl Bus for OwnedIo<'_> {
            fn wr(&mut self, offset: u32, word: u32) {
                self.0.wr(offset, word);
            }
            fn rd(&mut self, offset: u32) -> u32 {
                self.0.rd(offset)
            }
        }
        impl start::Io for OwnedIo<'_> {
            fn sleep_us(&mut self, us: u64) {
                self.0.sleep_us(us);
            }
            fn now_us(&mut self) -> u64 {
                self.0.now_us()
            }
        }
        impl Io for OwnedIo<'_> {
            fn afe_write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
                self.0.afe_write(chip, reg, value)
            }
            fn gear(&mut self, chip: usize, code: u8) -> Result<(), String> {
                self.0.gear(chip, code)
            }
            fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String> {
                self.0.c2h(bytes)
            }
        }
        impl Drop for OwnedIo<'_> {
            fn drop(&mut self) {
                assert_eq!(writes_to(&self.0, acq::scu::CTRL).last(), Some(&0));
                self.1.set(true);
            }
        }
        with_lock("release-io", |board_lock, path| {
            let mut session = Session::new(board_lock);
            session.require_power_cleanup().unwrap();
            let mut board = Board::default();
            let mut scope = configured(&mut board, &settings());
            let view = view(&FIRST_HORIZONTAL).unwrap();
            stop_for_handover(&mut scope, &mut board, &view);
            session.accept_handover(scope, &FIRST_HORIZONTAL).unwrap();
            let mut board = Board::default();
            let wrong_bank = CaptureRange::new(view.cap + 1, 0, NonZeroU32::MIN).unwrap();
            assert!(session.arm(&mut board, wrong_bank).is_err());
            assert!(board.log.is_empty());
            let right = CaptureRange::new(view.cap, 0, NonZeroU32::MIN).unwrap();
            session.arm(&mut board, right).unwrap();
            assert!(session.configured().is_err());
            let dropped = std::cell::Cell::new(false);
            let cleanup = session.shutdown_releasing(Some(OwnedIo(board, &dropped)), || {
                assert!(dropped.get());
                assert!(crate::mho::lock::take(path, "another writer").is_err());
                Ok("shutdown requested".into())
            });
            assert!(cleanup.is_ok());
        });
    }

    // Break it catches: a smaller scale with an offset beyond its limit written (the range or the DAC), the clamped
    // offset's DAC code from the old record, the DAC written more than once.
    #[test]
    fn a_smaller_scale_takes_only_an_offset_within_its_limit() {
        let first = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let mut b = Board::default();
        let (mut scope, mut afe) = configured_afe(&mut b, &first);
        let c100 = cal_with([1, 2, 2, 3, 0, 3, 0], 100_000_000, [0; 7], [0; 5]);
        let mut c100 = c100;
        c100.lsb = 1.0 / 2048.0;
        let at100 = Settings {
            offset_nv: -2_000_000_000,
            level_nv: 2_000_000_000,
            vertical: Vertical { scale_nv: 100_000_000, ..FIRST },
            ..first
        };
        scope.change(&mut b, &mut afe, (&first, &test_cal()), (&at100, &c100)).unwrap();
        let c50 = test_cal();
        let beyond = Settings { vertical: FIRST, ..at100 };
        let n = (b.log.len(), b.afe.len(), afe);
        let e = scope.change(&mut b, &mut afe, (&at100, &c100), (&beyond, &c50)).unwrap_err();
        assert!(e.contains("beyond ±1000 mV at 50 mV/div"), "{}", e);
        assert_eq!((b.log.len(), b.afe.len(), afe), n, "nothing written");
        let clamped = Settings { offset_nv: -1_000_000_000, level_nv: 1_000_000_000, ..beyond };
        let na = b.afe.len();
        scope.change(&mut b, &mut afe, (&at100, &c100), (&clamped, &c50)).unwrap();
        let dac: Vec<u16> = b.afe[na..].iter().filter(|x| x.1 == 0x28).map(|x| x.2).collect();
        assert_eq!(dac, [OffsetDac::of(&c50).code(-1_000_000_000)], "once, the new record's code");
        assert_ne!(dac[0], OffsetDac::of(&c100).code(-1_000_000_000));
    }

    /// FNV-1a over a board's whole record: every bus event, front-end write, gear code and stream read.
    fn digest(b: &Board) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |x: u64| {
            for byte in x.to_le_bytes() {
                h = (h ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for e in &b.log {
            eat(e.0 as u64);
            eat(e.1 as u64);
            eat(e.2 as u64);
        }
        b.afe.iter().for_each(|a| eat((a.0 as u64) << 32 | (a.1 as u64) << 16 | a.2 as u64));
        b.gears.iter().for_each(|g| eat((g.0 as u64) << 8 | g.1 as u64));
        b.reads.iter().for_each(|&r| eat(r as u64));
        h
    }

    // Break it catches: any change of the first acquisition's bus sequence, also one in an operation `run` and the
    // `Scope` share (`the_first_target_goes_on_from_its_shadows` compares the two, this one pins both): the digests of
    // two runs on the test board, pinned when the sequence was dumped and reviewed. A deliberate change of the sequence
    // changes them in the same commit, with the dump's difference named in its message.
    #[test]
    fn the_bus_sequence_is_the_reviewed_one() {
        let mut normal = Board { gate_after: 2, frames: 3, ..Default::default() };
        go(&mut normal, 10).1.unwrap();
        let mut auto = Board { gate_after: 1, frames: 9, ..Default::default() };
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga { select: start::SELECT_START | 0x1400_0000, adjust: 1, ..Default::default() };
        let s = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Auto, vertical: FIRST };
        let afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
        run(&mut auto, &test_cal(), &s, &mut shadows, &mut fpga, &afe, 30, &Overrides::default()).1.unwrap();
        assert_eq!(
            (digest(&normal), digest(&auto)),
            (0x2cef_31a8_63db_e0cb, 0x38d3_ebe7_5885_5843),
            "{:#x} {:#x}",
            digest(&normal),
            digest(&auto)
        );
    }

    #[test]
    fn processing_lengths_include_the_divisor_while_sinc_and_playback_keep_their_counts() {
        use Processing::{Average, Normal};
        for mask in 1u32..=15 {
            let first = AnalogChannel::from_index(mask.trailing_zeros() as usize).unwrap();
            let shape = AcquisitionShape::from_mask(mask, first).unwrap();
            // Depth, ms/div, mode, native length, divisor, transmitted points per lane, bytes per frame.
            let cases = match shape.lane_mode() {
                LaneMode::Single => &[(100_000_000, 20, Normal, 100_000_000, 100, 1_000_000, 2_000_016)][..],
                LaneMode::Pair => &[
                    (1_000_000, 2, Normal, 1_000_000, 1, 1_000_000, 4_000_016),
                    (10_000_000, 5, Average(2), 6_250_000, 10, 625_000, 2_500_016),
                    (25_000_000, 5, Average(2), 25_000_000, 25, 1_000_000, 4_000_016),
                    (50_000_000, 10, Normal, 50_000_000, 50, 1_000_000, 4_000_016),
                ],
                LaneMode::Quad => &[(25_000_000, 5, Normal, 25_000_000, 50, 500_000, 4_000_016)],
            };
            for &(depth, ms, mode, native, c, points, bytes) in cases {
                let h = Horizontal { depth, timebase_fs: ms * 1_000_000_000_000, delay_fs: 0 };
                let v = shape.view(&h, mode, RateCells::STANDARD).unwrap();
                assert_eq!((v.memory_length, v.compression, v.points), (native, c, points));
                let mut scope = Scope { shape, ..Scope::default() };
                let mut io = Board { stream: Some(vec![0; bytes]), ..Board::default() };
                let waves = std::array::from_fn(|i| shape.physical_input(i).map(|_| (wpu(1.0), Band::Full)));
                scope.with(&mut io, |s| s.configuration_lanes(&v, waves, 0));
                let range = CaptureRange::new(v.cap, 0, NonZeroU32::MIN).unwrap();
                scope.read(&mut io, range, v.points).unwrap();
                assert_eq!(io.reads, [bytes]);
                assert_eq!(writes_to(&io, 0x1100), [native + c + 720]);
                assert_eq!(writes_to(&io, 0x1104), [native + c + 592]);
                let compression = if c == 1 { 0x4000_0001 } else { 0xc000_0000 | c };
                for offset in [0, 4] {
                    assert_eq!(writes_to(&io, 0x1108 + offset), [(depth - native) / 2]);
                    if mode == Average(2) {
                        assert_eq!(writes_to(&io, 0x1110 + offset), [if native == depth { 0 } else { 0x0393_8430 }]);
                    }
                    assert_eq!(writes_to(&io, 0x1118 + offset), [native + 56]);
                    assert_eq!(writes_to(&io, 0x1170 + offset), [compression]);
                    assert_eq!(writes_to(&io, 0x11f0 + offset), [points]);
                }
            }
        }
    }

    #[test]
    fn five_million_bank_stride_keeps_capture_and_playback_on_the_same_slot() {
        for (mask, bank, points, bytes) in [
            (1, 60, 1_000_000, 2_000_016),
            (9, 30, 1_000_000, 4_000_016),
            (13, 15, 500_000, 4_000_016),
            (15, 15, 500_000, 4_000_016),
        ] {
            let shape = AcquisitionShape::from_mask(mask, AnalogChannel::Ch1).unwrap();
            let lanes = shape.lanes();
            let cap = frame_cap(allocation(5_000_000, lanes));
            let count = run_frames(2_000_000, 1_000_000_000_000, 5_000_000, lanes, cap);
            let mut scope = Scope { shape, ..Scope::default() };
            for slot in [0, bank] {
                let mut io = Board { stream: Some(vec![0; bytes]), ..Board::default() };
                let range = CaptureRange::new(cap, slot, NonZeroU32::new(count).unwrap()).unwrap();
                scope.capture(&mut io, range);
                let readable = scope.gate(&mut io, range).unwrap().unwrap();
                assert_eq!(readable, 1);
                let other = CaptureRange::new(cap, bank - slot, NonZeroU32::MIN).unwrap();
                assert!(scope.gate(&mut io, other).is_err());
                let prefix = range.prefix(readable).unwrap();
                let frames = scope.read(&mut io, prefix, points).unwrap();
                assert_eq!(io.reads, [bytes]);
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].codes.len(), (bytes - 16) / 2);
                for reg in acq::scu::WINDOW {
                    assert_eq!(writes_to(&io, reg), [slot, slot]);
                }
            }
            assert!(CaptureRange::new(cap, 2 * bank, NonZeroU32::MIN).is_err());
        }
    }

    #[test]
    fn a_retained_page_replays_one_slot_with_exact_bytes_and_restores_the_view() {
        let mut io = Board::default();
        let mut scope = Scope { shape: test_shape(true, AnalogChannel::Ch4), ..Scope::default() };
        let h = Horizontal { depth: 10_000_000, timebase_fs: 5_000_000_000_000, delay_fs: 0 };
        let v = view_for(&h, true).unwrap();
        let slot = v.cap;
        assert!(scope.read_retained(&mut io, &v, slot, v.depth - 1..v.depth + 1).is_err());
        assert!(io.log.is_empty() && io.reads.is_empty());
        let mut wire = vec![0xdb; 16];
        for i in 0..8u16 {
            wire.extend(i.to_le_bytes());
            wire.extend((60_000 - i).to_le_bytes());
        }
        io.stream = Some(wire.clone());
        let tail = v.depth - 8;
        let frame = scope.read_retained(&mut io, &v, slot, tail + 1..tail + 3).unwrap();
        assert_eq!(frame.codes, [1, 59_999, 2, 59_998]);
        assert_eq!(io.reads, [48]);
        assert_eq!(writes_to(&io, spu::MAIN_WINDOW_LENGTH), [729, 6_250_730]);
        assert!(writes_to(&io, spu::ZOOM_WINDOW_LENGTH).is_empty());
        assert_eq!(writes_to(&io, spu::MAIN_WINDOW_START), [tail, 1_875_000]);
        assert_eq!(writes_to(&io, spu::SINC_LENGTH_MAIN), [64, 6_250_056]);
        assert_eq!(writes_to(&io, spu::TRANSMIT_MAIN), [8, 625_000]);
        assert_eq!(writes_to(&io, spu::COMPRESSION_MAIN), [0x4000_0001, 0xc000_000a]);
        assert_eq!(writes_to(&io, acq::scu::WINDOW[0]), [slot]);
        assert!(writes_to(&io, spu::FINE_DELAY_MAIN).is_empty());
        assert_eq!(scope.fpga.s4004 & SCU_RUN, 0);
        for wrong in [47, 49] {
            wire.resize(wrong, 0);
            io.stream = Some(wire.clone());
            let mut s = scope;
            assert!(s.read_retained(&mut io, &v, slot, tail + 1..tail + 3).is_err());
        }
    }

    // Break it catches: census 4 not right after the channel mode's last bridge write (before the acquisition words,
    // the arm), a register read once, a read of the OTP group, a write to an ADC in it, a read not valid let through.
    #[test]
    fn census_4_reads_the_adcs_right_after_the_channel_mode() {
        let mut board = Board { gate_after: 2, frames: 1, ..Default::default() };
        let (r, res, _) = go(&mut board, 1);
        res.unwrap();
        let census = r.census.as_ref().unwrap();
        let regs: Vec<u32> = crate::mho::bringup::census_regs().collect();
        for reads in census {
            assert_eq!(reads.iter().map(|c| c.reg).collect::<Vec<u32>>(), regs);
        }
        let bridge: Vec<(usize, u32)> =
            board.log.iter().enumerate().filter(|(_, x)| x.0 == 'w' && x.1 == 0x3000).map(|(i, x)| (i, x.2)).collect();
        let last_write = bridge.iter().rposition(|(_, w)| w & 1 << 23 == 0).unwrap();
        // after the last write: unit 1's clock-delay read-back (two transfers), then the census
        let reads: Vec<&(usize, u32)> = bridge[last_write + 3..].iter().collect();
        assert_eq!(reads.len(), 2 * 2 * 2 * regs.len(), "two transfers a read, two reads a register, both ADCs");
        assert!(reads.iter().all(|(_, w)| w & 1 << 23 != 0), "reads only after the channel mode");
        assert!(reads.iter().all(|(_, w)| !(0x5f..=0x65).contains(&(w >> 16 & 0x7f))));
        let order: Vec<(u32, u32)> =
            reads.iter().filter(|(_, w)| w & 1 << 26 == 0).map(|(_, w)| (w >> 25 & 1, w >> 16 & 0x7f)).collect();
        let want: Vec<(u32, u32)> = (0..2).flat_map(|u| regs.iter().flat_map(move |&r| [(u, r), (u, r)])).collect();
        assert_eq!(order, want, "ADC 0 then ADC 1, each register twice in a row");
        for (u, reads) in census.iter().enumerate() {
            assert!(reads.iter().all(|c| c.words == [1 << 16 | (u as u32) << 8 | c.reg; 2]), "the words as read");
        }
        let census_end = reads.last().unwrap().0;
        let ordering = board.log.iter().position(|x| x.0 == 'w' && x.1 == 0x1004 && x.2 & 1 << 26 != 0).unwrap();
        let first = |off: u32| board.log.iter().position(|x| x.0 == 'w' && x.1 == off).unwrap();
        assert!(census_end < ordering, "before the acquisition's first word (the ADC ordering)");
        assert!(census_end < first(0x10d0) && census_end < first(0x4010), "before the acquisition words and the arm");
        let mut board = Board { gate_after: 2, frames: 1, invalid_after: Some(0), ..Default::default() };
        let (r, res, _) = go(&mut board, 1);
        assert!(res.unwrap_err().contains("census 4: the read of ADC 0 register 0x00 came back not valid"));
        assert!(r.census.is_none() && board.reads.is_empty());
    }

    // Break it catches: a front-end write that selects an efuse read or a fuse type, or a 0x1000 shadow with bits the
    // start does not own, let through: nothing may be written then.
    #[test]
    fn unsafe_entry_state_is_refused_before_any_write() {
        for (reg, bit) in [(0x2bu8, afe_init::B_READ_CLEAR), (0x2b, 1 << 8), (0x2a, afe_init::A_READ_CLEAR)] {
            let mut board = Board { frames: 1, ..Default::default() };
            let mut afe = afe_shadows(&[1, 2, 3, 4, 5, 6]);
            afe.iter_mut().filter(|x| x.0 == reg).for_each(|x| x.1 |= bit);
            let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
            let mut fpga = Fpga::default();
            let (_, res) =
                run(&mut board, &test_cal(), &settings(), &mut shadows, &mut fpga, &afe, 1, &Overrides::default());
            assert!(res.unwrap_err().contains("efuse"), "{:#04x}", reg);
            assert!(board.log.is_empty() && board.afe.is_empty());
        }
        for s1000 in [BRACKET, 1 << 12] {
            let mut board = Board { frames: 1, ..Default::default() };
            let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
            let mut fpga = Fpga { s1000, ..Default::default() };
            let (_, res) = run(
                &mut board,
                &test_cal(),
                &settings(),
                &mut shadows,
                &mut fpga,
                &afe_shadows(&[1, 2, 3, 4, 5, 6]),
                1,
                &Overrides::default(),
            );
            assert!(res.unwrap_err().contains("0x1000 shadow"));
            assert!(board.log.is_empty());
        }
    }

    // Break it catches: a range application whose filter code [5:0] is 0 (CH4's input cut off from the ADC, the S5
    // bench) let through, by the application itself or by a write after it.
    #[test]
    fn no_application_leaves_the_input_without_a_filter_path() {
        let mut s = shadows();
        let ops = afe_input(&mut s, &test_cal(), 0x7654).unwrap();
        for op in &ops {
            if let AfeOp::Write(0x2e, v) = op {
                assert_ne!(v & afe_init::FILTER_PATH, 0, "{:#06x}", v);
                assert_eq!(v & afe_init::FILTER_MASK, 0x06cb, "selector 14 at 1 MOhm: 3, 3, 11");
            }
        }
        assert!(check_before(&Fpga::default(), &ops).is_ok());
        let mut cut = ops.clone();
        cut.push(AfeOp::Write(0x2e, s[0x2e] & !afe_init::FILTER_PATH));
        assert!(check_before(&Fpga::default(), &cut).unwrap_err().contains("no filter path"));
    }

    // Break it catches: an override line with a bad register, chip, mask or gear code taken; a part mask on another
    // chip; a value bit outside its mask kept; a line's words in the message.
    #[test]
    fn override_files_are_checked_line_by_line() {
        let o =
            parse_overrides("# A/B\npre 2e 003f 000b\npost 0x29 0x00c0 0x00ff\npre 2e ffff 1ff9 2\ngear 4\n").unwrap();
        assert_eq!(o.pre, [(CHANNEL, 0x2e, 0x003f, 0x000b), (2, 0x2e, 0xffff, 0x1ff9)]);
        assert_eq!((o.post.clone(), o.gear, o.writes()), (vec![(CHANNEL, 0x29, 0x00c0, 0x00c0)], Some(4), 3));
        for (bad, why) in [
            ("pre 08 ffff 0", "only registers"),
            ("pre 2e 003f 0 4", "CHIP is 0 to 3"),
            ("pre 2e 003f 0 1", "whole word"),
            ("pre 2e zz 0", "hexadecimal"),
            ("gear 3", "not a gear code"),
            ("pre 2b 1000 1000", "efuse read's fields"),
            ("post 2b 0300 0000", "efuse read's fields"),
            ("pre 2b 0070 0010", "efuse read's fields"),
            ("pre 2a 0007 0001", "efuse read's fields"),
            ("post 2a 0200 0000", "efuse read's fields"),
            ("pre 2a ffff 3c40 1", "efuse read's fields"),
            ("pre 2b ffff 4c00 0", "efuse read's fields"),
            ("set 2e 0 0", "not `pre|post"),
        ] {
            let e = parse_overrides(&format!("\n{}", bad)).unwrap_err();
            assert!(e.starts_with("override line 2: ") && e.contains(why), "{}: {}", bad, e);
            assert!(!e.contains(bad), "{}", e);
        }
        assert_eq!(parse_overrides("").unwrap(), Overrides::default());
        assert_eq!(
            parse_overrides("pre 2a 3000 1000\npost 2b 4c00 4c00").unwrap().writes(),
            2,
            "range fields of 0x2a/0x2b"
        );
    }

    // Break it catches: overrides not where the file puts them (pre before the application, post in a bracket after
    // it, another chip's whole word), the range's read-modify-writes losing a pre value, a pre word composed from
    // another shadow than the wire's (a pre 0x2e undoing the triplet), an override with no filter path let through, a
    // run without overrides that differs.
    #[test]
    fn overrides_go_where_the_file_puts_them_and_pass_the_checks() {
        let none = afe_input(&mut shadows(), &test_cal(), 0x7654).unwrap();
        assert_eq!(afe_input_with(&mut shadows(), &test_cal(), 0x7654, &Overrides::default()).unwrap(), none);
        let o = parse_overrides("pre 26 f800 3000\npre 20 ffff 0008 0\npre 2e 0100 0000\npost 2e 003f 0001\ngear 2")
            .unwrap();
        let mut s = shadows();
        let ops = afe_input_with(&mut s, &test_cal(), 0x7654, &o).unwrap();
        assert_eq!(ops[0], AfeOp::Write(0x26, (shadows()[0x26] & !0xf800) | 0x3000));
        assert_eq!(ops[1], AfeOp::WriteChip(0, 0x20, 0x0008));
        assert_eq!(ops[2], AfeOp::Write(0x2e, shadows()[0x2e] & !0x0100));
        assert_eq!(ops[3], AfeOp::Write(0x2e, (shadows()[0x2e] & !0x0100 & !0x06ff) | 0x06cb), "the triplet after");
        assert_eq!(ops[4], AfeOp::Bracket(true));
        // every 0x2e word of the application holds the triplet and keeps the pre value
        for op in &ops[3..ops.len() - 3] {
            if let AfeOp::Write(0x2e, v) = op {
                assert_eq!((v & 0x06ff, v & 0x0100), (0x06cb, 0), "{:#06x}", v);
            }
        }
        assert!(ops.contains(&AfeOp::Gear(2)) && !ops.contains(&AfeOp::Gear(0)));
        let n = ops.len();
        assert_eq!(ops[n - 3..], [AfeOp::Bracket(true), AfeOp::Write(0x2e, s[0x2e]), AfeOp::Bracket(false)]);
        assert_eq!(s[0x2e] & 0x3f, 1);
        assert!(check_before(&Fpga::default(), &ops).is_ok());
        for (text, why) in [("post 2e 003f 0000", "no filter path"), ("pre 2e ffff 0 1", "no filter path")] {
            let o = parse_overrides(text).unwrap();
            let ops = afe_input_with(&mut shadows(), &test_cal(), 0, &o).unwrap();
            assert!(check_before(&Fpga::default(), &ops).unwrap_err().contains(why), "{}", text);
        }
    }

    // Break it catches: a gate of another capture taken (a base or current index outside the armed range).
    #[test]
    fn a_gate_outside_the_armed_range_is_refused() {
        let mut board = Board { frames: 20, overrun: true, ..Default::default() };
        let (_, res, _) = go(&mut board, 1);
        assert!(res.unwrap_err().contains("outside the armed range"));
        assert!(board.reads.is_empty());
    }

    // Break it catches: a capture without a trigger taken as a frame (the stream read anyway), a read of another size
    // accepted, the offset beyond the limit sent.
    #[test]
    fn no_trigger_or_a_short_read_stops_the_step() {
        let mut board = Board { never: true, ..Default::default() };
        let (r, res, _) = go(&mut board, 10);
        let e = res.unwrap_err();
        assert!(e.contains("no frame readable within 2 s"), "{}", e);
        assert!(board.reads.is_empty(), "nothing read from the stream");
        assert!(r.captures.is_empty());
        assert_eq!(board.log.last().map(|x| (x.0, x.1)), Some(('r', 0x4014)), "nothing written after the last poll");
        let mut board = Board { short: 2, frames: 1, ..Default::default() };
        let (_, res, _) = go(&mut board, 10);
        assert!(res.unwrap_err().contains("returned 20014 bytes, not the 20016 of 1 frame"));
        let mut board = Board { frames: 1, ..Default::default() };
        let mut shadows = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga::default();
        let s = Settings { offset_nv: 1_100_000_000, ..settings() };
        let (_, res) = run(&mut board, &test_cal(), &s, &mut shadows, &mut fpga, &[], 1, &Overrides::default());
        assert!(res.unwrap_err().contains("beyond ±1000 mV"));
        assert!(board.log.is_empty());
    }
}
