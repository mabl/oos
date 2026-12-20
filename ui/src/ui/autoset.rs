// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Auto set-up on the hardware, for the channels that are on. A record only shows what the scale and time base let
//! through, so this one acquires: a wide scale for the levels in Peak mode, then a scale that fits, then time bases from
//! fast to slow until each channel shows a steady period with most of its height (fast first: a coarse time base can
//! fold a fast signal into a period that is not there). A channel with a signal but no steady period keeps the fitted
//! scale and level, at the time base that showed most of its height; one without a signal keeps its settings, one that
//! is off stays off. With no signal on any channel the set-up stays as it was.
//! The hardware Auto action only targets live ADC channels. Stored/SIM records
//! use the separate Fit record action; its bounded helper is retained below.

use super::*;
#[cfg(test)]
use crate::wave::autoset_shown;
use crate::wave::{flat_noise, mid_level, periodic, place, Stats};
use std::borrow::Cow;

mod view_bar;
#[cfg(test)]
use view_bar::AutoView;

/// Time bases of the search: one window of 12 divisions each covers about two decades of period.
const TBASES: [f32; 5] = [20e-9, 2e-6, 200e-6, 2e-3, 20e-3];
/// Hardware source: three records at most instead of five. 2 us/div at the full rate holds periods up to 8 us (125 kHz
/// and faster), and rules out what a slower rate would fold. Then one deep record (1 M points at 2 ms/div, 41.7 MSa/s)
/// holds periods from 0.2 us to 8 ms: 125 Hz to 125 kHz, what the first one did not show. 20 ms/div only for a signal
/// it shows fewer than three rises of. Depth per record (0 = Auto).
const FAST_TBASE: f32 = 2e-6;
const DEEP: (f32, u64) = (2e-3, 1_000_000);
const SLOW_TBASE: f32 = 20e-3;
const HW_PLAN: [(f32, u64); 3] = [(FAST_TBASE, 0), DEEP, (SLOW_TBASE, 0)];
/// The deep record with more than one channel on: 100 k points (4.2 MSa/s at 2 ms/div, still 33 samples a period at
/// 125 kHz). 1 M points of 3 or 4 channels is an 8 MB read in one piece; with it on the unit, 2026-11-13, the scope
/// rebooted twice (docs/fork/trigger-lockin.md).
const DEEP_MULTI: u64 = 100_000;
/// Time base of the levels: long enough for a whole period of a slow signal. Full bandwidth, because Auto closes the
/// filter at slow time bases and a fast signal would look small.
const LEVELS_TBASE: f32 = 20e-3;
/// Less than this is no signal (V peak to peak): an open input reads about 20 mV with the filter open.
const MIN_VPP: f32 = 0.03;
/// Records without a settings stamp (demo, replay): records and seconds after a change before one counts. Every stage
/// goes on without one after `GIVE_UP_S`.
const SETTLE_RECORDS: u64 = 3;
const SETTLE_S: f64 = 0.3;
const GIVE_UP_S: f64 = 3.0;
/// The retired selector of the levels (`autoset.levels` in system.conf, or OOS_AUTOSET_LEVELS): every auto set-up reads
/// the levels from the records. `unit` used to take them from the FPGA's measure unit, which on the unit (DHO924S,
/// 2026-11-15) answered every request with the levels of an earlier signal (-1.09..1.07 V for a 5 MHz sine of
/// 0.2 Vpp), so Auto fitted the wrong scale. A stored `unit` stays stored, for a build from before, and is ignored; the
/// first auto set-up on the hardware it would have sent to the measure unit says so in one line, once per process (the
/// selector is read once, as before; a line per auto set-up would fill the log). The selector goes after a same-input
/// comparison on a unit (docs/fork/trigger-lockin.md): then this function, `RETIRED_NOTE`, `note_retired_once`,
/// `unit_levels_from`, the call in `auto_start` and the tests' `Selector` go. The tests read that fixture instead.
fn note_retired_levels_selector() {
    #[cfg(test)]
    tests::SELECTOR.with(|s| {
        let tests::Selector { noted, read, log } = &mut *s.borrow_mut();
        note_retired_once(noted, || read.clone(), &mut |line| log.push(line.to_string()));
    });
    #[cfg(not(test))]
    {
        static NOTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        note_retired_once(
            &NOTED,
            || (std::env::var("OOS_AUTOSET_LEVELS").ok(), crate::sysconf::fork_text()),
            &mut |line| eprintln!("{}", line),
        );
    }
}

/// The line of `note_retired_levels_selector`.
const RETIRED_NOTE: &str = "oos-ui auto: autoset.levels = unit is ignored, the levels come from the records";

/// Reads the selector (`read`: the environment variable, the text of system.conf) at the first call for `noted`, and
/// writes `RETIRED_NOTE` to `log` when it says `unit`; later calls do nothing.
fn note_retired_once(
    noted: &std::sync::OnceLock<()>,
    read: impl FnOnce() -> (Option<String>, String),
    log: &mut dyn FnMut(&str),
) {
    noted.get_or_init(|| {
        let (env, conf) = read();
        if unit_levels_from(env.as_deref(), &conf) {
            log(RETIRED_NOTE);
        }
    });
}

/// `env` if set, else the `autoset.levels` line of `conf`: whether the retired selector says `unit`.
fn unit_levels_from(env: Option<&str>, conf: &str) -> bool {
    crate::sysconf::setting_of(env, conf, "autoset.levels") == Some("unit")
}

enum Stage {
    Wide,
    Fit,
    Search(usize),
}

/// What the auto set-up keeps between frames (ADR 0062): the run under way on the hardware, when the bar of views
/// after one came up, and the request number of the last `:DEBug:SLOTs?` (`debug_slots`).
#[derive(Default)]
pub(super) struct Auto {
    pub run: Option<AutoRun>,
    pub bar: Option<f64>,
    pub slot_req: u64,
}

pub struct AutoRun {
    id: u64,
    back: Box<Model>,
    // Cancel and no signal restore the complete pre-search setup, including
    // the requests that were held when the search began.
    back_requests: requests::Requests,
    stage: Stage,
    records: u64,
    since: f64,
    /// a record of the time base set now has come
    fits: bool,
    /// levels and period per channel; `want` = a signal worth a period
    lv: [(f32, f32); NCH],
    /// the statistics of the record behind `lv` (top and base for the trigger level)
    st: [Stats; NCH],
    want: [bool; NCH],
    period: [Option<f64>; NCH],
    /// the height of the levels stage, and of the window that gave the period
    full: [f32; NCH],
    swing: [f32; NCH],
    /// per channel: the height and time base (index) of the search window that showed most of it
    best: [Option<(f32, usize)>; NCH],
    /// `Model::hw_stamp` of the current stage: hardware records with an older one are from before it
    stamp: u64,
    /// the time bases of the search and their memory depths (points, 0 = Auto); `deep` = the hardware plan
    plan: Vec<(f32, u64)>,
    deep: bool,
}

/// The smallest scale of `ch` with at least `vdiv` volts per division.
fn scale_for(ch: &Channel, vdiv: f32) -> usize {
    VSCALES.iter().position(|&x| x * ch.probe >= vdiv).unwrap_or(VSCALES.len() - 1)
}

fn tscale_for(t: f32) -> usize {
    let ts = tscales();
    ts.iter().position(|&x| x >= t * 0.999).unwrap_or(ts.len() - 1)
}

impl Ui {
    /// `:DEBug:SLOTs?` (fork): asks the acquisition thread for one raw run of the measure unit and returns the answer
    /// to the previous query: `<request>` then per slot 0..7 `;<min>,<max>,<mean>` (12-bit min and max, mean on the
    /// 16-bit scale), `<request>;none` when the unit gave nothing, `pending` before the first answer, `no hardware`
    /// on other sources. Ask twice, about 0.3 s apart (docs/fork/trigger-lockin.md, slot map procedure).
    pub fn debug_slots(&mut self) -> String {
        self.auto.slot_req += 1;
        match self.src.hw_slots(self.auto.slot_req) {
            None => "no hardware".into(),
            Some(None) => "pending".into(),
            Some(Some((id, None))) => format!("{};none", id),
            Some(Some((id, Some(s)))) => std::iter::once(id.to_string())
                .chain(s.iter().map(|x| format!("{},{},{:.1}", x[0], x[1], x[2])))
                .collect::<Vec<_>>()
                .join(";"),
        }
    }

