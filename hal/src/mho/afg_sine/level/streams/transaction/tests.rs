// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::super::tests::{fixture, inputs, off, row, stream};
use super::*;
use crate::mho::afg_sine::tests::reference;
use Channel::*;
use Observation::*;

const CURRENT: Generation = Generation { attempt: 9, writer: 2, session: 11, clock: 8, link: 13 };
const STATUS: Capture = Capture {
    clock_at_link_start: 8,
    initial_config: true,
    cycles_before_request: 60,
    cycles_since_post: 10,
    subclass: Some(1),
    control: 0xe000_0038,
    indirect_status: Some(0x10001),
};

fn other(channel: Channel) -> Channel {
    if channel == G1 {
        G2
    } else {
        G1
    }
}

// The peer runs at 1 kHz with its own records: a factor of 15/16 there and a bias of 10 mV.
fn peer_bytes() -> [Vec<u8>; 3] {
    let [ac, ..] = fixture();
    [ac, row([0.0, 1e9], [0.9375, 0.0]), row([0.0; 2], [1.0, 10e6])].map(|r| stream(&[r]))
}

fn attempt<'a>(channel: Channel, bytes: &'a [Vec<u8>; 3], peer: &'a [Vec<u8>; 3]) -> Attempt<'a> {
    let setting = |channel, frequency_uhz, bytes| Setting {
        request: Sine { channel, frequency_uhz, phase_mdeg: 0 },
        calibration: inputs(channel, bytes),
    };
    Attempt {
        generation: CURRENT,
        start: 100,
        deadline: 150,
        tier: Some(Tier::Mhz50),
        selected: setting(channel, 100_000_000_000, bytes),
        peer: setting(other(channel), 1_000_000_000, peer),
    }
}

fn period() -> Vec<u32> {
    (0..8192)
        .map(|i| {
            let [a, b] = reference(2 * i).to_le_bytes();
            let [c, d] = reference(2 * i + 1).to_le_bytes();
            u32::from_le_bytes([a, b, c, d])
        })
        .collect()
}

fn words(channel: Channel) -> Words {
    Words {
        channel,
        step: [0xb717_58e2, 0xd1],
        phase: 0,
        multiplier: 0xa3d6,
        offset: 0x0488_1000,
        gains: [0x7fff, 0],
        controls: [0; 3],
    }
}

// Each differs from a plain sine in one field, for the selected channel and for the peer.
fn wrong(w: Words) -> [Words; 15] {
    [
        Words { channel: other(w.channel), ..w },
        Words { step: [w.step[1], w.step[0]], ..w },
        Words { phase: 1, ..w },
        Words { multiplier: 0, ..w },
        Words { offset: 0x3fff_3fff, ..w },
        Words { gains: [0, 0x7fff], ..w }, // Carrier off, table not yet in use.
        Words { gains: [0, 0], ..w },
        Words { gains: [0x7fff, 1], ..w },
        Words { controls: [1, 0, 0], ..w },
        Words { controls: [0, 1, 0], ..w },
        Words { controls: [0, 0, 1], ..w },
        // Enable bits clear, other bits left over.
        Words { controls: [2, 0, 0], ..w },
        Words { controls: [0, 8, 0], ..w },
        Words { controls: [0, 1 << 10, 0], ..w },
        Words { controls: [0, 0, 2], ..w },
    ]
}

fn trace(channel: Channel, samples: &[u32]) -> [Frame<'_>; 4] {
    let peer = Words { step: [0x18de_f416, 2], multiplier: 0x9999, offset: 0x048d_1000, ..words(other(channel)) };
    let events = [
        Start { partial_bytes: 0, queued: 0, wire_idle: true },
        Link(STATUS),
        Period(channel, samples),
        Finish(words(channel)),
    ];
    std::array::from_fn(|i| Frame {
        tick: 110 + 10 * i as u64,
        generation: Some(CURRENT),
        outputs: off([Some((0, 3)); 2]),
        mode: Some(0x10000),
        shadow: Some(0x10000),
        peer: Some((peer, samples)),
        observation: events[i],
    })
}

