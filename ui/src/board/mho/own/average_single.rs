// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! One finite FPGA Average shot. Only the last exact read can reach the screen.

use super::{asked_locked, ff, lock, Asked, HwShared, Own, Pass, Slope, Sweep};
use std::num::NonZeroU32;
use std::ops::RangeInclusive;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TriggerPath {
    RealEdge,
}

struct Cell {
    count: NonZeroU32,
    shape: ff::AcquisitionShape,
    rates: RangeInclusive<u64>,
    depths: RangeInclusive<u32>,
    trigger: TriggerPath,
}

// Add only bench-qualified cells. Do not treat a successful read as qualification.
const QUALIFIED: &[Cell] = &[];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Bench {
    Off,
    #[cfg(test)]
    Synthetic,
}

pub(super) struct Admission {
    count: NonZeroU32,
    view: ff::View,
}

struct Key {
    request: Asked,
    view: ff::View,
    applied: [Option<(ff::Settings, f64)>; 4],
    trigger: ff::Trigger,
}

impl Key {
    fn matches(&self, own: &Own, g: &crate::board::Shared) -> bool {
        asked_locked(g, own.scope(), own.primary) == Some(self.request)
            && g.mho_raw.average_stop != Some(self.request.stamp)
            && self.view == own.view
            && self.applied == own.frame_settings()
            && self.trigger == own.session.trigger()
    }
}

struct Shot<'a> {
    key: &'a Key,
    requested: NonZeroU32,
    completed: u32,
}

struct Armed<'a>(Shot<'a>);
struct Gated<'a>(Shot<'a>);

enum Read<'a> {
    More(Shot<'a>),
    Done(u32),
}

impl<'a> Armed<'a> {
    fn gated(self, frames: u32) -> Result<Gated<'a>, &'static str> {
        if frames == 1 {
            Ok(Gated(self.0))
        } else {
            Err("Average Single: the gate did not name exactly one record")
        }
    }
}

impl<'a> Gated<'a> {
    fn accept(self, frames: usize) -> Result<Read<'a>, &'static str> {
        if frames != 1 {
            return Err("Average Single: playback did not decode exactly one record");
        }
        let mut shot = self.0;
        shot.completed += 1;
        let read = if shot.completed == shot.requested.get() { Read::Done(shot.completed) } else { Read::More(shot) };
        Ok(read)
    }
}

impl Own {
    pub(super) fn admit_average_single(&self, now: Asked, sweep: Sweep) -> Result<Option<Admission>, String> {
        let Some(w) = now.vertical.filter(|_| now.single && !now.software_trigger && sweep == Sweep::Normal) else {
            return Ok(None);
        };
        let Some(count) = w.processing.average_count().and_then(NonZeroU32::new) else { return Ok(None) };
        if self.bench_average == Bench::Off && !QUALIFIED.iter().any(|c| c.count == count) {
            return Ok(None);
        }
        let Some(comparator) = now.others[now.shape.trigger().index()].or(now.vertical) else { return Ok(None) };
        if !matches!(comparator.trigger()?, ff::Trigger::Edge { slope: Slope::Rising | Slope::Falling, .. }) {
            return Ok(None);
        }
        let view = now.shape.view(&self.requested_horizontal(&w)?, w.processing)?;
        // No paged, compressed, interleaved high-rate or deep transfer is qualified by this path.
        if view.compression != 1 || view.depth != view.points || view.rate > 500_000_000 {
            return Ok(None);
        }
        let eligible = QUALIFIED.iter().any(|c| {
            c.count == count
                && c.shape == now.shape
                && c.rates.contains(&view.rate)
                && c.depths.contains(&view.depth)
                && c.trigger == TriggerPath::RealEdge
        });
        Ok((eligible || self.bench_average != Bench::Off).then_some(Admission { count, view }))
    }

    pub(super) fn counted_single(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        watch: &mut impl FnMut() -> Result<(), String>,
        now: Asked,
        admission: Admission,
    ) -> Result<Pass, String> {
        {
            let mut g = lock(out);
            if asked_locked(&g, self.scope(), self.primary) != Some(now) {
                return Ok(Pass::Rearm);
            }
            // Receipt is sticky even on a failed or cancelled shot; only a new Single stamp may start another.
            self.counted_consumed = Some(now.stamp);
            g.mho_raw.average_generation = Some(now.stamp);
            g.mho_raw.record = None;
            g.mho_raw.average_commit_revision = None;
            if g.mho_raw.average_stop == Some(now.stamp) {
                g.mho_raw.average_abort = Some(now.stamp);
                return Ok(Pass::Rearm);
            }
        }
        let result = self.run_counted_single(io, out, watch, now, admission);
        if !matches!(result, Ok(Pass::Published(_))) {
            // Read/watchdog faults retire the session via the owner's failure path, never retrying playback.
            if result.is_ok() {
                self.session.request_stop(io)?;
            }
            let mut g = lock(out);
            g.mho_raw.average_progress = None;
            // CLEAR can have carried this cancellation to a new stamp during the read.
            if g.mho_raw.average_abort != Some(g.stamp) {
                g.mho_raw.average_abort = Some(now.stamp);
            }
            if result.is_ok() {
                g.status = "Average Single cancelled; press Single to start again".into();
            }
        }
        result
    }

