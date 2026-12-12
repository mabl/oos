// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! CH4's vertical setting on the 1 MOhm path, as the stock system sets it (protocols/mho-acquisition.md,
//! section 1.4): the grid of scales, the stock offset limits, the record of a setting in the unit's calibration files
//! with its checks (`Book`, `Cal`), and the front end's range application of a record, its coupling bit and the lane
//! filter flags of the bandwidth. `first_frame` composes the first target and every later change of CH4's vertical
//! setting from them (and re-exports them). Read from the unit's files only; nothing here touches the board.

use super::adc_start::{self as start, PairMode, QuadMode, SingleMode};
use super::first_frame::{spu, AfeOp, AnalogChannel, Gear, OffsetDac, CHANNEL, SCALE_NV};
use super::{afe_init, calfiles};
use crate::dho::afe::Rec;

/// The scales of the 1 MOhm path at the input with probe 1 (the MHO900 Programming Guide's `:CHANnel:SCALe` range, the
/// stock clamp), nV/div.
pub const SCALE_MIN_NV: i64 = 1_000_000;
pub const SCALE_MAX_NV: i64 = 10_000_000_000;
/// The stock offset limits of the 1 MOhm path by input-gain selector 0 to 3, nV; with the selectors of the stock
/// records (input gain 1 from 66 mV/div, 2 from 275 mV/div, 3 from 2.8 V/div) they are the MHO900 data sheet's and
/// Programming Guide's offset ranges: ±1 V up to 65 mV/div, ±10 V up to 274 mV/div, ±20 V up to 2.79 V/div, ±100 V
/// above.
pub const OFFSET_LIMITS_NV: [i64; 4] = [1_000_000_000, 10_000_000_000, 20_000_000_000, 100_000_000_000];
/// The offset limit of input-gain selector 3 above 50 mV/div up to 200 mV/div in the stock rule (no stock record
/// selects input gain 3 there).
pub const OFFSET_LIMIT_IG3_LOW_NV: i64 = 20_000_000_000;
/// CH4's coupling at 1 MOhm: DC and AC switch the front end's register 7 bit 15 (1 and 0, as the stock system
/// writes it); GND leaves the front end and sets the waveform gain to 0 (`wpu_of`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coupling {
    Dc,
    Ac,
    Gnd,
}

/// CH4's bandwidth: the model's full bandwidth at 1 MOhm, or the 20 MHz limit (stock bandwidth selector 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Full,
    Limit20,
}

/// CH4's vertical setting at 1 MOhm: the scale at the input (a key of the grid, `on_grid`), the coupling, the bandwidth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vertical {
    pub scale_nv: i64,
    pub coupling: Coupling,
    pub band: Band,
}

/// The first target's vertical setting: 50 mV/div, DC, full bandwidth.
pub const FIRST: Vertical = Vertical { scale_nv: SCALE_NV, coupling: Coupling::Dc, band: Band::Full };

/// Whether `scale_nv` is a key of the 1 MOhm grid: the stock vertical calibration's grid of 1-2-5 decades with their
/// fine steps (`board::scale_ladder`), 1 mV/div to 10 V/div.
pub fn on_grid(scale_nv: i64) -> bool {
    super::board::scale_ladder().binary_search(&scale_nv).is_ok()
}

/// The key of the grid that a scale in V/div (a screen's binary32 value) stands for: the key within a millionth of it
/// (a binary32's rounding of the key), None when no key is.
pub fn grid_key(v: f64) -> Option<i64> {
    let nv = v * 1e9;
    super::board::scale_ladder().into_iter().find(|&k| (k as f64 - nv).abs() <= k as f64 * 1e-6)
}

/// The stock offset limit at `scale_nv` with input-gain selector `input` (1 MOhm), nV: `OFFSET_LIMITS_NV` by the
/// selector, `OFFSET_LIMIT_IG3_LOW_NV` for selector 3 above 50 mV/div up to 200 mV/div. The stock rule's 0.5 V below
/// 0.5 mV/div lies below the grid.
pub fn offset_limit_nv(scale_nv: i64, input: usize) -> i64 {
    if input >= 3 && (50_000_001..=200_000_000).contains(&scale_nv) {
        OFFSET_LIMIT_IG3_LOW_NV
    } else {
        OFFSET_LIMITS_NV[input.min(3)]
    }
}

