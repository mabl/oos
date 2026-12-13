// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Exact reference constructions, not admission decisions. Their stock-compatible
//! quantizers do not enforce exact unity or headroom.

use super::{Tap23, TAPS, UNITY};
use crate::mho::horizontal::HighRes;
use std::f64::consts::{PI, TAU};

/// The two HighRes choices take cutoffs in cycles per sample.
pub fn high_res(profile: HighRes) -> ([Tap23; TAPS], i64) {
    let cutoff = match profile {
        HighRes::Six => 0.0675,
        HighRes::Eight => 0.0425,
    };
    // Sample the degree-63 Dolph-Chebyshev window spectrum. The half-sample
    // phase places the window's reflection axis between the centre taps.
    let order = (TAPS - 1) as f64;
    let beta = ((10f64.powf(50.0 / 20.0)).acosh() / order).cosh();
    let spectrum: [f64; TAPS] = std::array::from_fn(|k| {
        let x = beta * (PI * k as f64 / TAPS as f64).cos();
        if x.abs() > 1.0 {
            x.signum() * (order * x.abs().acosh()).cosh()
        } else {
            (order * x.acos()).cos()
        }
    });
    let half: [f64; TAPS / 2] = std::array::from_fn(|n| {
        let t = PI * (n as f64 - order / 2.0);
        let window: f64 = spectrum.iter().enumerate().map(|(k, p)| p * (2.0 * t * k as f64 / TAPS as f64).cos()).sum();
        window * (2.0 * cutoff * t).sin() / t
    });
    let dc = 2.0 * half.iter().sum::<f64>();
    let rounded = half.map(|v| (10_000.0 * v / dc).round_ties_even() as i64);
    let denominator = 2 * rounded.iter().sum::<i64>();
    let words = std::array::from_fn(|n| {
        let k = rounded[n.min(TAPS - 1 - n)];
        decimal_tap(k, denominator)
    });
    (words, denominator)
}

fn decimal_tap(k: i64, denominator: i64) -> Tap23 {
    Tap23::new(((UNITY - 1) * k).div_euclid(denominator) as i32).expect("reference tap fits")
}

/// The companion filter for nominal 20 MHz inputs when a shared FIR must run.
/// This is not the acquisition averaging mode.
pub fn adjacent_mean() -> [Tap23; TAPS] {
    let mut taps = [Tap23(0); TAPS];
    taps[31..33].fill(decimal_tap(5_000, 10_000));
    taps
}

/// Special-range 1 MΩ digital shapes, named for their nominal bandwidth
/// and sample rate. The 350 MHz reference at 1 GSa/s repeats the 2 GSa/s
/// design; it is not a suitable 350 MHz design at that rate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpecialGrid {
    Mhz350At4G,
    Mhz500At4G,
    Mhz350At2G,
    Mhz500At2G,
    Mhz500At1G,
}

const NYQUIST_BIN: usize = 512;

impl SpecialGrid {
    fn response(self) -> (usize, &'static [(usize, u8)]) {
        // Gain in percent at zero-based knots, uniformly spaced across
        // Nyquist. The first zero knot controls the start of the stopband.
        // Values are inferred digital shaping inputs, not measured AFE gain.
        match self {
            Self::Mhz350At4G => (19, &[(7, 110), (13, 140), (14, 120), (17, 120), (18, 110)]),
            Self::Mhz500At4G => (24, &[(1, 98), (11, 110), (13, 110), (16, 160), (17, 120), (18, 110)]),
            Self::Mhz350At2G => (32, &[(13, 110), (21, 110), (22, 120), (25, 120), (27, 110), (28, 160)]),
            Self::Mhz500At2G => (43, &[(1, 98), (3, 110), (28, 150), (33, 140), (35, 120), (36, 110)]),
            Self::Mhz500At1G => (54, &[(1, 98), (3, 110), (45, 110), (48, 140), (49, 130), (50, 120), (51, 110)]),
        }
    }

