// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Measurement rows (single channel and channel pairs), the DVM and the counter, tracking cursors, saved masks and channel
//! labels. All of them work on the records the screen shows.

use super::*;

#[cfg(test)]
#[path = "frozen41_helpers_tests.rs"]
mod frozen41_helpers_tests;
#[cfg(oos_board = "mho")]
mod mho_counter;
mod refs;
pub(super) use refs::RefPage;
#[cfg(test)]
#[path = "scpi_helpers_tests.rs"]
mod scpi_helpers_tests;
use oos_dsp::measure::{burst_width, duration_n, time_outside, Analysis};
/// The state of the counter (ADR 0062).
#[derive(Default)]
pub(super) struct Counter {
    /// edges so far, counted in the records
    pub total: u64,
    /// frequency statistics
    pub stat: MStat,
    /// the hardware counter: latest reading
    pub hw: Option<crate::board::CounterRead>,
    /// a number raised by Clear counter
    pub clear: u64,
}

/// The state of the DVM (ADR 0062).
#[derive(Default)]
pub(super) struct Dvm {
    /// the FPGA's DVM block (`dvm.hw = on`): latest reading
    pub hw: Option<crate::board::DvmRead>,
    /// `:SYSTem:DEBug:DVM:LANE`: a lane forced for the DVM block (one channel only)
    pub lane: Option<u32>,
}

/// Statistics of the on-screen histogram, in the source channel's units.
pub(crate) struct HistStat {
    pub sum: u64,
    pub peaks: u64,
    pub max: f64,
    pub min: f64,
    pub mean: f64,
    pub median: f64,
    pub mode: f64,
    pub bin: f64,
    pub sigma: f64,
}

/// A bounded selection can hold the complete catalog for every analog channel and reference slot.
pub(super) const MEAS_MAX: usize = MEAS_SELECTION_MAX;
/// Measurements on one row of the strip when it runs across the screen.
pub(super) const STRIP_PER_ROW: usize = 6;

// the table of the two-source variants belongs to the measurements (measures/pairs.rs)
pub use crate::measures::pairs::{PairKind, PAIRS};

/// One measurement as the screen shows it.
pub(super) struct MeasRow {
    pub name: String,
    /// colour and strip row: the source, or source A of a pair
    pub src: WaveId,
    pub v: f64,
    pub unit: &'static str,
    pub computing: bool,
}

impl MeasRow {
    pub fn text(&self) -> String {
        self.fmt(self.v)
    }

    /// A value of this measurement (the row's own, or its mean).
    pub fn fmt(&self, v: f64) -> String {
        self.fmt_digits(v, 3)
    }

    /// The same with four digits, for values that differ in the last ones (statistics, trends).
    pub fn fmt4(&self, v: f64) -> String {
        self.fmt_digits(v, 4)
    }

    fn fmt_digits(&self, v: f64, digits: usize) -> String {
        if self.computing {
            "Computing".into()
        } else if !v.is_finite() {
            "----".into()
        } else if self.unit == "\u{b0}" {
            format!("{:.1}\u{b0}", v)
        } else {
            meas_digits(v, self.unit, digits)
        }
    }
}

/// Units that are not SI and take no prefix: "1.50 krpm" or "12.0 nppm" is not how they are written.
const NO_PREFIX: [&str; 3] = ["ppm", "rpm", "rpm/s"];

/// A measurement value as the screen writes it. A count (no unit, a whole number below 1e6) is an integer: "12". A
/// ratio (no unit) and a unit of `NO_PREFIX` are a plain decimal with `digits` significant digits, in exponent form
/// outside 1e-4..1e7: "0.498", "1500 rpm". Every other unit takes its SI prefix (`si_digits`).
pub(super) fn meas_digits(v: f64, unit: &str, digits: usize) -> String {
    if !unit.is_empty() && !NO_PREFIX.contains(&unit) {
        return si_digits(v, unit, digits);
    }
    let text = if !v.is_finite() {
        "----".to_string()
    } else if unit.is_empty() && v == v.round() && v.abs() < 1e6 {
        format!("{v:.0}")
    } else if v != 0.0 && !(1e-4..1e7).contains(&v.abs()) {
        format!("{:.*e}", digits.saturating_sub(1), v)
    } else {
        // the exponent after rounding to `digits`, so 9.996 is "10.0", not "10.00"
        let e = format!("{:.*e}", digits.saturating_sub(1), v);
        let exp = e.rsplit('e').next().and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        format!("{:.*}", (digits as i64 - 1 - exp).max(0) as usize, v)
    };
    if unit.is_empty() {
        text
    } else {
        format!("{text} {unit}")
    }
}

impl Ui {
    pub(super) fn measurement_count(&self) -> usize {
        self.m.meas.len() + self.m.meas2.len() + self.m.cat.len()
    }

    pub(crate) fn catalog_export_values(&self) -> Vec<(u16, [WaveId; 4], f64)> {
        self.m
            .cat
            .iter()
            .filter_map(|&(id, a, b, c, d)| self.cat_row(id, a, b, c, d).map(|row| (id, [a, b, c, d], row.v)))
            .collect()
    }

    pub(super) fn selected_measurement_label(&self, index: usize) -> String {
        if let Some(&(kind, source)) = self.m.meas.get(index) {
            return format!("{} {}", self.wave_name(source), meascatalog::meas_long_name(kind));
        }
        let index = index.saturating_sub(self.m.meas.len());
        if let Some(&(kind, a, b)) = self.m.meas2.get(index) {
            return format!("{}-{} {}", self.wave_name(a), self.wave_name(b), meascatalog::pair_long_name(kind));
        }
        let Some(&(id, a, b, c, d)) = self.m.cat.get(index.saturating_sub(self.m.meas2.len())) else {
            return String::new();
        };
        self.catalog_source_label(id, [a, b, c, d])
    }

    pub(super) fn remove_measurement(&mut self, index: usize) {
        if index < self.m.meas.len() {
            let entry = self.m.meas.remove(index);
            self.meas_own.rows.remove(&entry);
        } else if index < self.m.meas.len() + self.m.meas2.len() {
            self.m.meas2.remove(index - self.m.meas.len());
        } else if index < self.measurement_count() {
            self.m.cat.remove(index - self.m.meas.len() - self.m.meas2.len());
        } else {
            return;
        }
        self.meas_own.dialog = None;
        self.clear_measurement_statistics();
        self.relayout();
    }

    pub(super) fn accept_catalog_stat(&mut self, entry: (u16, WaveId, WaveId, WaveId, WaveId), value: f64) {
        if self.record_mode() || !value.is_finite() {
            return;
        }
        let Some(index) = self.m.cat.iter().position(|row| *row == entry) else { return };
        let index = self.m.meas.len() + self.m.meas2.len() + index;
        self.results.rows.resize(self.measurement_count(), MStat::default());
        self.results.rows[index].add(value);
    }