/// The offset limit OOS holds a setting to, nV: the stock limit of the record's input gain (`offset_limit_nv`) within
/// the data sheet's range of the scale (`nominal_offset_limit_nv`). With records whose input gain switches where the
/// stock records' does the two are the same; a record that would widen the range (an input gain above the stock
/// records' at its scale) keeps the data sheet's.
pub fn setting_limit_nv(scale_nv: i64, input: usize) -> i64 {
    offset_limit_nv(scale_nv, input).min(nominal_offset_limit_nv(scale_nv))
}

/// The offset range of the data sheet at `scale_nv` (1 MOhm), nV: what `offset_limit_nv` gives with the stock records'
/// input gains, for a check before the unit's records are read (`Book::cal` gives the record's own limit).
pub fn nominal_offset_limit_nv(scale_nv: i64) -> i64 {
    match scale_nv {
        ..=65_000_000 => OFFSET_LIMITS_NV[0],
        65_000_001..=274_000_000 => OFFSET_LIMITS_NV[1],
        274_000_001..=2_790_000_000 => OFFSET_LIMITS_NV[2],
        _ => OFFSET_LIMITS_NV[3],
    }
}

/// The checked calibration inputs of a vertical setting (`Book::cal`).
#[derive(Clone, Debug, PartialEq)]
pub struct Cal {
    pub(super) selection: calfiles::Selection,
    pub record: Rec,
    /// The offset DAC's volts per count for CH4 at the record's input-gain selector (`cal_lsb.hex`).
    pub lsb: f64,
    /// The zero corrections of the record's pairing of input gain and VGA (`cal_afe_zero.hex`, `Zero::at`: seven words
    /// for input 0 with VGA 0 or 1, six for inputs 1 to 3 with VGA 2, the rest 0) and the bandwidth corrections of its
    /// input gain (`cal_afe_bandwidth.hex`, `bandwidth_at`: two words for input 0, five for inputs 1 to 3, the rest 0).
    pub zero: [u32; 7],
    pub bandwidth: [u32; 5],
    pub(super) adc: ChannelAdc,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ChannelAdc {
    Single(SingleMode),
    Pair(PairMode),
    Quad(QuadMode),
}

impl Cal {
    pub fn selection(&self) -> &calfiles::Selection {
        &self.selection
    }

    pub fn pair_adc(&self) -> Result<&PairMode, &'static str> {
        match &self.adc {
            ChannelAdc::Pair(mode) => Ok(mode),
            _ => Err("the calibration is not for the CH1+CH4 ADC mode"),
        }
    }

    pub(super) fn single_adc(&self, channel: AnalogChannel) -> Result<&SingleMode, &'static str> {
        match &self.adc {
            ChannelAdc::Single(mode) if mode.channel() == channel => Ok(mode),
            _ => Err("the calibration is not for the selected single-channel ADC mode"),
        }
    }

    /// Validate the raw record for this coupling, including when a cached GND record is reused for DC or AC.
    pub fn check_gain(&self, coupling: Coupling) -> Result<(), &'static str> {
        check_wave_gain(self.record.gain, coupling)
    }

    /// The record's input-gain selector (0 to 3: `Book::cal` checks it).
    pub fn input(&self) -> usize {
        self.record.g[0] as usize
    }

    /// The offset limit of the setting (`setting_limit_nv` of the record's key and input gain).
    pub fn offset_limit_nv(&self) -> i64 {
        setting_limit_nv(self.selection.key_nv, self.input())
    }
}

/// One physical input's front-end shadows. The input is fixed for the life of this copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AfeShadow {
    pub(super) channel: AnalogChannel,
    pub(super) words: [u16; 0x40],
}

impl AfeShadow {
    pub fn new(channel: AnalogChannel, words: [u16; 0x40]) -> Self {
        Self { channel, words }
    }

    pub fn from_registers(channel: AnalogChannel, registers: &[(u8, u16)]) -> Self {
        let mut words = [0; 0x40];
        for &(reg, value) in registers {
            if let Some(word) = words.get_mut(reg as usize) {
                *word = value;
            }
        }
        Self::new(channel, words)
    }

    pub fn words(&self) -> &[u16; 0x40] {
        &self.words
    }
}

