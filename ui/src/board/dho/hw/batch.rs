// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! One batch of the acquisition thread after its read (docs/protocols/acquisition-start.md): the LA read, the raw reads
//! of the newest frame (live compression, the deep measurements' window), the units' readings, the hardware average,
//! arming ahead, the frames left out (issue #5, #220) and the queue. The state between batches is here too. A change
//! of what a batch delivers goes here.

use super::decode::{codes_into, decode, decode_into, decode_with, la_record, POOL};
use super::plan::{
    deep_raw_settings, edge_check, flow_on, frame0_check_wanted, frame0_drop, frame0_left_out, frame1_left_out,
    frame1_left_out_unseen, frame1_off_trigger, judged_as, prearm_compressed, prearm_keeps_replay, prearm_on,
    read_points, steady_most, steady_size, Edge, FIRST_LEFT_MAX_S, FRAME1_CHECK_MAX,
};
use super::settings::raw_newest;
use super::slow::Io;
use super::units::{hw_status_on, mask_map, unit_key, UnitGuard};
use super::{execute, port, report, since};
use crate::board::pipe::counters;
use crate::board::{lock, Frame, QUEUE_MAX, QUEUE_SAMPLES};
use oos_hal::dho::boot::Clock;
use oos_hal::dho::bus::{Bus, DmaBuf};
use oos_hal::dho::hz;
use oos_hal::dho::seq::{self, Settings};
use std::sync::Arc;

/// The batches between passes of the loop: the read buffer, the raw second read, when the last raw reads were, the
/// settings of the last batch read and whether its record was left out as the first with new ones, the read-out
/// buffers made so far, the SINGLE stamp whose batch brought its frame, the batch read by
/// the previous pass, and this thread's share of the deposit work while it waits.
pub(super) struct BatchRun {
    /// the read buffer of the batches, kept (bus::DmaBuf)
    pub(super) dma: DmaBuf,
    /// the raw second read of the newest frame of a compressed batch (compress.rs)
    pub(super) raw_dma: DmaBuf,
    /// consecutive LA failures; stop optional reads after three until the next configuration
    pub(super) la_fails: u32,
    /// the last raw read of a deep record's screen window for the measurements (deepmeas.rs)
    deep_last: Option<u64>,
    /// the settings of the last batch read, the frame count aside (`first_of_settings`, `stands`)
    pub(super) read_with: Option<Settings>,
    first_left: bool,
    /// the stamp of the last batch read whole and the stops of armed ranges (`Armed::stops`) before it (the checks of
    /// ADR 0118, `stands`); None after a failed read or a configuration
    pub(super) stood: Option<(u64, u64)>,
    /// the last raw read of the newest frame of a live-compressed batch (compress.rs, at most one per RAW_PERIOD), and
    /// one due after the batch went to the deposit workers (`reads`)
    comp_last: Option<u64>,
    raw_after: bool,
    /// the bytes of that raw read taken before the prearm (`acq.flow`, `raw_before_prearm`), in `raw_dma`, decoded
    /// after the feed (`raw_after_feed`)
    raw_taken: bool,
    /// the raw read of the newest frame before the feed (`reads`, no deposit workers) failed: its ring stays unwritten
    raw_failed: bool,
    /// read-out buffers made so far: this one, and up to `POOL` in all lent to the deposit workers in batch mode
    pool_made: usize,
    /// the SINGLE stamp whose batch brought its frame (`single_wants_more`)
    pub(super) single_done: Option<u64>,
    pub(super) single_wait: Option<(u64, u64)>,
    /// the batch read by the previous pass and nothing since, the record a STOP reads again (`Fresh`)
    pub(super) fresh: Option<Fresh>,
    /// this thread's share of the deposit work while it waits (drawpipe.rs)
    pub(super) helper: crate::board::pipe::Helper,
    /// the workers' admission of the batch just read (`plan::Armed::consumed`), for its feed
    pub(super) reserved: crate::board::pipe::Reservation,
    /// the pipeline's counters the batches (`take`, `queue`) and the failed captures (`Loop::capture_failed`) count
    /// into: `pipe::counters`, a test's own. Segments, roll and scan and the loop's queue discards count into
    /// `pipe::counters` still
    pub(super) counters: &'static crate::board::pipe::Counters,
    /// the stage clocks each batch read laps (READ, INTK) and adds its payload to (`Loop::batch_pass`):
    /// `stages::clocks`, a test's own
    pub(super) clocks: &'static crate::stages::Clocks,
}

/// A batch as read (`BatchRun::fresh`): settings, parameters, frames, newest frame read raw, stamp, and the number
/// (`Frame::seq`) the batch gave its newest frame (`take`: both of its ways end at it), None where it delivered no frame
/// of that record (`stop.rs`, `Frame::origin`).
pub(super) type Fresh = (Settings, hz::Params, u32, bool, u64, Option<u64>);

impl Default for BatchRun {
    fn default() -> BatchRun {
        BatchRun {
            dma: DmaBuf::new(),
            raw_dma: DmaBuf::new(),
            la_fails: 0,
            deep_last: None,
            read_with: None,
            first_left: false,
            stood: None,
            comp_last: None,
            raw_after: false,
            raw_taken: false,
            raw_failed: false,
            pool_made: 1,
            single_done: None,
            single_wait: None,
            fresh: None,
            helper: Default::default(),
            reserved: Default::default(),
            counters: counters(),
            clocks: crate::stages::clocks(),
        }
    }
}

/// What a batch changes of the loop's other state: the batch armed ahead, the hardware average, the learnt offsets of
/// the ADC cores, the last batch a STOP reads again (`stop.rs`) and the mask/zone unit's stall guard.
pub(super) struct Held<'a> {
    pub(super) armed: &'a mut super::plan::Armed,
    pub(super) avg: &'a mut Option<(oos_hal::dho::avg::Tracker, u64, u32)>,
    pub(super) cores: &'a mut crate::board::dho::cores::Cores,
    pub(super) guard: &'a mut UnitGuard,
}

type Reads = (Option<Vec<u16>>, Option<Frame>, crate::board::DeepWant);