    /// The model to keep across a restart (`/tmp/oos-ui.setup`): while an auto set-up runs, the one from before it.
    /// Its stages set a fixed memory depth (the deep search record), a time base and Peak mode; a restart in the middle
    /// (an update, a crash, oos-ui restarted by a script) used to bring those back as the user's set-up, e.g. a fixed
    /// 100 k depth where the user had Auto (unit 2026-11-13).
    pub fn setup_model(&self) -> &Model {
        self.auto.run.as_ref().map_or(&self.m, |a| &a.back)
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn restart_setup(&self) -> String {
        let m = self.setup_model();
        if self.record_mode() {
            return crate::store::setup_text(m);
        }
        let requests = self.auto.run.as_ref().map_or(&self.requests, |a| &a.back_requests);
        #[cfg(all(oos_board = "mho", target_os = "linux"))]
        return requests.restart(m, self.own_scale_editor());
        #[cfg(not(all(oos_board = "mho", target_os = "linux")))]
        requests.setup(m, self.own_scale_editor())
    }

    pub(super) fn autoset_live_only(&mut self) {
        if self.record_mode() || !(0..n_ch()).any(|channel| self.m.ch[channel].on) {
            self.toast("Autoset needs a live channel; use Fit record");
            return;
        }
        if self.src.is_hw() {
            self.auto_start();
        } else {
            let found = autoset(&mut self.m, &self.src);
            self.commit_placement(&found, false);
            self.dirty_map = true;
            self.settings_changed();
            self.toast("Auto set-up");
        }
    }
    pub(super) fn auto_operation(&self) -> Option<u64> {
        self.auto.run.as_ref().map(|job| job.id)
    }

    /// An auto set-up is under way.
    pub fn auto_running(&self) -> bool {
        self.auto.run.is_some()
    }

    /// AUTO key on the hardware: starts the run, `auto_step` goes on from the step loop.
    pub(super) fn auto_start(&mut self) {
        if self.record_mode() {
            return self.toast("Autoset needs a live channel; use Fit record");
        }
        let Some(first) = (0..n_ch()).find(|&c| self.m.ch[c].on) else {
            return self.toast("Autoset needs a live channel; use Fit record");
        };
        let back = Box::new(self.m.clone());
        self.auto.bar = None;
        let m = &mut self.m;
        for c in (0..n_ch()).filter(|&c| back.ch[c].on) {
            let ch = &mut m.ch[c];
            ch.coupling = Coupling::Dc;
            ch.offset = 0.0;
            ch.vfine = 1.0;
            ch.vscale = scale_for(ch, 1.0 * ch.probe);
            ch.bw = BW_FULL;
        }
        m.trig_type = TrigType::Edge;
        m.trig_la = None;
        m.trig_mode = TrigMode::Auto;
        // the levels need no trigger, and the old level may not cross the signal at the wide scale: without this each
        // record waits the auto time of 20 ms/div (400 ms)
        m.auto_fast = true;
        m.trig_src = first;
        m.trig_ref = None;
        // A menu edit can leave selectors queued for the next hold. Auto owns the search record.
        #[cfg(oos_board = "mho")]
        {
            m.mho_record = None;
        }
        m.tscale = tscale_for(LEVELS_TBASE);
        // a fixed deep memory would make every step of the search take seconds, and an auto set-up has no use for it
        m.mdepth = 0;
        // at this slow rate a fast signal can land on the same phase every sample and look flat: Peak sees every sample
        m.acq = AcqMode::Peak;
        m.tfine = 1.0;
        m.delay = 0.0;
        m.run = RunState::Run;
        let id = self.ops.next();
        m.hw_stamp += 1;
        let stamp = m.hw_stamp;
        if self.src.is_hw() {
            note_retired_levels_selector();
        }
        self.auto.run = Some(AutoRun {
            id,
            back,
            back_requests: self.requests.clone(),
            stamp,
            plan: Vec::new(),
            deep: false,
            best: [None; NCH],
            stage: Stage::Wide,
            records: self.counts.records,
            since: self.now,
            fits: false,
            lv: [(0.0, 0.0); NCH],
            st: [Stats::default(); NCH],
            want: [false; NCH],
            period: [None; NCH],
            full: [0.0; NCH],
            swing: [0.0; NCH],
        });
        self.mark_changed();
        self.toast("Auto set-up...");
    }

    /// The last record spans the screen at the time base set now.
    fn auto_record_fits(&self) -> bool {
        let want = HDIV as f64 * tscales()[self.m.tscale] as f64;
        self.last[0].as_ref().is_some_and(|r| {
            let n = r.ch.iter().map(|c| c.len()).max().unwrap_or(0);
            n > 0 && (r.dt * n as f64 / want - 1.0).abs() < 0.25
        })
    }

    /// Lowest and highest volts of the last record.
    fn auto_levels(&self, c: usize) -> (f32, f32) {
        let Some(record) = &self.last[0] else { return (f32::NAN, f32::NAN) };
        let s = crate::wave::autoset_summary(&record.ch[c], record.dt);
        (s.vmin, s.vmax)
    }

    /// Search uses the whole retained channel when it has timed samples, otherwise the screen record.
    fn auto_search_samples(&self, c: usize, dt: f64) -> (Cow<'_, [f32]>, f64) {
        match self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.as_ref()) {
            Some(f) if f.ch[c].len() > 1 && !f.envelope => (Cow::Borrowed(&f.ch[c]), f.dt),
            _ => (Cow::Owned(self.record_volts(c)), dt),
        }
    }