/// The waveform gain stage of a ready acquisition: the ADC gain code (1 below 2, else 2 with half the raw gain),
/// unquantized effective gain for the comparator, and the packed gain and origin for the waveform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wpu {
    pub code: u8,
    pub effective: f64,
    pub gain_word: u32,
    pub offset_word: u32,
}

const WAVE_GAIN_CAP: f32 = 508.0;
const WAVE_GAIN_Q: f32 = 1024.0;

fn check_wave_gain(raw: f64, coupling: Coupling) -> Result<(), &'static str> {
    let (_, effective) = wave_gain(raw);
    let bin32 = effective as f32;
    if !raw.is_finite() || raw <= 0.0 || !bin32.is_finite() {
        return Err("the record's gain is not usable (must be finite and positive)");
    }
    // Zero disables the signal in GND. Above the cap the waveform and comparator would use different gains.
    if coupling != Coupling::Gnd && (bin32 * WAVE_GAIN_Q < 1.0 || bin32 > WAVE_GAIN_CAP) {
        return Err("the record's gain cannot be encoded for DC or AC");
    }
    Ok(())
}

fn wave_gain(raw: f64) -> (u8, f64) {
    if raw < 2.0 {
        (1, raw)
    } else {
        (2, raw / 2.0)
    }
}

pub fn wpu(raw: f64) -> Wpu {
    let (code, effective) = wave_gain(raw);
    let g = (effective as f32).min(WAVE_GAIN_CAP);
    let gain_word = (g * WAVE_GAIN_Q) as i32 as u32;
    // Keep stock's binary32 origin, not one derived from the truncated gain word; the analog effect is unqualified.
    let product = g * 32768.0;
    let offset_word = (32768.0 - product) as i32 as u32;
    Wpu { code, effective, gain_word, offset_word }
}

/// GND keeps the ADC gain code and comparator gain, with waveform gain 0 and the stock binary32 ground word.
/// The CPU ground truncates before adding midscale, so the two can differ by one code. What the FPGA returns when
/// this word lies outside 0..=65535 (about 4.4 divisions of offset) is not established.
pub fn wpu_of(raw: f64, coupling: Coupling, offset_nv: i64, scale_nv: i64) -> Wpu {
    let w = wpu(raw);
    if coupling != Coupling::Gnd {
        return w;
    }
    let ground = (offset_nv as f32 / scale_nv as f32) * 7500.0f32 + 32768.0f32;
    Wpu { gain_word: 0, offset_word: ground as i32 as u32, ..w }
}

/// The groups of zero corrections in a channel's block of `cal_afe_zero.hex` (35 words, 0x8c bytes) that the stock
/// system writes on the 1 MOhm path, by the record's pairing of input gain and VGA: input 0 with VGA 0 at 0x3c, input 0
/// with VGA 1 at 0x58 (seven words each), inputs 1 to 3 with VGA 2 at 0x74 (six words). It writes nothing for any other
/// pairing, which `Book::cal` refuses.
pub mod zero {
    pub const BLOCK: usize = 0x8c;
    pub const IN0_VGA0: usize = 0x3c;
    pub const IN0_VGA1: usize = 0x58;
    pub const IN1_3_VGA2: usize = 0x74;
    /// The group's offset in the block and its words, None for a pairing without one.
    pub fn at(input: i32, vga: i32) -> Option<(usize, usize)> {
        match (input, vga) {
            (0, 0) => Some((IN0_VGA0, 7)),
            (0, 1) => Some((IN0_VGA1, 7)),
            (1..=3, 2) => Some((IN1_3_VGA2, 6)),
            _ => None,
        }
    }
}

/// Where the bandwidth corrections of an input gain are in a channel's block of `cal_afe_bandwidth.hex` (20 words,
/// 0x50 bytes), and how many the stock system writes: input 0 its two words at 0x48 (the coarse and fine trims of
/// registers 0x24 and 0x25), inputs 1 to 3 five words of their row of six at `(input - 1) * 0x18`, from its second
/// word (the row's first, a DC trim, is stored and never written by the stock system).
pub const BANDWIDTH_BLOCK: usize = 0x50;
pub fn bandwidth_at(input: usize) -> (usize, usize) {
    match input {
        0 => (0x48, 2),
        _ => ((input - 1) * 0x18 + 4, 5),
    }
}

/// Register 0x21's bits 6:0 for inputs 1 to 3, as the stock system writes them: for every channel and input gain 1 to 3
/// it writes this code and never the file's word (the file's fourth word of the row is not written).
pub const MHF_LOW_TRIM: u16 = 0x73;

