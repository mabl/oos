// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! RT688 analog counter (docs/protocols/mho-acquisition.md). Not yet verified on hardware.

use super::{bus::Bus, first_frame::AnalogChannel};

const CONTROL: u32 = 0x2210;
const GATE: u32 = 0x2214;
const REQUEST: u32 = 0x2218;
const RUN: u32 = 1;
const EVENTS: u32 = 2;
const CLEAR: u32 = 4;
const FLAG: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    source: u32,
    events: bool,
    gate_us: u32,
}

impl Config {
    pub fn new(channel: AnalogChannel, events: bool, digits: u32) -> Self {
        let gate_us = match digits {
            3 => 250_000,
            4 => 500_000,
            _ => 1_000_000,
        };
        Self { source: channel.index() as u32 + 1, events, gate_us }
    }

    pub fn interval_us(self) -> u64 {
        u64::from(self.gate_us) + 100_000
    }

    fn control(self) -> u32 {
        self.source << 10 | self.source << 5 | if self.events { EVENTS } else { 0 }
    }

    /// Both selectors use the physical channel. No separate analog enables on this image.
    pub fn configure(self) -> [(u32, u32); 2] {
        [(CONTROL, self.control() | RUN), (GATE, self.gate_us * 250)]
    }

    pub fn clear(self) -> [(u32, u32); 2] {
        [(CONTROL, self.control() | CLEAR), (CONTROL, self.control() | RUN)]
    }

    pub fn stop(self) -> (u32, u32) {
        // Select source code 0. RUN stays set. The effect on counting is unverified.
        (CONTROL, self.source << 10 | RUN)
    }

    /// Interpret the pairs as the first edge's distance from the gate start, the last edge's
    /// distance from the gate end, an edge count and a single period, and the top bit of the last
    /// pair as a new period. These meanings are unverified on hardware. Under them a gated period
    /// needs two edges and a positive span. Reject impossible distances before subtraction. Slow
    /// signals can instead supply a complete period across gates. The 250 ps tick is the unit of
    /// the result, not its resolution.
    pub fn period(self, snapshot: Snapshot) -> Option<f64> {
        let Snapshot([start, end, edges, single]) = snapshot;
        if self.events || single & FLAG == 0 {
            return None;
        }
        let ticks = if start & FLAG != 0 && edges >= 2 {
            let gate = u64::from(self.gate_us) * 4000;
            let span = gate.checked_sub(start & !FLAG)?.checked_sub(end)?;
            if span < edges - 1 {
                return None;
            }
            span as f64 / (edges - 1) as f64
        } else {
            let ticks = single & !FLAG;
            (ticks >= 2_000_000).then_some(ticks as f64)?
        };
        Some(ticks * 250e-12)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot([u64; 4]);

/// One self-clearing strobe. The first reads might straddle the load; accept only two
/// matching copies. An identical result on a later poll cannot confirm a new request.
pub fn snapshot(io: &mut impl Bus) -> Option<Snapshot> {
    io.wr(REQUEST, 1);
    let mut read = || {
        Snapshot(std::array::from_fn(|i| {
            let low = 0x221c + 8 * i as u32;
            u64::from(io.rd(low)) | u64::from(io.rd(low + 4)) << 32
        }))
    };
    let first = read();
    (first == read()).then_some(first)
}

/// Only in Totalize: the live count can carry between the two bus reads. Not every bit of the
/// 64-bit count is verified, in particular the upper bits.
pub fn total(io: &mut impl Bus) -> Option<u64> {
    let high = io.rd(0x2240);
    let low = io.rd(0x223c);
    (high == io.rd(0x2240)).then_some(u64::from(high) << 32 | u64::from(low))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_input_gate_and_mode() {
        for (i, base) in [0x420, 0x840, 0xc60, 0x1080].into_iter().enumerate() {
            for events in [false, true] {
                for (digits, gate) in (3..=7).zip([62_500_000, 125_000_000, 250_000_000, 250_000_000, 250_000_000]) {
                    let c = Config::new(AnalogChannel::from_index(i).unwrap(), events, digits);
                    let word = base + if events { 2 } else { 0 };
                    assert_eq!(c.configure(), [(0x2210, word + 1), (0x2214, gate)]);
                    assert_eq!(c.clear(), [(0x2210, word + 4), (0x2210, word + 1)]);
                    assert_eq!(c.stop(), (0x2210, (base & 0x7c00) + 1));
                    assert_eq!(c.interval_us(), u64::from(gate / 250) + 100_000);
                }
            }
        }
    }

    #[test]
    fn gate_validity_alone_never_confirms_a_period() {
        let c = Config::new(AnalogChannel::Ch2, false, 3);
        let period = |a, b, n, p| c.period(Snapshot([a, b, n, p]));
        assert_eq!(period(FLAG + 1_000_000, 3_000_000, 250, FLAG), Some(0.001));
        assert_eq!(period(FLAG, 0, 250, 4_000_000), None);
        assert_eq!(period(FLAG, 0, 1, FLAG + 2_000_000), Some(0.0005));
        assert_eq!(period(0, 0, 2, FLAG + 1_999_999), None);
        assert_eq!(period(FLAG, u64::MAX, 2, FLAG), None);
        assert_eq!(period(FLAG, 0, u64::MAX, FLAG), None);
        assert_eq!(period(FLAG + 1_000_000_000, 0, 2, FLAG), None);
    }

    struct Port(std::collections::VecDeque<(u32, u32)>);
    impl Bus for Port {
        fn wr(&mut self, offset: u32, value: u32) {
            assert_eq!(self.0.pop_front(), Some((offset, value)));
        }
        fn rd(&mut self, offset: u32) -> u32 {
            let (expected, value) = self.0.pop_front().unwrap();
            assert_eq!(expected, offset);
            value
        }
    }

    #[test]
    fn one_request_and_two_matching_snapshots_or_no_reading() {
        for torn in [false, true] {
            let words = || (0..8).map(|i| (0x221c + i * 4, i));
            let mut io = Port([(0x2218, 1)].into_iter().chain(words()).chain(words()).collect());
            if torn {
                io.0[1].1 += 1;
            }
            let expected = Snapshot([1 << 32, 3 << 32 | 2, 5 << 32 | 4, 7 << 32 | 6]);
            assert_eq!(snapshot(&mut io), (!torn).then_some(expected));
            assert!(io.0.is_empty());
        }
        let count = |high| total(&mut Port([(0x2240, 2), (0x223c, 1), (0x2240, high)].into()));
        assert_eq!(count(2), Some(2 << 32 | 1));
        assert_eq!(count(3), None);
    }
}