    pub(super) fn auto_step(&mut self) {
        let Some(mut a) = self.auto.run.take() else { return };
        // records of the time base before can still be under way, many of them at a high trigger rate: count from the
        // first one of this one
        if !a.fits && self.auto_record_fits() {
            (a.fits, a.records) = (true, self.counts.records);
        }
        // hardware records carry the settings stamp they were taken under: the first one of this stage's settings is
        // enough. Records without one (demo, replay) settle on a count and a time
        let fresh = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.stamp >= a.stamp);
        let ready = match fresh {
            Some(f) => f && self.auto_record_fits(),
            None => a.fits && self.counts.records >= a.records + SETTLE_RECORDS && self.now >= a.since + SETTLE_S,
        };
        if !ready && self.now < a.since + GIVE_UP_S {
            self.auto.run = Some(a);
            return;
        }
        match a.stage {
            Stage::Wide => {
                // a channel that clips or uses less than 0.4 div gets another scale and a second look (Fit); when
                // every channel reads well at the wide scale, its record gives the fit at once
                let mut again = false;
                for c in (0..n_ch()).filter(|&c| a.back.ch[c].on) {
                    let (lo, hi) = self.auto_levels(c);
                    let ch = &mut self.m.ch[c];
                    let vpd = ch.volts_per_div();
                    if hi.max(-lo) >= 3.9 * vpd {
                        ch.vscale = scale_for(ch, 5.0 * ch.probe);
                        again = true;
                    } else if hi - lo < 0.4 * vpd {
                        ch.vscale = scale_for(ch, 0.1 * ch.probe);
                        again = true;
                    }
                }
                if again {
                    a.stage = Stage::Fit;
                } else if !self.auto_fit(&mut a) {
                    return self.auto_end(a);
                }
            }
            Stage::Fit => {
                if !self.auto_fit(&mut a) {
                    return self.auto_end(a);
                }
            }
            Stage::Search(i) => {
                let dt = self.last[0].as_ref().map_or(0.0, |r| r.dt);
                let mut slow = false;
                for c in 0..n_ch() {
                    if dt == 0.0 || !a.want[c] {
                        continue;
                    }
                    let (v, vdt) = self.auto_search_samples(c, dt);
                    // a slow signal is flat here, and what rides on it looks regular: a window counts with most of the
                    // height, and one with clearly more height beats it. Not all of it: hum at a slow time base can
                    // stand higher than a weak fast signal
                    let (lo, hi) = self.auto_levels(c);
                    let swing = hi - lo;
                    if a.best[c].is_none_or(|b| swing > b.0) {
                        a.best[c] = Some((swing, self.m.tscale));
                    }
                    let found = swing >= 0.4 * a.full[c]
                        && swing >= 1.5 * a.swing[c]
                        && periodic(&v, vdt).is_some_and(|p| {
                            (a.period[c], a.swing[c], a.lv[c]) = (Some(p), swing, (lo, hi));
                            a.st[c] = crate::wave::stats(&v, vdt);
                            true
                        });
                    // the deep record missed it: fewer than three rises (or less than its height) is a slower signal;
                    // more without a steady period an irregular one, which no slower record times either
                    if a.deep && i == 1 && !found && a.period[c].is_none() {
                        let rises =
                            oos_dsp::edges::edges(&v, (lo + hi) / 2.0, 0.4 * swing).iter().filter(|e| e.rising).count();
                        slow |= rises < 3 || swing < 0.7 * a.full[c];
                    }
                }
                if a.deep && i == 1 && !slow {
                    a.plan.truncate(2);
                }
                // done at the last time base, or when each channel has its period with nearly the full height
                if i + 1 >= a.plan.len()
                    || (0..n_ch()).all(|c| !a.want[c] || (a.period[c].is_some() && a.swing[c] >= 0.7 * a.full[c]))
                {
                    return self.auto_end(a);
                }
                self.set_search(&a.plan, i + 1);
                a.stage = Stage::Search(i + 1);
            }
        }
        self.auto_next(a)
    }

    /// Time base and depth of search record `i`.
    fn set_search(&mut self, plan: &[(f32, u64)], i: usize) {
        self.m.tscale = tscale_for(plan[i].0);
        self.m.mdepth = mdepths().iter().position(|d| d.1 == plan[i].1).unwrap_or(0);
    }

    /// A new stage: records taken from here on carry a new stamp.
    fn auto_next(&mut self, mut a: AutoRun) {
        (a.records, a.since, a.fits) = (self.counts.records, self.now, false);
        self.m.hw_stamp += 1;
        a.stamp = self.m.hw_stamp;
        self.auto.run = Some(a);
        self.mark_changed();
    }

    /// Opt-in (`Model::auto_nrej`): noise reject on when the noise on the trigger signal's two levels, about 6 sigma
    /// peak to peak, is more than the plain hysteresis of the final scale (0.3 div), else off. A signal without two
    /// clear levels leaves it as it is.
    fn auto_noise_reject(&mut self) {
        let c = self.m.trig_src;
        if let Some(sigma) = flat_noise(&self.record_volts(c)) {
            self.m.trig_nrej = 6.0 * sigma > 0.3 * self.m.ch[c].volts_per_div();
            self.wrote([super::requests::Field::Reject]);
        }
    }

    /// Scale, offset and trigger level of every channel worth a period, from the last record; then the search. False
    /// when no channel is.
    fn auto_fit(&mut self, a: &mut AutoRun) -> bool {
        for c in (0..n_ch()).filter(|&c| a.back.ch[c].on) {
            let (lo, hi) = self.auto_levels(c);
            a.lv[c] = (lo, hi);
            a.st[c] = crate::wave::stats(&self.record_volts(c), self.last[0].as_ref().map_or(1.0, |r| r.dt));
            let vpp = hi - lo;
            a.full[c] = vpp;
            a.want[c] =
                vpp.is_finite() && vpp >= MIN_VPP * self.m.ch[c].probe && vpp >= 0.3 * self.m.ch[c].volts_per_div();
        }
        let Some(first) = (0..n_ch()).find(|&c| a.want[c]) else { return false };
        for c in (0..n_ch()).filter(|&c| a.want[c]) {
            let ch = &mut self.m.ch[c];
            let (lo, hi) = a.lv[c];
            ch.vscale = scale_for(ch, (hi - lo) / 4.0);
            ch.offset = -(hi + lo) / 2.0;
        }
        self.m.trig_src = first;
        self.m.trig_level = mid_level(&a.st[first]);
        // the hardware search starts with one deep record; other sources go through the time bases from fast to slow
        a.deep = self.src.is_hw();
        a.plan = if a.deep { HW_PLAN.to_vec() } else { TBASES.iter().map(|&t| (t, 0)).collect() };
        if a.deep && (0..n_ch()).filter(|&c| a.back.ch[c].on).count() > 1 {
            a.plan[1].1 = DEEP_MULTI;
        }
        self.set_search(&a.plan, 0);
        self.m.acq = a.back.acq;
        // the search needs records that trigger at the new level
        self.m.auto_fast = false;
        a.stage = Stage::Search(0);
        true
    }

    /// An auto set-up that cannot finish (explicit STOP or the owner ended): the set-up from before it back, as
    /// "no signal found" brings it back, but in STOP; the measure unit's request withdrawn. Its receipt is no longer
    /// active, so `*OPC?` reports it cancelled.
    pub(super) fn auto_cancel(&mut self, reason: &str) {
        let Some(a) = self.auto.run.take() else { return };
        let _ = self.src.hw_levels(None);
        let mut back = *a.back;
        self.requests = a.back_requests;
        back.keep_session(&self.m);
        self.m = back;
        self.m.run = RunState::Stop;
        self.m.status = TrigStatus::Stop;
        self.mark_changed();
        self.toast(reason);
    }

    fn auto_end(&mut self, a: AutoRun) {
        self.m.auto_fast = false;
        // the deep record was for the search: Auto depth, as the auto set-up leaves it
        self.m.mdepth = 0;
        let _ = self.src.hw_levels(None);
        self.scpi_finish_operation(OperationToken::Auto(a.id));
        eprintln!("oos-ui auto: levels {:?}, periods {:?}", a.lv, a.period);
        let stats = |c: usize| Stats { vmin: a.lv[c].0, vmax: a.lv[c].1, ..a.st[c] };
        // the channels with a period first (the trigger goes to the first), then those with a signal but no steady
        // period (noise, glitches, an irregular bus): they keep the fitted scale and level, the time base comes from the
        // window that showed most of their height
        let mut found: Vec<(usize, Stats, f64)> =
            (0..n_ch()).filter_map(|c| a.period[c].map(|p| (c, stats(c), p))).collect();
        let timed = !found.is_empty();
        found.extend((0..n_ch()).filter(|&c| a.want[c] && a.period[c].is_none()).map(|c| (c, stats(c), f64::NAN)));
        if found.is_empty() {
            // the stamp only counts up: records of the run must not pass as taken with the set-up restored
            let mut back = *a.back;
            self.requests = a.back_requests;
            back.keep_session(&self.m);
            self.m = back;
            self.toast("Auto set-up: no signal found");
        } else {
            // the others as they were: on, with their scale
            for c in (0..n_ch()).filter(|&c| !found.iter().any(|f| f.0 == c)) {
                self.m.ch[c] = a.back.ch[c].clone();
            }
            self.m.acq = a.back.acq;
            self.m.mdepth = a.back.mdepth;
            // the search ran at full bandwidth (a fast signal must not look small); the channel's own choice comes back,
            // Auto by default, which keeps the noise of slow time bases off the trigger (trigger.md 7)
            for &(c, _, _) in &found {
                self.m.ch[c].bw = a.back.ch[c].bw;
            }
            place(&mut self.m, &found);
            if self.m.auto_nrej {
                self.auto_noise_reject();
            }
            if timed {
                self.toast("Auto set-up");
                // the views of the signal on a bar in the waveform window
                self.auto.bar = Some(self.now);
            } else {
                self.m.tscale = a.best[found[0].0].map_or(a.back.tscale, |b| b.1);
                self.m.tfine = 1.0;
                self.toast("Auto set-up: no steady period");
            }
            self.commit_placement(&found, true);
        }
        // the board holds the result before this step publishes it (`step_guards` held the search's setting)
        self.hold_to_board();
        self.dirty_map = true;
        self.mark_changed();
    }

    /// Only a completed placement is an edit. The staged search also selects
    /// an analogue edge and supplies a time base even without a steady period.
    fn commit_placement(&mut self, found: &[(usize, Stats, f64)], staged: bool) {
        use super::requests::Field;
        for &(c, _, _) in found {
            self.wrote([Field::Enabled(c), Field::Coupling(c), Field::Scale(c), Field::Fine(c), Field::Offset(c)]);
        }
        if staged {
            self.wrote([Field::Trigger, Field::Line, Field::Reference]);
        }
        if staged || found.iter().any(|f| f.2.is_finite() && f.2 > 0.0) {
            self.wrote([Field::Time, Field::FineTime]);
        }
        if !found.is_empty() {
            self.wrote([Field::Source, Field::Level, Field::Edge, Field::Sweep]);
        }
        self.wrote([Field::Delay]);
    }
}