#[test]
fn both_directions_require_the_entire_period_and_calibrated_words() {
    let samples = period();
    let mut broken = samples.clone();
    broken[8191] ^= 1 << 31;
    for channel in [G1, G2] {
        let mut bytes = fixture().map(|r| stream(&[r]));
        let mut f = trace(channel, &samples);
        assert_eq!(attempt(channel, &bytes, &peer_bytes()).check(&f).unwrap().channel, channel);
        for event in [Period(channel, &samples[..8191]), Period(channel, &broken), Period(other(channel), &samples)] {
            f[2].observation = event;
            assert_eq!(attempt(channel, &bytes, &peer_bytes()).check(&f), None);
        }
        f[2].observation = Period(channel, &samples);
        let words = words(channel);
        for bad in wrong(words) {
            f[3].observation = Finish(bad);
            assert_eq!(attempt(channel, &bytes, &peer_bytes()).check(&f), None, "{:?} {:?}", bad.gains, bad.controls);
        }
        // Change just the low-frequency correction. The old completion no longer fits.
        bytes[1][29..37].copy_from_slice(&0.875_f64.to_le_bytes());
        f[3].observation = Finish(words);
        assert_eq!(attempt(channel, &bytes, &peer_bytes()).check(&f), None);
        f[3].observation = Finish(Words { multiplier: 0x9999, ..words });
        assert!(attempt(channel, &bytes, &peer_bytes()).check(&f).is_some());
    }
}

#[test]
fn sync_requires_a_current_indirect_capture_after_clock_and_reset() {
    let bytes = fixture().map(|r| stream(&[r]));
    let samples = period();
    let mut f = trace(G2, &samples);
    // Bits without a known meaning are ignored in both words.
    f[1].observation = Link(Capture { control: 0xe000_1038, indirect_status: Some(0x10003), ..STATUS });
    assert!(attempt(G2, &bytes, &peer_bytes()).check(&f).is_some());
    for bad in [
        Capture { indirect_status: None, ..STATUS },
        Capture { indirect_status: Some(0), ..STATUS },
        Capture { indirect_status: Some(1), ..STATUS },
        Capture { indirect_status: Some(1 << 16), ..STATUS },
        Capture { subclass: None, ..STATUS },
        Capture { subclass: Some(2), ..STATUS },
        Capture { initial_config: false, ..STATUS },
        Capture { cycles_before_request: 59, ..STATUS },
        Capture { cycles_since_post: 9, ..STATUS },
        Capture { control: 0xe000_002c, ..STATUS }, // another address
        Capture { control: 0xe000_0039, ..STATUS }, // not the word requested
        Capture { control: 0x6000_0038, ..STATUS }, // a write
        Capture { control: 0xc000_0038, ..STATUS }, // not started, completion left from before
        Capture { control: 0xa000_0038, ..STATUS }, // not completed
        Capture { clock_at_link_start: 7, ..STATUS },
    ] {
        f[1].observation = Link(bad);
        assert_eq!(attempt(G2, &bytes, &peer_bytes()).check(&f), None);
    }
}

