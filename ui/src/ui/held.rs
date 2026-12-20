// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Differences for the next capture. A stopped record has its own rate, depth and preamble.

use super::{Canvas, Fonts, Item, Rect, Ui, AMBER, BAR, TEXT};
use crate::model::*;

#[derive(Default)]
pub(super) struct Holds {
    rows: Vec<Row>,
}

struct Row {
    item: Item,
    header: String,
    request: String,
    effective: String,
    reason: String,
    notice_until: f64,
}

impl Holds {
    fn row(&self, item: Item) -> Option<&Row> {
        self.rows.iter().find(|r| r.item == item)
    }

    fn notice(&self, now: f64) -> Option<String> {
        let names: Vec<_> = self
            .rows
            .iter()
            .filter(|r| now < r.notice_until)
            .map(|r| match r.item {
                Item::AcqMode => "the acquisition mode",
                Item::AcqDepth | Item::TrigHoldoff => r.reason.as_str(),
                Item::HScale => "the time base",
                _ => r.header.as_str(),
            })
            .collect();
        (!names.is_empty()).then(|| format!("not applied: {}", names.join(", ")))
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
            self.rows.push(Row {
                item,
                header: header.into(),
                request: a.to_string(),
                effective: b.to_string(),
                reason: reason.into(),
                notice_until: 0.,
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
        self.rows.sort_unstable_by(|a, b| a.header.cmp(&b.header));
        let rows: Vec<_> =
            self.rows.into_iter().map(|r| format!("{},{},{}", r.header, r.request, r.effective)).collect();
        format!("\"{}\"", rows.join(";"))
    }

    #[cfg(all(test, oos_board = "mho"))]
    pub(super) fn take_notice(&mut self, now: f64) -> Option<String> {
        let notice = self.notice(now);
        for row in &mut self.rows {
            row.notice_until = 0.;
        }
        notice
    }
}

impl Ui {
    #[cfg(all(test, oos_board = "mho"))]
    pub(crate) fn held_depth_reason(&self) -> Option<&str> {
        self.holds.row(Item::AcqDepth).map(|row| row.reason.as_str())
    }

    pub(super) fn refresh_holds(
        &mut self,
        #[cfg(oos_board = "mho")] start: Option<crate::board::mho::selection::Start>,
    ) {
        if self.record_mode() || self.auto_running() {
            return;
        }
        let mut next = self.holds_for(
            &self.m,
            #[cfg(oos_board = "mho")]
            start,
        );
        // Commands in one line can enter several holds before the next
        // repaint. Preserve each deadline until that particular hold ends.
        for row in &mut next.rows {
            row.notice_until = self.holds.row(row.item).map_or(self.now + 2.5, |old| old.notice_until);
        }
        self.holds = next;
    }

    fn visible_holds(&self) -> bool {
        !self.holds.rows.is_empty() && !self.record_mode() && !self.auto_running()
    }

    pub(super) fn held_item(&self, item: Item) -> bool {
        self.visible_holds() && self.holds.row(item).is_some()
    }

    pub(super) fn held_mode(&self, item: Item) -> Option<String> {
        if !matches!(item, Item::AcqMode | Item::TrigType) || !self.held_item(item) {
            return None;
        }
        let a = self.requested();
        let name = |m: &Model| {
            if item == Item::AcqMode {
                crate::settings::find("acq").expect("acquisition mode setting").shown(m, 0)
            } else {
                m.trig_type.name().to_owned()
            }
        };
        Some(format!("{} (held: {})", name(&a), name(&self.m)))
    }

    pub(super) fn draw_held_mark(&self, cv: &mut Canvas, item: Item, label: Rect, ctrl: Rect) {
        if self.held_item(item) {
            let x = if label.w > 0 { label.x } else { ctrl.x };
            cv.circle(x - 6, ctrl.y + ctrl.h / 2, 4, AMBER);
        }
    }

    /// The detail goes under the menu. A notice without room beside the menu goes over it.
    pub(super) fn draw_menu_with_holds(&self, cv: &mut Canvas) {
        let notice = self.draw_holds(cv);
        self.draw_menu(cv);
        if let Some(text) = notice {
            self.draw_hold_notice(cv, &text);
        }
    }

    // Keep a mark when the notice expires. A focused setting pins its detail;
    // otherwise cycle through the differences, including hidden menu rows.
    fn draw_holds(&self, cv: &mut Canvas) -> Option<String> {
        if !self.visible_holds() {
            return None;
        }
        let rows = &self.holds.rows;
        let dlg = self.dlg_layout();
        let focus = dlg.as_ref().and_then(|d| d.rows.get(self.focus)).map(|r| r.it);
        let index = rows.iter().position(|r| Some(r.item) == focus).unwrap_or((self.now / 4.) as usize % rows.len());
        let row = &rows[index];
        let value = self
            .held_mode(row.item)
            .unwrap_or_else(|| format!("{}: {} (requested {})", row.header, row.effective, row.request));
        let heading = format!("Held {}/{} · Next: {value}", index + 1, rows.len());
        let body = self.frame().body;
        let mut area = body;
        if let Some(d) = dlg {
            let left = d.r.x - body.x;
            let right = body.right() - d.r.right();
            if left.max(right) >= 300 {
                area.w = left.max(right);
                if right > left {
                    area.x = d.r.right();
                }
            } else if body.bottom() - d.r.bottom() < 90 {
                area.h = d.r.y - body.y;
            }
        }
        let f = self.fonts();
        let small = &Fonts::get(0).s;
        let mut y = area.bottom() - 6;
        let notice = self.holds.notice(self.now);
        for &(text, color) in
            &[(Some(heading.as_str()), AMBER), (Some(row.reason.as_str()), TEXT), (notice.as_deref(), AMBER)]
        {
            let Some(text) = text else { continue };
            let width = (area.w - 12).min(f.s.width(text) + 22);
            let font = if f.s.width(text) + 12 <= width { &f.s } else { small };
            let height = if font.width(text) + 12 > width { 44 } else { 24 };
            y -= height;
            if y < area.y {
                return notice;
            }
            let r = Rect::new(area.x + (area.w - width) / 2, y, width, height);
            cv.round(r, 4, BAR, 245);
            super::menu_dialog::fitted_text(cv, &[font], r, text, color);
        }
        None
    }

    // A tall menu can leave no margin. Overlay only the transient line,
    // clear of the owner message above or below the menu.
    fn draw_hold_notice(&self, cv: &mut Canvas, text: &str) {
        let body = self.frame().body;
        let font = &Fonts::get(0).s;
        let width = (body.w - 12).min(font.width(text) + 22);
        let height = if font.width(text) + 12 > width { 44 } else { 24 };
        let r = Rect::new(body.x + (body.w - width) / 2, body.y + (body.h - height) / 2, width, height);
        cv.round(r, 4, BAR, 245);
        super::menu_dialog::fitted_text(cv, &[font], r, text, AMBER);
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
                let tip = |ch: &Channel| {
                    let short = ch.volts_per_div().to_string();
                    let probe = f64::from(ch.probe);
                    if crate::words::num64(&short).is_some_and(|v| (v / probe) as f32 == ch.connector_scale()) {
                        short
                    } else {
                        (f64::from(ch.connector_scale()) * probe).to_string()
                    }
                };
                self.add(
                    Item::ChScale(c),
                    format!(":CHAN{n}:SCAL"),
                    tip(k),
                    tip(b),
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
        if a.zscale != m.zscale {
            let ts = tscales();
            self.add(Item::ZScale, ":TIM:DEL:SCAL", ts[a.zscale], ts[m.zscale], "Zoom must fit the main time base");
        }
        self.add(Item::ZDelay, ":TIM:DEL:OFFS", a.zdelay, m.zdelay, "Zoom must fit the main window");
    }
}
