// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Candidate Normal wideband filters at 1 GSa/s. These are host-only.

use super::{construction::SpecialGrid, generated, has_wrap_margin, Tap23, WaveformGain, GAIN_ONE, TAPS, UNITY};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Design {
    Limit250,
    Full350,
    Full500,
    Special500,
}

/// Indicates that the FPGA taps sum to `p/8` of unity. Only the exact
/// rational gain restoration is usable, and only on an unclipped FIR code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScaledTaps {
    p: u8,
}

impl ScaledTaps {
    pub fn numerator(self) -> u8 {
        self.p
    }

    fn sum(self) -> i64 {
        i64::from(self.p) * UNITY / 8
    }

    /// Apply the acquisition bank gain once, without rounding the restored
    /// FIR code first. `code` is centered, before gain and without any clip.
    /// This does not reconstruct samples clipped in a neutral FPGA read.
    pub fn restore(self, code: i32, gain: WaveformGain) -> u16 {
        let numerator = 8 * i128::from(code) * i128::from(gain.gain_q10);
        let value = i128::from(gain.origin()) + numerator.div_euclid(i128::from(GAIN_ONE) * i128::from(self.p));
        value.clamp(0, i128::from(u16::MAX)) as u16
    }
}

impl Design {
    pub fn scaling(self) -> Option<ScaledTaps> {
        match self {
            Self::Limit250 | Self::Full500 => None,
            Self::Full350 => Some(ScaledTaps { p: 7 }),
            Self::Special500 => Some(ScaledTaps { p: 6 }),
        }
    }

    /// Construct only the taps, with exact sum and the integer margin check.
    /// This is not permission to load the design or use an unverified read path.
    pub fn taps(self) -> Option<[Tap23; TAPS]> {
        let sum = self.scaling().map_or(UNITY, ScaledTaps::sum);
        let words = match self {
            Self::Limit250 => generated::LIMIT_250,
            Self::Full350 => generated::FULL_350,
            Self::Full500 => generated::FULL_500,
            Self::Special500 => scale_symmetric(SpecialGrid::Mhz500At1G.reference_taps(), sum),
        };
        let mut taps = [Tap23(0); TAPS];
        for (tap, word) in taps.iter_mut().zip(words) {
            *tap = Tap23::new(word)?;
        }
        (words.into_iter().map(i64::from).sum::<i64>() == sum && has_wrap_margin(&taps)).then_some(taps)
    }
}

/// Scale the constructed, stock-compatible reference, quantizing back to
/// the lattice with exact DC and symmetric largest-remainder rounding.
fn scale_symmetric(reference: [Tap23; TAPS], sum: i64) -> [i32; TAPS] {
    const HALF: usize = TAPS / 2;
    let c = reference.map(|tap| i64::from(tap.signed()));
    let denominator: i64 = c[..HALF].iter().sum();
    let numerator: [i64; HALF] = std::array::from_fn(|i| (sum / 2) * c[i]);
    let mut half = numerator.map(|v| v.div_euclid(denominator));
    let deficit = sum / 2 - half.iter().sum::<i64>();
    let mut order: [usize; HALF] = std::array::from_fn(|i| i);
    order.sort_by_key(|&i| -numerator[i].rem_euclid(denominator));
    for &i in &order[..deficit as usize] {
        half[i] += 1;
    }
    std::array::from_fn(|i| half[i.min(TAPS - 1 - i)] as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::fir::{convolve, wrap_bound, AdcSample, ACC_LIMIT};

    #[test]
    fn designs_preserve_all_constant_codes_with_their_required_gain() {
        let gain = WaveformGain { gain_q10: 1001, offset: -3 };
        for design in [Design::Limit250, Design::Full350, Design::Full500, Design::Special500] {
            let taps = design.taps().unwrap();
            for code in -2048..2048 {
                let q = convolve(&taps, &[AdcSample::from_code(code).unwrap(); TAPS]);
                let actual = match design.scaling() {
                    Some(scale) => {
                        assert_eq!(q, 2 * i32::from(scale.numerator()) * i32::from(code));
                        scale.restore(q, gain)
                    }
                    None => {
                        assert_eq!(q, 16 * i32::from(code));
                        gain.word(q)
                    }
                };
                assert_eq!(actual, gain.word(16 * i32::from(code)), "{design:?}, ADC code {code}");
            }
        }
    }

    #[test]
    fn split_gain_floors_only_after_combining_with_waveform_gain() {
        let gain = WaveformGain { gain_q10: 1001, offset: -3 };
        assert_eq!(Design::Full350.scaling().unwrap().restore(-6, gain), 32_022);
        assert_eq!(Design::Special500.scaling().unwrap().restore(2, gain), 32_031);
    }

    #[test]
    fn candidate_wrap_bounds_are_on_the_actual_taps() {
        for (design, margin) in
            [(Design::Limit250, 35), (Design::Full350, 9), (Design::Full500, 2), (Design::Special500, 10)]
        {
            let taps = design.taps().unwrap();
            assert_eq!(100 * (ACC_LIMIT - wrap_bound(&taps)) / ACC_LIMIT, margin);
        }
        let special = Design::Special500.taps().unwrap();
        assert!(special.iter().eq(special.iter().rev()));
        assert!(!has_wrap_margin(&SpecialGrid::Mhz500At1G.reference_taps()));
    }
}