impl BatchRun {
    /// The batch just read: `count` frames of the settings `b` configured as `p`, read in `batch_ms`.
    pub(super) fn take<P: port::Port>(
        &mut self,
        io: Io<'_, P::Bus, P::Stream, P::Clock>,
        lines: &mut P::Lines,
        batch: (&Settings, &hz::Params, u32, f32),
        next: &Settings,
        held: Held<'_>,
    ) {
        let Io { state, bar, c2h, clock, out, n: seq_n, stamp } = io;
        let Held { armed, avg, cores, guard } = held;
        // the stops before this batch's own prearm: one in it makes the next batch one after a change
        let stops = armed.stops;
        let (b, p, count, batch_ms) = (batch.0, *batch.1, batch.2, batch.3);
        guard.batch(false, false, unit_key(b, mask_map()));
        crate::board::policy::compress::note_batch_k(if raw_newest(b, &p) { b.compress } else { 1 });
        let after_feed = crate::board::pipe::workers().is_some();
        let (la_words, raw_frame, deep_want) =
            self.reads((state, bar, c2h), clock, out, (b, &p, count, after_feed), cores);
        unit_readings(state, bar, out, (b, &p, stamp), count, batch_ms);
        // hardware average: one frame, shown or not, the average cleared after a complete hold average
        let after = average(avg, (b, &p, count), self.dma.data(), bar);
        armed.took(b, &p, count, stamp);
        let fb = seq::frame_bytes(b, &p);
        // decode before taking the lock: the UI must not wait for 100 k-point conversions;
        // every recorded frame was read but those the caller left out unseen (`lead`: the read-out started after them,
        // `seq::unread_lead`; they are in no buffer, counted left out below); in average mode only the newest goes to
        // the screen
        let shown = match after {
            Some(a) if !a.show => 0,
            _ => count,
        };
        let lead = seq::unread_lead(b, count) as usize;
        let avail = (self.dma.data().len().checked_div(fb).unwrap_or(0) + lead).min(shown as usize);
        let newest = (count > 0 && avail as u32 == count).then_some(*seq_n + avail as u64);
        self.fresh = Some((b.clone(), p, count, raw_frame.is_some(), stamp, newest));
        self.counters.acquire(avail as u64);
        // sealed before the prearm: the successor's admission must not count the places no record filled
        self.reserved.seal(avail as u32);
        // the next batch records while this one is decoded (after the LA read, which needs this record);
        // not in average mode, where a clear may have to come first, and not where the deep measurements
        // read the newest frame raw (its ring must stay for the replay at STOP); a batch of the live compression only
        // with `acq.flow` and no raw read still due, and not once a STOP is asked (its hold reads this batch's newest
        // frame again)
        let compressed = self.arms_compressed_ahead((state, bar, c2h), clock, out, (b, &p, count), deep_want);
        if prearm_on() && avg.is_none() && !b.single && (prearm_keeps_replay(b, &p, deep_want) || compressed) {
            super::plan::prearm(Io { state, bar, c2h, clock, out, n: seq_n, stamp }, next, &p, armed);
        }
        // the newest record's place in the queue, funded with the batch (taken before the batch goes to the workers)
        let kept = self.reserved.retained();
        // batch mode (drawpipe.rs): the newest frame to the queue, the others with the buffer itself to the deposit
        // workers, the next batch read into a buffer they gave back. Their share is decided before a buffer is swapped
        // in: a batch with nothing for them (`Share::lends`) keeps its buffer and is not fed, its reservation goes back
        // unused (`Loop::batch_pass`). A batch the workers take goes to them whole or not at all: none of its frames goes
        // to the screen's queue but its newest (draw-pipeline plan, step 3c; the queue route is gone). Every batch they
        // take is funded before its read (`plan::admitting`), which keeps a buffer to swap in (its readers' place);
        // one read without (workers without a ledger) leaves their share out for want of a buffer
        let pipe = crate::board::pipe::workers().filter(|x| after.is_none() && avail > 1 && x.accepting());
        // the raw newest frame stands for the newest compressed one (same record)
        let raw_frame = raw_frame.filter(|_| avail as u32 == count);
        // frames left out by the acquisition's checks, and those the screen does not take (`queue` counts both)
        let mut left = Left::default();
        let f0_drop = after.is_none() && frame0_drop();
        let (judged, f0_left) = self.frame0((b, &p, (stamp, stops)), (avail, fb, lead), f0_drop);
        let (share, raw_frame) = match pipe {
            Some(x) => {
                let newest = *seq_n + avail as u64;
                let batch = (avail, fb, f0_left, lead, judged);
                (Some(self.share(x, (b, &p, stamp, newest), batch, raw_frame, (out, cores))), None)
            }
            None => (None, raw_frame),
        };
        let swap = pipe.zip(share.as_ref()).filter(|(_, s)| s.lends()).and_then(|(x, _)| self.swap_buffer(x));
        let mut frames: Vec<Frame> = match (pipe, share) {
            (Some(pipe), Some(mut s)) => {
                *seq_n += avail as u64;
                // frame 0 left out as on the path without batches (issue #5; unit 2026-11-16: the
                // one stray frame of 7,075 in batch mode was frame 0 of its batch), unless its edge
                // check kept it; a frame 1 off the trigger takes frame 0 with it (the workers take a
                // run of frames); frame 1 itself is counted here only when the workers hold it
                left.filtered = s.first + lead;
                if s.f1_off && avail > 2 {
                    frame1_left_out(frame1_left_out_unseen(judged, true));
                }
                if s.lends() && swap.is_none() {
                    // not funded: the share the workers would draw (the newest drawn by the screen instead) left out
                    left.no_buffer = s.end - s.first - s.admitted.is_some() as usize;
                    s.newest.drawn = false;
                }
                if let Some(next) = swap {
                    // the newest frame (avail - 1) has the number `seq_n`; the buffer starts after the unread frames
                    let at = (
                        s.first..s.end,
                        *seq_n + 1 - (avail - lead) as u64,
                        s.admitted.map(|g| ((avail - lead).saturating_sub(1), g)),
                    );
                    self.feed(pipe, next, (b, &p, stamp), fb, at);
                }
                // two frames: the newest is frame 1
                if avail == 2 && s.f1_off {
                    frame1_left_out(false);
                    left.filtered += 1;
                    Vec::new()
                } else {
                    vec![s.newest]
                }
            }
            _ => {
                // the frames the read left out are numbered as the others, and the buffer holds the rest
                *seq_n += lead as u64;
                let (all, l) = self.decoded(
                    (b, &p, stamp),
                    (avail - lead, fb, f0_left, f0_drop && lead == 0, judged),
                    after.is_some(),
                    raw_frame,
                    seq_n,
                    (out, cores),
                );
                left = Left { filtered: l.filtered + lead, ..l };
                all
            }
        };
        self.raw_after_feed((state, bar, c2h), clock, out, (b, &p, count), cores, frames.last_mut());
        left.filtered += self.first_of_settings(&mut frames, (b, &p), avail, after.is_some());
        self.stood = read_whole(count, avail, after.is_some()).then_some((stamp, stops));
        if after.is_some_and(|a| a.clear) {
            if let Err(e) = execute::<P>(&state.avg_clear_steps(), bar, None, c2h, lines, clock) {
                report(out, format!("average clear: {}", e));
            }
        }
        if let (Some(w), Some(f)) = (la_words, frames.last_mut()) {
            f.la = Some(la_record(w, b, &p));
        }
        // the newest frame becomes the record: its six full-frame readings (PR #8, `BasicStats`) here, off
        // the frame loop; the fast path folds the other frames itself
        if let Some(f) = frames.last_mut() {
            f.basic = std::array::from_fn(|c| crate::board::BasicStats::of(&f.ch[c]));
        }
        if b.single && !frames.is_empty() && lock(out).stamp == stamp {
            self.single_done = Some(stamp);
            self.single_wait = Some((stamp, clock.now_us()));
        }
        // what the screen was given of the batch, after every check above (the edge checks of frames 0 and 1
        // included), counted in the lock's trial with the screen's pictures so far
        let given = (left.given(avail) as u32, crate::stages::pictures().late_of());
        armed.read.trial_read(stamp, clock.now_us(), given);
        queue(out, (frames, kept), count, left, self.counters);
    }

