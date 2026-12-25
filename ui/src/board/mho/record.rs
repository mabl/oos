// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Time base, depth and processing on the own path (ADR 9002).

use super::{nearest_timebase, selection::Start};
use crate::model::{mdepths, tscales, AcqMode, MhoRecord, Model, TrigType};
use oos_hal::mho::first_frame as ff;

#[derive(Clone, Copy)]
pub(super) struct Record {
    pub time: usize,
    pub depth: u32,
    pub edge: bool,
    pub direct: bool,
}

pub(super) fn processing(mode: AcqMode, count: u32, eight: bool) -> ff::Processing {
    match mode {
        AcqMode::Normal => ff::Processing::Normal,
        AcqMode::Peak => ff::Processing::Peak,
        AcqMode::HiRes => ff::Processing::HighRes(if eight { ff::HighRes::Eight } else { ff::HighRes::Six }),
        AcqMode::Average => ff::Processing::Average(count),
    }
}

/// Only the admitted mode can suppress segments or require FPGA Average.
pub(super) fn controls(mode: AcqMode, segments: usize, avg_hw: bool) -> (usize, bool) {
    match mode {
        AcqMode::Average => (0, true),
        AcqMode::HiRes => (0, avg_hw),
        _ => (segments, avg_hw),
    }
}

impl Start {
    pub(super) fn select(
        &self,
        m: &mut Model,
        request: MhoRecord,
        pin: &mut impl FnMut(bool, &'static str) -> bool,
    ) -> Option<ff::View> {
        let ts = tscales();
        let depths = mdepths();
        let (time, asked) = (request.time, request.depth);
        let depth = depths[asked].1 as u32;
        let edge = m.trig_type == TrigType::Edge;
        let direct = !m.mho_rate_held && request.mode == AcqMode::Normal && edge;
        let r = Record { time, depth, edge, direct };
        let mode = processing(request.mode, m.avg_count, m.mho_hires_eight);
        let (step, view) = self.resolve(r, mode, &ts)?;
        let applied = if view.processing == mode { request.mode } else { AcqMode::Normal };
        pin(applied != m.acq && applied != request.mode, "the acquisition mode");
        m.acq = applied;
        let selected = depths.iter().position(|d| d.1 == u64::from(view.h.depth))?;
        m.mho_rate_held = !direct || selected != asked || step != time;
        pin(step != m.tscale && step != time, "the time base");
        if selected != m.mdepth && selected != asked {
            for why in self.depth_reasons(depth, m, view.h.timebase_fs) {
                pin(true, why);
            }
        }
        (m.tscale, m.mdepth) = (step, selected);
        Some(view)
    }

    pub(crate) fn time_detail(&self, a: &Model, m: &Model) -> &'static str {
        // The requested selector can itself fit in memory while the only
        // selector that covers this time base exceeds the unit's limit.
        let lanes = self.shape.lane_mode();
        if self.ceiling.points() < lanes.depth_max() {
            let layout = Self { ceiling: ff::DepthCeiling::new(lanes, lanes.depth_max().into()), ..*self };
            let r = Record {
                time: a.tscale,
                depth: mdepths()[a.mdepth].1 as u32,
                edge: m.trig_type == TrigType::Edge,
                direct: false,
            };
            let mode = processing(a.acq, m.avg_count, m.mho_hires_eight);
            if layout.resolve(r, mode, &tscales()).is_some_and(|(i, _)| i == r.time) {
                return "This time base needs more memory than the unit allows";
            }
        }
        "No record fits this time base"
    }

    pub(crate) fn depth_detail(&self, asked: usize, m: &Model) -> String {
        let Some(fs) = ff::timebase_key(tscales()[m.tscale].into()) else {
            return "No covered time base".into();
        };
        self.depth_reasons(mdepths()[asked].1 as u32, m, fs).join(", ")
    }

