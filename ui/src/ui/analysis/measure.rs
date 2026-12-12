// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The measurements of channels and references behind the measurement row: the measurement gate (screen or full
//! record), the cache of a reference's or a long channel's analysis keyed by its settings (`RefMeasureKey`), and the
//! one background worker that analyses large records. A new input to an analysis goes into `RefMeasureKey`.

use super::*;

pub(super) const BACKGROUND_MEASUREMENT_POINTS: usize = 262_144;

/// The sources the measurements are added for (ADR 0062).
pub(in crate::ui) struct Sources {
    /// the source a measurement is added for
    pub a: WaveId,
    /// source B of delay and phase
    pub b: WaveId,
}

/// The measurements of the last record and of the references (ADR 0062).
#[derive(Default)]
pub(in crate::ui) struct Measured {
    /// per channel (oos-dsp), of the last record
    pub ch: [Arc<oos_dsp::measure::Analysis>; NCH],
    /// of each ref slot, from the stored samples (no front-end bandwidth)
    pub refs: [Arc<oos_dsp::measure::Analysis>; NREF],
    /// false when a hidden, unrequested reference skipped the capture-time scan
    pub refs_valid: [bool; NREF],
    /// the levels of each channel's last record (oos-dsp), made with `ch`
    pub stats: [Stats; NCH],
}

/// A reference may keep the same allocation between accepted SIM captures.
/// Include its revision as well as the physical gate and analysis settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) struct RefMeasureKey {
    samples: usize,
    pub(super) len: usize,
    pub(super) lo: usize,
    pub(super) hi: usize,
    pub(super) dt: u64,
    t0: u64,
    pub(super) vpd: u32,
    pub(super) low: u64,
    pub(super) high: u64,
    epoch: u64,
    acquisition: u64,
    revision: u64,
    pub(super) full: bool,
    pub(super) basic: bool,
    pub(super) idle: u64,
    pub(super) outside: u8,
    pub(super) periods: u32,
    pub(super) data: bool,
    conditioning: (u8, bool, usize),
    capture: u64,
    /// the settings stamp the samples were captured under (`Frame::stamp`), 0 without a frame: a record of settings
    /// left since is measured under the new ones, and its value never stands in for theirs (`same_settings`)
    stamp: u64,
    /// the samples are min/max pairs (`Ui::measurement_on_pairs`): part of the key, so a cached analysis is not taken
    /// across a change of it (high res switched while stopped)
    pub(super) pairs: bool,
}

impl RefMeasureKey {
    /// The same measurement of another record: everything is equal but the record the samples are of, and the place of
    /// the record in time (`in_step`).
    fn same_settings(self, other: Self) -> bool {
        let (samples, revision, capture) = (self.samples, self.revision, self.capture);
        let (t0, len, lo, hi) = (self.t0, self.len, self.lo, self.hi);
        self.in_step(other) && Self { samples, revision, capture, t0, len, lo, hi, ..other } == self
    }

    /// The same span of time and sampling: equal sample spacing, and a start and a length within 1 % of the record.
    /// The trigger of a running acquisition falls at another place from record to record (its interpolated sample,
    /// `ti` in `wave::record`), and with it the start and, on the screen gate, the first and last sample; a change of
    /// the time base or a move of the delay by more than that is a change of settings.
    fn in_step(self, other: Self) -> bool {
        let (dt, t0) = (f64::from_bits(self.dt), f64::from_bits(self.t0));
        let slack = self.len.max(other.len) / 100;
        self.dt == other.dt
            && self.len.abs_diff(other.len) <= slack.max(2)
            && (t0 - f64::from_bits(other.t0)).abs() <= (slack.max(2) as f64) * dt
    }
}

pub(super) struct RefMeasureCache {
    pub(super) key: RefMeasureKey,
    pub(super) analysis: Arc<oos_dsp::measure::Analysis>,
    readings: Vec<f64>,
}

pub(super) struct RefMeasureJob {
    pub(super) source: WaveId,
    pub(super) key: RefMeasureKey,
    pub(super) samples: MeasureSamples,
    pub(super) dt: f64,
    pub(super) min_amp: f64,
    pub(super) low: f64,
    pub(super) high: f64,
    /// the samples are min/max pairs (`Ui::measurement_on_pairs`)
    pub(super) pairs: bool,
    pub(super) own: bool,
    pub(super) analysis: Option<Arc<oos_dsp::measure::Analysis>>,
}

impl RefMeasureJob {
    pub(super) fn analyze(&self) -> oos_dsp::measure::Analysis {
        analyze_samples(self.samples.slice(), self.dt, self.min_amp, self.low, self.high, self.pairs)
    }
}

/// The analysis of a channel's or a ref's samples; min/max pairs measured in time on the mean of neighbours (#118).
pub(in crate::ui) fn analyze_samples(
    v: &[f32],
    dt: f64,
    min: f64,
    low: f64,
    high: f64,
    pairs: bool,
) -> oos_dsp::measure::Analysis {
    if pairs {
        oos_dsp::measure::analyze_pairs(v, dt, min, low, high)
    } else {
        oos_dsp::measure::analyze_refs(v, dt, min, low, high)
    }
}

pub(super) enum MeasureSamples {
    Owned(Vec<f32>),
    Native { frame: Arc<crate::board::Frame>, channel: usize, lo: usize, hi: usize },
}

impl MeasureSamples {
    fn slice(&self) -> &[f32] {
        match self {
            Self::Owned(v) => v,
            Self::Native { frame, channel, lo, hi } => &frame.ch[*channel][*lo..*hi],
        }
    }
}

