// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The strip and remote queries take the status and number together.

use super::*;
use crate::board::{lock, mho};

impl Ui {
    pub(crate) fn counter_answer(&self) -> (&'static str, String) {
        let (status, reading) = self.counter_sample();
        let text = match reading {
            Some(r) if self.m.cnt_mode == 2 => r.total.to_string(),
            _ => crate::words::e(self.counter_number(reading).unwrap_or(f64::NAN)),
        };
        (status, text)
    }

    fn counter_number(&self, reading: Option<crate::board::CounterRead>) -> Option<f64> {
        let r = reading?;
        match self.m.cnt_mode {
            2 => Some(r.total as f64),
            1 => r.period,
            _ => r.period.map(f64::recip),
        }
    }

    pub(super) fn mho_counter(&self) -> Option<f64> {
        self.counter_number(self.counter_sample().1)
    }

    pub(super) fn counter_running(&self) -> bool {
        mho::counter_supported()
            && self.m.run == RunState::Run
            && self.m.trig_mode != TrigMode::Single
            && !self.record_mode()
            && !self.auto_running()
    }

    fn counter_sample(&self) -> (&'static str, Option<crate::board::CounterRead>) {
        if !self.m.cnt_on {
            return ("OFF", None);
        }
        let Some(want) = self.counter_want() else { return ("HELD", None) };
        let Source::Hw { shared, .. } = &self.src else { return ("OFF", None) };
        if !self.counter_running() {
            return ("PAUSED", None);
        }
        if self.src.hw_request_moved(&self.m) {
            return ("WAIT", None);
        }
        let g = lock(shared);
        if !g.mho_raw.own || g.mho_raw.owner != mho::retained::Owner::Ready || g.hold || g.counter_want != Some(want) {
            return ("WAIT", None);
        }
        let Some((status, expires)) = g.mho_raw.counter_status else { return ("WAIT", None) };
        if std::time::Instant::now() >= expires {
            return ("STALE", None);
        }
        (status, g.counter)
    }

    pub(super) fn counter_row(&self) -> (String, String) {
        let (status, reading) = self.counter_sample();
        let value = self.counter_number(reading);
        let mode = self.m.cnt_mode.min(2);
        let label = format!("Counter CH{} {}", self.m.cnt_src + 1, CNT_MODES[mode]);
        let shown = match value {
            None => status.into(),
            Some(n) if mode == 2 => fmt_count(n),
            Some(n) => si_digits(n, if mode == 1 { "s" } else { "Hz" }, self.m.cnt_digits as usize),
        };
        (label, shown)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::ui::{mho_band_tests::screen, testkit::q};
    use std::time::{Duration, Instant};

    #[test]
    fn counter_uses_the_level_left_on_the_counted_input() {
        for ch in 0..4 {
            let (mut ui, shared, mut scpi, cv) = screen(ch);
            let other = (ch + 1) % 4;
            mho::test_own_hold((1 << ch) | (1 << other), ch);
            ui.step(0.02);
            let set = format!(
                ":TRIG:EDGE:LEV 0.02;:TRIG:SOUR CHAN{};:TRIG:EDGE:LEV 0.03;:COUN:SOUR CHAN{};:COUN:ENAB ON",
                other + 1,
                ch + 1
            );
            scpi.exec_line(&mut ui, &cv, &set);
            ui.step(0.02);
            let g = lock(&shared);
            let trigger = g.want.as_ref().map(|w| (w.trig.ch, w.trig.level as f32));
            assert_eq!(trigger, Some((other + 1, 0.03)));
            let counted = g.want.as_ref().and_then(|w| w.chans.iter().find(|k| k.ch == ch + 1));
            assert_eq!(counted.map(|k| k.counter_level), Some(Some(0.02)));
        }
    }

    #[test]
    fn counter_held_enable_returns_and_old_readings_never_change_units() {
        for ch in 0..4 {
            let (mut ui, shared, mut scpi, cv) = screen(ch);
            let other = (ch + 1) % 4;
            let set = format!(":COUN:ENAB ON;:COUN:SOUR CHAN{};:COUN:ENAB?;:COUN:STAT?", other + 1);
            assert_eq!(q(&mut scpi, &mut ui, &cv, &set), "0;HELD,9.9E37");
            assert!(ui.held_reply().contains(":COUN:ENAB,1,0"));
            ui.step(0.02);
            assert_eq!(lock(&shared).counter_want, None);
            assert!(ui.m.cnt_on && ui.held_item(Item::CntOn));
            let set = format!(":COUN:SOUR CHAN{};:COUN:ENAB?;:COUN:CURR?", ch + 1);
            assert_eq!(q(&mut scpi, &mut ui, &cv, &set), "1;9.9E37");
            ui.step(0.02);
            assert!(!ui.held_reply().contains(":COUN:ENAB"));
            {
                let mut g = lock(&shared);
                assert_eq!(g.counter_want.map(|w| w.ch), Some(ch));
                g.mho_raw.counter_status = Some(("PERIOD", Instant::now() + Duration::from_secs(60)));
                g.counter = Some(crate::board::CounterRead { period: Some(0.001), total: 0, n: 1 });
            }
            assert_eq!(ui.counter_reading(), Some(1000.));
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":COUN:STAT?"), "PERIOD,1.000000E+03");
            lock(&shared).mho_raw.counter_status = Some(("PERIOD", Instant::now()));
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":COUN:STAT?"), "STALE,9.9E37");
            lock(&shared).mho_raw.counter_status = Some(("PERIOD", Instant::now() + Duration::from_secs(60)));
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":COUN:MODE TOT;:COUN:CURR?"), "9.9E37");
            ui.step(0.02);
            assert!(lock(&shared).counter.is_none());
            {
                let mut g = lock(&shared);
                g.mho_raw.counter_status = Some(("LIVE", Instant::now() + Duration::from_secs(60)));
                g.counter = Some(crate::board::CounterRead { period: None, total: u64::MAX, n: 2 });
            }
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":COUN:STAT?"), format!("LIVE,{}", u64::MAX));
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":COUN:TOT:CLE;:COUN:CURR?"), "9.9E37");
            assert_eq!(q(&mut scpi, &mut ui, &cv, ":STOP;:COUN:STAT?"), "PAUSED,9.9E37");
        }
    }
}
