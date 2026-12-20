// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Differences for the next capture. A stopped record has its own rate, depth and preamble.

use super::{Item, Ui};
use crate::model::*;

#[derive(Default)]
pub(super) struct Holds(Vec<Row>);

struct Row {
    item: Item,
    header: String,
    request: String,
    effective: String,
    reason: String,
}

impl Holds {
    fn row(&self, item: Item) -> Option<&Row> {
        self.0.iter().find(|r| r.item == item)
    }

    fn entered(&self, old: &Self) -> Vec<String> {
        self.0
            .iter()
            .filter(|r| old.row(r.item).is_none_or(|last| last.reason != r.reason))
            .map(|r| match r.item {
                Item::AcqMode => "the acquisition mode".into(),
                Item::AcqDepth | Item::TrigHoldoff => r.reason.clone(),
                Item::HScale => "the time base".into(),
                _ => r.header.clone(),
            })
            .collect()
    }

    fn add<T: ToString + PartialEq>(
        &mut self,
        item: Item,
        header: impl Into<String>,
        a: T,
        b: T,
        reason: impl Into<String>,
    ) {
        if a != b {
            self.0.push(Row {
                item,
                header: header.into(),
                request: a.to_string(),
                effective: b.to_string(),
                reason: reason.into(),
            });
        }
    }

    fn offsets(&mut self, ui: &Ui, m: &Model) {
        for (c, asked) in ui.requested_offsets().into_iter().enumerate().take(n_ch()) {
            let Some(v) = asked.filter(|&v| v != m.ch[c].offset) else { continue };
            let why =
                if ui.own_scale_editor() { "Calibrated gain and bandwidth limit" } else { "Input range at this gain" };
            self.add(Item::ChOffset(c), format!(":CHAN{}:OFFS", c + 1), v, m.ch[c].offset, why);
        }
    }

    fn reply(mut self) -> String {
        self.0.sort_unstable_by(|a, b| a.header.cmp(&b.header));
        let rows: Vec<_> = self.0.into_iter().map(|r| format!("{},{},{}", r.header, r.request, r.effective)).collect();
        format!("\"{}\"", rows.join(";"))
    }
}

impl Ui {
    pub(super) fn refresh_holds(
        &mut self,
        #[cfg(oos_board = "mho")] start: Option<crate::board::mho::selection::Start>,
    ) {
        if self.record_mode() || self.auto_running() {
            return;
        }
        let next = self.holds_for(
            &self.m,
            #[cfg(oos_board = "mho")]
            start,
        );
        let entered = next.entered(&self.holds);
        self.holds = next;
        if !entered.is_empty() {
            self.toast(&format!("not applied: {}", entered.join(", ")));
        }
    }

    pub(crate) fn held_reply(&self) -> String {
        #[cfg(oos_board = "mho")]
        if let Some((next, start)) = self.projected_capture() {
            return self.holds_for(&next, Some(start)).reply();
        }
        self.holds_for(
            &self.m,
            #[cfg(oos_board = "mho")]
            None,
        )
        .reply()
    }

    fn holds_for(
        &self,
        m: &Model,
        #[cfg(oos_board = "mho")] start: Option<crate::board::mho::selection::Start>,
    ) -> Holds {
        let mut rows = Holds::default();
        if self.record_mode() || self.auto_running() {
            return rows;
        }
        rows.offsets(self, m);
        #[cfg(oos_board = "mho")]
        if let Some(start) = start.filter(|_| self.own_holdoff_active() && crate::board::mho::own_seeded()) {
            let mut a = self.requested();
            a.bw_held = false;
            rows.inputs(&a, m);
            rows.trigger(&a, m, start.shape.lanes() != 1);
            rows.record(&a, m, start);
            if let Some(wait) = self.requests.own_wait.filter(|w| w.held()) {
                rows.add(
                    Item::TrigHoldoff,
                    ":TRIG:HOLD",
                    wait.seconds().to_string(),
                    wait.effective().to_string(),
                    crate::board::mho::Holdoff::BUDGET,
                );
            }
        }
        rows
    }
}

