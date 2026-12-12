// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own start's edge filter selection and calibrated comparator levels.

use super::{level_limits, level_words, noise_delta, on_grid, trig, Io, Scope, Seq, Settings, NOISE_OFF_DIV};

/// Trigger-path coupling, independent of the front-end coupling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EdgeCoupling {
    #[default]
    Dc,
    Ac,
    LfReject,
    HfReject,
}

impl EdgeCoupling {
    fn comparator_offset(self, offset_nv: i64) -> i64 {
        if self == Self::Ac {
            0
        } else {
            offset_nv
        }
    }

    /// OOS limits the level to 4.5 divisions either side of comparator centre. AC ignores the waveform's offset.
    pub fn level_limits(self, offset_nv: i64, scale_nv: i64) -> (i64, i64) {
        level_limits(self.comparator_offset(offset_nv), scale_nv)
    }

    /// Check the setting before any writes. The offset limit is the calibrated front-end limit, independent of
    /// trigger coupling; the trigger level is checked in comparator coordinates.
    pub fn check(self, s: &Settings, limit_nv: i64) -> Result<(), String> {
        let scale = s.vertical.scale_nv;
        if !on_grid(scale) {
            return Err(format!(
                "the scale {} mV/div is not on the 1 MOhm grid (1 mV/div to 10 V/div)",
                scale as f64 / 1e6
            ));
        }
        if s.offset_nv.unsigned_abs() > limit_nv as u64 {
            return Err(format!("the offset is beyond ±{} mV at {} mV/div", limit_nv / 1_000_000, scale as f64 / 1e6));
        }
        let (lo, hi) = self.level_limits(s.offset_nv, scale);
        if !(lo..=hi).contains(&s.level_nv) {
            if self == Self::Ac {
                return Err(format!("the AC trigger level is outside {} to {} mV", lo as f64 / 1e6, hi as f64 / 1e6));
            }
            return Err(format!(
                "the trigger level is outside {} to {} mV at the offset {} mV (4.5 divisions either side of the screen's \
                 centre)",
                lo as f64 / 1e6,
                hi as f64 / 1e6,
                s.offset_nv as f64 / 1e6
            ));
        }
        Ok(())
    }

    /// Codes in the IIR selector, as the stock system sets them.
    fn selector(self) -> u32 {
        match self {
            Self::Dc => trig::IIR_DC,
            Self::Ac => 3,
            Self::LfReject => 2,
            Self::HfReject => 1,
        }
    }
}

/// The trigger-path settings that affect the analog comparator words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EdgeFilter {
    pub coupling: EdgeCoupling,
    pub noise_reject: bool,
}

impl EdgeFilter {
    /// The stock hysteresis in divisions on the covered 1 MOhm grid. At 1 mV/div the two widths are the same;
    /// at 2 mV/div only the off width differs from the wider scales.
    pub fn width(self, scale_nv: i64) -> f32 {
        match (scale_nv, self.noise_reject) {
            (1_000_000..2_000_000, _) => 1.0,
            (2_000_000, false) => 0.5,
            (_, true) => 0.7,
            (_, false) => NOISE_OFF_DIV,
        }
    }

    pub(super) fn levels(self, s: &Settings, gain: f64) -> (u32, u32) {
        let centre = s.level_nv.wrapping_add(self.coupling.comparator_offset(s.offset_nv));
        let scale = s.vertical.scale_nv;
        level_words(centre, noise_delta(scale, self.width(scale)), scale, gain)
    }
}

impl<I: Io> Seq<'_, I> {
    pub(super) fn edge_bypass(&mut self) {
        let bypass = self.s.edge_filter.coupling != EdgeCoupling::Dc;
        self.s.s205c = (self.s.s205c & !trig::PROCESSING_BYPASS) | (u32::from(bypass) * trig::PROCESSING_BYPASS);
        self.w(trig::MODE, self.s.s205c);
    }

    /// Program the requested source and selector even if the cached coupling is unchanged. Routing writes do not
    /// restore IIR fields; the source can change under the same selector. The coefficient's format and physical
    /// filter response are not established (G-ACQ-27).
    pub(super) fn edge_iir(&mut self) {
        self.s.s208c = (self.s.s208c & trig::IIR_KEEP)
            | trig::iir(self.s.edge_filter.coupling.selector(), self.s.channel().index() as u32, trig::IIR_COEFFICIENT);
        self.w(trig::IIR, self.s.s208c);
    }
}

impl Scope {
    /// Pulse FORCE on the shared mux word, preserving every other bit. The owner calls this on an armed capture.
    /// This does not arm, reset or acknowledge a trigger. The capture still uses its ordinary gate (G-ACQ-29).
    pub fn force(&mut self, io: &mut impl Io) {
        self.with(io, |q| {
            q.s.s205c |= trig::FORCE;
            q.w(trig::MODE, q.s.s205c);
            q.s.s205c &= !trig::FORCE;
            q.w(trig::MODE, q.s.s205c);
        });
    }

    /// Change the edge filter with nothing armed, using the validated setting of the active source and its effective
    /// waveform gain. Coupling changes program bypass and IIR; either change recomputes both comparator words.
    pub fn set_edge_filter(&mut self, io: &mut impl Io, filter: EdgeFilter, settings: &Settings, gain: f64) {
        if self.edge_filter == filter {
            return;
        }
        let coupling_changed = self.edge_filter.coupling != filter.coupling;
        self.with(io, |q| {
            q.s.edge_filter = filter;
            if coupling_changed {
                q.edge_bypass();
                q.edge_iir();
            }
            let (a, b) = filter.levels(settings, gain);
            q.levels(a, b);
        });
    }
}
