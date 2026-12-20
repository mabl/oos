// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Synthetic level calculation for a single high-impedance range (docs/protocols/mho-acquisition.md, 9.5).

use super::{Carrier, Channel};

// Preselected for 200 mVpp, zero offset. The first low-frequency interval starts at zero with factor 1.
#[derive(Clone, Copy)]
struct Corrections {
    channel: Channel,
    nominal_nvpp: [f64; 2],
    measured_nvpp: [f64; 2],
    factor_at_200_khz: f64,
    offset_gain: f64,
    bias_nv: f64,
}

#[derive(Debug, PartialEq, Eq)]
struct Level {
    multiplier: u32,
    offset: u32,
}

impl Carrier {
    fn high_z_200_mvpp(&self, cal: Corrections) -> Option<Level> {
        const AMPLITUDE: f64 = 200_000_000.0;
        const END_UHZ: i64 = 200_000_000_000;
        if self.request.channel != cal.channel
            || self.request.phase_mdeg != 0
            || !(1_000_000_000..=END_UHZ).contains(&self.effective_uhz)
        {
            return None;
        }

        let [start, end] = cal.nominal_nvpp;
        let [low, high] = cal.measured_nvpp;
        let factor = cal.factor_at_200_khz;
        if ![start, end, low, high, factor, cal.offset_gain].iter().all(|&x| x.is_finite() && x > 0.0)
            || !cal.bias_nv.is_finite()
            || !(start < AMPLITUDE && AMPLITUDE <= end)
            || !(low..=high).contains(&AMPLITUDE)
        {
            return None;
        }
        // Bound cancellation in the inverse and the rescaling. At most 20 of the 53 significand
        // bits go to the endpoint/span ratio, leaving headroom over the 17-bit coefficient.
        const MAX_RATIO: f64 = (1 << 20) as f64;
        if end - start < end / MAX_RATIO || high - low < high / MAX_RATIO {
            return None;
        }
        let slope = (high - low) / (end - start);
        if !slope.is_finite() || slope <= 0.0 {
            return None;
        }
        let intercept = low - slope * start;
        let ideal = (AMPLITUDE - intercept) / slope;
        if !ideal.is_finite() {
            return None;
        }
        let scale = 62000.0 / (end - start);
        let ac = ideal * scale + (33000.0 - scale * start);
        let flatness = 1.0 + (1.0 - factor) * (self.effective_uhz as f64 / -(END_UHZ as f64));
        let corrected = ac * flatness;
        // A zero multiplier or a clipped correction cannot represent the requested nonzero amplitude.
        if !(1.0..=100_000.0).contains(&corrected) {
            return None;
        }
        let multiplier = (corrected.trunc() / 100_000.0 * 65535.0) as u32;
        // At zero offset only the bias contributes. Count <= code must leave at least one low tick.
        let volts = cal.bias_nv * 1e-9;
        let code = (volts + 2.75) / 9.702 * 4096.0;
        if multiplier == 0 || !(0.0..4096.0).contains(&code) {
            return None;
        }
        Some(Level { multiplier, offset: ((code as u32) << 16) | 0x1000 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::afg_sine::{Sine, Tier};
    use Channel::*;

    fn identity(channel: Channel) -> Corrections {
        Corrections {
            channel,
            nominal_nvpp: [100e6, 300e6],
            measured_nvpp: [100e6, 300e6],
            factor_at_200_khz: 1.0,
            offset_gain: 1.0,
            bias_nv: 0.0,
        }
    }

    fn carrier(channel: Channel, frequency_uhz: i64, phase_mdeg: i32) -> Carrier {
        Sine { channel, frequency_uhz, phase_mdeg }.carrier(Some(Tier::Mhz50)).unwrap()
    }

    #[test]
    fn pwm_keeps_at_least_one_low_tick() {
        for channel in [G1, G2] {
            let mid = carrier(channel, 100_000_000_000, 0);
            let level = |bias_nv| mid.high_z_200_mvpp(Corrections { bias_nv, ..identity(channel) });
            assert_eq!(level(6_951e6).unwrap().offset, 0x0fff_1000); // 4095
            assert_eq!(level(7e9), None);
            assert_eq!(level(6_952e6), None); // 4096
            assert_eq!(level(6_955e6), None); // 4097
        }
    }

    #[test]
    fn narrow_intervals_cannot_supply_a_level() {
        for channel in [G1, G2] {
            let mid = carrier(channel, 100_000_000_000, 0);
            let narrow = [200e6_f64.next_down(), 200e6];
            let covered = [100e6, 200e6];
            let limit = 200e6_f64 - 200e6 / 1_048_576.0;
            let edge = [limit, 200e6];
            let inside = Corrections { nominal_nvpp: edge, measured_nvpp: edge, ..identity(channel) };
            assert_eq!(mid.high_z_200_mvpp(inside).unwrap().multiplier, 0xf332);
            let short = [limit.next_up(), 200e6];
            for (nominal_nvpp, measured_nvpp) in [(narrow, covered), (covered, narrow), (short, edge), (edge, short)] {
                let cal = Corrections { nominal_nvpp, measured_nvpp, ..identity(channel) };
                assert_eq!(mid.high_z_200_mvpp(cal), None);
            }
        }
    }

    #[test]
    fn measured_coverage_includes_both_endpoints() {
        for channel in [G1, G2] {
            let mid = carrier(channel, 100_000_000_000, 0);
            let level = |measured_nvpp| mid.high_z_200_mvpp(Corrections { measured_nvpp, ..identity(channel) });
            assert_eq!(level([200e6, 310e6]), Some(Level { multiplier: 0x547a, offset: 0x0488_1000 }));
            assert_eq!(level([100e6, 200e6]), Some(Level { multiplier: 0xf332, offset: 0x0488_1000 }));
            assert_eq!(level([200e6_f64.next_up(), 310e6]), None);
            assert_eq!(level([100e6, 200e6_f64.next_down()]), None);
        }
    }

    #[test]
    fn measured_slope_and_flatness_act_together() {
        for channel in [G1, G2] {
            let mid = carrier(channel, 100_000_000_000, 0);
            let cal = Corrections { measured_nvpp: [125e6, 425e6], factor_at_200_khz: 0.875, ..identity(channel) };
            // Slope 3/2. The target lies one quarter along the measured interval.
            // (33000 + 62000/4) * 15/16 truncates to 45468; floor(45468 * 65535 / 100000) = 0x7465.
            assert_eq!(mid.high_z_200_mvpp(cal), Some(Level { multiplier: 0x7465, offset: 0x0488_1000 }));
        }
    }

    #[test]
    fn inversion_precedes_flatness_and_integer_scaling() {
        for channel in [G1, G2] {
            let cal = identity(channel);
            let mid = carrier(channel, 100_000_000_000, 0);
            let level = |multiplier| Some(Level { multiplier, offset: 0x0488_1000 });
            assert_eq!(mid.high_z_200_mvpp(cal), level(0xa3d6)); // 64000
            let lf = Corrections { factor_at_200_khz: 0.875, ..cal };
            assert_eq!(mid.high_z_200_mvpp(lf), level(0x9999)); // 64000 * 15/16
            assert_eq!(carrier(channel, 200_000_000_000, 0).high_z_200_mvpp(lf), level(0x8f5b));
            assert_eq!(carrier(channel, 1_000_000_000, 0).high_z_200_mvpp(cal), level(0xa3d6));
            // A 1 mV measurement bias moves the ideal amplitude down to 199 mVpp.
            let biased = Corrections { measured_nvpp: [101e6, 301e6], bias_nv: 10e6, ..cal };
            assert_eq!(mid.high_z_200_mvpp(biased), Some(Level { multiplier: 0xa30b, offset: 0x048d_1000 }));
            let end = Corrections { nominal_nvpp: [100e6, 200e6], measured_nvpp: [100e6, 200e6], ..cal };
            assert_eq!(mid.high_z_200_mvpp(end), level(0xf332));
            // 63999.75 truncates to 63999 before scaling. A single truncation would give 0xa3d6.
            let fractional = Corrections { factor_at_200_khz: 63999.75 / 64000.0, ..cal };
            assert_eq!(carrier(channel, 200_000_000_000, 0).high_z_200_mvpp(fractional), level(0xa3d5));
        }
    }

    #[test]
    fn no_peer_fallback_extrapolation_or_saturation() {
        for (channel, peer) in [(G1, G2), (G2, G1)] {
            let cal = identity(channel);
            let mid = carrier(channel, 100_000_000_000, 0);
            for bad in [
                identity(peer),
                Corrections { nominal_nvpp: [200e6, 300e6], ..cal },
                Corrections { nominal_nvpp: [100e6, 199e6], ..cal },
                Corrections { nominal_nvpp: [100e6, f64::INFINITY], ..cal },
                Corrections { measured_nvpp: [200e6, 200e6], ..cal },
                Corrections { measured_nvpp: [300e6, 100e6], ..cal },
                Corrections { measured_nvpp: [201e6, 301e6], ..cal },
                Corrections { measured_nvpp: [f64::NAN, 201e6], ..cal },
                Corrections { factor_at_200_khz: 0.0, ..cal },
                Corrections { factor_at_200_khz: 3.0, ..cal },
                Corrections { factor_at_200_khz: f64::MAX, ..cal },
                Corrections { offset_gain: -1.0, ..cal },
                Corrections { bias_nv: f64::NAN, ..cal },
                Corrections { bias_nv: -3e9, ..cal },
                Corrections { bias_nv: 200e9, ..cal },
            ] {
                assert_eq!(mid.high_z_200_mvpp(bad), None);
            }
            for f in [999_999_999, 200_000_000_001] {
                assert_eq!(carrier(channel, f, 0).high_z_200_mvpp(cal), None);
            }
            assert_eq!(carrier(channel, 100_000_000_000, 1).high_z_200_mvpp(cal), None);
        }
    }
}