/// CH4's calibration on the 1 MOhm path, read once from the unit's checked payloads (`book`): the records of the full
/// bandwidth's bank and of the 20 MHz bank, the offset DAC's coefficient of each input gain, CH4's blocks of zero and
/// bandwidth corrections, the ADC's mode-3 fields. `Book::cal` selects and checks the inputs of one setting.
#[derive(Clone, Debug, PartialEq)]
pub struct Book {
    /// the model's full-bandwidth selector (`calfiles::model_selector`)
    pub model: u32,
    channel: usize,
    records: [Vec<Rec>; 2],
    lsb: [Option<f64>; 4],
    zero: Vec<u32>,
    bandwidth: Vec<u32>,
    adc: ChannelAdc,
}

/// The bank of CH4's records a bandwidth selects at `scale_nv` and the selector (2 for the 20 MHz limit, else the
/// model's effective selector at 1 MOhm, `calfiles::effective_selector`).
fn band_selector(model: u32, band: Band, scale_nv: i64) -> u32 {
    match band {
        Band::Limit20 => 2,
        Band::Full => calfiles::effective_selector(model, false, scale_nv),
    }
}

/// CH4's calibration from the payloads (`calfiles::check`) of `cal_vertical`, `cal_lsb`, `cal_afe_zero`,
/// `cal_afe_bandwidth` and `cal_adc`, for a model of full-bandwidth selector `model`. Refused, naming the reason and no
/// value: a payload too short for CH4's records or blocks, a mode-3 field out of its range.
pub fn book(
    vertical: &[u8],
    lsb: &[u8],
    zero: &[u8],
    bandwidth: &[u8],
    adc: &[u8],
    model: u32,
) -> Result<Book, String> {
    channel_book(vertical, lsb, zero, bandwidth, adc, model, CHANNEL)
}

/// The calibration of one physical input (zero-based CH1–CH4), including its single-channel ADC mode fields.
pub fn channel_book(
    vertical: &[u8],
    lsb: &[u8],
    zero: &[u8],
    bandwidth: &[u8],
    adc: &[u8],
    model: u32,
    channel: usize,
) -> Result<Book, String> {
    if channel >= 4 {
        return Err("not an analog channel index".into());
    }
    let mode = start::mode_fields(adc, AnalogChannel::from_index(channel)?)?;
    vertical_book(vertical, lsb, zero, bandwidth, model, channel, ChannelAdc::Single(mode))
}

/// Both vertical calibration books from the same checked payloads. Validate only the ADC
/// fields mode 6 uses, not the independent single-channel clock and delay banks.
pub fn pair_books(
    vertical: &[u8],
    lsb: &[u8],
    zero: &[u8],
    bandwidth: &[u8],
    adc: &[u8],
    model: u32,
) -> Result<[Book; 2], String> {
    let mode = ChannelAdc::Pair(start::pair_fields(adc, super::first_frame::PairInputs::Ch1Ch4)?);
    let a = vertical_book(vertical, lsb, zero, bandwidth, model, 0, mode.clone())?;
    let b = vertical_book(vertical, lsb, zero, bandwidth, model, CHANNEL, mode)?;
    Ok([a, b])
}

/// Each enabled input gets its own high-impedance vertical, zero and bandwidth
/// records, with a checked extent; all share the matching checked ADC mode.
/// A three-input selection has an empty book at the disabled wire lane.
pub fn layout_books(
    payloads: [&[u8]; 5],
    model: u32,
    shape: super::first_frame::AcquisitionShape,
) -> Result<[Option<Book>; 4], String> {
    let [v, l, z, b, a] = payloads;
    let mode = match shape.lane_mode() {
        super::horizontal::LaneMode::Single => ChannelAdc::Single(start::mode_fields(a, shape.trigger())?),

        super::horizontal::LaneMode::Pair => {
            ChannelAdc::Pair(start::pair_fields(a, shape.pair_inputs().expect("pair inputs"))?)
        }
        super::horizontal::LaneMode::Quad => ChannelAdc::Quad(start::quad_fields(a)?),
    };
    let mut books = [None, None, None, None];
    for (lane, channel) in shape.active() {
        books[lane] = Some(vertical_book(v, l, z, b, model, channel.index(), mode.clone())?);
    }
    Ok(books)
}

