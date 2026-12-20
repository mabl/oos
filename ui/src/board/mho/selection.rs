// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The started inputs and the trigger the owner can take (ADR 9002).
//! The caller checks feature availability before recording an edit.

use crate::model::{mdepths, tscales, Coupling, Model, TrigType, WhenKind, BWS, BW_AUTO};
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

/// Only a substitution at the high-rate cell needs another record.
/// Search with the ready cells so that the selected record also stays
/// below 1 GSa/s when evaluated without the publication's rate limit.
pub(crate) fn guard_high_rate(
    m: &mut Model,
    start: ff::AcquisitionShape,
    ceiling: ff::DepthCeiling,
    ready: bool,
) -> bool {
    if !ready || start.lanes() != 1 || m.trig_type == TrigType::Pulse || m.acq != crate::model::AcqMode::Normal {
        return false;
    }
    let cells = ff::RateCells::when(ready, true, ff::Processing::Normal);
    let ts = tscales();
    let view = |i: usize, depth| {
        let timebase_fs = ff::timebase_key(ts[i].into())?;
        let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
        start.view(&h, ff::Processing::Normal, cells).ok()
    };
    let Some(timebase_fs) = ff::timebase_key(ts[m.tscale].into()) else { return false };
    let requested = mdepths()[m.mdepth].1 as u32;
    let depth = super::auto_within(requested, timebase_fs, start, cells, ceiling);
    let depth = if ceiling.admits(depth) { depth } else { ceiling.selector() };
    let Some(high) = view(m.tscale, depth).filter(|v| v.rate == ff::SINGLE_HIGH_RATE) else { return false };
    let safe = mdepths()
        .iter()
        .enumerate()
        .filter_map(|(j, &(_, d))| {
            let d = d as u32;
            let safe = d != ff::AUTO_DEPTH && ceiling.admits(d) && view(m.tscale, d)?.rate <= ff::RATE_MAX;
            safe.then_some((d.abs_diff(high.depth), d, j))
        })
        .min();
    if let Some((_, _, j)) = safe {
        m.mdepth = j;
    } else {
        // A 1k ceiling can leave only the high-rate cell at 100 ns/div.
        let covered = |i| view(i, depth).is_some_and(|v| ceiling.admits(v.depth) && v.rate <= ff::RATE_MAX);
        let Some(i) = super::nearest_timebase(&ts, m.tscale, covered) else { return false };
        m.tscale = i;
        if depth != requested {
            m.mdepth = mdepths().iter().position(|d| d.1 == u64::from(depth)).unwrap_or(m.mdepth);
        }
    }
    true
}

/// The layout, memory and rate cells used by both selection and the
/// remaining holds on this pass. Calibration stays under the board lock.
#[derive(Clone, Copy)]
pub(crate) struct Start {
    pub shape: ff::AcquisitionShape,
    pub ceiling: ff::DepthCeiling,
    pub ready: bool,
}

impl Start {
    pub fn current() -> Option<Self> {
        let (shape, _) = super::own_started()?;
        Some(Self { shape, ceiling: super::own_ceiling(shape), ready: super::stray_ready() })
    }
}

/// Reconsider a held selection without replaying the source edit.
/// A board hold must never save a second copy of the source's levels.
pub(crate) fn restore(
    start: Start,
    m: &mut Model,
    source: Option<usize>,
    trigger: TrigType,
    when: WhenKind,
    bands: [Option<usize>; 4],
    coupling: [Option<Coupling>; 4],
) {
    let selected = Selection::resolve(start.shape, source, trigger, when);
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
