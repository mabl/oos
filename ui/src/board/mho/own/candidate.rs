// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host preview only. Only simulation can take a preview through the stopped HAL preflight.

mod simulation;
pub(super) use simulation::Shadows;

use super::{calibrated, counter, effective_at, ff, Asked, Own, Sweep};
use crate::board::evaluate::{evaluate, Evaluation, Settings};
use crate::board::mho::evaluate::{Plan, Snapshot};
use crate::board::{CounterWant, Shared};
use crate::model::{AcqMode, Coupling, TrigMode, TrigType};
use oos_hal::mho::start_inputs::fitted;

/// Bound at hand-over. The payloads are the five checked calibration files in layout_books order.
pub(super) struct Start {
    pub shape: ff::AcquisitionShape,
    pub channels: usize,
    pub selector: u32,
    /// Owner admission at hand-over, including the explicit counter opt-in.
    pub counter_enabled: bool,
    pub payloads: [Vec<u8>; 5],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Request {
    pub settings: Settings,
    /// Physical input and its saved level at the probe tip.
    pub counter: Option<(CounterWant, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Demand {
    pub displayed: u32,
    pub shape: ff::AcquisitionShape,
    pub counter: Option<CounterWant>,
}

pub(super) struct Candidate {
    channels: usize,
    pub requested: Request,
    pub current: ff::Scope,
    pub desired: Demand,
    pub evaluated: Evaluation<Plan>,
    pub asked: Asked,
    pub inputs: [Option<(ff::Settings, ff::Cal)>; 4],
    books: [Option<ff::Book>; 4],
    pub conversion: ff::Conversion,
    pub counter_hold: Option<&'static str>,
}

impl Candidate {
    fn same_capture(&self, other: &Self) -> bool {
        self.desired == other.desired
            && self.asked == other.asked
            && self.evaluated.plan.view == other.evaluated.plan.view
            && self.inputs == other.inputs
    }

    pub fn qualification_hold(&self) -> &'static str {
        if self.desired.displayed != self.desired.shape.mask() {
            "hidden input publication is unqualified"
        } else {
            "capture retirement and first-frame freshness are unqualified"
        }
    }
}

fn check_applied(owner: &Own) -> Result<(), &'static str> {
    for (_, ch) in owner.scope().shape.active() {
        let afe = if ch == owner.primary {
            &owner.afe
        } else {
            &owner.others[ch.index()].as_ref().ok_or("missing applied input")?.afe
        };
        if afe.words()[0x2f] & 1 != 0 {
            return Err("applied input requires 1 MOhm");
        }
    }
    Ok(())
}

/// Take under the request lock, then evaluate outside it. A later trial has the same revision.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Generation {
    edit: u64,
    revision: u64,
    epoch: u64,
    stamp: u64,
    trial: Option<(u64, u64)>,
    stopped: bool,
    stop_request: u64,
}

impl Generation {
    /// Reserve the edit under the request lock before either evaluation can finish.
    pub fn accept(g: &mut Shared, request: Request) -> Edit {
        g.mho_raw.layout_edit += 1;
        if !g.hold {
            g.mho_raw.running_layout_edit = g.mho_raw.layout_edit;
        }
        Edit { observed: Self::observe(g), request }
    }

    fn observe(g: &Shared) -> Generation {
        Generation {
            edit: g.mho_raw.layout_edit,
            revision: g.mho_raw.revision,
            epoch: g.mho_raw.counter_epoch,
            stamp: g.stamp,
            trial: g.mho_raw.single_trials,
            stopped: g.hold,
            stop_request: g.final_req,
        }
    }
}

pub(super) struct Edit {
    observed: Generation,
    request: Request,
}

impl Edit {
    pub fn prepare(self, start: &Start, owner: &Own) -> Proposal {
        let Self { observed, request } = self;
        Proposal { observed, request, result: start.plan(owner, request, observed.stopped, observed.stamp) }
    }
}

