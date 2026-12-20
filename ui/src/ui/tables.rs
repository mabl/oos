// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tables over the plot and in the second pane: decoder events, search events, measurements. A tap on an event moves the
//! view to it while the scope stands.

use super::*;

/// What the table window shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TableKind {
    Decode,
    Search,
    /// hardware segments: trigger time since the first trigger, step from the previous one
    Segments,
}

/// The table window over the plot (ADR 0062): what it shows (None: no window) and the first row shown.
#[derive(Default)]
pub(super) struct Window {
    pub kind: Option<TableKind>,
    pub top: usize,
}

#[cfg(test)]
mod reference_search_navigation_tests {
    use super::*;

    #[test]
    fn stopped_reference_table_jumps_to_an_event_outside_the_current_main_window() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.set_offline(true);
        ui.refs[0] = Some(RefWave {
            label: "Long reference".into(),
            vpd: 0.5,
            ..RefWave::test((0..1600).map(|i| if i % 16 < 8 { -1.0 } else { 1.0 }).collect::<Vec<_>>(), 2e-9, -7e-6)
        });
        ui.m.set_trigger_wave(WaveId::Ref(0), false);
        ui.m.trig_level = 0.0;
        ui.m.slope = Slope::Rise;
        ui.m.tscale = tscales().iter().position(|&time| time >= 1e-9).unwrap();
        ui.m.delay = 0.0;
        ui.set_zoom(true);
        ui.replay.captures = 9;
        ui.results.rows = vec![MStat { n: 7, sum: 14.0, ..MStat::default() }];
        ui.adjust(Item::SearchOn, 1);
        ui.activate(Item::SearchTable);
        assert_eq!(ui.table.kind, Some(TableKind::Search));
        let events = ui.search_events();
        assert_eq!(events.len(), 100);
        let (rect, _) = ui.table_rect(events.len());
        ui.tap(rect.x + 16, rect.y + HEAD_H + 8);
        assert!(
            (ui.m.zdelay as f64 - events[0]).abs() < 1e-12,
            "detail must reach the stored event, not clamp back into the previous ADC window"
        );
        assert!((ui.m.delay as f64 - events[0]).abs() < 1e-12, "overview follows an event outside its former range");
        assert_eq!(ui.m.run, RunState::Stop);
        assert_eq!(ui.replay.captures, 9);
        assert_eq!((ui.results.rows[0].n, ui.results.rows[0].sum), (7, 14.0));
        assert!(ui.last[0].is_none());
        let rows = ui.table_rows(TableKind::Search);
        assert!(rows[0].who.starts_with("R1 #"));
    }
}

/// The panes Split puts under the plot, by their place in `model::PANES`.
pub(super) use crate::model::{PANE_RESULTS, PANE_SPECTRUM};
pub(super) const PANE_EVENTS: usize = 3;
pub(super) const PANE_TREND: usize = 4;
/// what a protocol module makes of its packets (`busview.rs`)
pub(super) const PANE_BUS: usize = 5;

pub(super) const ROW_H: i32 = 26;
const HEAD_H: i32 = 40;

/// One line of an event table.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct EventRow {
    pub t: f64,
    pub who: String,
    pub text: String,
    pub ok: bool,
}

impl Ui {
    /// Everything the decoders found in the record, in time order.
    pub(super) fn decode_events(&self) -> Vec<EventRow> {
        let mut v = Vec::new();
        for k in 0..DECODERS {
            if !self.m.dec_is_on(k) {
                continue;
            }
            let m = self.m.dec_view(k);
            let Ok(p) = self.decode_packets_of(&m) else { continue };
            // a module may give a row per command
            if let Some(rows) = m.dec_proto.module().and_then(|x| x.events(&p, &m.dec_opts())) {
                v.extend(rows.into_iter().map(|(t, text, ok)| EventRow {
                    t,
                    who: format!("D{} {}", k + 1, m.dec_proto.name()),
                    text,
                    ok,
                }));
                continue;
            }
            for x in p.iter() {
                let text = packet_tag(&m, x).map_or_else(|| packet_text(&m, x), |t| t.to_string());
                let source = if m.dec_on_la() { String::new() } else { format!(" {}", decode_source_name(m.dec_src)) };
                v.push(EventRow {
                    t: x.t0,
                    who: format!("D{} {}{}", k + 1, m.dec_proto.name(), source),
                    text,
                    ok: x.ok,
                });
            }
        }
        v.sort_by(|a, b| a.t.total_cmp(&b.t));
        v
    }

