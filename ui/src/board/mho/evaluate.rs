// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own path's admission decision, before publication. Only the caller observes the owner.

use super::{
    edge_coupling, nearest_timebase, screen_delay, screen_nv, screen_position, Chan, Holdoff, OffsetLimits, Trig, Want,
};
use crate::board::evaluate::{Context, Field, Holds, Settings};
use crate::model::{
    tscales, AcqMode, Coupling, Pol, Slope, TrigCoup, TrigMode, TrigType, WhenKind, BWS, BW_20M, BW_AUTO,
};
use oos_hal::mho::{first_frame as ff, tpu, vertical::Vertical};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Snapshot<'a> {
    pub start: ff::AcquisitionShape,
    pub memory: u64,
    pub seeded: bool,
    pub stray: bool,
    pub limits: [Option<&'a OffsetLimits>; 4],
}

#[derive(Debug, PartialEq)]
pub(crate) struct Plan {
    pub want: Want,
    pub view: ff::View,
    pub ticks: i64,
}

fn processing(m: &Settings) -> ff::Processing {
    match m.mode {
        AcqMode::Normal => ff::Processing::Normal,
        AcqMode::Peak => ff::Processing::Peak,
        AcqMode::HiRes => ff::Processing::HighRes(if m.eight { ff::HighRes::Eight } else { ff::HighRes::Six }),
        AcqMode::Average => ff::Processing::Average(m.count),
    }
}

fn layout(m: &mut Settings, start: ff::AcquisitionShape, holds: &mut Holds) -> usize {
    for (i, k) in m.inputs.iter_mut().enumerate() {
        let on = start.mask() & (1 << i) != 0;
        if k.on != on {
            k.on = on;
            holds.push((Field::Enabled(i), "started inputs"));
        }
    }
    let source = m.source.filter(|&i| m.inputs.get(i).is_some_and(|k| k.on)).unwrap_or(start.trigger().index());
    if m.source != Some(source) {
        m.source = Some(source);
        holds.push((Field::Source, "trigger requires an acquired input"));
    }
    if !matches!(m.trigger, TrigType::Edge | TrigType::Pulse) {
        m.trigger = TrigType::Edge;
        holds.push((Field::Trigger, "only Edge and Pulse are covered"));
    }
    if m.trigger == TrigType::Pulse && matches!(m.when, WhenKind::Off | WhenKind::Out) {
        m.when = WhenKind::Gt;
        holds.push((Field::Condition, "unsupported pulse condition"));
    }
    source
}

fn gains(m: &mut Settings, holds: &mut Holds) -> [i64; 4] {
    let ladder = oos_hal::mho::board::scale_ladder();
    std::array::from_fn(|i| {
        let k = &mut m.inputs[i];
        if !k.on {
            return 0;
        }
        let display = k.scale.clamp(0.001, 10.0);
        if k.scale != display {
            k.scale = display;
            holds.push((Field::Scale(i), "1 MOhm gain range"));
        }
        // Compare in display precision: one ULP above a key needs the next covering gain.
        ladder.iter().copied().find(|&nv| (nv as f64 / 1e9) as f32 >= display).unwrap_or(ff::SCALE_MAX_NV)
    })
}

// Choose the adjacent inward float if the endpoint rounds outside the owner's integer range.
fn endpoint(nv: i64, probe: f64, upper: bool) -> f32 {
    let value = (nv as f64 / 1e9 * probe) as f32;
    let read = screen_nv(f64::from(value) / probe);
    if upper && read > nv {
        value.next_down()
    } else if !upper && read < nv {
        value.next_up()
    } else {
        value
    }
}