    /// The batch just read, in the buffer `next` took the place of, to the workers `pipe`: the frames `range` of it,
    /// the number of its first frame and its newest frame with the view generation that admitted it.
    fn feed(
        &mut self,
        pipe: &dyn crate::board::pipe::Workers,
        next: DmaBuf,
        (b, p, stamp): (&Settings, &hz::Params, u64),
        fb: usize,
        (range, seq0, newest): (std::ops::Range<usize>, u64, Option<(usize, u64)>),
    ) {
        let full = std::mem::replace(&mut self.dma, next);
        let ((bs, ps), (cs, cp)) = ((b.clone(), *p), (b.clone(), *p));
        let codes: crate::board::pipe::CodesInto =
            Arc::new(move |c: &[u8], f: &mut Frame| codes_into(c, &cs, &cp, 0, f));
        pipe.feed(crate::board::pipe::Feed {
            raw: Box::new(full),
            fb,
            first: range.start,
            frames: range.end,
            stamp,
            seq0,
            newest,
            decode: Arc::new(move |c: &[u8], f: &mut Frame| decode_into(c, &bs, &ps, 0, f)),
            codes: Some(codes),
            pool: POOL,
            reservation: std::mem::take(&mut self.reserved),
        });
    }

    /// A buffer to read the next batch into while `x` have this one: one back from them, else one more while fewer
    /// than `POOL` are made; None when every buffer is still with them.
    fn swap_buffer(&mut self, x: &dyn crate::board::pipe::Workers) -> Option<DmaBuf> {
        let back = x.take_buffer().and_then(|b| b.downcast::<DmaBuf>().ok()).map(|b| *b);
        back.or_else(|| self.new_buffer())
    }

    /// One more read-out buffer while fewer than `POOL` are made (the bound the workers' ledger is given with each
    /// batch, `Feed::pool`); None when all are.
    fn new_buffer(&mut self) -> Option<DmaBuf> {
        (self.pool_made < POOL).then(|| {
            self.pool_made += 1;
            DmaBuf::new()
        })
    }

    /// The deposit workers' share of a batch of `avail` frames for `pipe` (`Share`), before a buffer is swapped in for
    /// them: the newest record numbered `seq` (the raw read where one stands for it, else decoded with the ADC-core
    /// correction as the record of measurements), frame 1 checked at the trigger point, and the newest offered for
    /// admission where no filter left it out. Where a raw read stands for it (live compression, the deep window) the
    /// workers draw the newest as read with the batch, and the raw read is the record for the screen's other readers.
    fn share(
        &self,
        pipe: &dyn crate::board::pipe::Workers,
        (b, p, stamp, seq): (&Settings, &hz::Params, u64, u64),
        (avail, fb, f0_left, lead, judged): (usize, usize, bool, usize, usize),
        raw_frame: Option<Frame>,
        (out, cores): (&crate::board::HwShared, &mut crate::board::dho::cores::Cores),
    ) -> Share {
        let mut newest = match raw_frame {
            Some(f) => Frame { stamp, seq, ..f },
            None => {
                let mc = lock(out).cores;
                let last = &self.dma.data()[(avail - lead).saturating_sub(1) * fb..(avail - lead) * fb];
                Frame { stamp, ..decode_with(last, b, p, seq, mc.then_some(cores)) }
            }
        };
        // frame 1: left out when its edge is not at the trigger point. In a batch of two it is the
        // newest, checked before the workers are fed, so a frame 0 its edge check kept goes with it
        // (the workers take a run of frames; issue #220)
        let f1_off = frame0_drop()
            && match avail {
                2 => frame1_off_trigger(&newest, b),
                a => {
                    frame1_left_out_unseen(judged, true)
                        || (a > 2
                            && read_points(b, p) <= FRAME1_CHECK_MAX
                            && frame1_off_trigger(&decode(&self.dma.data()[fb..2 * fb], b, p, 0), b))
                }
            };
        // the frames the read left out are not in the buffer: the workers' range starts at its first frame
        let first = if lead > 0 { 0 } else { (f0_left || f1_off) as usize + (f1_off && avail > 2) as usize };
        let admitted = admit_newest(pipe, &mut newest, !(avail == 2 && f1_off));
        let held = avail - lead;
        let end = if admitted.is_some() { held } else { held.saturating_sub(1) };
        Share { newest, f1_off, first, end, admitted }
    }

