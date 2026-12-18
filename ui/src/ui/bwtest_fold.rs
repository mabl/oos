// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The Bandwidth fold off the frame loop (bwtest.rs): one `bandwidth` thread (`Worker`) measures a record through the
//! cancellable entry point `oos_dsp::bandwidth::measure`, for the page and for the remote queries that wait for it
//! (`QueryFence`, scpi_operations.rs). A fold is keyed by its source, the record's samples by identity and the
//! settings (and the sample interval, which equality compares too); the last `KEPT` results are kept and read only for
//! the same key, so no value of other settings or of another record ever answers. A fold whose settings are no longer
//! the model's stops at its next checkpoint, and so does a page-only fold of a source the page no longer shows. In STOP
//! the settings of the acquisition do not stop a fold of the exact raw capture retained. The
//! page's newest record waits with its samples and goes out when the thread is free, also when no record follows
//! (STOP, end of Single). A fold a query waits for goes first: the page's fold of another record stops (unless a query
//! waits for it too), and its record goes out again after the query's, so a query waits for one fold, not for the
//! page's and then its own; meanwhile the page shows a query's fold of its source and settings.
//!
//! The SCPI facts measure on the frame loop only a record of at most `FACTS_SAMPLES`, within `FACTS_CHECKS`
//! checkpoints of the entry point; a longer one is read from a fold of the same key, or its query waits for one.

use super::super::worker::Worker;
use super::*;
use oos_dsp::bandwidth::{Cancelled, Measurement};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

/// The most samples the SCPI facts measure on the frame loop. A longer record is read from a fold of the same key on
/// the worker, which the query waits for.
const FACTS_SAMPLES: usize = 1 << 16;
/// The most folds queries wait for (asked, not yet out) and the most finished folds kept: keys and results, never
/// samples. The oldest goes first.
const KEPT: usize = 8;
/// The checkpoints of `bandwidth::measure` the facts allow on the frame loop: a record of `FACTS_SAMPLES` needs 156
/// (one per 4096 sample visits, and between the stages); past this the measurement is cancelled.
const FACTS_CHECKS: usize = 192;

/// The samples of a fold, by identity: a window of a hardware frame of a channel, or a ref slot's samples. Held
/// weakly: the key keeps their identity, not the samples.
#[derive(Clone, Debug)]
enum Held {
    Frame(Weak<crate::board::Frame>, usize, usize),
    Ref(Weak<Vec<f32>>),
}

/// What a fold is of: the source, the requested acquisition settings stamp (0 for a ref slot), not the captured
/// frame's stamp, the samples (None: the screen record, which has no identity), their interval and the test's settings.
/// Two keys are equal only with the same samples: a key without them equals none.
#[derive(Clone, Debug)]
pub(in crate::ui) struct Key {
    src: WaveId,
    stamp: u64,
    held: Option<Held>,
    dt: f64,
    bins: usize,
    hint: f64,
}

impl Key {
    /// Its settings are the model's: a result of it can still answer.
    fn current(&self, m: &Model, retained: Option<&Record>) -> bool {
        (matches!(self.src, WaveId::Ref(_)) || self.stamp == m.hw_stamp || self.retained(m, retained))
            && (self.bins, self.hint) == (m.bw_bins, m.bw_hint)
    }

    /// The stopped record still owns exactly these captured samples. A new acquisition request does not
    /// change their identity or interval. The exception is only for a whole raw channel, not a screen copy or
    /// min/max pairs.
    fn retained(&self, m: &Model, rec: Option<&Record>) -> bool {
        if m.run != RunState::Stop {
            return false;
        }
        match (&self.held, self.src, rec.and_then(|r| r.raw.as_ref())) {
            (Some(Held::Frame(f, 0, i1)), WaveId::Ch(c), Some(r)) => {
                r.frame.native_samples()
                    && f.as_ptr() == Arc::as_ptr(&r.frame)
                    && *i1 == r.frame.ch[c].len()
                    && self.dt == r.frame.dt
            }
            _ => false,
        }
    }

    /// Its samples, while a record or a ref slot still holds them: a job can be made of them (again).
    fn samples(&self) -> Option<Samples> {
        match (&self.held, self.src) {
            (Some(Held::Frame(f, i0, i1)), WaveId::Ch(c)) => {
                f.upgrade().map(|f| Samples::Record(MeasSrc::Frame(f, c, *i0, *i1)))
            }
            (Some(Held::Ref(v)), _) => v.upgrade().map(Samples::Ref),
            _ => None,
        }
    }

    /// Its samples still exist (a record or a ref slot still holds them).
    fn alive(&self) -> bool {
        match &self.held {
            Some(Held::Frame(f, ..)) => f.strong_count() > 0,
            Some(Held::Ref(v)) => v.strong_count() > 0,
            None => false,
        }
    }

    /// The page's fold of the moment (its source and the model's settings).
    fn page(&self, m: &Model, retained: Option<&Record>) -> bool {
        self.src == WaveId::Ch(m.bw_src.min(NCH - 1)) && self.current(m, retained)
    }

    /// The immutable sample identity and fold parameters, independent of the request epoch.
    fn same_capture(&self, o: &Key) -> bool {
        let held = match (&self.held, &o.held) {
            (Some(Held::Frame(a, i0, i1)), Some(Held::Frame(b, j0, j1))) => Weak::ptr_eq(a, b) && (i0, i1) == (j0, j1),
            (Some(Held::Ref(a)), Some(Held::Ref(b))) => Weak::ptr_eq(a, b),
            _ => false,
        };
        held && (self.src, self.bins, self.hint, self.dt) == (o.src, o.bins, o.hint, o.dt)
    }
}

impl PartialEq for Key {
    fn eq(&self, o: &Key) -> bool {
        self.stamp == o.stamp && self.same_capture(o)
    }
}

/// The samples a job holds: the record's (a frame's `Arc`, or the screen record's own copy) or a ref slot's.
enum Samples {
    Record(MeasSrc),
    Ref(Arc<Vec<f32>>),
}

impl Samples {
    fn get(&self) -> &[f32] {
        match self {
            Samples::Record(src) => src.samples(),
            Samples::Ref(v) => v,
        }
    }
}

/// One fold, and the flag that cancels it.
struct Job {
    key: Key,
    src: Samples,
    stop: Arc<AtomicBool>,
}

/// The thread's answer: the points folded and the measurement.
struct Done {
    key: Key,
    n: usize,
    out: Result<Option<Measurement>, Cancelled>,
}

/// A finished fold: its key, the points folded and the measurement (None: no edge).
struct Folded {
    key: Key,
    n: usize,
    out: Option<Measurement>,
}

/// The folds in the background: the worker (started with the first fold), the key and stop flag of the job out and
/// whether the page waits for it or a query does, whether the page's fold gave way to a query's since the page last
/// showed a result, the page's newest record waiting for the worker (its samples held, so it goes out
/// also when no record follows), whether the page shows a result (one without an edge too: the cadence holds from
/// it), the folds remote queries wait for (sent when the worker is free) and the last finished folds. Both lists hold
/// at most `KEPT` keys.
#[derive(Default)]
pub(in crate::ui) struct Background {
    worker: Option<Worker<Job, Done>>,
    out: Option<(Key, Arc<AtomicBool>)>,
    page: bool,
    queried: bool,
    yielded: bool,
    newest: Option<Job>,
    shown: bool,
    asked: Vec<Key>,
    done: Vec<Folded>,
    /// the folds sent to the worker
    #[cfg(test)]
    sent: usize,
}

