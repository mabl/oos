// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The finite jobs a remote command can wait for with `*OPC?`, `*OPC` and `*WAI`: an autoset, a SIM generation, a
//! SINGLE capture and a STOP until its record is in place (#24). Each gets a token when it starts; a fence taken at the command stays pending until those jobs end,
//! and counts as cancelled when the workflow starts over. A new kind of job that a command waits for gets its token
//! here. A query that reads a result the background computes for the record it asks about waits for it the same way,
//! at most `QUERY_WAIT` (`QueryFence`); a new kind of such result gets its arm of `Awaited`.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OperationState {
    Pending,
    Complete,
    Cancelled,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OperationToken {
    Auto(u64),
    Sim(u64, u64),
    Single(u64),
    Stop(u64),
}
/// The numbers of the jobs and the receipts of the finished ones (ADR 0062).
#[derive(Default)]
pub(super) struct Ledger {
    #[cfg(oos_board = "mho")]
    pub(super) edit: Option<super::request_reset::Edit>,
    #[cfg(oos_board = "mho")]
    pub(super) pending_hold: Option<super::request_reset::Effective>,
    /// the last number given to a job (an autoset or a SINGLE)
    pub serial: u64,
    /// the number of the SINGLE capture armed last
    pub single: u64,
    /// A Single armed explicitly or again after an edit has its receipt but has not reached the acquisition step yet:
    /// that step publishes the settings as they are then, under a new stamp.
    #[cfg(oos_board = "mho")]
    pub single_before_step: bool,
    /// The running own-path Single as the last step armed it, after its `Board::hold_to`
    /// (`Ui::mho_single_qualifiers`).
    #[cfg(oos_board = "mho")]
    pub single_qualifiers: Option<SingleQualifiers>,
    /// the receipts of the finished jobs, the latest 128
    pub completed: std::collections::VecDeque<OperationToken>,
    /// what the remote query being run found still to come for its record (`Ui::query_scope`)
    awaited: std::cell::RefCell<Option<Awaited>>,
    /// what it waited for before, while it runs again
    asked: std::cell::RefCell<Option<Awaited>>,
}

impl Ledger {
    /// The next job's number.
    pub fn next(&mut self) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    /// A SINGLE capture is armed: it gets the next number.
    pub fn arm_single(&mut self) {
        self.arm_single_for_edit();
    }

    pub fn arm_single_for_edit(&mut self) {
        self.single = self.next();
        #[cfg(oos_board = "mho")]
        {
            self.single_before_step = true;
        }
    }
}

/// What identifies a running own-path Single besides the owner's request: its stamp and receipt, and what qualifies its
/// candidates on the screen (the segments, the zones) or names its trigger (the source), which the owner's request of
/// a single input does not carry.
#[cfg(oos_board = "mho")]
#[derive(Clone, PartialEq)]
pub(super) struct SingleQualifiers {
    pub stamp: u64,
    pub receipt: u64,
    pub segments: usize,
    pub zones: Vec<crate::zone::Zone>,
    pub source: (WaveId, Option<u8>),
}

/// Exact finite jobs at the barrier. Later captures never complete a cancelled job.
#[derive(Clone, Debug)]
pub(crate) struct Operations {
    epoch: u64,
    auto: Option<u64>,
    sim: Option<(u64, u64)>,
    single: Option<(u64, bool)>,
    stop: Option<u64>,
}
impl Operations {
    pub(crate) fn state(&self, ui: &Ui) -> OperationState {
        use OperationState::*;
        if self.epoch != ui.workflow_epoch {
            return Cancelled;
        }
        let now = ui.scpi_operations();
        let mut pending = false;
        for (token, active) in [
            (self.auto.map(OperationToken::Auto), self.auto.is_some() && self.auto == now.auto),
            (self.sim.map(|(epoch, id)| OperationToken::Sim(epoch, id)), self.sim.is_some() && self.sim == now.sim),
            (
                self.single.map(|(arm, _)| OperationToken::Single(arm)),
                self.single.is_some() && self.single == now.single,
            ),
            (self.stop.map(OperationToken::Stop), self.stop.is_some() && self.stop == now.stop),
        ] {
            if let Some(token) = token {
                if !ui.ops.completed.contains(&token) {
                    if active {
                        pending = true;
                    } else {
                        return Cancelled;
                    }
                }
            }
        }
        if pending {
            Pending
        } else {
            Complete
        }
    }
}
/// The longest a remote query waits for a result the background computes for the record it asks about, in seconds of
/// the screen's clock (`Ui::now`, which tests set).
pub(crate) const QUERY_WAIT: f64 = 3.0;

/// A result the background computes for the record a query asks about, by its key: never samples, never reply room.
#[derive(Clone, Debug)]
pub(in crate::ui) enum Awaited {
    /// the Bandwidth fold of a record longer than the frame loop measures (bwtest_fold.rs)
    Bandwidth(super::bwtest::Key),
    /// a `:MEASure:ITEM?` value (facts.rs, `fact_meas`): with `capture`, a capture of the current settings first
    /// (`measured_capture_current`), then the worker's `value` of `(source, kind)` (`meas_number_waits`); the value is
    /// asked of the worker by the reading itself
    Measure { capture: bool, value: Option<(WaveId, oos_dsp::measure::Meas)> },
}