fn vertical_book(
    vertical: &[u8],
    lsb: &[u8],
    zero: &[u8],
    bandwidth: &[u8],
    model: u32,
    channel: usize,
    adc: ChannelAdc,
) -> Result<Book, String> {
    let bank = |band: Band| -> Result<Vec<Rec>, String> {
        let b = calfiles::bank(band_selector(model, band, SCALE_MIN_NV), false);
        (0..calfiles::SLOTS)
            .map(|slot| {
                let s = calfiles::Selection { selector: 0, bank: b, channel, slot, key_nv: 0 };
                calfiles::record(vertical, &s)
            })
            .collect::<Option<Vec<Rec>>>()
            .ok_or_else(|| format!("cal_vertical.hex: CH{}'s records are outside the payload", channel + 1))
    };
    let records = [bank(Band::Full)?, bank(Band::Limit20)?];
    let words = |b: &[u8], at: usize, n: usize, file: &str| -> Result<Vec<u32>, String> {
        (0..n)
            .map(|k| crate::try_bytes_at(b, at + 4 * k).map(u32::from_le_bytes))
            .collect::<Option<Vec<u32>>>()
            .ok_or_else(|| format!("{}: the payload is too short", file))
    };
    let zero = words(zero, channel * zero::BLOCK, zero::BLOCK / 4, "cal_afe_zero.hex")?;
    let bandwidth = words(bandwidth, channel * BANDWIDTH_BLOCK, BANDWIDTH_BLOCK / 4, "cal_afe_bandwidth.hex")?;
    let lsb = std::array::from_fn(|k| calfiles::lsb(lsb, false, channel, k));
    Ok(Book { model, channel, records, lsb, zero, bandwidth, adc })
}

impl Book {
    /// The checked inputs of the vertical setting `v`. Refused, naming the reason and the setting, never a value of the
    /// unit: a scale off the grid; a selector whose records this module does not cover (12 and 14 at full bandwidth,
    /// the MHO934's and the 500 MHz class the MHO954, MHO984 and MHO98 take at 1 MOhm; 2 for the 20 MHz limit); a
    /// record whose key is not the grid's; a selector of the record outside its field; a pairing of input gain and VGA
    /// for which the stock system writes no zero correction (`zero::at`); a gain that is not finite and positive or
    /// whose waveform gain would pack to zero or hit the cap in DC or AC; an offset-DAC coefficient that is 0 or not
    /// finite; offset-DAC inputs
    /// that fail `OffsetDac::check` (its codes at the setting's offset limits outside the DAC's range).
    pub fn cal(&self, v: &Vertical) -> Result<Cal, String> {
        let at = format!("CH{} at {} mV/div", self.channel + 1, v.scale_nv as f64 / 1e6);
        if !on_grid(v.scale_nv) {
            return Err(format!("{}: not a scale of the 1 MOhm grid (1 mV/div to 10 V/div)", at));
        }
        let selector = band_selector(self.model, v.band, v.scale_nv);
        if !matches!(selector, 2 | 12 | 14) {
            return Err(format!(
                "{}: the effective bandwidth selector is {}; the records are known for 2, 12 and 14",
                at, selector
            ));
        }
        let slot = calfiles::slot(v.scale_nv).ok_or_else(|| format!("{}: no record", at))?;
        let selection = calfiles::Selection {
            selector,
            bank: calfiles::bank(selector, false),
            channel: self.channel,
            slot,
            key_nv: crate::dho::afe::scale_ladder()[slot],
        };
        let band = (selector == 2) as usize;
        let record = self.records[band][slot];
        if record.key != selection.key_nv {
            return Err(format!(
                "cal_vertical.hex: bank {} record {} holds another key than the grid's",
                selection.bank, selection.slot
            ));
        }
        let [input, vga, att, sga, sgar, mux, muxr, _] = record.g;
        if [input, vga, att, sga, sgar, muxr].iter().any(|v| !(0..=3).contains(v)) || !(0..=7).contains(&mux) {
            return Err(format!("cal_vertical.hex: {}: a range selector of the record is outside its field", at));
        }
        let Some((zero_at, zero_n)) = zero::at(input, vga) else {
            return Err(format!(
                "cal_vertical.hex: {}: the record pairs input gain {} with VGA {}, for which the stock system \
                 writes no zero correction (not covered)",
                at, input, vga
            ));
        };
        check_wave_gain(record.gain, v.coupling).map_err(|why| format!("cal_vertical.hex: {at}: {why}"))?;
        let lsb = self.lsb[input as usize].ok_or("cal_lsb.hex: no coefficient")?;
        if !lsb.is_finite() || lsb == 0.0 {
            return Err(format!("cal_lsb.hex: {}: the offset-DAC coefficient is 0 or not finite", at));
        }
        let mut zero = [0u32; 7];
        zero[..zero_n].copy_from_slice(&self.zero[zero_at / 4..zero_at / 4 + zero_n]);
        let (bw_at, bw_n) = bandwidth_at(input as usize);
        let mut bandwidth = [0u32; 5];
        bandwidth[..bw_n].copy_from_slice(&self.bandwidth[bw_at / 4..bw_at / 4 + bw_n]);
        let c = Cal { selection, record, lsb, zero, bandwidth, adc: self.adc.clone() };
        OffsetDac::of(&c).check().map_err(|e| format!("cal_vertical.hex and cal_lsb.hex: {}: {}", at, e))?;
        Ok(c)
    }