    fn search_rows(&self) -> Vec<EventRow> {
        self.search_events().iter().copied().enumerate().map(|(i, t)| self.search_row(i, t)).collect()
    }

    fn search_row(&self, index: usize, t: f64) -> EventRow {
        EventRow {
            t,
            who: format!("{} #{}", self.trigger_source_label(), index + 1),
            text: self.m.trig_type.name().to_string(),
            ok: true,
        }
    }

    /// Whether the decoder event table is open.
    pub(crate) fn decode_table_on(&self) -> bool {
        self.table.kind == Some(TableKind::Decode)
    }

    /// Opens or closes the decoder event table. A search table stays up until this opens the decoder one.
    pub(crate) fn set_decode_table(&mut self, on: bool) {
        if on {
            self.table.kind = Some(TableKind::Decode);
            self.table.top = 0;
        } else if self.table.kind == Some(TableKind::Decode) {
            self.table.kind = None;
        }
    }

    /// One row per hardware segment read back: time since the first trigger (NaN without a stamp), number, step.
    fn segment_rows(&self) -> Vec<EventRow> {
        let t = &self.seg.times;
        (0..t.len())
            .map(|k| {
                let d = match (t[k], k.checked_sub(1).and_then(|j| t[j])) {
                    (Some(a), Some(b)) => format!("\u{394}t {}", si(a - b, "s")),
                    (Some(_), None) => String::new(),
                    (None, _) => "no stamp".into(),
                };
                EventRow { t: t[k].unwrap_or(f64::NAN), who: format!("{}", k + 1), text: d, ok: t[k].is_some() }
            })
            .collect()
    }