fn basic_analysis(basic: crate::board::BasicStats) -> oos_dsp::measure::Analysis {
    let [vmin, vmax, _, avg, rms, std] = basic.values;
    oos_dsp::measure::Analysis {
        valid: basic.valid,
        vmin,
        vmax,
        avg,
        rms,
        std,
        rise_time: f64::NAN,
        fall_time: f64::NAN,
        t_vmax: f64::NAN,
        t_vmin: f64::NAN,
        ..Default::default()
    }
}

pub(super) fn scalar_readings(analysis: &oos_dsp::measure::Analysis, key: RefMeasureKey) -> Vec<f64> {
    use oos_dsp::measure::{burst_width, duration_n, time_outside, Outside};
    let outside = match key.outside {
        0 => Outside::Above,
        1 => Outside::Below,
        _ => Outside::Both,
    };
    ALL_MEAS
        .iter()
        .map(|&kind| match kind {
            Meas::Burst => burst_width(analysis, f64::from_bits(key.idle)),
            Meas::Outside => time_outside(analysis, outside),
            Meas::NPeriods => duration_n(analysis, key.periods.max(1) as usize, key.data),
            _ => analysis.get(kind),
        })
        .collect()
}

pub(super) struct RefMeasureResult {
    pub(super) source: WaveId,
    pub(super) key: RefMeasureKey,
    pub(super) analysis: Arc<oos_dsp::measure::Analysis>,
    pub(super) readings: Vec<f64>,
    own: bool,
}

/// One worker, one in-flight input copy. Waiting sources keep metadata only.
pub(super) struct RefMeasureWorker {
    thread: Worker<RefMeasureJob, RefMeasureResult>,
    pub(super) submitted: usize,
    own_turn: bool,
}

impl RefMeasureWorker {
    pub(super) fn open() -> Self {
        let thread = Worker::spawn("reference-measurements", measure_reference)
            .expect("start bounded reference measurement worker");
        Self { thread, submitted: 0, own_turn: true }
    }

    #[cfg(test)]
    pub(super) fn paused() -> (Self, std::sync::mpsc::Sender<()>) {
        let (release, gate) = std::sync::mpsc::channel();
        let thread = Worker::spawn("measurement-test", move |job| {
            gate.recv_timeout(std::time::Duration::from_secs(60)).expect("measurement test never released its job");
            measure_reference(job)
        })
        .expect("start controlled measurement worker");
        (Self { thread, submitted: 0, own_turn: true }, release)
    }

    #[cfg(test)]
    pub(super) fn wait_ready(&mut self) {
        self.thread.wait_ready().expect("measurement completion event");
    }

    pub(super) fn busy(&self) -> bool {
        self.thread.busy()
    }

    pub(super) fn submit(&mut self, job: RefMeasureJob) {
        if self.thread.submit(job).is_ok() {
            self.submitted += 1;
        }
    }
}

fn measure_reference(job: RefMeasureJob) -> RefMeasureResult {
    let analysis = match &job.analysis {
        Some(a) => Arc::clone(a),
        None if job.key.basic => Arc::new(basic_analysis(crate::board::BasicStats::of(job.samples.slice()))),
        None => Arc::new(job.analyze()),
    };
    let readings = scalar_readings(&analysis, job.key);
    RefMeasureResult { source: job.source, key: job.key, analysis, readings, own: job.own }
}

impl Ui {
    pub(crate) fn set_measurement_full_record(&mut self, full: bool) {
        self.m.meas_full_record = full;
        if !full {
            for pending in &self.azr.ref_measure_pending {
                pending.set(None);
            }
        }
        self.clear_measurement_statistics();
        self.measure_last();
        self.mark_changed();
    }

