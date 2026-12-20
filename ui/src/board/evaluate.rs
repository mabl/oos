// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Evaluate acquisition settings from one snapshot (ADR 9002). No session, saved trigger history,
//! previous result or observation of the running board is an input.

use crate::model::Model;
#[cfg(oos_board = "dho")]
use crate::model::VSCALES;
#[cfg(test)]
use crate::model::{AcqMode, Coupling, Pol, Slope, TrigCoup, TrigMode, TrigType, WhenKind};

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Input {
    pub on: bool,
    pub coupling: Coupling,
    pub band: usize,
    /// Display volts per division at the connector. Offset and trigger level are at the probe tip.
    pub scale: f32,
    pub probe: f32,
    pub offset: f32,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    pub inputs: [Input; 4],
    /// None for a reference or logic input.
    pub source: Option<usize>,
    pub trigger: TrigType,
    pub slope: Slope,
    pub coupling: TrigCoup,
    pub noise: bool,
    pub when: WhenKind,
    pub polarity: Pol,
    pub widths: [f32; 2],
    pub level: f32,
    pub sweep: TrigMode,
    pub mode: AcqMode,
    pub count: u32,
    pub eight: bool,
    pub avg_hw: bool,
    pub segments: usize,
    pub logic: bool,
    /// Zero is Auto. Time is the index into the screen's increasing grid.
    pub depth: u32,
    pub time: usize,
    pub delay: f32,
    pub holdoff: f64,
}

#[cfg(test)]
impl Settings {
    /// Project the settings alone. The holdoff argument keeps the precision of the session request.
    pub fn read(m: &Model, holdoff: f64) -> Self {
        Self {
            inputs: m.ch.each_ref().map(|k| Input {
                on: k.on,
                coupling: k.coupling,
                band: k.bw,
                scale: k.connector_scale(),
                probe: k.probe,
                offset: k.offset,
            }),
            source: (m.trig_ref.is_none() && m.trig_la.is_none()).then_some(m.trig_src),
            trigger: m.trig_type,
            slope: m.slope,
            coupling: m.trig_coup,
            noise: m.trig_nrej,
            when: m.trig_when,
            polarity: m.trig_pol,
            widths: [m.trig_t1, m.trig_t2],
            level: m.trig_level,
            sweep: m.trig_mode,
            mode: m.acq,
            count: m.avg_count,
            eight: m.mho_hires_eight,
            avg_hw: m.avg_hw,
            segments: m.segments,
            logic: m.la.on,
            depth: crate::model::mdepths()[m.mdepth].1 as u32,
            time: m.tscale,
            delay: m.delay,
            holdoff,
        }
    }
}

/// Declaration order is the order of notices, independent of candidate search and command order.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Field {
    Enabled(usize),
    Source,
    Trigger,
    Condition,
    Coupling(usize),
    Scale(usize),
    Band(usize),
    Depth,
    Time,
    Mode,
    Offset(usize),
    Level,
    Position,
    Logic,
    Segments,
    Average,
    Holdoff,
}

#[cfg(test)]
pub(crate) type Holds = Vec<(Field, &'static str)>;

#[cfg(test)]
#[derive(Debug, PartialEq)]
pub(crate) struct Evaluation<P> {
    pub effective: Settings,
    pub plan: P,
    pub holds: Holds,
}

#[cfg(test)]
pub(crate) trait Context {
    type Plan;
    fn resolve(&self, m: &mut Settings, holds: &mut Holds) -> Result<Self::Plan, &'static str>;
}

#[cfg(test)]
pub(crate) fn evaluate<C: Context>(asked: &Settings, context: &C) -> Result<Evaluation<C::Plan>, &'static str> {
    let mut effective = *asked;
    let mut holds = Vec::new();
    for (i, input) in effective.inputs.iter_mut().enumerate() {
        if input.coupling == Coupling::Dc50 {
            input.coupling = Coupling::Dc;
            holds.push((Field::Coupling(i), "only 1 MOhm is admitted"));
        }
        if !(input.scale.is_finite() && input.scale > 0.0 && input.probe.is_finite() && input.probe > 0.0)
            || !input.offset.is_finite()
        {
            return Err("invalid input scale, probe or offset");
        }
    }
    if !effective.level.is_finite() || !effective.delay.is_finite() || !effective.holdoff.is_finite() {
        return Err("invalid trigger level, delay or holdoff");
    }
    let plan = context.resolve(&mut effective, &mut holds)?;
    holds.sort_unstable_by_key(|h| h.0);
    Ok(Evaluation { effective, plan, holds })
}

/// The DHO front-end plan covers only the channels present on this model. Platform feature
/// selection and the DHO acquisition planner stay outside the offset policy.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Dho {
    pub channels: usize,
}

/// Same units as the DHO owner's channel settings, including the probe ratio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DhoInput {
    pub scale: f64,
    pub offset: f64,
    pub probe: f64,
}

impl Dho {
    /// Evaluate each connector independently. An unrelated trigger or
    /// an absent input cannot change this input's offset.
    fn evaluate_input(&self, i: usize, scale: f32, probe: f32, offset: f32) -> Result<Option<DhoInput>, &'static str> {
        if !matches!(self.channels, 2 | 4) {
            return Err("unknown DHO channel count");
        }
        if i >= self.channels {
            return Ok(None);
        }
        let tip = scale * probe;
        let limit = crate::model::Channel::dho_offset_max(scale, probe);
        if !(probe > 0. && tip > 0. && tip.is_finite() && limit.is_finite() && offset.is_finite()) {
            return Err("invalid DHO input scale, probe or offset");
        }
        Ok(Some(DhoInput { scale: tip.into(), offset: offset.clamp(-limit, limit).into(), probe: probe.into() }))
    }
}

#[cfg(test)]
impl Context for Dho {
    type Plan = [Option<DhoInput>; 4];

    fn resolve(&self, m: &mut Settings, holds: &mut Holds) -> Result<Self::Plan, &'static str> {
        let mut plan = [None; 4];
        for (i, k) in m.inputs.iter_mut().enumerate() {
            plan[i] = self.evaluate_input(i, k.scale, k.probe, k.offset)?;
            if let Some(input) = plan[i].filter(|input| input.offset != f64::from(k.offset)) {
                k.offset = input.offset as f32;
                holds.push((Field::Offset(i), "DHO gain range"));
            }
        }
        Ok(plan)
    }
}

#[cfg(oos_board = "dho")]
pub(crate) fn valid_probe(probe: f32) -> bool {
    let context = Dho { channels: crate::model::n_ch() };
    [VSCALES[0], VSCALES[VSCALES.len() - 1]]
        .into_iter()
        .all(|scale| context.evaluate_input(0, scale, probe, 0.).is_ok())
}

#[cfg(oos_board = "dho")]
pub(crate) fn offsets(m: &mut Model, requested: [Option<f32>; 4], changed: [bool; 4]) {
    let context = Dho { channels: crate::model::n_ch() };
    for (i, ch) in m.ch.iter_mut().enumerate() {
        if !changed[i] {
            continue;
        }
        let scale = ch.connector_scale();
        match context.evaluate_input(i, scale, ch.probe, requested[i].unwrap_or(ch.offset)) {
            Ok(Some(input)) => ch.offset = input.offset as f32,
            Ok(None) => {}
            Err(_) => ch.offset = 0.,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
