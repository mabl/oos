// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The started inputs and the trigger the owner can take (ADR 9002).
//! The caller checks feature availability before recording an edit.

use crate::model::{Coupling, Model, TrigType, WhenKind, BWS, BW_AUTO};
use oos_hal::mho::first_frame as ff;

pub(crate) struct Selection {
    pub on: [bool; 4],
    pub source: usize,
    pub trigger: TrigType,
    pub condition: WhenKind,
    pub direct_edge: bool,
}

impl Selection {
    pub fn resolve(start: ff::AcquisitionShape, source: Option<usize>, trigger: TrigType, when: WhenKind) -> Self {
        let on = std::array::from_fn(|i| start.mask() & (1 << i) != 0);
        let acquired = source.filter(|&i| on.get(i) == Some(&true));
        let direct_edge = acquired.is_some() && trigger == TrigType::Edge;
        let source = acquired.unwrap_or(start.trigger().index());
        let trigger = if trigger == TrigType::Pulse { trigger } else { TrigType::Edge };
        let condition = match (trigger, when) {
            (TrigType::Pulse, WhenKind::Off | WhenKind::Out) => WhenKind::Gt,
            _ => when,
        };
        Self { on, source, trigger, condition, direct_edge }
    }

    pub fn band(active: bool, band: usize) -> usize {
        if active && !matches!(BWS.get(band).map(|b| b.1), Some(0 | 20)) {
            BW_AUTO
        } else {
            band
        }
    }

    pub fn coupling(value: Coupling) -> Coupling {
        if value == Coupling::Dc50 {
            Coupling::Dc
        } else {
            value
        }
    }
}

/// The layout, memory and rate cells used by both selection and the
/// remaining holds on this pass. Calibration stays under the board lock.
#[derive(Clone, Copy)]
pub(crate) struct Start {
    pub shape: ff::AcquisitionShape,
    pub ceiling: ff::DepthCeiling,
    pub ready: bool,
    /// Whether shortened 1k batches are switched on (`fast_1k`).
    pub fast_1k: bool,
}

impl Start {
    pub fn current() -> Option<Self> {
        let (shape, _) = super::own_started()?;
        let (ceiling, ready) = (super::own_ceiling(shape), super::stray_ready());
        Some(Self { shape, ceiling, ready, fast_1k: super::fast_1k() })
    }
}

/// Reconsider a held selection without replaying the source edit.
/// A board hold must never save a second copy of the source's levels.
pub(crate) fn restore(
    selected: Selection,
    m: &mut Model,
    source: Option<usize>,
    trigger: TrigType,
    when: WhenKind,
    bands: [Option<usize>; 4],
    coupling: [Option<Coupling>; 4],
) {
    if source == Some(selected.source) && m.trig_ref.is_none() && m.trig_la.is_none() {
        m.trig_src = selected.source;
    }
    if trigger == selected.trigger {
        m.trig_type = trigger;
    }
    if when == selected.condition {
        m.trig_when = when;
    }
    for (i, k) in m.ch.iter_mut().enumerate() {
        if let Some(band) = bands[i].filter(|&b| Selection::band(selected.on[i], b) == b) {
            k.bw = band;
        }
        if let Some(value) = coupling[i] {
            k.coupling = Selection::coupling(value);
        }
    }
    m.mho_rate_held = !selected.direct_edge;
}