    /// While a large record of channel `c` is measured in the background with the settings of the last one: the value
    /// of that one, so a deep record measured raw once a second does not show "not available" for the time the worker
    /// takes (unit 2026-11-15). NaN when nothing is computing or the settings changed (`computing_like_last`).
    fn meas_while_computing(&self, c: usize, k: Meas) -> f64 {
        if !self.m.ch[c].on || !self.computing_like_last(c) || matches!(k, Meas::TVmax | Meas::TVmin) {
            return f64::NAN;
        }
        self.last_finished_reading(c, k)
    }

    /// Measurement `k` of a channel or a reference. A channel that is off, or a ref with no samples, is NaN, and so is
    /// a measurement the clipping of the channel's record spoils (`Clip::spoils`, as the stock answers 9.9E37).
    pub fn meas_at(&self, id: WaveId, k: Meas) -> f64 {
        let value = self.meas_unclipped(id, k);
        match id {
            WaveId::Ch(c) if value.is_finite() && self.channel_clip(c).spoils(k) => f64::NAN,
            _ => value,
        }
    }

    /// How the measured part of channel `c`'s record reached the ends of the range its samples can read
    /// (`Frame::range`): from its Max and Min, within half a read-out code. None of it without a range (demo, replay).
    pub fn channel_clip(&self, c: usize) -> oos_dsp::measure::Clip {
        let range =
            self.last[0].as_ref().and_then(|r| r.raw.as_ref()).and_then(|r| r.frame.range.get(c).copied().flatten());
        let Some((lo, hi)) = range else { return Default::default() };
        let (Some(vmin), Some(vmax)) =
            (self.meas_unclipped_basic(c, Meas::Vmin), self.meas_unclipped_basic(c, Meas::Vmax))
        else {
            return Default::default();
        };
        let tol = (hi - lo) as f64 / f64::from(u16::MAX) / 2.0;
        oos_dsp::measure::Clip::of(vmin, vmax, (lo as f64, hi as f64), tol)
    }

    /// Channel `c` is on and its record reaches an end of the range its samples can read (`channel_clip`): what it
    /// shows there is the limit of the converter, not the signal. False without a range (demo, replay) and in record
    /// mode. The plot says so in red and `:CHANnel<n>:CLIPping?` answers it.
    pub fn channel_clipping(&self, c: usize) -> bool {
        if self.record_mode() || !self.m.ch.get(c).is_some_and(|ch| ch.on) {
            return false;
        }
        let clip = self.channel_clip(c);
        clip.top || clip.bottom || clip.all
    }

    /// Max or Min of channel `c` as `meas_unclipped` reads it, when it is a number.
    fn meas_unclipped_basic(&self, c: usize, k: Meas) -> Option<f64> {
        Some(self.meas_unclipped(WaveId::Ch(c), k)).filter(|v| v.is_finite())
    }

