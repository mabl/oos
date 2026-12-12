// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Physical inputs, the wire frame and the comparator source of an acquisition.

use super::{trig, LaneMode};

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

/// The two physical inputs in acquisition order. The selector numbers are
/// independent of the wire lane count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PairInputs {
    Ch1Ch2 = 4,
    Ch1Ch3,
    Ch1Ch4,
    Ch2Ch3,
    Ch2Ch4,
    Ch3Ch4,
}

impl PairInputs {
    pub fn from_mask(mask: u32) -> Option<Self> {
        Some(match mask {
            3 => Self::Ch1Ch2,
            5 => Self::Ch1Ch3,
            9 => Self::Ch1Ch4,
            6 => Self::Ch2Ch3,
            10 => Self::Ch2Ch4,
            12 => Self::Ch3Ch4,
            _ => return None,
        })
    }

    pub fn selector(self) -> usize {
        self as usize
    }

    pub fn channels(self) -> [AnalogChannel; 2] {
        use AnalogChannel::*;
        match self {
            Self::Ch1Ch2 => [Ch1, Ch2],
            Self::Ch1Ch3 => [Ch1, Ch3],
            Self::Ch1Ch4 => [Ch1, Ch4],
            Self::Ch2Ch3 => [Ch2, Ch3],
            Self::Ch2Ch4 => [Ch2, Ch4],
            Self::Ch3Ch4 => [Ch3, Ch4],
        }
    }

    fn mask(self) -> u32 {
        let [a, b] = self.channels();
        a.mask() | b.mask()
    }
}

/// A checked two-input route. The comparator must belong to the pair.
///
/// ```
/// use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel, PairInputs, PairRoute};
/// let route = PairRoute::new(PairInputs::Ch1Ch4, AnalogChannel::Ch4).unwrap();
/// assert_eq!(AcquisitionShape::Pair(route).trigger(), AnalogChannel::Ch4);
/// assert!(PairRoute::new(PairInputs::Ch1Ch4, AnalogChannel::Ch2).is_err());
/// ```
///
/// Constructing a route without validation is not allowed:
///
/// ```compile_fail
/// use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel, PairInputs, PairRoute};
/// let _ = AcquisitionShape::Pair(PairRoute(PairInputs::Ch1Ch4, AnalogChannel::Ch2));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairRoute(PairInputs, AnalogChannel);

impl PairRoute {
    pub fn new(inputs: PairInputs, trigger: AnalogChannel) -> Result<Self, &'static str> {
        if inputs.mask() & trigger.mask() == 0 {
            return Err("the trigger source must be in the analog capture mask");
        }
        Ok(Self(inputs, trigger))
    }
}

/// A checked four-lane route: three or four physical inputs and an active comparator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuadRoute(u32, AnalogChannel);

/// The layouts admitted by the own acquisition path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquisitionShape {
    Single(AnalogChannel),
    Pair(PairRoute),
    Quad(QuadRoute),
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
            2 => Self::Pair(PairRoute::new(PairInputs::from_mask(mask).expect("two analog inputs"), trigger)?),
            _ => Self::Quad(QuadRoute(mask, trigger)),
        })
    }

    pub fn with_trigger(self, trigger: AnalogChannel) -> Result<Self, &'static str> {
        Self::from_mask(self.mask(), trigger)
    }

    pub fn pair_inputs(self) -> Option<PairInputs> {
        match self {
            Self::Pair(PairRoute(inputs, _)) => Some(inputs),
            _ => None,
        }
    }

    pub fn trigger(self) -> AnalogChannel {
        match self {
            Self::Single(ch) => ch,
            Self::Pair(PairRoute(_, ch)) | Self::Quad(QuadRoute(_, ch)) => ch,
        }
    }

    pub fn is_pair(self) -> bool {
        self.pair_inputs().is_some()
    }

    pub fn mask(self) -> u32 {
        match self {
            Self::Single(ch) => ch.mask(),
            Self::Pair(PairRoute(inputs, _)) => inputs.mask(),
            Self::Quad(QuadRoute(mask, _)) => mask,
        }
    }

    pub fn lanes(self) -> u32 {
        self.lane_mode().lanes()
    }

    pub fn lane_mode(self) -> LaneMode {
        match self {
            Self::Single(_) => LaneMode::Single,
            Self::Pair(_) => LaneMode::Pair,
            Self::Quad(_) => LaneMode::Quad,
        }
    }

    pub fn wire_lane(self, channel: AnalogChannel) -> Option<usize> {
        match self {
            Self::Single(ch) => (ch == channel).then_some(0),
            Self::Pair(PairRoute(inputs, _)) => inputs.channels().iter().position(|&ch| ch == channel),
            Self::Quad(_) => (self.mask() & channel.mask() != 0).then_some(channel.index()),
        }
    }

    pub fn physical_input(self, lane: usize) -> Option<AnalogChannel> {
        match self {
            Self::Single(ch) => (lane == 0).then_some(ch),
            Self::Pair(PairRoute(inputs, _)) => inputs.channels().get(lane).copied(),
            Self::Quad(_) => AnalogChannel::from_index(lane).ok().filter(|ch| self.mask() & ch.mask() != 0),
        }
    }

    pub fn active(self) -> impl Iterator<Item = (usize, AnalogChannel)> {
        (0..self.lanes() as usize).filter_map(move |i| self.physical_input(i).map(|ch| (i, ch)))
    }
}

#[cfg(test)]
pub(super) fn test_shape(pair: bool, channel: AnalogChannel) -> AcquisitionShape {
    if pair {
        AcquisitionShape::Pair(PairRoute::new(PairInputs::Ch1Ch4, channel).expect("pair fixture uses CH1 or CH4"))
    } else {
        AcquisitionShape::Single(channel)
    }
}
