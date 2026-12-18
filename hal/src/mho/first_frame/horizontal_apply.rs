// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Horizontal changes with the ADC input routing already programmed.

use super::*;

impl Scope {
    pub(super) fn horizontal_for_mode(
        &mut self,
        io: &mut impl Io,
        request: (&Horizontal, Processing),
        first: Wave,
        second: Option<Wave>,
        sweep: Sweep,
    ) -> Result<View, String> {
        self.horizontal_with_stray(io, request, first, second, sweep, None)
    }

    pub(super) fn horizontal_with_stray(
        &mut self,
        io: &mut impl Io,
        (h, processing): (&Horizontal, Processing),
        first: Wave,
        second: Option<Wave>,
        sweep: Sweep,
        calibration: Option<(&StrayTable, Vertical)>,
    ) -> Result<View, String> {
        if self.lanes() == 4 || self.pair() != second.is_some() {
            return Err("waveform settings do not match the capture mask".into());
        }
        // the 1 GSa/s cell only with the Stray table to apply it
        let v = self.shape.view(h, processing, RateCells { high: calibration.is_some() })?;
        let stray = match calibration {
            Some((table, vertical)) if vertical.band == first.1 => {
                single_stray(&v, self.channel(), vertical, Some(table))?
            }
            _ if v.rate == SINGLE_HIGH_RATE => {
                return Err("1 GSa/s requires the 20 MHz calibration and Stray table".into())
            }
            _ => None,
        };
        check_before(&self.fpga, &[])?;
        let inversion = (self.s1004 & spu::INVERSION) >> spu::INVERSION_SHIFT;
        self.with(io, |q| {
            q.configure_view(&v, [Some(first), second, None, None], inversion, stray.as_ref());
            q.scu(sweep, v.h.timebase_fs);
        });
        Ok(v)
    }
}