    /// The offset limit of every scale of the grid with the bandwidth `band` (`Cal::offset_limit_nv`), None where the
    /// scale's inputs are refused (`cal`), for a screen that keeps its offset within them.
    pub fn offset_limits(&self, band: Band) -> Vec<(i64, Option<i64>)> {
        super::board::scale_ladder()
            .into_iter()
            .map(|s| {
                let v = Vertical { scale_nv: s, coupling: Coupling::Dc, band };
                (s, self.cal(&v).ok().map(|c| c.offset_limit_nv()))
            })
            .collect()
    }
}

/// The checked inputs of the vertical setting `v` from the payloads (`book`, then `Book::cal`).
pub fn cal(
    vertical: &[u8],
    lsb: &[u8],
    zero: &[u8],
    bandwidth: &[u8],
    adc: &[u8],
    model: u32,
    v: &Vertical,
) -> Result<Cal, String> {
    book(vertical, lsb, zero, bandwidth, adc, model)?.cal(v)
}

/// The front end's path: the high-impedance (1 MOhm) path, whose filter triplet the setting's selector gives
/// (`afe_init::filter_triplet`: (3, 3, 11) for selector 14, (3, 2, 9) for 12, (0, 0, 5) for the 20 MHz limit's 2, in
/// 0x2e bits 7:6, 10:9 and 5:0).
pub const HIGH_IMPEDANCE: bool = true;
/// The gear codes of the high-impedance path by index (the input-gain selector plus 1): input
/// gain 0, 1, 2, 3 give 0, 4, 0, 1.
pub const GEAR_HIZ: [Gear; 5] = [Gear::B, Gear::Released, Gear::C, Gear::Released, Gear::A];
/// The coupling bit of register 7 (1 DC, 0 AC), as the stock system writes it.
pub const DC_COUPLING: u16 = 1 << 15;

/// The register-7 input mode (`S[7] & 0x6000`) the high-impedance range steps write: input 0, VGA 0 and 1, SGA 0 and 1
/// give 0x4000; inputs 1 to 3, VGA 2, SGA 2 and 3 give 0.
fn hiz_mode(low: bool) -> u16 {
    if low {
        0x4000
    } else {
        0
    }
}

/// The start's application (`afe_range` with the filter triplet first).
pub fn afe_input(s: &mut [u16; 0x40], cal: &Cal, dac: u16) -> Result<Vec<AfeOp>, String> {
    afe_range(s, cal, dac, true)
}

