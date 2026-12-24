// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! One inhibited transaction over synthetic observations (docs/protocols/mho-acquisition.md, section 9.5).

use super::{Channel, Selection, Snapshot, Stream};
use crate::mho::afg_sine::{Carrier, Sine, Tier};

// Host labels. The controller supplies no session number. The observer must account for the parser,
// queues and wire independently and retire the writer generation on any break in exclusion.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Generation {
    attempt: u64,
    writer: u64,
    session: u64,
    clock: u64,
    link: u64,
}

#[derive(Clone, Copy)]
struct Capture {
    clock_at_link_start: u64,
    initial_config: bool,
    cycles_before_request: u32,
    cycles_since_post: u32,
    subclass: Option<u32>,
    control: u32,
    indirect_status: Option<u32>,
}

impl Capture {
    fn synchronized(self, clock: u64) -> bool {
        const FLAGS: u32 = (1 << 16) | 1;
        // Completed (30, assumed), started (29), read (31) and the address 0x038.
        const READ: u32 = (7 << 29) | 0xfff;
        self.clock_at_link_start == clock
            && self.initial_config
            && self.cycles_before_request >= 60
            && self.cycles_since_post >= 10
            && self.subclass == Some(1)
            && self.control & READ == 0xe000_0038
            && self.indirect_status.is_some_and(|word| word & FLAGS == FLAGS)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Words {
    channel: Channel,
    step: [u32; 2],
    phase: u32,
    multiplier: u32,
    offset: u32,
    gains: [u32; 2],    // carrier, modulation
    controls: [u32; 3], // noise, modulation, square
}

#[derive(Clone, Copy)]
enum Observation<'a> {
    Start { partial_bytes: usize, queued: usize, wire_idle: bool },
    Link(Capture),
    Period(Channel, &'a [u32]),
    Finish(Words),
    Cancel,
}

#[derive(Clone, Copy)]
struct Frame<'a> {
    tick: u64,
    // Unknown session, lost exclusion or a fault invalidates the entire observation.
    generation: Option<Generation>,
    outputs: Snapshot,
    mode: Option<u32>,
    shadow: Option<u32>,
    peer: Option<(Words, &'a [u32])>,
    observation: Observation<'a>,
}

#[derive(Clone, Copy)]
struct Setting<'a> {
    request: Sine,
    calibration: [Stream<'a>; 3],
}

impl Setting<'_> {
    fn expected(self, tier: Option<Tier>, before: Snapshot, after: Snapshot) -> Option<(Carrier, Selection, Words)> {
        let carrier = self.request.carrier(tier)?;
        let selected = carrier.fixed_range(200_000_000, 0, true, before, after, self.calibration)?;
        let words = Words {
            channel: self.request.channel,
            step: [carrier.step_low, carrier.step_high],
            phase: carrier.phase,
            multiplier: selected.level.multiplier,
            offset: selected.level.offset,
            gains: [0x7fff, 0],
            controls: [0; 3],
        };
        Some((carrier, selected, words))
    }
}

// Consumed even on failure. No partial result survives a missing step, cancellation or stale completion.
struct Attempt<'a> {
    generation: Generation,
    start: u64,
    deadline: u64,
    tier: Option<Tier>,
    selected: Setting<'a>,
    peer: Setting<'a>,
}

impl Attempt<'_> {
    fn check(self, frames: &[Frame<'_>]) -> Option<Selection> {
        let [first, link, table, last] = frames else { return None };
        if self.peer.request.channel == self.selected.request.channel {
            return None;
        }
        // Calculated, not taken from the first frame: a link set-up may already have cleared G2's level.
        let (peer, _, peer_words) = self.peer.expected(self.tier, first.outputs, last.outputs)?;
        let mut previous = self.start;
        for frame in frames {
            if frame.tick <= previous
                || frame.tick >= self.deadline
                || frame.generation != Some(self.generation)
                || frame.outputs != first.outputs
                || frame.peer != Some((peer_words, &peer.period[..]))
                || frame.mode != Some(0x10000)
                || frame.shadow != frame.mode
            {
                return None;
            }
            previous = frame.tick;
        }
        use Observation::*;
        let (
            Start { partial_bytes: 0, queued: 0, wire_idle: true },
            Link(status),
            Period(channel, samples),
            Finish(words),
        ) = (first.observation, link.observation, table.observation, last.observation)
        else {
            return None;
        };
        if !status.synchronized(self.generation.clock) || channel != self.selected.request.channel {
            return None;
        }
        let (carrier, selected, expected) = self.selected.expected(self.tier, first.outputs, last.outputs)?;
        (samples == carrier.period && words == expected).then_some(selected)
    }
}

mod tests;
