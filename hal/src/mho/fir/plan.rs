// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host-only Normal FIR request, shared loader and coefficient store model.
//! See `docs/protocols/mho-acquisition.md`. No operation here performs I/O.

use super::{
    construction,
    selection::{Effective, Hold, Impedance, InputSetting, Model, Profile, ReferenceBand, Request, Selection},
    Tap23, TAPS,
};
use crate::mho::{
    first_frame::{AcquisitionShape, AnalogChannel},
    horizontal::{LaneMode, Processing, RATE_MAX, SINGLE_HIGH_RATE},
    range,
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    pub shape: AcquisitionShape,
    pub model: Model,
    pub processing: Processing,
    /// Settled rate per lane, after horizontal rate substitution.
    pub rate: u64,
    /// All four physical inputs, in channel order, including inactive inputs.
    pub inputs: [InputSetting; 4],
    /// Reference the loader's force-bypass path. Selection still runs both passes.
    pub calibration_bypass: bool,
}

/// The next pair upload's bank group in the CPU model, not FPGA read-back.
/// An interrupted sequence must not be used as evidence for either known value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairPhase {
    Unknown,
    First,
    Second,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Bypass,
    Load,
    Enabled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Bypass,
    MaskedOut,
    Upload { banks: Range<usize>, profile: Profile },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputPlan {
    /// Analogue routing and standalone admission status. The profile's
    /// candidate label comes from `Profile::candidate`, including for groups.
    pub selection: Selection,
    pub first_pass: ReferenceBand,
    pub second_pass: Option<Profile>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TapBasis {
    StockCompatible,
    OosCandidate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Control(Control),
    OutputCount64,
    Coefficient { bank: usize, index: usize, value: Tap23 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    NotNormal,
    InputOrder(AnalogChannel),
    InvalidScale(AnalogChannel),
    InconsistentBoardCode,
    Reference(AnalogChannel, Hold),
    PairPhase(PairPhase),
    InconsistentEnable,
    StaleBank(AnalogChannel),
    MissingTaps(Profile, TapBasis),
}

/// Logical plan with checked topology. A selected profile may not have an
/// independent construction; simulating its upload then fails, not bypasses.
#[derive(Clone, Debug, PartialEq)]
pub struct NormalPlan {
    settings: Settings,
    inputs: [InputPlan; 4],
    actions: [Action; 4],
    final_control: Control,
    next_pair_phase: PairPhase,
    /// Banks fully overwritten by this plan. No prior contents are assumed.
    bank_owners: [Option<AnalogChannel>; 4],
}

impl NormalPlan {
    pub fn new(settings: Settings, phase: PairPhase) -> Result<Self, Error> {
        if settings.processing != Processing::Normal {
            return Err(Error::NotNormal);
        }
        // Check physical identity first. A duplicate or reordered setting
        // must not be used as another input's analogue or digital request.
        for (index, input) in settings.inputs.iter().enumerate() {
            if input.input.index() != index {
                return Err(Error::InputOrder(AnalogChannel::from_index(index).expect("physical input index")));
            }
            if input.scale_nv <= 0 {
                return Err(Error::InvalidScale(input.input));
            }
            if input.hardware_code.is_some_and(|code| code > 15)
                || input.hardware_code != settings.inputs[0].hardware_code
            {
                return Err(Error::InconsistentBoardCode);
            }
        }
        let [a, b, c, d] = settings.inputs.map(|input| resolve(settings, input));
        let mut inputs = [a?, b?, c?, d?];
        for index in 0..inputs.len() {
            if inputs[index].selection.effective == Effective::Mhz20
                && has_filtered_peer(settings.shape, &inputs, index)
            {
                inputs[index].second_pass = Some(Profile::ADJACENT_MEAN);
            }
        }
        let filtered = !settings.calibration_bypass
            && settings.shape.active().any(|(_, ch)| inputs[ch.index()].second_pass.is_some());
        if filtered && settings.shape.lane_mode() == LaneMode::Pair && phase != PairPhase::First {
            return Err(Error::PairPhase(phase));
        }
        let mut loader = Loader { control: None, phase, banks: [None; 4] };
        let mut actions = std::array::from_fn(|_| Action::Bypass);
        for (index, action) in actions.iter_mut().enumerate() {
            let ch = settings.inputs[index].input;
            let profile = if settings.calibration_bypass { None } else { inputs[index].second_pass };
            *action = loader.next(settings.shape, ch, profile)?;
        }
        let final_control = if filtered { Control::Enabled } else { Control::Bypass };
        loader.check(settings.shape, final_control)?;
        Ok(Self { settings, inputs, actions, final_control, next_pair_phase: loader.phase, bank_owners: loader.banks })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn input(&self, ch: AnalogChannel) -> InputPlan {
        self.inputs[ch.index()]
    }

    /// Four actions in physical input order.
    pub fn actions(&self) -> &[Action; 4] {
        &self.actions
    }

    pub fn final_control(&self) -> Control {
        self.final_control
    }

    pub fn next_pair_phase(&self) -> PairPhase {
        self.next_pair_phase
    }

    pub fn bank_owners(&self) -> [Option<AnalogChannel>; 4] {
        self.bank_owners
    }

    /// Check only the existing own path's Normal FIR envelope. This does not
    /// authorize a view, calibration bank, trigger, model or hardware operation.
    pub fn fits_own_fir_envelope(&self) -> bool {
        let Settings { inputs, rate, shape, calibration_bypass, .. } = self.settings;
        if calibration_bypass || self.final_control != Control::Bypass {
            return false;
        }
        if !inputs.iter().all(|i| {
            i.impedance == Impedance::OneMegohm
                && matches!(i.request, Request::Full | Request::Limit20)
                && range::on_grid(i.scale_nv)
        }) {
            return false;
        }
        rate <= RATE_MAX
            || (rate == SINGLE_HIGH_RATE
                && shape.lane_mode() == LaneMode::Single
                && inputs.iter().all(|i| i.request == Request::Limit20 && i.hardware_code.is_some()))
    }

    /// Taps for an actual simulated upload, in stored order before banking.
    pub fn taps(&self, ch: AnalogChannel, basis: TapBasis) -> Result<Option<[Tap23; TAPS]>, Error> {
        let Action::Upload { profile, .. } = self.actions[ch.index()] else {
            return Ok(None);
        };
        let taps = match basis {
            TapBasis::StockCompatible => profile.reference_taps(),
            TapBasis::OosCandidate if profile == Profile::ADJACENT_MEAN => Some(construction::adjacent_mean()),
            TapBasis::OosCandidate => profile.candidate().and_then(|c| c.design.taps()),
        };
        taps.map(Some).ok_or(Error::MissingTaps(profile, basis))
    }

    /// Materialize a complete typed trace, or fail without returning a prefix.
    /// The trace models CPU intent only; it is not an executable write list.
    pub fn simulate(&self, basis: TapBasis) -> Result<Vec<Event>, Error> {
        let mut events = Vec::new();
        let stride = 4 / self.settings.shape.lanes() as usize;
        for (input, action) in self.settings.inputs.iter().zip(&self.actions) {
            match action {
                Action::Bypass => control(&mut events, Control::Bypass),
                Action::MaskedOut => (),
                Action::Upload { banks, .. } => {
                    let taps = self.taps(input.input, basis)?.expect("upload action has taps");
                    control(&mut events, Control::Load);
                    for bank in banks.clone() {
                        for index in 0..TAPS {
                            let tap = bank % stride + stride * (index % (TAPS / stride));
                            events.push(Event::Coefficient { bank, index, value: taps[tap] });
                        }
                    }
                    control(&mut events, Control::Enabled);
                }
            }
        }
        events.push(Event::OutputCount64);
        Ok(events)
    }
}

fn control(events: &mut Vec<Event>, value: Control) {
    events.extend([Event::Control(value), Event::OutputCount64]);
}

fn resolve(settings: Settings, input: InputSetting) -> Result<InputPlan, Error> {
    let (selection, first_pass) = settings
        .model
        .select_reference(input, settings.rate, settings.shape.lane_mode())
        .map_err(|why| Error::Reference(input.input, why))?;
    Ok(InputPlan { selection, first_pass, second_pass: first_pass.profile })
}

fn has_filtered_peer(shape: AcquisitionShape, inputs: &[InputPlan; 4], index: usize) -> bool {
    inputs.iter().enumerate().any(|(peer, input)| {
        peer != index
            && input.first_pass.profile.is_some()
            && (shape.lane_mode() == LaneMode::Quad || shape.mask() & (1 << peer) != 0)
    })
}

struct Loader {
    control: Option<Control>,
    phase: PairPhase,
    banks: [Option<AnalogChannel>; 4],
}

impl Loader {
    fn next(&mut self, shape: AcquisitionShape, ch: AnalogChannel, profile: Option<Profile>) -> Result<Action, Error> {
        let Some(profile) = profile else {
            self.control = Some(Control::Bypass);
            return Ok(Action::Bypass);
        };
        let mode = shape.lane_mode();
        if mode != LaneMode::Pair {
            // The single writer resets phase even on an enabled masked-out call.
            self.phase = PairPhase::First;
        }
        let banks = match (mode, shape.wire_lane(ch)) {
            (LaneMode::Quad, _) => ch.index()..ch.index() + 1,
            (_, None) => return Ok(Action::MaskedOut),
            (LaneMode::Single, Some(_)) => 0..4,
            (LaneMode::Pair, Some(_)) => self.pair_banks()?,
        };
        self.banks[banks.clone()].fill(Some(ch));
        self.control = Some(Control::Enabled);
        Ok(Action::Upload { banks, profile })
    }

    fn pair_banks(&mut self) -> Result<Range<usize>, Error> {
        match self.phase {
            PairPhase::First => {
                self.phase = PairPhase::Second;
                Ok(0..2)
            }
            PairPhase::Second => {
                self.phase = PairPhase::First;
                Ok(2..4)
            }
            PairPhase::Unknown => Err(Error::PairPhase(self.phase)),
        }
    }

    fn check(&self, shape: AcquisitionShape, expected: Control) -> Result<(), Error> {
        if self.control != Some(expected) {
            return Err(Error::InconsistentEnable);
        }
        if expected == Control::Enabled {
            let stride = 4 / shape.lanes() as usize;
            for (bank, owner) in self.banks.iter().enumerate() {
                let input = match shape.lane_mode() {
                    LaneMode::Quad => AnalogChannel::from_index(bank).expect("physical bank index"),
                    _ => shape.physical_input(bank / stride).expect("bank maps to a sampled input"),
                };
                if *owner != Some(input) {
                    return Err(Error::StaleBank(input));
                }
            }
            if shape.lane_mode() == LaneMode::Pair && self.phase != PairPhase::First {
                return Err(Error::PairPhase(self.phase));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