    /// The decoder events as text, one per line: time, decoder, content (SCPI).
    pub fn events_text(&self) -> String {
        self.decode_events()
            .iter()
            .map(|r| format!("{:e},{},{},{}", r.t, r.who, r.text, if r.ok { "ok" } else { "error" }))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn table_rows(&self, k: TableKind) -> Vec<EventRow> {
        match k {
            TableKind::Decode => self.decode_events(),
            TableKind::Search => self.search_rows(),
            TableKind::Segments => self.segment_rows(),
        }
    }

    /// The table window over the plot: rectangle and the rows that fit.
    fn table_rect(&self, n: usize) -> (Rect, usize) {
        let a = self.over_area();
        let fit = ((a.h - 16 - HEAD_H) / ROW_H).max(1) as usize;
        let rows = n.clamp(1, fit);
        (Rect::new(a.x + 30, a.y + 8, 420, HEAD_H + rows as i32 * ROW_H + 4), rows)
    }

    pub(super) fn table_toggle(&mut self, k: TableKind) {
        self.table.kind = if self.table.kind == Some(k) { None } else { Some(k) };
        self.table.top = 0;
        self.close_menu();
    }

    /// The close button of the table head.
    fn table_close(r: Rect) -> Rect {
        Rect::new(r.x + r.w - 46, r.y + 2, 42, HEAD_H - 4)
    }

    /// The number of rows of the open table.
    fn table_total(&self, k: TableKind) -> usize {
        if k == TableKind::Search {
            self.search_events().len()
        } else {
            self.table_rows(k).len()
        }
    }

    /// The scroll bar of the open table and its rows.
    pub(super) fn table_bar(&self) -> Option<(scroll::Bar, Rect)> {
        let k = self.table.kind?;
        let total = self.table_total(k);
        let (r, fit) = self.table_rect(total);
        let rows = Rect::new(r.x, r.y + HEAD_H, r.w, fit as i32 * ROW_H);
        let track = Rect::new(r.x + r.w - scroll::BAR_W - 2, rows.y, scroll::BAR_W, rows.h);
        Some((scroll::Bar { track, total: total as i32, shown: fit as i32, pos: self.table.top as i32 }, rows))
    }

    pub(super) fn draw_table(&self, cv: &mut Canvas) {
        let Some(k) = self.table.kind else { return };
        let f = self.fonts();
        let (total, mut rows) = if k == TableKind::Search {
            (self.search_events().len(), Vec::new())
        } else {
            let rows = self.table_rows(k);
            (rows.len(), rows)
        };
        let (r, fit) = self.table_rect(total);
        let top = self.table.top.min(total.saturating_sub(fit));
        if k == TableKind::Search {
            rows = self
                .search_events()
                .iter()
                .copied()
                .enumerate()
                .skip(top)
                .take(fit)
                .map(|(i, t)| self.search_row(i, t))
                .collect();
        } else {
            rows = rows.into_iter().skip(top).take(fit).collect();
        }
        cv.round(r, 6, CARD_BORDER, 255);
        cv.round(r.inset(1), 5, BAR, 240);
        let title = match k {
            TableKind::Decode => {
                if self.decode_busy() {
                    "Decoder events - Computing".into()
                } else {
                    format!("Decoder events \u{b7} {}", total)
                }
            }
            TableKind::Search => {
                if self.m.trig_ref.is_some() && self.reference_search_busy() {
                    "Search · computing…".into()
                } else {
                    format!("Search {} · {}", self.trigger_source_label(), total)
                }
            }
            TableKind::Segments => format!("Segments \u{b7} {}", rows.len()),
        };
        cv.text(&f.sb, r.x + 12, r.y + 25, &title, TEXT);
        let close = Self::table_close(r);
        btn(cv, close, BTN, BTN_BORDER);
        cv.text_in(&f.mb, close, 1, "\u{d7}", TEXT);
        scroll::Bar {
            track: Rect::new(r.x + r.w - scroll::BAR_W - 2, r.y + HEAD_H, scroll::BAR_W, fit as i32 * ROW_H),
            total: total as i32,
            shown: fit as i32,
            pos: top as i32,
        }
        .draw(cv);
        if rows.is_empty() {
            let empty = if k == TableKind::Search && self.m.trig_ref.is_some() && !self.reference_search_supported() {
                "This condition needs physical hardware channels"
            } else if k == TableKind::Decode && self.decode_busy() {
                "Decoding the full reference record..."
            } else if k == TableKind::Search && self.reference_search_busy() {
                "Searching the full reference record…"
            } else {
                "nothing found in this record"
            };
            cv.text(&f.s, r.x + 12, r.y + HEAD_H + 18, empty, DIM);
        }
        for (i, e) in rows.iter().enumerate() {
            let y = r.y + HEAD_H + i as i32 * ROW_H;
            cv.hline(r.x + 8, r.x + r.w - 9, y, LINE);
            cv.text(&f.s, r.x + 12, y + 18, &si(e.t, "s"), LABEL);
            cv.text(&f.s, r.x + 110, y + 18, &e.who, DIM);
            cv.text(&f.sb, r.x + 220, y + 18, &e.text, if e.ok { TEXT } else { RED });
        }
    }

    /// A tap while the table is open; true when it was on the table.
    pub(super) fn table_tap(&mut self, x: i32, y: i32) -> bool {
        let Some(k) = self.table.kind else { return false };
        let events = (k == TableKind::Search).then(|| self.search_events());
        let rows = if events.is_none() { self.table_rows(k) } else { Vec::new() };
        let total = events.as_ref().map_or(rows.len(), |events| events.len());
        let (r, fit) = self.table_rect(total);
        if !r.contains(x, y) {
            return false;
        }
        let last = total.saturating_sub(fit);
        self.table.top = self.table.top.min(last);
        let on_bar = total > fit && x >= r.x + r.w - scroll::BAR_W - 2;
        if Self::table_close(r).contains(x, y) {
            self.table.kind = None;
        } else if on_bar {
            // the scroll bar (moved by the finger, see ui/scroll.rs)
        } else if y >= r.y + HEAD_H {
            let i = self.table.top + ((y - r.y - HEAD_H) / ROW_H) as usize;
            if k == TableKind::Segments && i < rows.len() {
                self.seg_show(i);
            } else if let Some(t) =
                events.as_ref().and_then(|events| events.get(i).copied()).or_else(|| rows.get(i).map(|event| event.t))
            {
                self.go_to_time(t);
            }
        }
        true
    }

    /// The view centred on a time of the record.
    pub(super) fn go_to_time(&mut self, t: f64) {
        self.request_edit(|ui| ui.position_at(t));
    }

    fn position_at(&mut self, t: f64) {
        if self.m.run == RunState::Run {
            return self.toast("Stop the scope to go to an event");
        }
        if self.m.zoom {
            if self.m.trig_ref.is_some() {
                let half_main = self.m.time_per_div() * HDIV * 0.5;
                let half_zoom = tscales()[self.m.zscale] * HDIV * 0.5;
                if (t as f32 - self.m.delay).abs() + half_zoom > half_main {
                    self.m.delay = t as f32;
                    if let Some(saved) = self.zoom_view.saved.as_mut() {
                        saved.2 = t as f32;
                    }
                }
            }
            self.m.zdelay = t as f32;
            self.wrote([super::requests::Field::ZoomDelay]);
            self.clamp_zoom();
        } else {
            self.m.delay = t as f32;
            self.wrote([super::requests::Field::Delay]);
        }
        if self.m.trig_ref.is_some() {
            self.refresh_stopped_reference();
        } else {
            self.settings_changed();
        }
        self.toast(&format!("At {}", si(t, "s")));
    }

    /// The events as CSV into the storage directory.
    pub(super) fn events_export(&mut self, k: TableKind) {
        let rows = self.table_rows(k);
        if rows.is_empty() {
            return self.toast("No events in this record");
        }
        let mut t = String::from("Time (s),Source,Event,Ok\n");
        for e in &rows {
            t.push_str(&format!("{:.9e},{},{},{}\n", e.t, e.who, e.text.replace(',', ";"), if e.ok { 1 } else { 0 }));
        }
        let p = self.new_file(&self.save_dir(), "events", "csv");
        let r = crate::store::write(&p, t.as_bytes());
        self.toast_saved(&p, r);
    }

    /// The Results pane shows measurements and cursors, so the strip under the plot need not. With LA lanes, which share
    /// that room and may leave none for the pane, the strip stays.
    pub(super) fn results_pane_on(&self) -> bool {
        self.m.pane == PANE_RESULTS && self.m.view == AView::Scope && !self.xy && !self.m.la_on()
    }

    /// Height the second pane takes from the plot: what its content needs, the plot gets the rest.
    pub(super) fn pane_h(&self) -> i32 {
        if self.m.pane == 0 || self.m.view != AView::Scope || self.xy {
            return 0;
        }
        // the plot keeps its height; with many LA lanes there may be no room left
        let room = self.plot_base() - self.la_strip_h() - 160;
        let h = (self.frame().body.h * 2 / 5).min(room);
        if h < 100 {
            0
        } else {
            h.min(self.pane_want() + 4)
        }
    }

    /// The second pane: under the plot and the lanes.
    pub(super) fn pane_rect(&self) -> Rect {
        let g = self.plot.grid;
        Rect::new(g.x, g.y + g.h + 2 + self.eye_below() + self.la_strip_h(), g.w, self.pane_h() - 4)
    }

    /// The close button of the pane.
    pub(super) fn pane_close(r: Rect) -> Rect {
        Rect::new(r.x + r.w - 46, r.y + 2, 42, 36)
    }

    pub(super) fn draw_pane_events(&self, cv: &mut Canvas, r: Rect) {
        let f = self.fonts();
        let rows = &self.pn.events;
        if rows.is_empty() {
            cv.text(&f.sb, r.x + 12, r.y + r.h / 2 + 5, "No decoder events in this record", DIM);
            return;
        }
        let (cols, fit) = panes::event_grid(rows.len(), r.h);
        let pitch = r.h / fit as i32;
        let col_w = (r.w - 54) / cols as i32;
        for (i, e) in rows.iter().take(fit * cols).enumerate() {
            let (cx, y) = (r.x + (i / fit) as i32 * col_w, r.y + (i % fit) as i32 * pitch);
            if i % fit % 2 == 1 {
                cv.fill(Rect::new(cx, y, col_w - 4, pitch), ROW_ALT);
            }
            // columns at 12, 102 and 212 px with the normal text size, wider with the larger ones
            let ty = y + (pitch + f.s.size * 3 / 4) / 2;
            let (x1, x2) = (12 + 90 * f.s.size / 12, 12 + 200 * f.s.size / 12);
            cv.text(&f.s, cx + 12, ty, &si(e.t, "s"), LABEL);
            cv.text(&f.s, cx + x1, ty, &e.who, DIM);
            cv.text(&f.sb, cx + x2, ty, &e.text, if e.ok { TEXT } else { RED });
        }
    }

    pub(super) fn draw_pane_close(&self, cv: &mut Canvas) {
        let b = Self::pane_close(self.pane_rect());
        btn(cv, b, BTN, BTN_BORDER);
        cv.text_in(&self.fonts().mb, b, 1, "\u{d7}", TEXT);
    }
}
