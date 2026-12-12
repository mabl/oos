// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own path's analog pulse trigger and post-stop trigger load.

use super::{spu, trig, EdgeCoupling, EdgeFilter, Io, Seq, Sweep, HOLDOFF_FS};
use crate::mho::{
    pulse_width::{Pulse, PulsePolarity},
    tpu::Slope,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Edge { slope: Slope, filter: EdgeFilter },
    Pulse { pulse: Pulse, noise_reject: bool },
}

impl Trigger {
    pub fn filter(self) -> EdgeFilter {
        match self {
            Self::Edge { filter, .. } => filter,
            Self::Pulse { noise_reject, .. } => EdgeFilter { coupling: EdgeCoupling::Dc, noise_reject },
        }
    }

    pub fn is_pulse(self) -> bool {
        matches!(self, Self::Pulse { .. })
    }
}

/// The levels were computed from the destination input's calibrated setting while unarmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TriggerLoad {
    pub trigger: Trigger,
    pub levels: (u32, u32),
}

impl<I: Io> Seq<'_, I> {
    pub(super) fn load_trigger(&mut self, load: TriggerLoad, timebase_fs: i64) {
        self.levels(load.levels.0, load.levels.1);
        // A previous pulse load replaces the IIR selector even if the previous edge coupling was the same.
        // Do not defer restoration to the edge coupling's equality check.
        if let Trigger::Edge { slope, .. } = load.trigger {
            self.edge_iir();
            self.load_trigger_timers(timebase_fs);
            self.edge(slope);
        } else if let Trigger::Pulse { pulse, .. } = load.trigger {
            self.pulse(pulse);
            self.load_trigger_timers(timebase_fs);
        }
    }

    fn load_trigger_timers(&mut self, timebase_fs: i64) {
        self.holdoff(self.s.holdoff.unwrap_or(HOLDOFF_FS));
        let sweep = if self.s.s226c & trig::AUTO_ENABLE != 0 { Sweep::Auto } else { Sweep::Normal };
        self.auto(sweep, timebase_fs);
    }

    fn pulse(&mut self, pulse: Pulse) {
        let (polarity, selector, times) = pulse.parts();
        let negative = polarity == PulsePolarity::Negative;
        self.edge_bypass(); // Analog pulse uses DC, regardless of the kept edge coupling.
        self.w1004((self.s.s1004 & !spu::TRIGGER_PEAK_RISING) | (u32::from(negative) * spu::TRIGGER_PEAK_RISING));
        self.edge_iir();
        self.s.s201c = (self.s.s201c & !trig::EVENT) | (selector << 24);
        self.w(trig::ENGINE_A, self.s.s201c);
        for (off, value) in trig::ENGINE_A_TIMES.into_iter().zip(times) {
            self.w(off, value);
        }
        // Both event inputs use the same comparator bank, unlike Edge. Positive selects B and
        // ends on a falling crossing; negative selects A and ends on a rising crossing.
        let bank = 2 * self.s.channel().index() as u32 + u32::from(!negative);
        let route = trig::source(bank, u32::from(!negative), bank, u32::from(negative));
        self.s.s201c = (self.s.s201c & !trig::SOURCE) | route;
        self.w(trig::ENGINE_A, self.s.s201c);
        self.s.s201c = (self.s.s201c & !trig::PATTERN) | trig::pattern(2, u32::from(negative), 1, 0);
        self.w(trig::ENGINE_A, self.s.s201c);
        let _ = self.rd(trig::ENGINE_A);
        self.s.s205c &= !trig::TRIGGER_MODE;
        self.w(trig::MODE, self.s.s205c);
    }
}
