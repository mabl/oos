// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Apply a fixed group of two, three or four analog inputs.

use super::*;
use crate::mho::{range::ChannelAdc, tpu::Slope};

/// One active lane's comparator coordinates and waveform configuration.
#[derive(Clone, Copy)]
pub struct GroupWave {
    pub settings: Settings,
    pub wave: Wave,
}

/// Entries are indexed by wire lane. Only a three-input group has a hole.
pub type GroupWaves = [Option<GroupWave>; 4];

impl AcquisitionShape {
    pub fn supports_processing(self, processing: Processing) -> bool {
        processing == Processing::Normal || self.lane_mode() != LaneMode::Quad
    }

    /// The view of `h` in this layout with `processing` and the rate `cells` (`horizontal::view_at`).
    pub fn view(self, h: &Horizontal, processing: Processing, cells: RateCells) -> Result<View, String> {
        if !self.supports_processing(processing) {
            return Err("this capture mask covers Normal acquisition only".into());
        }
        view_at(h, self.lane_mode(), processing, cells)
    }

    /// `view` again for a prepared view `v`, with the cells it was taken with (`RateCells::of`).
    pub fn view_again(self, v: &View) -> Result<View, String> {
        self.view(&v.h, v.processing, RateCells::of(v))
    }

    /// This layout's record ceiling on a unit with `limits` (`DepthCeiling::of`).
    pub fn depth_ceiling(self, limits: &crate::model::Limits) -> DepthCeiling {
        DepthCeiling::of(limits, self.lane_mode())
    }

    /// `view`, refused where the prepared record (Auto's included) is above `ceiling`.
    pub fn view_within(
        self,
        h: &Horizontal,
        processing: Processing,
        cells: RateCells,
        ceiling: DepthCeiling,
    ) -> Result<View, String> {
        let v = self.view(h, processing, cells)?;
        ceiling.check(v.depth)?;
        Ok(v)
    }

    fn check_waves<T>(self, waves: &[Option<T>; 4]) -> Result<(), String> {
        if (0..4).all(|lane| self.physical_input(lane).is_some() == waves[lane].is_some()) {
            Ok(())
        } else {
            Err("waveform settings do not match the capture mask".into())
        }
    }
}

pub(super) fn start_group(
    io: &mut impl Io,
    shape: AcquisitionShape,
    channels: [Option<(&Cal, &Settings)>; 4],
    h: &Horizontal,
    (adc, fpga): (&mut Shadows, &mut Fpga),
    afe: &mut [Option<AfeShadow>; 4],
) -> Result<(Scope, View), String> {
    if shape.lanes() == 1 {
        return Err("grouped start requires at least two inputs".into());
    }
    shape.check_waves(&channels)?;
    shape.check_waves(afe)?;
    let v = shape.view(h, Processing::Normal, RateCells::STANDARD)?;
    let master_lane = shape.wire_lane(shape.trigger()).expect("active trigger");
    let (master, settings) = channels[master_lane].expect("checked capture mask");
    let mut next = *afe;
    let mut ops = std::array::from_fn::<_, 4, _>(|_| Vec::new());
    let mut wave = [None; 4];
    for (lane, ch) in shape.active() {
        let (cal, settings) = channels[lane].expect("checked capture mask");
        let shadow = next[lane].as_mut().expect("checked capture mask");
        if shadow.channel != ch || cal.selection.channel != ch.index() || cal.adc != master.adc {
            return Err("the calibration inputs are not of the configured channel mode".into());
        }
        check_start(cal, settings)?;
        ops[lane] = afe_input(&mut shadow.words, cal, OffsetDac::of(cal).code(settings.offset_nv))?;
        check_before(fpga, &ops[lane])?;
        wave[lane] = Some((wpu(cal.record.gain), settings.vertical.band));
    }
    let mut seq = Seq { io, r: Report::default(), s: Scope { fpga: *fpga, shape, ..Scope::default() } };
    let mode = checked_group_mode(shape, &master.adc)?;
    seq.tail();
    for (lane, ch) in shape.active() {
        seq.bracketed_for(ch, &ops[lane])?;
    }
    for (lane, ch) in shape.active().filter(|(lane, _)| *lane != master_lane) {
        let (_, other) = channels[lane].expect("checked capture mask");
        let (a, b) = levels(other, wave[lane].expect("active waveform").0.effective);
        seq.levels_for(ch, a, b);
    }
    let (a, b) = levels(settings, wave[master_lane].expect("active waveform").0.effective);
    seq.trigger(a, b, settings.sweep, h.timebase_fs);
    match mode {
        GroupMode::Pair(mode) => start::apply_pair(seq.io, adc, &mut seq.s.fpga, mode)?,
        GroupMode::Quad(mode) => start::apply_quad_mode(seq.io, adc, &mut seq.s.fpga, mode)?,
    };
    let inversion = if seq.r.hw_version == spu::INVERTING_VERSION { 0xf } else { 0 };
    seq.configuration_lanes(&v, wave, inversion);
    seq.scu(settings.sweep, h.timebase_fs);
    *fpga = seq.s.fpga;
    *afe = next;
    Ok((seq.s, v))
}