    /// A completed SINGLE remains unarmed while the UI takes its queued record. Diagnose one expired takeover;
    /// this is not a timeout for a trigger that has not arrived.
    pub(super) fn check_single_wait(&mut self, now: u64, out: &crate::board::HwShared) {
        if self
            .single_wait
            .is_some_and(|(stamp, started)| stamp == lock(out).stamp && now.saturating_sub(started) >= 3_000_000)
        {
            self.single_wait = None;
            report(
                out,
                "SINGLE completed: UI takeover not acknowledged within 3 s; acquisition remains unarmed".into(),
            );
        }
    }

    /// The reads of a batch before anything arms the FPGA again: the LA words of the same record, and the newest frame
    /// raw where the live compression or the deep measurements want it. Also what the deep measurements want, and the
    /// batch as read (`fresh`).
    fn reads<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        (state, bar, c2h): (&mut seq::State, &mut B, &mut R),
        clock: &mut C,
        out: &crate::board::HwShared,
        (b, p, count, after_feed): (&Settings, &hz::Params, u32, bool),
        cores: &mut crate::board::dho::cores::Cores,
    ) -> Reads {
        let p = *p;
        // LA on: the second, raw read of the same record before anything else touches the FPGA
        // after a few failures in a row the LA read stops until the next set-up: every failed read waits for
        // its time-out, and the analog frames must not wait with it
        let la_words = match b.la {
            Some(_) if self.la_fails < 3 => match seq::acquire_la(state, b, &p, bar, c2h, |_| {}) {
                Ok(w) => {
                    self.la_fails = 0;
                    Some(w)
                }
                Err(e) => {
                    self.la_fails += 1;
                    optional_failed(out, format!("LA read ({} of 3)", self.la_fails), e);
                    None
                }
            },
            _ => None,
        };
        // live compression: the newest frame once more, raw, before anything arms the FPGA again; at most
        // once per policy::compress::RAW_PERIOD (each read cost 7-9 % of the frames at 1 channel on the unit). With the
        // deposit workers (`after_feed`) after the batch went to them: the read and its decode (some 2 ms on the
        // DHO924S, 2026-12-09) delayed the batch past its step every fifth of a second, 16 % of Dots Auto's steps late
        let due = raw_newest(b, &p)
            && count > 0
            && self.comp_last.is_none_or(|t| since(clock.now_us(), t) >= crate::board::policy::compress::RAW_PERIOD);
        self.raw_after = due && after_feed;
        let raw_frame = match due && !after_feed {
            true => self.raw_again((state, bar, c2h), clock, out, (b, &p, count), cores),
            false => None,
        };
        // a raw read here that failed leaves the ring to be read again: nothing armed ahead over it (`acq.flow`)
        self.raw_failed = due && !after_feed && raw_frame.is_none();
        // deep record and mean-type measurements wanted: the screen window of the newest frame raw, at most
        // once per policy::deep::PERIOD while running (deepmeas.rs)
        let deep_want = lock(out).deep_raw;
        let now_deep = clock.now_us();
        let deep = deep_want.filter(|_| count > 0).and_then(|w| {
            deep_raw_settings(b, &p)
                .filter(|ds| crate::board::policy::deep::due(w, self.deep_last, now_deep, seq::frame_bytes(ds, &p)))
        });
        let raw_frame = match deep {
            Some(ds) if raw_frame.is_none() && !self.raw_after => {
                self.deep_last = Some(clock.now_us());
                let mc = lock(out).cores;
                match seq::read_raw_again(state, &ds, &p, bar, c2h, &mut self.raw_dma, count - 1, |_| {}) {
                    Ok(()) => Some(decode_with(self.raw_dma.data(), &ds, &p, 0, mc.then_some(&mut *cores))),
                    Err(e) => {
                        optional_failed(out, "raw read of the deep window".into(), e);
                        None
                    }
                }
            }
            _ => raw_frame,
        };
        (la_words, raw_frame, deep_want)
    }

    /// The live compression's raw read of the newest frame where it was due after the batch went to the workers
    /// (`reads`): nothing arms the FPGA in between (a compressed batch is not armed ahead), and the record queued for
    /// the screen's readers, `newest`, takes it, its place in the batch's picture kept.
    fn raw_after_feed<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        bus: (&mut seq::State, &mut B, &mut R),
        clock: &mut C,
        out: &crate::board::HwShared,
        batch: (&Settings, &hz::Params, u32),
        cores: &mut crate::board::dho::cores::Cores,
        newest: Option<&mut Frame>,
    ) {
        if !std::mem::take(&mut self.raw_after) {
            return;
        }
        let raw = match std::mem::take(&mut self.raw_taken) {
            true => Some(self.raw_decoded(out, batch, cores)),
            false => self.raw_again(bus, clock, out, batch, cores),
        };
        if let (Some(raw), Some(f)) = (raw, newest) {
            *f = Frame { stamp: f.stamp, seq: f.seq, drawn: f.drawn, ..raw };
            if let Some(fresh) = self.fresh.as_mut() {
                fresh.3 = true;
            }
        }
    }

    /// The newest of the `count` frames of the live-compressed batch `b` read again raw and decoded (`reads`).
    fn raw_again<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        bus: (&mut seq::State, &mut B, &mut R),
        clock: &mut C,
        out: &crate::board::HwShared,
        (b, p, count): (&Settings, &hz::Params, u32),
        cores: &mut crate::board::dho::cores::Cores,
    ) -> Option<Frame> {
        self.raw_read(bus, clock, out, (b, p, count)).then(|| self.raw_decoded(out, (b, p, count), cores))
    }

    /// Whether the batch of the live compression just read leaves the ring to a batch armed ahead (`acq.flow`,
    /// `plan::prearm_compressed`): not once a STOP is asked, and only once the raw read of its newest frame, where one
    /// is due, has taken its bytes (`raw_before_prearm`).
    fn arms_compressed_ahead<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        bus: (&mut seq::State, &mut B, &mut R),
        clock: &mut C,
        out: &crate::board::HwShared,
        (b, p, count): (&Settings, &hz::Params, u32),
        deep_want: Option<crate::board::policy::deep::Want>,
    ) -> bool {
        let raw_due = match flow_on() && self.raw_after && !lock(out).hold {
            // a failed read leaves the ring to be read again: nothing is armed ahead over it
            true => !self.raw_before_prearm(bus, clock, out, (b, p, count)),
            false => self.raw_after || self.raw_failed,
        };
        // the hold read again: a STOP that came during the raw read arms nothing after it either
        prearm_compressed(b, p, raw_due, deep_want) && !lock(out).hold
    }

    /// The raw read of `raw_again` before the prearm (`acq.flow`): the bytes of the newest frame taken while the ring
    /// still holds it, so the next batch can be armed ahead at once and its ring fills while they are decoded after the
    /// feed (`raw_after_feed`). Read with the frame decoded after it (live compression, `RAW_PERIOD`), this thread took
    /// some 10 ms of a batch at 4 ch 10 us/div on the DHO924S (2026-12-11), its next batch armed only then. False where
    /// the read failed (reported): nothing is decoded after the feed and, as for a raw read after the feed, none is
    /// tried again before the next `RAW_PERIOD`.
    fn raw_before_prearm<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        bus: (&mut seq::State, &mut B, &mut R),
        clock: &mut C,
        out: &crate::board::HwShared,
        batch: (&Settings, &hz::Params, u32),
    ) -> bool {
        self.raw_taken = self.raw_read(bus, clock, out, batch);
        self.raw_after = self.raw_taken;
        self.raw_taken
    }

    /// The raw read of the newest of the `count` frames of `b` into `raw_dma`; false (reported) where it failed.
    fn raw_read<B: Bus, R: std::io::Read, C: oos_hal::dho::boot::Clock>(
        &mut self,
        (state, bar, c2h): (&mut seq::State, &mut B, &mut R),
        clock: &mut C,
        out: &crate::board::HwShared,
        (b, p, count): (&Settings, &hz::Params, u32),
    ) -> bool {
        self.comp_last = Some(clock.now_us());
        match seq::read_raw_again(state, b, p, bar, c2h, &mut self.raw_dma, count - 1, |_| {}) {
            Ok(()) => true,
            Err(e) => {
                optional_failed(out, "raw read of the newest frame".into(), e);
                false
            }
        }
    }

    /// The frame `raw_read` took, decoded.
    fn raw_decoded(
        &mut self,
        out: &crate::board::HwShared,
        (b, p, _): (&Settings, &hz::Params, u32),
        cores: &mut crate::board::dho::cores::Cores,
    ) -> Frame {
        // the flag first: a guard taken in the argument would be held for the whole decode
        let mc = lock(out).cores;
        decode_with(self.raw_dma.data(), &seq::raw_settings(b), p, 0, mc.then_some(&mut *cores))
    }

    /// The frames of a batch decoded on this thread (no deposit workers): only the newest ones the screen takes, frame 0
    /// and frame 1 left out where they hold older memory (issue #5, #220), the raw newest frame in place of the newest
    /// compressed one. Also the number of frames read and not decoded or left out.
    fn decoded(
        &mut self,
        (b, p, stamp): (&Settings, &hz::Params, u64),
        (avail, fb, f0_left, f0_drop, judged): (usize, usize, bool, bool, usize),
        averaged: bool,
        raw_frame: Option<Frame>,
        seq_n: &mut u64,
        (out, cores): (&crate::board::HwShared, &mut crate::board::dho::cores::Cores),
    ) -> (Vec<Frame>, Left) {
        let p = *p;
        // only the newest frames the screen takes are decoded (`Shared::take`; on the fast cores,
        // which the frame loop needs), in average mode the newest one
        let (take, match_cores) = {
            let g = lock(out);
            (if g.take == 0 { avail } else { g.take.min(avail) }, g.cores)
        };
        let take = if averaged { take.min(1) } else { take };
        // frame 0 of a batch is the frame the FPGA held across the stop, read-out and arm: recorded
        // before this arm, sometimes joined with older memory (a stray trace; issue #5, mj1911). With
        // more frames in the batch it is left out (1 of 26 at 1 kpts, 10 us/div); in a small batch only
        // when its edge is not at the trigger point (`f0_left` above, issue #220)
        let stale = f0_left as usize;
        let mut left = Left::split(avail, take, stale);
        let skip = left.not_taken + left.filtered;
        *seq_n += skip as u64;
        let mut all: Vec<Frame> = self
            .dma
            .data()
            .chunks_exact(fb.max(1))
            .take(avail)
            .skip(skip)
            .map(|chunk| {
                *seq_n += 1;
                Frame {
                    stamp,
                    hw_avg: averaged,
                    own_average: None,
                    ..decode_with(chunk, b, &p, *seq_n, match_cores.then_some(&mut *cores))
                }
            })
            .collect();
        // frame 1 without its edge at the trigger point: left out too, whether frame 0 before it was
        // left out or kept by its edge check (`all` starts at frame `skip`)
        let at1 = (f0_drop && avail > 1 && skip <= 1).then(|| 1 - skip);
        let off = |f: &Frame| frame1_left_out_unseen(judged, f0_drop) || frame1_off_trigger(f, b);
        if let Some(i) = at1.filter(|&i| all.get(i).is_some_and(off)) {
            all.remove(i);
            frame1_left_out(frame1_left_out_unseen(judged, f0_drop));
            left.filtered += 1;
        }
        if let (Some(r), Some(last)) = (raw_frame.filter(|_| !all.is_empty()), all.last_mut()) {
            *last = Frame { stamp, seq: last.seq, ..r };
        }
        (all, left)
    }

    /// Frame 0 of the batch just read (`avail` frames of `fb` bytes, the first `lead` left unread), with the rule of #5
    /// on (`drop`): the size the rules judge the batch by (`plan::judged_as`), and whether frame 0 is left out. Frame 0
    /// of a small batch is kept when its edge is at the trigger point (issue #220), so a batch of two at 1 ms/div does
    /// not lose every other record. A long batch of up to `plan::steady_most` frames whose settings stand is judged as
    /// a short one (ADR 0118): frames 0 and 1 get the edge checks instead of being left out unseen; a trigger the check
    /// cannot judge keeps the rule of #5 for the whole batch. Its frame 0 is out of the buffer already where the read
    /// left it unread.
    fn frame0(
        &self,
        (b, p, at): (&Settings, &hz::Params, (u64, u64)),
        (avail, fb, lead): (usize, usize, usize),
        drop: bool,
    ) -> (usize, bool) {
        let stood = drop && lead == 0 && steady_size(avail) && self.stands(b, at);
        let edge = frame0_check_wanted(judged_as(avail, stood), drop, read_points(b, p))
            .then(|| edge_check(&decode(&self.dma.data()[..fb], b, p, 0), b));
        let judged = judged_as(avail, stood && edge.is_some_and(|e| e != Edge::Unchecked));
        (judged, lead == 0 && frame0_left_out(judged, drop, edge))
    }

    /// Whether the settings `b` of the batch just read under the stamp and stops `at` (`stood`) stand for the checks of
    /// ADR 0118 (`plan::judged_as`): they are not off (`acq.frame0 = drop`), the batch before was read whole
    /// (`read_whole`) under the same stamp and settings (the frame count aside, `first_of_settings`) with no
    /// configuration and no stop of an armed range since, and the batch is no SINGLE and has no mask or zone unit,
    /// whose frames the FPGA judges as it plays them.
    pub(super) fn stands(&self, b: &Settings, at: (u64, u64)) -> bool {
        steady_most() > 0
            && !b.single
            && b.hwmask.is_none()
            && b.hwzone.is_none()
            && self.stood == Some(at)
            && self.read_with.as_ref().is_some_and(|w| *w == Settings { frames: 0, ..b.clone() })
    }

    /// The first batch with new settings, of one frame (a deep record): that frame is frame 0, which the FPGA
    /// records before the arm (issue #5), and the first after a change can still be the older memory of the old settings
    /// (unit 2026-11-15: the whole screen window of a 10 M record was the 4 Vpp of the depth-Auto records before it). It
    /// is left out, never two in a row; not in SINGLE (its one record is the answer), not in hardware average (`averaged`),
    /// and only for a record shorter than `FIRST_LEFT_MAX_S`: at slow time bases the next record would keep the screen
    /// waiting as long again (1.25 s at 50 ms/div). The number of frames it left out.
    fn first_of_settings(
        &mut self,
        frames: &mut Vec<Frame>,
        (b, p): (&Settings, &hz::Params),
        avail: usize,
        averaged: bool,
    ) -> usize {
        // the frame count follows the workers' grant (ADR 0081): not a change of settings
        let key = Settings { frames: 0, ..b.clone() };
        let first = self.read_with.as_ref() != Some(&key);
        self.read_with = Some(key);
        // not in roll and scan: their pieces come in batches of one with settings of their own
        let short =
            (p.memsel as f64) < FIRST_LEFT_MAX_S * p.rate as f64 && frames.first().is_some_and(|f| !f.roll && !f.scan);
        if first
            && !self.first_left
            && short
            && frames.len() == 1
            && avail == 1
            && !b.single
            && !averaged
            && frame0_drop()
        {
            let left = frames.len();
            frames.clear();
            self.first_left = true;
            // the deep window read of this batch went with it: the next batch reads one at once
            self.deep_last = None;
            left
        } else {
            self.first_left = false;
            0
        }
    }
}

