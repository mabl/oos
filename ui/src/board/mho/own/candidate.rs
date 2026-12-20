// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host preview only. Entering AFE shadows and ADC replay still need preflight before any application.

use super::{calibrated, counter, effective_at, ff, Asked, Own, Sweep};
use crate::board::evaluate::{evaluate, Evaluation, Settings};
use crate::board::mho::evaluate::{Plan, Snapshot};
use crate::board::CounterWant;
use crate::model::{AcqMode, Coupling, TrigMode, TrigType};
use oos_hal::mho::start_inputs::fitted;

/// Bound at hand-over. The payloads are the five checked calibration files in layout_books order.
pub(super) struct Start {
    pub shape: ff::AcquisitionShape,
    pub channels: usize,
    pub selector: u32,
    /// Owner admission at hand-over, including the explicit counter opt-in.
    pub counter_enabled: bool,
    pub payloads: [Vec<u8>; 5],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Request {
    pub settings: Settings,
    /// Physical input and its saved level at the probe tip.
    pub counter: Option<(CounterWant, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Demand {
    pub displayed: u32,
    pub shape: ff::AcquisitionShape,
    pub counter: Option<CounterWant>,
}

pub(super) struct Candidate {
    pub requested: Request,
    pub current: ff::Scope,
    pub desired: Demand,
    pub evaluated: Evaluation<Plan>,
    pub asked: Asked,
    pub inputs: [Option<(ff::Settings, ff::Cal)>; 4],
    pub conversion: ff::Conversion,
    pub counter_hold: Option<&'static str>,
}

impl Candidate {
    pub fn qualification_hold(&self) -> &'static str {
        if self.desired.displayed != self.desired.shape.mask() {
            "hidden input publication is unqualified"
        } else {
            "capture retirement and first-frame freshness are unqualified"
        }
    }
}

fn check_applied(owner: &Own) -> Result<(), &'static str> {
    for (_, ch) in owner.scope().shape.active() {
        let afe = if ch == owner.primary {
            &owner.afe
        } else {
            &owner.others[ch.index()].as_ref().ok_or("missing applied input")?.afe
        };
        if afe.words()[0x2f] & 1 != 0 {
            return Err("applied input requires 1 MOhm");
        }
    }
    Ok(())
}

impl Start {
    pub fn plan(&self, owner: &Own, requested: Request, stopped: bool, stamp: u64) -> Result<Candidate, String> {
        let current = owner.scope();
        if !owner.session.can_request_stop() {
            return Err("no configured acquisition".into());
        }
        if !matches!(self.channels, 2 | 4) || self.selector != owner.book.model {
            return Err("invalid unit binding".into());
        }
        fitted(self.shape, self.channels)?;
        check_applied(owner)?;
        let mut m = requested.settings;
        if m.mode != AcqMode::Normal || m.trigger != TrigType::Edge || m.logic {
            return Err("layout changes require analog Normal Edge".into());
        }
        let source = ff::AnalogChannel::from_index(m.source.ok_or("no analog source")?)?;
        let displayed = m.inputs.iter().enumerate().fold(0, |mask, (i, k)| mask | (u32::from(k.on) << i));
        let mut mask = displayed | source.mask();
        let counter_hold = match requested.counter {
            None => None,
            Some(_) if stopped => Some("counter stopped"),
            Some(_) if m.sweep == TrigMode::Single => Some("counter requires continuous acquisition"),
            Some(_) if !self.counter_enabled => Some("counter disabled"),
            Some(_) if !counter::supported(&owner.average_unit) => Some("counter unavailable on this unit"),
            Some((w, _)) if w.ch >= self.channels || w.mode > 2 => Some("unsupported counter request"),
            Some((w, level)) if w.ch != source.index() && !level.is_finite() => Some("invalid counter level"),
            Some((w, _)) => {
                mask |= 1 << w.ch;
                None
            }
        };
        let counter = requested.counter.filter(|_| counter_hold.is_none());
        let shape = fitted(ff::AcquisitionShape::from_mask(mask, source)?, self.channels)?;
        let desired = Demand { displayed, shape, counter: counter.map(|c| c.0) };
        // Evaluate the acquired inputs together. The display flags remain the user's own.
        for (i, input) in m.inputs.iter_mut().enumerate() {
            input.on = mask & (1 << i) != 0;
            if input.on && input.coupling == Coupling::Dc50 {
                return Err("layout changes require 1 MOhm".into());
            }
        }
        let books = ff::layout_books(self.payloads.each_ref().map(Vec::as_slice), self.selector, shape)?;
        let mut limits = [None, None, None, None];
        for (lane, ch) in shape.active() {
            let book = books[lane].as_ref().ok_or("missing target calibration")?;
            limits[ch.index()] = Some([book.offset_limits(ff::Band::Full), book.offset_limits(ff::Band::Limit20)]);
        }
        let ctx = Snapshot {
            start: shape,
            memory: owner.unit_limits.mem(shape.lanes() as usize, false),
            seeded: true,
            stray: false,
            limits: limits.each_ref().map(Option::as_ref),
        };
        let mut evaluated = evaluate(&m, &ctx)?;
        for (i, k) in evaluated.effective.inputs.iter_mut().enumerate() {
            k.on = requested.settings.inputs[i].on;
        }
        owner.session.check_layout(self.channels, &owner.unit_limits, shape, evaluated.plan.view)?;
        let diff = ff::CarriedDifferences::between(current, shape);
        if diff != ff::CarriedDifferences::default() {
            return Err(format!("unqualified carried fields: {diff:?}"));
        }
        let want = &mut evaluated.plan.want;
        if let Some((w, level)) = counter.filter(|(w, _)| w.ch != source.index()) {
            want.chans.iter_mut().find(|c| c.ch == w.ch + 1).ok_or("missing counter input")?.counter_level =
                Some(level);
        }
        let asked = effective_at(shape, want, stamp, false, false).ok_or("invalid target request")?;
        let sweep = if asked.auto { Sweep::Auto } else { Sweep::Normal };
        let mut inputs = [None, None, None, None];
        for (lane, ch) in shape.active() {
            let i = ch.index();
            let w = if ch == source { asked.vertical } else { asked.others[i] }.ok_or("missing input")?;
            let book = books[lane].as_ref().ok_or("missing target book")?;
            inputs[i] = Some(calibrated(&w, sweep, |v| book.cal(&v))?);
        }
        let conversion = ff::Conversion::direct(shape, evaluated.plan.view, |ch| {
            let i = ch.index();
            (inputs[i].as_ref().expect("checked active input").0, f64::from(evaluated.effective.inputs[i].probe))
        });
        Ok(Candidate { requested, current, desired, evaluated, asked, inputs, conversion, counter_hold })
    }
}
