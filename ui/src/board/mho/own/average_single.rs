// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! One finite FPGA Average shot. Only the last exact read can reach the screen.

use super::{asked_locked, ff, handover, lock, Asked, HwShared, Own, Pass, Slope, Sweep, Wanted};
use std::num::NonZeroU32;
use std::ops::RangeInclusive;

/// The unit as the own start's hand-over names it: the model, the hardware code and the FPGA's version word, read
/// once by the start and never again here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Unit {
    pub(super) model: String,
    pub(super) hw_code: u32,
    pub(super) fpga_version: u32,
}

impl Unit {
    pub(super) fn of(s: &handover::State) -> Self {
        Unit { model: s.model.clone(), hw_code: s.hw_code, fpga_version: s.fpga_version }
    }
}

/// The vertical setting of every input of a cell, at 1 MOhm.
#[derive(Debug, PartialEq)]
pub(super) struct Input {
    pub(super) scale_nv: i64,
    pub(super) offset_nv: i64,
    pub(super) coupling: ff::Coupling,
    pub(super) band: ff::Band,
    pub(super) probe: f64,
}

/// A real edge on the cell's source, at a level at the input, with only the slopes measured.
#[derive(Debug, PartialEq)]
pub(super) struct Edge {
    pub(super) level_nv: i64,
    pub(super) filter: ff::EdgeFilter,
    pub(super) slopes: &'static [Slope],
    pub(super) holdoff_fs: i64,
}

/// One bench-qualified setting of the counted Single: the unit it was measured on, the capture mask and trigger
/// source, every input's vertical setting, the edge, the horizontal setting (the view it gives at the count, so
/// rate, depth, position and compression with it) and the counts, powers of two within `counts`. The FIR stays
/// bypassed (Average selects no FIR profile).
#[derive(Debug, PartialEq)]
pub(super) struct Cell {
    pub(super) model: &'static str,
    pub(super) hw_code: u32,
    pub(super) fpga_version: u32,
    pub(super) mask: u32,
    pub(super) source: ff::AnalogChannel,
    pub(super) input: Input,
    pub(super) edge: Edge,
    pub(super) horizontal: ff::Horizontal,
    pub(super) counts: RangeInclusive<u32>,
}

// Add only bench-qualified cells. Do not treat a successful read as qualification.
// G-ACQ-33, unit 2 (an MHO984, hardware code 3), 2026-12-12 and 2026-12-13: one recursive update per capture and read
// at A = 2, 16 and 64 on both slopes, 1024 supporting; the screen and Single lifecycle on the rising edge. The count
// transfers to the other powers of two through the FPGA's one weight counter, within this cell only; no claim on noise
// or weights.
pub(super) const QUALIFIED: &[Cell] = &[Cell {
    model: "MHO984",
    hw_code: 3,
    fpga_version: 0x2026_0110,
    mask: 0b1001,
    source: ff::AnalogChannel::Ch1,
    input: Input {
        scale_nv: 100_000_000,
        offset_nv: -150_000_000,
        coupling: ff::Coupling::Dc,
        band: ff::Band::Full,
        probe: 1.0,
    },
    edge: Edge {
        level_nv: 150_000_000,
        filter: ff::EdgeFilter { coupling: ff::EdgeCoupling::Dc, noise_reject: false },
        slopes: &[Slope::Rising, Slope::Falling],
        holdoff_fs: ff::HOLDOFF_FS,
    },
    horizontal: ff::Horizontal { timebase_fs: 200_000_000_000, depth: 10_000, delay_fs: 0 },
    counts: 2..=65_536,
}];

impl Cell {
    fn counts(&self, count: u32) -> bool {
        count.is_power_of_two() && self.counts.contains(&count)
    }

    fn unit(&self, unit: &Unit) -> bool {
        unit.model == self.model && unit.hw_code == self.hw_code && unit.fpga_version == self.fpga_version
    }

    fn vertical(&self) -> ff::Vertical {
        ff::Vertical { scale_nv: self.input.scale_nv, coupling: self.input.coupling, band: self.input.band }
    }