    /// `meas_at` before the clipping is looked at.
    fn meas_unclipped(&self, id: WaveId, k: Meas) -> f64 {
        if let WaveId::Ch(channel) = id {
            // min/max pairs (Peak, a compressed deep record, roll and scan) hold no samples: Max, Min and Pk-pk come
            // from them, the mean-type measurements are not available (PR #7)
            if self.last[0].as_ref().is_some_and(|r| self.meas_on_pairs(r, channel)) {
                // raw reads of a deep or compressed record (`meas.deep_raw`, `acq.compress`): the measurement stays
                // that of the last raw record (`measure_rec` in the step's hold) between the pair records
                let shown = self.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| &*r.frame);
                if crate::deepmeas::hold(&self.m, shown) || crate::compress::hold(&self.m, shown) {
                    // before the first raw record Max, Min and Pk-pk still come from the pairs. Not yet the analysis
                    // of the set levels and gate: `ana_get` reads `measured.ch`, which `measure_rec` fills over the
                    // screen's samples at 10 and 90 % (`measure_channels`), so Rise at 20 and 80 % of a held deep or
                    // compressed record still reads the 10-90 % time (`meas_while_computing` covers the running case)
                    let held = self.ana_get(channel, k);
                    if held.is_finite() || crate::framestats::needs_samples(k) {
                        return held;
                    }
                }
                if crate::framestats::needs_samples(k) {
                    return f64::NAN;
                }
            }
            if Self::channel_basic_kind(k) {
                return self.channel_basic_reading(channel, k).unwrap_or_else(|| self.meas_while_computing(channel, k));
            }
        }
        match self.meas_analysis(id) {
            Some((a, t0)) => {
                let value = self.cached_measurement_reading(id, k, &a).unwrap_or_else(|| self.meas_of(&a, k));
                if matches!(k, Meas::TVmax | Meas::TVmin) {
                    t0 + value
                } else {
                    value
                }
            }
            None if matches!(id, WaveId::Ch(_)) => self.meas_while_computing(id.ch().unwrap_or(0), k),
            None => f64::NAN,
        }
    }

    /// One channel-pair row. `k` is an entry of `PAIRS`.
    pub fn pair_at(&self, k: usize, a: WaveId, b: WaveId) -> f64 {
        self.cached_pair(k, a, b)
    }

    /// All measurements, in the order of the statistics.
    pub(super) fn meas_rows(&self) -> Vec<MeasRow> {
        let mut v: Vec<MeasRow> = self
            .m
            .meas
            .iter()
            .map(|&(k, id)| {
                let val = self.meas_number(id, k);
                MeasRow {
                    name: k.name().to_string(),
                    src: id,
                    v: val,
                    unit: self.meas_unit(id, k),
                    computing: !val.is_finite() && self.meas_number_computing(id, k),
                }
            })
            .collect();
        for &(k, a, b) in &self.m.meas2 {
            let name = PAIRS[k.min(PAIRS.len() - 1)].0;
            let val = self.pair_at(k, a, b);
            let tag = |id: WaveId| match id {
                WaveId::Ch(c) => (c + 1).to_string(),
                WaveId::Ref(i) => format!("R{}", i + 1),
            };
            let unit = pair_unit(k);
            v.push(MeasRow {
                name: format!("{} {}-{}", name, tag(a), tag(b)),
                src: a,
                v: val,
                unit,
                computing: self.measurement_computing(a)
                    || self.measurement_computing(b)
                    || self.pair_measurement_computing(k, a, b),
            });
        }
        for &(id, a, b, c, d) in &self.m.cat {
            if let Some(row) = self.cat_row(id, a, b, c, d) {
                v.push(row);
            }
        }
        v
    }

    /// Unit of a measurement: the channel's unit, or volts for a ref (the slot stores volts).
    fn meas_unit(&self, id: WaveId, k: Meas) -> &'static str {
        match id {
            WaveId::Ch(c) => self.m.ch[c.min(NCH - 1)].unit.of(k.unit()),
            WaveId::Ref(_) => k.unit(),
        }
    }

    /// Analysis of one source, and the time of its first sample. A channel must be on. A ref is the stored
    /// record, hidden or not. None when that wave is missing.
    pub(super) fn meas_analysis(&self, id: WaveId) -> Option<(std::sync::Arc<oos_dsp::measure::Analysis>, f64)> {
        match id {
            WaveId::Ch(c) => {
                if c >= n_ch() || !self.m.ch[c].on {
                    return None;
                }
                self.channel_measurement(c, true)
            }
            WaveId::Ref(i) => self.reference_measurement(i),
        }
    }

    /// A measurement with the Measure menu's idle, outside and N settings. The other items are `Analysis::get`.
    pub(super) fn meas_of(&self, a: &Analysis, k: Meas) -> f64 {
        match k {
            Meas::Burst => burst_width(a, self.m.meas_idle),
            Meas::Outside => time_outside(a, self.m.meas_out),
            Meas::NPeriods => duration_n(a, self.m.meas_n.max(1) as usize, self.m.meas_data),
            _ => a.get(k),
        }
    }

    pub(super) fn meas_kind(it: Item) -> Option<Kind> {
        Some(match it {
            Item::MeasIdle | Item::MeasN | Item::MeasTsetup | Item::MeasThold => Kind::Value,
            Item::MeasOutside | Item::MeasEdges | Item::MeasRefs | Item::MeasGate => Kind::Choice,
            _ => return None,
        })
    }

    pub(super) fn meas_cfg_label(it: Item) -> Option<&'static str> {
        Some(match it {
            Item::MeasIdle => "Idle",
            Item::MeasOutside => "Outside",
            Item::MeasN => "N periods",
            Item::MeasEdges => "Edges",
            Item::MeasRefs => "Refs",
            Item::MeasGate => "Gate",
            Item::MeasTsetup => "Tsetup",
            Item::MeasThold => "Thold",
            _ => return None,
        })
    }

    pub(super) fn meas_value(&self, it: Item) -> Option<String> {
        let m = &self.m;
        Some(match it {
            Item::MeasIdle => {
                if m.meas_idle > 0.0 {
                    si_short(m.meas_idle, "s")
                } else {
                    "period".into()
                }
            }
            Item::MeasOutside => format!("{:?}", m.meas_out),
            Item::MeasN => m.meas_n.to_string(),
            Item::MeasEdges => {
                if m.meas_data {
                    "Data".into()
                } else {
                    "Clock".into()
                }
            }
            Item::MeasRefs => format!("{:.0}/{:.0}", m.meas_lpct * 100.0, m.meas_hpct * 100.0),
            Item::MeasGate => self.measurement_gate_label().into(),
            Item::MeasTsetup => si_short(m.meas_tsetup, "s"),
            Item::MeasThold => si_short(m.meas_thold, "s"),
            _ => return None,
        })
    }

    pub(super) fn meas_options(&self, it: Item) -> Option<Vec<String>> {
        Some(match it {
            Item::MeasOutside => ["Above", "Below", "Both"].iter().map(|s| s.to_string()).collect(),
            Item::MeasEdges => vec!["Clock".into(), "Data".into()],
            Item::MeasRefs => vec!["10/90".into(), "20/80".into()],
            Item::MeasGate => vec!["Screen".into(), "Full record".into()],
            _ => return None,
        })
    }

    pub(super) fn meas_adjust(&mut self, it: Item, d: i32) -> bool {
        match it {
            Item::MeasGate => {
                if d.rem_euclid(2) != 0 {
                    self.set_measurement_full_record(!self.m.meas_full_record);
                }
            }
            Item::MeasIdle => {
                let cur = if self.m.meas_idle > 0.0 { self.m.meas_idle } else { 0.0 };
                self.m.meas_idle = time_step(cur, d);
            }
            Item::MeasTsetup | Item::MeasThold => {
                let cur = if it == Item::MeasTsetup { self.m.meas_tsetup } else { self.m.meas_thold };
                let v = time_step(cur, d);
                if it == Item::MeasTsetup {
                    self.m.meas_tsetup = v;
                } else {
                    self.m.meas_thold = v;
                }
            }
            Item::MeasOutside => {
                let all = [
                    oos_dsp::measure::Outside::Above,
                    oos_dsp::measure::Outside::Below,
                    oos_dsp::measure::Outside::Both,
                ];
                let i = all.iter().position(|&x| x == self.m.meas_out).unwrap_or(2);
                self.m.meas_out = all[(i as i32 + d).rem_euclid(all.len() as i32) as usize];
            }
            Item::MeasN => self.m.meas_n = (self.m.meas_n as i32 + d).clamp(1, 32) as u32,
            Item::MeasEdges => self.m.meas_data = !self.m.meas_data,
            Item::MeasRefs => {
                if self.m.meas_lpct < 0.15 {
                    self.m.meas_lpct = 0.2;
                    self.m.meas_hpct = 0.8;
                } else {
                    self.m.meas_lpct = 0.1;
                    self.m.meas_hpct = 0.9;
                }
                self.measure_last();
            }
            _ => return false,
        }
        true
    }

    /// Refuse a full selection explicitly rather than silently removing an older measurement.
    pub(super) fn meas_make_room(&mut self) -> bool {
        if self.m.meas.len() + self.m.meas2.len() + self.m.cat.len() >= MEAS_MAX {
            self.toast("Measurement selection is full. Remove an item in Selected before adding another.");
            return false;
        }
        true
    }

    /// Delay or phase `k` between the sources of the Measure page: on when it was off, off when it was on.
    pub(super) fn meas_pair_toggle(&mut self, k: usize) {
        let e = (k, self.sources.a, self.sources.b);
        if e.1 == e.2 {
            return self.toast("Source A and B are the same source");
        }
        if let Some(i) = self.m.meas2.iter().position(|x| *x == e) {
            self.m.meas2.remove(i);
        } else {
            if !self.meas_make_room() {
                return;
            }
            self.m.meas2.push(e);
        }
        self.clear_measurement_statistics();
    }

    fn counter_want(&self) -> Option<crate::board::CounterWant> {
        let m = &self.m;
        (m.cnt_on && m.ch[m.cnt_src].on).then_some(crate::board::CounterWant {
            ch: m.cnt_src,
            mode: m.cnt_mode.min(2),
            digits: m.cnt_digits,
            clear: self.cnt.clear,
        })
    }

    /// The hardware counter (on the unit): the set-up for the FPGA's counter, and a new reading into the statistics.
    /// Off the hardware the counter is worked out from the records (`counter_update`).
    pub(super) fn counter_poll(&mut self) {
        let want = self.counter_want();
        #[cfg(oos_board = "mho")]
        if self.src.mho_own() {
            // Read directly at display/query time. A period flag cannot establish a new
            // gate for statistics, and a cached result can outlive its request.
            self.src.hw_counter(want.filter(|_| self.counter_running()));
            return;
        }
        let Some(r) = self.src.hw_counter(want) else { return };
        match r {
            Some(r) if Some(r.n) != self.cnt.hw.map(|x| x.n) => {
                if let Some(t) = r.period.filter(|_| self.m.cnt_mode == 0) {
                    let v = 1.0 / t;
                    let st = &mut self.cnt.stat;
                    if st.n == 0 {
                        (st.min, st.max) = (v, v);
                    }
                    st.n += 1;
                    st.sum += v;
                    st.min = st.min.min(v);
                    st.max = st.max.max(v);
                }
                self.cnt.hw = Some(r);
            }
            Some(_) => {}
            None => self.cnt.hw = None,
        }
    }

    /// DVM and counter: a new record came in. Offline mode reads the reference directly; on the hardware the FPGA
    /// counts (`counter_poll`).
    pub(super) fn counter_update(&mut self) {
        if self.offline.on || !self.m.cnt_on || self.src.is_hw() {
            return;
        }
        let c = self.m.cnt_src;
        if !self.m.ch[c].on {
            return;
        }
        let a = &self.measured.ch[c];
        self.cnt.total += a.rises.len() as u64;
        let v = self.meas_at(WaveId::Ch(c), Meas::Freq);
        if v.is_finite() {
            let st = &mut self.cnt.stat;
            if st.n == 0 {
                (st.min, st.max) = (v, v);
            }
            st.n += 1;
            st.sum += v;
            st.min = st.min.min(v);
            st.max = st.max.max(v);
        }
    }

    /// The counter's value as the strip shows it (Hz, s or edges); None without one. Offline mode reads the reference
    /// on the card, the hardware its FPGA counter. SCPI :COUNter:CURRent? (as `counter_value`, NaN for None)
    pub fn counter_reading(&self) -> Option<f64> {
        if !self.m.cnt_on {
            return None;
        }
        #[cfg(oos_board = "mho")]
        if self.src.mho_own() {
            return self.mho_counter();
        }
        if let Some(i) = self.offline_meter() {
            let v = match self.m.cnt_mode {
                2 => self.measured.refs[i].rises.len() as f64,
                1 => self.meas_at(WaveId::Ref(i), Meas::Period),
                _ => self.meas_at(WaveId::Ref(i), Meas::Freq),
            };
            return v.is_finite().then_some(v);
        }
        let c = self.m.cnt_src.min(NCH - 1);
        let on = self.m.ch[c].on;
        let v = if self.src.is_hw() {
            let r = self.cnt.hw.filter(|_| on)?;
            match self.m.cnt_mode {
                2 => r.total as f64,
                1 => r.period?,
                _ => 1.0 / r.period?,
            }
        } else {
            match self.m.cnt_mode {
                2 => self.cnt.total as f64,
                1 if on => self.meas_at(WaveId::Ch(c), Meas::Period),
                0 if on => self.meas_at(WaveId::Ch(c), Meas::Freq),
                _ => return None,
            }
        };
        v.is_finite().then_some(v)
    }

    pub(crate) fn counter_clear(&mut self) {
        self.cnt.total = 0;
        self.cnt.stat = MStat::default();
        self.cnt.clear += 1;
        self.cnt.hw = None;
    }

    /// The FPGA's DVM block (on the unit with `dvm.hw = on`, docs/fork/dvm.md): the channel it should measure, and its
    /// latest reading.
    pub(super) fn dvm_poll(&mut self) {
        let m = &self.m;
        let want = (m.dvm_on && m.ch[m.dvm_src].on && crate::board::board().dvm_hw())
            .then_some(crate::board::DvmWant { ch: m.dvm_src, lane: self.dvm.lane });
        if let Some(r) = self.src.hw_dvm(want) {
            self.dvm.hw = r;
        }
    }

    /// The DVM block's value of the source in the current mode, volts; None without a reading of this channel that the
    /// decode took.
    pub(super) fn dvm_hw_value(&self) -> Option<f64> {
        let r = self.dvm.hw.filter(|r| r.ch == self.m.dvm_src && self.m.ch[r.ch].on)?;
        Some(r.volts?[self.m.dvm_mode.min(2)])
    }

    /// The software DVM: the measurement of the records.
    pub(super) fn dvm_sw_value(&self) -> f64 {
        let mode = match self.m.dvm_mode {
            0 => Meas::Vavg,
            1 => Meas::VrmsAc,
            _ => Meas::Vrms,
        };
        // offline: the reference on the card
        if let Some(i) = self.offline_meter() {
            return self.meas_at(WaveId::Ref(i), mode);
        }
        let c = self.m.dvm_src;
        if !self.m.ch[c].on {
            return f64::NAN;
        }
        self.meas_at(WaveId::Ch(c), mode)
    }

    /// Counter reading: frequency, period, or the totalised edge count. NaN when that mode has nothing to show.
    pub fn counter_value(&self) -> f64 {
        self.counter_reading().unwrap_or(f64::NAN)
    }

    /// DVM reading of its source, volts: the DVM block's when it has one, else the software DVM (offline: the
    /// reference on the card).
    pub fn dvm_value(&self) -> f64 {
        if self.offline_meter().is_some() {
            return self.dvm_sw_value();
        }
        self.dvm_hw_value().unwrap_or_else(|| self.dvm_sw_value())
    }

    /// `:SYSTem:DEBug:DVM:LANE 0..3 | AUTO` (fork, unit debug): the DVM block reads lane n with one channel acquired.
    pub fn dvm_lane_set(&mut self, lane: Option<u32>) {
        self.dvm.lane = lane.map(|l| l & 3);
    }

    /// The forced lane, `AUTO` without one.
    pub fn dvm_lane_text(&self) -> String {
        self.dvm.lane.map_or("AUTO".into(), |l| l.to_string())
    }

    /// `:SYSTem:DEBug:DVM?` (fork): the DVM block's latest reading, raw, for the unit session (docs/fork/dvm.md), next to
    /// the software DVM of the same source and mode. `off` without a reading.
    pub fn dvm_debug_text(&self) -> String {
        let sw = self.dvm_sw_value();
        let Some(r) = self.dvm.hw else {
            return format!("off,sw={:.6e}", sw);
        };
        let v = r.volts.map_or("none".to_string(), |v| format!("{:.6e};{:.6e};{:.6e}", v[0], v[1], v[2]));
        format!(
            "ch={},lane={},exp={},n={},cfg={:#010x},sum_lo={:#010x},sum_hi={:#010x},sq_lo={:#010x},sq_hi={:#010x},hw={},mode={},sw={:.6e}",
            r.ch + 1,
            r.lane,
            r.exp,
            r.n,
            r.raw[0],
            r.raw[1],
            r.raw[2],
            r.raw[3],
            r.raw[4],
            v,
            self.m.dvm_mode.min(2),
            sw
        )
    }

    /// The strip row of DVM and counter: (label, value) pairs.
    pub(super) fn dvm_row(&self) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if self.m.dvm_on {
            let x = self.dvm_value();
            let t = if x.is_finite() { si_digits(x, "V", 4) } else { "----".into() };
            let who = match self.offline_meter() {
                Some(i) => format!("R{}", i + 1),
                None => format!("CH{}", self.m.dvm_src + 1),
            };
            v.push((format!("DVM {} {}", who, DVM_MODES[self.m.dvm_mode.min(2)]), t));
        }
        if self.m.cnt_on {
            #[cfg(oos_board = "mho")]
            if self.src.mho_own() {
                v.push(self.counter_row());
                return v;
            }
            if let Some(i) = self.offline_meter() {
                let a = &self.measured.refs[i];
                let digits = self.m.cnt_digits as usize;
                let period = self.meas_at(WaveId::Ref(i), Meas::Period);
                let frequency = self.meas_at(WaveId::Ref(i), Meas::Freq);
                let t = match self.m.cnt_mode {
                    2 => fmt_count(a.rises.len() as f64),
                    1 if period.is_finite() => si_digits(period, "s", digits),
                    0 if frequency.is_finite() => si_digits(frequency, "Hz", digits),
                    _ => "----".into(),
                };
                v.push((format!("Counter R{} {}", i + 1, CNT_MODES[self.m.cnt_mode.min(2)]), t));
            } else {
                let c = self.m.cnt_src;
                let digits = self.m.cnt_digits as usize;
                let on = self.m.ch[c].on;
                let hw = self.src.is_hw();
                let hw_t = self.cnt.hw.and_then(|r| r.period).filter(|_| on);
                let period = self.meas_at(WaveId::Ch(c), Meas::Period);
                let frequency = self.meas_at(WaveId::Ch(c), Meas::Freq);
                let t = match self.m.cnt_mode {
                    2 if hw => self.cnt.hw.map_or("----".into(), |r| fmt_count(r.total as f64)),
                    1 if hw => hw_t.map_or("----".into(), |t| si_digits(t, "s", digits)),
                    0 if hw => hw_t.map_or("----".into(), |t| si_digits(1.0 / t, "Hz", digits)),
                    2 => fmt_count(self.cnt.total as f64),
                    1 if on && period.is_finite() => si_digits(period, "s", digits),
                    0 if on && frequency.is_finite() => si_digits(frequency, "Hz", digits),
                    _ => "----".into(),
                };
                v.push((format!("Counter CH{} {}", c + 1, CNT_MODES[self.m.cnt_mode.min(2)]), t));
                let st = self.cnt.stat;
                if self.m.cnt_mode == 0 && st.n > 1 {
                    v.push((
                        "min / max".into(),
                        format!("{} / {}", si_digits(st.min, "Hz", digits), si_digits(st.max, "Hz", digits)),
                    ));
                }
            }
        }
        v
    }

    /// A source at physical time, using original native samples and deskew.
    pub(crate) fn wave_at_source(&self, source: WaveId, t: f64) -> Option<f32> {
        if matches!(source, WaveId::Ch(c) if c >= n_ch() || !self.m.ch[c].on) {
            return None;
        }
        let (w, dt, t0, alternates) = self.cursor_samples(source)?;
        if w.is_empty() || !dt.is_finite() || dt <= 0.0 {
            return None;
        }
        let index = (t - t0) / dt;
        if !index.is_finite() || index < 0.0 || index > w.len().saturating_sub(1) as f64 {
            return None;
        }
        // minimum and maximum in turn: the mean of each point and its neighbour (`trig::pair_means`, here only the two
        // the readout needs, not the whole frame)
        let at = |k: usize| -> Option<f32> {
            let v = *w.get(k)?;
            Some(if alternates { (v + w.get(k + 1).copied().unwrap_or(v)) / 2.0 } else { v })
        };
        let i = index.floor() as usize;
        let a = at(i)?;
        let b = at(i + 1).unwrap_or(a);
        let value = a + index.fract() as f32 * (b - a);
        value.is_finite().then_some(value)
    }

    /// Cursor A follows the selected workspace source.
    #[cfg(test)]
    pub(crate) fn wave_at(&self, t: f64) -> Option<f32> {
        self.wave_at_source(self.selected_workspace_source()?, t)
    }

    pub(crate) fn cursor_b_source(&self) -> WaveId {
        self.m.cur_b_source.unwrap_or_else(|| self.cursor_source())
    }

    pub(crate) fn set_cursor_b_source(&mut self, source: WaveId) -> bool {
        let valid = match source {
            WaveId::Ch(c) => c < n_ch(),
            WaveId::Ref(i) => self.refs.get(i).is_some_and(Option::is_some),
        };
        if valid {
            self.m.cur_b_source = Some(source);
        }
        valid
    }

    pub(crate) fn cursor_source_unit(&self, source: WaveId) -> &'static str {
        match source {
            WaveId::Ch(c) if c < n_ch() => self.m.unit(c),
            _ => "V",
        }
    }

    /// Times of the two cursors.
    pub(super) fn cursor_times(&self) -> (f64, f64) {
        (self.cursor_time_at(self.m.cur_a), self.cursor_time_at(self.m.cur_b))
    }

    /// Time at a horizontal cursor fraction (0 is the left edge, 1 the right).
    pub(crate) fn cursor_time_at(&self, frac: f32) -> f64 {
        let (tpd, delay) = self.view();
        (frac as f64 - 0.5) * HDIV as f64 * tpd as f64 + delay as f64
    }

    /// Screen fraction for a time, kept on the graticule.
    pub(crate) fn cursor_frac_time(&self, t: f64) -> f32 {
        let (tpd, delay) = self.view();
        let span = HDIV as f64 * tpd as f64;
        if !t.is_finite() || !span.is_finite() || span <= 0.0 {
            return 0.5;
        }
        ((t - delay as f64) / span + 0.5).clamp(0.0, 1.0) as f32
    }

    /// Cursor focus follows the displayed source, independently of acquisition.
    pub(crate) fn cursor_source(&self) -> WaveId {
        self.selected_workspace_source().unwrap_or(WaveId::Ch(self.m.active.min(n_ch() - 1)))
    }

    pub(crate) fn set_cursor_source(&mut self, source: WaveId) -> bool {
        let available = match source {
            WaveId::Ch(c) => c < n_ch(),
            WaveId::Ref(i) => self.refs.get(i).is_some_and(Option::is_some),
        };
        if !available {
            return false;
        }
        self.select_workspace_source(source);
        self.relayout();
        true
    }

    /// Physical volts at the selected lane's screen fraction, including vertical zoom.
    pub(crate) fn cursor_volt_at(&self, frac: f32) -> f64 {
        let Some((source, scale, offset, _)) = self.cursor_source_context() else {
            return f64::NAN;
        };
        let area = self.source_area(source).unwrap_or(self.plot.area);
        self.zoom_divs_at(area, frac) as f64 * scale as f64 - offset as f64
    }

    pub(crate) fn cursor_frac_volt(&self, v: f64) -> f32 {
        let Some((source, scale, offset, _)) = self.cursor_source_context() else {
            return 0.5;
        };
        let area = self.source_area(source).unwrap_or(self.plot.area);
        let (factor, center) = self.zoom_vertical_transform(area);
        if !v.is_finite() || !scale.is_finite() || scale <= 0.0 {
            return 0.5;
        }
        (0.5 - ((v + offset as f64) / scale as f64 - center as f64) * factor as f64 / VDIV as f64).clamp(0.0, 1.0)
            as f32
    }

    /// The source `:MEASure:ITEM` uses when the command names none, and the second source of a pair.
    pub(crate) fn meas_source(&self) -> WaveId {
        self.sources.a
    }

    pub(crate) fn meas_source_b(&self) -> WaveId {
        self.sources.b
    }

    pub(crate) fn set_meas_source(&mut self, id: WaveId) {
        self.sources.a = id;
    }

    pub(crate) fn set_meas_source_b(&mut self, id: WaveId) {
        self.sources.b = id;
    }

    /// Ok(true) adds a row; Ok(false) preserves an existing row and its statistics.
    pub(crate) fn meas_add(&mut self, k: Meas, src: WaveId) -> Result<bool, &'static str> {
        let e = (k, src);
        if self.m.meas.contains(&e) {
            return Ok(false);
        }
        if !self.meas_make_room() {
            return Err("Measurement selection is full");
        }
        self.m.meas.push(e);
        self.ensure_meas_own();
        self.mark_changed();
        Ok(true)
    }

    /// Put one pair measurement on the readout, with the same idempotent contract.
    pub(crate) fn meas_add_pair(&mut self, k: usize, a: WaveId, b: WaveId) -> Result<bool, &'static str> {
        if a == b {
            return Err("Source A and B are the same source");
        }
        let e = (k, a, b);
        if self.m.meas2.contains(&e) {
            return Ok(false);
        }
        if !self.meas_make_room() {
            return Err("Measurement selection is full");
        }
        self.m.meas2.push(e);
        self.mark_changed();
        Ok(true)
    }

    /// Remove a one-based row in strip, pair, then catalog order, as in Selected.
    pub(crate) fn meas_clear_item_remote(&mut self, item: usize) -> bool {
        let Some(index) = item.checked_sub(1).filter(|i| *i < self.measurement_count()) else {
            return false;
        };
        self.remove_measurement(index);
        self.mark_changed();
        true
    }

    /// `:MEASure:CLEar`: the strip, the pair rows, and the catalog rows.
    pub(crate) fn meas_clear_remote(&mut self) -> bool {
        if self.m.meas.is_empty() && self.m.meas2.is_empty() && self.m.cat.is_empty() {
            return false;
        }
        self.m.meas.clear();
        self.m.meas2.clear();
        self.m.cat.clear();
        self.meas_own.rows.clear();
        self.meas_own.dialog = None;
        self.mark_changed();
        true
    }

    pub(crate) fn stats_shown(&self) -> bool {
        self.results.on
    }

    pub(crate) fn set_stats_shown(&mut self, on: bool) {
        self.results.on = on;
    }

    /// `:MEASure:STATistic:RESet`: the history, not the rows.
    pub(crate) fn stats_reset(&mut self) {
        self.clear_measurement_statistics();
    }

    /// Count, current value, min, max, mean, and standard deviation of one strip row.
    /// A row that is not on the strip still has a current value; the history is empty.
    pub(crate) fn meas_remote_stat(&self, k: Meas, src: WaveId) -> (u64, f64, f64, f64, f64, f64) {
        let current = self.meas_number(src, k);
        let idx = self.m.meas.iter().position(|&(kk, id)| kk == k && id == src);
        self.stat_at(idx, current)
    }

    pub(crate) fn pair_remote_stat(&self, k: usize, a: WaveId, b: WaveId) -> (u64, f64, f64, f64, f64, f64) {
        let current = self.pair_at(k, a, b);
        let idx =
            self.m.meas2.iter().position(|&(kk, aa, bb)| kk == k && aa == a && bb == b).map(|i| self.m.meas.len() + i);
        self.stat_at(idx, current)
    }

    fn stat_at(&self, idx: Option<usize>, current: f64) -> (u64, f64, f64, f64, f64, f64) {
        let Some(st) = idx.and_then(|i| self.results.rows.get(i)).filter(|st| st.n > 0) else {
            return (0, current, f64::NAN, f64::NAN, f64::NAN, f64::NAN);
        };
        let mean = st.sum / st.n as f64;
        let dev = if st.n > 1 { (st.sumsq / st.n as f64 - mean * mean).max(0.0).sqrt() } else { f64::NAN };
        (st.n, current, st.min, st.max, mean, dev)
    }

    pub(crate) fn zoom_set_remote(&mut self, on: bool) {
        // ENABle is an accepted setting even when set_zoom only updates
        // the layout. It has no separate held request to store.
        #[cfg(oos_board = "mho")]
        if let Some(edit) = &mut self.ops.edit {
            edit.written = true;
        }
        self.set_zoom(on);
    }

    pub(crate) fn zoom_clamp(&mut self) {
        self.clamp_zoom();
    }

    pub(crate) fn xy_on(&self) -> bool {
        self.xy
    }

    pub(crate) fn xy_set(&mut self, on: bool) {
        self.xy = on;
    }

    /// Builds the pass/fail mask from the source channel of the record on screen.
    pub(crate) fn mask_create(&mut self) -> bool {
        let c = self.m.mask_src;
        let ready = self.last[0].as_ref().is_some_and(|r| c < r.ch.len() && !r.ch[c].is_empty());
        if !ready {
            return false;
        }
        self.create_mask();
        true
    }

    /// The channel the histogram reads: the measurement source when that channel is on, otherwise the first channel on.
    pub(crate) fn hist_source(&self) -> Option<usize> {
        self.hist_src()
    }

    /// Histogram statistics in volts (vertical) or seconds (horizontal). None when the histogram is off.
    pub(crate) fn hist_stat(&self) -> Option<HistStat> {
        let (bins, mean_px, sd_px) = self.hist_bins()?;
        let c = self.hist_src()?;
        let n: u64 = bins.iter().sum();
        let ch = &self.m.ch[c];
        let vertical = self.m.hist == Hist::Vertical;
        let (scale, mid, origin, high_is_low_index) = if vertical {
            let h = bins.len().max(1) as f64;
            let area = self.source_area(WaveId::Ch(c)).unwrap_or(self.wave_area());
            let (factor, center) = self.zoom_vertical_transform(area);
            let vpp = ch.volts_per_div() as f64 * VDIV as f64 / h / factor as f64;
            (vpp, h / 2.0, center as f64 * ch.volts_per_div() as f64 - ch.offset as f64, true)
        } else {
            let w = bins.len().max(1) as f64;
            let (tdiv, delay) = self.view();
            let spp = tdiv as f64 / (w / HDIV as f64);
            (spp, w / 2.0, delay as f64, false)
        };
        let axis = |pix: f64| {
            if high_is_low_index {
                (mid - pix) * scale + origin
            } else {
                (pix - mid) * scale + origin
            }
        };
        if n == 0 {
            return Some(HistStat {
                sum: 0,
                peaks: 0,
                max: f64::NAN,
                min: f64::NAN,
                mean: f64::NAN,
                median: f64::NAN,
                mode: f64::NAN,
                bin: scale,
                sigma: f64::NAN,
            });
        }
        // n > 0: some bin holds a count
        let first = bins.iter().position(|&b| b > 0).unwrap_or(0) as f64;
        let last = bins.iter().rposition(|&b| b > 0).unwrap_or(0) as f64;
        let (min_px, max_px) = if high_is_low_index { (last, first) } else { (first, last) };
        let mut peaks = 0u64;
        for i in 0..bins.len() {
            let b = bins[i];
            if b == 0 {
                continue;
            }
            let left = if i == 0 { 0 } else { bins[i - 1] };
            let right = bins.get(i + 1).copied().unwrap_or(0);
            if b > left && b >= right {
                peaks += 1;
            }
        }
        let mut acc = 0u64;
        let mut med = 0usize;
        for (i, &b) in bins.iter().enumerate() {
            acc += b;
            if acc * 2 >= n {
                med = i;
                break;
            }
        }
        let mode_i = bins.iter().enumerate().max_by_key(|(_, b)| *b).map(|(i, _)| i).unwrap_or(0);
        Some(HistStat {
            sum: n,
            peaks,
            max: axis(max_px),
            min: axis(min_px),
            mean: axis(mean_px),
            median: axis(med as f64),
            mode: axis(mode_i as f64),
            bin: scale,
            sigma: sd_px * scale,
        })
    }

    /// Horizontal tolerance is 0 to 2 div. Vertical is 0.04 to 4 div. A mask already on screen is rebuilt.
    pub(crate) fn mask_tolerance(&mut self, x: Option<f32>, y: Option<f32>) -> bool {
        if x.is_some_and(|v| !(0.0..=2.0).contains(&v)) || y.is_some_and(|v| !(0.04..=4.0).contains(&v)) {
            return false;
        }
        if let Some(v) = x {
            if !(0.0..=2.0).contains(&v) {
                return false;
            }
            self.m.mask_x = v;
        }
        if let Some(v) = y {
            if !(0.04..=4.0).contains(&v) {
                return false;
            }
            self.m.mask_y = v;
        }
        if self.mask_sw.reference.is_some() {
            self.build_mask();
        }
        true
    }

    /// File of a mask in the slot of the Storage page, beside the setups.
    fn mask_path(&self) -> std::path::PathBuf {
        self.setup_path().with_file_name(format!("mask{}.txt", self.files.slot))
    }

    pub(super) fn mask_save(&mut self) {
        let Some(r) = &self.mask_sw.reference else { return self.toast("No mask yet: Create mask first") };
        let t = crate::store::mask_text(self.m.mask_src, self.m.mask_x, self.m.mask_y, self.m.mask_inv, r);
        let slot = self.mask_path();
        if let Err(e) = crate::store::write_durable(&slot, t.as_bytes()) {
            return self.toast(&format!("Save failed: {}", e));
        }
        let p = crate::store::next_name(&self.save_dir(), "mask", "txt");
        let res = crate::store::write(&p, t.as_bytes());
        self.toast_saved(&p, res);
    }

    pub(super) fn mask_load(&mut self) {
        let slot = self.mask_path();
        let p = if slot.is_file() {
            slot
        } else if let Some(p) = crate::store::latest_name(&self.save_dir(), "mask", "txt") {
            p
        } else {
            return self.toast("No mask file in the slot or save folder");
        };
        let Ok(t) = std::fs::read_to_string(&p) else {
            return self.toast(&format!("No {}", crate::store::file_name(&p)));
        };
        let mf = match crate::store::parse_mask(&t) {
            Ok(m) if m.v.len() >= 2 => m,
            Ok(_) => return self.toast("That file holds no mask"),
            Err(e) => return self.toast(&format!("Load failed: {}", e)),
        };
        if let Some(src) = mf.src {
            self.m.mask_src = src;
        }
        if let Some(x) = mf.x {
            self.m.mask_x = x;
        }
        if let Some(y) = mf.y {
            self.m.mask_y = y;
        }
        if let Some(inv) = mf.inv {
            self.m.mask_inv = inv;
        }
        self.mask_sw.reference = Some(mf.v);
        self.build_mask();
        self.m.mask_on = true;
        self.mask_counts_reset();
        self.toast(&format!("Mask loaded from {}", crate::store::file_name(&p)));
    }

    /// The mean of the last record of channel `c` becomes part of its zero correction: for an input shorted or
    /// left open, at DC coupling.
    pub(super) fn zero_input(&mut self, c: usize) {
        let mean = self.last[0].as_ref().and_then(|r| {
            let v: Vec<f64> = r.ch[c].iter().filter(|x| x.is_finite()).map(|&x| x as f64).collect();
            (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
        });
        let Some(mean) = mean else { return self.toast("Source channel has no data") };
        self.m.ch[c].bias += mean as f32;
        self.toast(&format!("CH{} zero bias {}", c + 1, si(self.m.ch[c].bias as f64, self.m.unit(c))));
    }

    /// Name of a channel on its card: its label, or CHn.
    pub(super) fn ch_name(&self, c: usize) -> String {
        if self.m.ch_label[c].is_empty() {
            format!("CH{}", c + 1)
        } else {
            self.m.ch_label[c].clone()
        }
    }
}

