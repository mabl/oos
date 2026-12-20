// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! ADR 0108 and ADR 9002: decide resets at the end of one acquisition edit.
//! Panel holds still land at the step and SCPI holds at the command.

use super::Ui;
#[cfg(oos_board = "mho")]
use crate::{board::mho, model::*, settings::Resets};

#[cfg(oos_board = "mho")]
#[derive(PartialEq)]
pub(super) struct Effective {
    model: Box<Model>,
    plan: Option<oos_hal::mho::first_frame::View>,
}

#[cfg(oos_board = "mho")]
impl Effective {
    fn new(m: &Model) -> Self {
        Self::from_held(mho::held_model(m))
    }

    fn from_held(mut m: Model) -> Self {
        Self::normalize(&mut m);
        Self::resolved(Box::new(m))
    }

    fn resolved(model: Box<Model>) -> Self {
        Self { plan: mho::held_view(&model), model }
    }

    fn normalize(model: &mut Model) {
        // The channel still carries its request during the high-rate hold.
        for c in 0..NCH {
            model.ch[c].bw = model.effective_bw(c);
            // Compare the effective display scale. Two stored quotients
            // can describe the same binary32 position on the same row.
            let display = model.ch[c].connector_scale();
            model.ch[c].set_connector_scale(display);
            if !model.ch[c].on {
                model.ch[c].coupling = Coupling::Dc;
                model.ch[c].bw = BW_AUTO;
            }
        }
        // Pulse uses DC and its polarity. Edge does not consume any
        // width settings. Keep the dormant values on the real screen.
        if model.trig_type == TrigType::Pulse {
            model.trig_coup = TrigCoup::Dc;
            model.slope = Slope::Rise;
        } else {
            model.trig_when = WhenKind::Gt;
            model.trig_pol = Pol::Pos;
            model.trig_t1 = 0.;
            model.trig_t2 = 0.;
        }
        model.mho_rate_held = false;
        // The owner consumes the count and profile only in their respective modes.
        if model.acq != AcqMode::Average {
            model.avg_count = mho::OWN_AVERAGES[0];
            model.avg_hw = false;
        }
        if model.acq != AcqMode::HiRes {
            model.mho_hires_eight = false;
        }
        model.trig_kept = Default::default();
        model.sweep_before_single = TrigMode::Auto;
        model.active = 0;
        model.pane_visible = false;
        model.status = TrigStatus::Wait;
        model.hw_stamp = 0;
        model.hw_avg_clear = 0;
    }

    /// Resolve only accepted edits that asked for a reset. Equal held
    /// settings use one preview for the current board limits. Keep that
    /// view until the actual hold, which can see different rate cells.
    fn unchanged(mut before: Box<Model>, after: &Model) -> Option<Box<Model>> {
        let old = before.delay;
        before.delay = after.delay;
        let delay_only = *before == *after;
        // The position limit is symmetric and independent of position.
        // For a drag, resolve the outer point first. If it fits, both fit.
        let swap = delay_only && after.delay.abs() > old.abs();
        before.delay = if swap { after.delay } else { old };
        let position = before.delay;
        mho::apply_holds(&mut before);
        Self::normalize(&mut before);
        if delay_only {
            if old == after.delay {
                return Some(before);
            }
            if before.delay == position {
                return None;
            }
        }
        // At the ends compare both held values, including binary32
        // rounding at the last sample. Also resolve any other edits here.
        let mut next = after.clone();
        if swap {
            next.delay = old;
        }
        mho::apply_holds(&mut next);
        Self::normalize(&mut next);
        (*before == next).then_some(before)
    }
}

#[cfg(oos_board = "mho")]
pub(super) struct Edit {
    before: Box<Model>,
    pub(super) written: bool,
    resets: Option<Resets>,
}

