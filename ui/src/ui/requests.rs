// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Acquisition edits (ADR 9002). A missing request inherits the current setting. Presence
//! belongs to the field, including an explicit default or a write of the displayed limit.
//! Only the writer names its outputs. Board holds and observations never enter this store.

use super::Ui;
#[cfg(oos_board = "dho")]
pub(crate) use crate::board::evaluate::{offsets as resolve, valid_probe};
#[cfg(oos_board = "mho")]
pub(crate) use crate::board::mho::{demo_offsets as resolve, valid_probe};
use crate::model::*;

/// Validate live setup inputs before the reader or the request store
/// commits them. A rejected probe must leave the previous range intact.
pub(crate) fn set_live(m: &mut Model, key: &str, value: &str, own: Option<&Requests>) -> Result<(), String> {
    if matches!(Field::key(key), Some(Field::Probe(_))) && !crate::words::num(value).is_some_and(valid_probe) {
        return Err("invalid probe for the offset range".into());
    }
    // Both selectors can be absent on the effective screen while one
    // is still requested. A file with both would refuse the next start.
    if let Some(r) = own.filter(|_| value != "none") {
        if (key == "trig_ref" && r.trig_la.unwrap_or(m.trig_la).is_some())
            || (key == "trig_la" && r.trig_ref.unwrap_or(m.trig_ref).is_some())
        {
            return Err("choose either a reference or a logic trigger source".into());
        }
    }
    crate::store::set(m, key, value)?;
    if own.is_some() {
        let Some(Field::Fine(c)) = Field::key(key) else { return Ok(()) };
        // The step can follow the factor. Check their product in setup_factor
        // once both are known. The generic reader already checked finiteness.
        if let Some(v) = crate::words::num64(value) {
            m.ch[c].vfine = v;
        }
    }
    Ok(())
}

