// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! One host capture through the existing owner. No live board implements SimulatedIo.

use super::super::{empty_frame, lock, retained, store_channel, Asked, HwShared, Other, Pass};
use super::{ff, Candidate, Generation, Own, Pending, Shared};

/// Simulation supplies the complete hand-over state, including inputs outside the initial mask.
pub(in crate::board::mho::own) struct Shadows {
    pub adc: oos_hal::mho::adc_start::Shadows,
    pub afe: [ff::AfeShadow; 4],
}

impl Candidate {
    fn install(&self, owner: &mut Own, shadows: &Shadows) {
        owner.primary = self.desired.shape.trigger();
        owner.others = [None, None, None, None];
        for (lane, ch) in self.desired.shape.active() {
            let i = ch.index();
            let (settings, probe) = self.conversion.input(i).expect("checked conversion");
            let cal = self.inputs[i].as_ref().expect("checked calibration").1.clone();
            let book = self.books[lane].as_ref().expect("checked book").clone();
            let afe = shadows.afe[i];
            if ch == owner.primary {
                (owner.settings, owner.probe, owner.cal, owner.book, owner.afe) = (settings, probe, cal, book, afe);
            } else {
                owner.others[i] = Some(Other { settings, probe, cal, book, afe });
            }
        }
        owner.view = self.conversion.view();
        owner.bank = 0;
        owner.single_done = None;
        owner.waiting = false;
        owner.refused = None;
    }
}

impl Pending {
    fn current(&self, g: &Shared, generation: Generation) -> bool {
        Generation::observe(g) == generation
            && !g.hold
            && g.mho_raw.own
            && g.mho_raw.owner == retained::Owner::Ready
            && !g.mho_raw.inflight
            && g.mho_raw.page.is_none()
    }

    /// Only a read already admitted in RUN can finish for a frozen Normal record.
    /// Resume advances the revision. An edit accepted before STOP also supersedes
    /// this capture, even if its evaluation has yet to publish a new revision.
    fn can_publish(&self, g: &Shared, generation: Generation) -> bool {
        if !g.hold {
            return self.current(g, generation);
        }
        g.mho_raw.own
            && g.mho_raw.owner == retained::Owner::Ready
            && g.mho_raw.revision == generation.revision
            && g.mho_raw.running_layout_edit == generation.edit
    }

    /// Only post-admission faults escape to the owner's terminal failure path. The mock supplies
    /// one ready frame. A missing gate here ends the test capture without a second dispatch.
    pub(in crate::board::mho::own) fn simulate(
        &self,
        owner: &mut Own,
        io: &mut impl ff::SimulatedIo,
        out: &HwShared,
        generation: Generation,
        shadows: &mut Shadows,
    ) -> Result<Pass, String> {
        let Ok(plan) = self.checked(&lock(out), owner, generation) else { return Ok(Pass::Held) };
        let shape = plan.desired.shape;
        let view = plan.evaluated.plan.view;
        let applied = owner.frame_settings().map(|s| s.map(|x| x.0));
        for (_, ch) in owner.scope().shape.active() {
            let afe = if ch == owner.primary { owner.afe } else { owner.others[ch.index()].as_ref().unwrap().afe };
            if shadows.afe[ch.index()] != afe {
                return Ok(Pass::Held);
            }
        }
        let inputs = plan.inputs.each_ref().map(|s| s.as_ref().map(|(setting, cal)| (cal, *setting)));
        let trigger = plan.asked.vertical.expect("checked comparator").trigger()?;
        let holdoff = plan.asked.holdoff?;
        // An outstanding synchronous transfer owns the session until it finishes. Playback
        // after a completed read still needs the full stop before configuration.
        owner.idle(io);
        let apply = match owner.session.configured()?.prepare_simulated_layout(
            (plan.channels, &owner.unit_limits),
            (&mut shadows.adc, &mut shadows.afe),
            applied,
            shape,
            inputs,
            view,
            trigger,
        ) {
            Ok(apply) => apply,
            Err(reason) => {
                let mut g = lock(out);
                if !self.current(&g, generation) {
                    return Ok(Pass::Rearm);
                }
                g.status = reason;
                return Ok(Pass::Held);
            }
        };
        {
            let mut g = lock(out);
            if !self.current(&g, generation) {
                return Ok(Pass::Rearm);
            }
            g.mho_raw.record = None;
            g.mho_raw.frame_revision = None;
            g.force = false;
            g.counter_want = plan.desired.counter;
        }
        owner.counter.stop(io, out);
        apply(io)?;
        // A superseding edit cannot undo completed writes. Keep the actual layout for replanning.
        plan.install(owner, shadows);
        owner.session.configured()?.set_holdoff(io, holdoff, owner.settings.sweep, &view)?;
        if !self.current(&lock(out), generation) {
            return Ok(Pass::Rearm);
        }
        owner.session.arm_simulated_layout(io)?;
        {
            let g = lock(out);
            if !self.current(&g, generation) {
                drop(g);
                owner.idle(io);
                return Ok(Pass::Rearm);
            }
            if plan.desired.counter.is_some() {
                owner.serve_counter_locked(io, g, generation.revision);
            }
        }
        let gate = owner.session.armed()?.gate(io)?;
        // Admit playback under the request lock. Once admitted, finish this synchronous
        // transfer outside the lock, including on STOP or withdrawal.
        if !self.current(&lock(out), generation) {
            owner.counter.stop(io, out);
            owner.idle(io);
            return Ok(Pass::Rearm);
        }
        let n = gate.ok_or("no simulated frame")?;
        let frames = owner.session.armed()?.read(io, n)?;
        let [raw] = frames.as_slice() else { return Err("expected one simulated frame".into()) };
        let conversion = owner.conversion();
        if conversion != plan.conversion {
            return Err("layout conversion changed".into());
        }
        let mut frame = empty_frame(&view);
        for (_, ch) in shape.active().filter(|(_, ch)| plan.desired.displayed & ch.mask() != 0) {
            store_channel(&mut frame, &conversion, ch, &raw.codes).map_err(|e| e.to_string())?;
        }
        // The retained reader has no visibility mask. Withhold paging for hidden inputs.
        let record =
            if plan.desired.displayed == shape.mask() { owner.retained(owner.seq + 1, 0, conversion) } else { None };
        let mut g = lock(out);
        if !self.can_publish(&g, generation) {
            drop(g);
            owner.counter.stop(io, out);
            owner.idle(io);
            return Ok(Pass::Rearm);
        }
        owner.seq += 1;
        crate::board::mho::frames::publish_locked(&mut g, frame, owner.seq, generation.stamp);
        g.mho_raw.record = record;
        let stopped = g.hold;
        drop(g);
        if stopped {
            owner.counter.stop(io, out);
        }
        if stopped || plan.asked.single {
            owner.idle(io);
        }
        if plan.asked.single {
            let trial = generation.trial.filter(|t| t.0 == generation.stamp).map_or(0, |t| t.1);
            owner.single_done = Asked { revision: generation.revision, trial, ..plan.asked }.single_arm();
        } else {
            owner.bank = 1;
        }
        Ok(Pass::Published(1))
    }
}