    pub(in crate::ui) fn measurement_gate_label(&self) -> &'static str {
        if self.m.meas_full_record {
            "Full record"
        } else {
            "Screen"
        }
    }

    pub(in crate::ui) fn measurement_bounds(&self, len: usize, t0: f64, dt: f64) -> (usize, usize) {
        if self.m.meas_full_record {
            return (0, len);
        }
        let (scale, delay) = self.view();
        let half = scale as f64 * HDIV as f64 * 0.5;
        let index = |time: f64| {
            let fractional = (time - t0) / dt;
            let integer = fractional.round();
            // The view is f32: e.g. 200 ps/div expands an exact 100-sample
            // window by ~0.00000067 samples. Snap only this numerical fringe,
            // bounded to one hundred-thousandth of a sample, before ceil.
            let fractional = if (fractional - integer).abs() <= 1e-5 { integer } else { fractional };
            (fractional.ceil().max(0.0) as usize).min(len)
        };
        // Half-open physical time: left <= sample_time < right. Both ends use
        // ceil, so neither an earlier left sample nor the right border leaks in.
        let lo = index(delay as f64 - half);
        let hi = index(delay as f64 + half).max(lo);
        (lo, hi)
    }

    pub(in crate::ui) fn measurement_record<'a>(&'a self, rec: &'a Record) -> &'a Record {
        self.stop.raw.as_ref().filter(|_| self.m.meas_full_record && self.history.pos.is_none()).unwrap_or(rec)
    }

    /// Whether `measurement_channel_samples` gives min/max pairs: the screen record of peak detect, or one resampled from
    /// a frame of pairs (roll, scan, the live compression). High res averages them.
    pub(in crate::ui) fn measurement_on_pairs(&self, rec: &Record, c: usize) -> bool {
        let rec = self.measurement_record(rec);
        if rec.input == crate::wave::SampleKind::HiRes {
            return false;
        }
        match rec.raw.as_ref() {
            Some(raw) if raw.frame.native_samples() && raw.frame.ch.get(c).is_some_and(|v| v.len() >= 2) => false,
            raw => rec.pairs || raw.is_some_and(|r| r.frame.envelope),
        }
    }

    /// The measurement gate is independent of replay routing, so live CH and R
    /// overlays use the same physical screen times at their own sample intervals.
    pub(in crate::ui) fn measurement_channel_samples<'a>(
        &'a self,
        rec: &'a Record,
        c: usize,
    ) -> Option<(&'a [f32], f64, f64)> {
        let rec = self.measurement_record(rec);
        if rec.input == crate::wave::SampleKind::Processed {
            return None;
        }
        let screen = rec.ch.get(c)?;
        let (samples, t0, dt) = if let Some(raw) = rec.raw.as_ref().filter(|raw| {
            rec.input != crate::wave::SampleKind::HiRes
                && raw.frame.native_samples()
                && raw.frame.ch.get(c).is_some_and(|v| v.len() >= 2)
        }) {
            (raw.frame.ch.get(c)?.as_slice(), raw.t0 - raw.i0 as f64 * raw.frame.dt, raw.frame.dt)
        } else {
            (screen.as_slice(), rec.t0, rec.dt)
        };
        let t0 = self.source_time_origin(WaveId::Ch(c), t0);
        if samples.len() < 2 || !dt.is_finite() || dt <= 0.0 {
            return None;
        }
        let (lo, hi) = self.measurement_bounds(samples.len(), t0, dt);
        (hi >= lo + 2).then_some((&samples[lo..hi], t0 + lo as f64 * dt, dt))
    }

    pub(super) fn reference_measurement_key(&self, slot: usize) -> Option<(RefMeasureKey, f64)> {
        let r = self.refs.get(slot)?.as_ref()?;
        if r.v.len() < 2 || !r.dt.is_finite() || r.dt <= 0.0 {
            return None;
        }
        let t0 = self.source_time_origin(WaveId::Ref(slot), r.t0);
        let (lo, hi) = self.measurement_bounds(r.v.len(), t0, r.dt);
        if hi < lo + 2 {
            return None;
        }
        let key = RefMeasureKey {
            samples: r.v.as_ptr() as usize,
            len: r.v.len(),
            lo,
            hi,
            dt: r.dt.to_bits(),
            t0: t0.to_bits(),
            vpd: r.vpd.to_bits(),
            low: self.m.meas_lpct.to_bits(),
            high: self.m.meas_hpct.to_bits(),
            epoch: self.workflow_epoch,
            acquisition: self.m.hw_stamp,
            revision: if self.session_is_sim && self.m.sim_slot == slot { self.replay.sim_revision } else { 0 },
            full: self.m.meas_full_record,
            basic: false,
            idle: self.m.meas_idle.to_bits(),
            outside: self.m.meas_out as u8,
            periods: self.m.meas_n,
            data: self.m.meas_data,
            conditioning: (0, false, 0),
            capture: 0,
            stamp: 0,
            pairs: false,
        };
        Some((key, t0 + lo as f64 * r.dt))
    }

    pub(in crate::ui) fn reference_measurement(&self, slot: usize) -> Option<(Arc<oos_dsp::measure::Analysis>, f64)> {
        let (key, t0) = self.reference_measurement_key(slot)?;
        if let Some(cached) = self.azr.ref_measure[slot].borrow().as_ref().filter(|cached| cached.key == key) {
            return Some((Arc::clone(&cached.analysis), t0));
        }
        let r = self.refs[slot].as_ref()?;
        if key.hi - key.lo > BACKGROUND_MEASUREMENT_POINTS {
            self.azr.ref_measure_pending[slot].set(Some(key));
            let mut worker = self.azr.ref_measure_worker.borrow_mut();
            let worker = worker.get_or_insert_with(RefMeasureWorker::open);
            if !worker.busy() {
                let job = RefMeasureJob {
                    source: WaveId::Ref(slot),
                    key,
                    samples: MeasureSamples::Owned(r.v[key.lo..key.hi].to_vec()),
                    dt: r.dt,
                    min_amp: 0.4 * r.vpd as f64,
                    low: self.m.meas_lpct,
                    high: self.m.meas_hpct,
                    pairs: false,
                    own: false,
                    analysis: None,
                };
                worker.submit(job);
            }
            return None;
        }
        let mut cache = self.azr.ref_measure[slot].borrow_mut();
        if cache.as_ref().is_none_or(|cached| cached.key != key) {
            let analysis = oos_dsp::measure::analyze_refs(
                &r.v[key.lo..key.hi],
                r.dt,
                0.4 * r.vpd as f64,
                self.m.meas_lpct,
                self.m.meas_hpct,
            );
            let readings = scalar_readings(&analysis, key);
            *cache = Some(RefMeasureCache { key, analysis: Arc::new(analysis), readings });
        }
        Some((Arc::clone(&cache.as_ref()?.analysis), t0))
    }

    pub(in crate::ui) fn channel_basic_kind(kind: Meas) -> bool {
        matches!(kind, Meas::Vmin | Meas::Vmax | Meas::Vpp | Meas::Vavg | Meas::Vrms | Meas::StdDev | Meas::VrmsAc)
    }

    fn channel_needs_full_analysis(&self, channel: usize) -> bool {
        let id = WaveId::Ch(channel);
        self.m.meas.iter().any(|&(kind, source)| source == id && !Self::channel_basic_kind(kind))
            || self.m.meas2.iter().any(|&(_, a, b)| a == id || b == id)
            || (self.m.cnt_on && self.m.cnt_src == channel)
            || (self.m.view == AView::Spectrum && self.m.spec_src == id)
            || (self.m.pane == tables::PANE_SPECTRUM && self.m.spec_src == id)
    }

    pub(super) fn channel_measurement_key(&self, channel: usize, basic: bool) -> Option<(RefMeasureKey, f64)> {
        if channel >= n_ch() || !self.m.ch[channel].on {
            return None;
        }
        let record = self.measurement_record(self.last[0].as_ref()?);
        let (samples, t0, dt) = self.measurement_channel_samples(record, channel)?;
        Some((
            RefMeasureKey {
                samples: samples.as_ptr() as usize,
                len: samples.len(),
                lo: 0,
                hi: samples.len(),
                dt: dt.to_bits(),
                t0: t0.to_bits(),
                vpd: self.m.ch[channel].volts_per_div().to_bits(),
                low: self.m.meas_lpct.to_bits(),
                high: self.m.meas_hpct.to_bits(),
                epoch: self.workflow_epoch,
                acquisition: self.m.hw_stamp,
                revision: record.raw.as_ref().map_or(self.counts.wfm_total, |raw| raw.frame.seq),
                full: self.m.meas_full_record,
                basic,
                idle: self.m.meas_idle.to_bits(),
                outside: self.m.meas_out as u8,
                periods: self.m.meas_n,
                data: self.m.meas_data,
                conditioning: (self.m.ch[channel].coupling as u8, self.m.ch[channel].invert, self.m.ch[channel].bw),
                capture: self.counts.wfm_total,
                stamp: record.raw.as_ref().map_or(0, |raw| raw.frame.stamp),
                pairs: self.measurement_on_pairs(record, channel),
            },
            t0,
        ))
    }

    fn native_channel_basic(&self, channel: usize) -> Option<crate::board::BasicStats> {
        if channel >= n_ch() || !self.m.ch[channel].on {
            return None;
        }
        let record = self.measurement_record(self.last[0].as_ref()?);
        let raw = record.raw.as_ref()?;
        let full = raw.frame.ch.get(channel)?;
        let (samples, _, _) = self.measurement_channel_samples(record, channel)?;
        let basic = raw.frame.basic[channel];
        (basic.valid && samples.len() == full.len() && samples.as_ptr() == full.as_ptr()).then_some(basic)
    }

    pub(in crate::ui) fn channel_basic_reading(&self, channel: usize, kind: Meas) -> Option<f64> {
        if !Self::channel_basic_kind(kind) {
            return None;
        }
        let kind = if kind == Meas::VrmsAc { Meas::StdDev } else { kind };
        if let Some(basic) = self.native_channel_basic(channel) {
            return basic.reading(kind);
        }
        self.channel_measurement(channel, false).map(|(analysis, _)| analysis.get(kind))
    }

    /// Shared with reference jobs: one worker and one retained native frame.
    /// Native CH gates submit an Arc plus indices; processed records copy only the selected gate.
    pub(in crate::ui) fn channel_measurement(
        &self,
        channel: usize,
        full_analysis: bool,
    ) -> Option<(Arc<oos_dsp::measure::Analysis>, f64)> {
        let (mut key, t0) = self.channel_measurement_key(channel, !full_analysis)?;
        let large = key.len > BACKGROUND_MEASUREMENT_POINTS;
        if !large || self.channel_needs_full_analysis(channel) {
            key.basic = false;
        }
        if key.basic && self.keeps_full_analysis(channel, key) {
            key.basic = false;
        }
        if let Some(cache) = self.azr.ch_measure[channel].borrow().as_ref() {
            let mut comparable = key;
            comparable.basic = cache.key.basic;
            if cache.key == key || (key.basic && !cache.key.basic && comparable == cache.key) {
                return Some((Arc::clone(&cache.analysis), t0));
            }
        }
        if key.basic {
            if let Some(basic) = self.native_channel_basic(channel) {
                let analysis = Arc::new(basic_analysis(basic));
                let readings = scalar_readings(&analysis, key);
                *self.azr.ch_measure[channel].borrow_mut() =
                    Some(RefMeasureCache { key, analysis: Arc::clone(&analysis), readings });
                return Some((analysis, t0));
            }
        }
        let record = self.measurement_record(self.last[0].as_ref()?);
        let (samples, _, dt) = self.measurement_channel_samples(record, channel)?;
        if large {
            self.azr.ch_measure_pending[channel].set(Some(key));
            let mut worker = self.azr.ref_measure_worker.borrow_mut();
            let worker = worker.get_or_insert_with(RefMeasureWorker::open);
            if !worker.busy() && self.channel_has_turn(channel) {
                let input = if let Some(raw) = record.raw.as_ref().filter(|raw| {
                    record.input != crate::wave::SampleKind::HiRes
                        && raw.frame.native_samples()
                        && raw.frame.ch[channel].len() >= 2
                }) {
                    let values = &raw.frame.ch[channel];
                    let offset = (samples.as_ptr() as usize).checked_sub(values.as_ptr() as usize)?;
                    let lo = offset / std::mem::size_of::<f32>();
                    if lo.checked_add(samples.len())? > values.len() {
                        return None;
                    }
                    MeasureSamples::Native { frame: Arc::clone(&raw.frame), channel, lo, hi: lo + samples.len() }
                } else {
                    MeasureSamples::Owned(samples.to_vec())
                };
                let job = RefMeasureJob {
                    source: WaveId::Ch(channel),
                    key,
                    samples: input,
                    dt,
                    min_amp: 0.4 * self.m.ch[channel].volts_per_div() as f64,
                    low: self.m.meas_lpct,
                    high: self.m.meas_hpct,
                    pairs: key.pairs,
                    own: false,
                    analysis: None,
                };
                worker.submit(job);
                self.azr.ch_measure_turn.set((channel + 1) % NCH);
            }
            return None;
        }
        let analysis = Arc::new(analyze_samples(
            samples,
            dt,
            0.4 * self.m.ch[channel].volts_per_div() as f64,
            self.m.meas_lpct,
            self.m.meas_hpct,
            key.pairs,
        ));
        let readings = scalar_readings(&analysis, key);
        *self.azr.ch_measure[channel].borrow_mut() =
            Some(RefMeasureCache { key, analysis: Arc::clone(&analysis), readings });
        Some((analysis, t0))
    }

    /// Whether the large record of `channel` is measured in full although its reader asks for the frame's statistics
    /// alone (`key`). A scalar reader must not downgrade an outstanding explicit edge query; nor, while the acquisition
    /// runs, one asked for or finished for a record before with the same settings: a full analysis asked for once (a
    /// query over SCPI of a measurement no row holds) goes on with each record, also one nothing reads yet
    /// (`poll_reference_measurements`), so that the last finished one stands in (`computing_like_last`) and is one
    /// worker run old. Measured for the frame's statistics alone, the next record replaced it, and `:MEASure:ITEM?
    /// FREQuency` read 9.9E37 for as long as the scope ran (an MHO900 at 1 M points, 2026-12-07).
    fn keeps_full_analysis(&self, channel: usize, key: RefMeasureKey) -> bool {
        let full = RefMeasureKey { basic: false, ..key };
        let running = key.len > BACKGROUND_MEASUREMENT_POINTS && self.running_acquisition();
        let carries =
            |earlier: RefMeasureKey| !earlier.basic && (earlier == full || (running && earlier.same_settings(full)));
        self.azr.ch_measure_pending[channel].get().is_some_and(carries)
            || (running && self.azr.ch_measure[channel].borrow().as_ref().is_some_and(|cache| carries(cache.key)))
    }

    /// Whether the worker takes the large record of `channel` now: no other channel waits with its current record
    /// before it, counted from the one after the channel the worker took last. In RUN each channel's record is
    /// replaced while the worker measures another; taken in channel order, the first channel was given the worker every
    /// time and the second never (#672: CH2 stayed 9.9E37 while CH1 had values).
    fn channel_has_turn(&self, channel: usize) -> bool {
        let first = self.azr.ch_measure_turn.get();
        (0..NCH).map(|k| (first + k) % NCH).take_while(|&c| c != channel).all(|c| {
            !self.azr.ch_measure_pending[c].get().is_some_and(|key| {
                self.channel_measurement_key(c, key.basic).is_some_and(|(current, _)| current == key)
            })
        })
    }

    pub(in crate::ui) fn measure_channel_sources(&mut self) {
        let stamp = super::super::records::frame_stamp(self.last[0].as_ref().map(|r| self.measurement_record(r)));
        // a value kept while the record's own is computing may be of a capture before: the stamp of the values then
        // stays that of the last writer (`MeasBackground::stamp`), so a held pair record waits for a new raw one
        let mut kept = false;
        for channel in 0..NCH {
            let full = self.channel_needs_full_analysis(channel);
            let mut analysis = self.channel_measurement(channel, full).map(|(analysis, _)| analysis);
            // a large record measured in the background: the values of the last one stay until the worker answers (a
            // deep record measured raw once a second showed "not available" for that time, unit 2026-11-15)
            if analysis.is_none() && self.m.ch[channel].on && self.computing_like_last(channel) {
                // the last finished one: an answer that came a record late is in the cache, not yet in `measured`
                analysis = self.azr.ch_measure[channel]
                    .borrow()
                    .as_ref()
                    .filter(|cache| !cache.key.basic && cache.analysis.valid)
                    .map(|cache| Arc::clone(&cache.analysis));
                if analysis.is_none() && self.measured.ch[channel].valid {
                    kept = true;
                    continue;
                }
            }
            let basic = self.native_channel_basic(channel);
            let stats = analysis.as_ref().map(|a| Stats {
                valid: a.valid,
                vmin: a.vmin as f32,
                vmax: a.vmax as f32,
                top: a.top as f32,
                base: a.base as f32,
                period: a.get(Meas::Period),
                pwidth: self.cached_measurement_reading(WaveId::Ch(channel), Meas::PWidth, a).unwrap_or(f64::NAN),
                rise: a.rise_time,
                fall: a.fall_time,
            });
            self.measured.stats[channel] = stats
                .or_else(|| {
                    basic.map(|b| Stats {
                        valid: b.valid,
                        vmin: b.values[0] as f32,
                        vmax: b.values[1] as f32,
                        ..Stats::default()
                    })
                })
                .unwrap_or_default();
            self.measured.ch[channel] = analysis.unwrap_or_default();
            if !self.m.ch[channel].on {
                *self.azr.ch_measure[channel].borrow_mut() = None;
                self.azr.ch_measure_pending[channel].set(None);
            }
        }
        if !kept {
            self.meas_bg.stamp = stamp;
        }
    }

    pub(in crate::ui) fn cached_measurement_reading(
        &self,
        id: WaveId,
        kind: Meas,
        analysis: &Arc<oos_dsp::measure::Analysis>,
    ) -> Option<f64> {
        let cache = match id {
            WaveId::Ch(c) => self.azr.ch_measure.get(c)?,
            WaveId::Ref(i) => self.azr.ref_measure.get(i)?,
        }
        .borrow();
        let cache = cache.as_ref()?;
        if !Arc::ptr_eq(&cache.analysis, analysis) || (cache.key.basic && !Self::channel_basic_kind(kind)) {
            return None;
        }
        let index = ALL_MEAS.iter().position(|&entry| entry == kind)?;
        cache.readings.get(index).copied()
    }

    pub(in crate::ui) fn measurement_identity(&self, id: WaveId) -> Option<(RefMeasureKey, usize)> {
        let (cache, current) = match id {
            WaveId::Ch(c) => (self.azr.ch_measure.get(c)?, self.channel_measurement_key(c, false)),
            WaveId::Ref(i) => (self.azr.ref_measure.get(i)?, self.reference_measurement_key(i)),
        };
        let cache = cache.borrow();
        let cache = cache.as_ref()?;
        (current.is_some_and(|(key, _)| key == cache.key) && !cache.key.basic)
            .then_some((cache.key, Arc::as_ptr(&cache.analysis) as usize))
    }

    /// A large record of channel `channel` is measured in the background, and the last finished measurement had the
    /// same settings (`RefMeasureKey::same_settings`: every one of the key, the record's place in time within 1 % of
    /// it): its value may stand in until the new one is there. After a change of settings it may not: the old value would read as the new one (unit 2026-11-15, the
    /// frequency of the time base before in roll mode).
    pub(in crate::ui) fn computing_like_last(&self, channel: usize) -> bool {
        if channel >= NCH || !self.measurement_computing(WaveId::Ch(channel)) {
            return false;
        }
        // for the raw window of a deep record (deepmeas.rs), read once in a while, and for a running acquisition whose
        // records come faster than the worker answers: its answer for the record before is taken
        // (`poll_reference_measurements`), so the value is one worker run old. Without that every answer was for a
        // record already replaced, and a 1 Mpts record at 20 us/div showed "Computing" for as long as it ran (unit
        // 2026-11-20). Not in roll and scan: there the last finished value could be from before a change of the
        // signal and stood for seconds (time_axis_at_every_channel_count on the unit, 2026-11-15)
        let frame = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &*r.frame);
        if !self.running_acquisition() && !frame.is_some_and(crate::deepmeas::deep_raw_frame) {
            return false;
        }
        let Some(pending) = self.azr.ch_measure_pending[channel].get() else { return false };
        let cache = self.azr.ch_measure[channel].borrow();
        cache.as_ref().is_some_and(|c| c.key.same_settings(pending))
    }

    /// Reading `kind` of the analysis whose settings `computing_like_last` checked: the channel's last finished one.
    /// Not `measured.ch`, which the frame loop's background measurement (`meas_set`) replaces with its own of each
    /// record, over its own window and at 10 and 90 %: a query at other reference levels or over another gate read
    /// that one's value while the settings were checked on this one.
    pub(in crate::ui) fn last_finished_reading(&self, channel: usize, kind: Meas) -> f64 {
        let cache = self.azr.ch_measure[channel].borrow();
        let Some(cache) = cache.as_ref() else { return f64::NAN };
        if (cache.key.basic && !Self::channel_basic_kind(kind))
            || (cache.key.pairs && crate::framestats::needs_samples(kind))
        {
            return f64::NAN;
        }
        let index = ALL_MEAS.iter().position(|&entry| entry == kind);
        index.and_then(|i| cache.readings.get(i).copied()).unwrap_or_else(|| self.meas_of(&cache.analysis, kind))
    }

    /// The record the channels are measured on is a capture of the settings asked of the hardware now (ADR 0109): not
    /// while the hardware runs and that record is of settings left since (the stamp of its frame's samples is not
    /// `hw_stamp`, `Frame::capture_stamp`: a view read again in STOP has the stamp of the view, #1038), or of
    /// settings the next step only publishes (`Source::hw_request_moved`, a SINGLE not yet armed). A pair record held
    /// between raw ones (live compression, deep memory) shows the value of the last raw record: that record's stamp
    /// (`MeasBackground::stamp`) must be `hw_stamp`. Off the hardware, in STOP (the record shown is the one measured),
    /// in a record session, on a history record and for a record without a frame always.
    pub(in crate::ui) fn measured_capture_current(&self) -> bool {
        if !self.src.is_hw() || self.m.run != RunState::Run || self.record_mode() || self.history.pos.is_some() {
            return true;
        }
        let Some(record) = self.last[0].as_ref() else { return true };
        let Some(raw) = self.measurement_record(record).raw.as_ref() else { return true };
        if raw.frame.capture_stamp() != self.m.hw_stamp || (self.m.trig_mode == TrigMode::Single && !self.single_armed)
        {
            return false;
        }
        // a pair record between raw ones keeps the value of the last raw record (`meas_unclipped`, `step_measure`):
        // that record, not the pair record shown, must be of these settings
        let shown = record.raw.as_ref().map(|r| &*r.frame);
        if (crate::deepmeas::hold(&self.m, shown) || crate::compress::hold(&self.m, shown))
            && self.meas_bg.stamp != Some(self.m.hw_stamp)
        {
            return false;
        }
        let candidate = self.mixed_bus_mode().then(|| self.mixed_bus_hardware_model());
        !self.src.hw_request_moved(candidate.as_ref().unwrap_or(&self.m))
    }

    /// The scope runs and each record of the hardware replaces the one before; not in roll and scan.
    fn running_acquisition(&self) -> bool {
        let frame = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &*r.frame);
        self.m.run == RunState::Run && frame.is_some_and(|f| !f.roll && !f.scan)
    }

    pub(in crate::ui) fn measurement_computing(&self, id: WaveId) -> bool {
        if let WaveId::Ch(channel) = id {
            return channel < NCH
                && self.azr.ch_measure_pending[channel].get().is_some_and(|key| {
                    self.channel_measurement_key(channel, key.basic).is_some_and(|(current, _)| current == key)
                });
        }
        let WaveId::Ref(slot) = id else { unreachable!() };
        let Some((key, _)) = self.reference_measurement_key(slot) else {
            return false;
        };
        key.hi - key.lo > BACKGROUND_MEASUREMENT_POINTS
            && self.azr.ref_measure[slot].borrow().as_ref().is_none_or(|cached| cached.key != key)
    }

    pub(crate) fn measurement_busy(&self) -> bool {
        self.catalog_measurement_busy()
            || self.own_measurement_busy()
            || self.azr.ch_measure_pending.iter().enumerate().any(|(channel, pending)| {
                pending.get().is_some_and(|key| {
                    self.channel_measurement_key(channel, key.basic).is_some_and(|(current, _)| current == key)
                })
            })
            || self.pair_measurement_busy()
            || self.azr.ref_measure_pending.iter().enumerate().any(|(slot, pending)| {
                pending
                    .get()
                    .is_some_and(|key| self.reference_measurement_key(slot).is_some_and(|(current, _)| current == key))
            })
    }

    pub(in crate::ui) fn poll_reference_measurements(&mut self) {
        let mut completed = Vec::new();
        if let Some(worker) = self.azr.ref_measure_worker.borrow_mut().as_mut() {
            while let Ok(result) = worker.thread.poll() {
                worker.own_turn = !result.own;
                completed.push(result);
            }
        }
        let mut changed = false;
        for result in completed {
            if result.own {
                changed |= self.commit_own_measurement(result);
                continue;
            }
            let (pending, cache, current) = match result.source {
                WaveId::Ref(slot) => (
                    &self.azr.ref_measure_pending[slot],
                    &self.azr.ref_measure[slot],
                    self.reference_measurement_key(slot),
                ),
                WaveId::Ch(channel) => (
                    &self.azr.ch_measure_pending[channel],
                    &self.azr.ch_measure[channel],
                    self.channel_measurement_key(channel, result.key.basic),
                ),
            };
            let current = current.map(|(current, _)| current);
            let was_pending = pending.get() == Some(result.key);
            if was_pending {
                pending.set(None);
            }
            // a running acquisition replaced the record while the worker measured it: the answer is one record late.
            // It is kept as the last finished one (`computing_like_last`) unless the settings changed meanwhile
            let late = matches!(result.source, WaveId::Ch(_))
                && self.m.run == RunState::Run
                && current.is_some_and(|current| current != result.key && current.same_settings(result.key))
                && cache.borrow().as_ref().is_none_or(|cached| Some(cached.key) != current);
            if (was_pending && current == Some(result.key)) || late {
                *cache.borrow_mut() =
                    Some(RefMeasureCache { key: result.key, analysis: result.analysis, readings: result.readings });
                changed = true;
            }
        }
        let own_turn = self.azr.ref_measure_worker.borrow().as_ref().is_some_and(|worker| worker.own_turn);
        if own_turn {
            self.schedule_own_measurement();
        }
        // a reference waiting for the worker goes first: it is measured once, where a running channel kept in full
        // (`keeps_full_analysis`) would take the worker again at every answer
        for slot in 0..NREF {
            if let Some(key) = self.azr.ref_measure_pending[slot].get() {
                if self.reference_measurement_key(slot).is_some_and(|(current, _)| current == key) {
                    let _ = self.reference_measurement(slot);
                } else {
                    self.azr.ref_measure_pending[slot].set(None);
                }
            }
        }
        // what each channel waits for, on its current record, before any of them is given the worker
        // (`channel_has_turn` counts a channel as waiting with its current record only): a query of a record before
        // and a full analysis finished for one go on with the current record of a running acquisition
        for channel in 0..NCH {
            let pending = &self.azr.ch_measure_pending[channel];
            let waits = pending.get();
            let wanted = self.channel_measurement_key(channel, true).and_then(|(current, _)| {
                let full = RefMeasureKey { basic: false, ..current };
                if waits == Some(current) || waits == Some(full) {
                    waits
                } else {
                    let done = self.azr.ch_measure[channel].borrow().as_ref().is_some_and(|cache| cache.key == full);
                    (!done && self.keeps_full_analysis(channel, current)).then_some(full)
                }
            });
            pending.set(wanted);
        }
        for channel in 0..NCH {
            if let Some(key) = self.azr.ch_measure_pending[channel].get() {
                let _ = self.channel_measurement(channel, !key.basic);
            }
        }
        self.schedule_own_measurement();
        // an answer changes numbers, not where a trace lies: the phosphor maps stay as they are. Marked for clearing
        // (`dirty_map`), the live picture was emptied by the next step and stayed empty until the next record
        if changed {
            self.measure_channel_sources();
            self.measure_refs();
            self.finish_deferred_capture_statistics();
        }
        self.poll_pair_measurements();
    }

    pub(in crate::ui) fn measure_reference_sources(&mut self) {
        let meter = if self.m.dvm_on || self.m.cnt_on { self.offline_meter() } else { None };
        for i in 0..NREF {
            let id = WaveId::Ref(i);
            let requested = self.refs[i].as_ref().is_some_and(|r| r.on)
                || self.m.meas.iter().any(|entry| entry.1 == id)
                || self.m.meas2.iter().any(|entry| entry.1 == id || entry.2 == id)
                || meter == Some(i);
            let analysis = requested.then(|| self.reference_measurement(i)).flatten();
            self.measured.refs_valid[i] = analysis.is_some();
            self.measured.refs[i] = analysis.map_or_else(Default::default, |(a, _)| a);
            if self.refs[i].is_none() {
                *self.azr.ref_measure[i].borrow_mut() = None;
            }
        }
    }

    pub(in crate::ui) fn refresh_stopped_measurements(&mut self) {
        let (scale, delay) = self.view();
        let key = (scale.to_bits(), delay.to_bits(), self.m.meas_full_record);
        if self.azr.measure_view == Some(key) {
            return;
        }
        self.azr.measure_view = Some(key);
        self.measure_last();
    }
}