pub(super) enum GroupMode<'a> {
    Pair(&'a start::PairMode),
    Quad(&'a start::QuadMode),
}

pub(super) fn checked_group_mode(shape: AcquisitionShape, adc: &ChannelAdc) -> Result<GroupMode<'_>, String> {
    match adc {
        ChannelAdc::Pair(mode) if shape.pair_inputs() == Some(mode.inputs()) => Ok(GroupMode::Pair(mode)),
        ChannelAdc::Quad(mode) if shape.lane_mode() == LaneMode::Quad => Ok(GroupMode::Quad(mode)),
        _ => Err("the ADC calibration mode does not match the capture mask".into()),
    }
}

impl Scope {
    pub(super) fn group_horizontal(
        &mut self,
        io: &mut impl Io,
        (h, processing): (&Horizontal, Processing),
        waves: GroupWaves,
        sweep: Sweep,
    ) -> Result<View, String> {
        let shape = self.shape;
        if shape.lanes() == 1 {
            return Err("a grouped route needs two or more inputs".into());
        }
        shape.check_waves(&waves)?;
        let v = shape.view(h, processing, RateCells::STANDARD)?;
        check_before(&self.fpga, &[])?;
        let inversion = (self.s1004 & spu::INVERSION) >> spu::INVERSION_SHIFT;
        self.with(io, |q| {
            q.configuration_lanes(&v, waves.map(|w| w.map(|w| w.wave)), inversion);
            q.scu(sweep, v.h.timebase_fs);
        });
        Ok(v)
    }

    /// Select an active comparator and apply the requested timing using that
    /// source as master. The mask is fixed for the session; no ADC replay.
    pub(super) fn group_trigger(
        &mut self,
        io: &mut impl Io,
        (source, edge): (AnalogChannel, Option<(Slope, EdgeFilter)>),
        (h, processing): (&Horizontal, Processing),
        waves: GroupWaves,
        sweep: Sweep,
    ) -> Result<View, String> {
        if self.lanes() == 1 {
            return Err("a grouped route needs two or more inputs".into());
        }
        let shape = self.shape.with_trigger(source)?;
        shape.check_waves(&waves)?;
        let v = shape.view(h, processing, RateCells::STANDARD)?;
        check_before(&self.fpga, &[])?;
        let inversion = (self.s1004 & spu::INVERSION) >> spu::INVERSION_SHIFT;
        self.with(io, |q| {
            let levels_for = |ch, edge: EdgeFilter| {
                let lane = shape.wire_lane(ch).expect("active comparator");
                let input = waves[lane].expect("active waveform");
                edge.levels(&input.settings, input.wave.0.effective).words()
            };
            if q.s.channel() != source && q.s.edge_filter != EdgeFilter::default() {
                let (old_a, old_b) = levels_for(q.s.channel(), EdgeFilter::default());
                q.levels(old_a, old_b);
            }
            q.s.shape = shape;
            if let Some((slope, filter)) = edge {
                q.s.edge_filter = filter;
                let (a, b) = levels_for(source, filter);
                q.levels(a, b);
                q.edge(slope);
                q.edge_iir();
            }
            q.configuration_lanes(&v, waves.map(|w| w.map(|w| w.wave)), inversion);
            q.scu(sweep, v.h.timebase_fs);
        });
        Ok(v)
    }
}
