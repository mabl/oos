// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ordinary acquisition mode and its timing parameters.

use super::*;

impl<I: Io> Seq<'_, I> {
    pub(super) fn configure_mode(&mut self, v: &View, lane_max: u64) {
        let code = if v.peak() {
            peak_delay_code(v.rate, self.s.pair())
        } else if self.s.pair() && v.rate == 250_000_000 {
            7
        } else {
            delay_code(v.rate)
        };
        let enable = if code != 0 { spu::ACQUISITION_DELAY_ENABLE } else { 0 };
        let code_field = (code & spu::ACQUISITION_DELAY_CODE) << spu::ACQUISITION_DELAY_SHIFT;
        self.s.s1328 = (self.s.s1328 & spu::ACQUISITION_DELAY_KEEP) | enable | code_field;
        self.w(spu::ACQUISITION_DELAY, self.s.s1328);
        // The covered ceiling is below both lane maxima; every admitted Peak view sets bit 1.
        let mode = match v.processing {
            Processing::Peak if v.rate < lane_max => spu::PEAK,
            Processing::Average(_) => spu::AVERAGE,
            _ => 0,
        };
        let count = v.processing.average_count().unwrap_or(AVERAGE_COUNT);
        self.w1004((self.s.s1004 & !(spu::MODE_UNNAMED | spu::PEAK | spu::AVERAGE)) | mode);
        self.w(spu::AVERAGE_PARAMETER, count.wrapping_sub(1).max(1));
        self.w(spu::AVERAGE_COMPANION_WORD, AVERAGE_COMPANION);
        let compensation = if mode == spu::AVERAGE {
            spu::PRE_SAMPLE_COMPENSATION_AVERAGE
        } else {
            spu::PRE_SAMPLE_COMPENSATION_NORMAL
        };
        self.w(spu::PRE_SAMPLE_COMPENSATION, compensation);
    }

    pub(super) fn average_window(&mut self, v: &View, address: u32) {
        if v.processing.average_count().is_some() {
            let aggregate_start = v.memory_start * self.s.lanes();
            let half_burst = BURST_POINTS / 2;
            let q = (aggregate_start / half_burst) & !3;
            self.w(address, (q << 8) | ((aggregate_start - q * half_burst) & 0xff));
        }
    }

    pub(super) fn clear_average(&mut self) {
        self.w(spu::AVERAGE_CLEAR, 1);
        self.w(spu::AVERAGE_CLEAR, 0);
    }
}

impl Scope {
    /// End the acquisition session, clearing an active Average after the full stop.
    /// Capture rearm and indexed playback use the internal stop without the Average clear.
    pub fn stop(&mut self, io: &mut impl Io) {
        self.with(io, |s| {
            s.stop();
            if s.s.s1004 & spu::AVERAGE != 0 {
                s.clear_average();
            }
        });
    }

    /// Reset the FPGA accumulator at a state boundary, never on a RUN-only rearm.
    pub fn clear_average(&mut self, io: &mut impl Io) {
        self.with(io, |s| s.clear_average());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::first_frame::tests::{writes_to, Board};

    #[test]
    fn average_programs_count_allocation_and_alignment_in_both_lane_modes() {
        let h = Horizontal { depth: 10_000_000, timebase_fs: 5_000_000_000_000, ..FIRST_HORIZONTAL };
        let w = (wpu(1.0), Band::Full);
        for (pair, allocation, alignment) in [(false, 1 << 20, 0x01c9_c038), (true, 1 << 21, 0x0393_8430)] {
            let mut io = Board::default();
            let mut scope = Scope { shape: test_shape(pair, SingleChannel::Ch4), ..Scope::default() };
            let mode = Processing::Average(65536);
            let v = scope.horizontal_for_mode(&mut io, (&h, mode), w, pair.then_some(w), Sweep::Normal).unwrap();
            assert_eq!(v.q, allocation);
            assert_eq!(writes_to(&io, 0x1110), [alignment]);
            assert_eq!(writes_to(&io, 0x1114), [alignment]);
            assert_eq!(writes_to(&io, 0x10b0), [65535]);
            assert_eq!(writes_to(&io, 0x1148), [0xc0]);
            assert_eq!(writes_to(&io, 0x404c), [10]);
            assert!(view_for_mode(&h, pair, Processing::Average(3)).is_err());
        }
    }
}
