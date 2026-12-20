// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The acquisition owner services the counter between trigger polls, outside input changes
//! and capture transfers. No waiting for a gate on this thread.

use super::{ff, lock, HwShared, Own};
use crate::board::{CounterRead, CounterWant, Shared};
use oos_hal::mho::counter::{self, Config, Snapshot};

pub(super) fn supported(unit: &super::average_single::Unit) -> bool {
    unit.model == "MHO984" && unit.hw_code == 3 && unit.fpga_version == 0x2026_0110
}

#[derive(Default)]
pub(super) struct Counter {
    active: Option<Active>,
    number: u64,
}

struct Active {
    config: Config,
    epoch: u64,
    want: CounterWant,
    input: ff::Settings,
    filter: ff::EdgeFilter,
    clear_pending: bool,
    due: u64,
    previous: Option<Snapshot>,
    need_baseline: bool,
}

fn request(g: &Shared, revision: u64) -> Option<(CounterWant, u64)> {
    let r = &g.mho_raw;
    if !r.own
        || !super::super::counter_supported()
        || r.owner != super::retained::Owner::Ready
        || g.hold
        || r.revision != revision
    {
        return None;
    }
    Some((g.counter_want?, r.counter_epoch))
}

impl Counter {
    pub(super) fn stop(&mut self, io: &mut impl ff::Io, out: &HwShared) {
        self.deselect(io, &mut lock(out));
    }

    fn deselect(&mut self, io: &mut impl ff::Io, g: &mut Shared) {
        if let Some(active) = self.active.take() {
            io.apply(&[active.config.stop()]);
            g.counter = None;
            g.mho_raw.counter_status = None;
        }
    }
}

impl Own {
    pub(super) fn serve_counter(&mut self, io: &mut impl ff::Io, out: &HwShared, revision: u64) {
        // Admission, one bounded register transaction and publication share the
        // withdrawal lock. No capture transfer or gate wait runs under this guard.
        self.serve_counter_locked(io, lock(out), revision);
    }

    pub(super) fn serve_counter_locked(
        &mut self,
        io: &mut impl ff::Io,
        mut g: std::sync::MutexGuard<'_, Shared>,
        revision: u64,
    ) {
        let shape = self.scope().shape;
        let Some((w, epoch)) = request(&g, revision) else {
            self.counter.deselect(io, &mut g);
            return;
        };
        let Some((_, ch)) = shape.active().find(|(_, ch)| ch.index() == w.ch) else {
            self.counter.deselect(io, &mut g);
            return;
        };
        // The input transition already set this channel's A word, including its calibrated
        // gain and hysteresis. Never overwrite the trigger bank from the counter.
        let input = self.channel_state(w.ch).0;
        let filter = if shape.trigger() == ch { self.scope().edge_filter } else { ff::EdgeFilter::default() };
        let config = Config::new(ch, w.mode == 2, w.digits);
        let now = io.now_us();
        let state = &mut self.counter;
        let same = state.active.as_mut().filter(|a| {
            a.config == config
                && a.input.vertical == input.vertical
                && a.input.offset_nv == input.offset_nv
                && a.input.level_nv == input.level_nv
                && a.filter == filter
        });
        let Some(active) = same else {
            io.apply(&config.configure());
            // Separate source selection from the clear by 500 ms. Start the first
            // full gate at the clear, even if a capture delayed this poll.
            state.active = Some(Active {
                config,
                epoch,
                want: w,
                input,
                filter,
                clear_pending: true,
                due: now + 500_000,
                previous: None,
                need_baseline: false,
            });
            g.counter = None;
            g.mho_raw.counter_status = None;
            return;
        };
        if active.epoch != epoch || active.want != w {
            let clear = active.want.clear != w.clear || active.want == w;
            active.epoch = epoch;
            active.want = w;
            if clear && !active.clear_pending {
                io.apply(&config.clear());
                active.due = now + config.interval_us();
                active.previous = None;
                active.need_baseline = false;
            }
        }
        if now < active.due {
            return;
        }
        active.due = now + config.interval_us();
        if std::mem::take(&mut active.clear_pending) {
            io.apply(&config.clear());
            return;
        }
        let (status, value) = if w.mode == 2 {
            match counter::total(io) {
                Some(total) => ("LIVE", Some(CounterRead { total, ..Default::default() })),
                None => ("UNSTABLE", None),
            }
        } else {
            match counter::snapshot(io) {
                None => {
                    // This request could have loaded a new snapshot. A miss at the next
                    // poll would return that same snapshot with its period flag intact.
                    active.need_baseline = true;
                    ("UNSTABLE", None)
                }
                Some(s) if active.need_baseline => {
                    active.previous = Some(s);
                    active.need_baseline = false;
                    ("WAIT", None)
                }
                Some(s) if active.previous.replace(s) == Some(s) => ("REPEAT", None),
                Some(s) => match config.period(s) {
                    Some(period) => ("PERIOD", Some(CounterRead { period: Some(period), ..Default::default() })),
                    None => ("INVALID", None),
                },
            }
        };
        state.number += 1;
        g.counter = value.map(|r| CounterRead { n: state.number, ..r });
        let expiry = std::time::Instant::now() + std::time::Duration::from_micros(config.interval_us() * 2);
        g.mho_raw.counter_status = Some((status, expiry));
    }
}
