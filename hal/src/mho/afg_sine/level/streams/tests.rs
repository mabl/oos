// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::mho::afg_sine::{Sine, Tier};
use Channel::*;
use Kind::*;

fn row(bounds: [f64; 2], results: [f64; 2]) -> Record {
    let mut r = [0; 56];
    r[0] = 1;
    r[4] = 1;
    r[44] = 1;
    r[52..].fill(0xff);
    for (field, value) in r[8..40].as_chunks_mut::<8>().0.iter_mut().zip(bounds.into_iter().chain(results)) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    r
}

fn stream(rows: &[Record]) -> Vec<u8> {
    let mut bytes = (rows.len() as i32).to_le_bytes().to_vec();
    bytes.push(0x81);
    bytes.extend_from_slice(rows.as_flattened());
    bytes
}

fn fixture() -> [Record; 3] {
    [row([100e6, 300e6], [100e6, 300e6]), row([0.0, 200e9], [1.0, f64::NAN]), row([f64::NAN; 2], [1.0, 0.0])]
}

fn carrier(channel: Channel) -> Carrier {
    Sine { channel, frequency_uhz: 100_000_000_000, phase_mdeg: 0 }.carrier(Some(Tier::Mhz50)).unwrap()
}

fn inputs(channel: Channel, bytes: &[Vec<u8>; 3]) -> [Stream<'_>; 3] {
    std::array::from_fn(|i| Stream { channel, kind: [Ac, Flatness, Offset][i], bytes: &bytes[i] })
}

#[test]
fn each_required_stream_has_an_exact_enabled_envelope() {
    for kind in [Ac, Flatness, Offset] {
        let valid = |bytes: &[u8]| Stream { channel: G1, kind, bytes }.records(G1, kind).is_some();
        let mut bytes = stream(&fixture());
        assert!(valid(&bytes));
        for n in 0..bytes.len() {
            assert!(!valid(&bytes[..n]));
        }
        bytes.push(0);
        assert!(!valid(&bytes));
        bytes.pop();
        bytes[4] = 2;
        assert!(!valid(&bytes));
        bytes[4] = 1;
        for count in [i32::MIN, -1, 0, 1, 4, i32::MAX] {
            bytes[..4].copy_from_slice(&count.to_le_bytes());
            assert!(!valid(&bytes));
        }
        assert!(!valid(&stream(&[])));
        assert!(valid(&stream(&[[0; 56]; 128])));
        assert!(!valid(&stream(&[[0; 56]; 129])));
    }
}

