// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Physical inputs, the wire frame and the comparator source of an acquisition.

use super::{trig, LANES};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnalogChannel {
    #[default]
    Ch1,
    Ch2,
    Ch3,
    Ch4,
}

impl AnalogChannel {
    pub fn from_index(index: usize) -> Result<Self, String> {
        [Self::Ch1, Self::Ch2, Self::Ch3, Self::Ch4].get(index).copied().ok_or("not an analog channel".into())
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn mask(self) -> u32 {
        1 << self.index()
    }

    pub(super) fn comparator_a(self) -> u32 {
        trig::LEVEL_A[self.index()]
    }
}

/// The layouts admitted by the own acquisition path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquisitionShape {
    Single(AnalogChannel),
}

impl Default for AcquisitionShape {
    fn default() -> Self {
        super::super::start_inputs::FALLBACK
    }
}

impl AcquisitionShape {
    /// Validate the requested capture mask and comparator as one selection.
    pub fn from_mask(mask: u32, trigger: AnalogChannel) -> Result<Self, &'static str> {
        if mask & !0xf != 0 || mask & trigger.mask() == 0 {
            return Err("the trigger source must be in the analog capture mask");
        }
        Ok(match mask.count_ones() {
            1 => Self::Single(trigger),
            _ => return Err("unsupported capture mask"),
        })
    }

    pub fn trigger(self) -> AnalogChannel {
        match self {
            Self::Single(ch) => ch,
        }
    }

    pub fn mask(self) -> u32 {
        match self {
            Self::Single(ch) => ch.mask(),
        }
    }

    pub fn lanes(self) -> u32 {
        match self {
            Self::Single(_) => LANES,
        }
    }

    pub fn physical_input(self, lane: usize) -> Option<AnalogChannel> {
        match self {
            Self::Single(ch) => (lane == 0).then_some(ch),
        }
    }

    pub fn active(self) -> impl Iterator<Item = (usize, AnalogChannel)> {
        (0..self.lanes() as usize).filter_map(move |i| self.physical_input(i).map(|ch| (i, ch)))
    }
}