/// What a remote query's program waits for (`scpi::Program`, parked as for `*OPC?`): the result of the record it asked
/// about first, at most until `until` (`Ui::now`). The frame loop never waits for it: each pass of the transport asks
/// `waiting`, and the query runs again once the result is there, or answers 9.9E37 when its time is up. It keeps that
/// record while newer captures come (in RUN); only a change of the settings, or its samples gone before they were
/// folded, moves it to the newest record, in the time left. It never answers a value of other settings: a
/// `:MEASure:ITEM?` of a channel in RUN first waits for a capture of the current settings (in STOP the record shown is
/// measured).
#[derive(Clone, Debug)]
pub(crate) struct QueryFence {
    on: Awaited,
    until: f64,
}

impl QueryFence {
    /// The query still waits: its result is still to come, and its time is not up.
    pub(crate) fn waiting(&self, ui: &Ui) -> bool {
        !self.expired(ui)
            && match &self.on {
                Awaited::Bandwidth(key) => ui.bw_pending(key),
                Awaited::Measure { capture, value } => {
                    (*capture && !ui.measured_capture_current())
                        || value.is_some_and(|(source, kind)| ui.meas_number_waits(source, kind))
                }
            }
    }

    pub(crate) fn expired(&self, ui: &Ui) -> bool {
        ui.now >= self.until
    }
}

impl Ui {
    #[cfg(oos_board = "mho")]
    pub(crate) fn dc50_notice(&mut self) {
        self.toast("MHO900: not applied: 50 Ohm (DC, 1 MOhm)");
    }

    /// Runs a remote query that may read a result still to come for its record: what it reads says so
    /// (`query_awaits`), the result is asked of its worker here, and the fence the query can wait on comes back with
    /// the answer. `before`: the fence it waited on, whose record the query keeps (`query_asked`) and whose deadline a
    /// new fence keeps.
    pub(crate) fn query_scope<T>(
        &mut self,
        before: Option<QueryFence>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> (T, Option<QueryFence>) {
        let until = before.as_ref().map_or(self.now + QUERY_WAIT, |fence| fence.until);
        self.ops.asked.replace(before.map(|fence| fence.on));
        self.ops.awaited.replace(None);
        let answer = run(self);
        self.ops.asked.replace(None);
        let fence = self.ops.awaited.take().map(|on| {
            match &on {
                Awaited::Bandwidth(key) => self.bw_ask(key.clone()),
                Awaited::Measure { .. } => {}
            }
            QueryFence { on, until }
        });
        (answer, fence)
    }

    /// In a remote query: a value it reads is a result still to come for its record.
    pub(in crate::ui) fn query_awaits(&self, on: Awaited) {
        self.ops.awaited.replace(Some(on));
    }

    /// In a remote query that waited: the result it waited for.
    pub(in crate::ui) fn query_asked(&self) -> Option<Awaited> {
        self.ops.asked.borrow().clone()
    }

    pub(super) fn scpi_finish_operation(&mut self, token: OperationToken) {
        // Receipts are metadata only, bounded independently of waveform history.
        // An expired fence is interrupted rather than falsely completed.
        let done = &mut self.ops.completed;
        if done.back() != Some(&token) {
            if done.len() == 128 {
                done.pop_front();
            }
            done.push_back(token);
        }
    }
    pub(crate) fn scpi_arm_operation(&mut self) {
        #[cfg(oos_board = "mho")]
        if self.src.mho_own() {
            self.src.hw_counter(None);
        }
        self.ops.arm_single();
        self.single_armed = false;
    }
    pub(crate) fn scpi_operations(&self) -> Operations {
        Operations {
            epoch: self.workflow_epoch,
            auto: self.auto_operation(),
            sim: self.sim_operation(),
            single: (self.m.trig_mode == TrigMode::Single && self.m.run == RunState::Run)
                .then(|| (self.ops.single, self.record_mode())),
            // a STOP of the hardware not yet taken by the step, or waiting for its last record (`Stop::final_until`)
            stop: (self.src.is_hw()
                && self.m.run == RunState::Stop
                && (self.seen.running || self.stop.final_until.is_some()))
            .then_some(self.stop.final_req),
        }
    }
}

#[cfg(test)]
impl Ui {
    /// The receipts at their bound, as after many finished operations: from here on the list takes no more room (the
    /// soak test compares the memory in use from one cycle to the next, `soak.rs`).
    pub(crate) fn scpi_receipts_fill(&mut self) {
        for n in 0.. {
            let before = self.ops.completed.len();
            self.scpi_finish_operation(OperationToken::Single(u64::MAX - n));
            if self.ops.completed.len() == before {
                break;
            }
        }
    }
}
