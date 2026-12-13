// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Per-input Normal FIR selection. The result is not a shared FIR load plan.

use super::design::Design;
use crate::mho::{
    afe_init::{filter_triplet, Triplet},
    calfiles,
    first_frame::AnalogChannel,
    horizontal::LaneMode,
    identity,
};

mod reference;
pub use reference::{Candidate, Profile, ReferenceBand};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Model {
    Mho934,
    Mho954,
    Mho982,
    Mho984,
    Mho994,
    Mho98,
    Mho984D,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Impedance {
    OneMegohm,
    FiftyOhm,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    Full,
    Limit20,
    /// Reference selector only. The own path does not offer this request.
    Limit200,
    Limit250,
}

/// One input's settled scale and physical identity, with its requested bandwidth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputSetting {
    pub input: AnalogChannel,
    pub impedance: Impedance,
    pub request: Request,
    pub scale_nv: i64,
    pub hardware_code: Option<u8>,
}

/// Settled analogue selector, also used to choose the calibration bank.
/// A selector in the hardware is not necessarily a screen option.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Effective {
    Mhz20 = 2,
    Mhz200 = 9,
    Mhz250 = 10,
    Mhz350 = 12,
    Mhz500 = 14,
    Mhz800 = 17,
    Mhz1000 = 18,
}

