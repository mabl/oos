// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `:COUNter`: `ENABle`, `MODE` and `NDIGits` of the frequency counter, declared in settings/meters.rs, and by hand
//! `SOURce`, `CURRent?` and `TOTalize:CLEar`. A new `:COUNter` setting is a row of that table, another command goes
//! into `counter_cmd` here; either with its query in ui/tests/scpi.txt, docs/scpi.md gets the row's line from the
//! table, the other's by hand (AGENTS.md).

use super::{e, kw, t, Scpi};
use crate::ui::Ui;

impl Scpi {
    pub(super) fn counter_cmd(&mut self, ui: &mut Ui, n: &[&str], query: bool, arg: &str) -> Option<Vec<u8>> {
        if !crate::board::Board::counter(crate::board::board()) {
            self.push_err(format!(
                "-241,\"Hardware missing\" no frequency counter on the {}",
                oos_hal::model::platform().caps.name
            ));
            return None;
        }
        let slices = &crate::settings::meters::COUNTER_SLICES;
        #[cfg(oos_board = "mho")]
        if n.len() == 1 && query && ui.src.mho_own() {
            if kw(n[0], "ENABle") {
                return t(if ui.capture_value(|m| m.cnt_on && m.ch[m.cnt_src].on) { "1" } else { "0" });
            }
            if kw(n[0], "STATus") {
                let (status, value) = ui.counter_answer();
                return t(&format!("{status},{value}"));
            }
            if kw(n[0], "CURRent") {
                return t(&ui.counter_answer().1);
            }
        }
        if let Some(r) = self.meter_cmd(ui, slices, n, query, arg, |m| &mut m.cnt_src) {
            #[cfg(oos_board = "mho")]
            if !query && !ui.m.cnt_on && ui.src.mho_own() {
                // OFF followed by ON in the same line starts a new count.
                ui.src.hw_counter(None);
            }
            return r;
        }
        let n0 = n.first().copied().unwrap_or("");
        if n.len() == 1 && kw(n0, "CURRent") && query {
            return t(&e(ui.counter_value()));
        }
        if n.len() == 2 && kw(n0, "TOTalize") && kw(n[1], "CLEar") && !query {
            ui.counter_clear();
            return None;
        }
        self.push_err(format!("-113,\"Undefined header\" :COUNter:{}", n.join(":")));
        None
    }
}
