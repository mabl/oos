// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own path's holdoff request belongs to this live screen. The model, queries and owner see effective seconds.

use super::Ui;
use crate::board::mho::Holdoff;

use super::requests::Field;

impl Ui {
    pub(crate) fn own_holdoff_active(&self) -> bool {
        !self.record_mode() && self.src.mho_own()
    }

    /// An explicit write of the displayed limit releases a larger request. Only an effective change
    /// restarts measurements or an armed Single.
    pub(crate) fn set_own_holdoff(&mut self, request: Holdoff) {
        let previous = self.requests.own_wait;
        self.wrote([Field::OwnWait(request)]);
        if self.m.holdoff != request.effective() {
            self.m.holdoff = request.effective();
            self.settings_changed();
        }
        if request.held() && !previous.is_some_and(Holdoff::held) {
            self.toast(&format!("MHO900: not applied: {}", Holdoff::BUDGET));
        }
    }

    pub(super) fn step_own_holdoff(&mut self, ladder: fn(f32, i32) -> f32, d: i32) {
        let current = self.requests.own_wait.or_else(|| Holdoff::from_screen(self.m.holdoff)).unwrap_or(Holdoff::MIN);
        if let Some(next) = Holdoff::from_screen(ladder(current.ladder_value(), d)) {
            self.set_own_holdoff(next);
        }
    }

    pub(super) fn default_own_holdoff(&mut self) {
        if self.own_holdoff_active() {
            self.wrote([Field::OwnWait(Holdoff::MIN)]);
            self.m.holdoff = Holdoff::MIN.effective();
        }
    }

    /// Startup and slot recall both load over defaults. A bad line leaves the last valid line in force.
    pub(super) fn own_setup(&mut self, text: &str) -> (crate::model::Model, Vec<String>) {
        use crate::board::mho::HoldoffError;
        let mut request = None;
        let (mut m, bad) = crate::store::parse_setup_with(text, |m, key, value| {
            if key != "holdoff" {
                super::requests::set_live(m, key, value, Some(&self.requests))?;
                self.requests.edit(m, Field::key(key));
                return Ok(());
            }
            request = Some(Holdoff::parse(value).map_err(|error| match error {
                HoldoffError::Malformed => "expected a number in seconds",
                HoldoffError::Range => "expected zero or 8 ns to 10 s",
            })?);
            Ok(())
        });
        // The factor can precede its step in the file.
        for c in 0..m.ch.len() {
            let ch = &mut m.ch[c];
            let factor = crate::board::mho::setup_factor(ch.vscale, ch.vfine);
            if factor != ch.vfine {
                ch.vfine = factor;
                self.requests.edit(&m, [Field::Fine(c)]);
            }
        }
        self.requests.edit(&m, request.map(Field::OwnWait));
        m.holdoff = request.unwrap_or(Holdoff::MIN).effective();
        (m, bad)
    }