#[cfg(oos_board = "mho")]
impl Holds {
    fn inputs(&mut self, a: &Model, m: &Model) {
        for (c, (k, b)) in a.ch.iter().zip(&m.ch).enumerate() {
            let n = c + 1;
            if k.on != b.on {
                self.add(Item::ChOn(c), format!(":CHAN{n}:DISP"), k.on as u8, b.on as u8, "Inputs fixed at startup");
            }
            if k.bw != m.effective_bw(c) {
                let band = &crate::settings::channel::BW[0];
                let why = if m.bw_held { "1 GSa/s requires 20 MHz" } else { "Input supports full or 20 MHz" };
                self.add(Item::ChBw(c), format!(":CHAN{n}:BWL"), band.query(a, c), band.query(m, c), why);
            }
            if k.connector_scale() != b.connector_scale() {
                self.add(
                    Item::ChScale(c),
                    format!(":CHAN{n}:SCAL"),
                    k.volts_per_div(),
                    b.volts_per_div(),
                    "Connector range: 1 mV to 10 V/div",
                );
            }
        }
        self.add(Item::LaOn, ":LA:STAT", a.la.on as u8, m.la.on as u8, "Logic capture unavailable");
    }

    fn trigger(&mut self, a: &Model, m: &Model, grouped: bool) {
        let source = |x: &Model| match (x.trig_ref, x.trig_la) {
            (Some(i), _) => format!("R{}", i + 1),
            (_, Some(i)) => format!("D{i}"),
            _ => format!("CHAN{}", x.trig_src + 1),
        };
        let condition = |w| match w {
            WhenKind::Gt => "GRE",
            WhenKind::Lt => "LESS",
            WhenKind::In => "GLES",
            WhenKind::Out => "OUT",
            WhenKind::Off => "OFF",
        };
        self.add(Item::TrigSrc, ":TRIG:EDGE:SOUR", source(a), source(m), "Trigger needs an acquired input");
        self.add(
            Item::TrigType,
            ":TRIG:MODE",
            a.trig_type.short_name(),
            m.trig_type.short_name(),
            "Only Edge and Pulse available",
        );
        self.add(
            Item::TrigWhen,
            ":TRIG:PULS:WHEN",
            condition(a.trig_when),
            condition(m.trig_when),
            "Pulse needs a supported width condition",
        );
        if a.trig_coup != m.trig_coupling() {
            let filter = crate::settings::find("trig_coup").expect("trigger coupling setting");
            self.add(Item::TrigCoup, ":TRIG:COUP", filter.query(a, 0), "DC".to_owned(), "Pulse requires DC coupling");
        }
        if a.trig_level != m.trig_level {
            let saved = m.kept_trigger_level(m.trig_src).filter(|_| grouped && source(a) != source(m));
            let reason = match saved {
                Some(v) if v != a.trig_level && v == m.trig_level => {
                    format!("Using the saved level for CH{}", m.trig_src + 1)
                }
                Some(v) if v != a.trig_level => format!("CH{} saved level limited by comparator range", m.trig_src + 1),
                _ => "Trigger comparator range at this gain".into(),
            };
            self.add(Item::TrigLevel, ":TRIG:EDGE:LEV", a.trig_level, m.trig_level, reason);
        }
    }

    fn record(&mut self, a: &Model, m: &Model, start: crate::board::mho::selection::Start) {
        let depth = |i: usize| match mdepths()[i].1 {
            0 => "AUTO".to_owned(),
            d => d.to_string(),
        };
        if a.mdepth != m.mdepth {
            self.add(Item::AcqDepth, ":ACQ:MDEP", depth(a.mdepth), depth(m.mdepth), start.depth_detail(a.mdepth, m));
        }
        if a.acq != m.acq {
            let mode = crate::settings::find("acq").expect("acquisition mode setting");
            self.add(
                Item::AcqMode,
                ":ACQ:TYPE",
                mode.query(a, 0),
                mode.query(m, 0),
                "Mode unavailable on this layout and record",
            );
        }
        self.add(Item::AcqSeg, ":ACQ:SEGM", a.segments, m.segments, "Mode requires one record");
        self.add(Item::AcqAvgHw, ":ACQ:AVER:HARD", a.avg_hw as u8, m.avg_hw as u8, "Average requires FPGA processing");
        if a.tscale != m.tscale {
            self.add(Item::HScale, ":TIM:SCAL", a.time_per_div(), m.time_per_div(), start.time_detail(a, m));
        }
        self.add(Item::HDelay, ":TIM:OFFS", a.delay, m.delay, "Trigger must fit inside the record");
        self.add(
            Item::ZScale,
            ":TIM:DEL:SCAL",
            tscales()[a.zscale],
            tscales()[m.zscale],
            "Zoom must fit the main time base",
        );
        self.add(Item::ZDelay, ":TIM:DEL:OFFS", a.zdelay, m.zdelay, "Zoom must fit the main window");
    }
}