#[test]
fn a_clean_link_cannot_date_the_controller_or_restore_exclusion() {
    let bytes = fixture().map(|r| stream(&[r]));
    let samples = period();
    let good = trace(G1, &samples);
    let check = |frames: &[Frame<'_>]| attempt(G1, &bytes, &peer_bytes()).check(frames);
    for event in [
        Start { partial_bytes: 1, queued: 0, wire_idle: true },
        Start { partial_bytes: 0, queued: 1, wire_idle: true },
        Start { partial_bytes: 0, queued: 0, wire_idle: false },
    ] {
        let mut f = good;
        f[0].observation = event;
        assert_eq!(check(&f), None);
    }
    for i in 0..4 {
        for generation in [
            None,
            Some(Generation { attempt: 8, ..CURRENT }),
            Some(Generation { writer: 3, ..CURRENT }),
            Some(Generation { session: 10, ..CURRENT }),
            Some(Generation { clock: 9, ..CURRENT }),
            Some(Generation { link: 14, ..CURRENT }),
        ] {
            let mut f = good;
            f[i].generation = generation;
            assert_eq!(check(&f), None);
        }
        assert_eq!(check(&good[..i]), None);
        let mut f = good;
        f[i].observation = Cancel;
        assert_eq!(check(&f), None);
        let mut f = good;
        f[i].tick -= 10;
        assert_eq!(check(&f), None);
        // A cancellation between two steps or after the last one also discards the result.
        let mut f = good.to_vec();
        f.insert(i + 1, Frame { tick: good[i].tick + 1, observation: Cancel, ..good[i] });
        assert_eq!(check(&f), None);
    }
}

#[test]
fn a_late_or_replayed_completion_cannot_finish_an_attempt() {
    let bytes = fixture().map(|r| stream(&[r]));
    let samples = period();
    let good = trace(G1, &samples);
    let check = |frames: &[Frame<'_>]| attempt(G1, &bytes, &peer_bytes()).check(frames);
    let mut late = good;
    late[3].tick = 149;
    assert!(check(&late).is_some());
    late[3].tick = 150;
    assert_eq!(check(&late), None);
    let mut repeated = good.to_vec();
    repeated.push(Frame { tick: 141, ..good[3] });
    assert_eq!(check(&repeated), None);
    let mut reordered = good;
    reordered[1].observation = good[2].observation;
    reordered[2].observation = good[1].observation;
    assert_eq!(check(&reordered), None);
    // Same settings, generation of the owner and deadline. Only the attempt changed.
    let peer = peer_bytes();
    let mut next = attempt(G1, &bytes, &peer);
    next.generation.attempt += 1;
    let mut mixed = good;
    for frame in &mut mixed[..3] {
        frame.generation = Some(next.generation);
    }
    assert_eq!(next.check(&mixed), None);
}

#[test]
fn a_peer_already_lost_at_the_first_observation_is_not_a_baseline() {
    let bytes = fixture().map(|r| stream(&[r]));
    let samples = period();
    let mut changed = samples.clone();
    changed[4096] ^= 1;
    for channel in [G1, G2] {
        let good = trace(channel, &samples);
        let (words, _) = good[0].peer.unwrap();
        for (bad, table) in wrong(words).map(|w| (w, &samples)).into_iter().chain([(words, &changed)]) {
            let steady = good.map(|f| Frame { peer: Some((bad, table)), ..f });
            let found = attempt(channel, &bytes, &peer_bytes()).check(&steady);
            assert_eq!(found, None, "{:?} {:?}", bad.gains, bad.controls);
        }
    }
}

#[test]
fn a_steady_unsafe_or_reset_state_is_not_a_baseline() {
    let bytes = fixture().map(|r| stream(&[r]));
    let samples = period();
    let peer = peer_bytes();
    for channel in [G1, G2] {
        let good = trace(channel, &samples);
        let reject = |change: &dyn Fn(&mut Frame<'_>)| {
            let mut f = good;
            f.iter_mut().for_each(change);
            assert_eq!(attempt(channel, &bytes, &peer).check(&f), None);
        };
        reject(&|f| f.outputs.iq_disabled = false);
        reject(&|f| (f.mode, f.shadow) = (Some(0), Some(0)));
        reject(&|f| (f.mode, f.shadow) = (None, None));
        for i in 0..2 {
            reject(&|f| f.outputs.gate_low[i] = false);
            reject(&|f| f.outputs.relay_zero_low[i] = false);
            for state in [None, Some((0, 6)), Some((1, 3))] {
                reject(&|f| f.outputs.zone_range[i] = state);
            }
        }
        // One channel cannot stand in for its own peer.
        let mut same = attempt(channel, &bytes, &peer);
        same.peer = same.selected;
        let own = Some((words(channel), &samples[..]));
        assert_eq!(same.check(&good.map(|f| Frame { peer: own, ..f })), None);
    }
}

#[test]
fn even_a_transient_change_invalidates_the_pair() {
    let bytes = fixture().map(|r| stream(&[r]));
    let samples = period();
    let mut changed = samples.clone();
    changed[0] ^= 1;
    for (channel, peer) in [(G1, 1), (G2, 0)] {
        let good = trace(channel, &samples);
        let reject = |frame| {
            let mut f = good;
            f[2] = frame;
            assert_eq!(attempt(channel, &bytes, &peer_bytes()).check(&f), None);
        };
        let frame = good[2];
        let (words, _) = frame.peer.unwrap();
        reject(Frame { peer: None, ..frame });
        reject(Frame { peer: Some((words, &changed)), ..frame });
        reject(Frame { peer: Some((Words { multiplier: 0, ..words }, &samples)), ..frame });
        reject(Frame { mode: Some(0), ..frame }); // Shared reset with the old peer field still cached.
        reject(Frame { shadow: None, ..frame });
        reject(Frame { outputs: Snapshot { iq_disabled: false, ..frame.outputs }, ..frame });
        let mut zone = frame;
        zone.outputs.zone_range[peer] = Some((1, 3));
        reject(zone);
        for i in 0..2 {
            let mut gate = frame;
            gate.outputs.gate_low[i] = false;
            reject(gate);
            let mut relay = frame;
            relay.outputs.relay_zero_low[i] = false;
            reject(relay);
        }
    }
}
