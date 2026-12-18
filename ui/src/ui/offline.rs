// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Stored-reference session. A loaded reference stays on the live screen, with its own sample rate
//! and length, until Take over or Offline waveforms is chosen. Those hide the analog cards. Take
//! over shows one reference on the record's own time base. Offline waveforms keeps several together.
//! A SIM session is separate: its readout starts with SIM, and Live returns to acquisition.

use super::*;

/// Offline mode as the screen keeps it (ADR 0062).
#[derive(Default)]
pub(super) struct Mode {
    /// Offline mode is on. Off, the live screen stays as it is.
    pub on: bool,
    /// the reference named on the card that replaces the trigger card, and read by the DVM and the counter
    pub slot: usize,
    /// the live settings put back when the mode is turned off
    pub hold: Option<LiveHold>,
}

/// Live settings put back when the mode is turned off.
pub(super) struct LiveHold {
    on: [bool; NCH],
    ref_on: [bool; NREF],
    run: RunState,
    status: TrigStatus,
    tscale: usize,
    tfine: f32,
    delay: f32,
}

impl Ui {
    pub fn set_offline(&mut self, on: bool) {
        if on == self.offline.on {
            return;
        }
        if on {
            self.offline.hold = Some(LiveHold {
                on: std::array::from_fn(|c| self.m.ch[c].on),
                ref_on: std::array::from_fn(|i| self.refs[i].as_ref().is_some_and(|r| r.on)),
                run: self.m.run,
                status: self.m.status,
                tscale: self.m.tscale,
                tfine: self.m.tfine,
                delay: self.m.delay,
            });
            self.offline.on = true;
            if self.look == reflook::RefLook::Live {
                self.look = reflook::RefLook::TakeOver;
            }
            self.idle_analog();
            self.ph.clear();
            self.phz.clear();
        } else {
            self.offline.on = false;
            self.look = reflook::RefLook::Live;
            self.sim_play = false;
            if let Some(h) = self.offline.hold.take() {
                for (c, on) in h.on.into_iter().enumerate() {
                    self.m.ch[c].on = on && c < n_ch();
                }
                for (i, r) in self.refs.iter_mut().enumerate() {
                    if let Some(r) = r {
                        r.on = h.ref_on[i];
                    }
                }
                self.m.run = h.run;
                self.m.status = h.status;
                self.m.tscale = h.tscale;
                self.m.tfine = h.tfine;
                self.m.delay = h.delay;
            }
            self.dirty_map = true;
        }
    }

    /// Analog off and the acquisition held, so the demo source is not on screen.
    pub(super) fn idle_analog(&mut self) {
        for ch in &mut self.m.ch {
            ch.on = false;
        }
        self.m.run = RunState::Stop;
        self.m.status = TrigStatus::Stop;
    }

    /// Import and Play, while the mode is on: show `slot`, analog off, TIME from that record.
    pub(super) fn present_record(&mut self, slot: usize) {
        let slot = slot.min(NREF - 1);
        self.idle_analog();
        self.offline.slot = slot;
        self.sim_play = false;
        let spec = self.refs[slot].as_mut().map(|r| {
            r.on = true;
            (r.t0, r.dt, r.v.len())
        });
        if let Some((t0, dt, n)) = spec {
            let t0 = self.source_time_origin(WaveId::Ref(slot), t0);
            self.apply_record_timebase(t0, dt, n);
            self.m.zoom = n > 8192 && !self.zoom_view.user_closed;
            if self.m.zoom {
                let detail = dt * 8192.0 / HDIV as f64;
                self.m.zscale = tscales().iter().rposition(|&t| t as f64 <= detail).unwrap_or(0);
                self.m.zdelay = (t0 + 0.5 * dt * 8192.0) as f32;
            }
        }
        self.m.eye_src = WaveId::Ref(slot);
        self.select_workspace_source(WaveId::Ref(slot));
        self.ph.clear();
        self.phz.clear();
        // Install the stopped screen gate before touching other references.
        // A previous full SSC record may be millions of samples long.
        self.refresh_stopped_reference();
    }

