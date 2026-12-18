// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host-only candidate readout for split-gain designs (G-ACQ-46). It is held:
//! nothing here is offered, written to a bank or verified on hardware.

use super::{design::Design, design::ScaledTaps, quantize, Tap23, WaveformGain, MAX_INPUT, MIN_INPUT, TAPS};
use crate::mho::range::Wpu;

/// Bank words mapping each even FIR code `q` to `32768 + q / 2`, if no clamp acts before waveform gain.
const NEUTRAL: WaveformGain = WaveformGain { gain_q10: 512, offset: 16_384 };

/// A split-gain lane read through the neutral conversion and restored with
/// the input's own bank words. Clipped or otherwise altered words are not invertible.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SplitReadout {
    scale: ScaledTaps,
    gain: WaveformGain,
    /// Lowest and highest FIR code of any ADC input window.
    reach: (i32, i32),
}

impl SplitReadout {
    /// `None` for a unity design. The input's gain and signed offset words are kept as written.
    pub fn new(design: Design, wpu: &Wpu) -> Option<Self> {
        let scale = design.scaling()?;
        let reach = reach(&design.taps()?);
        Some(Self { scale, gain: WaveformGain { gain_q10: wpu.gain_word, offset: wpu.offset_word as i32 }, reach })
    }

    pub fn gain(self) -> WaveformGain {
        self.gain
    }

    /// The FIR code behind a neutral word, or `None` outside the design's reach.
    pub fn code(self, word: u16) -> Option<i32> {
        let code = 2 * (i32::from(word) - NEUTRAL.origin() as i32);
        (self.reach.0..=self.reach.1).contains(&code).then_some(code)
    }

    /// The word the input's own conversion gives the restored code, with one floor.
    pub fn restore(self, word: u16) -> Option<u16> {
        self.code(word).map(|code| self.scale.restore(code, self.gain))
    }
}

/// Extremal codes over the input lattice; exact without wrap, which `Design::taps` ensures.
fn reach(taps: &[Tap23; TAPS]) -> (i32, i32) {
    let (mut low, mut high) = (0, 0);
    for tap in taps {
        let (a, b) = (i64::from(tap.signed()) * MIN_INPUT, i64::from(tap.signed()) * MAX_INPUT);
        low += a.min(b);
        high += a.max(b);
    }
    (quantize(low), quantize(high))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::{
        fir::{convolve, AdcSample},
        range::{wpu, wpu_of, Coupling},
    };

    const SPLIT: [(Design, i64, (i32, i32)); 2] =
        [(Design::Full350, 7, (-59_008, 58_994)), (Design::Special500, 6, (-58_576, 58_564))];

    fn gains() -> [Wpu; 5] {
        [wpu(0.25), wpu(1.0007), wpu(3.0), wpu(2000.0), wpu_of(1.25, Coupling::Gnd, 3_000_000, 1_000_000)]
    }

    /// Independent oracle from the written words: `32 G + O + floor(n G / d)`, saturated to the output word,
    /// with the floor taken by hand from truncating division.
    fn oracle(w: &Wpu, n: i64, d: i64) -> u16 {
        let (g, o) = (i64::from(w.gain_word), i64::from(w.offset_word as i32));
        let t = n * g;
        let floor = if t < 0 && t % d != 0 { t / d - 1 } else { t / d };
        (32 * g + o + floor).clamp(0, 65_535) as u16
    }

    #[test]
    fn every_neutral_word_in_reach_restores_its_code_with_one_floor() {
        let (mut negative_fractions, mut saturated) = (0, [0, 0]);
        for (design, p, (low, high)) in SPLIT {
            for w in gains() {
                let readout = SplitReadout::new(design, &w).unwrap();
                assert_eq!(readout.reach, (low, high), "{design:?}");
                for word in 0..=u16::MAX {
                    let code = 2 * (i32::from(word) - 32_768);
                    if !(low..=high).contains(&code) {
                        assert_eq!((readout.code(word), readout.restore(word)), (None, None), "{design:?} {word}");
                        continue;
                    }
                    assert_eq!(NEUTRAL.word(code), word);
                    assert_eq!(readout.code(word), Some(code));
                    // q / 2 = word - 32768, so 8 q G / (1024 p) = (word - 32768) G / (64 p).
                    let h = i64::from(word) - 32_768;
                    let expected = oracle(&w, h, 64 * p);
                    assert_eq!(readout.restore(word), Some(expected), "{design:?} {word}");
                    negative_fractions += usize::from(h * i64::from(w.gain_word) % (64 * p) < 0);
                    saturated[0] += usize::from(expected == 0);
                    saturated[1] += usize::from(expected == u16::MAX);
                }
            }
        }
        assert!(negative_fractions > 0 && saturated.iter().all(|&n| n > 0));
        // -1024 / 448 floors to -3; truncation would give 32_744.
        let w = wpu(1.0007);
        assert_eq!(SplitReadout::new(Design::Full350, &w).unwrap().restore(32_767), Some(32_743));
        assert_eq!(SplitReadout::new(Design::Special500, &wpu(2000.0)).unwrap().restore(32_769), Some(34_122));
    }

    #[test]
    fn reach_is_attained_and_inside_the_neutral_word() {
        for (design, _, (low, high)) in SPLIT {
            let taps = design.taps().unwrap();
            let extreme = |sign: i32| {
                let mut input = [AdcSample::from_code(0).unwrap(); TAPS];
                for (j, tap) in taps.iter().enumerate() {
                    let code = if sign * tap.signed() >= 0 { 2047 } else { -2048 };
                    input[TAPS - 1 - j] = AdcSample::from_code(code).unwrap();
                }
                convolve(&taps, &input)
            };
            assert_eq!((extreme(-1), extreme(1)), (low, high));
            assert!(NEUTRAL.word(low) > 0 && NEUTRAL.word(high) < u16::MAX);
            assert_eq!(NEUTRAL.word(low - 2), NEUTRAL.word(low) - 1);
        }
    }

    #[test]
    fn constant_codes_restore_to_the_unity_word() {
        for (design, _, _) in SPLIT {
            let taps = design.taps().unwrap();
            for w in gains() {
                let readout = SplitReadout::new(design, &w).unwrap();
                for code in -2048..2048 {
                    let q = convolve(&taps, &[AdcSample::from_code(code).unwrap(); TAPS]);
                    let word = readout.restore(NEUTRAL.word(q));
                    // The unity path: 32 G + O + floor(16 code G / 1024).
                    assert_eq!(word, Some(oracle(&w, i64::from(code), 64)), "{design:?} {code}");
                }
            }
        }
    }

    #[test]
    fn keeps_the_written_words_and_refuses_unity_designs() {
        for (raw, origin) in [(1.0007, 32_746), (3.0, 32_768)] {
            let w = wpu(raw);
            let readout = SplitReadout::new(Design::Full350, &w).unwrap();
            assert_eq!(readout.gain(), WaveformGain { gain_q10: w.gain_word, offset: w.offset_word as i32 });
            assert_eq!(readout.gain().origin(), origin);
            assert_eq!(readout.restore(32_768), Some(origin as u16));
        }
        assert_eq!(wpu(3.0).offset_word as i32, -16_384);
        for design in [Design::Limit250, Design::Full500] {
            assert_eq!(SplitReadout::new(design, &wpu(1.0)), None);
        }
    }
}