/// Whether a batch of `count` frames recorded, of which `avail` were read, was read whole for the checks of ADR 0118
/// (`BatchRun::stands`): every frame it recorded, at least one, not in hardware average (`averaged`), where one frame
/// is shown of many.
pub(super) fn read_whole(count: u32, avail: usize, averaged: bool) -> bool {
    count > 0 && avail as u32 == count && !averaged
}

/// Optional reads retain the analog batch; count timeouts without entering capture recovery.
fn optional_failed(out: &crate::board::HwShared, context: String, error: seq::Error) {
    if matches!(error, seq::Error::Dma { kind: std::io::ErrorKind::TimedOut, .. }) {
        crate::board::pipe::Counters::add(&crate::board::pipe::counters().dma_timeouts, 1);
    }
    report(out, format!("{}: {}", context, error));
}

/// After a batch: the trigger status from the SCU's sticky bits, the mask unit's counters and the zone unit's status, for
/// the UI (`Shared::trig_fired`, `mask`, `zone`), published together with the stamp of the batch's settings
/// (`Shared::readings_stamp`): a batch read under settings the UI has left gives readings it does not take.
fn unit_readings<B: Bus>(
    state: &mut seq::State,
    bar: &mut B,
    out: &crate::board::HwShared,
    (b, p, stamp): (&Settings, &hz::Params, u64),
    count: u32,
    batch_ms: f32,
) {
    // trigger status of this batch from the SCU's sticky bits, then the stock status clear, before the next
    // arm (prearm below) can record anything
    let fired = hw_status_on().then(|| {
        let v = bar.rd(0x4034);
        bar.apply(&oos_hal::dho::scu::clear_status(v));
        match oos_hal::dho::scu::fired(v) {
            oos_hal::dho::scu::Fired::Trigger => Some(true),
            oos_hal::dho::scu::Fired::Forced => Some(false),
            oos_hal::dho::scu::Fired::None => None,
        }
    });
    // the mask unit's counters after every batch (docs/fork/hwmask.md)
    let mr = state.mask_ctrl().zip(b.hwmask.as_ref()).zip(state.mask_run).map(|((ctrl, m), run)| {
        let raw = oos_hal::dho::mask::read(bar, ctrl);
        (m.ch, run.0, ctrl, raw)
    });
    // the zone unit's status and qualified-frame counter (docs/fork/hwzone.md)
    let zr = state
        .zone_ctrl()
        .zip(b.hwzone.as_ref())
        .zip(state.zone_run)
        .map(|((ctrl, z), run)| (z.ch, run.0, ctrl, oos_hal::dho::zone::read(bar, ctrl)));
    // the readings of one batch under one lock, with its stamp: the UI never takes one batch's lamp with another's
    // counts
    let mut g = lock(out);
    g.readings_stamp = stamp;
    if let Some(f) = fired {
        g.trig_fired = Some((g.trig_fired.map_or(1, |x| x.0 + 1), f));
    }
    let n = g.mask.map_or(0, |r| r.n) + 1;
    g.mask = mr.map(|(ch, slot, ctrl, raw)| crate::board::MaskRead {
        ch,
        slot,
        ctrl,
        raw: [raw.frames_lo, raw.frames_hi, raw.fails_lo, raw.fails_hi],
        frames: raw.frames(),
        fails: raw.fails(),
        n,
        scale: b.ch[ch].scale,
        offset: b.ch[ch].offset,
        gain: state.gain[ch],
        points: p.memsel,
        chans: b.mask,
    });
    // the table as loaded, for the column debug (`:SYSTem:DEBug:MASK:COLumns?`), when it changed
    let table: Option<Vec<[u8; 4]>> = state
        .mask_cols
        .as_ref()
        .filter(|_| mr.is_some())
        .map(|t| t.iter().map(|k| [k.lo, k.hi, k.lo_en as u8, k.hi_en as u8]).collect());
    if table.as_deref() != g.mask_table.as_deref().map(|t| &t[..]) {
        g.mask_table = table.map(std::sync::Arc::new);
    }
    let n = g.zone.map_or(0, |r| r.n) + 1;
    g.zone = zr.map(|(ch, slot, ctrl, r)| {
        let c = r.counters;
        crate::board::ZoneRead {
            ch,
            slot,
            ctrl,
            raw: [r.s4030, r.s4038, c.frames_lo, c.frames_hi, c.fails_lo, c.fails_hi],
            frames: c.frames(),
            armed: r.armed(),
            pass: r.pass(),
            in_cycle: r.in_cycle(),
            state: r.state(),
            n,
            batch: (count, b.frames, batch_ms),
        }
    });
}