    /// Horizontal scale that fits the record, including a factor below the live 1 ns step.
    pub(super) fn apply_record_timebase(&mut self, t0: f64, dt: f64, n: usize) {
        if n < 2 || !(dt > 0.0) {
            return;
        }
        let span = n as f64 * dt;
        let want = (span / HDIV as f64) as f32;
        let ts = tscales();
        if want >= ts[0] {
            self.m.tscale = ts.iter().position(|&t| t as f64 >= want as f64 * 0.999).unwrap_or(ts.len() - 1);
            self.m.tfine = 1.0;
        } else {
            self.m.tscale = 0;
            self.m.tfine = (want / ts[0]).clamp(1e-6, 1.0);
        }
        self.m.delay = (t0 + span / 2.0) as f32;
    }

    pub(super) fn run_caption(&self) -> (&'static str, Rgb) {
        if self.record_mode() {
            return match (self.m.run, self.m.status) {
                (RunState::Stop, _) => ("STOP", RED),
                (_, TrigStatus::Wait) => ("ARMED", AMBER),
                (_, TrigStatus::Triggered) => ("TRIG'D", GREEN),
                _ => ("AUTO", GREEN),
            };
        }
        match (self.m.run, self.m.status) {
            _ if self.cal_owned() => ("CAL", ACCENT),
            (RunState::Stop, _) | (_, TrigStatus::Stop) => ("STOP", RED),
            // roll mode streams without a trigger: no TRIG'D there
            _ if board().slow_mode(&self.m) == crate::board::Slow::Roll => ("ROLL", GREEN),
            (_, TrigStatus::Triggered) => ("TRIG'D", GREEN),
            (_, TrigStatus::Auto) => ("AUTO", GREEN),
            (_, TrigStatus::Wait) => ("WAIT", AMBER),
        }
    }

    /// Sample rate and depth for the top line. The bool is the live acquire mode that follows it.
    pub(super) fn acq_caption(&self) -> (String, bool) {
        if self.record_mode() {
            let kind = if self.session_is_sim { "SIM" } else { "REF" };
            if let Some(r) =
                self.refs.get(self.active_reference()).and_then(|r| r.as_ref()).filter(|r| r.v.len() >= 2 && r.dt > 0.0)
            {
                let sr = 1.0 / r.dt;
                return (
                    format!(
                        "{kind} \u{b7} {} \u{b7} {}",
                        si_digits(sr, "Sa/s", 3),
                        si_digits(r.v.len() as f64, "pts", 3)
                    ),
                    false,
                );
            }
            return (format!("{kind} \u{b7} \u{2014}"), false);
        }
        let captured = self.last[0].as_ref().and_then(|r| {
            if let Some(raw) = r.raw.as_ref() {
                return Some((raw.frame.acq.0, raw.frame.acq.1));
            }
            if matches!(self.src, Source::Demo { .. }) {
                let points = r.ch.iter().map(Vec::len).max().unwrap_or(0);
                return (points > 0 && r.dt > 0.0).then_some((1.0 / r.dt, points));
            }
            None
        });
        // the MHO's own path states the request's preview where it has no current frame, never an older record
        #[cfg(oos_board = "mho")]
        let captured = captured.filter(|_| !self.src.mho_own());
        let (sr, depth) = self.rate_depth_or(captured);
        (format!("{} \u{b7} {}", si_digits(sr, "Sa/s", 3), si_digits(depth as f64, "pts", 3)), true)
    }

    /// Sample rate and depth the screen states for the live acquisition (the top bar, `:ACQuire:SRATe?` and
    /// `:ACQuire:MDEPth?`, the system page): in STOP on the MHO's own path those of the record held
    /// (`held_rate_depth`); else of the current request's latest hardware frame; else the request's preview
    /// (`preview_rate_depth`). On the MHO's own path a frame is the current request's only while the request the
    /// screen would publish now is the one published (`own_request_unpublished`).
    pub(crate) fn shown_rate_depth(&self) -> (f64, u64) {
        self.rate_depth_or(None)
    }