pub(super) struct Proposal {
    observed: Generation,
    pub request: Request,
    pub result: Result<Candidate, String>,
}

#[derive(Default)]
pub(super) struct Pending {
    pub next: Option<Proposal>,
}

impl Pending {
    /// Simulate publication on the host. A refusal supersedes queued work but leaves the applied
    /// state and retained conversion intact. STOP edits only replace the next-capture preview.
    pub fn publish(&mut self, g: &mut Shared, mut proposal: Proposal) -> Result<Generation, &'static str> {
        if !g.mho_raw.own
            || g.mho_raw.owner != super::retained::Owner::Ready
            || proposal.observed != Generation::observe(g)
        {
            return Err("superseded proposal");
        }
        let unchanged = self.next.as_ref().is_some_and(|old| {
            !old.observed.stopped
                && old.observed.stop_request == g.final_req
                && match (&old.result, &proposal.result) {
                    (Ok(a), Ok(b)) => a.same_capture(b),
                    (Err(a), Err(b)) => a == b && old.request == proposal.request,
                    _ => false,
                }
        });
        if !g.hold && !unchanged {
            super::advance(g);
            g.mho_raw.counter_epoch += 1;
            g.force = false;
        }
        proposal.observed = Generation::observe(g);
        let generation = proposal.observed;
        self.next = Some(proposal);
        Ok(generation)
    }

    /// Check again at the owner boundary. Even a current plan always returns a qualification hold.
    pub fn hold(&self, g: &Shared, owner: &mut Own, generation: Generation) -> &str {
        match self.checked(g, owner, generation) {
            Err(reason) => reason,
            Ok(_) if owner.session.configured().is_err() => "capture or playback pending",
            Ok(plan) => plan.qualification_hold(),
        }
    }

    fn checked(&self, g: &Shared, owner: &Own, generation: Generation) -> Result<&Candidate, &str> {
        let Some(next) = &self.next else { return Err("no proposal") };
        if !owner.session.can_request_stop() || !g.mho_raw.own || g.mho_raw.owner != super::retained::Owner::Ready {
            return Err("owner unavailable");
        }
        if g.hold {
            return Err("stopped");
        }
        if generation != Generation::observe(g) || next.observed != generation {
            return Err("superseded proposal");
        }
        if g.mho_raw.inflight || g.mho_raw.page.is_some() {
            return Err("capture or playback pending");
        }
        let plan = next.result.as_ref().map_err(String::as_str)?;
        if plan.current != owner.scope() {
            return Err("applied layout changed");
        }
        // A staged trigger or a changed termination can leave every Scope word unchanged.
        check_applied(owner)?;
        if owner
            .session
            .check_layout(plan.channels, &owner.unit_limits, plan.desired.shape, plan.evaluated.plan.view)
            .is_err()
        {
            return Err("layout no longer eligible");
        }
        let trial = generation.trial.filter(|t| t.0 == generation.stamp).map_or(0, |t| t.1);
        let asked = Asked { revision: generation.revision, trial, ..plan.asked };
        if asked.single_arm().is_some_and(|a| owner.single_done.is_some_and(|done| done.answers(&a))) {
            return Err("Single already answered");
        }
        Ok(plan)
    }
}