/// One knob step of a measurement time (burst idle, setup, hold): off, then 1-2-5 from 1 ns to 5 s. A longer time
/// (set over SCPI) steps down to 5 s and stays as it is going up; it does not fall back to off.
pub(super) fn time_step(cur: f64, d: i32) -> f64 {
    let l = decades(-9, 1, true);
    match l.iter().position(|&v| v >= cur * 0.999) {
        Some(i) => l[(i as i32 + d).clamp(0, l.len() as i32 - 1) as usize],
        None if d < 0 => l[(l.len() as i32 + d).max(0) as usize],
        None => cur,
    }
}

#[cfg(test)]
mod time_step_tests {
    use super::*;

    // Break it catches: a burst idle time above the knob's 5 s (from SCPI) that turns off with one step, because the
    // knob did not find it in its list.
    #[test]
    fn a_time_above_the_knob_steps_down_to_5_s_not_to_off() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.meas_idle = 10.0;
        ui.adjust(Item::MeasIdle, -1);
        assert_eq!(ui.m.meas_idle, 5.0);
        ui.m.meas_idle = 10.0;
        ui.adjust(Item::MeasIdle, 1);
        assert_eq!(ui.m.meas_idle, 10.0);
        ui.m.meas_thold = 20.0;
        ui.adjust(Item::MeasThold, -2);
        assert_eq!(ui.m.meas_thold, 2.0);
        // inside the list nothing changed: 1 ns down is off, off up is 1 ns
        ui.m.meas_tsetup = 1e-9;
        ui.adjust(Item::MeasTsetup, -1);
        assert_eq!(ui.m.meas_tsetup, 0.0);
        ui.adjust(Item::MeasTsetup, 1);
        assert_eq!(ui.m.meas_tsetup, 1e-9);
    }
}

