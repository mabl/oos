// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The one conversion of a capture's output words to volts at the probe tip, which the screen's frames and the
//! stopped record's pages share (G-ACQ-46). It is bound to the capture: its shape, its view and each sampled input by
//! physical channel. The present path reads every word directly (`volts`, then the probe ratio). A Normal FIR plan's
//! held split-gain readout (`fir::readout`), offered nowhere, restores each word of a split input once before that
//! same conversion, and refuses the whole conversion on a word it cannot invert.

use super::{ground, increment, volts, wpu_of, AcquisitionShape, AnalogChannel, Band, Cal, Processing, Settings, View};
use crate::mho::fir::{
    plan::{Action, NormalPlan, TapBasis},
    readout::SplitReadout,
    selection::{Impedance, Request},
};
use crate::mho::range::on_grid;
use std::borrow::Cow;

/// One captured input: its vertical setting and probe ratio at the capture, and its held split readout, if any.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Input {
    settings: Settings,
    probe: f64,
    split: Option<SplitReadout>,
}

/// A sampled input's capture setting, probe ratio and its own physical input's checked calibration (`Book::cal`).
pub type PlannedInput<'a> = (Settings, f64, &'a Cal);

/// Each physical input's conversion for one capture's shape and view; only the inputs the shape samples have one.
/// The own path builds one per capture and converts every frame of it and its stopped record's pages with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Conversion {
    shape: AcquisitionShape,
    view: View,
    inputs: [Option<Input>; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A sampled input without its setting, probe ratio and calibration.
    MissingInput(AnalogChannel),
    /// The plan's scale or bandwidth request of a sampled input is not the capture's, or the scale is off the grid.
    Setting(AnalogChannel),
    /// The calibration is another input's, of another scale or band, or its gain is impossible for the coupling.
    Calibration(AnalogChannel),
    /// A probe ratio that is not finite and positive.
    Probe(AnalogChannel),
    /// A sampled or uploaded input at 50 Ohm, which the own path does not cover.
    Impedance(AnalogChannel),
    /// The plan bypasses the FIR for calibration; it has no readout to bind.
    CalibrationBypass,
    /// An uploaded bank whose profile has no OOS candidate.
    MissingCandidate(AnalogChannel),
    /// An uploaded bank whose OOS candidate has no taps.
    MissingTaps(AnalogChannel),
    /// A view not prepared for the shape in Normal, at another rate than the plan's, or, for a split readout,
    /// compressed.
    View,
    /// Used with another capture: another shape (mask or trigger source) or view.
    Stale,
    /// Not an input of the capture.
    NotSampled(AnalogChannel),
    /// Wire words that are not a whole number of the shape's lane groups.
    Length(usize),
    /// A split input's word outside its design's reach: the input's sample at this index of its lane.
    Unreadable(AnalogChannel, usize),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let n = |ch: &AnalogChannel| ch.index() + 1;
        match self {
            Self::MissingInput(ch) => write!(f, "CH{} has no conversion", n(ch)),
            Self::Setting(ch) => write!(f, "CH{}'s FIR plan is for another scale or bandwidth", n(ch)),
            Self::Calibration(ch) => write!(f, "CH{}'s calibration does not fit its setting", n(ch)),
            Self::Probe(ch) => write!(f, "CH{}'s probe ratio is not finite and positive", n(ch)),
            Self::Impedance(ch) => write!(f, "CH{} is at 50 Ohm", n(ch)),
            Self::CalibrationBypass => write!(f, "the FIR plan bypasses the filters for calibration"),
            Self::MissingCandidate(ch) => write!(f, "CH{}'s FIR profile has no OOS design", n(ch)),
            Self::MissingTaps(ch) => write!(f, "CH{}'s OOS FIR design has no taps", n(ch)),
            Self::View => write!(f, "the FIR plan does not cover this view"),
            Self::Stale => write!(f, "the conversion is for another capture"),
            Self::NotSampled(ch) => write!(f, "CH{} was not captured", n(ch)),
            Self::Length(words) => write!(f, "{} words are not whole lane groups", words),
            Self::Unreadable(ch, i) => write!(f, "CH{}'s word {} is outside its split readout's reach", n(ch), i),
        }
    }
}

impl Conversion {
    /// The present path (FIR bypass or HighRes): every input of `shape` read directly with `input`'s setting and
    /// probe ratio, for captures of `view`.
    pub fn direct(shape: AcquisitionShape, view: View, input: impl Fn(AnalogChannel) -> (Settings, f64)) -> Self {
        let mut inputs = [None; 4];
        for (_, ch) in shape.active() {
            let (settings, probe) = input(ch);
            inputs[ch.index()] = Some(Input { settings, probe, split: None });
        }
        Self { shape, view, inputs }
    }

    /// `plan`'s inputs on `view`: a split input restored from its neutral words with the waveform-gain words of its
    /// own calibration, every other input read directly. Refused: a calibration bypass; an uploaded or sampled input
    /// at 50 Ohm; an upload without an OOS candidate or taps; a view that is not the shape's Normal view at the plan's
    /// rate, or compressed under a split readout; a sampled input that is missing, off the grid, of another scale or
    /// band than the plan's, with a probe ratio that is not finite and positive, or a calibration of another input,
    /// scale or band, or whose gain the coupling cannot take.
    pub fn planned(plan: &NormalPlan, view: &View, inputs: [Option<PlannedInput>; 4]) -> Result<Self, Error> {
        Self::bind(plan, view, inputs, plan.settings().shape)
    }