impl Snapshot<'_> {
    /// Explore only Normal coverage here. An explicit selector stays explicit. For Auto, first
    /// judge the prepared record, then try the selectors nearest its size if the floor does not fit.
    fn candidate(
        &self,
        m: &Settings,
        mode: ff::Processing,
        ts: &[f32],
        direct_normal_edge: bool,
    ) -> Option<(usize, ff::View)> {
        let shape = self.start;
        if !shape.supports_processing(mode) {
            return None;
        }
        let lanes = shape.lane_mode();
        let ceiling = ff::DepthCeiling::new(lanes, self.memory);
        let cells = ff::RateCells::when(self.stray, m.trigger == TrigType::Edge, mode);
        let bound = if mode.average_count().is_some() {
            ceiling.points().min(ff::average_depth_bound(shape.is_pair()))
        } else {
            ceiling.points()
        };
        let selectors = || ff::DEPTHS.into_iter().filter(|&d| d <= bound && lanes.supported_depth(d));
        let deepest = selectors().next_back()?;
        let at = |i: usize| {
            let timebase_fs = ff::timebase_key(*ts.get(i)? as f64)?;
            let normal = |depth| {
                let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
                let v = shape.view(&h, ff::Processing::Normal, cells).ok()?;
                // Use the cells the owner sees. Suppressing a cell here would only defer
                // the promotion until the owner or a second evaluation saw the same settings.
                let direct = direct_normal_edge && i == m.time && depth == m.depth;
                (v.depth <= bound && (direct || v.rate <= ff::RATE_MAX)).then_some(v)
            };
            let mut target = m.depth;
            if target == ff::AUTO_DEPTH {
                target = ff::auto_depth(timebase_fs, lanes, cells);
                if target <= bound {
                    if let Some(v) = normal(ff::AUTO_DEPTH) {
                        return Some(v);
                    }
                }
            }
            selectors().filter_map(normal).min_by_key(|v| (v.depth.abs_diff(target), v.depth))
        };
        let (i, normal) = match at(m.time) {
            Some(v) => (m.time, v),
            None => {
                let i = nearest_timebase(ts, m.time, |i| at(i).is_some())?;
                (i, at(i)?)
            }
        };
        // Peak can exceed both the memory ceiling and the rate limit. Apply the ceiling first.
        let mut h = normal.h;
        if h.depth == ff::AUTO_DEPTH && ff::prepared_auto_depth(h.timebase_fs, lanes, mode, cells) > bound {
            h.depth = deepest;
        }
        let v = shape.view(&h, mode, cells).ok()?;
        (v.depth <= bound).then_some((i, v))
    }

    fn record(
        &self,
        m: &mut Settings,
        holds: &mut Holds,
        ts: &[f32],
        direct_normal_edge: bool,
    ) -> Result<ff::View, &'static str> {
        if m.time >= ts.len() {
            return Err("unknown time base");
        }
        let (time, v) = match self.candidate(m, processing(m), ts, direct_normal_edge) {
            Some(result) => result,
            None if m.mode != AcqMode::Normal => {
                let normal = self.candidate(m, ff::Processing::Normal, ts, false).ok_or("no covered record")?;
                m.mode = AcqMode::Normal;
                holds.push((Field::Mode, "mode not covered on this layout and record"));
                normal
            }
            None => return Err("no covered record"),
        };
        if m.depth != v.h.depth {
            holds.push((Field::Depth, "nearest record within layout, memory, mode and time limits"));
            m.depth = v.h.depth;
        }
        if m.time != time {
            holds.push((Field::Time, "no covered depth at the requested time base"));
            m.time = time;
        }
        Ok(v)
    }

    fn inputs(
        &self,
        m: &mut Settings,
        gain: [i64; 4],
        high: bool,
        holds: &mut Holds,
    ) -> Result<Vec<Chan>, &'static str> {
        let mut channels = Vec::new();
        for (i, k) in m.inputs.iter_mut().enumerate() {
            let band = if high {
                BW_20M
            } else if k.on && !matches!(BWS.get(k.band).map(|x| x.1), Some(0 | 20)) {
                BW_AUTO
            } else {
                k.band
            };
            if k.band != band {
                k.band = band;
                holds.push((Field::Band(i), if high { "1 GSa/s requires 20 MHz" } else { "unsupported bandwidth" }));
            }
            if !k.on {
                continue;
            }
            let table = self.limits[i].ok_or("missing input calibration")?;
            let limit = table[usize::from(band == BW_20M)]
                .iter()
                .find(|x| x.0 == gain[i])
                .and_then(|x| x.1)
                .filter(|&x| x >= 0)
                .ok_or("refused gain or bandwidth calibration")?;
            let probe = f64::from(k.probe);
            if screen_nv(f64::from(k.offset) / probe).unsigned_abs() > limit as u64 {
                // The owner accepts whole microvolts. First take the largest legal code;
                // only then choose a screen float which reads back inside that code.
                k.offset = endpoint(limit / 1000 * 1000, probe, true).copysign(k.offset);
                holds.push((Field::Offset(i), "calibrated gain and bandwidth range"));
            }
            let offset = f64::from(k.offset) / probe;
            if screen_nv(offset).unsigned_abs() > limit as u64 {
                return Err("offset rounds outside calibration");
            }
            channels.push(Chan {
                ch: i + 1,
                scale: gain[i] as f64 / 1e9,
                probe,
                vertical: Vertical {
                    offset,
                    ac: k.coupling == Coupling::Ac,
                    bw_mhz: if band == BW_20M { 20 } else { 0 },
                },
                gnd: k.coupling == Coupling::Gnd,
                fifty: false,
            });
        }
        Ok(channels)
    }
}

