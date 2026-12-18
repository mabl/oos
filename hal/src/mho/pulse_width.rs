// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Checked pulse-width limits for the MHO900 trigger unit.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PulsePolarity {
    Positive,
    Negative,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PulseWhen {
    Greater,
    Less,
    Within,
}

/// A checked analog pulse request, compared in the encoded TPU units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pulse {
    polarity: PulsePolarity,
    selector: u32,
    times: [u32; 3],
}

impl Pulse {
    /// Bounds in femtoseconds, lower then upper, including the inactive bound.
    pub fn new(polarity: PulsePolarity, when: PulseWhen, (lower, upper): (i64, i64)) -> Result<Self, &'static str> {
        const NS: i64 = 1_000_000;
        const STEP: i64 = NS / 4;
        const MAX: i64 = 10_000_000_000_000_000;
        if !(NS..=MAX).contains(&lower) || !(NS..=MAX).contains(&upper) {
            return Err("pulse width outside 1 ns to 10 s");
        }
        // The CPU rounds API widths up to 250 ps, then adds half a nanosecond before truncating to ns.
        // These are word units, not an assertion about the FPGA's measuring clock.
        let quarter = |t: i64| (t + STEP - 1) / STEP * STEP;
        let (lo, hi) = (quarter(lower), quarter(upper));
        let (selector, lo, hi) = match when {
            PulseWhen::Greater => (0, lo, hi.max((lo + STEP).min(MAX))),
            PulseWhen::Less => (1, lo.min((hi - STEP).max(NS)), hi),
            PulseWhen::Within if lower < upper => (2, lo, hi),
            PulseWhen::Within => return Err("pulse lower width must be less than upper width"),
        };
        let ticks = |t: i64| ((t + NS / 2) / NS) as u64;
        let (lo, hi) = (ticks(lo), ticks(hi));
        if selector == 2 && lo >= hi {
            return Err("pulse range must have distinct limits in the TPU's 1 ns units");
        }
        let times = [lo as u32, hi as u32, ((lo >> 32) | ((hi >> 32) << 16)) as u32];
        Ok(Self { polarity, selector, times })
    }

    /// The polarity, event selector, and event timing words (two low words, then packed high halves).
    pub fn parts(self) -> (PulsePolarity, u32, [u32; 3]) {
        (self.polarity, self.selector, self.times)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_width_words_use_a_quarter_ns_ceiling_then_round_to_ns() {
        let pulse = |w, a, b| Pulse::new(PulsePolarity::Positive, w, (a, b));
        assert_eq!(
            pulse(PulseWhen::Greater, 1_250_000, 2_000_000_000).unwrap().parts(),
            (PulsePolarity::Positive, 0, [1, 2000, 0])
        );
        assert_eq!(pulse(PulseWhen::Greater, 1_250_001, 2_000_000_000).unwrap().times, [2, 2000, 0]);
        assert_eq!(
            pulse(PulseWhen::Less, 1_000_000_000, 10_000_000_000_000_000).unwrap().times,
            [1000, 0x540b_e400, 0x20000]
        );
        assert_eq!(pulse(PulseWhen::Within, 450_000_000_000, 550_000_000_000).unwrap().times, [450000, 550000, 0]);
        assert_eq!(pulse(PulseWhen::Greater, 1_250_000, 1_000_000).unwrap().times, [1, 2, 0]);
        assert_eq!(pulse(PulseWhen::Less, 2_000_000, 1_500_000).unwrap().times, [1, 2, 0]);
        assert!(pulse(PulseWhen::Within, 1_000_000, 1_250_000).is_err());
        assert!(pulse(PulseWhen::Within, 2_000_000, 1_000_000).is_err());
        assert!(pulse(PulseWhen::Less, 1_000_000, 999_999).is_err());
        assert!(pulse(PulseWhen::Greater, i64::MAX, 2_000_000).is_err());
    }
}
