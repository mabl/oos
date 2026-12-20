// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Acquisition: run state, trigger status, acquisition mode, the time base the ADC runs at, and the sample rate and
//! memory depth the board allows. A new acquisition setting or limit goes here.

use super::*;

/// The deepest record of the Average mode. The software average folds the native records (the measurements read the
/// average, #671), and above this depth the screen gets a record through the FPGA compression (min/max pairs,
/// `board::policy::compress::MAX_DEPTH` of oos-ui), not its samples. The stock firmware limits Average to 10 M with one
/// channel and to 1 M with two or four (DHO804, firmware 00.01.05, 2026-11-30: a larger `:ACQuire:MDEPth` reads back
/// as the limit).
pub const AVG_MAX_DEPTH: u64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunState {
    Run,
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrigStatus {
    Triggered,
    Auto,
    Wait,
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AcqMode {
    Normal,
    Peak,
    Average,
    HiRes,
}

/// Selectors the MHO own path can displace together. The count and High res
/// profile stay on the model even when their mode is unavailable.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MhoRecord {
    pub time: usize,
    pub depth: usize,
    pub mode: AcqMode,
    pub segments: usize,
    pub avg_hw: bool,
    pub offsets: [f32; 4],
    pub level: f32,
    pub delay: f32,
}

impl MhoRecord {
    pub fn read(m: &Model) -> Self {
        Self {
            time: m.tscale,
            depth: m.mdepth,
            mode: m.acq,
            segments: m.segments,
            avg_hw: m.avg_hw,
            offsets: m.ch.each_ref().map(|k| k.offset),
            level: m.trig_level,
            delay: m.delay,
        }
    }
}

/// How long the record of Auto memory depth is (`Model::auto_depth`, ADR 0104). Extended: the record the time base
/// gives (at most 100 k points live, more with a trigger delay). Screen: the screen and an eighth at the same sample
/// rate, where that is shorter, for more records a second at slow time bases.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AutoDepth {
    #[default]
    Extended,
    Screen,
}

impl Model {
    /// A set-up that replaces this one (Default, a recall, the end of a session, an undone auto set-up) takes over the
    /// counters of the hardware session, which only count up: `hw_stamp` and `hw_avg_clear`. The acquisition thread
    /// compares them with what it has seen; a stamp that went back made the next SINGLE one already done, and it never
    /// ended (`*RST` before every run of the device test: unit 2026-11-20). It also takes over the board's 20 MHz hold
    /// (`bw_held`), which the next hold sets again from the time base: a recall at 1 GSa/s is no new hold, and a
    /// recall of the same set-up changes nothing the acquisition is asked.
    pub fn keep_session(&mut self, old: &Model) {
        self.hw_stamp = self.hw_stamp.max(old.hw_stamp);
        self.hw_avg_clear = self.hw_avg_clear.max(old.hw_avg_clear);
        self.bw_held = old.bw_held;
    }

    pub fn time_per_div(&self) -> f32 {
        tscales()[self.tscale] * self.tfine
    }

    /// After the time base changed from `old` s/div: the zoom stays inside it, and the delay, the time in the middle of
    /// the screen, moves so the expand point (`h_expand`) keeps its place. The knob, the number pad and
    /// `:TIMebase:SCALe` call it.
    pub fn keep_expand_point(&mut self, old: f32) {
        if self.zscale > self.tscale {
            self.zscale = self.tscale;
        }
        let new = self.time_per_div();
        let half = HDIV / 2.0;
        match self.h_expand {
            HExpand::Center => {}
            HExpand::Left => self.delay -= half * (old - new),
            HExpand::Right => self.delay += half * (old - new),
            HExpand::Trigger => self.delay *= new / old,
        }
    }

    /// The time base the acquisition runs at: the step, which covers at least the screen. Display scales below
    /// 1 ns/div stay on the plot; the ADC still takes a 1 ns/div window.
    pub fn hw_time_per_div(&self) -> f32 {
        tscales()[self.tscale].max(HW_MIN_TDIV)
    }

    /// Live analog / LA cannot display below 1 ns/div; the ADC window is that floor.
    pub fn floor_live_tdiv(&mut self) {
        if tscales()[self.tscale] < HW_MIN_TDIV {
            self.tscale = tscales().iter().position(|&t| t >= HW_MIN_TDIV).unwrap_or(0);
            self.tfine = 1.0;
        }
    }

    /// Maximum sample rate for the number of enabled channels (1.25 GSa/s shared by the ADC cores; platform limits,
    /// `oos_hal::model`).
    pub fn max_srate(&self) -> f64 {
        let r = oos_hal::model::platform().limits.srate(self.n_on());
        // the analog rate is halved while the LA is on and a channel is shown (la.md 3.1)
        if self.la_on() && self.n_on() > 0 {
            r / 2.0
        } else {
            r
        }
    }

    pub fn la_on(&self) -> bool {
        self.la.on && crate::model::la::available()
    }

    pub fn max_mem(&self) -> u64 {
        // limits 125 / 62.5 / 31.25 M (stock: 50 / 25 / 10 M); above 78.6 M only with the larger segment cap
        // (`hal::dho::hz::MEM_BURSTS`); overridable in limits.conf (`mem.1ch` ...)
        // with the LA on: 31.25 / 12.5 / 10 M (`max_mem_la`, la.md 3.2)
        oos_hal::model::platform().limits.mem(self.n_on(), self.la_on()).min(self.mode_max_mem())
    }

    /// The deepest record the acquisition mode takes: `AVG_MAX_DEPTH` in Average, else no limit of its own.
    pub fn mode_max_mem(&self) -> u64 {
        if self.acq == AcqMode::Average {
            AVG_MAX_DEPTH
        } else {
            u64::MAX
        }
    }
    /// (sample rate, memory depth) as the acquisition would use them.
    pub fn srate_depth(&self) -> (f64, u64) {
        let window = self.hw_time_per_div() as f64 * HDIV as f64;
        let want = mdepths()[self.mdepth].1;
        let maxsr = self.max_srate();
        if want == 0 {
            let depth_cap = 1_000_000u64.min(self.max_mem());
            let sr = maxsr.min(depth_cap as f64 / window);
            let sr = quantize_srate(sr, maxsr);
            (sr, ((sr * window).round() as u64).max(1000).min(depth_cap))
        } else {
            let depth = want.min(self.max_mem());
            let sr = quantize_srate(maxsr.min(depth as f64 / window), maxsr);
            (sr, depth)
        }
    }
}

/// Sample rates are the ADC rate divided by an integer decimation (1-2-5 steps here).
fn quantize_srate(sr: f64, max: f64) -> f64 {
    let mut best = max;
    let mut d = 1.0;
    while best > sr * 1.0001 && d < 1e12 {
        for m in [1.0, 2.0, 5.0] {
            let c = max / (d * m);
            if c <= sr * 1.0001 {
                return c;
            }
        }
        d *= 10.0;
        best = max / d;
    }
    best
}