    /// `shown_rate_depth`, with `captured` (the record shown, for a source without a current hardware frame) before
    /// the request's preview: the top line's caption.
    fn rate_depth_or(&self, captured: Option<(f64, usize)>) -> (f64, u64) {
        self.held_rate_depth()
            .unwrap_or_else(|| self.src.hw_rate_depth().filter(|_| !self.own_request_unpublished()).or(captured))
            .map_or_else(|| self.preview_rate_depth(), |(r, n)| (r, n as u64))
    }

    /// On the MHO's own path, a setting changed since the screen's last step publishes another request than the one
    /// the owner has, the screen's holds applied to a copy (`Source::hw_request_moved`): until that step the owner's
    /// latest frame still counts as current, and it is the previous request's, so a query right after the setting
    /// stated the rate and depth before it for up to a step (G-ACQ-73). False on every other path and in a
    /// stored-reference or SIM session.
    fn own_request_unpublished(&self) -> bool {
        #[cfg(oos_board = "mho")]
        if !self.record_mode() && self.src.mho_own() {
            let candidate = self.mixed_bus_mode().then(|| self.mixed_bus_hardware_model());
            return self.src.hw_request_moved(candidate.as_ref().unwrap_or(&self.m));
        }
        false
    }

    /// The request's preview of rate and depth, for a request without a record: on the MHO's own path the record its
    /// owner takes for it (`own_preview`), elsewhere the model's choice.
    pub(super) fn preview_rate_depth(&self) -> (f64, u64) {
        #[cfg(oos_board = "mho")]
        if let Some(p) = self.own_preview() {
            return (p.rate, p.depth);
        }
        self.m.srate_depth()
    }

    /// The depth of `own_preview`; None on every other path.
    pub(super) fn own_preview_depth(&self) -> Option<u64> {
        #[cfg(oos_board = "mho")]
        return self.own_preview().map(|p| p.depth);
        #[cfg(not(oos_board = "mho"))]
        None
    }

    /// On the MHO's own path, the record its owner takes for the request the screen holds, once the screen's holds have
    /// run (`board::mho::own_preview`): not the model's stock-system choice, which differs at many time bases, depths,
    /// modes and layouts (G-ACQ-70). None in a stored-reference or SIM session and where the owner takes nothing.
    #[cfg(oos_board = "mho")]
    pub(super) fn own_preview(&self) -> Option<crate::board::mho::OwnPreview> {
        if self.record_mode() || !self.src.mho_own() {
            return None;
        }
        crate::board::mho::own_preview(&self.m)
    }

    /// In STOP on the MHO's own path, what the screen states is the live record it accepted and holds, as that record
    /// was taken (from its own frame), or nothing (None inside: the request's preview stands) when it holds none of
    /// the board's (G-ACQ-69). The own path withdraws the shared frame's numbers with each new generation, so a Single
    /// cancelled over the held record left it without numbers; and a frame published in the current generation is not
    /// a record the screen accepted: one in the queue at the STOP, one the zones refused, a counted result left out.
    /// A record of the history viewed has no frame (the history drops it): it is stated as the rate and depth kept
    /// with it when it was taken (G-ACQ-72).
    /// None (no say) while running, where the latest frame of the request is stated, in a stored-reference or SIM
    /// session, and on every other path.
    pub(super) fn held_rate_depth(&self) -> Option<Option<(f64, usize)>> {
        #[cfg(oos_board = "mho")]
        if self.m.run == RunState::Stop && !self.record_mode() && self.src.mho_own() {
            let shown = self.last[0].as_ref();
            return Some(match shown.and_then(|r| r.raw.as_ref()) {
                Some(raw) => crate::wave::frame_rate_depth(&raw.frame),
                None => shown.and(self.history.viewed_acq()),
            });
        }
        None
    }

