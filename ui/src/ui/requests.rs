// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Acquisition edits (ADR 9002). A missing request inherits the current setting. Presence
//! belongs to the field, including an explicit default or a write of the displayed limit.
//! Only the writer names its outputs. Board holds and observations never enter this store.

use super::Ui;
use crate::model::*;

// Keep the typed slots, setup names and both directions of transfer together. In particular
// a missing reference selection differs from an explicit `trig_ref = none`.
macro_rules! fields {
    ($($id:ident $name:ident $(.$sub:ident)?: $ty:ty = $key:literal,)* ; $($ch:ident $input:ident: $it:ty = $ik:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Field {
            $($id,)*
            $($ch(usize),)*
        }

        #[derive(Clone, Debug, Default, PartialEq)]
        pub(crate) struct Requests {
            $($name: Option<$ty>,)*
            $($input: [Option<$it>; NCH],)*
        }

        impl Field {
            pub(crate) fn key(key: &str) -> Option<Self> {
                match key {
                    $($key => Some(Self::$id),)*
                    "tscale" => Some(Self::Time),
                    _ => {
                        let (number, part) = key.strip_prefix("ch")?.split_once('.')?;
                        let c = number.parse::<usize>().ok()?.checked_sub(1)?;
                        if c >= NCH {
                            return None;
                        }
                        match part {
                            "bw20" => Some(Self::Band(c)),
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
                    $(Field::$id => self.$name = Some(m.$name $(.$sub)?),)*
                    $(Field::$ch(c) => self.$input[c] = Some(m.ch[c].$input),)*
                }
            }

            #[cfg(test)]
            fn apply(&self, field: Field, m: &mut Model) {
                match field {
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
    Mode acq: AcqMode = "acq",
    Count avg_count: u32 = "avg_count",
    Average avg_hw: bool = "avg_hw",
    Profile mho_hires_eight: bool = "mho_hires_eight",
    Segments segments: usize = "segments",
    Logic la.on: bool = "la_on",
    Time tscale: usize = "tdiv",
    FineTime tfine: f32 = "tfine",
    Depth mdepth: usize = "mdepth",
    Delay delay: f32 = "delay",
    Zoom zscale: usize = "zscale",
    ;
    Enabled on: bool = "on",
    Coupling coupling: Coupling = "coupling",
    Band bw: usize = "bw",
    Scale vscale: usize = "vdiv",
    Fine vfine: f32 = "vfine",
    Offset offset: f32 = "offset",
    Probe probe: f32 = "probe",
}

impl Requests {
    pub(super) fn setup_line(&mut self, m: &mut Model, key: &str, value: &str) -> Result<(), String> {
        crate::store::set(m, key, value)?;
        self.edit(m, Field::key(key));
        Ok(())
    }

    /// Record just the accepted outputs, before any effective clamp. A scratch model
    /// may contain session data; only the named settings above can cross this boundary.
    pub(crate) fn edit(&mut self, m: &Model, fields: impl IntoIterator<Item = Field>) {
        for field in fields {
            self.put(field, m);
            #[cfg(oos_board = "mho")]
            if let Field::Coupling(c) = field {
                if self.coupling[c] == Some(Coupling::Dc50) {
                    self.coupling[c] = Some(Coupling::Dc);
                }
            }
        }
    }

    #[cfg(test)]
    fn requested(&self, m: &Model) -> Model {
        let mut old = m.clone();
        for field in Field::all() {
            self.apply(field, &mut old);
        }
        old
    }
}

impl Ui {
    pub(crate) fn wrote(&mut self, fields: impl IntoIterator<Item = Field>) {
        if !self.record_mode() {
            self.requests.edit(&self.m, fields);
        }
    }

    #[cfg(test)]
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

    #[test]
    fn writing_the_limit_replaces_a_request_even_when_the_screen_does_not_change() {
        let mut ui = crate::ui::testkit::demo_ui();
        for c in 0..NCH {
            ui.m.ch[c].offset = 5.0;
            ui.wrote([Field::Offset(c)]);
            ui.m.ch[c].offset = 1.0;
            ui.wrote([Field::Probe(c)]);
            assert_eq!(ui.requested().ch[c].offset, 5.0);
            ui.wrote([Field::Offset(c)]);
            assert_eq!(ui.requested().ch[c].offset, 1.0);
        }
        assert_eq!(ui.requests.trig_ref, None);
        ui.m.trig_ref = None;
        ui.wrote([Field::Reference]);
        assert_eq!(ui.requests.trig_ref, Some(None));
    }
}