impl Ui {
    /// Nested controls (a knob stepping a menu row) contribute to one edit.
    /// Only accepted acquisition writes can defer their row's reset.
    pub(crate) fn request_edit<T>(&mut self, edit: impl FnOnce(&mut Self) -> T) -> T {
        #[cfg(oos_board = "mho")]
        if self.ops.edit.is_none() && mho::own_seeded() && self.own_holdoff_active() {
            self.ops.edit = Some(Edit { before: Box::new(self.m.clone()), written: false, resets: None });
            let result = edit(self);
            if self.ops.edit.as_ref().is_some_and(|e| e.written) {
                if let Some(start) = mho::selection::Start::current() {
                    self.restore_selection(start);
                }
            }
            if let Some(Edit { before, resets: Some(scope), .. }) = self.ops.edit.take() {
                let same = Effective::unchanged(before, &self.m);
                if let Some(model) = same.filter(|m| self.own_holdoff_active() && self.qualifiers_match(m)) {
                    // A later no-op can see new rate cells. Only the actual
                    // hold can settle the first edit's outstanding comparison.
                    self.ops.pending_hold.get_or_insert_with(|| Effective::resolved(model));
                } else {
                    self.ops.pending_hold = None;
                    self.settings_changed_by(scope);
                }
            }
            return result;
        }
        edit(self)
    }

    #[cfg(oos_board = "mho")]
    fn qualifiers_match(&self, m: &Model) -> bool {
        !self.single_armed
            || self.ops.single_qualifiers.as_ref().is_none_or(|q| {
                q.segments == m.segments && q.zones == m.zones.as_slice() && q.source == (m.trigger_wave(), m.trig_la)
            })
    }

    #[cfg(oos_board = "mho")]
    pub(super) fn expected_hold(&self) -> bool {
        self.ops
            .pending_hold
            .as_ref()
            .is_some_and(|expected| self.own_holdoff_active() && *expected == Effective::new(&self.m))
    }

    #[cfg(oos_board = "mho")]
    pub(super) fn hold_needs_reset(&mut self, notice: bool) -> bool {
        let Some(expected) = self.ops.pending_hold.take() else { return notice };
        if !self.own_holdoff_active() {
            return notice;
        }
        // Compare the actual outcome, without running the holds a second
        // time. A change of rate cells can arrive without a hold notice.
        if notice {
            expected != Effective::from_held(self.m.clone())
        } else {
            expected.plan != mho::held_view(&self.m)
        }
    }

    #[cfg(oos_board = "mho")]
    pub(super) fn source_stays(&self) -> bool {
        self.ops.edit.as_ref().is_some_and(|edit| mho::same_trigger_input(&edit.before, &self.m))
    }

    #[cfg(oos_board = "mho")]
    pub(super) fn defer_request_reset(&mut self, scope: Resets) -> bool {
        let Some(edit) = self.ops.edit.as_mut().filter(|e| e.written) else { return false };
        if edit.resets != Some(Resets::Statistics) {
            edit.resets = Some(scope);
        }
        true
    }
}

#[cfg(oos_board = "mho")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delay_drag_agrees_with_two_full_projections_at_both_ends() {
        let (ui, ..) = crate::ui::mho_band_tests::screen(0);
        let positions = [-1.0, -0.5, -4e-6, 0.0, 4e-6, 4.0001e-6, 0.5, 1.0];
        for from in positions {
            let mut before = ui.m.clone();
            before.delay = from;
            let held = Effective::new(&before);
            for to in positions {
                let mut after = before.clone();
                after.delay = to;
                let same = Effective::unchanged(Box::new(before.clone()), &after);
                assert_eq!(same.is_some(), held == Effective::new(&after), "{from} to {to}");
                if let Some(model) = same {
                    assert!(Effective::resolved(model) == held);
                }
            }
        }
    }

    #[test]
    fn the_effective_setup_ignores_progress_but_includes_the_plan_and_qualifiers() {
        let (ui, ..) = crate::ui::mho_band_tests::screen(0);
        let mut m = ui.m.clone();
        let before = Effective::new(&m);
        m.hw_stamp += 1;
        m.hw_avg_clear += 1;
        m.status = TrigStatus::Triggered;
        m.ch[0].bw = BW_20M;
        assert!(Effective::new(&m) == before);
        m.segments = 2;
        assert!(Effective::new(&m) != before);
        m.segments = 0;
        // Losing the high-rate cell changes the plan even when all
        // channels already ask for 20 MHz.
        for ch in &mut m.ch {
            ch.bw = BW_20M;
        }
        let fast = Effective::new(&m);
        mho::test_stray_ready(false);
        let slow = Effective::new(&m);
        mho::test_stray_ready(true);
        #[cfg(target_os = "linux")]
        {
            assert_ne!(fast.plan, slow.plan);
            assert!(fast != slow);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (fast, slow);
    }
}