    /// The start seeds zero once. An edit already made on this screen takes precedence.
    pub(super) fn apply_own_holdoff(&mut self) {
        if let Some(request) = self.requests.own_wait {
            if self.m.holdoff != request.effective() && self.own_holdoff_active() {
                self.m.holdoff = request.effective();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{mho_band_tests::screen, Item};

    #[cfg(target_os = "linux")]
    #[test]
    fn ownerless_restore_keeps_the_last_precise_valid_wait_through_seed() {
        for (text, seconds) in [
            ("holdoff=0.1\nholdoff=1e-9", 0.1),
            ("holdoff=0.1\nholdoff=1e-99", 0.1),
            ("holdoff=10.00000001", 8e-9),
            ("holdoff=0.2\nholdoff=7.99999999e-9", 0.2),
            ("holdoff=8.00000001e-9\nholdoff=10.00000001", 8.00000001e-9),
            ("holdoff=0.1\nholdoff=9.99999999", 9.99999999),
        ] {
            let mut ui = crate::ui::testkit::demo_ui();
            assert!(!ui.own_holdoff_active());
            let (m, bad) = ui.live_setup(text);
            assert_eq!((m.clone(), bad), crate::store::parse_setup_lenient(text));
            ui.m = m;
            let (mut m, bad) = ui.live_setup(&ui.restart_setup());
            assert!(bad.is_empty());
            if text == "holdoff=10.00000001" {
                assert_eq!(m.holdoff, 10.);
                assert_eq!(ui.requests.own_wait, None);
            }
            m.holdoff = 0.0;
            ui.requests.seed(&mut m);
            assert_eq!(ui.requests.own_wait, Holdoff::new(seconds), "{text}");
            let (mut owner, ..) = screen(0);
            owner.requests = ui.requests;
            owner.m.holdoff = m.holdoff;
            owner.apply_own_holdoff();
            assert_eq!(owner.m.holdoff, Holdoff::new(seconds).unwrap().effective(), "{text}");
        }
    }

    // Break it catches: a successful setup-key edit overwritten by the old session request at the next hold.
    #[test]
    fn the_setup_key_replaces_a_held_holdoff_immediately() {
        let (mut ui, _, mut scpi, cv) = screen(0);
        scpi.exec_line(&mut ui, &cv, ":TRIG:HOLD 5");
        assert_eq!(ui.requested().holdoff, 5.0);
        assert_eq!(ui.m.holdoff, 0.99);
        let reply = scpi.exec_line(&mut ui, &cv, ":SYST:SET holdoff = 0.1;:TRIG:HOLD?;:SYST:ERR?");
        assert_eq!(String::from_utf8(reply).unwrap().trim(), "1.000000E-01;0,\"No error\"");
        ui.step(0.02);
        assert_eq!(ui.requests.own_wait, Holdoff::new(0.1));
        assert_eq!(scpi.exec_line(&mut ui, &cv, ":SYST:GET? holdoff"), b"0.1");
        scpi.exec_line(&mut ui, &cv, ":SYSTem:SET holdoff=5");
        assert_eq!(scpi.exec_line(&mut ui, &cv, ":SYSTem:GET? holdoff"), b"5");
        assert_eq!(ui.requests.own_wait, Holdoff::new(5.0));
        let line = ":SYST:SET hold=0;:SYST:GET? hold;:SYST:GET? holdoff;:SYST:ERR?";
        assert_eq!(scpi.exec_line(&mut ui, &cv, line), b"0;5;0,\"No error\"");
        for key in ["HOLDoff", "trig.holdoff"] {
            let line = format!(":SYST:SET {key}=0;:SYST:ERR?");
            assert!(scpi.exec_line(&mut ui, &cv, &line).starts_with(b"-224,"));
            assert_eq!(ui.requests.own_wait, Holdoff::new(5.0));
        }
        scpi.exec_line(&mut ui, &cv, ":SYST:SET holdoff = 0");
        assert_eq!(ui.m.holdoff, 8e-9);
    }

    // Break it catches: slot recall briefly exposes raw seconds, startup loses the request to the seed,
    // or a value outside the range rounds onto an endpoint before validation.
    #[test]
    fn startup_and_slot_holdoff_are_effective_before_the_first_step() {
        let (mut ui, _, _, _) = screen(0);
        let dir = std::env::temp_dir().join(format!("oos-mho-holdoff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        ui.files.dir = dir.clone();
        for (text, asked, errors, present) in [
            ("holdoff = 0", 8e-9, 0, true),
            ("holdoff = 5", 5.0, 0, true),
            ("holdoff = 10.0000001", 8e-9, 1, false),
            ("holdoff = 0.1\nholdoff = 7.99999999e-9", 0.1, 1, true),
            ("holdoff = 5\nholdoff = bad", 5.0, 1, true),
            ("# holdoff = 5", 8e-9, 0, false),
        ] {
            let request = Holdoff::new(asked).unwrap();
            let (m, bad) = ui.live_setup(text);
            assert_eq!(ui.requests.own_wait, present.then_some(request), "{text}");
            assert_eq!(bad.len(), errors, "{text}");
            ui.m = m;
            assert_eq!(ui.m.holdoff, request.effective(), "{text}");
            ui.m.holdoff = 0.0; // the holdoff written by own::seed
            ui.hold_to_board();
            assert_eq!(ui.m.holdoff, request.effective(), "{text}");
            ui.set_own_holdoff(Holdoff::new(2.0).unwrap());
            std::fs::write(ui.setup_path(), text).unwrap();
            ui.recall_setup();
            assert_eq!(ui.m.holdoff, request.effective(), "{text}");
            assert_eq!(ui.requests.own_wait, present.then_some(request), "{text}");
            assert_eq!(ui.requests.own_wait.unwrap_or(Holdoff::MIN), request, "{text}");
            ui.step(0.02);
            assert_eq!(ui.m.holdoff, request.effective(), "{text}");
        }
        std::fs::remove_file(ui.setup_path()).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    // Break it catches: the knob counting from 990 ms each time, zero skipping the first step, a screen
    // step forgetting a held request, or a write of the limit failing to replace it.
    #[test]
    fn the_knob_steps_the_request_while_the_screen_shows_the_limit() {
        for c in 0..4 {
            let (mut ui, _, mut scpi, cv) = screen(c);
            scpi.exec_line(&mut ui, &cv, ":TRIG:HOLD 0");
            assert_eq!(ui.m.holdoff, 8e-9);
            ui.adjust(Item::TrigHoldoff, 1);
            assert_eq!(ui.m.holdoff, 100e-9);
            ui.adjust(Item::TrigHoldoff, -1);
            assert_eq!(ui.m.holdoff, 8e-9);
            ui.take_toast();
            scpi.exec_line(&mut ui, &cv, ":TRIGger:HOLDoff 5");
            assert!(ui.take_toast().unwrap().contains(Holdoff::BUDGET));
            let shown = ui.value(Item::TrigHoldoff);
            assert_eq!(shown, "990 ms");
            for _ in 0..2 {
                ui.step(0.02);
                ui.adjust(Item::TrigHoldoff, -1);
                assert_eq!(ui.value(Item::TrigHoldoff), shown);
                assert!(ui.take_toast().is_none());
            }
            ui.adjust(Item::TrigHoldoff, -1);
            assert!((ui.m.holdoff - 0.5).abs() < 1e-6);
            ui.adjust(Item::TrigHoldoff, 1);
            assert!(ui.take_toast().unwrap().contains(Holdoff::BUDGET));
            scpi.exec_line(&mut ui, &cv, ":TRIG:HOLD 10;:TRIG:HOLD 0.99");
            assert_eq!(ui.requests.own_wait, Holdoff::new(0.99));
            ui.adjust(Item::TrigHoldoff, -1);
            assert!((ui.m.holdoff - 0.5).abs() < 1e-6);
            scpi.exec_line(&mut ui, &cv, ":TRIG:HOLD 5;*RST");
            assert_eq!(ui.requests.own_wait, Some(Holdoff::MIN));
            assert_eq!(ui.m.holdoff, 8e-9);
        }
    }

    // Break it catches: a malformed or out-of-range write replacing the request, or an edit under the
    // same cap clearing statistics or advancing a waiting Single.
    #[test]
    fn rejected_and_equivalent_edits_leave_the_acquisition_alone() {
        let (mut ui, shared, mut scpi, cv) = screen(0);
        scpi.exec_line(&mut ui, &cv, ":TRIG:HOLD 1;:SINGLE");
        ui.step(0.02);
        let published = || {
            let g = shared.lock().unwrap();
            (g.want.clone(), g.stamp, g.mho_raw.revision)
        };
        let before = published();
        assert!(before.0.as_ref().unwrap().single);
        let single = ui.ops.single;
        let mut fence = crate::scpi::Program::new("*OPC?");
        assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
        let operation = ui.scpi_operations();
        ui.results.rows.push(Default::default());
        scpi.exec_line(&mut ui, &cv, ":SYST:SET holdoff = 2");
        assert_eq!(ui.requests.own_wait, Holdoff::new(2.0));
        scpi.exec_line(&mut ui, &cv, ":TRIG:HOLD 5");
        assert_eq!(ui.requests.own_wait, Holdoff::new(5.0));
        ui.adjust(Item::TrigHoldoff, 1);
        assert!(ui.requests.own_wait.unwrap().ladder_value() > 9.9);
        let retained = ui.requests.own_wait;
        for (error, args) in [
            ("-224,", &["", "bad", "NaN", "inf", "1 ms", "0,1"][..]),
            ("-222,", &["-1", "1e-9", "7.99999999e-9", "1e-500", "10.0000001", "1e500"][..]),
        ] {
            for arg in args {
                for header in [":TRIG:HOLD", ":SYST:SET holdoff ="] {
                    let reply = scpi.exec_line(&mut ui, &cv, &format!("{header} {arg};:SYST:ERR?"));
                    assert!(reply.starts_with(error.as_bytes()), "{header} {arg}: {}", String::from_utf8_lossy(&reply));
                    assert_eq!(ui.requests.own_wait, retained);
                    assert_eq!(ui.m.holdoff, 0.99);
                }
            }
        }
        assert_eq!(ui.results.rows.len(), 1);
        ui.step(0.02);
        assert_eq!((ui.ops.single, published()), (single, before));
        assert_eq!(operation.state(&ui), crate::ui::scpi_operations::OperationState::Pending);
        assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    }
}