impl Model {
    /// The model's identity profile (`identity::PROFILES`): its analog inputs and rated bandwidth.
    pub fn profile(self) -> &'static identity::Profile {
        let name = match self {
            Self::Mho934 => "MHO934",
            Self::Mho954 => "MHO954",
            Self::Mho982 => "MHO982",
            Self::Mho984 => "MHO984",
            Self::Mho994 => "MHO994",
            Self::Mho98 => "MHO98",
            Self::Mho984D => "MHO984D",
        };
        identity::profile(name).expect("every FIR model has an identity profile")
    }

    /// Sold model limit. Any future hardware-limits policy would resolve
    /// this limit before the impedance demotion, not change the routing.
    fn bandwidth(self) -> Effective {
        match self {
            Self::Mho934 => Effective::Mhz350,
            Self::Mho954 => Effective::Mhz500,
            Self::Mho982 | Self::Mho984 => Effective::Mhz800,
            Self::Mho994 | Self::Mho98 | Self::Mho984D => Effective::Mhz1000,
        }
    }

    fn effective(self, impedance: Impedance, request: Request, scale_nv: i64) -> Effective {
        match request {
            Request::Limit20 => Effective::Mhz20,
            Request::Limit200 => Effective::Mhz200,
            Request::Limit250 if scale_nv <= 200_000 => Effective::Mhz20,
            Request::Limit250 => Effective::Mhz250,
            Request::Full => Effective::from_selector(calfiles::effective_selector(
                self.bandwidth() as u32,
                impedance == Impedance::FiftyOhm,
                scale_nv,
            ))
            .expect("known model bandwidth selector"),
        }
    }

    /// Resolve the model policy and special-range predicate from the same
    /// setting before looking up the FIR decision.
    pub fn select(self, input: InputSetting, rate: u64, lanes: LaneMode) -> Selection {
        let effective = self.effective(input.impedance, input.request, input.scale_nv);
        let special = SpecialRange::for_input(input.input, input.scale_nv, input.hardware_code);
        effective.select(self, input.impedance, special, rate, lanes)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SpecialRange {
    Ordinary,
    Special,
    UnknownHardware,
}

impl SpecialRange {
    /// Use the input-referred scale (after probe conversion and clamping)
    /// and the physical input. The special response is a board predicate.
    fn for_input(input: AnalogChannel, scale_nv: i64, hardware_code: Option<u8>) -> Self {
        if input != AnalogChannel::Ch1 || scale_nv < 2_750_000_000 {
            return Self::Ordinary;
        }
        match hardware_code {
            Some(0..=3) => Self::Special,
            Some(4..=15) => Self::Ordinary,
            _ => Self::UnknownHardware,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hold {
    InvalidScale,
    RateNotCovered,
    LaneLayout,
    UnknownHardware,
    NeedsDesign,
    UnsafeReference,
    NeedsSplitGainBench,
    NeedsHighRateBench,
    InvalidImpedancePath,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingFilter {
    Bypass,
    Held(Hold),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Bypass,
    /// Single-input Normal with the analogue 20 MHz limit. No FPGA taps.
    Bypass20Admitted,
    Held(Hold, Option<Design>),
    Pending50Ohm(PendingFilter),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selection {
    pub effective: Effective,
    pub status: Status,
    pub triplet: Triplet,
    pub bank: usize,
    /// Label the special 350 MHz substitution whenever its candidate is used.
    pub ordinary_on_special_range: bool,
}

impl Effective {
    fn from_selector(selector: u32) -> Option<Self> {
        Some(match selector {
            2 => Self::Mhz20,
            9 => Self::Mhz200,
            10 => Self::Mhz250,
            12 => Self::Mhz350,
            14 => Self::Mhz500,
            17 => Self::Mhz800,
            18 => Self::Mhz1000,
            _ => return None,
        })
    }

    fn select(
        self,
        model: Model,
        impedance: Impedance,
        special: SpecialRange,
        rate: u64,
        lanes: LaneMode,
    ) -> Selection {
        let high = impedance == Impedance::OneMegohm;
        let special = if high { special } else { SpecialRange::Ordinary };
        let status = self.status(model, impedance, special, rate, lanes);
        Selection {
            effective: self,
            status,
            triplet: filter_triplet(self as u32, high).expect("known analogue bandwidth selector"),
            bank: calfiles::bank(self as u32, !high),
            ordinary_on_special_range: special == SpecialRange::Special
                && self == Self::Mhz350
                && matches!(status, Status::Held(_, Some(Design::Full350))),
        }
    }

    fn status(self, model: Model, impedance: Impedance, special: SpecialRange, rate: u64, lanes: LaneMode) -> Status {
        let high = impedance == Impedance::OneMegohm;
        let hold = |reason| {
            if high {
                Status::Held(reason, None)
            } else {
                Status::Pending50Ohm(PendingFilter::Held(reason))
            }
        };
        if high && matches!(self, Self::Mhz800 | Self::Mhz1000) {
            return hold(Hold::InvalidImpedancePath);
        }
        if rate > lanes.max_rate() || (model == Model::Mho982 && lanes == LaneMode::Quad) {
            return hold(Hold::LaneLayout);
        }
        if !matches!(rate, 1..=500_000_000 | 1_000_000_000 | 2_000_000_000 | 4_000_000_000) {
            return hold(Hold::RateNotCovered);
        }
        if rate <= 500_000_000 {
            return if high { Status::Bypass } else { Status::Pending50Ohm(PendingFilter::Bypass) };
        }
        if lanes != LaneMode::Single {
            return hold(Hold::LaneLayout);
        }
        if self == Self::Mhz20 {
            return if high && rate == 1_000_000_000 {
                Status::Bypass20Admitted
            } else if high {
                hold(Hold::RateNotCovered)
            } else {
                Status::Pending50Ohm(PendingFilter::Bypass)
            };
        }
        if !high {
            // A qualified termination would still need its own FIR. The
            // 350 MHz reference at 1 GSa/s also fails the wrap bound.
            return hold(if self == Self::Mhz350 && rate == 1_000_000_000 {
                Hold::UnsafeReference
            } else {
                Hold::NeedsDesign
            });
        }
        if rate != 1_000_000_000 {
            return hold(Hold::NeedsDesign);
        }
        match reference::profile(self, impedance, special, reference::HighRate::G1)
            .map(|p| p.and_then(Profile::candidate))
        {
            Ok(Some(candidate)) => {
                let design = candidate.design;
                let reason =
                    if design.scaling().is_some() { Hold::NeedsSplitGainBench } else { Hold::NeedsHighRateBench };
                Status::Held(reason, Some(design))
            }
            Ok(None) => hold(Hold::NeedsHighRateBench),
            Err(reason) => hold(reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Effective::*;
    use Impedance::*;
    use Request::*;

    const MODELS: [(Model, Effective, Effective); 7] = [
        (Model::Mho934, Mhz350, Mhz350),
        (Model::Mho954, Mhz500, Mhz500),
        (Model::Mho982, Mhz500, Mhz800),
        (Model::Mho984, Mhz500, Mhz800),
        (Model::Mho994, Mhz500, Mhz1000),
        (Model::Mho98, Mhz500, Mhz1000),
        (Model::Mho984D, Mhz500, Mhz1000),
    ];

    #[test]
    fn checked_selection_resolves_model_and_range_together() {
        let model = Model::Mho934;
        let mut input = InputSetting {
            input: AnalogChannel::Ch1,
            impedance: OneMegohm,
            request: Full,
            scale_nv: 2_749_999_999,
            hardware_code: Some(3),
        };
        let normal = model.select(input, 1_000_000_000, LaneMode::Single);
        assert_eq!(normal.effective, Mhz350);
        assert!(!normal.ordinary_on_special_range);
        input.scale_nv += 1;
        let special = model.select(input, 1_000_000_000, LaneMode::Single);
        assert_eq!(special.effective, Mhz350);
        assert!(special.ordinary_on_special_range);
        assert_eq!(special.bank, normal.bank);
    }

    #[test]
    fn scale_precedes_full_model_and_impedance_demotion() {
        for (model, high, low) in MODELS {
            for (impedance, full) in [(OneMegohm, high), (FiftyOhm, low)] {
                for (scale, full, limit) in [
                    (200_000, Mhz20, Mhz20),
                    (200_001, Mhz250, Mhz250),
                    (500_000, Mhz250, Mhz250),
                    (500_001, full, Mhz250),
                ] {
                    for (request, effective) in [(Full, full), (Limit20, Mhz20), (Limit250, limit)] {
                        assert_eq!(model.effective(impedance, request, scale), effective);
                    }
                }
            }
        }
    }

    #[test]
    fn special_range_is_inclusive_and_needs_known_board_identity() {
        for i in 0..4 {
            for (scale, hw) in [
                (2_749_999_999, Some(3)),
                (2_750_000_000, Some(0)),
                (2_750_000_000, Some(3)),
                (2_750_000_000, Some(4)),
                (2_750_000_000, Some(16)),
                (2_750_000_000, None),
            ] {
                let expected = match (i, scale, hw) {
                    (0, 2_750_000_000, Some(0..=3)) => SpecialRange::Special,
                    (0, 2_750_000_000, None | Some(16)) => SpecialRange::UnknownHardware,
                    _ => SpecialRange::Ordinary,
                };
                assert_eq!(SpecialRange::for_input(AnalogChannel::from_index(i).unwrap(), scale, hw), expected);
            }
        }
    }

    #[test]
    fn settled_one_giga_sample_selection() {
        use Design::{Full350, Full500, Special500};
        use Hold::{NeedsDesign, NeedsSplitGainBench, UnsafeReference};
        use SpecialRange::{Ordinary, Special, UnknownHardware};
        use Status::{Bypass20Admitted, Held, Pending50Ohm};

        for (model, high, low) in MODELS {
            for (effective, impedance, special, status) in [
                (Mhz20, OneMegohm, Ordinary, Bypass20Admitted),
                (Mhz250, OneMegohm, Ordinary, Held(Hold::NeedsHighRateBench, Some(Design::Limit250))),
                (
                    high,
                    OneMegohm,
                    Ordinary,
                    if high == Mhz350 {
                        Held(NeedsSplitGainBench, Some(Full350))
                    } else {
                        Held(Hold::NeedsHighRateBench, Some(Full500))
                    },
                ),
                (
                    high,
                    OneMegohm,
                    Special,
                    Held(NeedsSplitGainBench, Some(if high == Mhz350 { Full350 } else { Special500 })),
                ),
                (high, OneMegohm, UnknownHardware, Held(Hold::UnknownHardware, None)),
                (Mhz20, FiftyOhm, Special, Pending50Ohm(PendingFilter::Bypass)),
                (Mhz250, FiftyOhm, Ordinary, Pending50Ohm(PendingFilter::Held(NeedsDesign))),
                (
                    low,
                    FiftyOhm,
                    Ordinary,
                    Pending50Ohm(PendingFilter::Held(if low == Mhz350 { UnsafeReference } else { NeedsDesign })),
                ),
            ] {
                let cell = effective.select(model, impedance, special, 1_000_000_000, LaneMode::Single);
                assert_eq!(cell.status, status);
                assert_eq!(
                    cell.ordinary_on_special_range,
                    high == Mhz350 && effective == high && impedance == OneMegohm && special == Special
                );
            }
        }
    }

    #[test]
    fn every_routing_cell_keeps_its_triplet_and_calibration() {
        let cells = [
            (Mhz20, (0, 0, 5), (0, 0, 5), 0),
            (Mhz200, (3, 2, 9), (3, 2, 10), 1),
            (Mhz250, (3, 0, 8), (3, 0, 8), 1),
            (Mhz350, (3, 2, 9), (3, 2, 10), 2),
            (Mhz500, (3, 3, 11), (3, 3, 12), 3),
            (Mhz800, (3, 3, 27), (3, 3, 27), 4),
            (Mhz1000, (3, 3, 27), (3, 3, 27), 4),
        ];
        for (model, _, _) in MODELS {
            for (effective, high, low, bank) in cells {
                for (impedance, expected, bank) in [(OneMegohm, high, bank), (FiftyOhm, low, bank + 5)] {
                    for special in [SpecialRange::Ordinary, SpecialRange::Special, SpecialRange::UnknownHardware] {
                        for lanes in [LaneMode::Single, LaneMode::Pair, LaneMode::Quad] {
                            for rate in [0, 500_000_000, 750_000_000, 1_000_000_000, 2_000_000_000, 4_000_000_000] {
                                let selection = effective.select(model, impedance, special, rate, lanes);
                                let t = selection.triplet;
                                assert_eq!((t.f76, t.f109, t.f50), expected);
                                assert_eq!(selection.bank, bank);
                                if impedance == FiftyOhm {
                                    assert!(matches!(selection.status, Status::Pending50Ohm(_)));
                                }
                                if rate > lanes.max_rate() || (model == Model::Mho982 && lanes == LaneMode::Quad) {
                                    assert!(!matches!(selection.status, Status::Bypass | Status::Bypass20Admitted));
                                }
                                if let Status::Held(_, Some(design)) = selection.status {
                                    assert_eq!(rate, 1_000_000_000);
                                    assert_eq!(lanes, LaneMode::Single);
                                    assert_eq!(impedance, OneMegohm);
                                    let expected = match effective {
                                        Mhz250 => Design::Limit250,
                                        Mhz350 => Design::Full350,
                                        Mhz500 if special == SpecialRange::Special => Design::Special500,
                                        Mhz500 => Design::Full500,
                                        _ => panic!("design on selector {effective:?}"),
                                    };
                                    assert_eq!(design, expected);
                                    assert_eq!(
                                        design.scaling().is_some(),
                                        matches!(selection.status, Status::Held(Hold::NeedsSplitGainBench, _))
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
