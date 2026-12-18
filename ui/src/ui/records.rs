// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The records behind the picture: the last record for the web page and SCPI (CSV, binary, LA lines, the views of a
//! channel or a reference in pages), hardware and software segments, browsing the history, measuring a record in the
//! background (the worker, its statistics folds), the search events and the trigger level shown. A new way to read a
//! record goes here.

use super::*;

/// What a background measurement is sent with and comes back with: `MeasBackground::n` and the statistics epoch of
/// the record measured (`Ui::statistics_epoch`).
pub(super) type MeasTag = (u64, u64);

/// The measurements in the background (`Ui::measure_in_background`, ADR 0062): the worker, while there is one; the
/// record shown is still to be measured (`want`); new results for the statistics, the trend and the counter (`new`);
/// per channel, whether the measurement sent (`env_sent`) and the one shown (`env`) ran on min/max pairs
/// (`framestats::needs_samples` are then not available).
#[derive(Default)]
pub(super) struct MeasBackground {
    pub worker: Option<MeasWorker>,
    pub want: bool,
    pub new: bool,
    pub env_sent: [bool; NCH],
    pub env: [bool; NCH],
    /// the settings stamp (`Frame::stamp`) of the record of the measurement sent and of the one shown (`Measured::ch`),
    /// None without a frame: between raw records the shown pair record's stamp is not that of the value held
    /// (`Ui::measured_capture_current`)
    pub stamp_sent: Option<u64>,
    pub stamp: Option<u64>,
    /// the record a background measurement is wanted of (`want`), when it must not be the newest at the time the
    /// worker is free: between raw reads (deepmeas.rs, compress.rs) the newest can be a held pair record; with the
    /// statistics epoch it came in
    pub pending: Option<(Record, u64)>,
    /// the statistics epoch the record shown was in when it was wanted (`want`): a result for it is counted only in
    /// that epoch, also when it is sent after a clear
    pub want_epoch: u64,
    /// counts what makes a background result still out wrong (a clear, a measurement made here at once), a result
    /// sent before is dropped; a new record does not count (in Run one comes nearly every frame, and every result
    /// would be dropped). The setup files and SCPI count it too
    pub n: u64,
    /// the number (`Frame::seq`) of the record of the measurement sent (`drawn_sent`) and of the one shown (`drawn`)
    /// when the deposit workers drew it with its batch (`Frame::drawn`): they measure it too (`Tally`)
    pub drawn_sent: Option<u64>,
    pub drawn: Option<u64>,
    /// the rows those records counted in, and the workers' statistics waiting for the rows (`step_meas_rows`)
    pub tally: super::acquire::Tally,
}

/// The settings stamp of the frame of `rec` (`Frame::stamp`), None without one.
pub(super) fn frame_stamp(rec: Option<&Record>) -> Option<u64> {
    rec.and_then(|r| r.raw.as_ref()).map(|r| r.frame.stamp)
}

/// The number of `rec` (`Frame::seq`) when the deposit workers drew it with its batch (`Frame::drawn`, ADR 0098: the
/// screen's copy is the tap for the other readers), else None.
pub(super) fn drawn_by_workers(rec: Option<&Record>) -> Option<u64> {
    rec.and_then(|r| r.raw.as_ref()).filter(|r| r.frame.drawn).map(|r| r.frame.seq)
}

/// History playback (ADR 0062): the last acquired records, newest last, and the one viewed. At most `HISTORY` records,
/// or as many as the segments of a software segmented recording when that is more (`step_commit`).
#[derive(Default)]
pub(super) struct History {
    pub recs: std::collections::VecDeque<HistoryEntry>,
    /// position in `recs` while viewing it (None = live)
    pub pos: Option<usize>,
}

/// A record of the history, kept without its frame, and the sample rate and points per channel it was taken at where
/// it is a live record of the MHO's own path (`Ui::own_record_rate_depth`): its points are those of the screen's
/// projection, not the acquisition's (G-ACQ-72).
pub(super) struct HistoryEntry {
    pub rec: Record,
    #[cfg(oos_board = "mho")]
    acq: Option<(f64, usize)>,
}

impl HistoryEntry {
    pub fn new(rec: Record, acq: Option<(f64, usize)>) -> Self {
        #[cfg(not(oos_board = "mho"))]
        let _ = acq;
        Self {
            rec,
            #[cfg(oos_board = "mho")]
            acq,
        }
    }
}

impl History {
    /// The rate and depth the record viewed was taken at; None while live or for a record without them.
    #[cfg(oos_board = "mho")]
    pub fn viewed_acq(&self) -> Option<(f64, usize)> {
        self.recs.get(self.pos?)?.acq
    }
}

/// Segmented recording (ADR 0062): the records since the acquisition started (in software); for hardware segments the
/// recording number told to the thread, its state, the segment shown (browsing) and the trigger times read back.
#[derive(Default)]
pub(super) struct Segments {
    pub n: usize,
    pub run: u64,
    pub view: Option<crate::wave::SegView>,
    pub pos: Option<usize>,
    pub times: Vec<Option<f64>>,
}

