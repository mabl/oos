// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::mho::afg_sine::{Sine, Tier};
use Channel::*;
use Kind::*;

pub(super) fn row(bounds: [f64; 2], results: [f64; 2]) -> Record {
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

pub(super) fn stream(rows: &[Record]) -> Vec<u8> {
    let mut bytes = (rows.len() as i32).to_le_bytes().to_vec();
    bytes.push(0x81);
    bytes.extend_from_slice(rows.as_flattened());
    bytes
}

pub(super) fn fixture() -> [Record; 3] {
    [row([100e6, 300e6], [100e6, 300e6]), row([0.0, 200e9], [1.0, f64::NAN]), row([f64::NAN; 2], [1.0, 0.0])]
}

fn carrier(channel: Channel) -> Carrier {
    Sine { channel, frequency_uhz: 100_000_000_000, phase_mdeg: 0 }.carrier(Some(Tier::Mhz50)).unwrap()
}

pub(super) fn inputs(channel: Channel, bytes: &[Vec<u8>; 3]) -> [Stream<'_>; 3] {
    std::array::from_fn(|i| Stream { channel, kind: [Ac, Flatness, Offset][i], bytes: &bytes[i] })
}

#[test]
fn each_low_frequency_boundary_belongs_to_the_smaller_range() {
    for (limit, index, group) in [
        (5_000_000, 7, 0),
        (16_500_000, 6, 0),
        (55_000_000, 5, 0),
        (180_000_000, 4, 0),
        (600_000_000, 3, 1),
        (2_000_000_000, 2, 2),
        (6_000_000_000, 1, 3),
        (20_000_000_000, 0, 4),
    ] {
        assert_eq!(range(limit - 1), Some(index));
        assert_eq!(range(limit), Some(index));
        assert_eq!(category(index), group);
        assert_eq!(range(limit + 1), index.checked_sub(1));
    }
    assert_eq!(range(2_000_000), Some(7));
    for bad in [i64::MIN, 0, 1_999_999, i64::MAX] {
        assert_eq!(range(bad), None);
    }
}

pub(super) fn off(zone_range: [Option<(u8, u8)>; 2]) -> Snapshot {
    Snapshot { gate_low: [true; 2], relay_zero_low: [true; 2], iq_disabled: true, zone_range }
}

#[test]
fn fixed_selection_rejects_high_selected_zone_and_changed_peer_zone() {
    let bytes = fixture().map(|r| stream(&[r]));
    for (channel, selected) in [(G1, 0), (G2, 1)] {
        let c = carrier(channel);
        let select = |a, b| c.fixed_range(200_000_000, 0, true, a, b, inputs(channel, &bytes));
        let low = off([Some((0, 3)); 2]);
        let mut high = low;
        high.zone_range[selected] = Some((1, 3));
        assert_eq!(select(high, high), None);
        let mut peer_high = low;
        peer_high.zone_range[1 - selected] = Some((1, 3));
        assert_eq!(select(low, peer_high), None);
        assert_eq!(select(peer_high, low), None);
        assert_eq!(select(peer_high, peer_high).unwrap().zone_range, (0, 3));
    }
}

#[test]
fn fixed_selection_requires_both_outputs_off_and_an_unchanged_peer() {
    let bytes = fixture().map(|r| stream(&[r]));
    for (channel, selected) in [(G1, 0), (G2, 1)] {
        let c = carrier(channel);
        let data = inputs(channel, &bytes);
        let select = |a, b| c.fixed_range(200_000_000, 0, true, a, b, data);
        let mut known = off([Some((0, 6)); 2]);
        known.zone_range[selected] = Some((0, 3));
        let wanted = Selection {
            channel,
            zone_range: (0, 3),
            ths: false,
            range_relays: [true, false, false, false],
            level: Level { multiplier: 0xa3d6, offset: 0x0488_1000 },
        };
        assert_eq!(select(known, known), Some(wanted));
        let reject = |bad| {
            assert_eq!(select(bad, known), None);
            assert_eq!(select(known, bad), None);
            assert_eq!(select(bad, bad), None);
        };
        reject(Snapshot { iq_disabled: false, ..known });
        for i in 0..2 {
            let mut gate = known;
            gate.gate_low[i] = false;
            reject(gate);
            let mut relay = known;
            relay.relay_zero_low[i] = false;
            reject(relay);
            for invalid in [None, Some((0, 8)), Some((1, 7)), Some((2, 3))] {
                let mut missing = known;
                missing.zone_range[i] = invalid;
                reject(missing);
            }
        }
        let mut changed = known;
        changed.zone_range[1 - selected] = Some((0, 7));
        assert_eq!(select(known, changed), None);
        assert_eq!(select(changed, known), None);
        assert!(select(changed, changed).is_some());
        reject(off([Some((0, 6)); 2]));
    }
}

#[test]
fn a_range_match_alone_cannot_supply_a_selection() {
    let bytes = fixture().map(|r| stream(&[r]));
    let known = off([Some((0, 3)); 2]);
    for channel in [G1, G2] {
        let c = carrier(channel);
        let mut data = inputs(channel, &bytes);
        for (amplitude, offset, high_z) in [
            (199_999_999, 0, true),
            (200_000_001, 0, true),
            (200_000_000, 0, false),
            (200_000_000, -1, true),
            (200_000_000, 1, true),
        ] {
            assert_eq!(c.fixed_range(amplitude, offset, high_z, known, known, data), None);
        }
        data[2].bytes = &[];
        assert_eq!(c.fixed_range(200_000_000, 0, true, known, known, data), None);
    }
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