/// The deposit workers' share of a batch (`BatchRun::share`), decided before a buffer is swapped in for them: its
/// newest record, whether frame 1 is off the trigger point, the frames they leave out at the start of their range
/// (`Feed::first`), its end (`Feed::frames`), and the view generation that admitted the newest (`Feed::newest`).
struct Share {
    newest: Frame,
    f1_off: bool,
    first: usize,
    end: usize,
    admitted: Option<u64>,
}

impl Share {
    /// Whether the workers have a frame to take. A batch whose frames before the newest are all left out and whose
    /// newest they did not admit has none (two frames with frame 1 off the trigger point or frame 0 left out, three
    /// with frame 1 off it): swapping its buffer, lending its reservation and waking every worker would be for nothing.
    fn lends(&self) -> bool {
        self.first < self.end
    }
}

/// Frames of a batch left out before the queue: those the screen does not take (`Shared::take`), those the
/// acquisition's own checks leave out (frame 0 held across the arm, a frame off the trigger point, the first frame
/// after new settings), and the workers' share of a batch read without a buffer to swap in (`BatchRun::take`). Named
/// fields, so the causes cannot change places unseen on their way to `queue`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Left {
    pub not_taken: usize,
    pub filtered: usize,
    pub no_buffer: usize,
}

impl Left {
    /// Every frame left out.
    fn out(&self) -> usize {
        self.not_taken + self.filtered + self.no_buffer
    }