impl Ui {
    /// The last record for the web page, as Storage > CSV writes it. A long record is refused rather than cut: making
    /// the text runs in the frame loop, and a file that looks complete but is not would be worse.
    pub fn web_wave_csv(&self) -> Result<String, String> {
        let rec = self.last[0].as_ref().ok_or("No waveform yet")?;
        let n = rec.ch.iter().map(|c| c.len()).max().unwrap_or(0);
        if n > WEB_CSV_MAX {
            return Err(format!("{} points are too many for the browser: use Storage on the scope, or SCPI", n));
        }
        Ok(crate::store::wave_csv(rec, &self.m))
    }

    /// The last record in the binary form of Storage.
    pub fn web_wave_bin(&self) -> Result<Vec<u8>, String> {
        let rec = self.last[0].as_ref().ok_or("No waveform yet")?;
        Ok(crate::store::wave_bin(rec, &self.m))
    }

    /// The LA lines of the last record, one row per change.
    pub fn web_la_csv(&self) -> Result<String, String> {
        let la = self.last[0]
            .as_ref()
            .and_then(|r| r.la.as_ref())
            .filter(|_| self.m.la_on())
            .ok_or("No logic analyser record")?;
        Ok(crate::store::la_csv(la, &self.m.la.lines()))
    }