#[cfg(test)]
mod ref_clear_tests {
    use super::*;

    // Break it catches: the readouts an import adds for its slot staying as empty rows after Reference > Clear.
    #[test]
    fn clearing_the_references_takes_their_readouts_along() {
        let mut ui = crate::ui::testkit::demo_ui();
        let csv: String = (0..2000)
            .map(|i| format!("{:e},{}\n", i as f64 * 1e-6, if (i / 100) % 2 == 0 { 1.0 } else { -1.0 }))
            .collect();
        ui.load_waveform_bytes_at(csv.as_bytes(), "r.csv", 1).unwrap();
        assert!(ui.m.meas.iter().any(|(_, w)| *w == WaveId::Ref(1)), "the import adds readouts of its slot");
        ui.m.meas2.push((0, WaveId::Ch(0), WaveId::Ref(1)));
        let own: Vec<(Meas, WaveId)> =
            ui.m.meas.iter().filter(|(_, w)| !matches!(w, WaveId::Ref(_))).cloned().collect();
        ui.ref_clear_all();
        assert_eq!(ui.m.meas, own, "the channel readouts stay, the reference ones go");
        assert!(ui.m.meas2.is_empty());
        assert!(!matches!(ui.sources.a, WaveId::Ref(_)));
    }
}

#[cfg(test)]
mod physical_extremum_time_tests {
    use super::*;

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-15, "{actual:e} != {expected:e}");
    }

    #[test]
    fn extremum_times_follow_physical_origins_and_screen_gate_for_channels_and_refs() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.run = RunState::Stop;
        ui.m.zoom = false;
        ui.m.tscale = tscales().iter().position(|&v| (v - 10e-9).abs() < 1e-14).unwrap();
        ui.m.tfine = 1.0;
        ui.m.delay = 200e-9;
        let (t0, dt) = (-500e-9, 10e-9);
        let mut values = vec![0.0; 100];
        values[5] = 3.0;
        values[80] = -2.0;
        values[68] = 1.0;
        values[72] = -1.0;
        let mut rec = Ui::blank_record();
        rec.t0 = t0;
        rec.dt = dt;
        rec.ch[0] = values.clone();
        ui.last[0] = Some(rec);
        ui.refs[0] = Some(RefWave { label: "nonzero origin".into(), vpd: 0.5, ..RefWave::test(values, dt, t0) });
        ui.m.meas = vec![(Meas::TVmax, WaveId::Ch(0)), (Meas::TVmin, WaveId::Ref(0)), (Meas::Vpp, WaveId::Ref(0))];

        for (full, max_time, min_time, vpp) in [(true, -450e-9, 300e-9, 5.0), (false, 180e-9, 220e-9, 2.0)] {
            ui.set_measurement_full_record(full);
            for id in [WaveId::Ch(0), WaveId::Ref(0)] {
                close(ui.meas_at(id, Meas::TVmax), max_time);
                close(ui.meas_at(id, Meas::TVmin), min_time);
                close(ui.fact_meas(Meas::TVmax, id), max_time);
                close(ui.fact_meas(Meas::TVmin, id), min_time);
                assert_eq!(ui.meas_at(id, Meas::Vpp), vpp, "voltage measurements must not gain a time offset");
            }
            let rows = ui.meas_rows();
            close(rows[0].v, max_time);
            close(rows[1].v, min_time);
            assert_eq!(rows[2].v, vpp);
        }
    }

    #[test]
    fn first_reference_maximum_reports_its_record_origin() {
        let mut ui = crate::ui::testkit::demo_ui();
        let origin = -9.99990584751956e-7;
        ui.refs[0] = Some(RefWave {
            label: "clock origin".into(),
            vpd: 0.5,
            ..RefWave::test(vec![1.0, 0.0, -1.0, 0.0, 1.0, 0.0, -1.0, 0.0], 20e-12, origin)
        });
        ui.set_measurement_full_record(true);
        close(ui.meas_at(WaveId::Ref(0), Meas::TVmax), origin);
        close(ui.fact_meas(Meas::TVmax, WaveId::Ref(0)), origin);
        close(ui.meas_at(WaveId::Ref(0), Meas::TVmin), origin + 40e-12);
    }
}