    /// The sample rate and points per channel a live record of the MHO's own path was taken at, from its frame
    /// (`wave::frame_rate_depth`), kept with its history entry (G-ACQ-72); None on every other path and in a
    /// stored-reference or SIM session.
    pub(super) fn own_record_rate_depth(&self, rec: &Record) -> Option<(f64, usize)> {
        #[cfg(oos_board = "mho")]
        if !self.record_mode() && self.src.mho_own() {
            return rec.raw.as_ref().and_then(|raw| crate::wave::frame_rate_depth(&raw.frame));
        }
        let _ = rec;
        None
    }

    /// Slot the DVM and the counter read while the mode is on.
    pub(super) fn offline_meter(&self) -> Option<usize> {
        self.record_mode().then_some(self.active_reference())
    }

    pub(super) fn ref_card_lines(&self) -> (String, String) {
        let i = self.offline.slot.min(NREF - 1);
        match &self.refs[i] {
            Some(r) => {
                let sub = if r.label.is_empty() { format!("{} pts", r.v.len()) } else { r.label.clone() };
                (format!("R{}", i + 1), sub)
            }
            None => (format!("R{}", i + 1), "empty".into()),
        }
    }

    pub(super) fn offline_kind(it: Item) -> Option<Kind> {
        match it {
            Item::Offline => Some(Kind::Choice),
            _ => None,
        }
    }

