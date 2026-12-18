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
        let mode = if v.peak() && v.rate < lane_max { spu::PEAK } else { 0 };
        self.w1004((self.s.s1004 & !(spu::MODE_UNNAMED | spu::PEAK | spu::AVERAGE)) | mode);
        self.w(spu::AVERAGE_PARAMETER, AVERAGE_COUNT.wrapping_sub(1).max(1));
        self.w(spu::AVERAGE_COMPANION_WORD, AVERAGE_COMPANION);
        self.w(spu::PRE_SAMPLE_COMPENSATION, spu::PRE_SAMPLE_COMPENSATION_NORMAL);
    }
}