impl Background {
    /// A fold of a newer record than the one shown is out or waits: the page shows the last result as `updating`.
    pub(super) fn busy(&self) -> bool {
        (self.page && self.out.is_some()) || self.newest.is_some()
    }

    /// The job out stops at its next checkpoint, when `stale` says so of its key.
    fn cancel_if(&mut self, stale: impl Fn(&Key) -> bool) {
        if let Some((key, stop)) = &self.out {
            if stale(key) {
                stop.store(true, Ordering::Relaxed);
                self.page = false;
            }
        }
    }

    fn page_only(&self) -> bool {
        self.page && !self.queried
    }

    /// The page stops waiting. Only its unshared fold can be stopped by this change.
    fn release_page(&mut self, stale: impl Fn(&Key) -> bool) {
        if self.page_only() {
            self.cancel_if(stale);
        }
        self.page = false;
    }

    /// The fold of `key` is out and not told to stop.
    fn out_is(&self, key: &Key) -> bool {
        self.out.as_ref().is_some_and(|(k, stop)| k == key && !stop.load(Ordering::Relaxed))
    }

    /// A fold a query waits for goes before the page's: the page's fold out stops at its next checkpoint, and its
    /// record waits again as the page's newest unless a newer one waits already. Without it a query of a deep record
    /// waited for the page's fold and then for its own, two folds within its bound. A screen record's fold (no
    /// samples to fold again, at most a screen long) ends instead, and so does a fold a query waits for (one the page
    /// took over, or of the record a query asked while it was out): it never gives way to another query's.
    fn page_yields(&mut self) {
        let Some((key, stop)) = self.out.clone().filter(|_| self.page_only()) else { return };
        let Some(src) = key.samples() else { return };
        stop.store(true, Ordering::Relaxed);
        (self.page, self.yielded) = (false, true);
        if self.newest.is_none() {
            self.newest = Some(Job { key, src, stop: Arc::new(AtomicBool::new(false)) });
        }
    }

    /// Hands `job` to the thread when it is free; the job back (`Some`) when it is not, or gone (the next fold starts
    /// another).
    fn send(&mut self, job: Job, page: bool) -> Option<Job> {
        let worker =
            self.worker.get_or_insert_with(|| Worker::spawn("bandwidth", run).expect("start the bandwidth worker"));
        if worker.busy() {
            return Some(job);
        }
        let (key, stop) = (job.key.clone(), job.stop.clone());
        match worker.submit(job) {
            Ok(()) => {
                // only the page's own fold goes out with `page`; the others are the folds queries wait for
                (self.out, self.page, self.queried) = (Some((key, stop)), page, !page);
                #[cfg(test)]
                {
                    self.sent += 1;
                }
                None
            }
            Err(std::sync::mpsc::TrySendError::Full(job) | std::sync::mpsc::TrySendError::Disconnected(job)) => {
                self.worker = None;
                Some(job)
            }
        }
    }

    /// The folds queries wait for go out while the worker is free, oldest first; one whose samples are gone is
    /// dropped (nothing can wait for it any more).
    fn send_asked(&mut self) {
        while !self.asked.is_empty() && !self.worker.as_ref().is_some_and(Worker::busy) {
            let key = self.asked.remove(0);
            if let Some(src) = key.samples() {
                // a job the thread did not take is asked again by its query
                let _ = self.send(Job { key, src, stop: Arc::new(AtomicBool::new(false)) }, false);
            }
        }
    }
}

impl Drop for Background {
    /// The end of oos-ui does not wait for a deep fold.
    fn drop(&mut self) {
        self.cancel_if(|_| true);
    }
}