    /// Of `avail` frames, those given to the screen or the workers (the lock's trial, `ReadCost::trial_read`).
    pub(super) fn given(&self, avail: usize) -> usize {
        avail.saturating_sub(self.out())
    }

    /// Of `avail` frames the screen takes the newest `take`; `stale` (0 or 1) says frame 0 is left out on its own. A
    /// frame 0 among the ones not taken counts as not taken.
    fn split(avail: usize, take: usize, stale: usize) -> Left {
        let not_taken = avail - take;
        Left { not_taken, filtered: stale.saturating_sub(not_taken), no_buffer: 0 }
    }
}

/// The newest record `f` of a batch for `pipe`, drawn inside that batch (ADR 0098) where `offered` (no filter left it
/// out) and their view admits it: asked once, before they have the batch, and that one answer marks it
/// (`Frame::drawn`) and goes with the batch (`Feed::newest`), so the mark names the view generation the workers draw
/// it under.
fn admit_newest(pipe: &dyn crate::board::pipe::Workers, f: &mut Frame, offered: bool) -> Option<u64> {
    let gen = offered.then(|| pipe.admits_newest(f)).flatten();
    f.drawn = gen.is_some();
    gen
}

/// The frames of a batch to the queue of the UI: the pipeline's counters `c` take the frames left out (`left`), those
/// of settings the screen has left, and the oldest of a full queue, each under its cause; the newest frame stays
/// whatever its size.
/// A batch's frames for the queue, newest last, and the charge funded for its newest record (`Reservation::retained`).
type Kept = (Vec<Frame>, Option<Box<dyn crate::board::pipe::Held>>);

fn queue(out: &crate::board::HwShared, batch: Kept, count: u32, left: Left, c: &crate::board::pipe::Counters) {
    let (frames, kept) = batch;
    let mut g = lock(out);
    // the pipeline's counters take every frame read that is neither queued nor lent to the workers:
    // the ones left out above, the ones the screen does not take, the oldest of a full queue
    use crate::board::pipe::Cause;
    g.decoded += count as u64;
    g.dropped += left.out() as u64;
    c.exclude(Cause::NotTaken, left.not_taken as u64);
    c.exclude(Cause::Filtered, left.filtered as u64);
    c.exclude(Cause::NoBuffer, left.no_buffer as u64);
    // frames recorded under settings the screen has left (STOP or a change while the batch was read) are not queued;
    // they count as dropped for an obsolete view, as the workers count theirs. A record the workers took with their
    // batch (`Frame::drawn`) left the intake with it and is theirs to count (`Frame::queue_counts`)
    let stamp = g.stamp;
    let (read, fed) = (frames.len(), frames.iter().filter(|f| f.drawn).count());
    let (fresh, gone): (Vec<Frame>, Vec<Frame>) = frames.into_iter().partition(|f| f.stamp == stamp);
    let stale = gone.iter().filter(|f| f.queue_counts()).count() as u64;
    g.dropped += stale;
    c.exclude(Cause::ObsoleteView, stale);
    // the newest under the charge funded with the batch, the others charged as they are queued
    let mut fresh = fresh;
    let newest = fresh.pop();
    g.queue.extend(fresh);
    match newest {
        Some(f) => g.queue.push_back_held(f, kept),
        None => drop(kept.map(crate::board::pipe::Held::release)),
    }
    let size = |f: &Frame| f.ch.iter().map(Vec::len).sum::<usize>();
    let mut held: usize = g.queue.iter().map(size).sum();
    // the newest frame stays whatever its size
    let mut full = 0;
    while g.queue.len() > 1 && (g.queue.len() > QUEUE_MAX || held > QUEUE_SAMPLES) {
        if let Some(f) = g.queue.pop_front() {
            held -= size(&f);
            full += u64::from(!f.drawn);
        }
    }
    g.dropped += full;
    c.exclude(Cause::QueueFull, full);
    if let Some(f) = g.queue.back() {
        g.frame = f.clone();
    }
    // the batch's frames are queued or counted left out: none of them is the thread's any more (those fed to the
    // workers left its intake when they were fed)
    crate::board::pipe::Counters::leave(&c.intake, (read - fed + left.out()) as u64);
    drop(g);
}