impl Start {
    pub fn plan(&self, owner: &Own, requested: Request, stopped: bool, stamp: u64) -> Result<Candidate, String> {
        let current = owner.scope();
        if !owner.session.can_request_stop() {
            return Err("no configured acquisition".into());
        }
        if !matches!(self.channels, 2 | 4) || self.selector != owner.book.model {
            return Err("invalid unit binding".into());
        }
        fitted(self.shape, self.channels)?;
        check_applied(owner)?;
        let mut m = requested.settings;
        if m.mode != AcqMode::Normal || m.trigger != TrigType::Edge || m.logic {
            return Err("layout changes require analog Normal Edge".into());
        }
        let source = ff::AnalogChannel::from_index(m.source.ok_or("no analog source")?)?;
        let displayed = m.inputs.iter().enumerate().fold(0, |mask, (i, k)| mask | (u32::from(k.on) << i));
        let mut mask = displayed | source.mask();
        let counter_hold = match requested.counter {
            None => None,
            Some(_) if stopped => Some("counter stopped"),
            Some(_) if m.sweep == TrigMode::Single => Some("counter requires continuous acquisition"),
            Some(_) if !self.counter_enabled => Some("counter disabled"),
            Some(_) if !counter::supported(&owner.average_unit) => Some("counter unavailable on this unit"),
            Some((w, _)) if w.ch >= self.channels || w.mode > 2 => Some("unsupported counter request"),
            Some((w, level)) if w.ch != source.index() && !level.is_finite() => Some("invalid counter level"),
            Some((w, _)) => {
                mask |= 1 << w.ch;
                None
            }
        };
        let counter = requested.counter.filter(|_| counter_hold.is_none());
        let shape = fitted(ff::AcquisitionShape::from_mask(mask, source)?, self.channels)?;
        let desired = Demand { displayed, shape, counter: counter.map(|c| c.0) };
        // Evaluate the acquired inputs together. The display flags remain the user's own.
        for (i, input) in m.inputs.iter_mut().enumerate() {
            input.on = mask & (1 << i) != 0;
            if input.on && input.coupling == Coupling::Dc50 {
                return Err("layout changes require 1 MOhm".into());
            }
        }
        let books = ff::layout_books(self.payloads.each_ref().map(Vec::as_slice), self.selector, shape)?;
        let mut limits = [None, None, None, None];
        for (lane, ch) in shape.active() {
            let book = books[lane].as_ref().ok_or("missing target calibration")?;
            limits[ch.index()] = Some([book.offset_limits(ff::Band::Full), book.offset_limits(ff::Band::Limit20)]);
        }
        let ctx = Snapshot {
            start: shape,
            memory: owner.unit_limits.mem(shape.lanes() as usize, false),
            seeded: true,
            stray: false,
            fast_1k: crate::board::mho::fast_1k(),
            limits: limits.each_ref().map(Option::as_ref),
        };
        let mut evaluated = evaluate(&m, &ctx)?;
        for (i, k) in evaluated.effective.inputs.iter_mut().enumerate() {
            k.on = requested.settings.inputs[i].on;
        }
        owner.session.check_layout(self.channels, &owner.unit_limits, shape, evaluated.plan.view)?;
        let diff = ff::CarriedDifferences::between(current, shape);
        if diff != ff::CarriedDifferences::default() {
            return Err(format!("unqualified carried fields: {diff:?}"));
        }
        let want = &mut evaluated.plan.want;
        if let Some((w, level)) = counter.filter(|(w, _)| w.ch != source.index()) {
            want.chans.iter_mut().find(|c| c.ch == w.ch + 1).ok_or("missing counter input")?.counter_level =
                Some(level);
        }
        let asked = effective_at(shape, want, stamp, false, false).ok_or("invalid target request")?;
        let sweep = if asked.auto { Sweep::Auto } else { Sweep::Normal };
        let mut inputs = [None, None, None, None];
        for (lane, ch) in shape.active() {
            let i = ch.index();
            let w = if ch == source { asked.vertical } else { asked.others[i] }.ok_or("missing input")?;
            let book = books[lane].as_ref().ok_or("missing target book")?;
            inputs[i] = Some(calibrated(&w, sweep, |v| book.cal(&v))?);
        }
        let conversion = ff::Conversion::direct(shape, evaluated.plan.view, |ch| {
            let i = ch.index();
            (inputs[i].as_ref().expect("checked active input").0, f64::from(evaluated.effective.inputs[i].probe))
        });
        Ok(Candidate {
            channels: self.channels,
            requested,
            current,
            desired,
            evaluated,
            asked,
            inputs,
            books,
            conversion,
            counter_hold,
        })
    }
}
