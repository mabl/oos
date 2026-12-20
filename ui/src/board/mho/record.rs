// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Time base and depth selection for one candidate mode (ADR 9002).

use super::{nearest_timebase, selection::Start};
use oos_hal::mho::first_frame as ff;

#[derive(Clone, Copy)]
pub(super) struct Record {
    pub time: usize,
    pub depth: u32,
    pub edge: bool,
    pub direct: bool,
}

impl Start {
    /// Explore only Normal coverage here. An explicit selector stays explicit. For Auto, first
    /// judge the prepared record, then try the selectors nearest its size if the floor does not fit.
    pub(super) fn candidate(&self, r: Record, mode: ff::Processing, ts: &[f32]) -> Option<(usize, ff::View)> {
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