#[cfg(test)]
thread_local! {
    /// What `measure` was handed on this thread: (samples, checkpoints). The frame loop is the test's thread.
    static TOUCHED: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// `bandwidth::measure`, counted in tests.
fn measure(
    v: &[f32],
    dt: f64,
    hint: f64,
    bins: usize,
    mut stop: impl FnMut() -> bool,
) -> Result<Option<Measurement>, Cancelled> {
    #[cfg(test)]
    TOUCHED.with(|t| t.set((t.get().0 + v.len(), t.get().1)));
    bandwidth::measure(v, dt, hint, bins, || {
        #[cfg(test)]
        TOUCHED.with(|t| t.set((t.get().0, t.get().1 + 1)));
        stop()
    })
}

/// The thread's side.
fn run(job: Job) -> Done {
    let v = job.src.get();
    let out = measure(v, job.key.dt, job.key.hint, job.key.bins, || job.stop.load(Ordering::Relaxed));
    Done { key: job.key, n: v.len(), out }
}

impl Ui {
    /// The key of a fold of channel `c` of `rec` with the test's settings.
    pub(super) fn bw_key(&self, rec: &Record, c: usize) -> Key {
        let rec = self.bw_record(rec);
        let range = self.bw_range(rec, c);
        let (held, dt) = match (range, &rec.raw) {
            (Some((i0, i1)), Some(r)) => (Some(Held::Frame(Arc::downgrade(&r.frame), i0, i1)), r.frame.dt),
            _ => (None, rec.dt),
        };
        let key =
            Key { src: WaveId::Ch(c), stamp: self.m.hw_stamp, held, dt, bins: self.m.bw_bins, hint: self.m.bw_hint };
        // Reuse the request epoch of a fold of these exact retained samples, rather than naming the same
        // capture after a knob change as a different fold. The bounded lists hold keys, not sample copies.
        if key.retained(&self.m, Self::bw_held(&self.m, &self.history, &self.stop, &self.last[0])) {
            let bg = &self.azr.bw_bg;
            for old in bg
                .out
                .iter()
                .map(|(k, _)| k)
                .chain(bg.newest.iter().map(|j| &j.key))
                .chain(bg.asked.iter())
                .chain(bg.done.iter().map(|f| &f.key))
            {
                if key.same_capture(old) {
                    return old.clone();
                }
            }
        }
        key
    }

    /// The key of a fold of `id` as it is now: of the newest record's channel, or of a ref slot.
    fn bw_key_of(&self, id: WaveId) -> Option<Key> {
        match id {
            WaveId::Ch(c) => {
                let rec = self.bw_record(self.last[0].as_ref()?);
                (rec.input != crate::wave::SampleKind::Processed).then(|| self.bw_key(rec, c))
            }
            WaveId::Ref(i) => {
                let r = self.refs.get(i)?.as_ref()?;
                let held = Some(Held::Ref(Arc::downgrade(&r.v)));
                Some(Key { src: id, stamp: 0, held, dt: r.dt, bins: self.m.bw_bins, hint: self.m.bw_hint })
            }
        }
    }

    /// The step response the facts read for `id`: a fold of the same key when there is one; else measured here on at
    /// most `FACTS_SAMPLES` samples within `FACTS_CHECKS` checkpoints, so the frame loop never scans a deep record.
    /// `Ok(None)`: no record, too short, or no edge; `Err(key)`: a longer record, whose fold of `key` is to come.
    pub(in crate::ui) fn bw_fact(&self, id: WaveId) -> Result<Option<Cow<'_, bandwidth::StepResponse>>, Key> {
        let done = |key: &Key| self.azr.bw_bg.done.iter().find(|f| f.key == *key);
        // a query that waited keeps the record it asked about first, while its settings are the model's: in RUN newer
        // captures do not move it on. Only when its samples are gone before they were folded does it take the newest
        if let Some(super::super::scpi_operations::Awaited::Bandwidth(key)) = self.query_asked() {
            if key.src == id && key.current(&self.m, Self::bw_held(&self.m, &self.history, &self.stop, &self.last[0])) {
                if let Some(f) = done(&key) {
                    return Ok(f.out.as_ref().map(|m| Cow::Borrowed(&m.response)));
                }
                if key.alive() {
                    return Err(key);
                }
            }
        }
        let Some(key) = self.bw_key_of(id) else { return Ok(None) };
        if let Some(f) = done(&key) {
            return Ok(f.out.as_ref().map(|m| Cow::Borrowed(&m.response)));
        }
        let Some((v, dt)) = self.bw_samples(id) else { return Ok(None) };
        if v.len() < 1000 || !(dt > 0.0) {
            return Ok(None);
        }
        if v.len() > FACTS_SAMPLES {
            // a screen record has no identity to wait for: it has no value here (it is not longer than the screen)
            return if key.held.is_some() { Err(key) } else { Ok(None) };
        }
        let mut checks = 0;
        let stop = || {
            checks += 1;
            checks > FACTS_CHECKS
        };
        Ok(measure(v, dt, key.hint, key.bins, stop).ok().flatten().map(|m| Cow::Owned(m.response)))
    }

    /// A remote query waits for the fold of `key` (`QueryFence`).
    pub(in crate::ui) fn bw_wait(&self, key: Key) {
        self.query_awaits(super::super::scpi_operations::Awaited::Bandwidth(key));
    }

    /// The fold of `key` is asked of the worker for a query, unless it is out, asked or done already. At most `KEPT`
    /// wait; the oldest gives way (its query asks again, or answers when its time is up). The page's fold of another
    /// record gives way to it (`page_yields`); the fold out of `key` is marked as one a query waits for.
    pub(in crate::ui) fn bw_ask(&mut self, key: Key) {
        let bg = &mut self.azr.bw_bg;
        if bg.out_is(&key) {
            bg.queried = true;
        } else if !bg.asked.contains(&key) && !bg.done.iter().any(|f| f.key == key) {
            if bg.asked.len() >= KEPT {
                bg.asked.remove(0);
            }
            bg.asked.push(key);
        }
        if !bg.asked.is_empty() {
            bg.page_yields();
        }
        bg.send_asked();
    }

    /// The fold of `key` is still to come: out on the worker (not told to stop) or asked of it.
    pub(in crate::ui) fn bw_pending(&self, key: &Key) -> bool {
        let bg = &self.azr.bw_bg;
        bg.out_is(key) || bg.asked.contains(key)
    }

    /// A setting of the test changed: the page starts again, and a fold of settings no longer the model's stops.
    pub(super) fn bw_settings_changed(&mut self) {
        self.azr.bw = None;
        let m = &self.m;
        let retained = Self::bw_held(&self.m, &self.history, &self.stop, &self.last[0]);
        let bg = &mut self.azr.bw_bg;
        bg.cancel_if(|k| !k.current(m, retained));
        bg.release_page(|k| !k.page(m, retained));
        bg.asked.retain(|k| k.current(m, retained));
        bg.newest = bg.newest.take().filter(|j| j.key.page(m, retained));
        (bg.shown, bg.yielded) = (false, false);
    }

    /// Per record (analyzer_update): the page's fold of the whole record of the source becomes the newest it wants, and
    /// goes out when it can (`bw_send_page`). A record too short is said at once.
    pub(super) fn bw_update(&mut self, rec: &Record) {
        let c = self.m.bw_src.min(NCH - 1);
        let rec = self.bw_record(rec);
        let range = self.bw_range(rec, c);
        let n = range.map_or(rec.ch[c].len(), |(i0, i1)| i1 - i0);
        let reduced = rec.input == crate::wave::SampleKind::Processed;
        if reduced || n < 1000 {
            self.azr.bw_t = self.now;
            self.azr.bw = None;
            let bg = &mut self.azr.bw_bg;
            bg.release_page(|_| true);
            (bg.newest, bg.shown) = (None, false);
            self.azr.bw_info = if reduced {
                format!("CH{}: no native sample timing", c + 1)
            } else {
                format!("CH{}: record too short ({} points)", c + 1, n)
            };
            return;
        }
        let key = self.bw_key(rec, c);
        let src = match (range, &rec.raw) {
            (Some((i0, i1)), Some(r)) => MeasSrc::Frame(r.frame.clone(), c, i0, i1),
            _ => MeasSrc::Own(rec.ch[c].clone()),
        };
        self.azr.bw_bg.newest = Some(Job { key, src: Samples::Record(src), stop: Arc::new(AtomicBool::new(false)) });
        self.bw_send_page();
    }

    /// The page's newest fold: taken when a fold of its key is done (a query's too) or out; else it goes to the
    /// `bandwidth` thread when the thread is free, once a result is shown not sooner than half a second after the
    /// last one went out. Until then it waits, and a newer record takes its place; one of settings no longer the
    /// page's is dropped.
    fn bw_send_page(&mut self) {
        let m = &self.m;
        let retained = Self::bw_held(&self.m, &self.history, &self.stop, &self.last[0]);
        let bg = &mut self.azr.bw_bg;
        bg.newest = bg.newest.take().filter(|j| j.key.page(m, retained));
        let Some(key) = bg.newest.as_ref().map(|j| j.key.clone()) else { return };
        if let Some(i) = bg.done.iter().position(|f| f.key == key) {
            bg.newest = None;
            self.azr.bw_t = self.now;
            self.bw_show(i);
            return;
        }
        if bg.out_is(&key) {
            (bg.newest, bg.page) = (None, true);
            return;
        }
        let throttled = bg.shown && self.now - self.azr.bw_t < 0.5;
        if throttled || bg.worker.as_ref().is_some_and(Worker::busy) {
            return;
        }
        let Some(job) = bg.newest.take() else { return };
        bg.newest = bg.send(job, true);
        if bg.newest.is_none() {
            self.azr.bw_t = self.now;
        }
    }

    /// Every step: a fold of settings no longer the model's stops, the fold that is done is kept (and
    /// shown when the page waits for it and it is still the page's), the next fold a query waits for goes out, and
    /// then the page's newest.
    pub(in crate::ui) fn bw_poll(&mut self) {
        let m = &self.m;
        let retained = Self::bw_held(&self.m, &self.history, &self.stop, &self.last[0]);
        let bg = &mut self.azr.bw_bg;
        bg.cancel_if(|k| !k.current(m, retained));
        bg.asked.retain(|k| k.current(m, retained));
        if let Some(worker) = bg.worker.as_mut() {
            match worker.poll() {
                Ok(done) => {
                    let page = std::mem::take(&mut bg.page);
                    bg.out = None;
                    self.bw_take(done, page);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    (bg.worker, bg.out, bg.page) = (None, None, false);
                }
            }
        }
        self.azr.bw_bg.send_asked();
        self.bw_send_page();
    }

    /// A fold the thread finished: kept among the last `KEPT` when it was not cancelled and its settings are still the
    /// model's, and shown when the page waited for it (`updating` while a newer record's fold is out or waits). After the
    /// page's fold gave way, a query's fold of the page's source and settings is shown too, also when a newer record
    /// came meanwhile: so a polling client cannot keep the page from showing a result in RUN.
    fn bw_take(&mut self, done: Done, page: bool) {
        let Ok(out) = done.out else { return };
        let retained = Self::bw_held(&self.m, &self.history, &self.stop, &self.last[0]);
        if !done.key.current(&self.m, retained) {
            return;
        }
        let bg = &mut self.azr.bw_bg;
        // a query's fold of the record the page waits for is the page's too
        let newest = bg.newest.as_ref().is_some_and(|j| j.key == done.key);
        if newest {
            bg.newest = None;
        }
        let shown = (page || newest || bg.yielded) && done.key.page(&self.m, retained);
        let done_list = &mut bg.done;
        done_list.retain(|f| f.key != done.key);
        if done_list.len() >= KEPT {
            done_list.remove(0);
        }
        done_list.push(Folded { key: done.key, n: done.n, out });
        let last = done_list.len() - 1;
        if shown {
            self.bw_show(last);
        }
    }

    /// The finished fold `i` on the page.
    fn bw_show(&mut self, i: usize) {
        let azr = &mut self.azr;
        (azr.bw_bg.shown, azr.bw_bg.yielded) = (true, false);
        let f = &azr.bw_bg.done[i];
        let c = match f.key.src {
            WaveId::Ch(c) => c,
            WaveId::Ref(i) => i,
        };
        match &f.out {
            Some(r) => {
                azr.bw_info = format!(
                    "{} at {}, {} points, picture step {}",
                    si(r.frequency_hz, "Hz"),
                    si_short(1.0 / f.key.dt, "Sa/s"),
                    fmt_count(f.n as f64),
                    si(r.picture_step, "s")
                );
                azr.bw = Some(r.response.clone());
            }
            None => {
                azr.bw = None;
                azr.bw_info = format!("CH{}: no periodic edge found (square wave from a pulse generator?)", c + 1);
            }
        }
    }
}