    fn depth_reasons(&self, depth: u32, m: &Model, time_fs: i64) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        let lanes = self.shape.lane_mode();
        let covered = depth.min(lanes.depth_max());
        if depth > covered {
            reasons.push("the memory depth for the active channels");
        }
        if m.acq == AcqMode::Average && covered > ff::average_depth_bound(self.shape.is_pair()) {
            reasons.push(super::AVERAGE_BOUND_HOLD);
        }
        if !self.ceiling.admits(covered) {
            reasons.push(super::DEPTH_CEILING_HOLD);
        }
        if reasons.is_empty() {
            let mode = processing(m.acq, m.avg_count, m.mho_hires_eight);
            let cells = ff::RateCells::when(self.ready, m.trig_type == TrigType::Edge, mode);
            let over =
                depth == ff::AUTO_DEPTH && ff::prepared_auto_depth(time_fs, lanes, mode, cells) > self.ceiling.points();
            reasons.push(if over { super::AUTO_CEILING_HOLD } else { "the memory depth at this time base" });
        }
        reasons
    }

    /// A rejected candidate leaves no cuts behind. Start Normal once from the same
    /// selectors, with its own cells and without permission for the high rate.
    pub(super) fn resolve(&self, r: Record, mode: ff::Processing, ts: &[f32]) -> Option<(usize, ff::View)> {
        match self.candidate(r, mode, ts) {
            None if mode != ff::Processing::Normal => {
                self.candidate(Record { direct: false, ..r }, ff::Processing::Normal, ts)
            }
            result => result,
        }
    }

    /// Explore only Normal coverage here. An explicit selector stays explicit. For Auto, first
    /// judge the prepared record, then try the selectors nearest its size if the floor does not fit.
    fn candidate(&self, r: Record, mode: ff::Processing, ts: &[f32]) -> Option<(usize, ff::View)> {
        let shape = self.shape;
        if !shape.supports_processing(mode) || r.time >= ts.len() {
            return None;
        }
        let lanes = shape.lane_mode();
        let cells = ff::RateCells::when(self.ready, r.edge, mode);
        let bound = if mode.average_count().is_some() {
            self.ceiling.points().min(ff::average_depth_bound(shape.is_pair()))
        } else {
            self.ceiling.points()
        };
        let selectors = || ff::DEPTHS.into_iter().filter(|&d| d <= bound && lanes.supported_depth(d));
        let at = |i: usize| {
            let timebase_fs = ff::timebase_key(*ts.get(i)? as f64)?;
            let normal = |depth| {
                let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
                let v = shape.view(&h, ff::Processing::Normal, cells).ok()?;
                let v = Some(v).filter(|v| self.fast_1k || !v.short_batch(lanes))?;
                let direct = r.direct && i == r.time && depth == r.depth;
                (v.depth <= bound && (direct || v.rate <= ff::RATE_MAX)).then_some(v)
            };
            let target = if r.depth == ff::AUTO_DEPTH { ff::auto_depth(timebase_fs, lanes, cells) } else { r.depth };
            if target <= bound && (r.depth == ff::AUTO_DEPTH || lanes.supported_depth(r.depth)) {
                if let Some(v) = normal(r.depth) {
                    return Some(v);
                }
            }
            selectors().filter_map(normal).min_by_key(|v| (v.depth.abs_diff(target), v.depth))
        };
        let (i, normal) = match at(r.time) {
            Some(v) => (r.time, v),
            None => {
                let i = nearest_timebase(ts, r.time, |i| at(i).is_some())?;
                (i, at(i)?)
            }
        };
        if mode == ff::Processing::Normal {
            return Some((i, normal));
        }
        // Peak can exceed both the memory ceiling and the rate limit. Apply the ceiling first.
        let mut h = normal.h;
        if h.depth == ff::AUTO_DEPTH && ff::prepared_auto_depth(h.timebase_fs, lanes, mode, cells) > bound {
            h.depth = selectors().next_back()?;
        }
        let v = shape.view(&h, mode, cells).ok()?;
        (v.depth <= bound).then_some((i, v))
    }
}