    /// The request asks for exactly this cell on this unit, `view` being the request's.
    fn asked(&self, own: &Own, count: u32, now: &Asked, view: ff::View) -> bool {
        let wanted = |ch: ff::AnalogChannel| if ch == own.primary { now.vertical } else { now.others[ch.index()] };
        let input = |w: Wanted| {
            w.pulse.is_none()
                && w.scale_nv == Some(self.input.scale_nv)
                && w.offset_nv == self.input.offset_nv
                && w.coupling == Some(self.input.coupling)
                && w.band == Some(self.input.band)
                && w.probe() == self.input.probe
        };
        let edge = |w: Wanted| {
            self.edge.slopes.contains(&w.slope) && w.filter == self.edge.filter && w.level_nv == self.edge.level_nv
        };
        self.unit(&own.average_unit)
            && self.counts(count)
            && now.shape.mask() == self.mask
            && now.shape.trigger() == self.source
            && now.shape.active().all(|(_, ch)| wanted(ch).is_some_and(input))
            && wanted(self.source).is_some_and(edge)
            && now.holdoff == Ok(self.edge.holdoff_fs)
            && now
                .shape
                .view(&self.horizontal, ff::Processing::Average(count), ff::RateCells::STANDARD)
                .is_ok_and(|v| v == view)
    }

    /// The board's shadows hold this cell, NORMAL and the requested `slope`, after the request was applied.
    pub(super) fn applied(&self, own: &Own, slope: Slope) -> bool {
        let scope = own.scope();
        let settings = own.frame_settings();
        let input = |(s, probe): (ff::Settings, f64)| {
            s.offset_nv == self.input.offset_nv && s.vertical == self.vertical() && probe == self.input.probe
        };
        scope.shape.mask() == self.mask
            && scope.shape.trigger() == self.source
            && scope.shape.active().all(|(_, ch)| settings[ch.index()].is_some_and(input))
            && settings[self.source.index()].is_some_and(|(s, _)| s.level_nv == self.edge.level_nv)
            && scope.edge_filter == self.edge.filter
            && scope.holdoff.unwrap_or(ff::HOLDOFF_FS) == self.edge.holdoff_fs
            && scope.s1098 & ff::spu::FIR_BYPASS != 0
            && scope.s226c & ff::trig::AUTO_ENABLE == 0
            && own.session.trigger() == ff::Trigger::Edge { slope, filter: self.edge.filter }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Bench {
    Off,
    #[cfg(test)]
    Synthetic,
}

pub(super) struct Admission {
    count: NonZeroU32,
    view: ff::View,
    /// the qualified cell the request matched, None for the bench override
    cell: Option<&'static Cell>,
    slope: Slope,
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
        if self.bench_average == Bench::Off && !QUALIFIED.iter().any(|c| c.counts(count.get())) {
            return Ok(None);
        }
        let Some(comparator) = now.others[now.shape.trigger().index()].or(now.vertical) else { return Ok(None) };
        let ff::Trigger::Edge { slope: slope @ (Slope::Rising | Slope::Falling), .. } = comparator.trigger()? else {
            return Ok(None);
        };
        let view = now.shape.view(&self.requested_horizontal(&w)?, w.processing, self.cells(&w))?;
        // No paged, compressed, interleaved high-rate or deep transfer is qualified by this path.
        if view.compression != 1 || view.depth != view.points || view.rate > 500_000_000 {
            return Ok(None);
        }
        let cell = QUALIFIED.iter().find(|c| c.asked(self, count.get(), &now, view));
        Ok((cell.is_some() || self.bench_average != Bench::Off).then_some(Admission { count, view, cell, slope }))
    }

    pub(super) fn counted_single(
        &mut self,
        io: &mut impl ff::Io,
        out: &HwShared,
        watch: &mut impl FnMut() -> Result<(), String>,
        now: Asked,
        admission: Admission,
    ) -> Result<Option<Pass>, String> {
        {
            let mut g = lock(out);
            if asked_locked(&g, self.scope(), self.primary) != Some(now) {
                return Ok(Some(Pass::Rearm));
            }
            // A shot is counted only when the screen armed it as a Single: not one a FORCE started (from STOP, by
            // the panel or `:TFORce`), nor a Single sweep the stopped screen takes as its first record. Those, and
            // any FORCE pending at the claim, take the ordinary path; a FORCE after the claim is not taken.
            if g.force || !g.want.as_ref().is_some_and(|w| w.single_armed) {
                return Ok(None);
            }
            // Receipt is sticky even on a failed or cancelled shot; only a new Single stamp may start another.
            self.counted_consumed = Some(now.stamp);
            g.mho_raw.average_generation = Some(now.stamp);
            g.mho_raw.record = None;
            g.mho_raw.average_commit_revision = None;
            if g.mho_raw.average_stop == Some(now.stamp) {
                g.mho_raw.average_abort = Some(now.stamp);
                return Ok(Some(Pass::Rearm));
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
        result.map(Some)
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
        if self.view != admission.view
            || self.scope().shape != now.shape
            || admission.cell.is_some_and(|c| !c.applied(self, admission.slope))
        {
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
                frames.first().map(|f| self.screen_frame(f)).transpose()?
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