#[cfg(test)]
impl Ui {
    /// Waits for the fold that is out and takes it (tests: the thread's pace is not theirs).
    pub(crate) fn bw_settle(&mut self) {
        if let Some(worker) = self.azr.bw_bg.worker.as_mut().filter(|w| w.busy()) {
            worker.wait_ready().expect("the bandwidth fold ends");
        }
        self.bw_poll();
    }

    /// The frame loop's poll of the folds (`POLLS`), for the tests outside the screen.
    pub(crate) fn bw_poll_test(&mut self) {
        self.bw_poll();
    }

    /// Whether the fold out now is told to stop, asked later (the worker may have finished it meanwhile).
    pub(crate) fn bw_out_stop(&self) -> impl Fn() -> bool {
        let stop = self.azr.bw_bg.out.as_ref().map(|(_, stop)| stop.clone()).expect("a fold out");
        move || stop.load(Ordering::Relaxed)
    }

    /// The folds sent to the worker so far.
    pub(crate) fn bw_folds_sent(&self) -> usize {
        self.azr.bw_bg.sent
    }

    /// A record of `n` points of a square wave of `period` points on CH1, its hardware frame at 1 GSa/s, as the newest;
    /// the rise time a fold of it gives with the test's settings.
    pub(crate) fn bw_load_square(&mut self, n: usize, period: f64) -> f64 {
        let v = super::tests::square(n, period);
        self.last[0] = Some(super::tests::record(super::tests::square(2000, 50.7), 1e-9, Some((v, 1e-9))));
        self.bw_rise_of(n, period)
    }

    /// The rise time a fold of that square wave gives with the test's settings.
    pub(crate) fn bw_rise_of(&self, n: usize, period: f64) -> f64 {
        let v = super::tests::square(n, period);
        let m = bandwidth::measure(&v, 1e-9, self.m.bw_hint, self.m.bw_bins, || false).expect("not cancelled");
        m.expect("an edge").response.rise
    }