    pub(super) fn offline_label(it: Item) -> Option<&'static str> {
        match it {
            Item::Offline => Some("Record"),
            _ => None,
        }
    }

    pub(super) fn offline_value(&self, it: Item) -> Option<String> {
        match it {
            Item::Offline => Some(match self.look {
                reflook::RefLook::Live => "With live".into(),
                reflook::RefLook::TakeOver => "Take over".into(),
                reflook::RefLook::Waves => "Offline".into(),
            }),
            Item::DvmSrc | Item::CntSrc if self.offline.on => Some(format!("R{}", self.offline.slot.min(NREF - 1) + 1)),
            _ => None,
        }
    }

    pub(super) fn offline_options(&self, it: Item) -> Option<Vec<String>> {
        match it {
            Item::Offline => Some(vec!["With live".into(), "Take over".into(), "Offline".into()]),
            Item::DvmSrc | Item::CntSrc if self.offline.on => Some((0..NREF).map(|i| format!("R{}", i + 1)).collect()),
            _ => None,
        }
    }

    pub(super) fn offline_adjust(&mut self, it: Item, d: i32) -> bool {
        match it {
            Item::Offline => {
                if d != 0 {
                    let order = [reflook::RefLook::Live, reflook::RefLook::TakeOver, reflook::RefLook::Waves];
                    let i = order.iter().position(|x| *x == self.look).unwrap_or(0);
                    let n = (i as i32 + d).rem_euclid(order.len() as i32) as usize;
                    self.set_look(order[n]);
                }
                true
            }
            Item::DvmSrc | Item::CntSrc if self.offline.on => {
                if d != 0 {
                    self.offline.slot = (self.offline.slot as i32 + d).rem_euclid(NREF as i32) as usize;
                    self.measure_refs();
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui() -> Ui {
        crate::ui::testkit::demo_ui()
    }

    // Break it catches: the demo's caption (the top bar's layout) taken from the screen-resampled record (1.8 MSa/s,
    // 3.60k) instead of the native frame behind it (40 MSa/s, 100k).
    #[test]
    fn the_demo_caption_states_the_native_frame() {
        let mut u = ui();
        u.m.mdepth = mdepths().iter().position(|d| d.1 == 100_000).unwrap();
        // full memory is prepared off the event thread (`acquire_display_record`)
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let rec = loop {
            if let Some(rec) = u.acquire_display_record(0.02) {
                break rec;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        assert_eq!(rec.ch[0].len(), 3600);
        let acq = rec.raw.as_ref().map(|r| r.frame.acq).expect("a native frame");
        assert_eq!(acq.1, 100_000);
        u.last[0] = Some(rec);
        let want = format!("{} \u{b7} {}", si_digits(acq.0, "Sa/s", 3), si_digits(acq.1 as f64, "pts", 3));
        assert_eq!(u.acq_caption(), (want, true));
    }

    #[test]
    fn roll_mode_says_roll_not_trigd() {
        let mut u = ui();
        u.m.tscale = tscales().iter().position(|&t| t as f64 >= board().roll_tdiv() * 0.999).unwrap();
        (u.m.tfine, u.m.run, u.m.status) = (1.0, RunState::Run, TrigStatus::Triggered);
        u.m.auto_roll = true;
        assert_eq!(u.run_caption().0, "ROLL");
        assert!(u.hdmi_header().contains("ROLL"));
        u.m.auto_roll = false;
        assert_eq!(u.run_caption().0, "TRIG'D");
        u.m.run = RunState::Stop;
        assert_eq!(u.run_caption().0, "STOP");
    }

    #[test]
    fn the_live_screen_is_unchanged_until_the_mode_is_on() {
        let mut u = ui();
        assert!(!u.offline.on);
        assert!(u.m.ch[0].on);
        assert_eq!(u.run_caption().0, "WAIT");
        assert!(u.acq_caption().1);
        let cards = u.cards().0.map(|r| r.w);
        assert!(cards[0] >= 54);
        u.set_offline(true);
        assert!(u.cards().0.iter().all(|r| r.w == 0));
        assert!(u.m.ch.iter().all(|c| !c.on));
        assert_eq!(u.run_caption().0, "STOP");
        assert!(!u.acq_caption().1);
        u.set_offline(false);
        assert!(u.m.ch[0].on);
        assert!(u.m.ch[1..].iter().all(|c| !c.on));
        assert_eq!(u.m.run, RunState::Run);
        assert_eq!(u.cards().0.map(|r| r.w), cards);
        assert_eq!(u.run_caption().0, "WAIT");
    }

    #[test]
    fn a_session_can_start_with_no_demo_on_the_channels() {
        let mut u = ui();
        u.set_offline(true);
        for _ in 0..4 {
            u.step(0.04);
        }
        assert_eq!(u.counts.wfm_total, 0);
        assert!(u.last[0].is_none());
        assert!(u.m.ch.iter().all(|c| !c.on));
        assert!(u.ph.map.iter().all(|m| m.iter().all(|&h| h == 0)));
        assert_eq!(u.run_caption().0, "STOP");
        let r = Ui::RUN_PILL;
        u.tap(r.x + 8, r.y + 8);
        assert_eq!(u.run_caption().0, "STOP");
    }

    #[test]
    fn import_matches_play_on_the_record() {
        let dir = crate::ui::testkit::Scratch::new("offline");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut live = ui();
        live.files.dir = dir.clone();
        let scale = live.m.tscale;
        let dt = 5e-9;
        let n = 400;
        let sine: Vec<f32> =
            (0..n).map(|k| (0.5 + (2.0 * std::f64::consts::PI * 40e6 * k as f64 * dt).sin()) as f32).collect();
        write_csv(&dir, 1, 0.0, dt, &sine);
        live.activate(Item::RefImport);
        assert!(live.m.ch[0].on && !live.offline.on, "a live import adds an overlay without taking over acquisition");
        assert_eq!(live.m.tscale, scale, "import cannot silently change the ADC timebase");
        assert!(live.cards().0.iter().any(|card| card.w > 0));
        assert!(live.refs[0].as_ref().unwrap().on);
        live.set_look(reflook::RefLook::TakeOver);
        assert!(
            live.m.ch.iter().all(|channel| !channel.on) && live.offline.on,
            "Take over explicitly enters a stored-waveform session"
        );

        let mut play = ui();
        play.activate(Item::SimPlay);
        play.wait_sim_generation();
        assert!(play.m.ch[0].on, "SIM plays a stored reference and leaves the inputs as they were");
        assert!(play.refs[play.m.sim_slot].is_some());

        let mut u = ui();
        u.files.dir = dir.clone();
        let held = (u.m.tscale, u.m.tfine, u.m.delay);
        u.set_offline(true);
        u.m.sim_slot = 2;
        u.m.sim_preset = oos_dsp::serial::LANES.iter().position(|l| l.name == "PCIe 4.0").unwrap();
        u.activate(Item::SimPlay);
        u.wait_sim_generation();
        assert!(u.m.ch.iter().all(|c| !c.on));
        assert!(u.sim_play);
        assert!(matches!(u.run_caption().0, "ARMED" | "AUTO" | "TRIG'D"));
        assert_eq!(u.ref_card_lines(), ("R3".into(), "PCIe 4.0".into()));
        let rec = u.refs[2].as_ref().unwrap();
        assert!(u.m.zoom);
        assert!(u.m.time_per_div() as f64 * HDIV as f64 >= rec.v.len() as f64 * rec.dt);
        let (play_sr, _) = u.acq_caption();
        assert!(play_sr.contains("Sa/s") && !play_sr.contains("Normal"), "{}", play_sr);
        u.m.dvm_on = true;
        u.m.cnt_on = true;
        let row = u.dvm_row();
        assert!(row[0].0.starts_with("DVM R3") && row[1].0.starts_with("Counter R3"), "{:?}", row);
        assert!(u.dvm_value().is_finite());

        u.ref_page.sel = 0;
        u.activate(Item::RefImport);
        assert!(u.m.ch.iter().all(|c| !c.on));
        assert!(!u.sim_play);
        assert_eq!(u.run_caption().0, "STOP");
        assert_eq!(u.ref_card_lines().0, "R1");
        let loaded = u.refs[0].as_ref().unwrap();
        assert_eq!(loaded.v.as_ref(), &sine);
        assert!(
            u.m.time_per_div() > 0.0 && u.m.time_per_div() as f64 * HDIV as f64 <= n as f64 * dt * 1.01,
            "import fits a useful view of the record"
        );
        let (sr, live_mode) = u.acq_caption();
        assert!(!live_mode);
        assert!(sr.contains("200 MSa/s") || sr.contains("200.000"), "{}", sr);
        u.m.dvm_mode = 0;
        assert!((u.dvm_value() - 0.5).abs() < 0.05, "{}", u.dvm_value());
        u.m.dvm_mode = 1;
        assert!((u.dvm_value() - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.05, "{}", u.dvm_value());
        u.m.cnt_mode = 0;
        let hz = u.dvm_row().into_iter().find(|r| r.0.starts_with("Counter")).unwrap();
        assert!(hz.0.starts_with("Counter R1") && hz.1.contains("Hz") && hz.1 != "----", "{:?}", hz);
        u.m.cnt_mode = 2;
        assert_ne!(u.dvm_row()[1].1, "----");

        u.return_to_live();
        assert!(u.m.ch[0].on);
        assert_eq!((u.m.tscale, u.m.tfine, u.m.delay), held);
        assert!(!u.sim_play);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_gates_existing_references_before_the_first_measurement() {
        let mut u = ui();
        u.set_offline(true);
        u.refs[1] = Some(RefWave {
            color: 1,
            label: "previous capture".into(),
            ..RefWave::test(
                (0..20_000)
                    .map(|index| {
                        let amplitude = if index < 1000 { 1.0 } else { 5.0 };
                        if index % 4 < 2 {
                            -amplitude
                        } else {
                            amplitude
                        }
                    })
                    .collect::<Vec<_>>(),
                1e-9,
                0.0,
            )
        });
        let mut csv = String::from("Time (s),Volts\n");
        for index in 0..100 {
            csv.push_str(&format!("{},{}\n", index as f64 * 1e-9, if index % 4 < 2 { -0.5 } else { 0.5 }));
        }
        u.load_waveform_bytes(csv.as_bytes(), "new record.csv").unwrap();
        assert!(
            (u.meas_at(WaveId::Ref(1), Meas::Vpp) - 2.0).abs() < 1e-6,
            "existing refs use the imported screen gate immediately, not their full record"
        );
        assert!(u.reference_slice(1).unwrap().0.len() < 1000);
    }

    #[test]
    fn import_keeps_the_live_window_until_take_over() {
        let mut u = ui();
        u.refs[1] = Some(RefWave {
            color: 1,
            label: "existing".into(),
            vpd: 0.2,
            ..RefWave::test(vec![0.0, 1.0, 0.0], 1e-9, 0.0)
        });
        let held = (u.m.tscale, u.m.tfine, u.m.delay);
        let mut csv = String::from("Time (s),Volts\n");
        for index in 0..100 {
            csv.push_str(&format!("{},{}\n", index as f64 * 1e-9, if index % 4 < 2 { -0.5 } else { 0.5 }));
        }
        u.load_waveform_bytes(csv.as_bytes(), "new record.csv").unwrap();
        assert_eq!((u.m.tscale, u.m.tfine, u.m.delay), held);
        assert!(u.m.ch[0].on && !u.offline.on);
        assert!(u.refs[0].is_some() && u.refs[1].as_ref().unwrap().on);
        u.set_look(reflook::RefLook::TakeOver);
        assert_timebase(&u, 0.0, 1e-9, 100);
        assert!(u.m.ch.iter().all(|c| !c.on));
    }

    #[test]
    fn a_fast_record_stays_with_the_live_channels() {
        let mut u = ui();
        let live = u.m.time_per_div();
        let mut csv = String::from("Time (s),Volts\n");
        for index in 0..400 {
            csv.push_str(&format!("{},{}\n", index as f64 * 1e-12, if index % 2 == 0 { -0.2 } else { 0.2 }));
        }
        u.load_waveform_bytes(csv.as_bytes(), "fast.csv").unwrap();
        let (acq, live_mode) = u.acq_caption();
        assert!(live_mode, "{}", acq);
        assert_eq!(u.m.time_per_div(), live);
        assert!(u.m.ch[0].on && !u.offline.on && !u.session_is_sim);
        let note = u.live_ref_note();
        assert!(note.contains("R1") && note.contains("Sa/s"), "{note}");
        assert!(u.fit_selected_record(), "Fit record is explicit and separate from ADC Autoset");
        assert!(u.m.ch[0].on && !u.offline.on);
        assert!(u.m.time_per_div() < live);
        u.session_is_sim = true;
        assert!(u.acq_caption().0.starts_with("SIM"), "{}", u.acq_caption().0);
    }

    fn assert_timebase(u: &Ui, t0: f64, dt: f64, n: usize) {
        let span = n as f64 * dt;
        let want = span / HDIV as f64;
        let got = u.m.time_per_div() as f64;
        assert!(got + 1e-15 >= want, "time/div {} shorter than the record {}", got, want);
        assert!(got < want * 2.5 + 1e-12, "time/div {} is not the record's step", got);
        assert!((u.m.delay as f64 - (t0 + span / 2.0)).abs() < span * 1e-4 + 1e-9);
    }

    fn write_csv(dir: &std::path::Path, slot: usize, t0: f64, dt: f64, v: &[f32]) {
        let mut t = String::from("Time (s),Volts\n");
        for (k, x) in v.iter().enumerate() {
            t.push_str(&format!("{:.12e},{}\n", t0 + k as f64 * dt, x));
        }
        std::fs::write(dir.join(format!("ref{}.csv", slot)), t).unwrap();
    }
}
