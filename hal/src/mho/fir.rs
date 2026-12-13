// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host reference for the MHO900 readout FIR. See `docs/protocols/mho-acquisition.md`.

pub mod construction;
pub mod design;
mod generated;
pub mod plan;
pub mod readout;
pub mod selection;
pub mod support;

pub const TAPS: usize = 64;
const TAP_ORIGIN: usize = TAPS / 2;
pub const UNITY: i64 = 1 << 22;
const ACC_LIMIT: i64 = 1 << 38;
const ROUND_BIAS: i64 = UNITY / 2;
const ORIGIN: i64 = 32_768;
const GAIN_ONE: i64 = 1024;
const MIN_INPUT: i64 = -32_768;
const MAX_INPUT: i64 = 32_752;

/// Signed ADC code in the high 12 bits of a signed 16-bit word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdcSample(i16);

impl AdcSample {
    pub fn from_code(code: i16) -> Option<Self> {
        (-2048..2048).contains(&code).then(|| Self(code * 16))
    }

    pub fn from_word(word: i16) -> Option<Self> {
        (word & 15 == 0).then_some(Self(word))
    }
}

/// One signed coefficient in units of 2^-22.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tap23(i32);

impl Tap23 {
    pub fn new(value: i32) -> Option<Self> {
        (-UNITY..UNITY).contains(&i64::from(value)).then_some(Self(value))
    }

    pub fn signed(self) -> i32 {
        self.0
    }

    pub fn bits(self) -> u32 {
        self.0 as u32 & ((1 << 23) - 1)
    }

    /// Bank in bits 31:30, bit 29 clear, index in 28:23, signed tap in 22:0.
    pub fn pack(self, bank: usize, index: usize) -> Option<u32> {
        (bank < 4 && index < TAPS).then(|| (bank as u32) << 30 | (index as u32) << 23 | self.bits())
    }
}

/// One complete input window, in time order. The output registers at `input[31]`;
/// tap zero multiplies `input[63]`, 32 samples later. Do not pad missing record context.
/// The returned code is before waveform gain and any output clip.
pub fn convolve(taps: &[Tap23; TAPS], input: &[AdcSample; TAPS]) -> i32 {
    let sum = taps.iter().zip(input.iter().rev()).map(|(c, x)| i64::from(c.0) * i64::from(x.0)).sum();
    quantize(sum)
}

fn quantize(sum: i64) -> i32 {
    let low_signed = (sum + ACC_LIMIT).rem_euclid(2 * ACC_LIMIT) - ACC_LIMIT;
    (2 * (low_signed + ROUND_BIAS).div_euclid(2 * UNITY)) as i32
}

/// Worst-case accumulator occupancy, including the rounding reserve, for any ADC input window.
pub fn wrap_bound(taps: &[Tap23; TAPS]) -> i64 {
    let (mut positive, mut negative) = (0, 0);
    for tap in taps {
        let word = i64::from(tap.0);
        positive += word.max(0);
        negative += (-word).max(0);
    }
    ((-MIN_INPUT) * positive + MAX_INPUT * negative).max(MAX_INPUT * positive + (-MIN_INPUT) * negative) + ROUND_BIAS
}

pub fn has_wrap_margin(taps: &[Tap23; TAPS]) -> bool {
    100 * wrap_bound(taps) <= 99 * ACC_LIMIT
}

/// The acquisition bank's fine waveform conversion, separate from ADC gain and comparator scale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaveformGain {
    pub gain_q10: u32,
    pub offset: i32,
}

impl WaveformGain {
    pub fn origin(self) -> i64 {
        ORIGIN / GAIN_ONE * i64::from(self.gain_q10) + i64::from(self.offset)
    }

    /// The observed stopped-read conversion. A separate FIR clamp before gain
    /// has not been ruled out at the ends of the output range.
    pub fn word(self, code: i32) -> u16 {
        let affine = self.origin() + (i64::from(code) * i64::from(self.gain_q10)).div_euclid(GAIN_ONE);
        affine.clamp(0, i64::from(u16::MAX)) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap(value: i32) -> Tap23 {
        Tap23::new(value).unwrap()
    }

    #[test]
    fn taps_have_signed_bits_and_disjoint_address_fields() {
        for bank in 0..4 {
            for index in 0..64 {
                for (value, bits) in [(-4_194_304, 0x40_0000), (-1, 0x7f_ffff), (0, 0), (4_194_303, 0x3f_ffff)] {
                    let word = tap(value).pack(bank, index).unwrap();
                    assert_eq!(word >> 30, bank as u32);
                    assert_eq!(word >> 23 & 0x7f, index as u32);
                    assert_eq!(word & 0x7f_ffff, bits);
                }
            }
        }
        assert!(Tap23::new(-4_194_305).is_none());
        assert!(Tap23::new(4_194_304).is_none());
        assert_eq!(tap(0).pack(4, 0), None);
        assert_eq!(tap(0).pack(0, 64), None);
    }

    #[test]
    fn registration_uses_future_context_and_descending_tap_direction() {
        let mut input = [AdcSample::from_code(0).unwrap(); TAPS];
        let mut taps = [tap(0); TAPS];
        for (index, source) in [(0, 63), (32, 31), (63, 0)] {
            taps[index] = tap(1 << 21);
            input[source] = AdcSample::from_code(-7).unwrap();
            assert_eq!(convolve(&taps, &input), -56);
            input[source] = AdcSample::from_code(0).unwrap();
            taps[index] = tap(0);
        }
    }

    #[test]
    fn wraps_before_rounding_and_clears_the_low_output_bit() {
        for (sum, expected) in [
            (ROUND_BIAS - 1, 0),
            (-ROUND_BIAS, 0),
            (-ROUND_BIAS - 1, -2),
            (3 * ROUND_BIAS - 1, 0),
            (3 * ROUND_BIAS, 2),
            (ACC_LIMIT - 1, 65_536),
            (ACC_LIMIT, -65_536),
            (-ACC_LIMIT - 1, 65_536),
        ] {
            assert_eq!(quantize(sum), expected, "{sum}");
        }
    }

    #[test]
    fn every_constant_code_survives_unity_and_the_bank_origin() {
        let mut taps = [tap(0); TAPS];
        taps[31..33].fill(tap(1 << 21));
        let gain = WaveformGain { gain_q10: 1001, offset: -3 };
        assert_eq!(gain.origin(), 32_029);
        assert_eq!(gain.word(-2), 32_027);
        assert_eq!(gain.word(-65_536), 0);
        assert_eq!(gain.word(65_536), u16::MAX);
        for code in -2048..2048 {
            let x = AdcSample::from_code(code).unwrap();
            assert_eq!(AdcSample::from_word(code * 16), Some(x));
            assert_eq!(convolve(&taps, &[x; TAPS]), i32::from(code) * 16);
        }
        assert_eq!(AdcSample::from_code(2048), None);
        assert_eq!(AdcSample::from_word(32767), None);
    }

    #[test]
    fn rejects_a_design_below_one_percent_even_if_it_does_not_wrap() {
        let mut taps = [tap(0); TAPS];
        taps[..3].copy_from_slice(&[tap(4_194_303), tap(2_000_001), tap(-2_000_000)]);
        assert!(has_wrap_margin(&taps));
        taps[..3].copy_from_slice(&[tap(4_194_303), tap(2_090_001), tap(-2_090_000)]);
        assert!(wrap_bound(&taps) < ACC_LIMIT);
        assert!(!has_wrap_margin(&taps));
    }
}