    fn spectrum(self) -> [f64; NYQUIST_BIN] {
        let (first_zero, edits) = self.response();
        let mut knots = [0.0; TAPS];
        knots[..first_zero].fill(1.0);
        for &(index, gain) in edits {
            knots[index] = f64::from(gain) / 100.0;
        }
        let mut bins = [0.0; NYQUIST_BIN];
        for (j, ends) in knots.windows(2).enumerate() {
            let start = (NYQUIST_BIN + 1) * j / (TAPS - 1);
            let end = (NYQUIST_BIN + 1) * (j + 1) / (TAPS - 1);
            let steps = end - start - 1;
            for (i, bin) in bins[start..end.min(NYQUIST_BIN)].iter_mut().enumerate() {
                *bin = ends[0] + (ends[1] - ends[0]) * i as f64 / steps as f64;
            }
        }
        bins
    }

    /// Normalized 1024-point real inverse on the required 64 samples only.
    /// The Nyquist bin is zero; the factor 1/1024 cancels at DC normalization.
    pub fn reference_taps(self) -> [Tap23; TAPS] {
        let bins = self.spectrum();
        let half: [f64; TAPS / 2] = std::array::from_fn(|n| {
            let phase = TAU * (n as f64 - 31.5) / (2 * NYQUIST_BIN) as f64;
            let sample =
                bins[0] + 2.0 * bins.iter().enumerate().skip(1).map(|(k, g)| g * (phase * k as f64).cos()).sum::<f64>();
            sample * (0.54 - 0.46 * (TAU * n as f64 / (TAPS - 1) as f64).cos())
        });
        let dc = 2.0 * half.iter().sum::<f64>();
        std::array::from_fn(|n| {
            let k = half[n.min(TAPS - 1 - n)];
            Tap23::new(((UNITY - 1) as f64 * k / dc).floor() as i32).expect("reference tap fits")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::fir::{has_wrap_margin, wrap_bound, ACC_LIMIT};

    fn response(taps: &[Tap23; TAPS], cycles: f64) -> f64 {
        let dc = taps.iter().map(|t| f64::from(t.signed())).sum::<f64>();
        taps.iter()
            .enumerate()
            .map(|(i, t)| f64::from(t.signed()) * (TAU * cycles * (i as f64 - 31.5)).cos())
            .sum::<f64>()
            .abs()
            / dc
    }

    #[test]
    fn constructed_references_keep_symmetry_response_and_stock_compatible_quantization() {
        for (taps, crc, dc_deficit, margin_percent, comparison) in [
            (high_res(HighRes::Eight).0, 0xfe5d_05a5, 30, 37, (0.10, 0.000352139)),
            (high_res(HighRes::Six).0, 0xf7ed_7ada, 34, 28, (0.02, 1.000307182)),
            (adjacent_mean(), 0x18fe_f59f, 2, 49, (0.25, std::f64::consts::FRAC_1_SQRT_2)),
            (SpecialGrid::Mhz350At4G.reference_taps(), 0xcadc_a5dc, 32, 5, (0.10, 1.144950754)),
            (SpecialGrid::Mhz500At4G.reference_taps(), 0x1716_4523, 32, 3, (0.25, 0.000530043)),
            (SpecialGrid::Mhz350At2G.reference_taps(), 0x6c99_e7c1, 36, -13, (0.25, 0.490546997)),
            (SpecialGrid::Mhz500At2G.reference_taps(), 0x5d0e_547e, 36, -4, (0.25, 1.078942283)),
            (SpecialGrid::Mhz500At1G.reference_taps(), 0x8fe7_17ba, 38, -20, (0.40, 1.152911701)),
        ] {
            assert!(taps.iter().eq(taps.iter().rev()));
            let total = taps.iter().map(|t| i64::from(t.signed())).sum::<i64>();
            assert_eq!(total, UNITY - dc_deficit);
            assert_eq!(((ACC_LIMIT - wrap_bound(&taps)) * 100).div_euclid(ACC_LIMIT), margin_percent);
            assert_eq!(has_wrap_margin(&taps), margin_percent >= 1);
            assert!((response(&taps, comparison.0) - comparison.1).abs() < 1e-8);
            assert!(response(&taps, 0.5) < 1e-12);
            let bytes: Vec<_> = taps.into_iter().flat_map(|t| t.bits().to_le_bytes()).collect();
            assert_eq!(crate::crc32(&bytes), crc);
        }
    }
}