    fn run_counted_single(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        watch: &mut impl FnMut() -> Result<(), String>,
        now: Asked,
        admission: Admission,
    ) -> Result<Pass, String> {
        self.session.begin_average_single(io)?;
        self.average_clear = now.average_clear;
        self.follow_timers(io, Sweep::Normal, now.holdoff?)?;
        if self.scope().lanes() != 1 {
            self.follow_group(io, out, &now, true)?;
        } else if let Some(v) = now.vertical {
            self.follow_after_boundary(io, out, v, true)?;
        }
        if self.view != admission.view || self.scope().shape != now.shape {
            return Err("Average Single: applied acquisition differs from the qualified cell".into());
        }
        let key =
            Key { request: now, view: self.view, applied: self.frame_settings(), trigger: self.session.trigger() };
        let mut shot = Shot { key: &key, requested: admission.count, completed: 0 };
        {
            let mut g = lock(out);
            if !shot.key.matches(self, &g) {
                return Ok(Pass::Rearm);
            }
            g.force = false;
            g.discard_queue(crate::board::pipe::Cause::ObsoleteView, crate::board::pipe::counters());
            g.mho_raw.average_progress = Some((now.stamp, 0, admission.count.get()));
        }
        loop {
            watch()?;
            if !shot.key.matches(self, &lock(out)) {
                return Ok(Pass::Rearm);
            }
            self.session.arm_average_single(io)?;
            let arm = Armed(shot);
            let gate = loop {
                watch()?;
                {
                    let mut g = lock(out);
                    if !arm.0.key.matches(self, &g) {
                        return Ok(Pass::Rearm);
                    }
                    g.force = false; // Explicit FORCE is not part of this real-trigger cell.
                }
                if let Some(n) = self.session.armed()?.gate(io)? {
                    break arm.gated(n)?;
                }
                io.sleep_us(ff::POLL_WAIT_US);
            };
            if !gate.0.key.matches(self, &lock(out)) {
                return Ok(Pass::Rearm);
            }
            let frames = self.session.armed()?.read(io, 1)?;
            watch()?;
            // Convert outside the request lock. Compare the key again under the lock at commit.
            let final_frame = if gate.0.completed + 1 == admission.count.get() {
                frames.first().map(|f| self.screen_frame(f))
            } else {
                None
            };
            let mut g = lock(out);
            if !gate.0.key.matches(self, &g) {
                return Ok(Pass::Rearm);
            }
            let read = gate.accept(frames.len())?;
            g.force = false;
            match read {
                Read::More(next) => {
                    g.mho_raw.average_progress = Some((now.stamp, next.completed, next.requested.get()));
                    shot = next;
                }
                Read::Done(updates) => {
                    let mut frame = final_frame.ok_or("Average Single: no final frame")?;
                    self.seq += 1;
                    frame.own_average = Some((admission.count.get(), now.average_clear, Some(updates)));
                    super::super::frames::publish_locked(&mut g, frame, self.seq, now.stamp);
                    g.mho_raw.average_progress = None;
                    g.mho_raw.average_commit_revision = Some(now.revision);
                    g.status = format!("Average Single: {updates} updates (recursive average)");
                    drop(g);
                    self.idle(io);
                    return Ok(Pass::Published(1));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_reaches_65536_without_wrapping_and_requires_one_gate_and_read() {
        let count = NonZeroU32::new(65536).unwrap();
        let view = ff::view(&ff::FIRST_HORIZONTAL).unwrap();
        let shape = ff::AcquisitionShape::Single(ff::AnalogChannel::Ch1);
        let scope = ff::Scope { shape, ..Default::default() };
        let g = crate::board::Shared { hold: true, ..Default::default() };
        let request = asked_locked(&g, scope, shape.trigger()).unwrap();
        let trigger = ff::Trigger::Edge { slope: Slope::Rising, filter: ff::EdgeFilter::default() };
        let key = Key { request, view, applied: [None; 4], trigger };
        let start = || Shot { key: &key, requested: count, completed: 0 };
        assert!(Armed(start()).gated(2).is_err());
        assert!(Armed(start()).gated(1).unwrap().accept(0).is_err());
        let mut shot = start();
        for i in 1..=count.get() {
            match Armed(shot).gated(1).unwrap().accept(1).unwrap() {
                Read::More(next) => {
                    assert_eq!(next.completed, i);
                    shot = next;
                }
                Read::Done(n) => {
                    assert_eq!(n, count.get());
                    assert_eq!(i, n);
                    return;
                }
            }
        }
        panic!("no completion");
    }
}