    /// The samples handed to a measurement on this thread (the frame loop in a test) since the last call.
    pub(crate) fn bw_frame_samples() -> usize {
        TOUCHED.with(|t| t.replace((0, 0)).0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{record, square};
    use super::*;

    fn manual(ui: &mut Ui) -> (std::sync::mpsc::Receiver<Job>, std::sync::mpsc::SyncSender<Done>) {
        let (worker, jobs, results) = Worker::manual();
        ui.azr.bw_bg.worker = Some(worker);
        (jobs, results)
    }

    /// A 10M-point record goes to the thread as the frame's `Arc`: the frame loop measures nothing and copies no
    /// sample.
    #[test]
    fn a_deep_record_is_folded_off_the_frame_loop() {
        let mut ui = crate::ui::testkit::demo_ui();
        let (jobs, _results) = manual(&mut ui);
        let rec = record(square(2000, 50.7), 1e-9, Some((vec![0.0; 10_000_000], 1e-9)));
        let frame = &rec.raw.as_ref().unwrap().frame;
        TOUCHED.with(|t| t.set((0, 0)));
        ui.bw_update(&rec);
        let job = jobs.try_recv().expect("the record went to the thread");
        let Samples::Record(MeasSrc::Frame(f, 0, 0, 10_000_000)) = &job.src else { panic!("not the frame") };
        assert!(Arc::ptr_eq(f, frame) && job.key == ui.bw_key(&rec, 0) && job.key.dt == 1e-9);
        // a record that comes while the fold is out waits as the page's newest
        ui.now += 1.0;
        ui.bw_update(&rec);
        assert!(jobs.try_recv().is_err() && ui.azr.bw_bg.busy());
        assert_eq!(TOUCHED.with(std::cell::Cell::get), (0, 0), "no measurement on the frame loop");
        assert!(ui.azr.bw.is_none());
    }

    /// The fold of the thread is the one the frame loop made; while the next is out the last one stays shown
    /// (`updating`), a fold of settings no longer in force stops at its first checkpoint and is dropped, and a setting
    /// of the test does the same.
    #[test]
    fn a_stale_fold_is_dropped_and_the_last_one_stays() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let frame = square(8192, 37.3);
        let rec = record(square(2000, 50.7), 1e-9, Some((frame.clone(), 1e-9)));
        let inline = bandwidth::measure(&frame, 1e-9, 0.0, 500, || false).unwrap().unwrap().response;
        ui.bw_update(&rec);
        results.send(run(jobs.try_recv().unwrap())).unwrap();
        ui.bw_poll();
        let rise = |ui: &Ui| ui.azr.bw.as_ref().map(|r| (r.rise.to_bits(), r.edge_at));
        assert_eq!(rise(&ui), Some((inline.rise.to_bits(), inline.edge_at)));
        assert_eq!(ui.azr.bw_info, "26.8 MHz at 1 GSa/s, 8.19k points, picture step 74.6 ps");
        // the same record again: its fold is there, the page takes it without another
        ui.now += 1.0;
        ui.bw_update(&rec);
        assert!(jobs.try_recv().is_err() && ui.bw_folds_sent() == 1);
        // a new record: throttled within half a second, then its fold goes out with the last result shown
        let rec = record(square(2000, 50.7), 1e-9, Some((frame.clone(), 1e-9)));
        ui.now += 0.4;
        ui.bw_update(&rec);
        assert!(jobs.try_recv().is_err());
        ui.now += 0.2;
        ui.bw_update(&rec);
        let job = jobs.try_recv().unwrap();
        assert!(ui.azr.bw_bg.busy() && rise(&ui).is_some(), "updating");
        // the hardware settings moved meanwhile: the fold out stops at its first checkpoint and is dropped
        ui.m.hw_stamp += 1;
        ui.bw_poll();
        assert!(job.stop.load(Ordering::Relaxed) && !ui.azr.bw_bg.busy());
        let mut stale = Done { key: job.key.clone(), n: 8192, out: Ok(None) };
        assert_eq!(run(job).out, Err(Cancelled), "stopped at its first checkpoint");
        let mut fake = bandwidth::measure(&frame, 1e-9, 0.0, 500, || false).unwrap().unwrap();
        fake.response.rise = 1.0;
        stale.out = Ok(Some(fake));
        results.send(stale).unwrap();
        ui.bw_poll();
        assert_eq!(rise(&ui), Some((inline.rise.to_bits(), inline.edge_at)));
        assert!(ui.azr.bw_bg.done.iter().all(|f| f.out.as_ref().is_none_or(|m| m.response.rise != 1.0)));
        // a setting of the test while a fold is out: it stops, and the page starts again
        ui.now += 1.0;
        ui.bw_update(&rec);
        let job = jobs.try_recv().unwrap();
        ui.adjust(Item::BwBins, 1);
        assert!(job.stop.load(Ordering::Relaxed));
        results.send(run(job)).unwrap();
        ui.bw_poll();
        assert!(ui.azr.bw.is_none() && !ui.azr.bw_bg.busy());
    }

    /// The rise time a fold of `v` at 1 GSa/s gives with the page's settings, and the one the page shows.
    fn rise_of(v: &[f32]) -> f64 {
        bandwidth::measure(v, 1e-9, 0.0, 500, || false).unwrap().unwrap().response.rise
    }

    fn shown_rise(ui: &Ui) -> Option<f64> {
        ui.azr.bw.as_ref().map(|r| r.rise)
    }

    /// A horizontal change while stopped must not cancel the fold of the retained capture.
    #[test]
    fn stopped_bandwidth_fold_survives_horizontal_scale() {
        for earlier in [false, true] {
            let shared: crate::board::HwShared = Default::default();
            let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
            ui.m.view = AView::Step;
            ui.m.run = RunState::Run;
            (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
            ui.step(0.05);
            let (jobs, results) = manual(&mut ui);
            if earlier {
                let a = square(8192, 37.3);
                let rec = record(square(2000, 50.7), 1e-9, Some((a.clone(), 1e-9)));
                ui.bw_update(&rec);
                results.send(run(jobs.try_recv().unwrap())).unwrap();
                ui.bw_poll();
                assert_eq!(shown_rise(&ui), Some(rise_of(&a)));
                ui.now += 1.0;
            }
            let b = square(2 * FACTS_SAMPLES, 61.1);
            let mut rec = record(square(2000, 50.7), 1e-9, Some((b.clone(), 1e-9)));
            Arc::get_mut(&mut rec.raw.as_mut().unwrap().frame).unwrap().acq = (1e9, 10_000_000);
            let frame = rec.raw.as_ref().unwrap().frame.clone();
            ui.last[0] = Some(rec.clone());
            ui.bw_update(&rec);
            let job = jobs.try_recv().expect("B in flight");
            ui.m.run = RunState::Stop;
            ui.step(0.05);
            shared.lock().unwrap().final_ack = 1;
            ui.step(0.05);
            ui.step(0.05);
            assert!(ui.stop.final_until.is_none());
            assert!(ui.stop.ti_off.is_some());
            let stamp = ui.m.hw_stamp;
            let retained = |ui: &Ui| {
                assert!(Arc::ptr_eq(&ui.stop.raw.as_ref().unwrap().raw.as_ref().unwrap().frame, &frame));
            };
            retained(&ui);
            ui.adjust(Item::HScale, -1);
            ui.step(0.05);
            assert_ne!(ui.m.hw_stamp, stamp, "new requested settings");
            let replay = |envelope, seq| crate::board::Frame {
                seq,
                dt: 2e-9,
                fixed_ti: Some(1000.0),
                envelope,
                acq: (1e9, 10_000_000),
                ch: [square(2000, 23.7), Vec::new(), Vec::new(), Vec::new()],
                ..Default::default()
            };
            assert!(shared.lock().unwrap().keep_replay(replay(false, 2)));
            ui.step(0.05);
            retained(&ui);
            assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, 2);
            assert!(!job.stop.load(Ordering::Relaxed), "the raw view must not cancel B");
            assert!(ui.azr.bw_bg.busy());
            let (samples, dt) = ui.bw_samples(WaveId::Ch(0)).unwrap();
            assert_eq!(samples, b.as_slice());
            assert_eq!(dt, 1e-9);
            results.send(run(job)).unwrap();
            ui.step(0.05);
            assert_eq!(shown_rise(&ui), Some(rise_of(&b)), "B is still measurable in the raw view");
            let fact = ui.bw_fact(WaveId::Ch(0)).expect("the same retained fold");
            assert_eq!(fact.map(|r| r.rise), Some(rise_of(&b)));
            assert_eq!(ui.fact_bandwidth("RISE", &[WaveId::Ch(0)]), Ok(rise_of(&b)));
            assert!(ui.azr.bw_info.contains(&si_short(1e9, "Sa/s")));
            assert!(ui.azr.bw_info.contains(&fmt_count(b.len() as f64)));
            ui.adjust(Item::HScale, 1);
            ui.step(0.05);
            assert!(shared.lock().unwrap().keep_replay(replay(true, 3)));
            ui.step(0.05);
            retained(&ui);
            assert!(Arc::ptr_eq(&ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame, &frame));
            assert_eq!(shown_rise(&ui), Some(rise_of(&b)));
            assert_eq!(ui.fact_bandwidth("RISE", &[WaveId::Ch(0)]), Ok(rise_of(&b)));
            assert!(!ui.azr.bw_bg.busy());
            for _ in 0..20 {
                ui.step(0.05);
            }
            assert!(jobs.try_recv().is_err());
            assert_eq!(ui.bw_folds_sent(), if earlier { 2 } else { 1 });
        }
    }

    /// A Hardware source stopped on `shown`, with `kept` as the record the STOP retains.
    fn stopped_on(shown: &Record, kept: &Record) -> Ui {
        let mut ui = Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
        ui.m.run = RunState::Stop;
        (ui.last[0], ui.stop.raw) = (Some(shown.clone()), Some(kept.clone()));
        ui
    }

    fn pairs(period: f64) -> Record {
        let mut rec = record(square(2000, 50.7), 1e-9, Some((square(8192, period), 1e-9)));
        Arc::get_mut(&mut rec.raw.as_mut().unwrap().frame).unwrap().envelope = true;
        rec
    }

    #[test]
    fn a_reduced_transfer_is_not_a_native_window() {
        let mut rec = record(square(2000, 50.7), 1e-9, Some((square(8192, 37.3), 1e-9)));
        let f = Arc::get_mut(&mut rec.raw.as_mut().unwrap().frame).unwrap();
        f.nominal_ti = Some(-12.0);
        f.acq = (1e9, 100_000);
        assert!(f.native_samples(), "the trigger can be outside an uncompressed window");
        f.acq.0 *= 4.0;
        rec.input = crate::wave::SampleKind::Processed;
        let mut ui = stopped_on(&rec, &rec);
        assert!(ui.raw_info(0).is_none());
        assert!(ui.raw_volts(0).is_none());
        assert!(ui.measurement_channel_samples(&rec, 0).is_none());
        assert!(matches!(ui.bw_fact(WaveId::Ch(0)), Ok(None)));
        ui.bw_update(&rec);
        assert!(ui.azr.bw_bg.newest.is_none() && ui.azr.bw_bg.out.is_none());
        assert!(ui.azr.bw_info.contains("no native sample timing"));
    }

    /// Min/max pairs are no captured samples: a retained frame of them is not folded in place of the shown record, and
    /// a fold of a shown one does not outlast its settings.
    #[test]
    fn stopped_bandwidth_does_not_retain_min_max_pairs() {
        let b = square(8192, 61.1);
        let shown = record(square(2000, 50.7), 1e-9, Some((b.clone(), 1e-9)));
        let ui = stopped_on(&shown, &pairs(37.3));
        assert_eq!(ui.bw_samples(WaveId::Ch(0)).unwrap().0, b.as_slice());

        let rec = pairs(37.3);
        let mut ui = stopped_on(&rec, &rec);
        let key = ui.bw_key(&rec, 0);
        ui.m.hw_stamp += 1;
        assert!(!key.current(&ui.m, ui.last[0].as_ref()));
    }

    /// From the moment of RUN the stopped capture is neither folded nor kept current, before a step has dropped it.
    #[test]
    fn running_bandwidth_does_not_retain_the_stopped_capture() {
        let (a, b) = (square(8192, 37.3), square(8192, 61.1));
        let kept = record(square(2000, 50.7), 1e-9, Some((a.clone(), 1e-9)));
        let shown = record(square(2000, 50.7), 1e-9, Some((b.clone(), 1e-9)));
        let mut ui = stopped_on(&shown, &kept);
        let key = ui.bw_key(&shown, 0);
        assert_eq!(ui.bw_samples(WaveId::Ch(0)).unwrap().0, a.as_slice());
        ui.m.run = RunState::Run;
        ui.m.hw_stamp += 1;
        assert_eq!(ui.bw_samples(WaveId::Ch(0)).unwrap().0, b.as_slice());
        assert!(!key.current(&ui.m, ui.stop.raw.as_ref()));
    }

    /// Record A is out, B comes meanwhile, A finishes and no record follows (STOP, end of Single): B goes out once the
    /// thread is free, A stays shown as `updating` until then, and the page then shows B.
    #[test]
    fn the_newest_record_is_folded_when_no_record_follows() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (a, b) = (square(8192, 37.3), square(8192, 61.1));
        let (rise_a, rise_b) = (rise_of(&a), rise_of(&b));
        assert!((rise_a - rise_b).abs() > 0.1 * rise_a, "{rise_a} {rise_b}");
        ui.bw_update(&record(square(2000, 50.7), 1e-9, Some((a, 1e-9))));
        let job_a = jobs.try_recv().unwrap();
        ui.now += 0.1;
        let rec_b = record(square(2000, 50.7), 1e-9, Some((b, 1e-9)));
        ui.bw_update(&rec_b);
        assert!(jobs.try_recv().is_err(), "the thread is busy");
        results.send(run(job_a)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_a));
        assert!(ui.azr.bw_bg.busy(), "A is shown as updating: B waits");
        let mut job_b = None;
        for _ in 0..20 {
            ui.now += 0.05;
            ui.bw_poll();
            if let Ok(job) = jobs.try_recv() {
                assert!(job_b.is_none(), "one fold of B");
                job_b = Some(job);
            }
        }
        let job_b = job_b.expect("B went out without another record");
        assert!(job_b.key == ui.bw_key(&rec_b, 0));
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_b));
        assert!(!ui.azr.bw_bg.busy());
        // the same record again (STOP): its fold is there, no other
        ui.now += 1.0;
        ui.bw_update(&rec_b);
        ui.bw_poll();
        assert!(jobs.try_recv().is_err() && ui.bw_folds_sent() == 2);
    }

    /// B comes within half a second of A's fold while the thread is free: it waits for the cadence, then goes out
    /// without another record, and the page shows B. Screen records (no frame) of the same settings: A's result is
    /// never taken for B.
    #[test]
    fn a_record_within_the_cadence_waits_and_goes_out_after_it() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (a, b) = (square(4000, 37.3), square(4000, 61.1));
        let (rise_a, rise_b) = (rise_of(&a), rise_of(&b));
        ui.bw_update(&record(a, 1e-9, None));
        let job_a = jobs.try_recv().unwrap();
        results.send(run(job_a)).unwrap();
        ui.now += 0.1;
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_a));
        ui.now += 0.1;
        ui.bw_update(&record(b, 1e-9, None));
        assert!(jobs.try_recv().is_err() && ui.azr.bw_bg.busy(), "throttled, B waits");
        ui.now += 0.2;
        ui.bw_poll();
        assert!(jobs.try_recv().is_err(), "still within half a second");
        ui.now += 0.2;
        ui.bw_poll();
        let job_b = jobs.try_recv().expect("B went out after the cadence");
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_b));
        assert!(!ui.azr.bw_bg.busy());
    }

    /// A result without an edge keeps the cadence too: the next record waits half a second.
    #[test]
    fn a_record_without_an_edge_keeps_the_cadence() {
        let mut ui = crate::ui::testkit::demo_ui();
        let (jobs, results) = manual(&mut ui);
        ui.bw_update(&record(vec![0.0; 4000], 1e-9, None));
        results.send(run(jobs.try_recv().unwrap())).unwrap();
        ui.bw_poll();
        assert!(ui.azr.bw.is_none() && ui.azr.bw_bg.shown, "{}", ui.azr.bw_info);
        ui.now += 0.1;
        ui.bw_update(&record(vec![0.0; 4000], 1e-9, None));
        assert!(jobs.try_recv().is_err(), "throttled after a result without an edge");
        ui.now += 0.5;
        ui.bw_poll();
        assert!(jobs.try_recv().is_ok());
    }

    #[test]
    fn switching_the_page_source_keeps_the_fold_a_query_waits_for() {
        for through_settings in [true, false] {
            let (mut scpi, mut ui, canvas) = crate::ui::testkit::scpi_session();
            (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
            let (jobs, results) = manual(&mut ui);
            let want = ui.bw_load_square(1 << 17, 37.3);
            let rec = ui.last[0].take().unwrap();
            ui.bw_update(&rec);
            let job = jobs.try_recv().expect("the page's CH1 fold");
            ui.last[0] = Some(rec);
            let mut query = crate::scpi::Program::new(":BANDwidth:ITEM? RISE,CHANnel1");
            assert!(scpi.poll_program(&mut ui, &canvas, &mut query).is_none());
            assert!(query.parked());

            let short = record(Vec::new(), 1e-9, None);
            if through_settings {
                ui.adjust(Item::BwSrc, 1);
            } else {
                ui.m.bw_src = 1;
                ui.bw_update(&short);
            }
            assert_eq!(ui.m.bw_src, 1);
            assert!(!job.stop.load(Ordering::Relaxed), "through settings: {through_settings}");
            assert!(ui.bw_pending(&job.key));
            assert!(!ui.azr.bw_bg.busy(), "CH2 has no fold to show");

            results.send(run(job)).unwrap();
            ui.bw_poll();
            let answer = scpi.poll_program(&mut ui, &canvas, &mut query).expect("the original CH1 fold answers");
            let rise: f64 = std::str::from_utf8(&answer).unwrap().trim().parse().unwrap();
            assert!((rise / want - 1.0).abs() < 1e-5, "{rise} vs {want}");
            assert!(ui.azr.bw.is_none());
            assert_eq!(ui.bw_folds_sent(), 1);
        }
    }

    #[test]
    fn switching_the_page_source_cancels_a_page_only_fold() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.bw_src = 0;
        let (jobs, _results) = manual(&mut ui);
        let rec = record(square(2000, 50.7), 1e-9, Some((square(8192, 37.3), 1e-9)));
        ui.bw_update(&rec);
        let job = jobs.try_recv().expect("the page's CH1 fold");
        ui.adjust(Item::BwSrc, 1);
        assert!(job.stop.load(Ordering::Relaxed));
        assert!(!ui.bw_pending(&job.key));
    }

    /// Break it catches: a query that waits for the page's fold of another record and then for its own (on the unit
    /// two folds of a deep record did not fit into the query's 3 s). The page's fold of A stops at its next
    /// checkpoint, the query's fold of B goes out as soon as the thread is free and is shown meanwhile (the page's
    /// source and settings), and A goes out again after it, so the page still settles on its record (STOP: no record
    /// follows).
    #[test]
    fn a_query_goes_before_the_pages_fold_of_another_record() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (a, b) = (square(8192, 37.3), square(8192, 61.1));
        let rec_a = record(square(2000, 50.7), 1e-9, Some((a.clone(), 1e-9)));
        let rec_b = record(square(2000, 50.7), 1e-9, Some((b.clone(), 1e-9)));
        let (key_a, key_b) = (ui.bw_key(&rec_a, 0), ui.bw_key(&rec_b, 0));
        ui.bw_update(&rec_a);
        let job_a = jobs.try_recv().expect("the page's fold of A");
        ui.bw_ask(key_b.clone());
        assert!(job_a.stop.load(Ordering::Relaxed), "the page's fold gives way");
        assert!(ui.bw_pending(&key_b) && !ui.bw_pending(&key_a) && ui.azr.bw_bg.busy());
        assert!(jobs.try_recv().is_err(), "the thread is still busy until A stops");
        results.send(run(job_a)).unwrap();
        ui.bw_poll();
        let job_b = jobs.try_recv().expect("the query's fold goes out next");
        assert!(job_b.key == key_b && ui.azr.bw.is_none() && ui.azr.bw_bg.busy(), "A waits, the page is updating");
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert!(shown_rise(&ui) == Some(rise_of(&b)) && ui.azr.bw_bg.busy(), "B shown, A waits for the cadence");
        ui.now += 0.5;
        ui.bw_poll();
        let job_a = jobs.try_recv().expect("A goes out again without another record");
        assert!(job_a.key == key_a && !ui.bw_pending(&key_b));
        assert!(ui
            .azr
            .bw_bg
            .done
            .iter()
            .any(|f| f.key == key_b && f.out.as_ref().unwrap().response.rise == rise_of(&b)));
        results.send(run(job_a)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&a)));
        assert!(!ui.azr.bw_bg.busy() && ui.bw_folds_sent() == 3);
    }

    /// Break it catches: a fold done twice, or one stopped that a query waits for. A query of the record whose fold
    /// the page has out waits for that fold; a query of the page's newest record while the page's fold of an older
    /// one is out stops that one, and the page takes the query's fold: two folds, both shown or answered.
    #[test]
    fn the_page_and_a_query_share_the_fold_of_one_record() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (a, b) = (square(8192, 37.3), square(8192, 61.1));
        let rec_a = record(square(2000, 50.7), 1e-9, Some((a.clone(), 1e-9)));
        let rec_b = record(square(2000, 50.7), 1e-9, Some((b.clone(), 1e-9)));
        let (key_a, key_b) = (ui.bw_key(&rec_a, 0), ui.bw_key(&rec_b, 0));
        // the query asks the record whose fold is out: no other fold, nothing stopped
        ui.bw_update(&rec_a);
        let job_a = jobs.try_recv().unwrap();
        ui.bw_ask(key_a.clone());
        assert!(!job_a.stop.load(Ordering::Relaxed) && ui.bw_pending(&key_a) && jobs.try_recv().is_err());
        results.send(run(job_a)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&a)));
        assert!(!ui.bw_pending(&key_a) && ui.bw_folds_sent() == 1);
        // RUN: the page's fold of C is out, B came after it and is the page's newest when a query of B comes
        let c = square(8192, 45.9);
        let rec_c = record(square(2000, 50.7), 1e-9, Some((c, 1e-9)));
        ui.now += 1.0;
        ui.bw_update(&rec_c);
        let job_c = jobs.try_recv().expect("the page's fold of C");
        ui.bw_update(&rec_b);
        ui.bw_ask(key_b.clone());
        assert!(job_c.stop.load(Ordering::Relaxed), "C gives way to the query");
        results.send(run(job_c)).unwrap();
        ui.bw_poll();
        let job_b = jobs.try_recv().expect("B goes out once, for the query and the page");
        assert!(job_b.key == key_b && ui.azr.bw_bg.page, "the page waits for the query's fold");
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&b)));
        assert!(!ui.bw_pending(&key_b) && !ui.azr.bw_bg.busy() && ui.bw_folds_sent() == 3);
        ui.now += 1.0;
        ui.bw_poll();
        assert!(jobs.try_recv().is_err(), "C, older than B, does not go out again");
    }

    /// Break it catches: a fold a query waits for, stopped for a second query of another record, so the first query
    /// waits for two folds. Query 1 waits for the page's fold of A; query 2 then asks for X: A goes on, X waits.
    #[test]
    fn a_fold_a_query_waits_for_never_gives_way_to_another_query() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (a, x) = (square(8192, 37.3), square(8192, 61.1));
        let rec_a = record(square(2000, 50.7), 1e-9, Some((a.clone(), 1e-9)));
        let rec_x = record(square(2000, 50.7), 1e-9, Some((x.clone(), 1e-9)));
        let (key_a, key_x) = (ui.bw_key(&rec_a, 0), ui.bw_key(&rec_x, 0));
        ui.bw_update(&rec_a);
        let job_a = jobs.try_recv().expect("the page's fold of A");
        ui.bw_ask(key_a.clone());
        ui.bw_ask(key_x.clone());
        assert!(!job_a.stop.load(Ordering::Relaxed), "query 1 waits for A");
        assert!(ui.bw_pending(&key_a) && ui.bw_pending(&key_x) && jobs.try_recv().is_err());
        results.send(run(job_a)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&a)));
        let job_x = jobs.try_recv().expect("X goes out next");
        assert!(job_x.key == key_x && !ui.bw_pending(&key_a) && ui.bw_folds_sent() == 2);
    }

    /// Break it catches: the same as above when the page took over query 1's fold of B (B is the page's newest record).
    #[test]
    fn a_query_fold_the_page_took_over_never_gives_way_to_another_query() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (b, x) = (square(8192, 37.3), square(8192, 61.1));
        let rec_b = record(square(2000, 50.7), 1e-9, Some((b.clone(), 1e-9)));
        let rec_x = record(square(2000, 50.7), 1e-9, Some((x.clone(), 1e-9)));
        let (key_b, key_x) = (ui.bw_key(&rec_b, 0), ui.bw_key(&rec_x, 0));
        ui.bw_ask(key_b.clone());
        let job_b = jobs.try_recv().expect("query 1's fold of B");
        ui.bw_update(&rec_b);
        assert!(ui.azr.bw_bg.page, "the page takes the query's fold");
        ui.bw_ask(key_x.clone());
        assert!(!job_b.stop.load(Ordering::Relaxed), "query 1 waits for B");
        assert!(ui.bw_pending(&key_b) && ui.bw_pending(&key_x) && jobs.try_recv().is_err());
        results.send(run(job_b)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&b)));
        let job_x = jobs.try_recv().expect("X goes out next");
        assert!(job_x.key == key_x && !ui.bw_pending(&key_b) && ui.bw_folds_sent() == 2);
    }

    /// Break it catches: the page starving in RUN under a polling client. The page's fold of P gives way to a query of
    /// R1, and R2 comes before the stopped fold returns: the query's fold of R1 (the page's source and settings) is
    /// shown on the page, and R2 waits as its newest.
    #[test]
    fn the_page_shows_the_query_fold_it_gave_way_to() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let (p, r1, r2) = (square(8192, 37.3), square(8192, 61.1), square(8192, 45.9));
        let rec_p = record(square(2000, 50.7), 1e-9, Some((p, 1e-9)));
        let rec_1 = record(square(2000, 50.7), 1e-9, Some((r1.clone(), 1e-9)));
        let rec_2 = record(square(2000, 50.7), 1e-9, Some((r2.clone(), 1e-9)));
        ui.bw_update(&rec_p);
        let job_p = jobs.try_recv().expect("the page's fold of P");
        ui.now += 0.2;
        ui.bw_update(&rec_1);
        ui.bw_ask(ui.bw_key(&rec_1, 0));
        assert!(job_p.stop.load(Ordering::Relaxed), "P gives way to the query");
        ui.now += 0.2;
        ui.bw_update(&rec_2);
        results.send(run(job_p)).unwrap();
        ui.bw_poll();
        let job_1 = jobs.try_recv().expect("the query's fold of R1");
        results.send(run(job_1)).unwrap();
        ui.now += 0.2;
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&r1)), "the page shows the query's fold");
        let job_2 = jobs.try_recv().expect("R2 goes out next");
        results.send(run(job_2)).unwrap();
        ui.bw_poll();
        assert_eq!(shown_rise(&ui), Some(rise_of(&r2)));
        assert!(!ui.azr.bw_bg.busy());
    }

    /// The facts never measure more than their bound on the frame loop: a deep record is read from a fold of the same
    /// frame and settings without touching a sample, else it is a fold to come (`Err`); a record within the bound is
    /// measured here, within `FACTS_CHECKS`.
    #[test]
    fn the_facts_stay_within_their_bound_on_the_frame_loop() {
        let mut ui = crate::ui::testkit::demo_ui();
        (ui.m.bw_src, ui.m.bw_hint, ui.m.bw_bins) = (0, 0.0, 500);
        let (jobs, results) = manual(&mut ui);
        let fact = |ui: &Ui| {
            TOUCHED.with(|t| t.set((0, 0)));
            let fact = ui.bw_fact(WaveId::Ch(0)).map(|r| r.map(|r| r.rise));
            (fact, TOUCHED.with(std::cell::Cell::get))
        };
        // 10M points, no fold of them: one to come, nothing measured
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((vec![0.0; 10_000_000], 1e-9))));
        let key = ui.bw_key(ui.last[0].as_ref().unwrap(), 0);
        let (rise, seen) = fact(&ui);
        assert!(rise.is_err_and(|k| k == key) && seen == (0, 0), "{seen:?}");
        // its fold, done on the worker: read from it
        ui.bw_ask(key.clone());
        let job = jobs.try_recv().unwrap();
        assert!(ui.bw_pending(&key) && job.key == key);
        let small = bandwidth::measure(&square(8192, 37.3), 1e-9, 0.0, 500, || false).unwrap();
        let page = small.as_ref().unwrap().response.rise;
        results.send(Done { key, n: 10_000_000, out: Ok(small) }).unwrap();
        ui.bw_poll();
        let (rise, seen) = fact(&ui);
        assert!(rise == Ok(Some(page)) && seen == (0, 0), "{seen:?}");
        // the same frame under other hardware settings, or another frame: not that fold
        ui.m.hw_stamp += 1;
        assert!(fact(&ui).0.is_err() && fact(&ui).1 == (0, 0));
        ui.m.hw_stamp -= 1;
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((vec![0.0; 10_000_000], 1e-9))));
        assert!(fact(&ui).0.is_err() && fact(&ui).1 == (0, 0));
        // at the bound: measured here, as many samples as the record has and within the checkpoints
        let edge = square(FACTS_SAMPLES, 37.3);
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((edge.clone(), 1e-9))));
        let (rise, (samples, checks)) = fact(&ui);
        let want = bandwidth::measure(&edge, 1e-9, 0.0, 500, || false).unwrap().unwrap().response.rise;
        assert_eq!(rise, Ok(Some(want)));
        assert!(samples == FACTS_SAMPLES && checks <= FACTS_CHECKS, "{samples} samples, {checks} checks");
        // one sample more: a fold to come, nothing measured
        ui.last[0] = Some(record(square(2000, 50.7), 1e-9, Some((square(FACTS_SAMPLES + 1, 37.3), 1e-9))));
        assert!(fact(&ui).0.is_err() && fact(&ui).1 == (0, 0));
    }
}