// the counter of a board that offers it (`Board::counter`)
#[cfg(test)]
#[cfg(oos_board = "dho")]
mod counter_tests {
    use super::*;

    /// The counter through SCPI, off the hardware: set-up, a value from the records, the totalizer's clear.
    #[test]
    fn the_counter_by_scpi() {
        let mut ui = crate::ui::testkit::demo_ui();
        let cv = crate::gfx::Canvas::new(ui.scr.w, ui.scr.h);
        let mut s = crate::scpi::Scpi::open(0);
        let mut q = |ui: &mut Ui, c: &str| crate::ui::testkit::q(&mut s, ui, &cv, c).trim().to_string();
        q(&mut ui, ":COUNter:ENABle 1;:COUNter:SOURce CHAN1;:COUNter:MODE FREQuency;:COUNter:NDIGits 6");
        assert_eq!(q(&mut ui, ":COUNter:ENABle?;:COUNter:SOURce?;:COUNter:MODE?;:COUNter:NDIGits?"), "1;CHAN1;FREQ;6");
        for _ in 0..10 {
            ui.step(0.05);
        }
        let f: f64 = q(&mut ui, ":COUNter:CURRent?").parse().unwrap();
        assert!(f.is_finite() && f > 0.0 && f < 1e9, "{}", f);
        q(&mut ui, ":COUNter:MODE TOTalize");
        q(&mut ui, ":COUNter:TOTalize:CLEar");
        assert_eq!(q(&mut ui, ":COUNter:CURRent?").parse::<f64>().unwrap(), 0.0);
        assert_eq!(q(&mut ui, ":COUNter:NDIGits 9;:COUNter:NDIGits?"), "6", "out of range: kept");
    }
}

#[cfg(test)]
#[path = "tests/track_cursor_pairs.rs"]
mod track_cursor_pairs;
