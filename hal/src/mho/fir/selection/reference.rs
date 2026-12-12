// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! First-pass reference routing, separate from the per-input admission status.

use super::{Design, Effective, Hold, Impedance, InputSetting, SpecialRange};
use crate::mho::{
    fir::{construction, construction::SpecialGrid, Tap23, TAPS},
    horizontal::{LaneMode, RATE_MAX},
};

/// A selected stock Normal filter, not a coefficient array or load permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Profile(u8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Candidate {
    pub design: Design,
    /// Label the ordinary 350 MHz compensation used on the special range.
    pub ordinary_on_special_range: bool,
}

impl Profile {
    pub(in crate::mho::fir) const ADJACENT_MEAN: Self = Self(47);

    pub fn id(self) -> u8 {
        self.0
    }

    /// A named OOS design for this reference, where one exists. In particular,
    /// profile 40 uses ordinary 350 MHz compensation, not the wrong-rate shape.
    pub fn candidate(self) -> Option<Candidate> {
        let design = match self.0 {
            31 => Design::Limit250,
            39 | 40 => Design::Full350,
            43 => Design::Full500,
            44 => Design::Special500,
            _ => return None,
        };
        Some(Candidate { design, ordinary_on_special_range: self.0 == 40 })
    }

    /// Independently constructed stock-compatible taps, where available.
    /// These are comparison data, even when they fail the wrap margin.
    pub fn reference_taps(self) -> Option<[Tap23; TAPS]> {
        let grid = match self.0 {
            13 => SpecialGrid::Mhz350At4G,
            20 => SpecialGrid::Mhz500At4G,
            25 | 40 => SpecialGrid::Mhz350At2G,
            35 => SpecialGrid::Mhz500At2G,
            44 => SpecialGrid::Mhz500At1G,
            id if id == Self::ADJACENT_MEAN.id() => return Some(construction::adjacent_mean()),
            _ => return None,
        };
        Some(grid.reference_taps())
    }
}

/// The first-pass digital choice and nominal CPU delay operand. The fraction
/// follows the analogue path, not the profile, and is not a sample shift.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReferenceBand {
    pub profile: Option<Profile>,
    pub fine_fraction: f32,
}

impl ReferenceBand {
    fn select(band: Effective, input: InputSetting, rate: u64) -> Result<Self, Hold> {
        let rate = match rate {
            4_000_000_000 => HighRate::G4,
            2_000_000_000 => HighRate::G2,
            1_000_000_000 => HighRate::G1,
            1..=RATE_MAX => return Ok(Self { profile: None, fine_fraction: 0.0 }),
            _ => return Err(Hold::RateNotCovered),
        };
        let special = SpecialRange::for_input(input.input, input.scale_nv, input.hardware_code);
        Ok(Self {
            profile: profile(band, input.impedance, special, rate)?,
            fine_fraction: fraction(band, input.impedance, rate),
        })
    }
}

impl super::Model {
    /// Resolve the analogue path and independent Normal reference decision
    /// together. A held selection can still have a known reference profile.
    pub fn select_reference(
        self,
        input: InputSetting,
        rate: u64,
        lanes: LaneMode,
    ) -> Result<(super::Selection, ReferenceBand), Hold> {
        if input.scale_nv <= 0 {
            return Err(Hold::InvalidScale);
        }
        if input.hardware_code.is_some_and(|code| code > 15) {
            return Err(Hold::UnknownHardware);
        }
        if rate > lanes.max_rate() || (self == Self::Mho982 && lanes == LaneMode::Quad) {
            return Err(Hold::LaneLayout);
        }
        let selection = self.select(input, rate, lanes);
        Ok((selection, ReferenceBand::select(selection.effective, input, rate)?))
    }
}

#[derive(Clone, Copy)]
pub(super) enum HighRate {
    G4,
    G2,
    G1,
}

// Columns are 4, 2 and 1 GSa/s. These identify the settled horizontal pass,
// not the provisional profile chosen by a standalone bandwidth update.
pub(super) fn profile(
    band: Effective,
    impedance: Impedance,
    special: SpecialRange,
    rate: HighRate,
) -> Result<Option<Profile>, Hold> {
    use Effective::*;
    use Impedance::*;
    let ids = match (band, impedance, special) {
        (Mhz20 | Mhz200, _, _) => return Ok(None),
        (Mhz250, OneMegohm, _) => [9, 16, 31],
        (Mhz250, FiftyOhm, _) => [8, 15, 30],
        (Mhz350, OneMegohm, SpecialRange::Special) => [13, 25, 40],
        (Mhz500, OneMegohm, SpecialRange::Special) => [20, 35, 44],
        (Mhz350 | Mhz500, OneMegohm, SpecialRange::UnknownHardware) => return Err(Hold::UnknownHardware),
        (Mhz350, OneMegohm, _) => [12, 24, 39],
        (Mhz350, FiftyOhm, _) => [11, 23, 38],
        (Mhz500, OneMegohm, _) => [19, 34, 43],
        (Mhz500, FiftyOhm, _) => [18, 33, 45],
        (Mhz800, FiftyOhm, _) => [27, 42, 46],
        (Mhz1000, FiftyOhm, _) => [29, 42, 46],
        (Mhz800 | Mhz1000, OneMegohm, _) => return Err(Hold::InvalidImpedancePath),
    };
    Ok(Some(Profile(ids[rate as usize])))
}

fn fraction(band: Effective, impedance: Impedance, rate: HighRate) -> f32 {
    use Effective::*;
    use Impedance::*;
    let values = match (band, impedance) {
        (Mhz20, _) => [0.0; 3],
        (Mhz200, OneMegohm) => [1.6, 1.2, 1.2],
        (Mhz200, FiftyOhm) => [0.75; 3],
        (Mhz250, OneMegohm) => [0.06, 0.26, 0.4],
        (Mhz250, FiftyOhm) => [-0.1, 0.19, 0.4],
        (Mhz350 | Mhz500, OneMegohm) => [0.4, 0.2, 0.1],
        (Mhz350, FiftyOhm) => [-0.4, -0.28, -0.2],
        (Mhz500, FiftyOhm) => [-0.4, -0.2, -0.15],
        (Mhz800, _) => [0.1, 0.38, 0.0],
        (Mhz1000, _) => [0.14, 0.36, 0.055],
    };
    values[rate as usize]
}