#[cfg(test)]
impl Ui {
    /// Tests outside the screen: the newest record is a capture of CH1 alone, a square of `amplitude` volts peak with a
    /// period of 40 samples at 1 ns, taken under the settings stamp `stamp`; its measurements are asked for.
    pub(crate) fn meas_load_capture(&mut self, count: usize, amplitude: f32, stamp: u64) {
        self.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
        let values: Vec<f32> = (0..count).map(|k| if k % 40 < 20 { -amplitude } else { amplitude }).collect();
        let basic = crate::board::BasicStats::of(&values);
        let frame = Arc::new(crate::board::Frame {
            seq: self.counts.wfm_total + 1,
            dt: 1e-9,
            pre: count / 2,
            ch: [values, Vec::new(), Vec::new(), Vec::new()],
            basic: [basic, Default::default(), Default::default(), Default::default()],
            stamp,
            ..Default::default()
        });
        let span = count as f64 * 1e-9;
        self.last[0] = Some(crate::wave::to_record(&frame, &self.m, 3600, span, -span / 2.0));
        self.counts.wfm_total += 1;
        self.measure_last();
    }

    /// Tests outside the screen: the step publishes the request of the model to the hardware (`Source::hw_hold`), and
    /// moves the stamp when it changed.
    pub(crate) fn meas_publish_request(&mut self) {
        let mut m = self.m.clone();
        self.src.hw_hold(&mut m, false, 0, false, false, |_| {});
        self.m.hw_stamp = m.hw_stamp;
    }