#[cfg(test)]
impl Ui {
    /// Bounded Fit record helper: scale/position/time base from shown refs;
    /// never called by hardware Auto and never turns an ADC channel on.
    pub(super) fn autoset_reference(&mut self) {
        let shown: Vec<usize> = self
            .refs
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let r = r.as_ref()?;
                (r.on && r.v.len() >= 4 && r.dt.is_finite() && r.dt > 0.0).then_some(i)
            })
            .collect();
        if shown.is_empty() {
            self.toast("Fit record: no reference on");
            return;
        }
        // Borrow the records: four 20M files must not create four extra 80MB vectors.
        // `shown` holds slots with a reference only
        let waves: Vec<(&[f32], f64)> =
            shown.iter().filter_map(|&i| self.refs[i].as_ref().map(|r| (r.v.as_slice(), r.dt))).collect();
        let views = autoset_shown(&mut self.m, &waves);
        let mut any = false;
        let mut fitted = Vec::new();
        for (&i, view) in shown.iter().zip(views) {
            if let Some((vpd, offset)) = view {
                if let Some(r) = &mut self.refs[i] {
                    r.vpd = vpd;
                    r.offset = offset;
                    any = true;
                    fitted.push(i);
                }
            }
        }
        if !any {
            self.toast("Fit record: no signal found");
            return;
        }
        // Keep the chosen time window in an actual record, including files whose
        // first sample is far from zero. Prefer the user's selected shown source.
        let selected = self.selected_workspace_source().and_then(|id| match id {
            WaveId::Ref(i) if fitted.contains(&i) => Some(i),
            _ => None,
        });
        if let Some(reference) = selected.or_else(|| fitted.first().copied()).and_then(|i| self.refs[i].as_ref()) {
            let end = reference.t0 + reference.dt * reference.v.len().saturating_sub(1) as f64;
            let half = self.m.time_per_div() as f64 * HDIV as f64 * 0.5;
            let center = self.m.delay as f64;
            if center + half < reference.t0 || center - half > end {
                self.m.delay = (reference.t0 + 0.5 * (end - reference.t0)) as f32;
            }
        }
        if self.m.zoom {
            self.reset_zoom();
        }
        self.ph.clear();
        self.phz.clear();
        self.measure_refs();
        self.dirty_map = true;
        self.toast("Record fitted");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches (G-ACQ-59): an auto set-up whose result is 1 GSa/s, after a search below it, published for a
    // step with each input's request instead of the 20 MHz hold, and the request published again when the hold came.
    #[cfg(oos_board = "mho")]
    #[test]
    fn an_autoset_ending_at_1_gsas_publishes_the_held_band() {
        use crate::ui::mho_band_tests::{published_mhz, screen};
        for i in 0..NCH {
            let (mut ui, shared, ..) = screen(i);
            ui.auto_start();
            ui.step(0.02);
            assert!(!ui.m.bw_held, "the search below 1 GSa/s");
            let mut a = ui.auto.run.take().unwrap();
            (a.stage, a.plan, a.since) = (Stage::Search(0), vec![(1e-6, 10_000)], f64::NEG_INFINITY);
            (a.want[i], a.period[i], a.lv[i], a.full[i]) = (true, Some(3e-6), (-0.5, 0.5), 1.0);
            ui.auto.run = Some(a);
            ui.step(0.02);
            assert!(ui.auto.run.is_none(), "ended in that step");
            assert_eq!((tscales()[ui.m.tscale], mdepths()[ui.m.mdepth].1), (1e-6, 10_000), "CH{}", i + 1);
            assert_eq!((ui.m.ch[i].bw, ui.m.bw_held), (BW_AUTO, true));
            let revision = shared.lock().unwrap().mho_raw.revision;
            assert_eq!(published_mhz(&shared), 20, "CH{}: the first publication", i + 1);
            assert_eq!(crate::settings::channel::BW[0].query(&ui.m, i), "20M");
            ui.step(0.02);
            assert_eq!(shared.lock().unwrap().mho_raw.revision, revision, "CH{}: no second request", i + 1);
        }
    }

    #[test]
    fn immediate_auto_records_the_placement_over_a_previous_delay() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0.125;:AUT");
        assert_eq!((ui.m.delay, ui.requested().delay), (0.0, 0.0));
    }

    #[test]
    fn no_signal_and_cancel_restore_pre_search_requests_with_the_setup() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0.125");
        let before = ui.requests.clone();
        ui.auto_start();
        scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0.25");
        let job = ui.auto.run.take().unwrap();
        ui.auto_end(job);
        assert_eq!(ui.requests, before);
        assert_eq!(ui.m.delay, 0.125);
        ui.auto_start();
        scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0.25");
        assert_eq!((ui.m.delay, ui.requested().delay), (0.25, 0.25));
        ui.auto_cancel("cancelled");
        assert_eq!((ui.m.delay, ui.requested().delay), (0.125, 0.125));
        assert_eq!(ui.requests, before);
    }

    #[test]
    fn cancelling_a_search_keeps_requests_that_were_held_before_auto() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.delay = 1.0;
        ui.wrote([crate::ui::requests::Field::Delay]);
        ui.m.delay = 0.0;
        let before = ui.requests.clone();
        ui.auto_start();
        assert!(ui.auto_running());
        assert_eq!(ui.requests, before);
        ui.auto_cancel("cancelled");
        assert_eq!(ui.requests, before);
        assert_eq!(ui.m.delay, 0.0);
    }

    #[test]
    fn reference_autoset_reuses_samples_and_recenters_a_record_away_from_zero() {
        let mut ui = Ui::new(Source::Demo { t: 0.0 });
        ui.m.ch.iter_mut().for_each(|ch| ch.on = false);
        ui.m.run = RunState::Stop;
        ui.refs[0] = Some(sine_ref(2000, 10.0, 1e-7));
        ui.refs[0].as_mut().unwrap().t0 = 0.123;
        let pointer = ui.refs[0].as_ref().unwrap().v.as_ptr();
        let trigger = (ui.m.trigger_wave(), ui.m.trig_level, ui.m.trig_mode);
        ui.autoset_reference();
        let record = ui.refs[0].as_ref().unwrap();
        assert_eq!(record.v.as_ptr(), pointer);
        assert!(ui.m.delay as f64 >= record.t0 && ui.m.delay as f64 <= record.t0 + record.dt * record.v.len() as f64);
        assert_eq!((ui.m.trigger_wave(), ui.m.trig_level, ui.m.trig_mode), trigger);
        assert_eq!((ui.m.run, ui.replay.captures), (RunState::Stop, 0));
    }

    #[test]
    fn successful_hardware_autoset_restores_configured_memory_depth() {
        let mut ui = Ui::new(Source::Demo { t: 0.0 });
        ui.m.mdepth = 1;
        let back = Box::new(ui.m.clone());
        ui.m.mdepth = 0;
        ui.auto_end(AutoRun {
            id: 0,
            back,
            back_requests: ui.requests.clone(),
            stage: Stage::Search(0),
            records: 0,
            since: 0.0,
            fits: true,
            lv: [(-1.0, 1.0); NCH],
            want: [true; NCH],
            period: [Some(1e-6), None, None, None],
            full: [2.0; NCH],
            swing: [2.0; NCH],
            st: [Stats::default(); NCH],
            best: [None; NCH],
            stamp: 0,
            plan: Vec::new(),
            deep: false,
        });
        assert_eq!(ui.m.mdepth, 1);
    }

    #[test]
    #[ignore = "local user-provided D-drive files; no app, window or services"]
    fn actual_gen7_20m_reference_fit_is_bounded_and_keeps_native_records() {
        let mut ui = Ui::new(Source::Demo { t: 0.0 });
        for path in ["D:/Gen7_65GB_CP_Q6_n_Ch2.wfm", "D:/Gen7_65GB_CP_Q6_p_Ch1.wfm"] {
            let bytes = std::fs::read(path).unwrap();
            ui.load_waveform_auto(&bytes, path.rsplit('/').next().unwrap()).unwrap();
        }
        let identity: Vec<_> = ui.refs.iter().flatten().map(|r| (r.v.as_ptr(), r.v.len(), r.dt, r.t0)).collect();
        let acquisition =
            (ui.m.run, ui.m.trigger_wave(), ui.m.trig_mode, ui.m.trig_level, ui.counts.records, ui.replay.captures);
        let start = std::time::Instant::now();
        for slot in 0..2 {
            let other = ui.refs[1 - slot].as_ref().map(|r| (r.vpd, r.offset));
            ui.select_workspace_source(WaveId::Ref(slot));
            assert!(ui.fit_selected_record());
            assert_eq!(other, ui.refs[1 - slot].as_ref().map(|r| (r.vpd, r.offset)));
            let record = ui.refs[slot].as_ref().unwrap();
            let half = ui.m.time_per_div() as f64 * HDIV as f64 * 0.5;
            assert!(ui.m.delay as f64 - half <= record.t0 + 1e-14);
            assert!(ui.m.delay as f64 + half >= record.t0 + (record.v.len() - 1) as f64 * record.dt - 1e-14);
        }
        let elapsed = start.elapsed();
        assert_eq!(
            identity,
            ui.refs.iter().flatten().map(|r| (r.v.as_ptr(), r.v.len(), r.dt, r.t0)).collect::<Vec<_>>()
        );
        assert_eq!(
            acquisition,
            (ui.m.run, ui.m.trigger_wave(), ui.m.trig_mode, ui.m.trig_level, ui.counts.records, ui.replay.captures)
        );
        assert!(ui.refs.iter().flatten().all(|r| r.vpd > 0.0 && r.offset.is_finite()));
        assert!(elapsed < std::time::Duration::from_secs(3), "bounded setup took {elapsed:?}");
        eprintln!("actual Gen7 two20M explicit selected-reference Fit: {elapsed:?}; native pointers/metadata, other refs and acquisition state unchanged");
    }

    /// The bar after an auto set-up: periods and edges of the trigger channel, gone after a tap elsewhere.
    #[test]
    fn view_bar_sets_periods_and_edges() {
        let mut u = crate::ui::testkit::demo_ui();
        u.m.trig_src = 0;
        for _ in 0..20 {
            u.step(0.05);
        }
        let p = u.meas(0, Meas::Period);
        assert!((p - 1e-3).abs() < 1e-5, "demo CH1 period {}", p);
        u.auto.bar = Some(u.now);
        let mut cv = Canvas::new(PANEL_W, PANEL_H);
        u.render(&mut cv);
        if let Ok(d) = std::env::var("OOS_SHOT_DIR") {
            let _ = std::fs::write(format!("{}/auto-bar.png", d), crate::store::png_of(&cv));
        }
        let tap = |u: &mut Ui, v: AutoView| {
            let r = u.auto_bar_rects().into_iter().find(|b| b.1 == Some(v)).unwrap().0;
            u.tap(r.x + r.w / 2, r.y + r.h / 2);
        };
        // about three and about ten periods on the screen
        tap(&mut u, AutoView::Few);
        let span = |u: &Ui| u.m.time_per_div() as f64 * HDIV as f64 / p;
        assert!((3.0..6.0).contains(&span(&u)), "{}", span(&u));
        tap(&mut u, AutoView::Many);
        assert!((9.9..20.0).contains(&span(&u)), "{}", span(&u));
        // the edges: the slope follows, the time base is near the edge time
        for _ in 0..10 {
            u.step(0.05);
        }
        tap(&mut u, AutoView::Fall);
        assert_eq!(u.m.slope, Slope::Fall);
        assert!(span(&u) < 0.2, "{}", span(&u));
        tap(&mut u, AutoView::Rise);
        assert_eq!(u.m.slope, Slope::Rise);
        assert!(u.auto_bar_on());
        // the cross closes it
        let x = u.auto_bar_rects().into_iter().find(|b| b.1.is_none()).unwrap().0;
        u.tap(x.x + x.w / 2, x.y + x.h / 2);
        assert!(!u.auto_bar_on());
        // so does a tap elsewhere
        u.auto.bar = Some(u.now);
        u.tap(u.plot.grid.x + 20, u.plot.grid.y + u.plot.grid.h - 30);
        assert!(!u.auto_bar_on());
        // inside the plot, above the band an auto set-up leaves free at the top (0.8 div), clear of the trigger mark
        let g = u.plot.grid;
        let b = u.auto_bar_rects();
        assert!(b.iter().all(|(r, _)| r.y > g.y
            && r.y + r.h < g.y + (0.8 * g.h as f32 / 8.0) as i32
            && r.x > g.x
            && r.x + r.w < g.x + g.w));
        let mid = g.x + g.w / 2;
        assert!(b.iter().all(|(r, _)| r.x > mid + 6 || r.x + r.w < mid - 6));
    }

    fn run(ui: &mut Ui) {
        ui.auto_start();
        for _ in 0..4000 {
            ui.step(0.02);
            if ui.auto.run.is_none() {
                return;
            }
        }
        panic!("auto set-up never ended");
    }

    #[test]
    fn looks_only_at_the_channels_that_are_on() {
        let mut ui = crate::ui::testkit::demo_ui();
        for c in 0..NCH {
            ui.m.ch[c].on = c == 0;
        }
        ui.m.trig_src = 1;
        run(&mut ui);
        assert_eq!((0..NCH).filter(|&c| ui.m.ch[c].on).collect::<Vec<_>>(), [0]);
        assert_eq!(ui.m.trig_src, 0);
        // the search runs at full bandwidth, the channel keeps its own choice: Auto by default, Full when chosen
        assert_eq!(ui.m.ch[0].bw, BW_AUTO);
        assert_eq!(ui.m.run, RunState::Run);
        ui.m.ch[0].bw = BW_FULL;
        run(&mut ui);
        assert_eq!(ui.m.ch[0].bw, BW_FULL);
    }

    #[cfg(oos_board = "dho")]
    #[test]
    fn noise_reject_menu_setup_scpi_and_hardware() {
        let mut ui = crate::ui::testkit::demo_ui();
        // a new set-up: Auto bandwidth, noise reject off
        assert!(ui.m.ch.iter().all(|c| c.bw == BW_AUTO) && !ui.m.trig_nrej);
        assert!(ui.trigger_items().contains(&Item::TrigNoise));
        ui.select_option(Item::TrigNoise, "On");
        assert!(ui.m.trig_nrej && ui.m.trig_hyst_div() == 0.7);
        let back = crate::store::parse_setup(&crate::store::setup_text(&ui.m)).unwrap();
        assert!(back.trig_nrej);
        assert!(crate::board::dho::hw::settings(&ui.m, false).noise_reject);
        ui.m.trig_nrej = false;
        let mut scpi = crate::scpi::Scpi::open(0);
        let cv = Canvas::new(PANEL_W, PANEL_H);
        scpi.exec_line(&mut ui, &cv, ":TRIG:NREJ ON");
        assert_eq!(scpi.exec_line(&mut ui, &cv, ":TRIG:NREJ?"), b"1");
        assert!(ui.m.trig_nrej);
    }

    // Break it catches: the levels stages waiting the full auto time per record, or the fast auto trigger staying on
    // after the auto set-up (docs/fork/trigger-lockin.md)
    #[cfg(oos_board = "dho")]
    #[test]
    fn levels_stages_use_the_fast_auto_trigger_only() {
        let mut ui = crate::ui::testkit::demo_ui();
        assert!(!crate::board::dho::hw::settings(&ui.m, false).auto_fast);
        ui.auto_start();
        assert!(crate::board::dho::hw::settings(&ui.m, false).auto_fast);
        let mut seen_search = false;
        for _ in 0..4000 {
            ui.step(0.02);
            match ui.auto.run.as_ref().map(|a| matches!(a.stage, Stage::Search(_))) {
                Some(true) => {
                    seen_search = true;
                    assert!(!ui.m.auto_fast, "the search triggers at the new level");
                }
                Some(false) => assert!(ui.m.auto_fast),
                None => break,
            }
        }
        assert!(seen_search && ui.auto.run.is_none() && !ui.m.auto_fast);
        // a failed run (no channel worth a period) ends without it too
        let mut ui = crate::ui::testkit::demo_ui();
        for c in 0..NCH {
            ui.m.ch[c].on = c == 3;
        }
        run(&mut ui);
        assert!(!ui.m.auto_fast);
    }

    /// A hardware-like record of CH1 under settings stamp `stamp`: the signal `sig` of the time (s) over the window of
    /// the time base set now, 8000 samples, the hardware point in the middle.
    fn hw_record_of(ui: &Ui, stamp: u64, sig: &dyn Fn(f64) -> f32) -> crate::wave::Record {
        let window = ui.m.time_per_div() as f64 * HDIV as f64;
        let n = 8000usize;
        let dt = window * 1.25 / n as f64;
        let v: Vec<f32> = (0..n).map(|i| sig(i as f64 * dt)).collect();
        let f = std::sync::Arc::new(crate::board::Frame {
            seq: 1,
            dt,
            pre: n / 2,
            ch: [v, Vec::new(), Vec::new(), Vec::new()],
            stamp,
            ..Default::default()
        });
        crate::wave::to_record(&f, &ui.m, 3600, window, ui.m.delay as f64 - window / 2.0)
    }

    #[test]
    fn search_borrows_the_entire_retained_channel() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.last[0] = Some(hw_record_of(&ui, 1, &|t| if t % 1e-3 < 0.5e-3 { -1.0 } else { 1.0 }));
        let record = ui.last[0].as_ref().unwrap();
        let raw = record.raw.as_ref().unwrap();
        let (samples, dt) = ui.auto_search_samples(0, record.dt);
        assert!(raw.i1 - raw.i0 < raw.frame.ch[0].len() && record.dt != raw.frame.dt);
        assert_eq!(samples.as_ptr(), raw.frame.ch[0].as_ptr());
        assert_eq!(samples.len(), raw.frame.ch[0].len());
        assert_eq!(dt, raw.frame.dt);
    }

    #[test]
    fn search_uses_screen_volts_for_short_raw_channels_and_envelopes() {
        for (raw_len, envelope) in [(0, false), (1, false), (8000, true)] {
            let mut ui = crate::ui::testkit::demo_ui();
            ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
            ui.auto_start();
            ui.m.tscale = tscale_for(2e-3);
            let run = ui.auto.run.as_mut().unwrap();
            run.stage = Stage::Search(0);
            run.plan = vec![(2e-3, 0), (20e-3, 0)];
            run.want[0] = true;
            run.full[0] = 4.0;

            let stamp = run.stamp;
            let mut record = hw_record_of(&ui, stamp, &|t| if t % 1e-3 < 0.5e-3 { -1.0 } else { 1.0 });
            let frame = std::sync::Arc::make_mut(&mut record.raw.as_mut().unwrap().frame);
            frame.ch[0].truncate(raw_len);
            frame.envelope = envelope;
            record.ch[0][..3].copy_from_slice(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]);
            ui.last[0] = Some(record);

            let record = ui.last[0].as_ref().unwrap();
            let (samples, dt) = ui.auto_search_samples(0, record.dt);
            assert_eq!(dt, record.dt);
            assert_eq!(samples.len(), record.ch[0].len());
            assert_eq!(samples[..3], [0.0; 3]);
            assert_eq!(samples[3..], record.ch[0][3..]);
            let expected = periodic(&samples, record.dt).unwrap();

            ui.auto_step();
            let run = ui.auto.run.as_ref().unwrap();
            assert!(matches!(run.stage, Stage::Search(1)));
            assert_eq!(run.period[0], Some(expected));
            assert_eq!(run.swing[0], 2.0);
            assert_eq!(run.lv[0], (-1.0, 1.0));
        }
    }

    /// Runs an auto set-up on hardware-like records (`hw_record_of`) without letting time pass; returns the stages seen.
    fn run_hw(ui: &mut Ui, lo: f32, hi: f32) -> Vec<String> {
        run_hw_of(ui, &|t| if ((t + 0.3e-3) % 1e-3) < 0.5e-3 { hi } else { lo })
    }

    fn run_hw_of(ui: &mut Ui, sig: &dyn Fn(f64) -> f32) -> Vec<String> {
        for c in 0..NCH {
            ui.m.ch[c].on = c == 0;
        }
        ui.auto_start();
        let mut stages = Vec::new();
        for _ in 0..20 {
            let Some(a) = ui.auto.run.as_ref() else { return stages };
            let stamp = a.stamp;
            stages.push(match a.stage {
                Stage::Wide => "wide".to_string(),
                Stage::Fit => "fit".to_string(),
                Stage::Search(i) => format!("search {}", i),
            });
            // a record of the stage before does not count
            ui.last[0] = Some(hw_record_of(ui, stamp - 1, sig));
            ui.auto_step();
            assert_eq!(ui.auto.run.as_ref().map(|a| a.stamp), Some(stamp), "an old record ended a stage");
            ui.last[0] = Some(hw_record_of(ui, stamp, sig));
            ui.auto_step();
        }
        panic!("auto set-up never ended: {:?}", stages);
    }

    // Break it catches: stages that wait for several records and a time on the hardware (2.5 to 5.4 s on the unit),
    // or that take a record of the stage before (docs/fork/trigger-lockin.md)
    #[test]
    fn hardware_records_settle_a_stage_at_once() {
        // probe-comp output: 0.3 V at 1 V/div is under 0.4 div, so the wide stage rescales and looks again
        let mut ui = crate::ui::testkit::demo_ui();
        let now = ui.now;
        let stages = run_hw(&mut ui, 0.0, 0.3);
        assert_eq!(ui.now, now);
        assert_eq!(&stages[..2], ["wide", "fit"]);
        assert!(ui.auto.run.is_none() && ui.m.ch[0].on);
        assert!((ui.m.trig_level - 0.15).abs() < 0.02, "level {}", ui.m.trig_level);
        let p = ui.m.time_per_div() as f64 * HDIV as f64;
        assert!((1.5e-3..=12e-3).contains(&p), "window {} s for a 1 ms period", p);
        // a signal that reads well at the wide scale: no second look
        let mut ui = crate::ui::testkit::demo_ui();
        let stages = run_hw(&mut ui, -1.0, 2.0);
        assert_eq!(&stages[..2], ["wide", "search 0"]);
        assert!(ui.auto.run.is_none() && (ui.m.trig_level - 0.5).abs() < 0.1, "level {}", ui.m.trig_level);
    }

    // Break it catches: an auto set-up that throws away the scale and level it found because the signal has no steady
    // period (the noisy 5 V signal of docs/fork/trigger-lockin.md), or one that keeps a channel without a signal
    #[test]
    fn a_signal_without_a_steady_period_keeps_scale_and_level() {
        let mut ui = crate::ui::testkit::demo_ui();
        let back = ui.m.clone();
        // 0..5 V pulses at irregular distances (0.2 to 1.9 ms), seen at every time base
        let edges: Vec<f64> = {
            let (mut t, mut x, mut v) = (0.0f64, 7u32, Vec::new());
            while t < 1.0 {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                t += 0.2e-3 + (x >> 8) as f64 / (1u64 << 24) as f64 * 1.7e-3;
                v.push(t);
            }
            v
        };
        let sig = move |t: f64| {
            let k = edges.partition_point(|&e| e <= t);
            if k % 2 == 1 {
                5.0
            } else {
                0.0
            }
        };
        run_hw_of(&mut ui, &sig);
        assert!(ui.auto.run.is_none());
        assert!(ui.m.ch[0].on && ui.m.ch[0] != back.ch[0], "the fit stays");
        let vpd = ui.m.ch[0].volts_per_div();
        assert!((5.0 / vpd) > 2.0 && (5.0 / vpd) <= 8.0, "5 V over {} div", 5.0 / vpd);
        assert!((ui.m.trig_level - 2.5).abs() < 0.3, "level {}", ui.m.trig_level);
        assert_eq!(ui.m.trig_src, 0);
        assert!(ui.toast.as_ref().is_some_and(|t| t.0.contains("no steady period")));
        assert!(!ui.auto_bar_on());
        // a flat input is still no signal: the set-up stays
        let mut ui = crate::ui::testkit::demo_ui();
        let back = ui.m.clone();
        run_hw_of(&mut ui, &|_| 0.004);
        assert_eq!(ui.m.ch[0], back.ch[0]);
        assert!(ui.toast.as_ref().is_some_and(|t| t.0.contains("no signal")));
    }

    // Break it catches: the opt-in noise reject left off on a signal whose noise exceeds the hysteresis (it then
    // retriggers on the noise), turned on for a clean one, or touched while the option is off
    #[test]
    fn opt_in_noise_reject_follows_the_noise_on_the_levels() {
        let noisy = |t: f64| {
            // 0..5 V, 1 kHz, +-0.6 V pseudo-random noise (about 0.35 V sigma, more than 0.3 div at 1 or 2 V/div / 6)
            let k = (t * 1e9) as u64;
            let r = (k.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) >> 40) as f32
                / (1u64 << 24) as f32;
            (if ((t + 0.3e-3) % 1e-3) < 0.5e-3 { 5.0 } else { 0.0 }) + (r - 0.5) * 1.2
        };
        let clean = |t: f64| if ((t + 0.3e-3) % 1e-3) < 0.5e-3 { 5.0 } else { 0.0 };
        for (opt, sig, want) in
            [(true, &noisy as &dyn Fn(f64) -> f32, true), (true, &clean, false), (false, &noisy, false)]
        {
            let mut ui = crate::ui::testkit::demo_ui();
            ui.m.auto_nrej = opt;
            run_hw_of(&mut ui, sig);
            assert_eq!(ui.m.trig_nrej, want, "opt-in {} noise {:?}", opt, crate::wave::flat_noise(&ui.record_volts(0)));
        }
        // the option is part of the set-up and of the trigger menu
        let mut ui = crate::ui::testkit::demo_ui();
        assert!(ui.trigger_items().contains(&Item::TrigAutoNoise));
        ui.select_option(Item::TrigAutoNoise, "On");
        assert!(crate::store::parse_setup(&crate::store::setup_text(&ui.m)).unwrap().auto_nrej);
    }

    /// A hardware source whose thread is played by hand, CH1 alone.
    fn hw_ui() -> (Ui, crate::board::HwShared) {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        for c in 0..NCH {
            ui.m.ch[c].on = c == 0;
        }
        (ui, shared)
    }

    /// The retired selector as a test sets it (`note_retired_levels_selector`): what the process reads, and the lines
    /// it wrote. Each test runs on a thread of its own, so each starts like a new process, without the selector.
    #[derive(Default)]
    pub(super) struct Selector {
        pub noted: std::sync::OnceLock<()>,
        pub read: (Option<String>, String),
        pub log: Vec<String>,
    }

    thread_local! {
        pub(super) static SELECTOR: std::cell::RefCell<Selector> = Default::default();
    }

    /// A new process whose environment variable is `env` and whose system.conf is `conf`.
    fn set_selector(env: Option<&str>, conf: &str) {
        let read = (env.map(str::to_string), conf.to_string());
        SELECTOR.with(|s| *s.borrow_mut() = Selector { read, ..Default::default() });
    }

    // Break it catches: the selector misread (the environment variable no longer winning over system.conf)
    #[test]
    fn measure_unit_levels_only_on_request() {
        assert!(!unit_levels_from(None, ""));
        assert!(!unit_levels_from(None, "autoset.levels = records\n"));
        assert!(unit_levels_from(None, "autoset.levels = unit\n"));
        assert!(unit_levels_from(Some("unit"), "autoset.levels = records\n"));
        assert!(!unit_levels_from(Some("records"), "autoset.levels = unit\n"));
    }

    // Break it catches: the selector read again for every auto set-up, or its line written more than once
    #[test]
    fn the_retired_selector_is_read_and_noted_once() {
        let noted = std::sync::OnceLock::new();
        let (mut reads, mut log) = (0, Vec::new());
        for _ in 0..3 {
            let read = || {
                reads += 1;
                (None, "autoset.levels = unit\n".to_string())
            };
            note_retired_once(&noted, read, &mut |line| log.push(line.to_string()));
        }
        assert_eq!((reads, log), (1, vec![RETIRED_NOTE.to_string()]));
    }

    // Break it catches: an auto set-up that asks the measure unit for its levels again (stale levels on the unit,
    // 2026-11-15) when an old system.conf or the environment says `autoset.levels = unit`, a result that depends on the
    // selector, or a note missing or written for every auto set-up
    #[test]
    fn every_autoset_takes_the_levels_from_the_records() {
        let run = || {
            let (mut ui, shared) = hw_ui();
            ui.auto_start();
            assert!(matches!(ui.auto.run.as_ref().unwrap().stage, Stage::Wide));
            assert_eq!(shared.lock().unwrap().levels_want, None, "the measure unit was asked");
            ui.auto.run = None;
            // the probe-comp output: the wide stage rescales and looks again, from the records
            let (mut ui, shared) = hw_ui();
            let stages = run_hw(&mut ui, 0.0, 0.3);
            assert_eq!(&stages[..2], ["wide", "fit"]);
            assert!(ui.auto.run.is_none() && shared.lock().unwrap().levels_want.is_none());
            (ui.m.ch[0].clone(), ui.m.tscale, ui.m.trig_level)
        };
        set_selector(None, "");
        let want = run();
        for (env, conf, noted) in [
            (None, "", false),
            (None, "autoset.levels = records\n", false),
            (None, "autoset.levels = unit\n", true),
            (Some("unit"), "", true),
            (Some("unit"), "autoset.levels = records\n", true),
            (Some("records"), "autoset.levels = unit\n", false),
        ] {
            set_selector(env, conf);
            for _ in 0..2 {
                assert_eq!(run(), want, "{:?} {:?}", env, conf);
            }
            let log = SELECTOR.with(|s| s.borrow().log.clone());
            let lines = if noted { vec![RETIRED_NOTE.to_string()] } else { Vec::new() };
            assert_eq!(log, lines, "{:?} {:?}: one line for four auto set-ups", env, conf);
        }
        // off the hardware the selector never mattered: no line
        set_selector(None, "autoset.levels = unit\n");
        run_hw(&mut crate::ui::testkit::demo_ui(), 0.0, 0.3);
        assert!(SELECTOR.with(|s| s.borrow().log.is_empty()));
    }

    // Break it catches: the hardware search going through the five time bases again (a record each), a deep record
    // left behind, a 20 ms/div record for a signal the deep one timed, or a fast signal timed from a folded record
    #[test]
    fn one_deep_record_finds_the_period() {
        let square = |f: f64| move |t: f64| if (t * f + 0.3) % 1.0 < 0.5 { 3.0f32 } else { 0.0 };
        for (f, want) in
            [(1e3, vec![FAST_TBASE, DEEP.0]), (50.0, vec![FAST_TBASE, DEEP.0, SLOW_TBASE]), (2e7, vec![FAST_TBASE])]
        {
            let (mut ui, _shared) = hw_ui();
            ui.auto_start();
            levels_record(&mut ui);
            assert!(matches!(ui.auto.run.as_ref().unwrap().stage, Stage::Search(0)));
            assert_eq!(tscales()[ui.m.tscale], tscales()[tscale_for(FAST_TBASE)], "the full rate first");
            let sig = square(f);
            let mut seen = Vec::new();
            for _ in 0..6 {
                let Some(a) = ui.auto.run.as_ref() else { break };
                seen.push(tscales()[ui.m.tscale]);
                // the samples of the record at the rate of the time base (deep: 1 M points over 12 div)
                let window = ui.m.time_per_div() as f64 * HDIV as f64;
                let n = if mdepths()[ui.m.mdepth].1 == DEEP.1 { 200_000 } else { 20_000 };
                let dt = window / n as f64;
                let v: Vec<f32> = (0..n).map(|k| sig(k as f64 * dt)).collect();
                let fr = std::sync::Arc::new(crate::board::Frame {
                    seq: 1,
                    dt,
                    pre: n / 2,
                    ch: [v, Vec::new(), Vec::new(), Vec::new()],
                    stamp: a.stamp,
                    ..Default::default()
                });
                ui.last[0] = Some(crate::wave::to_record(&fr, &ui.m, 3600, window, -window / 2.0));
                ui.auto_step();
            }
            assert!(ui.auto.run.is_none(), "{} Hz: {:?}", f, seen);
            let want: Vec<f32> = want.iter().map(|&t| tscales()[tscale_for(t)]).collect();
            assert_eq!(seen, want, "{} Hz", f);
            assert!(ui.m.ch[0].on);
            assert_eq!(mdepths()[ui.m.mdepth].1, 0, "Auto depth after the search");
            let period = ui.m.time_per_div() as f64 * HDIV as f64;
            assert!(period > 1.0 / f && period < 30.0 / f, "{} Hz: {} s on the screen", f, period);
        }
    }

    /// The record of the levels stage: every channel from 0 to 3 V, read well at the wide scale, so the auto set-up
    /// fits.
    fn levels_record(ui: &mut Ui) {
        let stamp = ui.auto.run.as_ref().unwrap().stamp;
        let mut record = hw_record_of(ui, stamp, &|t| if ((t + 0.3e-3) % 1e-3) < 0.5e-3 { 3.0 } else { 0.0 });
        let frame = std::sync::Arc::make_mut(&mut record.raw.as_mut().unwrap().frame);
        frame.ch = std::array::from_fn(|_| frame.ch[0].clone());
        record.ch = std::array::from_fn(|_| record.ch[0].clone());
        ui.last[0] = Some(record);
        ui.auto_step();
    }

    // Break it catches: the deep search record at 1 M points with several channels on (an 8 MB read: the unit rebooted)
    #[test]
    fn several_channels_keep_the_deep_record_small() {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        for c in 0..NCH {
            ui.m.ch[c].on = c < 3;
        }
        ui.auto_start();
        levels_record(&mut ui);
        assert_eq!(ui.auto.run.as_ref().unwrap().plan[1], (DEEP.0, DEEP_MULTI));
        assert!(shared.lock().unwrap().levels_want.is_none());
        // one channel: the deep record
        let (mut ui, _shared) = hw_ui();
        ui.auto_start();
        levels_record(&mut ui);
        assert_eq!(ui.auto.run.as_ref().unwrap().plan[1], DEEP);
    }

    // Break it catches: the slot dump that does not reach the thread, answers with another request's slots, or loses
    // a slot (the procedure for the slot map relies on all eight in order)
    #[test]
    fn debug_slots_dump_all_eight_over_scpi() {
        let (mut ui, shared) = hw_ui();
        let mut scpi = crate::scpi::Scpi::open(0);
        let cv = Canvas::new(PANEL_W, PANEL_H);
        assert_eq!(scpi.exec_line(&mut ui, &cv, ":DEB:SLOT?"), b"pending");
        let id = shared.lock().unwrap().slots_want.unwrap();
        let s: [[f32; 3]; 8] = std::array::from_fn(|k| [k as f32, 4000.0 + k as f32, 32768.5]);
        shared.lock().unwrap().slots = Some((id, Some(s)));
        let r = String::from_utf8(scpi.exec_line(&mut ui, &cv, ":DEBug:SLOTs?")).unwrap();
        let parts: Vec<&str> = r.split(';').collect();
        assert_eq!(parts.len(), 9, "{}", r);
        assert_eq!(parts[0], id.to_string());
        assert_eq!(parts[8], "7,4007,32768.5");
        assert!(shared.lock().unwrap().slots_want.unwrap() > id, "each query asks for a new run");
        let mut demo = crate::ui::testkit::demo_ui();
        assert_eq!(scpi.exec_line(&mut demo, &cv, ":DEB:SLOT?"), b"no hardware");
    }

    // Break it catches: the setup kept across a restart taken from the middle of an auto set-up (its fixed search
    // depth, Peak mode and time base then come back as the user's)
    #[test]
    fn a_restart_during_autoset_keeps_the_setup_from_before() {
        let (mut ui, _shared) = hw_ui();
        ui.m.ch[0].offset = 120.;
        ui.wrote([requests::Field::Offset(0)]);
        ui.m.ch[0].offset = 1.;
        let saved = ui.restart_setup();
        assert!(saved.contains("ch1.offset = 120\n"));
        let before = crate::store::setup_text(&ui.m);
        ui.auto_start();
        assert!(
            ui.auto.run.is_some() && crate::store::setup_text(&ui.m) != before,
            "the levels stage has its own time base and Peak"
        );
        assert_eq!(crate::store::setup_text(ui.setup_model()), before);
        assert_eq!(ui.restart_setup(), saved);
        ui.auto.run = None;
        assert_eq!(crate::store::setup_text(ui.setup_model()), crate::store::setup_text(&ui.m));
    }

    #[test]
    fn with_no_channel_on_nothing_happens() {
        let mut ui = crate::ui::testkit::demo_ui();
        for c in 0..NCH {
            ui.m.ch[c].on = false;
        }
        let m = ui.m.clone();
        ui.auto_start();
        assert!(ui.auto.run.is_none() && ui.m == m);
    }

    fn sine_ref(n: usize, cycles: f64, dt: f64) -> RefWave {
        let v: Vec<f32> = (0..n).map(|k| (k as f64 / n as f64 * cycles * std::f64::consts::TAU).sin() as f32).collect();
        RefWave { vpd: 10.0, offset: 3.0, ..RefWave::test(v, dt, 0.0) }
    }

    #[test]
    fn live_autoset_ignores_a_shown_reference() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.ch[1].on = false;
        ui.refs[0] = Some(sine_ref(2000, 10.0, 1e-7));
        ui.m.trig_level = 9.0;
        ui.m.trig_src = 2;
        ui.select_workspace_source(WaveId::Ref(0));
        let reference = {
            let r = ui.refs[0].as_ref().unwrap();
            (r.v.as_ptr(), r.v.len(), r.dt, r.t0)
        };
        ui.key(key::AUTO);
        let r = ui.refs[0].as_ref().unwrap();
        assert!((r.vpd - 10.0).abs() < 1e-6 && (r.offset - 3.0).abs() < 1e-6);
        assert_eq!((r.v.as_ptr(), r.v.len(), r.dt, r.t0), reference);
        assert!(!ui.m.ch[1].on);
        assert_eq!(ui.m.trig_src, 0);
        assert!(ui.m.trig_level < 2.0, "level {}", ui.m.trig_level);
        assert_ne!(ui.m.ch[0].vscale, 12);
    }

    #[test]
    fn hardware_autoset_entry_cannot_bypass_offline_mode_even_with_a_retained_adc_flag() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_offline(true);
        ui.m.ch[0].on = true;
        let before = ui.m.clone();
        ui.auto_start();
        assert_eq!(ui.m, before);
        assert!(!ui.auto_running());
        assert!(ui.toast.as_ref().unwrap().0.contains("Autoset needs a live channel; use Fit record"));
    }

    #[test]
    fn offline_autoset_is_a_noop_and_directs_the_user_to_fit_record() {
        let mut ui = crate::ui::testkit::demo_ui();
        for c in 0..NCH {
            ui.m.ch[c].on = false;
        }
        ui.m.run = RunState::Stop;
        ui.m.trig_level = 9.0;
        ui.m.trig_src = 2;
        ui.refs[9] = Some(sine_ref(2000, 10.0, 1e-7));
        ui.refs[0] = Some(sine_ref(2000, 10.0, 1e-7));
        ui.refs[0].as_mut().unwrap().on = false;
        let before = ui.m.clone();
        let references: Vec<_> = ui
            .refs
            .iter()
            .flatten()
            .map(|reference| {
                (
                    reference.v.as_ptr(),
                    reference.v.len(),
                    reference.dt,
                    reference.t0,
                    reference.vpd,
                    reference.offset,
                    reference.on,
                )
            })
            .collect();
        ui.key(key::AUTO);
        assert_eq!(ui.m, before);
        assert_eq!(
            references,
            ui.refs
                .iter()
                .flatten()
                .map(|reference| (
                    reference.v.as_ptr(),
                    reference.v.len(),
                    reference.dt,
                    reference.t0,
                    reference.vpd,
                    reference.offset,
                    reference.on
                ))
                .collect::<Vec<_>>()
        );
        assert!(!ui.auto_running());
        assert!(ui.toast.as_ref().unwrap().0.contains("Autoset needs a live channel; use Fit record"));
        assert!(ui.m.ch.iter().all(|c| !c.on));
        assert_eq!(ui.m.run, RunState::Stop);
        assert_eq!((ui.m.trig_src, ui.m.trig_level), (2, 9.0));
        let hidden = ui.refs[0].as_ref().unwrap();
        assert!((hidden.vpd - 10.0).abs() < 1e-6 && (hidden.offset - 3.0).abs() < 1e-6);
        ui.activate(Item::AutosetAct);
        assert_eq!(ui.m, before, "the menu action follows the same ADC-only rule");
    }

    #[test]
    fn sim_autoset_does_not_fit_regenerate_or_stop_the_playing_record() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.sim_slot = 4;
        ui.m.ch[1].on = true;
        ui.activate(Item::SimPlay);
        ui.wait_sim_generation();
        assert!(ui.sim_play && ui.m.run == RunState::Run);
        let ch: Vec<(bool, usize, f32)> = ui.m.ch.iter().map(|c| (c.on, c.vscale, c.offset)).collect();
        ui.m.trig_level = 9.0;
        ui.m.trig_src = 2;
        ui.m.tscale = tscales().len() - 1;
        let r = ui.refs[4].as_mut().unwrap();
        r.vpd = 10.0;
        r.offset = 3.0;
        let before = ui.m.clone();
        let source = {
            let r = ui.refs[4].as_ref().unwrap();
            (r.v.as_ptr(), r.v.len(), r.dt, r.t0, r.vpd, r.offset)
        };
        let captures = ui.replay.captures;
        ui.key(key::AUTO);
        assert_eq!(ui.m, before);
        let r = ui.refs[4].as_ref().unwrap();
        assert_eq!((r.v.as_ptr(), r.v.len(), r.dt, r.t0, r.vpd, r.offset), source);
        assert_eq!(ui.replay.captures, captures);
        assert!(ui.toast.as_ref().unwrap().0.contains("Autoset needs a live channel; use Fit record"));
        assert!(ui.sim_play && ui.m.run == RunState::Run);
        assert_eq!(ui.m.ch.iter().map(|c| (c.on, c.vscale, c.offset)).collect::<Vec<_>>(), ch);
        assert_eq!((ui.m.trig_src, ui.m.trig_level), (2, 9.0));
        assert!(ui.refs[0].is_none());
        assert!(!ui.auto_running());
    }
}