    /// Logic analyser record of the last acquisition (SCPI).
    pub fn la_record(&self) -> Option<&la::LaRec> {
        self.last[0].as_ref().and_then(|r| r.la.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn measurement_statistics_snapshot_for_test(&self) -> Vec<(u64, [u64; 4])> {
        self.results
            .rows
            .iter()
            .map(|stat| (stat.n, [stat.sum.to_bits(), stat.sumsq.to_bits(), stat.min.to_bits(), stat.max.to_bits()]))
            .collect()
    }

    /// Measurement `k` of channel `c` (NaN when off or not measurable).
    pub fn meas(&self, c: usize, k: Meas) -> f64 {
        self.meas_at(WaveId::Ch(c), k)
    }

    /// Current Eye figures, in page order. Empty before analysis or while a required input is missing.
    /// The page may still display the last result during that gap.
    pub fn eye_readings(&self) -> &[(&'static str, f64)] {
        if self.eye_current_missing().is_some() {
            &[]
        } else {
            &self.azr.page.readings
        }
    }

    /// UI readers beyond what the model shows the board (`Shared::needs_raw`): protocol watch, XY and a spectrum
    /// shown live.
    pub(super) fn needs_raw(&self) -> bool {
        self.azr.watch || self.xy || self.m.spectrum_needs_every_raw()
    }

    /// A STOP that waits for the hardware's final frame: a plain STOP (not the end of Single or segments, not a mask
    /// stop or a history view) of a normal acquisition on the hardware. The records go on until the thread holds: the
    /// record shown is then the newest it read, the one it reads again for the views after the STOP (#24; before, a
    /// batch finished after the STOP was read again, another acquisition than the one shown). For live-compression
    /// pairs or a deep record's pairs with raw deep measurements on, that last frame is read once more raw.
    pub(super) fn stop_wants_final(&self) -> bool {
        let m = &self.m;
        self.src.is_hw()
            && board().slow_mode(m) == crate::board::Slow::Off
            && m.trig_mode != TrigMode::Single
            && m.segments == 0
            && !(m.mask_on && m.mask_stop)
            && self.history.pos.is_none()
            && self.seg.pos.is_none()
            && self.last[0].as_ref().is_some_and(|r| r.raw.is_some())
    }

    /// Measurement `k` of channel `c` as last measured; NaN for a mean-type measurement made on min/max pairs.
    pub(crate) fn ana_get(&self, c: usize, k: Meas) -> f64 {
        if self.meas_bg.env[c] && crate::framestats::needs_samples(k) {
            f64::NAN
        } else {
            self.measured.ch[c].get(k)
        }
    }

    /// Whether channel `c` of record `rec` is measured on min/max pairs (`meas_slice`).
    pub(super) fn meas_on_pairs(&self, rec: &Record, c: usize) -> bool {
        match self.meas_frame(rec, c) {
            Some((f, _, _)) => f.envelope,
            None => rec.pairs || rec.raw.as_ref().is_some_and(|r| r.frame.envelope),
        }
    }

    /// (points, dt, time of the first point relative to the trigger) of the last record of channel c.
    #[cfg(test)]
    pub fn record_info(&self, c: usize) -> Option<(usize, f64, f64)> {
        let r = self.last[0].as_ref()?;
        if r.ch[c].is_empty() {
            return None;
        }
        Some((r.ch[c].len(), r.dt, r.t0))
    }

    /// A record the protocol trigger can judge: not roll or scan (they have no trigger point), and with the decoder's
    /// input in it; otherwise it is shown as it comes rather than held back for ever.
    pub(super) fn bus_can_match(&self, rec: &Record) -> bool {
        if board().slow_mode(&self.m) != crate::board::Slow::Off {
            return false;
        }
        if self.m.dec_on_la() {
            rec.la.is_some()
        } else {
            rec.ch.get(self.m.dec_src).is_some_and(|v| !v.is_empty())
        }
    }

    /// RAW read-out: (points, dt, t0) of the entire retained native acquisition; `None` when the
    /// screen record is all there is.
    pub fn raw_info(&self, c: usize) -> Option<(usize, f64, f64)> {
        let r = self.last[0].as_ref()?.raw.as_ref()?;
        let v = r.frame.ch.get(c)?;
        // a compressed frame holds min/max pairs, not samples: then the screen record is the answer
        (!v.is_empty() && r.frame.native_samples()).then(|| (v.len(), r.frame.dt, r.t0 - r.i0 as f64 * r.frame.dt))
    }

    /// The samples of `raw_info`.
    #[cfg(test)]
    pub fn raw_volts(&self, c: usize) -> Option<Vec<f32>> {
        let r = self.last[0].as_ref()?.raw.as_ref()?;
        let v = r.frame.ch.get(c)?;
        r.frame.native_samples().then(|| v.iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect())
    }

    pub fn record_volts(&self, c: usize) -> Vec<f32> {
        self.last[0]
            .as_ref()
            .map(|r| r.ch[c].iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect())
            .unwrap_or_default()
    }

    /// The samples a `:WAVeform` read uses. `memory` is RAW, or MAXimum while stopped: the deep record when the
    /// acquisition kept one, otherwise the screen record. The screen record after a STOP is the picture drawn: a view
    /// read again as pairs while the raw frame of the STOP stays the record measured (`stop_picture`). NORMal gave the
    /// raw window of the STOP there, 4 of the 40 ms a zoomed-out 50 M record shows (#552).
    fn channel_view(&self, c: usize, memory: bool) -> Option<(&[f32], f64, f64)> {
        if memory {
            if let Some(view) = self.native_view(c) {
                return Some(view);
            }
        }
        let rec =
            if memory { self.stop.raw.as_ref().filter(|_| self.history.pos.is_none()) } else { self.stop_picture() }
                .or(self.last[0].as_ref())?;
        if !memory {
            if let Some(frame) = rec.raw.as_ref().map(|r| &r.frame) {
                if let Some(trigger) = frame.nominal_ti {
                    let v = frame.ch.get(c)?;
                    return (!v.is_empty()).then_some((v, frame.dt, -trigger * frame.dt));
                }
            }
        }
        let v = rec.ch.get(c)?;
        (!v.is_empty()).then_some((v.as_slice(), rec.dt, rec.t0))
    }

    /// The native record of channel `c` (the acquisition's samples, no envelope), its dt and t0. None without one.
    fn native_view(&self, c: usize) -> Option<(&[f32], f64, f64)> {
        let raw = self
            .stop
            .raw
            .as_ref()
            .filter(|_| self.history.pos.is_none())
            .or(self.last[0].as_ref())?
            .raw
            .as_ref()
            .filter(|r| r.frame.native_samples())?;
        let v = raw.frame.ch.get(c)?;
        (!v.is_empty() && raw.frame.dt.is_finite() && raw.frame.dt > 0.0)
            .then(|| (v.as_slice(), raw.frame.dt, raw.t0 - raw.i0 as f64 * raw.frame.dt))
    }

    /// The first `max` samples of channel `c`'s native record and its dt, never the screen record (`:SYSTem:DEBug:CORes?`).
    pub fn channel_raw(&self, c: usize, max: usize) -> Option<(Vec<f32>, f64)> {
        let (v, dt, _) = self.native_view(c)?;
        Some((v[..v.len().min(max)].iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect(), dt))
    }

    /// How many points `channel_page` can walk. Zero when that source has no record.
    pub fn channel_points(&self, c: usize, memory: bool) -> usize {
        self.channel_view(c, memory).map(|(v, _, _)| v.len()).unwrap_or(0)
    }

    /// `(dt, t0)` of that same record. None when it is empty.
    pub fn channel_origin(&self, c: usize, memory: bool) -> Option<(f64, f64)> {
        self.channel_view(c, memory).map(|(_, dt, t0)| (dt, t0))
    }

    /// A native read (RAW, or MAXimum while stopped) of a channel on the MHO own path, by the record shown. Its whole
    /// native record (`retained::whole`) is read from the frame. Any other frame is read from the stopped retained record
    /// behind it, if there still is one, and never falls back to the screen, whatever the depth or the menu says now.
    #[cfg(oos_board = "mho")]
    pub(crate) fn mho_raw(
        &self,
        c: usize,
    ) -> Option<(&crate::board::HwShared, Option<crate::board::mho::retained::Record>)> {
        let crate::wave::Source::Hw { shared, .. } = &self.src else { return None };
        let g = crate::board::lock(shared);
        if !g.mho_raw.own {
            return None;
        }
        let frame = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &r.frame);
        if frame.is_some_and(|f| crate::board::mho::retained::whole(f)) {
            return None;
        }
        let record = g.mho_raw.record.filter(|r| {
            g.mho_raw.owner == crate::board::mho::retained::Owner::Ready
                && g.hold
                && self.m.run == RunState::Stop
                && r.input(c).is_some()
                && frame.is_some_and(|f| f.seq == r.seq)
        });
        Some((shared, record))
    }

    /// Volts per division and offset for the frame shown, even if the owner has since armed over its slot.
    #[cfg(oos_board = "mho")]
    pub(crate) fn mho_raw_scale(&self, c: usize) -> Option<(f64, f64)> {
        self.last[0].as_ref()?.raw.as_ref()?.frame.own_scale[c]
    }

    /// The time of the first sample of `r`, the retained record behind the record shown: where the screen's trigger
    /// was accepted in the frame, that trigger carried from the frame's first sample (the view's window start) to the
    /// record's; else the capture's nominal position.
    #[cfg(oos_board = "mho")]
    pub(crate) fn mho_raw_t0(&self, r: &crate::board::mho::retained::Record) -> f64 {
        let shown = self.last[0].as_ref().filter(|rec| rec.triggered).and_then(|rec| rec.raw.as_ref());
        shown
            .filter(|raw| raw.frame.seq == r.seq)
            .map_or(r.t0(), |raw| raw.t0 - raw.i0 as f64 * raw.frame.dt - f64::from(r.view().memory_start) * r.dt())
    }

    /// One page of a channel, 1-based inclusive, the same numbering as `:WAVeform:STARt` and `:WAVeform:STOP`.
    /// `stop == 0` reads through the last point. The time is the first sample of the page.
    pub fn channel_page(&self, c: usize, memory: bool, start: u64, stop: u64) -> Option<(Vec<f32>, f64, f64)> {
        let (v, dt, t0) = self.channel_view(c, memory)?;
        Some(copy_page(v, dt, t0, start, stop))
    }

    /// Samples of a reference slot, finite volts. Empty when that slot holds nothing.
    #[cfg(test)]
    pub(crate) fn ref_volts(&self, slot: usize) -> Vec<f32> {
        self.ref_page(slot, 1, 0).map(|(v, _, _, _, _)| v).unwrap_or_default()
    }

    /// One page of a reference slot. `None` when the slot is empty. Volts per division and offset travel with it.
    pub fn ref_page(&self, slot: usize, start: u64, stop: u64) -> Option<(Vec<f32>, f64, f64, f64, f64)> {
        let r = self.refs.get(slot)?.as_ref()?;
        if r.v.len() < 2 || !(r.dt > 0.0) {
            return None;
        }
        let (page, dt, t0) = copy_page(&r.v, r.dt, r.t0, start, stop);
        let vpd = if r.vpd > 0.0 { r.vpd as f64 } else { 1.0 };
        Some((page, dt, t0, vpd, r.offset as f64))
    }

    /// (points, dt, t0, volts per division, offset) of a slot that has a record.
    pub(crate) fn ref_info(&self, slot: usize) -> Option<(usize, f64, f64, f64, f64)> {
        let r = self.refs.get(slot)?.as_ref()?;
        if r.v.len() < 2 || !(r.dt > 0.0) {
            return None;
        }
        let vpd = if r.vpd > 0.0 { r.vpd as f64 } else { 1.0 };
        Some((r.v.len(), r.dt, r.t0, vpd, r.offset as f64))
    }

    /// Hardware segments are recorded for the current set-up (else the software history records them).
    pub(super) fn seg_hw_on(&self) -> bool {
        self.src.is_hw() && self.m.seg_hw && self.m.segments > 0 && board().seg_max(&self.m).is_some()
    }

    /// Most segments for the current set-up: the hardware limit with hardware segments, else the history limit.
    fn seg_limit(&self) -> usize {
        match board().seg_max(&self.m) {
            Some(x) if self.m.seg_hw && self.src.is_hw() => x.min(SEG_HW_MAX),
            _ => SEG_MAX,
        }
    }

    /// Segments one recording takes.
    pub(super) fn seg_count(&self) -> usize {
        self.m.segments.min(self.seg_limit())
    }

    /// The segment counts of the menu: the steps within the limit, and the limit itself.
    pub(super) fn seg_options(&self) -> Vec<usize> {
        let lim = self.seg_limit();
        let mut v: Vec<usize> = SEGMENTS.iter().copied().filter(|&n| n <= lim).collect();
        if v.last() != Some(&lim) {
            v.push(lim);
        }
        v
    }

    /// Hardware segments: tells the thread about RUN/STOP, takes the times when the read-back is done, stops when every
    /// segment is on the screen, shows a segment asked for.
    pub(super) fn seg_poll(&mut self, running: bool) {
        let Some(v) = self.src.seg_sync(self.seg.run, running) else { return };
        let was = self.seg.view.map(|x| x.phase);
        self.seg.view = Some(v);
        if v.phase == crate::board::SegPhase::Done && was != Some(crate::board::SegPhase::Done) {
            self.seg.times = self.src.seg_times();
            if running && !v.queued {
                self.m.run = RunState::Stop;
                self.toast(&format!("{} segments recorded", v.recorded));
            }
        } else if running && v.phase == crate::board::SegPhase::Done && !v.queued {
            self.m.run = RunState::Stop;
            self.toast(&format!("{} segments recorded", v.recorded));
        }
        if let Some((k, rec)) = self.src.seg_shown(&self.m) {
            self.seg.pos = Some(k as usize);
            self.last[0] = Some(rec);
            self.cleared = false;
            self.measure_last();
        }
    }

    /// "Segment k/N", the trigger time since the first trigger and the step from the previous segment.
    pub(super) fn seg_label(&self, i: usize) -> String {
        let n = self.seg.view.map_or(0, |v| v.recorded);
        let t = |k: usize| self.seg.times.get(k).copied().flatten();
        let mut s = format!("Segment {}/{}", i + 1, n);
        if let Some(x) = t(i) {
            s += &format!(" \u{b7} {}", si(x, "s"));
            if let Some(p) = i.checked_sub(1).and_then(t) {
                s += &format!(" \u{b7} \u{394}t {}", si(x - p, "s"));
            }
        }
        s
    }

    /// Hardware segments: the trigger times since the first trigger, comma separated, in seconds (9.9E37: no stamp).
    pub fn seg_times_text(&self) -> String {
        self.seg
            .times
            .iter()
            .map(|t| t.map_or("9.9E37".to_string(), |x| format!("{:e}", x)))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Hardware segments: shows segment `i` (played from the FPGA memory), stopping the acquisition.
    pub(super) fn seg_show(&mut self, i: usize) {
        self.m.run = RunState::Stop;
        self.seg.pos = Some(i);
        self.src.seg_request(i as u32);
        self.toast(&self.seg_label(i));
    }

    /// Shows record `history.pos + d` of the history (d = 0: the newest), stopping the acquisition.
    pub(super) fn history_step(&mut self, d: i32) {
        // hardware segments: any of them, played on demand
        if let Some(v) =
            self.seg.view.filter(|v| self.seg_hw_on() && v.phase == crate::board::SegPhase::Done && v.recorded > 0)
        {
            let n = v.recorded as i32;
            let cur = self.seg.pos.unwrap_or(n as usize - 1) as i32;
            let i = if d == 0 { n - 1 } else { (cur + d).clamp(0, n - 1) };
            return self.seg_show(i as usize);
        }
        let n = self.history.recs.len();
        if n == 0 {
            return self.toast("History empty");
        }
        self.m.run = RunState::Stop;
        let cur = self.history.pos.unwrap_or(n - 1) as i32;
        let i = if d == 0 { n as i32 - 1 } else { (cur + d).clamp(0, n as i32 - 1) } as usize;
        self.history.pos = Some(i);
        self.last[0] = Some(self.history.recs[i].rec.clone());
        self.measure_last();
        self.toast(&format!("History {}/{}", i + 1, n));
    }

    /// Recomputes the measurements of the record shown, and of every loaded ref, at once (a result from the
    /// background for an older record is dropped).
    pub(crate) fn measure_last(&mut self) {
        self.measure_channel_sources();
        self.measure_refs();
    }

    /// The measurements of `rec` now, on this thread.
    pub(super) fn measure_rec(&mut self, rec: &Record) {
        let work: Vec<super::MeasWork> = (0..NCH)
            .filter(|&c| self.m.ch[c].on)
            .map(|c| {
                let (v, dt) = self.meas_slice(rec, c);
                (c, v, dt, 0.4 * self.m.ch[c].volts_per_div() as f64, self.meas_on_pairs(rec, c))
            })
            .collect();
        let done = measure_channels(&work);
        self.meas_bg.env_sent = std::array::from_fn(|c| self.meas_on_pairs(rec, c));
        self.meas_bg.stamp_sent = frame_stamp(Some(rec));
        self.meas_set(done);
        self.meas_bg.n += 1;
        self.meas_bg.want = false;
    }

    /// Statistics of measurements made on every frame by the deposit workers (framestats.rs) into the Measure page's
    /// statistics, once these exist (the first measured record starts them).
    pub(super) fn mstat_fold(&mut self, folds: &crate::framestats::Folds) {
        if self.results.rows.len() < self.m.meas.len() {
            return;
        }
        for (key, f) in folds.iter().filter(|x| x.1.n > 0) {
            if let Some(i) = self.m.meas.iter().position(|e| *e == (key.0, WaveId::Ch(key.1))) {
                let st = &mut self.results.rows[i];
                if st.n == 0 {
                    (st.min, st.max) = (f.min, f.max);
                }
                st.n += f.n;
                st.sum += f.sum;
                st.sumsq += f.sumsq;
                st.min = st.min.min(f.min);
                st.max = st.max.max(f.max);
            }
        }
    }

    /// Each loaded ref, at the slot's own sample interval. Coupling and the bandwidth limit are not applied.
    pub(super) fn measure_refs(&mut self) {
        self.measure_reference_sources();
    }

    /// A record with no samples, for an analyser whose sources are all stored refs.
    pub(super) fn blank_record() -> Record {
        Record {
            t0: 0.0,
            dt: 1.0,
            ch: Default::default(),
            triggered: false,
            partial: false,
            raw: None,
            la: None,
            pairs: false,
            peak: false,
            point_sampled: false,
            input: Default::default(),
        }
    }

    fn meas_set(&mut self, done: Vec<(usize, Stats, oos_dsp::measure::Analysis)>) {
        (self.meas_bg.env, self.meas_bg.stamp) = (self.meas_bg.env_sent, self.meas_bg.stamp_sent);
        for c in 0..NCH {
            (self.measured.stats[c], self.measured.ch[c]) = (Stats::default(), Default::default());
        }
        for (c, st, an) in done {
            (self.measured.stats[c], self.measured.ch[c]) = (st, std::sync::Arc::new(an));
        }
    }

    /// Whether the raw record shown is kept for the background worker (`meas_bg.pending`): held pairs can replace it
    /// as the newest before the worker is free. A raw deep read always; the live compression's raw read (at most one
    /// per `RAW_PERIOD`) only while the compression runs (`live_pairs`: pairs came) and the worker is busy, so no
    /// record is copied in a view whose frames are all raw.
    pub(super) fn retain_raw_for_measurement(&self, frame: Option<&crate::board::Frame>, live_pairs: bool) -> bool {
        let raw_deep = frame.is_some_and(crate::deepmeas::deep_raw_frame) && crate::deepmeas::want(&self.m).is_some();
        raw_deep
            || (self.m.run == RunState::Run
                && live_pairs
                && frame.is_some_and(crate::compress::live_raw)
                && self.meas_bg.worker.as_ref().is_some_and(|w| w.busy))
    }

    #[cfg(test)]
    pub(crate) fn meas_worker_busy_for_test(&mut self, busy: bool) {
        self.meas_bg.worker.as_mut().expect("worker").busy = busy;
    }

    #[cfg(test)]
    pub(crate) fn measurement_row_values_for_test(&self) -> Vec<f64> {
        self.meas_rows().iter().map(|row| row.v).collect()
    }

    #[cfg(test)]
    pub(crate) fn meas_pending_for_test(&self) -> Option<u64> {
        self.meas_bg.pending.as_ref().and_then(|p| p.0.raw.as_ref()).map(|r| r.frame.seq)
    }

    /// From now on the measurements of new records are made in the background (the frame loop on the unit).
    pub fn measure_in_background(&mut self) {
        self.meas_bg.worker = MeasWorker::start();
    }

    /// The background's side, every frame: takes a finished result, and gives it the record shown when it wants one.
    pub(super) fn meas_poll(&mut self) {
        let Some(w) = self.meas_bg.worker.as_mut() else { return };
        if let Ok(((n, stats), done)) = w.rx.try_recv() {
            w.busy = false;
            if n == self.meas_bg.n {
                // of the record shown when it was sent: in Run a few frames old, the newest result there is
                self.meas_set(done);
                // counted only in the statistics epoch it was sent in: one from before a clear is shown, not counted
                if stats == self.statistics_epoch() {
                    (self.meas_bg.new, self.meas_bg.drawn) = (true, self.meas_bg.drawn_sent);
                }
            }
        }
        let w = self.meas_bg.worker.as_mut().expect("worker");
        if w.busy || !self.meas_bg.want {
            return;
        }
        self.meas_bg.want = false;
        let pending = self.meas_bg.pending.take();
        let stats = pending.as_ref().map_or(self.meas_bg.want_epoch, |p| p.1);
        let Some(rec) = pending.as_ref().map(|p| &p.0).or(self.last[0].as_ref()) else { return };
        // a held pair record is never measured: the measurement stays that of the last raw one
        let frame = rec.raw.as_ref().map(|r| &*r.frame);
        if crate::deepmeas::hold(&self.m, frame) || crate::compress::hold(&self.m, frame) {
            return;
        }
        let env: [bool; NCH] = std::array::from_fn(|c| self.meas_on_pairs(rec, c));
        let job: Vec<(usize, MeasSrc, f64, f64, bool)> = (0..NCH)
            .filter(|&c| self.m.ch[c].on)
            .map(|c| {
                let min = 0.4 * self.m.ch[c].volts_per_div() as f64;
                match self.meas_frame(rec, c) {
                    Some((f, i0, i1)) => {
                        let dt = f.dt;
                        (c, MeasSrc::Frame(f, c, i0, i1), dt, min, env[c])
                    }
                    None => (c, MeasSrc::Own(rec.ch[c].clone()), rec.dt, min, env[c]),
                }
            })
            .collect();
        let w = self.meas_bg.worker.as_mut().expect("worker");
        let drawn = drawn_by_workers(Some(rec));
        if w.tx.send(((self.meas_bg.n, stats), job)).is_ok() {
            w.busy = true;
            (self.meas_bg.env_sent, self.meas_bg.drawn_sent) = (env, drawn);
            self.meas_bg.stamp_sent = frame_stamp(Some(rec));
        } else {
            // the thread is gone: measure here again
            self.meas_bg.worker = None;
            self.measure_last();
            (self.meas_bg.new, self.meas_bg.drawn) = (true, drawn_by_workers(self.last[0].as_ref()));
        }
    }

    /// The window of the hardware frame `meas_slice` measures channel `c` on, if it does.
    pub(super) fn meas_frame(
        &self,
        rec: &Record,
        c: usize,
    ) -> Option<(std::sync::Arc<crate::board::Frame>, usize, usize)> {
        let r =
            rec.raw.as_ref().filter(|r| rec.input != crate::wave::SampleKind::HiRes && !r.frame.screen_processed())?;
        (r.i1 <= r.frame.ch[c].len() && r.i1 - r.i0 > rec.ch[c].len()).then(|| (r.frame.clone(), r.i0, r.i1))
    }

    /// Samples to measure channel `c` on: every captured sample of the screen window when the hardware frame has more
    /// than the screen record (conditioned like the record), else the screen record.
    pub(super) fn meas_slice<'a>(&self, rec: &'a Record, c: usize) -> (&'a [f32], f64) {
        // high res: the screen record is the mean of those samples, the measurements follow it
        if let Some(r) = rec.raw.as_ref().filter(|_| rec.input != crate::wave::SampleKind::HiRes) {
            if self.meas_frame(rec, c).is_some() {
                return (&r.frame.ch[c][r.i0..r.i1], r.frame.dt);
            }
        }
        (&rec.ch[c], rec.dt)
    }

    /// `meas_slice` as an own copy.
    pub(super) fn meas_wave(&self, rec: &Record, c: usize) -> (Vec<f32>, f64) {
        let (v, dt) = self.meas_slice(rec, c);
        (v.to_vec(), dt)
    }

    /// Search: times (s, relative to the trigger) of all events of the trigger condition in the record shown.
    pub(super) fn search_events(&self) -> std::sync::Arc<Vec<f64>> {
        if self.m.trig_type == TrigType::Bus
            && (Self::decoder_uses_refs(&self.m) || self.m.deskew_ch.iter().any(|&shift| shift != 0.0))
        {
            return self.decoder_trigger_hits(&self.m).unwrap_or_default();
        }
        if let Some(slot) = self.m.trig_ref {
            return self.reference_trigger_hits(slot).unwrap_or_else(|| std::sync::Arc::new(Vec::new()));
        }
        let Some(rec) = &self.last[0] else { return std::sync::Arc::new(Vec::new()) };
        if !self.m.trig_channels().iter().enumerate().all(|(c, &u)| !u || !rec.ch[c].is_empty()) {
            return std::sync::Arc::new(Vec::new());
        }
        // a protocol trigger decodes the record: points in turn are read by the means of neighbours, as the decoder
        // reads them (`Record::alternates`)
        let means: [Option<Vec<f32>>; NCH] = std::array::from_fn(|c| {
            (self.m.trig_type == TrigType::Bus && rec.alternates()).then(|| crate::trig::pair_means(&rec.ch[c]))
        });
        let refs: [&[f32]; NCH] = std::array::from_fn(|c| means[c].as_deref().unwrap_or(&rec.ch[c]));
        let hyst: [f32; NCH] = std::array::from_fn(|c| 0.1 * self.m.ch[c].volts_per_div());
        let inp = oos_dsp::trigger::Input { ch: refs, dt: rec.dt, hyst };
        let t0 = self.source_time_origin(self.m.trigger_wave(), rec.t0);
        let mut times: Vec<_> = crate::trig::find_all(&self.m, &inp).into_iter().map(|i| t0 + i * rec.dt).collect();
        times.sort_by(f64::total_cmp);
        std::sync::Arc::new(times)
    }

    /// Half the sample rate while it is below the ADC's and the samples are taken one in so many (Normal, Average, High
    /// res): the hardware keeps every n-th sample and filters nothing before, so a signal above it shows at a wrong,
    /// lower frequency. None at the full rate and in Peak, whose min/max see every sample. A warning about the settings
    /// for the acquisitions to come (the Acquire menu), from the request's preview, not a readout of a record held: on
    /// the MHO's own path the owner's rate and mode for the request as held, against the layout's ADC rate.
    pub fn alias_above(&self) -> Option<f64> {
        #[cfg(oos_board = "mho")]
        if let Some(p) = self.own_preview() {
            return p.alias_above;
        }
        let (sr, _) = self.m.srate_depth();
        (self.m.acq != AcqMode::Peak && sr < self.m.max_srate() * 0.999).then_some(sr / 2.0)
    }

    /// The level line is on: shortly after the trigger level changed (`LEVEL_LINE_S`).
    pub(super) fn level_line_on(&self) -> bool {
        self.seen.level_changed > 0.0 && self.now - self.seen.level_changed < LEVEL_LINE_S
    }

    /// Level shown at the trigger marker: the pattern level of the source for pattern/duration, else the level.
    pub(super) fn trig_level_shown(&self) -> f32 {
        if matches!(self.m.trig_type, TrigType::Pattern | TrigType::Duration) {
            self.m.pat_levels[self.m.trig_src]
        } else {
            self.m.trig_level
        }
    }
}

/// A 1-based inclusive page. `stop == 0` means the last sample. A start past the end is an empty page.
fn copy_page(v: &[f32], dt: f64, t0: f64, start: u64, stop: u64) -> (Vec<f32>, f64, f64) {
    let n = v.len() as u64;
    if n == 0 || start > n {
        return (Vec::new(), dt, t0);
    }
    let a = start.max(1);
    let b = if stop == 0 { n } else { stop.clamp(a, n) };
    let lo = (a - 1) as usize;
    let hi = b as usize;
    let page = v[lo..hi].iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect();
    (page, dt, t0 + lo as f64 * dt)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a background result for a record from before a settings change came after the change had
    // cleared the statistics and was counted in them, so fresh statistics started with a value of the old setup.
    #[test]
    fn a_result_from_before_a_statistics_clear_is_not_counted() {
        let mut ui = Ui::new(Source::Demo { t: 0.0 });
        ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
        ui.m.meas = vec![(Meas::Vpp, WaveId::Ch(0))];
        ui.m.meas2.clear();
        let (tx, jobs) = std::sync::mpsc::channel::<MeasJob>();
        let (done, rx) = std::sync::mpsc::channel();
        ui.meas_bg.worker = Some(MeasWorker { tx, rx, busy: false });
        let finish = |(tag, work): MeasJob| {
            let inputs: Vec<MeasWork> =
                work.iter().map(|(c, v, dt, min, p)| (*c, v.samples(), *dt, *min, *p)).collect();
            done.send((tag, measure_channels(&inputs))).unwrap();
        };
        let counted = |ui: &Ui| ui.results.rows.first().map_or(0, |r| r.n);
        // a record of the old setup is out at the worker when the setup changes
        ui.m.run = RunState::Run;
        ui.step(0.02);
        let old = jobs.try_recv().expect("a job for the record of the old setup");
        ui.m.run = RunState::Stop;
        ui.mark_changed();
        finish(old);
        ui.step(0.02);
        assert!(jobs.try_recv().is_err());
        assert_eq!(counted(&ui), 0, "a result from before the clear was counted");
        assert!(ui.meas(0, Meas::Vpp).is_finite(), "the result is still shown");
        // the next record is of the new setup: its result counts
        ui.m.run = RunState::Run;
        ui.step(0.02);
        ui.m.run = RunState::Stop;
        finish(jobs.try_recv().expect("a job for the record of the new setup"));
        ui.step(0.02);
        assert_eq!(counted(&ui), 1);
    }

    // Break it catches: with the worker busy, a record of the old setup was only marked as wanted; the mark outlived
    // the settings change, and that record was sent after it with the new statistics epoch and counted.
    #[test]
    fn a_record_wanted_before_a_statistics_clear_is_not_counted() {
        let mut ui = Ui::new(Source::Demo { t: 0.0 });
        ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
        ui.m.meas = vec![(Meas::Vpp, WaveId::Ch(0))];
        ui.m.meas2.clear();
        let (tx, jobs) = std::sync::mpsc::channel::<MeasJob>();
        let (done, rx) = std::sync::mpsc::channel();
        ui.meas_bg.worker = Some(MeasWorker { tx, rx, busy: false });
        let finish = |(tag, work): MeasJob| {
            let inputs: Vec<MeasWork> =
                work.iter().map(|(c, v, dt, min, p)| (*c, v.samples(), *dt, *min, *p)).collect();
            done.send((tag, measure_channels(&inputs))).unwrap();
        };
        let counted = |ui: &Ui| ui.results.rows.first().map_or(0, |r| r.n);
        // the first record of the old setup is out at the worker, the second one waits for it (`want`)
        ui.m.run = RunState::Run;
        ui.step(0.02);
        let first = jobs.try_recv().expect("a job for the first record of the old setup");
        ui.step(0.02);
        assert!(ui.meas_bg.want, "the second record waits for the worker");
        ui.m.run = RunState::Stop;
        ui.mark_changed();
        finish(first);
        ui.step(0.02);
        finish(jobs.try_recv().expect("a job for the second record of the old setup"));
        ui.step(0.02);
        assert_eq!(counted(&ui), 0, "a record wanted before the clear was counted");
    }
}