/// The hardware average after a batch of `count` triggers: one frame, shown or not, the average cleared after a
/// complete hold average; the first batches logged with the FPGA's progress and the newest frame's first words (`dma`).
fn average<B: Bus>(
    avg: &mut Option<(oos_hal::dho::avg::Tracker, u64, u32)>,
    (b, p, count): (&Settings, &hz::Params, u32),
    dma: &[u8],
    bar: &mut B,
) -> Option<oos_hal::dho::avg::After> {
    avg.as_mut().map(|(tr, _, logged)| {
        let a = tr.batch(count);
        if *logged < 32 {
            // hardware check: 0x10b0 progress and the first words next to the triggers counted here
            *logged += 1;
            // the newest frame's first words (every recorded frame was played)
            let at = (count.max(1) as usize - 1) * seq::frame_bytes(b, p);
            let w: Vec<String> = dma
                .get(at..)
                .unwrap_or_default()
                .as_chunks::<2>()
                .0
                .iter()
                .take(4)
                .map(|x| format!("{:04x}", u16::from_le_bytes([x[0], x[1]])))
                .collect();
            eprintln!(
                "oos-ui hw: average {:?} batch {} of {} triggers, {} in, show {}, 0x10b0 = {}, words {}",
                tr.kind,
                *logged,
                count,
                a.triggers,
                a.show,
                oos_hal::dho::avg::progress(bar),
                w.join(" ")
            );
        }
        a
    })
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use crate::board::pipe::{Cause, Counters};

    /// Every frame the queue leaves out is counted under its cause: the ones the screen does not take, the ones the
    /// acquisition's checks left out, and the oldest of a full queue (ADR 0088 decision 7).
    #[test]
    fn frames_the_queue_leaves_out_are_counted_by_cause() {
        let out: crate::board::HwShared = Default::default();
        let c = Counters::default();
        c.acquire(6 + QUEUE_MAX as u64 + 2);
        let frames = |n: usize| (0..n).map(|_| Frame::default()).collect::<Vec<_>>();
        queue(&out, (frames(3), None), 6, Left { not_taken: 2, filtered: 1, no_buffer: 0 }, &c);
        assert_eq!(c.by_cause(), ([0, 2, 1, 0, 0, 0], 3));
        queue(&out, (frames(QUEUE_MAX), None), QUEUE_MAX as u32, Left::default(), &c);
        // 3 + 256 queued, 256 kept: the 3 oldest made room
        assert_eq!(lock(&out).queue.len(), QUEUE_MAX);
        assert_eq!(c.by_cause(), ([0, 2, 1, 3, 0, 0], 6));
        assert_eq!((c.read().2, lock(&out).dropped), (6, 6));
        // frames of settings the screen has left are not queued, and count as dropped for an obsolete view
        lock(&out).stamp = 1;
        queue(&out, (frames(2), None), 2, Left::default(), &c);
        assert_eq!(c.by_cause(), ([0, 2, 1, 3, 2, 0], 8));
        let g = lock(&out);
        assert_eq!((c.read().2, g.dropped, g.queue.len()), (8, 8, QUEUE_MAX));
        // every frame of the batches left the thread's intake: acquired is dropped plus queued
        let inv = c.in_flight(|| g.queued(), 0);
        assert_eq!((inv.intake, c.read().0), (0, c.read().2 + inv.total()));
        // the batch's split: frames the screen does not take, and a frame 0 left out on its own (`decoded`)
        assert_eq!(Left::split(10, 4, 1), Left { not_taken: 6, filtered: 0, no_buffer: 0 });
        assert_eq!(Left::split(10, 10, 1), Left { not_taken: 0, filtered: 1, no_buffer: 0 });
        assert_eq!(Left::split(3, 3, 0), Left::default());
        // the order of the causes is the answer's (`Cause::ALL`)
        assert_eq!(Cause::ALL[1..4], [Cause::NotTaken, Cause::Filtered, Cause::QueueFull]);
    }

    // Break it catches (draw-pipeline plan, step 2a): the queued copy of a record the workers took with their batch
    // (`Frame::drawn`) taken from the intake a second time, counted as an obsolete view or as making room in a full
    // queue, or counted in flight in the queue.
    #[test]
    fn a_record_the_workers_took_is_counted_by_them_only() {
        let out: crate::board::HwShared = Default::default();
        let c = Counters::default();
        let drawn = |stamp| vec![Frame { stamp, drawn: true, ..Default::default() }];
        let intake = || c.intake.load(std::sync::atomic::Ordering::Relaxed);
        // three frames: frame 0 filtered, frames 1 and 2 (the newest) fed, the newest's copy queued
        c.acquire(3);
        crate::board::pipe::Counters::hand(&c.intake, &c.unclaimed, 2);
        queue(&out, (drawn(0), None), 3, Left { not_taken: 0, filtered: 1, no_buffer: 0 }, &c);
        let g = lock(&out);
        assert_eq!((intake(), c.by_cause().1, g.queue.len(), g.queued()), (0, 1, 1, 0));
        drop(g);
        // of settings the screen has left: not queued, not counted here
        lock(&out).stamp = 1;
        c.acquire(2);
        crate::board::pipe::Counters::hand(&c.intake, &c.unclaimed, 2);
        queue(&out, (drawn(0), None), 2, Left::default(), &c);
        assert_eq!((intake(), c.by_cause().1, lock(&out).queue.len()), (0, 1, 1));
        // a full queue lets the workers' copies go uncounted
        for _ in 0..QUEUE_MAX {
            c.acquire(2);
            crate::board::pipe::Counters::hand(&c.intake, &c.unclaimed, 2);
            queue(&out, (drawn(1), None), 2, Left::default(), &c);
        }
        assert_eq!((intake(), c.by_cause().1, lock(&out).queue.len()), (0, 1, QUEUE_MAX));
    }
}