// Keep the typed slots, setup names and both directions of transfer together. In particular
// a missing reference selection differs from an explicit `trig_ref = none`.
macro_rules! fields {
    ($($id:ident $name:ident $(.$sub:ident)?: $ty:ty = $key:literal,)* ; $($ch:ident $input:ident: $it:ty = $ik:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub(crate) enum Field {
            // The own path validates seconds before narrowing to the model's f32.
            #[cfg(oos_board = "mho")]
            OwnWait(crate::board::mho::Holdoff),
            #[cfg(oos_board = "mho")]
            SetupWait(Option<crate::board::mho::Holdoff>),
            $($id,)*
            $($ch(usize),)*
        }

        #[derive(Clone, Debug, Default, PartialEq)]
        pub(crate) struct Requests {
            #[cfg(oos_board = "mho")]
            pub(super) own_wait: Option<crate::board::mho::Holdoff>,
            #[cfg(all(oos_board = "mho", target_os = "linux"))]
            pending_fine: [Option<f64>; NCH],
            #[cfg(all(oos_board = "mho", target_os = "linux"))]
            pending_seconds: Option<f64>,
            $($name: Option<$ty>,)*
            $($input: [Option<$it>; NCH],)*
        }

        impl Field {
            pub(crate) fn key(key: &str) -> Option<Self> {
                match key {
                    $($key => Some(Self::$id),)*
                    "tscale" => Some(Self::Time),
                    "zscale" => Some(Self::Zoom),
                    "la" => Some(Self::Logic),
                    _ => {
                        let (number, part) = key.strip_prefix("ch")?.split_once('.')?;
                        let c = number.parse::<usize>().ok()?.checked_sub(1)?;
                        if c >= NCH {
                            return None;
                        }
                        match part {
                            "bw20" => Some(Self::Band(c)),
                            "vscale" => Some(Self::Scale(c)),
                            $($ik => Some(Self::$ch(c)),)*
                            _ => None,
                        }
                    }
                }
            }

            pub(super) fn all() -> impl Iterator<Item = Self> {
                [$(Self::$id,)*].into_iter().chain((0..NCH).flat_map(|c| [$(Self::$ch(c),)*]))
            }
        }

        impl Requests {
            fn put(&mut self, field: Field, m: &Model) {
                match field {
                    #[cfg(oos_board = "mho")]
                    Field::OwnWait(request) => {
                        self.own_wait = Some(request);
                        self.holdoff = None;
                    }
                    #[cfg(oos_board = "mho")]
                    Field::SetupWait(wait) => {
                        self.holdoff = Some(m.holdoff);
                        self.own_wait = wait.or(self.own_wait);
                    }
                    $(Field::$id => self.$name = Some(m.$name $(.$sub)?),)*
                    $(Field::$ch(c) => self.$input[c] = Some(m.ch[c].$input),)*
                }
            }

            pub(super) fn apply(&self, field: Field, m: &mut Model) {
                match field {
                    #[cfg(oos_board = "mho")]
                    Field::OwnWait(request) => m.holdoff = request.effective(),
                    #[cfg(oos_board = "mho")]
                    Field::SetupWait(_) => self.apply(Field::Wait, m),
                    $(Field::$id => if let Some(v) = self.$name { m.$name $(.$sub)? = v; },)*
                    $(Field::$ch(c) => if let Some(v) = self.$input[c] { m.ch[c].$input = v; },)*
                }
            }
        }
    };
}

fields! {
    Source trig_src: usize = "trig_src",
    Reference trig_ref: Option<usize> = "trig_ref",
    Line trig_la: Option<u8> = "trig_la",
    Trigger trig_type: TrigType = "trig_type",
    Edge slope: Slope = "slope",
    Filter trig_coup: TrigCoup = "trig_coup",
    Reject trig_nrej: bool = "trig_nrej",
    Condition trig_when: WhenKind = "trig_when",
    Polarity trig_pol: Pol = "trig_pol",
    Width trig_t1: f32 = "trig_t1",
    Width2 trig_t2: f32 = "trig_t2",
    Level trig_level: f32 = "trig_level",
    Lower trig_level2: f32 = "trig_level2",
    Sweep trig_mode: TrigMode = "trig_mode",
    Wait holdoff: f32 = "holdoff",
    Mode acq: AcqMode = "acq",
    Count avg_count: u32 = "avg_count",
    Average avg_hw: bool = "avg_hw",
    Profile mho_hires_eight: bool = "mho_hires_eight",
    Segments segments: usize = "segments",
    Logic la.on: bool = "la on",
    Time tscale: usize = "tdiv",
    FineTime tfine: f32 = "tfine",
    Depth mdepth: usize = "mdepth",
    Delay delay: f32 = "delay",
    Zoom zscale: usize = "zoom_tdiv",
    ZoomDelay zdelay: f32 = "zdelay",
    ;
    Enabled on: bool = "on",
    Coupling coupling: Coupling = "coupling",
    Band bw: usize = "bw",
    Scale vscale: usize = "vdiv",
    Fine vfine: f64 = "vfine",
    Offset offset: f32 = "offset",
    Probe probe: f32 = "probe",
}

impl Field {
    fn offset_channel(self) -> Option<usize> {
        match self {
            Self::Offset(c) | Self::Scale(c) | Self::Fine(c) | Self::Probe(c) | Self::Band(c) => Some(c),
            _ => None,
        }
    }
}

impl Requests {
    /// `own::seed` has converted the start into screen units. Merge only the fields
    /// it supplies. Take the active set before restoring any requested switches.
    /// `apply_own_holdoff` supplies the precise holdoff after the legacy board hold.
    #[cfg(all(oos_board = "mho", target_os = "linux"))]
    pub(crate) fn seed(&mut self, m: &mut Model) {
        use Field::*;
        let active = m.ch.each_ref().map(|ch| ch.on);
        let grouped = active.iter().filter(|&&on| on).count() > 1;
        // Only the owner uses the extra precision. Until hand-over the
        // demo and its editors keep the generic reader's binary32 value.
        for (c, pending) in self.pending_fine.iter_mut().enumerate() {
            if let Some(factor) = pending.take() {
                let step = self.vscale[c].unwrap_or(m.ch[c].vscale);
                let factor = crate::board::mho::setup_factor(step, factor);
                self.vfine[c] = Some(factor);
                m.ch[c].vfine = factor;
            }
        }
        let mut merge = |field| {
            self.apply(field, m);
            self.edit(m, [field]);
        };
        for (c, on) in active.into_iter().enumerate() {
            merge(Enabled(c));
            if on {
                for field in [Coupling(c), Scale(c), Fine(c), Offset(c)] {
                    merge(field);
                }
                if grouped {
                    merge(Band(c));
                }
            }
        }
        for field in [Source, Trigger, Level, Edge, Filter, Reject, Time, Depth, Delay] {
            merge(field);
        }
        // The start supplies Edge only. Carry the remaining explicit
        // selectors and Pulse controls into the first board evaluation.
        for field in [Reference, Line, Condition, Polarity, Width, Width2] {
            self.apply(field, m);
        }
        let wait = self.own_wait.unwrap_or(crate::board::mho::Holdoff::MIN);
        self.edit(m, [OwnWait(wait)]);
    }

    pub(super) fn setup_line(&mut self, m: &mut Model, key: &str, value: &str) -> Result<(), String> {
        // Before hand-over the generic reader still owns the screen and its diagnostics.
        // Keep the last valid own-path spelling independently of binary32 rounding.
        #[cfg(oos_board = "mho")]
        if key == "holdoff" {
            let wait = crate::board::mho::Holdoff::parse(value).ok();
            crate::store::set(m, key, value)?;
            self.edit(m, [Field::SetupWait(wait)]);
            // Until the owner starts, the generic reader can accept a
            // value just outside the range and round it to an endpoint.
            #[cfg(target_os = "linux")]
            if wait.is_some() || self.own_wait.is_none() {
                self.pending_seconds = crate::words::num64(value);
            }
            return Ok(());
        }
        set_live(m, key, value, None)?;
        self.edit(m, Field::key(key));
        #[cfg(all(oos_board = "mho", target_os = "linux"))]
        if let Some(Field::Fine(c)) = Field::key(key) {
            self.pending_fine[c] = crate::words::num64(value);
        }
        Ok(())
    }

    /// Record just the accepted outputs, before any effective clamp. A scratch model
    /// may contain session data; only the named settings above can cross this boundary.
    pub(crate) fn edit(&mut self, m: &Model, fields: impl IntoIterator<Item = Field>) {
        for field in fields {
            self.put(field, m);
            #[cfg(all(oos_board = "mho", target_os = "linux"))]
            if let Field::Fine(c) = field {
                self.pending_fine[c] = None;
            }
            #[cfg(all(oos_board = "mho", target_os = "linux"))]
            if matches!(field, Field::Wait | Field::OwnWait(_)) {
                self.pending_seconds = None;
            }
            #[cfg(oos_board = "mho")]
            if field == Field::Wait {
                self.own_wait = crate::board::mho::Holdoff::from_screen(m.holdoff);
            }
            #[cfg(oos_board = "mho")]
            if let Field::Coupling(c) = field {
                if self.coupling[c] == Some(Coupling::Dc50) {
                    self.coupling[c] = Some(Coupling::Dc);
                }
            }
        }
    }

    fn requested(&self, m: &Model) -> Model {
        let mut old = m.clone();
        for field in Field::all() {
            self.apply(field, &mut old);
        }
        #[cfg(oos_board = "mho")]
        if let Some(wait) = self.own_wait.filter(|_| self.holdoff.is_none()) {
            old.holdoff = wait.ladder_value();
        }
        old
    }

    /// Only offsets have a board range on the DHO and demo paths.
    /// Keep their other setup fields as the screen wrote them.
    pub(super) fn setup(&self, m: &Model, own: bool) -> String {
        #[cfg(oos_board = "mho")]
        if own {
            let seconds = self.own_wait.map(crate::board::mho::Holdoff::seconds);
            return crate::store::setup_seconds(&self.requested(m), seconds);
        }
        #[cfg(oos_board = "dho")]
        let _ = own;
        let mut saved = m.clone();
        for c in 0..NCH {
            self.apply(Field::Offset(c), &mut saved);
        }
        crate::store::setup_text(&saved)
    }

    /// A restart can save the restored setup again before hand-over.
    /// Preserve the input precision across that extra trip through disk.
    #[cfg(all(oos_board = "mho", target_os = "linux"))]
    pub(super) fn restart(&self, m: &Model, own: bool) -> String {
        if self.pending_seconds.is_none() && self.pending_fine.iter().all(Option::is_none) {
            return self.setup(m, own);
        }
        let mut saved = if own { self.requested(m) } else { m.clone() };
        for (c, factor) in self.pending_fine.iter().enumerate() {
            self.apply(Field::Offset(c), &mut saved);
            if let Some(factor) = factor {
                saved.ch[c].vfine = *factor;
            }
        }
        let seconds = self.pending_seconds.or_else(|| self.own_wait.filter(|_| own).map(|w| w.seconds()));
        crate::store::setup_seconds(&saved, seconds)
    }
}

impl Ui {
    pub(crate) fn setup_text(&self) -> String {
        if self.record_mode() {
            return crate::store::setup_text(&self.m);
        }
        self.requests.setup(&self.m, self.own_scale_editor())
    }

    /// Reconsider the inputs after hand-over and before comparing an edit.
    /// Auto's search and reference sessions own their temporary selections.
    #[cfg(oos_board = "mho")]
    pub(super) fn restore_selection(&mut self, start: crate::board::mho::selection::Start) {
        if !self.own_holdoff_active() || self.auto_running() || !crate::board::mho::own_seeded() {
            return;
        }
        Self::queue_capture(&self.requests, &mut self.m, start);
    }

    #[cfg(oos_board = "mho")]
    fn queue_capture(r: &Requests, m: &mut Model, start: crate::board::mho::selection::Start) {
        // Keep the displayed values for notice and reset comparisons. The board
        // retries the requested mode even when the previous record took Normal.
        let mut asked = MhoRecord {
            time: r.tscale.unwrap_or(m.tscale),
            depth: r.mdepth.unwrap_or(m.mdepth),
            mode: r.acq.unwrap_or(m.acq),
            segments: r.segments.unwrap_or(m.segments),
            avg_hw: r.avg_hw.unwrap_or(m.avg_hw),
            offsets: std::array::from_fn(|c| r.offset[c].unwrap_or(m.ch[c].offset)),
            level: r.trig_level.unwrap_or(m.trig_level),
            delay: r.delay.unwrap_or(m.delay),
        };
        let source = (r.trig_ref.unwrap_or(m.trig_ref).is_none() && r.trig_la.unwrap_or(m.trig_la).is_none())
            .then_some(r.trig_src.unwrap_or(m.trig_src));
        let trigger = r.trig_type.unwrap_or(m.trig_type);
        let when = r.trig_when.unwrap_or(m.trig_when);
        let selected = crate::board::mho::Selection::resolve(start.shape, source, trigger, when);
        let fallback = source != Some(selected.source);
        if fallback && start.shape.lanes() != 1 {
            // Grouped starts restore the active input's saved volts before
            // applying its limits. A single input keeps the source edit's level.
            asked.level = m.kept_trigger_level(selected.source).unwrap_or(asked.level);
        }
        m.mho_record = (fallback || asked != MhoRecord::read(m)).then_some(asked);
        crate::board::mho::selection::restore(selected, m, source, trigger, when, r.bw, r.coupling);
        m.mho_rate_held |= asked.mode != AcqMode::Normal;
    }

    /// Reconsider the requests even if only readiness or the unit limits
    /// changed since publication. A query never consumes the pending edit.
    #[cfg(oos_board = "mho")]
    pub(crate) fn projected_capture(&self) -> Option<(Model, crate::board::mho::selection::Start)> {
        use crate::board::mho;
        if !self.own_holdoff_active() || !mho::own_seeded() {
            return None;
        }
        let start = mho::selection::Start::current()?;
        let mut m = self.m.clone();
        if !self.auto_running() {
            Self::queue_capture(&self.requests, &mut m, start);
        }
        mho::apply_at(&mut m, start);
        Some((m, start))
    }

    pub(crate) fn capture_value<T>(&self, read: impl FnOnce(&Model) -> T) -> T {
        #[cfg(oos_board = "mho")]
        if let Some((held, _)) = self.projected_capture() {
            return read(&held);
        }
        read(&self.m)
    }

    #[cfg(oos_board = "mho")]
    pub(super) fn remember_record(&mut self, before: MhoRecord) {
        let r = &mut self.requests;
        if before.time != self.m.tscale {
            r.tscale.get_or_insert(before.time);
        }
        if before.depth != self.m.mdepth {
            r.mdepth.get_or_insert(before.depth);
        }
        if before.mode != self.m.acq {
            r.acq.get_or_insert(before.mode);
        }
        if before.segments != self.m.segments {
            r.segments.get_or_insert(before.segments);
        }
        if before.avg_hw != self.m.avg_hw {
            r.avg_hw.get_or_insert(before.avg_hw);
        }
        for (c, offset) in before.offsets.into_iter().enumerate() {
            if offset != self.m.ch[c].offset {
                r.offset[c].get_or_insert(offset);
            }
        }
        if before.level != self.m.trig_level {
            r.trig_level.get_or_insert(before.level);
        }
        if before.delay != self.m.delay {
            r.delay.get_or_insert(before.delay);
        }
    }

    pub(super) fn requested_offsets(&self) -> [Option<f32>; NCH] {
        if self.record_mode() || self.auto_running() {
            [None; NCH]
        } else {
            self.requests.offset
        }
    }

    /// The MHO owner takes the offset with the final gain and band at
    /// hold_to_board. A demo has no calibration or started layout.
    pub(super) fn resolve_offsets(&mut self, changed: [bool; NCH]) {
        #[cfg(oos_board = "mho")]
        if self.src.is_hw() {
            return;
        }
        let offsets = self.requested_offsets();
        resolve(&mut self.m, offsets, changed);
        self.refresh_holds(
            #[cfg(oos_board = "mho")]
            None,
        );
    }

    /// Pointer motion reads these values on every move. Read the sparse slots
    /// directly and leave the live requests dormant during record navigation.
    pub(super) fn requested_time(&self) -> f32 {
        if self.record_mode() {
            return self.m.time_per_div();
        }
        let m = &self.m;
        tscales()[self.requests.tscale.unwrap_or(m.tscale)] * self.requests.tfine.unwrap_or(m.tfine)
    }

    pub(super) fn requested_zoom(&self) -> (usize, f32) {
        if self.record_mode() {
            return (self.m.zscale, self.m.zdelay);
        }
        let m = &self.m;
        (self.requests.zscale.unwrap_or(m.zscale), self.requests.zdelay.unwrap_or(m.zdelay))
    }

    pub(super) fn requested_vpd(&self, c: usize) -> f32 {
        if self.record_mode() {
            return self.m.ch[c].volts_per_div();
        }
        let ch = &self.m.ch[c];
        let step = VSCALES[self.requests.vscale[c].unwrap_or(ch.vscale)];
        let scale = (f64::from(step) * self.requests.vfine[c].unwrap_or(ch.vfine)) as f32;
        scale * self.requests.probe[c].unwrap_or(ch.probe)
    }

    /// An absolute picker computes its step from the displayed option. A zero step
    /// is still an explicit edit, including a script that asks for the current value.
    pub(super) fn pick_displayed(&mut self, it: super::Item) {
        use super::Item;
        #[cfg(oos_board = "mho")]
        if it == Item::TrigHoldoff && self.own_holdoff_active() {
            if let Some(wait) = crate::board::mho::Holdoff::from_screen(self.m.holdoff) {
                self.set_own_holdoff(wait);
            }
            return;
        }
        match it {
            Item::AcqSeg if !self.record_mode() => {
                // The shown count can be capped while the SCPI model keeps its
                // original count. An equal pick writes only the offered request.
                let mut picked = self.m.clone();
                picked.segments = self.seg_count();
                self.requests.edit(&picked, [Field::Segments]);
            }
            Item::TrigSrc => self.wrote([Field::Source, Field::Reference, Field::Line]),
            Item::ChScale(c) => self.wrote([Field::Scale(c), Field::Fine(c)]),
            Item::HScale => self.wrote([Field::Time, Field::FineTime]),
            _ => self.wrote(Self::item_field(it)),
        }
    }

    /// Evaluate a relative operation against the requests. Copy back only its outputs:
    /// a time knob must never put a held channel mask into the effective model.
    pub(crate) fn edit_fields(&mut self, fields: &[Field], change: impl FnOnce(&mut Model)) {
        if self.record_mode() {
            change(&mut self.m);
            return self.resolve_edited_offsets(fields.iter().copied());
        }
        let mut next = self.requested();
        change(&mut next);
        #[cfg(oos_board = "mho")]
        if let Some(edit) = &mut self.ops.edit {
            edit.written |= !fields.is_empty();
        }
        self.requests.edit(&next, fields.iter().copied());
        for &field in fields {
            self.requests.apply(field, &mut self.m);
        }
        self.resolve_edited_offsets(fields.iter().copied());
    }

    fn resolve_edited_offsets(&mut self, fields: impl IntoIterator<Item = Field>) {
        let mut offsets = [false; NCH];
        for c in fields.into_iter().filter_map(Field::offset_channel) {
            offsets[c] = true;
        }
        if offsets.contains(&true) {
            self.resolve_offsets(offsets);
        }
    }

    pub(crate) fn own_scale_editor(&self) -> bool {
        #[cfg(oos_board = "mho")]
        return self.own_holdoff_active();
        #[cfg(oos_board = "dho")]
        false
    }

    pub(crate) fn set_vertical_scale(&mut self, c: usize, volts: f64) {
        let own = self.own_scale_editor();
        self.edit_scale(c, |m| {
            let ch = &mut m.ch[c];
            let fine = own && m.fine_v;
            let old = if fine { ch.connector_scale() } else { ch.volts_per_div() };
            if fine {
                // Round once at the connector, including on an explicit
                // write of a displayed limit that replaces a held request.
                let display = (volts / f64::from(ch.probe)) as f32;
                ch.set_connector_scale(display.clamp(f32::from_bits(1), f32::MAX));
            } else {
                let (step, factor) = Self::vscale_for(volts as f32 / ch.probe, m.fine_v);
                (ch.vscale, ch.vfine) = (step, f64::from(factor));
            }
            if m.v_expand_gnd && old > 0.0 {
                Self::expand_offset(ch, old, fine);
            }
        });
    }

    pub(super) fn expand_offset(ch: &mut Channel, old: f32, fine: bool) {
        if fine {
            // Both the previous and next request can exceed the display
            // range. Avoid an overflowing binary32 ratio even at zero offset.
            let volts = f64::from(ch.offset) * f64::from(ch.connector_scale()) / f64::from(old);
            ch.offset = (volts as f32).clamp(f32::MIN, f32::MAX);
        } else {
            ch.offset = (ch.offset * (ch.volts_per_div() / old)).clamp(f32::MIN, f32::MAX);
        }
    }

    pub(crate) fn edit_scale(&mut self, c: usize, change: impl FnOnce(&mut Model)) {
        let fields = [Field::Scale(c), Field::Fine(c), Field::Offset(c)];
        let end = if self.m.v_expand_gnd { 3 } else { 2 };
        self.edit_fields(&fields[..end], change);
    }

    pub(crate) fn edit_time(&mut self, change: impl FnOnce(&mut Model)) {
        let fields = [Field::Time, Field::FineTime, Field::Zoom, Field::Delay];
        let end = if matches!(self.m.h_expand, HExpand::Center) { 3 } else { 4 };
        self.edit_fields(&fields[..end], |m| {
            let old = m.time_per_div();
            change(m);
            m.keep_expand_point(old);
        });
    }

    pub(crate) fn wrote(&mut self, fields: impl IntoIterator<Item = Field>) {
        if self.record_mode() {
            self.resolve_edited_offsets(fields);
        } else {
            let mut order = false;
            let mut offsets = [false; NCH];
            #[cfg(oos_board = "mho")]
            let edit = &mut self.ops.edit;
            self.requests.edit(
                &self.m,
                fields.into_iter().inspect(|field| {
                    #[cfg(oos_board = "mho")]
                    if let Some(edit) = edit.as_mut() {
                        edit.written = true;
                    }
                    order |= matches!(field, Field::Trigger | Field::Level | Field::Lower);
                    if let Some(c) = field.offset_channel() {
                        offsets[c] = true;
                    }
                }),
            );
            if offsets.contains(&true) {
                self.resolve_offsets(offsets);
            }
            if order {
                let mut next = self.requested();
                if next.trig_type.two_level() && next.trig_level2 > next.trig_level {
                    next.order_trigger_levels();
                    self.requests.edit(&next, [Field::Lower]);
                    self.m.trig_level2 = next.trig_level2;
                }
            }
        }
    }

    pub(crate) fn requested(&self) -> Model {
        if self.record_mode() {
            self.m.clone()
        } else {
            self.requests.requested(&self.m)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_equal_write_outside_the_own_path_keeps_the_legacy_reset() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0;:SINGLE");
        let old = ui.ops.single;
        ui.results.rows.push(Default::default());
        scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0");
        assert!(ui.results.rows.is_empty());
        assert_ne!(ui.ops.single, old);
        ui.results.rows.push(Default::default());
        scpi.exec_line(&mut ui, &cv, ":TIM:DEL:ENAB OFF");
        assert!(ui.results.rows.is_empty());
    }

    #[test]
    fn a_scripted_knob_steps_past_a_held_time_and_a_push_replaces_a_held_delay() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.zoom = false;
        ui.m.fine_t = false;
        ui.m.tscale = 6;
        ui.wrote([Field::Time]);
        ui.m.tscale = 3;
        crate::cmd::run(&mut ui, "knob hscale 1");
        assert_eq!(ui.requests.tscale, Some(5));
        ui.m.delay = 1.0;
        ui.wrote([Field::Delay]);
        ui.m.delay = 0.0;
        crate::cmd::run(&mut ui, "knob hpos push");
        assert_eq!(ui.requests.delay, Some(0.0));
    }

    #[test]
    fn setup_and_direct_commands_keep_the_same_requests_across_line_splits() {
        for split in [false, true] {
            for reverse in [false, true] {
                let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
                let mut writes = [":SYST:SET ch1.offset=5", ":TIM:OFFS 0.125", ":TRIG:EDGE:LEV 3"];
                if reverse {
                    writes.reverse();
                }
                if split {
                    for write in writes {
                        scpi.exec_line(&mut ui, &cv, write);
                        ui.step(0.02);
                    }
                } else {
                    scpi.exec_line(&mut ui, &cv, &writes.join(";"));
                }
                assert_eq!(ui.requests.offset[0], Some(5.0));
                assert_eq!(ui.requests.delay, Some(0.125));
                assert_eq!(ui.requests.trig_level, Some(3.0));
            }
        }
    }

    #[test]
    fn a_zoom_write_keeps_the_requested_step_while_the_screen_limits_it() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        ui.m.tscale = 3;
        let line = format!(":TIM:DEL:SCAL {}", tscales()[6]);
        scpi.exec_line(&mut ui, &cv, &line);
        assert_eq!((ui.m.zscale, ui.requested().zscale), (3, 6));
        ui.adjust(crate::ui::Item::ZScale, -1);
        assert_eq!((ui.m.zscale, ui.requested().zscale), (3, 5));
    }

    #[test]
    fn time_steps_walk_the_request_and_expand_at_the_requested_position() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.fine_t = false;
        ui.m.tscale = 3;
        ui.m.h_expand = HExpand::Left;
        ui.m.delay = 0.001;
        ui.wrote([Field::Time, Field::Delay]);
        let mut expected = ui.m.clone();
        for i in 4..8 {
            let old = expected.time_per_div();
            expected.tscale = i;
            expected.tfine = 1.0;
            expected.keep_expand_point(old);
            ui.m.tscale = 2;
            ui.m.delay = 0.0;
            ui.adjust(crate::ui::Item::HScale, 1);
            assert_eq!(ui.requests.tscale, Some(i));
            assert_eq!(ui.requests.delay, Some(expected.delay));
        }
    }

    #[test]
    fn choosing_the_displayed_trigger_source_cancels_the_held_source() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.trig_src = 1;
        ui.wrote([Field::Source]);
        ui.m.trig_src = 0;
        ui.select_option(super::super::Item::TrigSrc, &ui.trigger_source_label());
        assert_eq!(ui.requests.trig_src, Some(0));
    }

    #[test]
    fn an_absolute_pick_of_the_displayed_input_replaces_the_held_switch() {
        let mut ui = crate::ui::testkit::demo_ui();
        let item = crate::ui::Item::ChOn(0);
        ui.m.ch[0].on = false;
        ui.wrote([Field::Enabled(0)]);
        ui.m.ch[0].on = true;
        ui.select_option(item, &ui.value(item));
        assert_eq!(ui.requests.on[0], Some(true));
    }

    #[test]
    fn remote_edits_keep_the_unclamped_volts_and_the_legacy_answer() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        for c in 0..n_ch() {
            let ch = format!(":CHAN{}", c + 1);
            let line = format!("{ch}:SCAL 0.05;{ch}:OFFS 5;{ch}:OFFS?");
            let reply = scpi.exec_line(&mut ui, &cv, &line);
            let limit = if cfg!(oos_board = "dho") { 2.0 } else { 1.0 };
            assert_eq!(String::from_utf8(reply).unwrap().trim().parse::<f32>().unwrap(), limit);
            assert_eq!(ui.requests.offset[c], Some(5.0));
            let key = format!("ch{}.offset", c + 1);
            assert_eq!(scpi.exec_line(&mut ui, &cv, &format!(":SYST:GET? {key}")), b"5");
            let mut recalled = crate::ui::testkit::demo_ui();
            let (m, bad) = recalled.live_setup(&ui.setup_text());
            assert!(bad.is_empty());
            assert_eq!(m.ch[c].offset, limit);
            recalled.m = m;
            scpi.exec_line(&mut recalled, &cv, &format!("{ch}:PROB 10"));
            assert_eq!(recalled.m.ch[c].offset, 5.);
            let before = ui.requests.clone();
            scpi.exec_line(&mut ui, &cv, &format!("{ch}:OFFS bad;:SYST:ERR?"));
            assert_eq!(ui.requests, before);
            scpi.exec_line(&mut ui, &cv, &format!("{ch}:OFFS {limit}"));
            assert_eq!(ui.requests.offset[c], Some(limit));
        }
    }

    #[test]
    fn expand_uses_requested_volts_without_releasing_an_unrelated_hold() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        ui.m.v_expand_gnd = true;
        scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.05;:CHAN1:OFFS 5");
        let old = ui.m.ch[0].volts_per_div();
        ui.m.delay = 1.0;
        ui.wrote([Field::Delay]);
        ui.m.delay = 0.0;
        scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.1");
        assert_eq!(ui.requests.offset[0], Some(5.0 * (ui.m.ch[0].volts_per_div() / old)));
        assert_eq!(ui.m.delay, 0.0);
    }

    #[test]
    fn setup_presence_follows_accepted_lines_and_recall_replaces_the_set() {
        let mut ui = crate::ui::testkit::demo_ui();
        let text = "ch1.offset = 0\nch1.offset = bad\nch2.offset = bad\ntrig_src = 0\n";
        let (m, bad) = ui.live_setup(text);
        assert_eq!((m, bad), crate::store::parse_setup_lenient(text));
        assert_eq!(ui.requests.offset, [Some(0.0), None, None, None]);
        assert_eq!(ui.requests.trig_src, Some(0));
        ui.live_setup("delay = 0\n");
        assert_eq!(ui.requests.offset, [None; NCH]);
        assert_eq!(ui.requests.delay, Some(0.0));
    }

    #[cfg(all(oos_board = "mho", target_os = "linux"))]
    #[test]
    fn fine_setup_recovers_old_rows_and_keeps_new_adjacent_values() {
        let (mut owner, ..) = crate::ui::mho_band_tests::screen(0);
        let mut startup = crate::ui::testkit::demo_ui();
        let mut recall = |text: &str, expected: f32| {
            let (live, bad) = owner.live_setup(text);
            assert!(bad.is_empty(), "{bad:?}");
            let (mut m, bad) = startup.live_setup(text);
            assert!(bad.is_empty(), "{bad:?}");
            m.ch[0].on = true;
            m.ch[0].set_connector_scale(0.2);
            startup.requests.seed(&mut m);
            for model in [&live, &m] {
                assert_eq!(model.ch[0].connector_scale(), expected, "{text}");
            }
        };
        for spelling in ["1.1", "1.10", "11e-1"] {
            recall(&format!("ch1.vdiv=0.05\nch1.vfine={spelling}"), 0.055);
            recall(&format!("ch1.vfine={spelling}\nch1.vdiv=0.05"), 0.055);
        }
        let mut saved = Model::default();
        for nv in oos_hal::mho::board::scale_ladder() {
            let row = (nv as f64 / 1e9) as f32;
            // The previous writer stored the binary32 quotient at the lower step.
            let base = VSCALES.iter().copied().rfind(|&v| v <= row * 1.000001).unwrap();
            let factor = row / base;
            recall(&format!("ch1.vdiv={base}\nch1.vfine={factor}"), row);
            for scale in [row.next_down(), row, row.next_up()] {
                saved.ch[0].set_connector_scale(scale);
                recall(&crate::store::setup_text(&saved), scale);
            }
        }
    }

    #[cfg(all(oos_board = "mho", target_os = "linux"))]
    #[test]
    fn held_fine_scale_survives_restart_before_and_after_hand_over() {
        let (mut owner, _, mut scpi, cv) = crate::ui::mho_band_tests::screen(0);
        let mut startup = crate::ui::testkit::demo_ui();
        let (lo, hi) = (0.001f32, 10f32);
        for scale in [
            100.,
            f32::MAX,
            f32::from_bits(1),
            f32::MIN_POSITIVE,
            VSCALES[0].next_down(),
            lo.next_down(),
            lo,
            lo.next_up(),
            hi.next_down(),
            hi,
            hi.next_up(),
        ] {
            let cmd = format!(":CHAN1:PROB 1;:CHAN1:VERN ON;:CHAN1:SCAL {scale};:SYST:ERR?");
            assert_eq!(scpi.exec_line(&mut owner, &cv, &cmd), b"0,\"No error\"", "{scale}");
            assert_eq!(owner.requested().ch[0].connector_scale(), scale);
            assert_eq!(owner.m.ch[0].connector_scale(), scale.clamp(lo, hi));
            let text = owner.mho_startup_text();
            let (live, bad) = owner.live_setup(&text);
            assert!(bad.is_empty(), "{bad:?}");
            assert_eq!(live.ch[0].connector_scale(), scale);
            let (demo, bad) = startup.live_setup(&text);
            assert!(bad.is_empty(), "{bad:?}");
            assert!((1.0..=2.5).contains(&demo.ch[0].vfine));
            startup.m = demo;
            let (mut again, bad) = startup.live_setup(&startup.mho_startup_text());
            assert!(bad.is_empty());
            again.ch[0].set_connector_scale(0.2);
            startup.requests.seed(&mut again);
            assert_eq!(again.ch[0].connector_scale(), scale);
        }
    }

    #[test]
    fn legacy_fine_limits_reject_bad_lines_and_keep_the_generic_range() {
        let mut ui = crate::ui::testkit::demo_ui();
        for (value, expected) in [("-1", 1.), ("0", 1.), ("0.99", 1.), ("2.51", 2.5), ("10", 2.5)] {
            let text = format!("ch1.vfine={value}\nch1.vdiv=0.1\nch1.vfine=NaN\nch1.vfine=inf\nch1.vfine=1e99");
            let (model, bad) = ui.live_setup(&text);
            assert_eq!((model.ch[0].vfine, bad.len()), (expected, 3));
            #[cfg(all(oos_board = "mho", target_os = "linux"))]
            {
                let (mut owner, ..) = crate::ui::mho_band_tests::screen(0);
                let (live, bad) = owner.live_setup(&text);
                assert_eq!(bad.len(), 3);
                assert_eq!(live.ch[0].connector_scale(), model.ch[0].connector_scale());
            }
        }
    }

    #[cfg(all(oos_board = "mho", target_os = "linux"))]
    #[test]
    fn setup_before_hand_over_keeps_the_side_of_the_gain_boundary() {
        use crate::board::Board;
        let mut ui = crate::ui::testkit::demo_ui();
        for c in 0..NCH {
            for (row, next) in [(0.051, 0.052), (0.065, 0.066), (0.1, 0.102)] {
                let key = row as f32;
                for scale in [key.next_down(), key, key.next_up()] {
                    for probe in [0.5, 10.] {
                        let mut saved = Model::default();
                        let ch = &mut saved.ch[c];
                        ch.on = true;
                        ch.offset = 0.;
                        ch.probe = probe;
                        ch.set_connector_scale(scale);
                        let text = format!("{}\nch{}.vfine=bad\n", crate::store::setup_text(&saved), c + 1);
                        let (mut m, bad) = ui.live_setup(&text);
                        assert_eq!((m.clone(), bad), crate::store::parse_setup_lenient(&text));
                        ui.m = m;
                        let flushed = ui.restart_setup();
                        let (again, bad) = ui.live_setup(&flushed);
                        assert!(bad.is_empty());
                        m = again;
                        m.ch[c].set_connector_scale(0.2);
                        ui.requests.seed(&mut m);
                        assert_eq!(m.ch[c].connector_scale(), scale);
                        assert_eq!(m.ch[c].volts_per_div(), scale * probe);
                        let want = crate::board::board().want(&m);
                        let input = want.chans.iter().find(|k| k.ch == c + 1).unwrap();
                        assert_eq!(input.scale, if scale > key { next } else { row });
                    }
                }
            }
        }
    }

    #[cfg(all(oos_board = "mho", target_os = "linux"))]
    #[test]
    fn grouped_seed_respects_legacy_bandwidth_and_last_valid_line() {
        for (text, expected) in [
            ("ch1.bw20=true", BW_20M),
            ("ch1.bw=Auto\nch1.bw20=true\nch1.bw20=bad", BW_20M),
            ("ch1.bw20=false\nch1.bw=20 MHz", BW_20M),
            ("ch1.bw=20 MHz\nch1.bw20=false", BW_FULL),
        ] {
            let mut ui = crate::ui::testkit::demo_ui();
            let (mut m, bad) = ui.live_setup(text);
            assert_eq!((m.clone(), bad), crate::store::parse_setup_lenient(text));
            assert_eq!(m.ch[0].bw, expected);
            for ch in &mut m.ch {
                ch.on = true;
                ch.bw = BW_AUTO;
            }
            ui.requests.seed(&mut m);
            assert_eq!(m.ch[0].bw, expected, "{text}");
        }
    }

    #[test]
    fn the_demo_keeps_its_single_and_statistics_reset_on_a_held_offset_write() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.05;:CHAN1:OFFS 5;:SINGLE");
        let old = ui.ops.single;
        ui.results.rows.push(Default::default());
        let held = ui.m.ch[0].offset;
        scpi.exec_line(&mut ui, &cv, ":CHAN1:OFFS 3");
        assert_eq!(ui.m.ch[0].offset, held);
        assert!(ui.results.rows.is_empty());
        assert_ne!(ui.ops.single, old);
        scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.1");
        assert_eq!(ui.m.ch[0].offset, 3.);
    }

    #[test]
    fn a_probe_releases_a_held_offset_on_every_input_in_either_order() {
        let limit = if cfg!(oos_board = "dho") { 2.0 } else { 1.0 };
        for c in 0..n_ch() {
            for reverse in [false, true] {
                let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
                let ch = format!(":CHAN{}", c + 1);
                scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL 0.05;{ch}:DISP OFF"));
                let mut pair = ["OFFS -5", "PROB 10"];
                if reverse {
                    pair.reverse();
                }
                for cmd in pair {
                    scpi.exec_line(&mut ui, &cv, &format!("{ch}:{cmd}"));
                    ui.step(0.02);
                }
                assert_eq!(ui.m.ch[c].offset, -5.);
                scpi.exec_line(&mut ui, &cv, &format!("{ch}:PROB 1"));
                assert_eq!(ui.m.ch[c].offset, -limit);
                ui.adjust(crate::ui::Item::ChOffset(c), 1);
                let next = -5.0 + 0.05 / 25.0;
                assert_eq!(ui.requested().ch[c].offset, next);
                assert_eq!(ui.m.ch[c].offset, -limit);
                ui.adjust(crate::ui::Item::ChProbe(c), 1);
                assert_eq!(ui.m.ch[c].offset, next);
                #[cfg(oos_board = "dho")]
                {
                    use crate::board::Board;
                    let owner = crate::board::board().want(&ui.m);
                    assert_eq!(owner.ch[c].offset, f64::from(next));
                    assert_eq!(owner.ch[c].probe, 10.);
                }
            }
        }
    }

    #[test]
    fn invalid_offset_and_probe_edits_preserve_the_request_and_range() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.05;:CHAN1:OFFS 5");
        let before = ui.requests.clone();
        let limit = ui.m.ch[0].offset;
        for cmd in [
            ":CHAN1:OFFS 1e39",
            ":CHAN1:POS NaN",
            ":CHAN1:PROB 1e38",
            ":CHAN1:PROB 1e-45",
            ":SYST:SET ch1.probe=-1",
            ":SYST:SET ch1.probe=0",
            ":SYST:SET ch1.offset=inf",
        ] {
            let reply = scpi.exec_line(&mut ui, &cv, &format!("{cmd};:SYST:ERR?"));
            assert!(reply.starts_with(b"-224,"), "{cmd}: {reply:?}");
            assert_eq!(ui.requests, before);
            assert_eq!((ui.m.ch[0].offset, ui.m.ch[0].probe), (limit, 1.0));
        }
        scpi.exec_line(&mut ui, &cv, ":CHAN1:OFFS 3e38");
        assert_eq!(ui.m.ch[0].offset, limit);
        ui.m.v_expand_gnd = true;
        ui.set_vertical_scale(0, 1.0);
        assert!(ui.requested().ch[0].offset.is_finite() && ui.m.ch[0].offset.is_finite());
    }

    #[test]
    fn recalling_an_offset_replaces_the_old_request_and_keeps_the_last_valid_line() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        let dir = std::env::temp_dir().join(format!("oos-offset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        ui.files.dir = dir.clone();
        scpi.exec_line(&mut ui, &cv, ":CHAN1:OFFS -4");
        let text = "ch1.offset = 3\nch1.probe = 1\nch1.vdiv = 0.05\nch1.probe = -1\nch1.offset = inf\n";
        std::fs::write(ui.setup_path(), text).unwrap();
        ui.recall_setup();
        ui.step(0.02);
        assert_eq!(ui.requested().ch[0].offset, 3.);
        assert_eq!(ui.m.ch[0].offset, if cfg!(oos_board = "dho") { 2. } else { 1. });
        scpi.exec_line(&mut ui, &cv, ":SYST:SET ch1.vdiv=0.1");
        assert_eq!(ui.m.ch[0].offset, 3.);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn writing_the_limit_replaces_a_request_even_when_the_screen_does_not_change() {
        let mut ui = crate::ui::testkit::demo_ui();
        let limit = if cfg!(oos_board = "dho") { 2.0 } else { 1.0 };
        for c in 0..n_ch() {
            ui.set_vertical_scale(c, 0.05);
            ui.m.ch[c].offset = 5.0;
            ui.wrote([Field::Offset(c)]);
            assert_eq!(ui.m.ch[c].offset, limit);
            ui.wrote([Field::Probe(c)]);
            assert_eq!(ui.requested().ch[c].offset, 5.0);
            ui.wrote([Field::Offset(c)]);
            assert_eq!(ui.requested().ch[c].offset, limit);
            ui.set_vertical_scale(c, 1.0);
            assert_eq!(ui.m.ch[c].offset, limit);
        }
        assert_eq!(ui.requests.trig_ref, None);
        ui.m.trig_ref = None;
        ui.wrote([Field::Reference]);
        assert_eq!(ui.requests.trig_ref, Some(None));
    }
}
