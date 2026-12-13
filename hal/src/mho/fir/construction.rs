// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Exact reference constructions, not admission decisions. Their stock-compatible
//! quantizers do not enforce exact unity or headroom.

use super::{Tap23, TAPS, UNITY};
use crate::mho::horizontal::HighRes;
use std::f64::consts::PI;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::fir::{has_wrap_margin, wrap_bound, ACC_LIMIT};
    use std::f64::consts::TAU;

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