#[test]
fn each_input_must_belong_to_this_channel_and_purpose() {
    let bytes = fixture().map(|r| stream(&[r]));
    for (channel, peer) in [(G1, G2), (G2, G1)] {
        let c = carrier(channel);
        let check = |[a, l, o]: [Stream<'_>; 3]| c.calibrated(a, l, o);
        let good = inputs(channel, &bytes);
        assert_eq!(check(good), Some(Level { multiplier: 0xa3d6, offset: 0x0488_1000 }));
        for i in 0..3 {
            let mut bad = good;
            bad[i].channel = peer;
            assert_eq!(check(bad), None);
            bad = good;
            bad[i].bytes = &[];
            assert_eq!(check(bad), None);
            bad = good;
            bad.swap(i, (i + 1) % 3);
            assert_eq!(check(bad), None);
        }
    }
}

#[test]
fn first_matches_supply_independent_bounds_results_and_predecessor() {
    let [a, l, o] = fixture();
    let mut bounds = row([100e6, 200e6], [f64::NAN; 2]);
    bounds[4] = 3; // Inclusion must equal one for a result. Bounds ignore it.
    let mut measured = row([50e6, 300e6], [125e6, 425e6]);
    measured[44] = 4;
    measured[48] = 1;
    let mut current = row([50e9, 150e9], [0.75, f64::NAN]);
    current[0] = 4; // Index 2 even though that row is excluded and has another ID.
    current[40] = 1;
    let mut previous = row([0.0, 1e9], [1.125, f64::NAN]);
    previous[4] = 0;
    let bias = row([0.0; 2], [1.0, 10e6]);
    let bytes = [stream(&[bounds, measured, a]), stream(&[current, l, previous]), stream(&[bias, o])];
    for channel in [G1, G2] {
        let [ac, lf, offset] = inputs(channel, &bytes);
        // One quarter of the AC interval, halfway from 1.125 to 0.75: 48500 * 15/16.
        assert_eq!(
            carrier(channel).calibrated(ac, lf, offset),
            Some(Level { multiplier: 0x7465, offset: 0x048d_1000 })
        );
    }
}

#[test]
fn no_matching_row_or_invalid_first_operand_fails_the_whole_level() {
    let rows = fixture();
    for i in 0..3 {
        let mut bytes = rows.map(|r| stream(&[r]));
        let check = |bytes: &[Vec<u8>; 3]| {
            let [a, l, o] = inputs(G2, bytes);
            carrier(G2).calibrated(a, l, o)
        };
        let selectors: &[usize] = match i {
            0 => &[4, 40],
            1 => &[4, 44, 48],
            _ => &[4, 40, 44, 48],
        };
        for &s in selectors {
            let mut wrong = rows[i];
            wrong[s + 3] = 1;
            bytes[i] = stream(&[wrong]);
            assert_eq!(check(&bytes), None);
        }
        let mut bad = rows[i];
        bad[24..32].copy_from_slice(&f64::NAN.to_le_bytes());
        bytes[i] = stream(&[bad, rows[i]]);
        assert_eq!(check(&bytes), None);
    }
}

#[test]
fn excluded_ac_row_still_supplies_the_bounds() {
    let [a, l, o] = fixture();
    let mut invalid = row([200e6_f64.next_down(), 200e6], [0.0; 2]);
    invalid[4] = 0;
    let bytes = [stream(&[invalid, a]), stream(&[l]), stream(&[o])];
    let [ac, lf, offset] = inputs(G1, &bytes);
    assert_eq!(carrier(G1).calibrated(ac, lf, offset), None);
}

#[test]
fn flatness_cannot_lose_the_current_factor_at_the_endpoint() {
    let [a, _, o] = fixture();
    let mut current = row([0.0, 200e9], [0.75, 0.0]);
    current[0] = 3;
    for channel in [G1, G2] {
        let c = Sine { channel, frequency_uhz: 200_000_000_000, phase_mdeg: 0 }.carrier(Some(Tier::Mhz50)).unwrap();
        let check = |p| {
            let previous = row([0.0; 2], [p, 0.0]);
            let bytes = [stream(&[a]), stream(&[current, previous]), stream(&[o])];
            let [ac, lf, offset] = inputs(channel, &bytes);
            c.calibrated(ac, lf, offset)
        };
        // 64000 * 3/4 = 48000, giving 31456 after scaling and truncation.
        let edge = 0.75_f64 * 1_048_576.0;
        assert_eq!(check(edge).unwrap().multiplier, 0x7ae0);
        assert_eq!(check((1_u64 << 53) as f64), None);
        assert_eq!(check(edge.next_up()), None);
    }
}

#[test]
fn frequency_interval_and_signed_id_boundaries() {
    let [a, _, o] = fixture();
    let check = |bounds, id: i32| {
        let mut current = row(bounds, [0.875, 0.0]);
        current[..4].copy_from_slice(&id.to_le_bytes());
        let bytes = [stream(&[a]), stream(&[current]), stream(&[o])];
        let [ac, lf, offset] = inputs(G1, &bytes);
        carrier(G1).calibrated(ac, lf, offset)
    };
    for id in [i32::MIN, -1, 0, 1] {
        assert_eq!(check([0.0, 100e9], id).unwrap().multiplier, 0x8f5b);
    }
    for id in [3, i32::MAX] {
        assert_eq!(check([0.0, 100e9], id), None);
    }
    for interval in [[100e9, 200e9], [0.0, 99e9], [0.0, 201e9], [0.0, f64::INFINITY], [f64::NAN, 100e9]] {
        assert_eq!(check(interval, 1), None);
    }
    let mut current = row([0.0, 200e9], [1.0, 0.0]);
    current[0] = 3;
    for factor in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
        let previous = row([0.0; 2], [factor, 0.0]);
        let bytes = [stream(&[a]), stream(&[current, previous]), stream(&[o])];
        let [ac, lf, offset] = inputs(G1, &bytes);
        assert_eq!(carrier(G1).calibrated(ac, lf, offset), None);
    }
}
