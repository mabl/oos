// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own edge trigger's holdoff and AUTO timers.

use super::{
    auto_ticks, trig, Femtoseconds, Io, Scope, Seq, Sweep, TimerTicks, View, HOLDOFF_FS, POLL_WAIT_US, TRIGGER_LIMIT_US,
};

/// Stock's holdoff range is 8 ns to 10 s (MHO900 data sheet).
pub const HOLDOFF_STOCK_MAX_FS: i64 = 10_000_000_000_000_000;
/// Reserve the existing worst-case budget for the record and AUTO timeout, and one gate poll, out of the wait
/// limit. A holdoff that raises the AUTO interval must also fit, even if the scope is currently in NORMAL.
pub const HOLDOFF_LIVE_MAX_FS: i64 =
    (TRIGGER_LIMIT_US - POLL_WAIT_US) as i64 * 1_000_000_000 - crate::mho::horizontal::FRAME_TIME_MAX_FS;

pub fn check_holdoff(holdoff_fs: i64) -> Result<(), &'static str> {
    if !(HOLDOFF_FS..=HOLDOFF_STOCK_MAX_FS).contains(&holdoff_fs) {
        return Err("holdoff outside the stock range (8 ns to 10 s)");
    }
    if holdoff_fs > HOLDOFF_LIVE_MAX_FS {
        return Err("holdoff exceeds the own capture wait budget (990 ms maximum)");
    }
    Ok(())
}

impl<I: Io> Seq<'_, I> {
    /// The stock type code is 4 (its hardware meaning is open, G-ACQ-28). Write the type first with the old high
    /// time, then the low word and the high word of the new time, in 4 ns ticks.
    pub(super) fn holdoff(&mut self, time_fs: i64) {
        self.s.s2088 = (self.s.s2088 & !trig::HOLDOFF_TYPE_FIELD) | super::HOLDOFF_TYPE << trig::HOLDOFF_TYPE_SHIFT;
        self.w(trig::HOLDOFF, self.s.s2088);
        let TimerTicks(q) = TimerTicks::from_fs(Femtoseconds(time_fs));
        self.s.s2088 = (self.s.s2088 & !trig::HOLDOFF_HIGH) | ((q >> 32) as u32 & trig::HOLDOFF_HIGH);
        self.w(trig::HOLDOFF_LOW, q as u32);
        self.w(trig::HOLDOFF, self.s.s2088);
        self.s.holdoff = (time_fs != HOLDOFF_FS).then_some(time_fs);
    }

    /// AUTO's enable and timers, in stock order. The interval, but not the timeout, depends on holdoff.
    pub(super) fn auto(&mut self, sweep: Sweep, timebase_fs: i64) {
        let enable = if sweep == Sweep::Auto { trig::AUTO_ENABLE } else { 0 };
        self.s.s226c = (self.s.s226c & !(trig::AUTO_ENABLE | trig::AUTO_AUXILIARY)) | enable;
        self.w(trig::AUTO, self.s.s226c);
        let (interval, timeout) = auto_ticks(timebase_fs, self.s.holdoff.unwrap_or(HOLDOFF_FS));
        self.w(trig::AUTO_INTERVAL, interval);
        self.w(trig::AUTO_TIMEOUT, timeout);
    }
}

impl Scope {
    /// Set holdoff with nothing armed, then refresh both AUTO timers at the current time base.
    pub(super) fn set_holdoff(
        &mut self,
        io: &mut impl Io,
        time_fs: i64,
        sweep: Sweep,
        v: &View,
    ) -> Result<(), &'static str> {
        check_holdoff(time_fs)?;
        let Femtoseconds(time_fs) = TimerTicks::from_fs(Femtoseconds(time_fs)).to_fs();
        if time_fs != self.holdoff.unwrap_or(HOLDOFF_FS) {
            self.with(io, |q| {
                q.holdoff(time_fs);
                q.auto(sweep, v.h.timebase_fs);
            });
        }
        Ok(())
    }
}