    /// Simulation only: a grouped plan at 1 GSa/s has no view (G-ACQ-49), so its arithmetic is bound to the view its
    /// trigger input alone has at the plan's rate. Every other check is `planned`'s. Nothing that runs on a unit
    /// reaches it.
    #[cfg(any(test, feature = "sim"))]
    pub fn planned_grouped_sim(
        plan: &NormalPlan,
        view: &View,
        inputs: [Option<PlannedInput>; 4],
    ) -> Result<Self, Error> {
        Self::bind(plan, view, inputs, AcquisitionShape::Single(plan.settings().shape.trigger()))
    }

    fn bind(
        plan: &NormalPlan,
        view: &View,
        inputs: [Option<PlannedInput>; 4],
        prepared: AcquisitionShape,
    ) -> Result<Self, Error> {
        let settings = plan.settings();
        if settings.calibration_bypass {
            return Err(Error::CalibrationBypass);
        }
        let shape = settings.shape;
        // `NormalPlan::new` keeps the inputs in physical order.
        for (input, action) in settings.inputs.iter().zip(plan.actions()) {
            let ch = input.input;
            let uploaded = match action {
                Action::Upload { profile, .. } => Some(profile),
                _ => None,
            };
            if (uploaded.is_some() || shape.wire_lane(ch).is_some()) && input.impedance != Impedance::OneMegohm {
                return Err(Error::Impedance(ch));
            }
            if let Some(profile) = uploaded {
                if plan.taps(ch, TapBasis::OosCandidate).is_err() {
                    let candidate = profile.candidate().is_some();
                    return Err(if candidate { Error::MissingTaps(ch) } else { Error::MissingCandidate(ch) });
                }
            }
        }
        let normal = view.processing == Processing::Normal && view.rate == settings.rate;
        if !normal || prepared.view(&view.h, Processing::Normal, super::RateCells::of(view)).ok() != Some(*view) {
            return Err(Error::View);
        }
        let mut bound = [None; 4];
        for (_, ch) in shape.active() {
            let (s, probe, cal) = inputs[ch.index()].ok_or(Error::MissingInput(ch))?;
            let v = s.vertical;
            let band = match settings.inputs[ch.index()].request {
                Request::Full => Some(Band::Full),
                Request::Limit20 => Some(Band::Limit20),
                Request::Limit200 | Request::Limit250 => None,
            };
            if !on_grid(v.scale_nv) || settings.inputs[ch.index()].scale_nv != v.scale_nv || band != Some(v.band) {
                return Err(Error::Setting(ch));
            }
            if !(probe.is_finite() && probe > 0.0) {
                return Err(Error::Probe(ch));
            }
            let at = cal.selection();
            let calibrated = at.channel == ch.index()
                && at.key_nv == v.scale_nv
                && (at.selector == 2) == (v.band == Band::Limit20)
                && cal.check_gain(v.coupling).is_ok();
            if !calibrated {
                return Err(Error::Calibration(ch));
            }
            let split = plan.split_readout(ch, &wpu_of(cal.record.gain, v.coupling, s.offset_nv, v.scale_nv));
            if split.is_some() && view.compression != 1 {
                return Err(Error::View);
            }
            bound[ch.index()] = Some(Input { settings: s, probe, split });
        }
        Ok(Self { shape, view: *view, inputs: bound })
    }

    pub fn shape(&self) -> AcquisitionShape {
        self.shape
    }

    pub fn view(&self) -> View {
        self.view
    }

    /// Whether the conversion is the one of a capture of `shape` and `view`; `Stale` otherwise.
    pub fn check(&self, shape: AcquisitionShape, view: &View) -> Result<(), Error> {
        if self.shape == shape && self.view == *view {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    }

    /// `channel`'s setting and probe ratio at the capture; `None` for an input it did not sample.
    pub fn input(&self, channel: usize) -> Option<(Settings, f64)> {
        self.inputs.get(channel).copied().flatten().map(|i| (i.settings, i.probe))
    }

    /// `ch`'s samples of `wire`, the capture's interleaved lanes, in volts at the probe tip; nothing when the words
    /// are not whole lane groups or a word of a split input is outside its reach.
    pub fn volts(&self, ch: AnalogChannel, wire: &[u16]) -> Result<Vec<f32>, Error> {
        let lane = self.shape.wire_lane(ch).ok_or(Error::NotSampled(ch))?;
        let input = self.inputs[ch.index()].ok_or(Error::MissingInput(ch))?;
        let lanes = self.shape.lanes() as usize;
        if !wire.len().is_multiple_of(lanes) {
            return Err(Error::Length(wire.len()));
        }
        let words: Cow<[u16]> = match (input.split, lanes) {
            (None, 1) => Cow::Borrowed(wire),
            (None, _) => Cow::Owned(wire.iter().skip(lane).step_by(lanes).copied().collect()),
            (Some(split), _) => Cow::Owned(
                wire.iter()
                    .skip(lane)
                    .step_by(lanes)
                    .enumerate()
                    .map(|(i, &w)| split.restore(w).ok_or(Error::Unreadable(ch, i)))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let s = input.settings;
        let mut out = volts(&words, ground(s.offset_nv, s.vertical.scale_nv), increment(s.vertical.scale_nv));
        let probe = input.probe as f32;
        out.iter_mut().for_each(|x| *x *= probe);
        Ok(out)
    }

    /// The volts of the output word's ends, 0 and 65535, at `ch`'s probe tip; `None` for an input it did not sample.
    pub fn limits(&self, ch: AnalogChannel) -> Option<(f32, f32)> {
        let (s, probe) = self.input(ch.index())?;
        let lim = volts(&[0, u16::MAX], ground(s.offset_nv, s.vertical.scale_nv), increment(s.vertical.scale_nv));
        let p = probe as f32;
        Some((lim[0] * p, lim[1] * p))
    }
}

#[cfg(test)]
mod tests;
