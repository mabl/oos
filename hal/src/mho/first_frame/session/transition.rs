// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host tests only. Prepare a Normal layout on the stopped session, without arming it.

use super::*;
use crate::mho::start_inputs::fitted;
use grouped::{checked_group_mode, GroupMode};

/// Differences from a fresh start in fields that the target leaves alone. Their effect on active
/// samples is unknown. Matching these fields establishes neither settling nor first-frame freshness.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::mho::first_frame) struct CarriedDifferences {
    pub delay_low: bool,
    pub delay_second: bool,
    pub omitted_gain: bool,
}

impl CarriedDifferences {
    pub(in crate::mho::first_frame) fn between(old: Scope, target: AcquisitionShape) -> Self {
        let gain = old.fpga.s105c.to_le_bytes();
        Self {
            delay_low: target.lanes() == 1 && old.s1080 & 0xffff != 0,
            delay_second: target.lanes() < 4 && old.s1084 != 0,
            omitted_gain: target.lanes() == 4 && (0..4).any(|i| target.mask() & (1 << i) == 0 && gain[i] != 0x55),
        }
    }
}

impl Configured<'_> {
    /// Settings and front ends are indexed by physical input. Only the waveform words use wire lanes.
    /// The caller supplies the applied settings and the target layout's checked 1 MOhm calibration.
    pub(in crate::mho::first_frame) fn transition(
        self,
        io: &mut impl Io,
        (channels, limits): (usize, &crate::model::Limits),
        (adc, afe): (&mut Shadows, &mut [AfeShadow; 4]),
        applied: [Option<Settings>; 4],
        shape: AcquisitionShape,
        inputs: [Option<(&Cal, Settings)>; 4],
        view: View,
        trigger: Trigger,
    ) -> Result<(), String> {
        let session = self.0;
        let old = session.scope;
        let Trigger::Edge { slope, filter } = trigger else { return Err("expected an edge trigger".into()) };
        // Bit 4 survives a return to a lower rate. A pending edge restore can still have Pulse on the board.
        if session.trigger_load.is_some() || session.stray_dirty || old.fpga.adjust & 0x110 != 0 {
            return Err("pending trigger or high-rate correction state".into());
        }
        for (layout, v) in [(old.shape, session.view.ok_or("no current view")?), (shape, view)] {
            fitted(layout, channels)?;
            let rate = limits.srate(layout.lanes() as usize);
            if v.rate > RATE_MAX
                || !rate.is_finite()
                || v.rate as f64 > rate
                || layout.view_within(&v.h, Processing::Normal, RateCells::STANDARD, layout.depth_ceiling(limits))? != v
            {
                return Err("expected a Normal view within the layout's rate and depth limits".into());
            }
        }
        for i in 0..4 {
            if applied[i].is_some() != (old.mask() & (1 << i) != 0)
                || inputs[i].is_some() != (shape.mask() & (1 << i) != 0)
                || afe[i].channel.index() != i
                || ((applied[i].is_some() || inputs[i].is_some()) && afe[i].words[0x2f] & 1 != 0)
            {
                return Err("expected the selected 1 MOhm inputs".into());
            }
        }
        let (master, settings) = inputs[shape.trigger().index()].expect("checked source");
        let mode = match shape {
            AcquisitionShape::Single(ch) => {
                master.single_adc(ch)?;
                ch.index()
            }
            _ => match checked_group_mode(shape, &master.adc)? {
                GroupMode::Pair(pair) => pair.inputs().selector(),
                GroupMode::Quad(_) => 10,
            },
        };
        let replay = old.mask() != shape.mask();
        if replay {
            adc.check_mode(mode)?;
        }
        let mut next = *afe;
        let mut ops = std::array::from_fn::<_, 4, _>(|_| Vec::new());
        let mut levels = [(0, 0); 4];
        let mut waves = [None; 4];
        for (lane, ch) in shape.active() {
            let i = ch.index();
            let (cal, s) = inputs[i].expect("checked input");
            let v = s.vertical;
            if cal.selection.channel != i || cal.adc != master.adc {
                return Err("input calibration does not match the layout and range".into());
            }
            let edge = if ch == shape.trigger() { filter } else { EdgeFilter::default() };
            ops[i] = input::prepare(&old.fpga, &mut next[i].words, applied[i].as_ref(), &s, cal, edge)?;
            let w = wpu_of(cal.record.gain, v.coupling, s.offset_nv, v.scale_nv);
            levels[i] = edge.levels(&s, w.effective).words();
            waves[lane] = Some((w, v.band));
        }

        // From the first write an error leaves the hardware state unknown. Only cleanup may follow.
        session.phase = Phase::Invalid;
        session.power = Power::ShutdownRequired;
        let mut q = Seq { io, r: Report::default(), s: Scope { shape, edge_filter: filter, ..old } };
        for (_, ch) in shape.active() {
            q.bracketed_for(ch, &ops[ch.index()])?;
        }
        for (_, ch) in shape.active().filter(|&(_, ch)| ch != shape.trigger()) {
            let (a, b) = levels[ch.index()];
            q.levels_for(ch, a, b);
        }
        let (a, b) = levels[shape.trigger().index()];
        q.levels(a, b);
        q.edge(slope);
        q.edge_iir();
        if replay {
            match &master.adc {
                ChannelAdc::Single(m) => start::apply_single_mode(q.io, adc, &mut q.s.fpga, m)?,
                ChannelAdc::Pair(m) => start::apply_pair(q.io, adc, &mut q.s.fpga, m)?,
                ChannelAdc::Quad(m) => start::apply_quad_mode(q.io, adc, &mut q.s.fpga, m)?,
            };
        }
        q.configuration_lanes(&view, waves, (old.s1004 & spu::INVERSION) >> spu::INVERSION_SHIFT);
        q.scu(settings.sweep, view.h.timebase_fs);
        *afe = next;
        session.scope = q.s;
        session.view = Some(view);
        session.edge_slope = slope;
        session.phase = Phase::Configured;
        session.power = Power::CleanupRequired;
        Ok(())
    }
}
