// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use Channel::*;
use Tier::*;

fn sine(channel: Channel, frequency_uhz: i64) -> Sine {
    Sine { channel, frequency_uhz, phase_mdeg: 0 }
}

#[test]
fn each_endpoint_holds_only_the_effective_frequency() {
    for channel in [G1, G2] {
        for (tier, min, max, first, last) in [
            (Mhz50, 20_000, 50_000_000_000_000, 0x2bfaf, 0x19999_99999999_u64),
            (Mhz100, 2_000, 100_000_000_000_000, 0x465e, 0x33333_33333332),
        ] {
            for (f, expected, step) in [
                (min - 1, min, first),
                (min, min, first),
                (max, max, last),
                (max + 1, max, last),
                (i64::MAX, max, last),
            ] {
                let request = sine(channel, f);
                let carrier = request.carrier(Some(tier)).unwrap();
                assert_eq!((carrier.request, carrier.tier, carrier.effective_uhz), (request, tier, expected));
                assert_eq!(carrier.step_low, step as u32);
                assert_eq!(carrier.step_high, (step >> 32) as u32);
            }
        }
    }
}

#[test]
fn changing_tier_before_or_after_frequency_preserves_the_request() {
    for channel in [G1, G2] {
        for f in [3_000, 60_000_000_000_000] {
            let request = sine(channel, f);
            let held = request.carrier(Some(Mhz50)).unwrap();
            assert_ne!(held.effective_uhz, f);
            let restored = held.request.carrier(Some(Mhz100)).unwrap();
            let initial = sine(channel, 1_000_000_000).carrier(Some(Mhz100)).unwrap();
            let edited = Sine { frequency_uhz: f, ..initial.request }.carrier(Some(initial.tier)).unwrap();
            assert_eq!(restored, edited);
            assert_eq!(restored.effective_uhz, f);
        }
    }
}

#[test]
fn invalid_requests_cannot_become_endpoint_codes() {
    for channel in [G1, G2] {
        assert!(sine(channel, 1_000_000_000).carrier(None).is_none());
        for tier in [Mhz50, Mhz100] {
            for f in [i64::MIN, -1, 0] {
                assert!(sine(channel, f).carrier(Some(tier)).is_none());
            }
            for phase_mdeg in [i32::MIN, -1, 360_000, i32::MAX] {
                let request = Sine { phase_mdeg, ..sine(channel, 1_000_000_000) };
                assert!(request.carrier(Some(tier)).is_none());
            }
        }
    }
}

#[test]
fn step_splits_after_truncation_and_phase_leaves_the_period_alone() {
    for channel in [G1, G2] {
        let zero = sine(channel, 1_000_000_000).carrier(Some(Mhz50)).unwrap();
        assert_eq!((zero.step_low, zero.step_high, zero.phase), (0x18de_f416, 2, 0));
        for (frequency_uhz, low, high, phase_mdeg, phase) in [
            (100_000_000_000, 0xb717_58e2, 0xd1, 90_000, 0x1000),
            // An exact integer ratio gives 0x0dbc37ca in the low word here.
            (289_465_738_882, 0x0dbc_37cb, 0x25f, 359_999, 0x3fff),
            (1_000_000_000_000, 0x26e9_78d4, 0x831, 21, 0),
            (1_000_000_000_000, 0x26e9_78d4, 0x831, 22, 1),
        ] {
            let request = Sine { channel, frequency_uhz, phase_mdeg };
            let c = request.carrier(Some(Mhz50)).unwrap();
            assert_eq!((c.step_low, c.step_high, c.phase), (low, high, phase));
            assert_eq!(c.period, zero.period);
        }
    }
}

// Independent sine series about pi, with the angle rounded before range reduction.
pub(super) fn reference(i: usize) -> i16 {
    let angle = (f64::from(f32::from_bits(0x40c9_0fdb)) * i as f64 / 16384.0) as f32;
    let x = std::f64::consts::PI - f64::from(angle);
    let mut term = x;
    let mut sum = x;
    for n in 1..=16 {
        term *= -x * x / f64::from(2 * n * (2 * n + 1));
        sum += term;
    }
    (f64::from(sum as f32) * 32767.0).trunc() as i16
}

#[test]
fn every_sample_occupies_its_own_signed_halfword() {
    assert_eq!(pair(-32767, 32767), 0x7fff_8001);
    assert_eq!(pair(32767, -32768), 0x8000_7fff);
    assert_eq!(reference(1115), 13588);
    for channel in [G1, G2] {
        let c = sine(channel, 100_000_000_000).carrier(Some(Mhz100)).unwrap();
        assert_eq!(c.period.len(), 8192);
        for i in 0..16384 {
            let bytes = c.period[i / 2].to_le_bytes();
            let j = 2 * (i % 2);
            assert_eq!(i16::from_le_bytes([bytes[j], bytes[j + 1]]), reference(i), "{channel:?} sample {i}");
        }
    }
}