fn trigger(m: &mut Settings, source: usize, gain: i64, holds: &mut Holds) -> Result<Trig, &'static str> {
    let pulse = if m.trigger == TrigType::Pulse {
        let [a, b] = m.widths.map(|s| (f64::from(s) * 1e15).round() as i64);
        let (when, bounds) = match m.when {
            WhenKind::Gt => (ff::PulseWhen::Greater, (a, b)),
            WhenKind::Lt => (ff::PulseWhen::Less, (b, a)),
            WhenKind::In => (ff::PulseWhen::Within, (a, b)),
            _ => return Err("unsupported pulse condition"),
        };
        let pol = if m.polarity == Pol::Pos { ff::PulsePolarity::Positive } else { ff::PulsePolarity::Negative };
        Some(Ok(ff::Pulse::new(pol, when, bounds)?))
    } else {
        None
    };
    let coupling = edge_coupling(if pulse.is_some() { TrigCoup::Dc } else { m.coupling });
    let k = m.inputs[source];
    let probe = f64::from(k.probe);
    let (lo, hi) = coupling.level_limits(screen_nv(f64::from(k.offset) / probe), gain);
    let level = screen_nv(f64::from(m.level) / probe);
    if !(lo..=hi).contains(&level) {
        m.level = endpoint(level.clamp(lo, hi), probe, level > hi);
        holds.push((Field::Level, "comparator range at the effective gain"));
    }
    if !(lo..=hi).contains(&screen_nv(f64::from(m.level) / probe)) {
        return Err("level rounds outside comparator range");
    }
    let slope = match m.slope {
        Slope::Rise => tpu::Slope::Rising,
        Slope::Fall => tpu::Slope::Falling,
        Slope::Either => tpu::Slope::Either,
    };
    Ok(Trig {
        ch: source + 1,
        level: m.level.into(),
        slope,
        filter: ff::EdgeFilter { coupling, noise_reject: m.noise },
        pulse,
    })
}

impl Context for Snapshot<'_> {
    type Plan = Plan;

    fn resolve(&self, m: &mut Settings, holds: &mut Holds) -> Result<Plan, &'static str> {
        if !self.seeded {
            return Err("awaiting hand-over");
        }
        let requested_source = m.source;
        let normal_edge = m.mode == AcqMode::Normal && m.trigger == TrigType::Edge;
        let source = layout(m, self.start, holds);
        let gain = gains(m, holds);
        let ts = tscales();
        let v = self.record(m, holds, &ts, normal_edge && requested_source == Some(source))?;
        let chans = self.inputs(m, gain, v.rate == ff::SINGLE_HIGH_RATE, holds)?;
        let trig = trigger(m, source, gain[source], holds)?;
        if screen_position(m.delay, v.dt).unsigned_abs() > v.delay_limit() as u64 {
            m.delay = screen_delay(screen_position(m.delay, v.dt), v.dt, v.delay_limit());
            holds.push((Field::Position, "position outside the final record"));
        }
        let h = ff::Horizontal { delay_fs: screen_position(m.delay, v.dt), ..v.h };
        let cells = ff::RateCells::when(self.stray, trig.pulse.is_none(), v.processing);
        let view = self.start.view(&h, v.processing, cells).map_err(|_| "invalid final view")?;
        if m.logic {
            m.logic = false;
            holds.push((Field::Logic, "logic acquisition unavailable"));
        }
        if m.segments != 0 && matches!(m.mode, AcqMode::HiRes | AcqMode::Average) {
            m.segments = 0;
            holds.push((Field::Segments, "mode requires an unsegmented record"));
        }
        if m.mode == AcqMode::Average && !m.avg_hw {
            m.avg_hw = true;
            holds.push((Field::Average, "Average requires FPGA processing"));
        }
        let request = Holdoff::new(m.holdoff).ok_or("invalid holdoff")?;
        if request.held() {
            holds.push((Field::Holdoff, Holdoff::BUDGET));
        }
        m.holdoff = request.0.min(Holdoff::LIVE);
        let ticks = super::own_holdoff(m.holdoff)? / ff::CLOCK_CYCLE_FS;
        // Clear generations and the arm intent belong to publication, outside this settings plan.
        let want = Want {
            chans,
            tdiv: ts[m.time].into(),
            trig,
            peak: m.mode == AcqMode::Peak,
            processing: v.processing,
            average_clear: 0,
            depth: (m.depth != 0).then_some((v.rate as f64, m.depth)),
            la: None,
            auto: m.sweep == TrigMode::Auto,
            single: m.sweep == TrigMode::Single,
            single_armed: false,
            holdoff: (ticks * ff::CLOCK_CYCLE_FS) as f64 / 1e15,
            delay: h.delay_fs as f64 / 1e15,
            own_seeded: true,
        };
        Ok(Plan { want, view, ticks })
    }
}