/// The operations of a range application from CH4's shadows `s` (indexed by register, from the front ends' set-up:
/// `afe_init::shadows_after`, or as an earlier application left them), updated as it goes: with `triplet` first the
/// setting's filter triplet (the start, and a change of the bandwidth, which the stock system writes before the
/// range); the bracket; the range of the record as the stock system writes it (low impedance released, high
/// impedance selected for the mode register 7 holds; the input gain: register 7's mode, for inputs 1 to 3 register
/// 0x20's input fields, register 0x23's input code; VGA, ATT, SGA, SGAR, MUX, MUXR, buffer); the gear code of the input
/// gain; the zero corrections of the record's pairing and the bandwidth corrections of its input gain; the bracket
/// closed; then the offset DAC in a bracket of its own. Err when register 7's shadow has bit 13 set (the branch that
/// reads register 0), or the record's selectors are outside what `Book::cal` admits (the caller checks bit 8 of
/// 0x1000).
pub fn afe_range(s: &mut [u16; 0x40], cal: &Cal, dac: u16, triplet: bool) -> Result<Vec<AfeOp>, String> {
    if s[7] & 1 << 13 != 0 {
        return Err("CH4's register 7 shadow has bit 13 set: the range would read register 0 (not covered)".into());
    }
    let [input, vga, att, sga, sgar, mux, muxr, _] = cal.record.g;
    if zero::at(input, vga).is_none() || [att, sga, sgar, muxr].iter().any(|v| !(0..=3).contains(v)) {
        return Err("the record's selectors are outside the range application's".into());
    }
    let [input, vga, att, sga, sgar, mux, muxr] = [input, vga, att, sga, sgar, mux, muxr].map(|v| v as u16);
    let mut ops = Vec::new();
    fn upd(ops: &mut Vec<AfeOp>, s: &mut [u16; 0x40], reg: u8, clear: u16, set: u16) {
        s[reg as usize] = (s[reg as usize] & !clear) | set;
        ops.push(AfeOp::Write(reg, s[reg as usize]));
    }
    if triplet {
        let tr = afe_init::filter_triplet(cal.selection.selector, HIGH_IMPEDANCE)
            .ok_or("no filter triplet for the selector")?;
        upd(&mut ops, s, afe_init::FILTER_REG, afe_init::FILTER_MASK, tr.bits());
    }
    ops.push(AfeOp::Bracket(true));
    // low impedance released: 0x2f bit 0 clear, 0x2c bits 15:14 and 11:10 set, 0x2d bits 15:14 set
    upd(&mut ops, s, 0x2f, 0x0001, 0);
    upd(&mut ops, s, 0x2c, 0, 0xcc00);
    upd(&mut ops, s, 0x2d, 0, 0xc000);
    // high impedance selected for the input mode register 7 holds (0: field codes 2; 0x4000: 5, 0, 0)
    let m = s[7] & 0x4000;
    let (f23, f29, f2a) = if m == 0 { (2, 2, 2) } else { (5, 0, 0) };
    upd(&mut ops, s, 0x23, 0x3800, f23 << 11);
    upd(&mut ops, s, 0x29, 0x0300, f29 << 8);
    upd(&mut ops, s, 0x2a, 0xf000, f2a << 12);
    // the input gain: register 7's mode; input 0: 0x23 bits 13:11 = 5; inputs 1 to 3: 0x20 bits 2:0 = 0, 4, 6 (input 1
    // also bits 15:13 = 5, inputs 2 and 3 keep them), then 0x23 bits 13:11 = 2
    upd(&mut ops, s, 0x07, 0x6000, hiz_mode(input == 0));
    match input {
        0 => upd(&mut ops, s, 0x23, 0x3800, 5 << 11),
        _ => {
            match input {
                1 => upd(&mut ops, s, 0x20, 0xe007, 5 << 13),
                2 => upd(&mut ops, s, 0x20, 0x0007, 4),
                _ => upd(&mut ops, s, 0x20, 0x0007, 6),
            }
            upd(&mut ops, s, 0x23, 0x3800, 2 << 11);
        }
    }
    // VGA: register 7's mode (no write for VGA 3), then 0x29 bits 9:8
    if vga < 3 {
        upd(&mut ops, s, 0x07, 0x6000, hiz_mode(vga < 2));
    }
    upd(&mut ops, s, 0x29, 0x0300, (vga & 3) << 8);
    // ATT: 0x29 bits 7:6
    upd(&mut ops, s, 0x29, 0x00c0, (att & 3) << 6);
    // SGA: register 7's mode, then 0x2a bits 13:12; SGAR: 0x2a bits 15:14
    upd(&mut ops, s, 0x07, 0x6000, hiz_mode(sga < 2));
    upd(&mut ops, s, 0x2a, 0x3000, (sga & 3) << 12);
    upd(&mut ops, s, 0x2a, 0xc000, (sgar & 3) << 14);
    // MUX, MUXR: 0x2e bits 13:11, 15:14
    upd(&mut ops, s, 0x2e, 0x3800, (mux & 7) << 11);
    upd(&mut ops, s, 0x2e, 0xc000, (muxr & 3) << 14);
    // buffer on: 0x2b bits 14, 11, 10
    upd(&mut ops, s, 0x2b, 0, 0x4c00);
    ops.push(AfeOp::Gear(GEAR_HIZ[input as usize + 1].code()));
    // the zero corrections: the first-stage code (sign bit 10, magnitude bits 9:0) in 0x23 (input 0) or 0x26 (inputs
    // 1 to 3); the VGA code (VGA 0: 0x35 bits 8:0; VGA 1: its bits 8:3 in 0x29 bits 15:10, bits 2:0 in 0x35 bits 11:9;
    // none for VGA 2); the SGA pair in 0x27 bits 14:8 and 6:0; the MUX pair in 0x06 bits 6:0 and 14:8
    let z = cal.zero.map(|w| w as u16);
    let rest = match (input, vga) {
        (0, 0) => {
            upd(&mut ops, s, 0x23, 0x07ff, (z[0] & 1) << 10 | (z[1] & 0x3ff));
            upd(&mut ops, s, 0x35, 0x01ff, z[2] & 0x1ff);
            &z[3..7]
        }
        (0, _) => {
            upd(&mut ops, s, 0x23, 0x07ff, (z[0] & 1) << 10 | (z[1] & 0x3ff));
            upd(&mut ops, s, 0x29, 0xfc00, ((z[2] >> 3) & 63) << 10);
            upd(&mut ops, s, 0x35, 0x0e00, (z[2] & 7) << 9);
            &z[3..7]
        }
        _ => {
            upd(&mut ops, s, 0x26, 0x07ff, (z[0] & 1) << 10 | (z[1] & 0x3ff));
            &z[2..6]
        }
    };
    upd(&mut ops, s, 0x27, 0x7f7f, (rest[0] & 0x7f) << 8 | (rest[1] & 0x7f));
    upd(&mut ops, s, 0x06, 0x7f7f, (rest[2] & 0x7f) | (rest[3] & 0x7f) << 8);
    // the bandwidth corrections: input 0 the coarse and fine trims of 0x24 and 0x25 (bits 9:0); inputs 1 to 3 the LF
    // trim (0x22 bits 15:8), the MCC trim (0x20 bits 6:4), the MHF high trim (0x21 bits 11:7), the MHF low trim (0x21
    // bits 6:0, `MHF_LOW_TRIM`), the PK trim (0x21 bits 15:12)
    let b = cal.bandwidth.map(|w| w as u16);
    if input == 0 {
        upd(&mut ops, s, 0x24, 0x03ff, b[0] & 0x3ff);
        upd(&mut ops, s, 0x25, 0x03ff, b[1] & 0x3ff);
    } else {
        upd(&mut ops, s, 0x22, 0xff00, (b[0] & 0xff) << 8);
        upd(&mut ops, s, 0x20, 0x0070, (b[1] & 7) << 4);
        upd(&mut ops, s, 0x21, 0x0f80, (b[2] & 0x1f) << 7);
        upd(&mut ops, s, 0x21, 0x007f, MHF_LOW_TRIM);
        upd(&mut ops, s, 0x21, 0xf000, (b[4] & 0xf) << 12);
    }
    ops.push(AfeOp::Bracket(false));
    ops.push(AfeOp::Bracket(true));
    upd(&mut ops, s, 0x28, 0xffff, dac);
    ops.push(AfeOp::Bracket(false));
    Ok(ops)
}

/// 0x1004's lane filter flags for CH4 alone with the bandwidth `band` (`spu::FILTER_FLAGS`).
pub fn filter_flags(band: Band) -> u32 {
    match band {
        Band::Limit20 => spu::FILTER_FLAGS,
        Band::Full => 0,
    }
}

/// The coupling write of register 7 (`DC_COUPLING` set for DC, cleared for AC) from CH4's shadows `s`, None for GND
/// (the stock system writes nothing to the front end for it).
pub fn coupling_op(s: &mut [u16; 0x40], c: Coupling) -> Option<AfeOp> {
    let bit = match c {
        Coupling::Dc => DC_COUPLING,
        Coupling::Ac => 0,
        Coupling::Gnd => return None,
    };
    s[7] = (s[7] & !DC_COUPLING) | bit;
    Some(AfeOp::Write(7, s[7]))
}
