// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own start's edge filter selection and calibrated comparator levels.

use super::{level_limits, noise_delta, on_grid, trig, Io, Scope, Seq, Settings, NOISE_OFF_DIV};

/// Which stock comparator limit changed the requested integral code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelClip {
    Low,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelCode {
    pub word: u32,
    pub clip: Option<LevelClip>,
}

/// Quantize as stock does, but report when its clamp changes the code.
pub fn level_code(nv: i64, scale: i64, gain: f64) -> LevelCode {
    let code = (32768.0 + ((nv as f64 * 7500.0) / scale as f64) / gain) as u32;
    let clip = match code {
        0 => Some(LevelClip::Low),
        65535.. => Some(LevelClip::High),
        _ => None,
    };
    LevelCode { word: code.clamp(1, 65534), clip }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComparatorLevels {
    pub lower: LevelCode,
    pub centre: LevelCode,
    pub upper: LevelCode,
}

impl ComparatorLevels {
    pub fn clipped(self) -> bool {
        [self.lower, self.centre, self.upper].iter().any(|c| c.clip.is_some())
    }

    /// Bank A direction 1, bank B direction 0, as in the stock edge words.
    pub fn words(self) -> (u32, u32) {
        (self.centre.word | self.lower.word << 16, self.upper.word | self.centre.word << 16)
    }
}

/// The three comparator codes at `centre` with hysteresis `delta`.
pub fn level_words(centre: i64, delta: i64, scale: i64, gain: f64) -> ComparatorLevels {
    let c = |nv| level_code(nv, scale, gain);
    ComparatorLevels { lower: c(centre.wrapping_sub(delta)), centre: c(centre), upper: c(centre.wrapping_add(delta)) }
}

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

    /// Report clipping separately from the voltage-window check; retain the stock words even when clipped.
    pub fn levels(self, s: &Settings, gain: f64) -> ComparatorLevels {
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
    pub(super) fn force(&mut self, io: &mut impl Io) {
        self.with(io, |q| {
            q.s.s205c |= trig::FORCE;
            q.w(trig::MODE, q.s.s205c);
            q.s.s205c &= !trig::FORCE;
            q.w(trig::MODE, q.s.s205c);
        });
    }

    /// Change the edge filter with nothing armed, using the validated setting of the active source and its effective
    /// waveform gain. Coupling changes program bypass and IIR; either change recomputes both comparator words.
    pub(super) fn set_edge_filter(&mut self, io: &mut impl Io, filter: EdgeFilter, settings: &Settings, gain: f64) {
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
            let (a, b) = filter.levels(settings, gain).words();
            q.levels(a, b);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::first_frame::{Sweep, FIRST};

    #[test]
    fn clipping_is_distinct_from_the_endpoint_word() {
        let scale = 75_000_000; // 10,000 nV per code at gain 1
        let offset = 5_000_000;
        for coupling in [EdgeCoupling::Dc, EdgeCoupling::Ac] {
            for noise_reject in [false, true] {
                let filter = EdgeFilter { coupling, noise_reject };
                let result = |centre| {
                    let settings = Settings {
                        offset_nv: offset,
                        level_nv: centre - if coupling == EdgeCoupling::Dc { offset } else { 0 },
                        sweep: Sweep::Auto,
                        vertical: super::super::Vertical { scale_nv: scale, ..FIRST },
                    };
                    filter.levels(&settings, 1.0)
                };
                let d = noise_delta(scale, filter.width(scale));
                for (word, sign, clip) in [(1, -1, LevelClip::Low), (65534, 1, LevelClip::High)] {
                    let centre_end = (i64::from(word) - 32768) * 10_000;
                    let saturated = LevelCode { word, clip: Some(clip) };
                    let in_range = LevelCode { word, clip: None };
                    assert_eq!(result(centre_end).centre, in_range);
                    assert_eq!(result(centre_end + sign * 10_000).centre, saturated);
                    let near = centre_end - sign * d;
                    let threshold = |r: ComparatorLevels| if sign < 0 { r.lower } else { r.upper };
                    assert_eq!(threshold(result(near)), in_range);
                    assert!(!result(near).clipped());
                    let next = result(near + sign * 10_000);
                    assert_eq!(next.centre.clip, None);
                    assert_eq!(threshold(next), saturated);
                    assert!(next.clipped());
                }
            }
        }
    }
}