    /// Tests outside the screen: the frame loop's polls of the background measurement (`measure_in_background`) until
    /// no record waits for it and no job is out.
    pub(crate) fn meas_settle_background(&mut self) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self.meas_bg.want || self.meas_bg.worker.as_ref().is_some_and(|w| w.busy) {
            assert!(std::time::Instant::now() < end, "the background measurement never answered");
            self.meas_poll();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Tests outside the screen: the sequence number of the frame shown and whether it is min/max pairs.
    pub(crate) fn meas_shown_frame(&self) -> Option<(u64, bool)> {
        self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| (r.frame.seq, r.frame.envelope))
    }

    /// Tests outside the screen: the frame loop's poll of the measurement worker once its job ended.
    pub(crate) fn meas_settle(&mut self) {
        if let Some(worker) = self.azr.ref_measure_worker.borrow_mut().as_mut().filter(|w| w.busy()) {
            worker.wait_ready();
        }
        self.poll_reference_measurements();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{Frame, HwShared};

    #[test]
    fn new_run_rejects_delayed_channel_measurement_with_identical_settings() {
        let shared = HwShared::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.run = RunState::Run;
        ui.m.trig_mode = TrigMode::Auto;
        ui.m.meas_full_record = true;
        for (c, channel) in ui.m.ch.iter_mut().enumerate() {
            channel.on = c == 0;
        }
        let source = WaveId::Ch(0);
        ui.m.meas = vec![(Meas::Freq, source)];
        let points = 300_000;
        let (worker, release) = RefMeasureWorker::paused();
        *ui.azr.ref_measure_worker.borrow_mut() = Some(worker);
        let deliver = |ui: &mut Ui, seq, period| {
            let samples = (0..points).map(|i| if i % period < period / 2 { -1.0 } else { 1.0 }).collect();
            let mut board = shared.lock().unwrap();
            let stamp = board.stamp;
            board.queue.push_back(Frame {
                seq,
                stamp,
                dt: 1e-9,
                pre: points / 2,
                fixed_ti: Some((points / 2) as f64),
                ch: [samples, Vec::new(), Vec::new(), Vec::new()],
                ..Default::default()
            });
            drop(board);
            ui.step(0.0);
            assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, seq);
            assert!(ui.measurement_computing(source));
        };
        let finish = |ui: &mut Ui| {
            release.send(()).unwrap();
            ui.azr.ref_measure_worker.borrow_mut().as_mut().unwrap().wait_ready();
            ui.poll_reference_measurements();
        };

        ui.step(0.0);
        deliver(&mut ui, 1, 40);
        let (want, previous_stamp) = {
            let board = shared.lock().unwrap();
            (board.want.clone(), board.stamp)
        };
        ui.key(key::RUNSTOP);
        ui.step(0.0);
        assert!(shared.lock().unwrap().hold);
        ui.key(key::RUNSTOP);
        ui.step(0.0);
        let current_stamp = {
            let board = shared.lock().unwrap();
            assert!(!board.hold);
            assert_eq!(board.want, want);
            board.stamp
        };
        deliver(&mut ui, 2, 80);
        let current = ui.azr.ch_measure_pending[0].get().unwrap();
        assert!(ui.meas_at(source, Meas::Freq).is_nan());

        // First release the previous RUN's 25 MHz result while the new record is waiting for its own analysis.
        finish(&mut ui);
        assert_eq!(ui.azr.ch_measure_pending[0].get(), Some(current), "old result cleared the current request");
        let reading_while_pending = ui.meas_at(source, Meas::Freq);
        finish(&mut ui);
        assert!(ui.azr.ch_measure_pending[0].get().is_none());
        let reading = ui.meas_at(source, Meas::Freq);
        assert!((reading - 12.5e6).abs() < 1.0, "current result was not published: {reading}");
        assert!(
            reading_while_pending.is_nan(),
            "previous RUN supplied {reading_while_pending} Hz (stamp {previous_stamp} before RUN, {current_stamp} after)"
        );
    }
}
