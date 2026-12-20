// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Input of the screen: panel keys and knobs (with acceleration and long presses), touch (single and two fingers, drags,
//! the zoom box, the mask zones) and the taps on the top bar, the plot and the cards. Every event comes in through
//! `Ui::handle`; a new key goes into `Ui::key`, a new touch target into `Ui::tap` or `Ui::touch_in`.

use super::*;

/// The power dialog as the screen keeps it (ADR 0062): the power key opens and closes it, a key or a tap closes it.
#[derive(Default)]
pub struct Power {
    /// the dialog is open; it is drawn over everything and takes the next tap
    pub open: bool,
    /// what the dialog asked for once the storage owners are drained (drain.rs), taken by the main loop (main.rs)
    pub action: Option<PowerAction>,
}

/// What the screen asks of the main loop (main.rs), which takes it (ADR 0062).
#[derive(Default)]
pub struct Asks {
    /// a screenshot: its file, or empty for the default name
    pub shot: Option<String>,
    /// a problem report of the next picture: its file (ADR 0120)
    pub report: Option<String>,
    /// the end of the program (the command file's `quit`, the tests)
    pub quit: bool,
    /// commands for the front panel (the power handshake)
    pub panel: Vec<crate::board::PanelCmd>,
}

impl Asks {
    /// A screenshot or a report stores the frame of this step (`chores` in main.rs): the GPU hands its picture back
    /// into the canvas at once, not one step later.
    pub fn picture_now(&self) -> bool {
        self.shot.is_some() || self.report.is_some()
    }
}

/// A front-panel key awaiting its long action or repeating after an immediate action.
#[derive(Clone, Copy)]
enum Held {
    Long { key: u8, since: f64, done: bool },
    Repeat { key: u8, since: f64, next: f64 },
}

/// What the input keeps between two events (ADR 0062).
pub(super) struct State {
    /// a key held on the front panel (`panel_key`)
    held: Option<Held>,
    /// a finger on the card of a channel that is on, since when (a long touch: AC/DC, as the key)
    pub card: Option<(usize, f64)>,
    /// when each knob turned last, for its acceleration (`knob_accel`)
    pub knob_t: [f64; 16],
    /// screen path of the zone being drawn
    pub zone_path: Vec<(i32, i32)>,
    /// two fingers on the plot
    pub pinch: Pinch,
    /// in the XY cursor mode the multipurpose knobs move the horizontal cursors Y1 and Y2, not X1 and X2 (`cursor_knob`)
    pub cursor_y: bool,
}

impl Default for State {
    fn default() -> State {
        State {
            held: None,
            card: None,
            knob_t: [0.0; 16],
            zone_path: Vec::new(),
            cursor_y: false,
            pinch: Pinch {
                active: false,
                p0: (0, 0),
                p1: (0, 0),
                ref_dx: 0,
                ref_dy: 0,
                area: Rect::new(0, 0, 0, 0),
                detail: false,
            },
        }
    }
}

pub(super) struct Pinch {
    pub active: bool,
    p0: (i32, i32),
    p1: (i32, i32),
    ref_dx: i32,
    ref_dy: i32,
    area: Rect,
    detail: bool,
}

/// What a press hits, found before the touch state starts.
struct PressHits {
    in_plot: bool,
    zmap: Option<(Rect, f32, f32)>,
    grip: Option<(scroll::List, scroll::Grip)>,
}

impl Ui {
    pub fn handle(&mut self, ev: Ev) {
        if self.start_up_input(&ev) || self.greeting_input(&ev) {
            return;
        }
        match ev {
            Ev::Key(k) => self.panel_key(k),
            Ev::Touch { id, phase, x, y } => self.multi_touch(id, phase, x, y),
            Ev::Wheel { x, y, steps, ctrl, shift, alt } => {
                if self.menu_open {
                    self.knob_turn(key::MULTI1_CW, steps);
                } else if alt {
                    self.knob_turn(key::TLEVEL_CW, steps.clamp(-32, 32) * 5);
                } else if ctrl {
                    self.pointer_wheel(x, y, steps, true);
                } else if shift {
                    self.pointer_wheel_motion(x, y, steps, false, true);
                } else {
                    self.pointer_wheel(x, y, steps, false);
                }
            }
        }
    }

    /// `n` steps of the knob whose clockwise key is `cw` (`KNOB_NAMES`), counterclockwise for `n` < 0: the mouse wheel,
    /// and `knob <name> <n>` of a script or the web page (cmd.rs). At most 100 at a time, a turn and not a loop that
    /// stops the screen for minutes; 0.2 s apart, so a scripted turn gets no acceleration.
    pub fn knob_turn(&mut self, cw: u8, n: i32) {
        let n = n.clamp(-100, 100);
        for _ in 0..n.abs() {
            self.key(if n > 0 { cw } else { cw + 1 });
            self.now += 0.2;
        }
    }

    fn knob_accel(&mut self, k: u8) -> i32 {
        let i = ((k >> 4) & 15) as usize;
        let dt = self.now - self.input.knob_t[i];
        self.input.knob_t[i] = self.now;
        if dt < 0.04 {
            4
        } else if dt < 0.1 {
            2
        } else {
            1
        }
    }

    /// Force belongs to the current acquisition owner, independent of modal UI.
    pub(crate) fn force_trigger(&mut self) {
        if self.m.run == RunState::Stop && self.m.trig_mode == TrigMode::Single {
            self.scpi_arm_operation();
            self.single_armed = false;
        }
        if self.record_mode() {
            self.record_key(key::FORCE);
            return;
        }
        self.bus_candidate_key(key::FORCE);
        self.m.run = RunState::Run;
        self.seen.forced |= self.src.force_hw();
        self.toast("Force trigger");
    }

    /// A key of the front panel (the panel sends a key's code when it is pressed and 0 when it is let go): as `key`,
    /// but a key with a long press acts when it is let go, and held for `LONG_PRESS` it does its long press instead (at
    /// once, while still held): a channel key switches the channel between AC and DC coupling, Measure adds the next
    /// usual measurement. History keys step immediately and repeat while held. Scripts, the control FIFO and the web
    /// remote press keys through `key`, as before.
    pub fn panel_key(&mut self, k: u8) {
        let c = k.wrapping_sub(key::CH1) as usize;
        if (c < 4 && c < n_ch()) || k == key::MEASURE {
            // a second such key while one is held: the held one counts as a short press
            self.held_release();
            self.input.held = Some(Held::Long { key: k, since: self.now, done: false });
            return;
        }
        if k == 0 || self.input.held.is_some() {
            self.held_release();
        }
        let repeat = matches!(k, key::NAV_BACK | key::NAV_FWD) && self.history_keys_active();
        self.key(k);
        if repeat {
            self.input.held = Some(Held::Repeat { key: k, since: self.now, next: self.now + LONG_PRESS });
        }
    }

    /// History keys must not repeat an action consumed by a dialog.
    fn history_keys_active(&self) -> bool {
        !self.load_slot_ask && !self.power.open && self.wlan.osk.is_none() && self.dialog.is_none()
    }

    /// Whether another history step can advance, without requesting the endpoint again.
    fn history_can_repeat(&self, k: u8) -> bool {
        let (pos, len) = if let Some(v) =
            self.seg.view.filter(|v| self.seg_hw_on() && v.phase == crate::board::SegPhase::Done && v.recorded > 0)
        {
            (self.seg.pos, v.recorded as usize)
        } else {
            (self.history.pos, self.history.recs.len())
        };
        pos.is_some_and(|i| if k == key::NAV_BACK { i > 0 } else { i + 1 < len })
    }

    /// A held key let go: its own action, unless it was held long enough for its long press.
    fn held_release(&mut self) {
        if let Some(Held::Long { key, done: false, .. }) = self.input.held.take() {
            self.key(key);
        }
    }

    /// A key held for `LONG_PRESS`: its long press once (AC/DC for a channel key, a measurement for Measure); letting
    /// it go then does nothing more. A finger held on a channel's card: AC/DC as well, and the finger's lift is no
    /// tap. History keys repeat after the same delay, at an increasing rate.
    pub(super) fn ch_hold_poll(&mut self) {
        if let Some((c, t)) = self.input.card {
            let still = self.touch.down
                && (self.touch.x - self.touch.x0).abs() < 16
                && (self.touch.y - self.touch.y0).abs() < 16;
            if !still {
                self.input.card = None;
            } else if self.now - t >= LONG_PRESS {
                self.input.card = None;
                self.touch.down = false;
                self.toggle_ac_dc(c);
            }
        }
        if let Some(Held::Long { key: k, since: t, done: false }) = self.input.held {
            if self.now - t >= LONG_PRESS {
                self.input.held = Some(Held::Long { key: k, since: t, done: true });
                if k == key::MEASURE {
                    self.add_usual_meas();
                } else {
                    self.toggle_ac_dc(k.wrapping_sub(key::CH1) as usize);
                }
            }
        }
        if let Some(Held::Repeat { key: k, since, next }) = self.input.held {
            if self.m.run != RunState::Stop || !self.history_keys_active() || !self.history_can_repeat(k) {
                self.input.held = None;
            } else if self.now >= next {
                self.key(k);
                // Start slowly, then increase the rate with time held. At most one step per poll.
                let interval = if self.now - since >= 2.0 * LONG_PRESS { 0.1 } else { 0.25 };
                self.input.held = Some(Held::Repeat { key: k, since, next: self.now + interval });
            }
        }
    }

    /// A long press of a channel key: AC or DC coupling.
    fn toggle_ac_dc(&mut self, c: usize) {
        self.request_edit(|ui| ui.change_coupling(c));
    }

    fn change_coupling(&mut self, c: usize) {
        let to = if self.requested().ch[c].coupling == Coupling::Ac { Coupling::Dc } else { Coupling::Ac };
        if !board().couplings().contains(&to) {
            return self.toast(&format!("CH{}: no {} coupling on this scope", c + 1, to.name()));
        }
        self.m.ch[c].coupling = to;
        self.wrote([super::requests::Field::Coupling(c)]);
        self.toast(&format!("CH{}: {} coupling", c + 1, to.name()));
        self.settings_changed();
    }

    pub fn key(&mut self, k: u8) {
        if k == 0 {
            return; // release
        }
        if k == key::FORCE {
            self.force_trigger();
            return;
        }
        if self.load_slot_ask {
            self.cancel_load_slot();
            return;
        }
        if (k == key::RUNSTOP && self.m.run == RunState::Run)
            || k == key::SINGLE
            || k == key::DEFAULT
            || (0x15..=0x18).contains(&k)
        {
            self.sim_cancel_generation();
        }
        if k == key::POWER {
            self.power_key();
            return;
        }
        if self.power.open {
            self.power.open = false;
            return;
        }
        if self.wlan.osk.is_some() {
            return self.osk_key(k);
        }
        if self.dialog.is_some() {
            self.dialog = None;
            return;
        }
        if self.record_key(k) {
            #[cfg(any(target_os = "linux", test))]
            if matches!(k, key::RUNSTOP | key::SINGLE) && self.m.run == RunState::Run {
                self.stop.memory_run = true;
            }
            return;
        }
        self.bus_candidate_key(k);
        let m = &mut self.m;
        match k {
            0x15..=0x18 if (k - 0x15) as usize >= n_ch() => {
                let name = &oos_hal::model::platform().caps.name;
                self.toast(&format!("CH{}: the {} has {} channels", k - 0x14, name, n_ch()));
            }
            0x15..=0x18 => self.request_edit(|ui| ui.channel_key(k)),
            key::RUNSTOP => {
                m.run = if m.run == RunState::Run { RunState::Stop } else { RunState::Run };
                if m.run == RunState::Run {
                    #[cfg(any(target_os = "linux", test))]
                    {
                        self.stop.memory_run = true;
                    }
                    m.run_sweep();
                }
                if m.run == RunState::Run && (m.n_on() > 0 || m.la_on()) {
                    m.floor_live_tdiv();
                }
                if m.run == RunState::Run {
                    self.wrote([super::requests::Field::Sweep]);
                }
                self.live_run_accepted();
                #[cfg(oos_board = "mho")]
                self.own_stop(true);
            }
            key::SINGLE => {
                #[cfg(any(target_os = "linux", test))]
                {
                    self.stop.memory_run = true;
                }
                self.ops.arm_single();
                m.set_sweep(TrigMode::Single);
                m.run = RunState::Run;
                self.single_armed = false;
                self.dirty_map = true;
                if m.n_on() > 0 || m.la_on() {
                    m.floor_live_tdiv();
                }
                self.wrote([super::requests::Field::Sweep]);
                self.live_run_accepted();
            }
            key::AUTO => {
                self.autoset_live_only();
            }
            key::CLEAR => self.clear_display(),
            key::DEFAULT => self.default_key(),
            key::SLOPE => self.adjust(Item::TrigSlope, 1),
            key::FORCE => {
                self.force_trigger();
            }
            key::MEASURE => self.open_meas_list(),
            key::CURSOR => {
                if self.m.cursor == CursorMode::Off {
                    self.m.cursor = CursorMode::Time;
                }
                self.toggle_menu(MenuId::Cursor)
            }
            key::TMENU => self.toggle_menu(MenuId::Trigger),
            // the Horizontal Menu key: Acquire (with Horizontal as a sub menu); the TIME card opens Horizontal
            key::HMENU => self.toggle_menu(MenuId::Acquire),
            key::QUICK => self.quick(),
            key::TOUCHLOCK => {
                self.m.touch_lock = !self.m.touch_lock;
                let s = if self.m.touch_lock { "Touch locked" } else { "Touch on" };
                self.toast(s);
            }
            key::MATH => self.toggle_menu(MenuId::Math),
            key::REF => self.toggle_menu(MenuId::Ref),
            key::ANALYSE => self.toggle_menu(MenuId::Decode),
            // history: back / forward step through the stored records (stops the acquisition), play-stop = live
            key::NAV_BACK => self.history_step(-1),
            key::NAV_FWD => self.history_step(1),
            key::NAV_PLAY | key::NAVIGATE => {
                if self.history.pos.is_some() {
                    self.history.pos = None;
                    self.m.run = RunState::Run;
                    self.toast("Live");
                } else {
                    self.history_step(0);
                }
            }
            key::LA | key::GI => self.request_edit(|ui| ui.aux_key(k)),
            0xf1..=0xf4 => self.toast(&format!("CH{} overload", k - 0xf0)),
            // Only the two zero pushes write directly. Turns go through
            // adjust; scrolling a menu needs no acquisition snapshot.
            0x8c | 0x9c => self.request_edit(|ui| ui.knob(k)),
            _ => self.knob(k),
        }
    }

    /// The power key: the MCU is told not to power down; the power dialog opens or closes.
    fn power_key(&mut self) {
        // the stock Launcher answers every power-key press with "cancel power-down" (FA 05 02); the MCU very
        // likely cuts power by itself otherwise (board.md section 4)
        self.asks.panel.push(crate::board::PanelCmd::CancelPowerDown);
        self.power.open = !self.power.open;
        if self.power.open {
            self.dialog = None;
            self.close_menu();
        }
    }

    /// A channel key: turns the channel on, selects it, opens or closes its menu.
    fn channel_key(&mut self, k: u8) {
        let m = &mut self.m;
        let c = (k - 0x15) as usize;
        if !m.ch[c].on {
            m.ch[c].on = true;
            m.active = c;
            if m.run == RunState::Run {
                m.floor_live_tdiv();
            }
            self.wrote([super::requests::Field::Enabled(c)]);
            self.open_menu(MenuId::Channel(c));
        } else if m.n_on() > 1 && m.active != c {
            // several channels on: the first press only selects the channel, so the knobs act on it; the
            // next press opens its menu. Another channel's menu would show the wrong channel: it closes.
            m.active = c;
            if self.menu_open && matches!(self.menu, MenuId::Channel(_)) {
                self.close_menu();
            }
        } else if self.menu_open && self.menu == MenuId::Channel(c) {
            m.ch[c].on = false;
            self.wrote([super::requests::Field::Enabled(c)]);
            self.menu_open = false;
            self.select_a_channel_that_is_on(c);
        } else {
            m.active = c;
            self.open_menu(MenuId::Channel(c));
        }
        self.select_workspace_source(WaveId::Ch(if self.m.ch[c].on { c } else { self.m.active }));
        self.settings_changed();
    }

    /// After channel `c` went off: when it was the selected one, the first channel still on is selected, so the
    /// vertical knobs act on a channel that is shown (#523). The key and the menu's On both come here.
    pub(super) fn select_a_channel_that_is_on(&mut self, c: usize) {
        if self.m.active != c || self.m.ch[c].on {
            return;
        }
        if let Some(o) = (0..NCH).find(|&i| self.m.ch[i].on) {
            self.select_workspace_source(WaveId::Ch(o));
        }
    }

    /// The Default key: the default set-up, keeping the Quick key action and the text size.
    fn default_key(&mut self) {
        let m = &self.m;
        let meas = Self::default_meas();
        // the Quick key action is a preference, not part of the set-up that Default resets
        let (quick, text_size) = (m.quick, m.text_size);
        let mut fresh = Model::default();
        fresh.keep_session(&self.m);
        self.m = fresh;
        self.wrote(super::requests::Field::all());
        #[cfg(oos_board = "mho")]
        self.default_own_holdoff();
        self.m.meas = meas;
        (self.m.quick, self.m.text_size) = (quick, text_size);
        self.bus_auto = None;
        self.clear_measurement_statistics();
        self.select_workspace_source(WaveId::Ch(self.m.active));
        self.meas_own.rows.clear();
        self.meas_own.dialog = None;
        self.ensure_meas_own();
        self.results.on = false;
        self.xy = false;
        self.mask_sw.forget();
        self.close_menu();
        self.dirty_map = true;
        self.toast("Default set-up");
    }

    /// The LA and generator keys: their page, or a note when the scope has no such port.
    fn aux_key(&mut self, k: u8) {
        let p = oos_hal::model::platform();
        let (name, has) =
            if k == key::LA { ("logic analyser port", p.caps.la) } else { ("generator", p.caps.has_gen()) };
        if !has {
            self.toast(&format!("The {} has no {}", p.caps.name, name));
        } else if k == key::GI {
            self.open_menu(MenuId::Afg);
        } else {
            self.la_key();
        }
    }

    fn knob(&mut self, k: u8) {
        let base = k & 0xf0;
        let sub = k & 0x0f;
        if !(0x8..=0xe).contains(&(base >> 4)) || !(0xa..=0xc).contains(&sub) {
            return;
        }
        let push = sub == 0xc;
        let dir = if sub == 0xa { 1 } else { -1 };
        let acc = if push { 1 } else { self.knob_accel(k) };
        if let Some(WaveId::Ref(slot)) = self.selected_workspace_source() {
            self.ref_page.sel = slot;
            match base {
                0xd0 => {
                    if push {
                        self.toggle_menu(MenuId::Ref);
                    } else {
                        self.adjust(Item::RefVpd, -dir);
                    }
                    return;
                }
                0x90 => {
                    if push {
                        if let Some(r) = self.refs[self.ref_page.sel].as_mut() {
                            r.offset = 0.0;
                        }
                        self.settings_changed();
                    } else {
                        self.adjust(Item::RefOffset, dir * acc);
                    }
                    return;
                }
                _ => {}
            }
        } else if self.record_mode() && matches!(base, 0xd0 | 0x90) {
            self.toast("Select a loaded reference for the vertical controls");
            return;
        }
        let c = self.m.active;
        match base {
            0xd0 => {
                if push {
                    self.toggle_menu(MenuId::Channel(c));
                } else {
                    // CW = more sensitive (smaller V/div)
                    self.adjust(Item::ChScale(c), -dir);
                }
            }
            0x90 => {
                if push {
                    self.m.ch[c].offset = 0.0;
                    self.wrote([super::requests::Field::Offset(c)]);
                    self.settings_changed();
                } else {
                    self.adjust(Item::ChOffset(c), dir * acc);
                }
            }
            0xc0 => {
                if push {
                    let on = !self.m.zoom;
                    self.set_zoom(on);
                } else if self.m.zoom {
                    self.adjust(Item::ZScale, -dir);
                } else {
                    self.adjust(Item::HScale, -dir);
                }
            }
            0x80 => {
                if push {
                    if self.m.zoom {
                        self.m.zdelay = self.m.delay;
                        self.wrote([super::requests::Field::ZoomDelay]);
                    } else {
                        self.m.delay = 0.0;
                        self.wrote([super::requests::Field::Delay]);
                    }
                    self.settings_changed();
                } else if self.m.zoom {
                    self.adjust(Item::ZDelay, -dir * acc);
                } else {
                    self.adjust(Item::HDelay, -dir * acc);
                }
            }
            0xe0 => {
                if push {
                    self.level_50();
                } else {
                    self.adjust(Item::TrigLevel, dir * acc);
                }
            }
            0xb0 | 0xa0 => {
                let items = self.items(self.menu);
                if !self.menu_open {
                    // multi 2 turned over a Bode plot moves its cursor, so the menu need not cover it (#50)
                    if base == 0xa0 && !push && self.bode_cursor_step(dir * acc) {
                        return;
                    }
                    // with the cursors on, each knob moves one cursor and a push switches vertical and horizontal ones
                    if self.cursor_knob(base == 0xb0, push, dir * acc) {
                        return;
                    }
                    self.open_menu(MenuId::Main);
                    return;
                }
                if items.is_empty() {
                    return;
                }
                self.focus = self.focus.min(items.len() - 1);
                let it = items[self.focus];
                let picker = self
                    .dlg_layout()
                    .and_then(|d| d.rows.get(self.focus).map(|r| matches!(r.ctl, Ctl::Pick)))
                    .unwrap_or(false);
                if push {
                    if picker {
                        // push on a choice with a long list: the list
                        self.open_picker(it);
                    } else if Self::kind(it) == Kind::Value {
                        // push on a value: next item
                        self.focus = (self.focus + 1) % items.len();
                    } else {
                        self.activate(it);
                    }
                } else if base == 0xb0 {
                    // multi 1 selects the item
                    self.focus = (self.focus as i32 + dir).rem_euclid(items.len() as i32) as usize;
                    self.pick_follow_focus();
                } else {
                    // multi 2 changes the value
                    if Self::kind(it) != Kind::Action {
                        self.adjust(it, dir * acc);
                    }
                }
            }
            _ => {}
        }
    }

    /// Two fingers in the grid: horizontal spread = time/div, vertical spread = V/div of the active channel.
    fn multi_touch(&mut self, id: i32, ph: Phase, x: i32, y: i32) {
        if self.load_slot_ask {
            if id == 0 && ph == Phase::Up {
                self.load_slot_tap(x, y);
            }
            return;
        }
        if self.eye_open() && self.eye_pane_rect().contains(x, y) {
            if id == 0 {
                self.touch_ev(ph, x, y);
            }
            return;
        }
        if self.m.touch_lock {
            if id == 0 {
                self.touch_ev(ph, x, y);
            }
            return;
        }
        let map = self.zoom_drag_map(self.touch.x, self.touch.y);
        let modal =
            self.load_slot_ask || self.menu_open || self.dialog.is_some() || self.power.open || self.wlan.osk.is_some();
        let p = &mut self.input.pinch;
        if id == 1 {
            match ph {
                Phase::Down => {
                    let on_plot = map.filter(|(area, _, _)| area.contains(x, y));
                    if let Some((area, _, _)) = on_plot.filter(|_| !modal && self.touch.down) {
                        p.active = true;
                        p.area = area;
                        p.detail = self.m.zoom && p.area.y >= Self::split_zoom(self.plot.grid).1.y;
                        p.p0 = (self.touch.x, self.touch.y);
                        p.p1 = (x, y);
                        p.ref_dx = (p.p1.0 - p.p0.0).abs();
                        p.ref_dy = (p.p1.1 - p.p0.1).abs();
                        // cancel the one-finger drag, and the hold of the first finger: a pinch is no long press
                        // that opens the context menu (#590)
                        self.touch.drag = Drag::None;
                        self.zoom_box.path.clear();
                        self.zoom_box.map = None;
                        self.workspace_cancel_hold();
                    }
                }
                Phase::Move => p.p1 = (x, y),
                Phase::Up => {
                    p.active = false;
                    self.touch.drag = Drag::None;
                    self.touch.down = false; // no tap when the first finger lifts
                }
            }
        } else if p.active {
            match ph {
                Phase::Move => p.p0 = (x, y),
                Phase::Up => {
                    p.active = false;
                    self.touch.down = false;
                }
                Phase::Down => {}
            }
        } else {
            self.touch_ev(ph, x, y);
            return;
        }
        let p = &mut self.input.pinch;
        if !p.active {
            return;
        }
        let dx = (p.p1.0 - p.p0.0).abs();
        let dy = (p.p1.1 - p.p0.1).abs();
        let mut dt = 0;
        let mut dv = 0;
        if p.ref_dx > 40 && dx * 100 > p.ref_dx * 135 {
            dt = -1;
            p.ref_dx = dx;
        } else if p.ref_dx > 40 && dx * 100 < p.ref_dx * 74 {
            dt = 1;
            p.ref_dx = dx;
        }
        if p.ref_dy > 40 && dy * 100 > p.ref_dy * 135 {
            dv = -1;
            p.ref_dy = dy;
        } else if p.ref_dy > 40 && dy * 100 < p.ref_dy * 74 {
            dv = 1;
            p.ref_dy = dy;
        }
        let area = p.area;
        let detail = p.detail;
        let midpoint = ((p.p0.0 + p.p1.0) as f32 * 0.5, (p.p0.1 + p.p1.1) as f32 * 0.5);
        let fx = ((midpoint.0 - area.x as f32) / area.w.max(1) as f32).clamp(0.0, 1.0);
        let fy = ((midpoint.1 - area.y as f32) / area.h.max(1) as f32).clamp(0.0, 1.0);
        // an FFT that gives the axes of this window: its span and its scale (`fft_touch.rs`)
        // with the zoom on the gestures stay with it, as a drag does (`pick_drag`)
        if let Some(k) = if detail || self.m.zoom { None } else { self.fft_axis_in(area) } {
            if dt != 0 {
                self.fft_span_step(k, dt, fx);
            }
            if dv != 0 {
                self.fft_select_for_edit(k);
                self.adjust(Item::MathScale, dv);
            }
            return;
        }
        if dt != 0 {
            if detail {
                self.zoom_horizontal_step(dt, area, fx);
            } else {
                self.main_horizontal_step(dt, fx);
            }
        }
        if dv != 0 {
            if detail {
                self.zoom_vertical_step(-dv, area, fy);
            } else if !self.m.zoom {
                match self.selected_workspace_source() {
                    Some(WaveId::Ref(i)) => {
                        self.ref_page.sel = i;
                        self.adjust(Item::RefVpd, dv);
                    }
                    _ => self.adjust(Item::ChScale(self.m.active), dv),
                }
            }
        }
    }

    /// A finger in a split plot works in the window it went down in: its channels, its rectangle.
    pub(super) fn touch_ev(&mut self, ph: Phase, x: i32, y: i32) {
        if self.workspace_touch(ph, x, y) {
            return;
        }
        if self.plot.wins.len() < 2 {
            return self.touch_in(ph, x, y);
        }
        let keep = (self.plot.area, self.plot.cur_win);
        let w = if ph == Phase::Down {
            self.plot.wins.iter().position(|r| r.contains(x, y)).unwrap_or(0)
        } else {
            self.touch.win.min(self.plot.wins.len() - 1)
        };
        (self.plot.area, self.plot.cur_win) = (self.plot.wins[w], w);
        self.touch_in(ph, x, y);
        (self.plot.area, self.plot.cur_win) = keep;
    }

    /// One finger's press, move or lift in the area of the current window.
    fn touch_in(&mut self, ph: Phase, x: i32, y: i32) {
        let covered = self.dlg_layout().is_some_and(|d| d.r.contains(x, y));
        // the corner buttons are taps that stay in place: a press on one is no drag of the trace or of the button
        let on_btn = !covered
            && (self.full_btn().1.contains(x, y)
                || (self.plot_btns_shown() && (self.zoom_btn().1.contains(x, y) || self.win_btn().1.contains(x, y))));
        let in_plot = ph == Phase::Down
            && self.plot.grid.contains(x, y)
            && !covered
            && !on_btn
            && !(self.eye_open() && self.eye_pane_rect().contains(x, y));
        // a zoom box starts on the waveform, not on the zoom bar or the view button
        let on_chrome = ph == Phase::Down
            && ((self.zoom_btn().1.contains(x, y) && !self.view_on())
                || (self.m.zoom && self.zoom_readout().contains(x, y))
                || (self.view_on() && self.view_btn().contains(x, y)));
        let zmap = if self.zoom_box.arm && in_plot && !on_chrome { self.zoom_drag_map(x, y) } else { None };
        // a finger on a list that scrolls (the measurement page, the Results pane, a table) moves it
        let grip = if ph == Phase::Down
            && !self.m.touch_lock
            && self.dialog.is_none()
            && !self.power.open
            && self.wlan.osk.is_none()
        {
            self.scroll_grip(x, y)
        } else {
            None
        };
        match ph {
            Phase::Down => self.touch_down(x, y, PressHits { in_plot, zmap, grip }),
            Phase::Move => self.touch_move(x, y),
            _ => self.touch_up(x, y),
        }
    }

    /// A press: the touch state starts, and what the finger is on picks the drag it may become.
    fn touch_down(&mut self, x: i32, y: i32, hits: PressHits) {
        let PressHits { in_plot, zmap, grip } = hits;
        let sd = if self.m.zoom { self.requested_zoom().1 } else { self.m.delay };
        let t = &mut self.touch;
        *t = TouchState {
            down: true,
            x0: x,
            y0: y,
            x,
            y,
            drag: Drag::None,
            start_offset: 0.0,
            start_delay: sd,
            start_level: self.m.trig_level,
            start_cur: 0.0,
            start_fft: 0.0,
            win: self.plot.cur_win,
        };
        if self.m.touch_lock || self.dialog.is_some() || self.power.open || self.wlan.osk.is_some() {
            return;
        }
        if let Some((l, g)) = grip {
            t.drag = Drag::Scroll(l, g);
            return;
        }
        if !in_plot {
            // a finger held on the card of a channel that is on: AC/DC, as the channel key
            let (chs, _, _) = self.cards();
            self.input.card =
                chs.iter().position(|r| r.contains(x, y)).filter(|&c| self.m.ch[c].on).map(|c| (c, self.now));
        } else {
            // an edge strip of the plot swipes between the views (not while a zoom box is armed)
            let edge = zmap.is_none() && self.view_edge(x);
            let t = &mut self.touch;
            t.drag = if edge { Drag::ViewEdge } else { Drag::Pending };
            if let Some(map) = zmap {
                t.drag = Drag::ZoomBox;
                self.zoom_box.path = vec![(x, y), (x, y)];
                self.zoom_box.map = Some(map);
            } else if let Some((k, _)) = self.zone_trig.arm {
                t.drag = Drag::Zone(k);
                self.input.zone_path = vec![(x, y)];
            }
        }
    }

    /// A move: a scroll or a view swipe goes on, a pending press picks its drag, and the drag follows the finger.
    fn touch_move(&mut self, x: i32, y: i32) {
        let t = &mut self.touch;
        if !t.down {
            return;
        }
        t.x = x;
        t.y = y;
        if let Drag::Scroll(l, g) = t.drag {
            let y0 = t.y0;
            self.scroll_move(l, g, y0, y);
            return;
        }
        if t.drag == Drag::ViewEdge {
            let (x0, dx, dy) = (t.x0, x - t.x0, y - t.y0);
            match self.view_swipe(x0, dx, dy) {
                Some(true) => self.touch.drag = Drag::None,
                Some(false) => return,
                None => self.touch.drag = Drag::Pending,
            }
        }
        let t = &mut self.touch;
        let (tx0, ty0, tdrag) = (t.x0, t.y0, t.drag);
        let (dx, dy) = (x - tx0, y - ty0);
        if tdrag == Drag::Pending && (dx.abs() > 10 || dy.abs() > 10) {
            // choose what to drag
            let drag = self.pick_drag(tx0, ty0, dx, dy);
            self.touch_start_drag(drag);
        }
        self.touch_drag_to(x, y);
    }

    /// What a press at (`tx0`, `ty0`) drags once it moved by (`dx`, `dy`): zoom edges, cursors, levels, offsets or delay.
    fn pick_drag(&self, tx0: i32, ty0: i32, dx: i32, dy: i32) -> Drag {
        let near_right = tx0 > self.plot.area.x + self.plot.area.w - 50;
        let near_left = tx0 < self.plot.area.x + 50;
        let cur_hit = |frac: f32, vertical: bool| -> bool {
            if vertical {
                (self.plot.area.x + (frac * self.plot.area.w as f32) as i32 - tx0).abs() < 24
            } else {
                (self.plot.area.y + (frac * self.plot.area.h as f32) as i32 - ty0).abs() < 24
            }
        };
        let m = &self.m;
        // the cursors stand in the window of the active channel
        let cur_hit = |frac: f32, vertical: bool| {
            self.selected_workspace_source().is_some_and(|id| self.workspace_source_visible_here(id))
                && cur_hit(frac, vertical)
        };
        let overview_drag = if m.zoom {
            let overview = Self::split_zoom(self.plot.grid).0;
            if overview.contains(tx0, ty0) {
                let ppd = overview.w as f32 / HDIV;
                let half = tscales()[m.zscale] * HDIV * 0.5;
                let edge = |time| overview.x + overview.w / 2 + ((time - m.delay) / m.time_per_div() * ppd) as i32;
                let left = (tx0 - edge(m.zdelay - half)).abs();
                let right = (tx0 - edge(m.zdelay + half)).abs();
                Some(if left < 20 && left <= right {
                    Drag::ZoomLeft
                } else if right < 20 {
                    Drag::ZoomRight
                } else {
                    Drag::Overview
                })
            } else {
                None
            }
        } else {
            None
        };
        if let Some(drag) = overview_drag {
            drag
        } else if m.cursor == CursorMode::Xy && dy.abs() >= dx.abs() && cur_hit(m.cur_c, false) {
            Drag::CursorC
        } else if m.cursor == CursorMode::Xy && dy.abs() >= dx.abs() && cur_hit(m.cur_d, false) {
            Drag::CursorD
        } else if matches!(m.cursor, CursorMode::Time | CursorMode::Track | CursorMode::Xy) && cur_hit(m.cur_a, true) {
            Drag::CursorA
        } else if matches!(m.cursor, CursorMode::Time | CursorMode::Track | CursorMode::Xy) && cur_hit(m.cur_b, true) {
            Drag::CursorB
        } else if m.cursor == CursorMode::Volt && cur_hit(m.cur_a, false) {
            Drag::CursorA
        } else if m.cursor == CursorMode::Volt && cur_hit(m.cur_b, false) {
            Drag::CursorB
        } else if near_right
            && dy.abs() >= dx.abs()
            && self.trigger_absolute_level_visible(false)
            && (m.trig_ref.is_some() || self.shows(m.trig_src))
        {
            let secondary = matches!(m.trig_type, TrigType::Delay | TrigType::SetupHold);
            let upper = self.trigger_level_y(m.trig_level, false).unwrap_or(ty0);
            let lower = self.trigger_level_y(m.trig_level2, secondary).unwrap_or(ty0);
            if matches!(
                m.trig_type,
                TrigType::Runt | TrigType::Slope | TrigType::Window | TrigType::Delay | TrigType::SetupHold
            ) && (ty0 - lower).abs() < (ty0 - upper).abs()
            {
                Drag::Level2
            } else {
                Drag::Level
            }
        } else if let Some(k) = self.fft_axis().filter(|_| !m.zoom) {
            // an FFT that gives the axes here: its band and its offset, not the time base and a channel
            if dy.abs() > dx.abs() {
                Drag::FftOffset(k)
            } else {
                Drag::FftCentre(k)
            }
        } else if m.zoom && dy.abs() > dx.abs() {
            Drag::ZoomVertical
        } else if let Some(r) = self.drag_reference().filter(|_| dy.abs() > dx.abs()) {
            Drag::RefOffset(r)
        } else if dy.abs() > dx.abs() {
            // nearest enabled channel marker when starting at the left edge, else the active channel (in a
            // split plot: of this window)
            let mut c = if self.shows(m.active) {
                m.active
            } else {
                (0..NCH).find(|&i| m.ch[i].on && self.shows(i)).unwrap_or(m.active)
            };
            let mut best = i32::MAX;
            if near_left {
                for i in 0..NCH {
                    if m.ch[i].on && self.shows(i) {
                        let d = (self.y_of_volts(i, 0.0) - ty0).abs();
                        if d < best {
                            best = d;
                            c = i;
                        }
                    }
                }
            }
            let bus_d = (self.bus_y() - ty0).abs();
            if m.bus.on && bus_d <= 18 && bus_d < best {
                Drag::Bus
            } else {
                Drag::Offset(c)
            }
        } else {
            Drag::Delay
        }
    }

    /// The start values of a drag just picked, and the source it selects.
    fn touch_start_drag(&mut self, drag: Drag) {
        if self.fft_start_drag(drag) {
            return;
        }
        let old = self.requested();
        let start_offset = match drag {
            Drag::Offset(c) => old.ch[c].offset,
            Drag::RefOffset(i) => self.refs[i].as_ref().map_or(0.0, |reference| reference.offset),
            // A held handle needs the requested starting span. Otherwise keep
            // the usual mapping from the finger's position to overview time.
            Drag::ZoomLeft | Drag::ZoomRight
                if (old.zscale, old.zdelay, old.delay, old.time_per_div())
                    != (self.m.zscale, self.m.zdelay, self.m.delay, self.m.time_per_div()) =>
            {
                tscales()[old.zscale] * HDIV
            }
            Drag::ZoomVertical => self.zoom_view.vcenter,
            Drag::Bus => self.m.bus.pos,
            _ => 0.0,
        };
        let start_cur = match drag {
            Drag::ZoomLeft => old.zdelay + tscales()[old.zscale] * HDIV * 0.5,
            Drag::ZoomRight => old.zdelay - tscales()[old.zscale] * HDIV * 0.5,
            Drag::CursorA => self.m.cur_a,
            Drag::CursorB => self.m.cur_b,
            Drag::CursorC => self.m.cur_c,
            Drag::CursorD => self.m.cur_d,
            _ => 0.0,
        };
        match drag {
            Drag::ZoomVertical => {
                if let Some(i) = self.drag_reference() {
                    self.select_workspace_source(WaveId::Ref(i));
                } else if let Some(c) = (0..NCH).find(|&c| self.m.ch[c].on && self.shows(c)) {
                    self.select_workspace_source(WaveId::Ch(c));
                }
            }
            Drag::Offset(c) => self.select_workspace_source(WaveId::Ch(c)),
            Drag::RefOffset(i) => self.select_workspace_source(WaveId::Ref(i)),
            _ => {}
        }
        let start_level = if drag == Drag::Level2 { old.trig_level2 } else { old.trig_level };
        if matches!(drag, Drag::Delay | Drag::Overview) {
            self.touch.start_delay = if self.m.zoom { old.zdelay } else { old.delay };
        }
        let t = &mut self.touch;
        t.start_level = start_level;
        t.drag = drag;
        t.start_offset = start_offset;
        t.start_cur = start_cur;
    }

    /// The drag under way follows the finger at (`x`, `y`).
    fn touch_drag_to(&mut self, x: i32, y: i32) {
        match self.touch.drag {
            Drag::Overview
            | Drag::ZoomLeft
            | Drag::ZoomRight
            | Drag::Offset(_)
            | Drag::Delay
            | Drag::Level
            | Drag::Level2 => self.request_edit(|ui| ui.move_drag(x, y)),
            _ => self.move_drag(x, y),
        }
    }

    fn move_drag(&mut self, x: i32, y: i32) {
        let t = &self.touch;
        let (dx, dy) = (x - t.x0, y - t.y0);
        let ppx = self.plot.area.w as f32 / HDIV;
        let ppy = self.plot.area.h as f32 / VDIV;
        match t.drag {
            Drag::FftCentre(k) => {
                let start = t.start_fft;
                self.fft_drag_centre(k, start, dx as f64 / ppx as f64);
            }
            Drag::FftOffset(k) => {
                let start = t.start_offset;
                self.fft_drag_offset(k, start + dy as f32 / ppy);
            }
            Drag::ZoomVertical => {
                self.zoom_view.vcenter = t.start_offset + dy as f32 / ppy / self.zoom_view.vfactor;
                self.dirty_map = true;
            }
            Drag::RefOffset(i) => {
                if let Some(reference) = &mut self.refs[i] {
                    reference.offset = t.start_offset - dy as f32 / ppy * reference.vpd;
                }
            }
            Drag::Overview => {
                let overview = Self::split_zoom(self.plot.grid).0;
                self.m.zdelay = t.start_delay + dx as f32 / (overview.w as f32 / HDIV) * self.requested_time();
                self.wrote([super::requests::Field::ZoomDelay]);
                self.clamp_zoom();
                self.settings_changed();
            }
            Drag::ZoomLeft | Drag::ZoomRight => {
                let overview = Self::split_zoom(self.plot.grid).0;
                let span = if t.start_offset > 0.0 {
                    let delta = dx as f32 / (overview.w as f32 / HDIV) * self.requested_time();
                    t.start_offset + if t.drag == Drag::ZoomLeft { -delta } else { delta }
                } else {
                    let time = self.m.delay
                        + (x - overview.x - overview.w / 2) as f32 / (overview.w as f32 / HDIV) * self.m.time_per_div();
                    if t.drag == Drag::ZoomLeft {
                        t.start_cur - time
                    } else {
                        time - t.start_cur
                    }
                };
                let wanted = (span / HDIV).max(tscales()[0]);
                self.m.zscale = tscales()
                    .iter()
                    .enumerate()
                    .min_by(|a, b| (a.1 - wanted).abs().total_cmp(&(b.1 - wanted).abs()))
                    .map_or(0, |(i, _)| i);
                let half = tscales()[self.m.zscale] * HDIV * 0.5;
                self.m.zdelay = if t.drag == Drag::ZoomLeft { t.start_cur - half } else { t.start_cur + half };
                self.wrote([super::requests::Field::Zoom, super::requests::Field::ZoomDelay]);
                self.clamp_zoom();
                self.settings_changed();
            }
            Drag::Offset(c) => {
                let vpd = self.requested_vpd(c);
                let offset = t.start_offset - dy as f32 / ppy * vpd;
                if !offset.is_finite() {
                    return;
                }
                self.m.ch[c].offset = offset;
                self.wrote([super::requests::Field::Offset(c)]);
                self.settings_changed();
            }
            Drag::Delay => {
                if self.m.zoom {
                    let zt = tscales()[self.requested_zoom().0];
                    self.m.zdelay = t.start_delay - dx as f32 / ppx * zt;
                    self.wrote([super::requests::Field::ZoomDelay]);
                    self.clamp_zoom();
                } else {
                    self.m.delay = t.start_delay - dx as f32 / ppx * self.requested_time();
                    self.wrote([super::requests::Field::Delay]);
                }
                self.settings_changed();
            }
            Drag::Level | Drag::Level2 => {
                let lower = t.drag == Drag::Level2;
                let secondary = lower && matches!(self.m.trig_type, TrigType::Delay | TrigType::SetupHold);
                let id = if secondary { self.m.trigger_wave2() } else { self.m.trigger_wave() };
                let ppy = self
                    .source_area(id)
                    .map_or(ppy, |area| area.h as f32 / VDIV * self.zoom_vertical_transform(area).0);
                let old = self.requested();
                let vpd = match if secondary { old.trigger_wave2() } else { old.trigger_wave() } {
                    WaveId::Ch(c) => old.ch[c].volts_per_div(),
                    WaveId::Ref(_) => self.trigger_vpd(secondary),
                };
                let level = t.start_level - dy as f32 / ppy * vpd;
                // a two-level type: the dragged line stops at the other one, as the knob does
                let two = old.trig_type.two_level();
                if lower {
                    self.m.trig_level2 = if two { level.min(old.trig_level) } else { level };
                    self.wrote([super::requests::Field::Lower]);
                } else {
                    self.m.trig_level = if two { level.max(old.trig_level2) } else { level };
                    self.wrote([super::requests::Field::Level]);
                }
                self.settings_changed();
            }
            Drag::Bus => {
                self.m.bus.pos = (t.start_offset - dy as f32 / ppy).clamp(BUS_POS_MIN, BUS_POS_MAX);
                self.settings_changed();
            }
            Drag::Zone(_) => {
                let shape = self.zone_trig.arm.is_some_and(|a| a.1);
                let last = self.input.zone_path.last().copied().unwrap_or((x, y));
                if !shape {
                    self.input.zone_path.truncate(1);
                    self.input.zone_path.push((x, y));
                } else if (x - last.0).abs() + (y - last.1).abs() >= 6 {
                    self.input.zone_path.push((x, y));
                }
            }
            Drag::ZoomBox => {
                if let Some(p) = self.zoom_box.path.last_mut() {
                    *p = (x, y);
                }
            }
            Drag::CursorA | Drag::CursorB | Drag::CursorC | Drag::CursorD => {
                let v = if self.m.cursor == CursorMode::Volt || matches!(t.drag, Drag::CursorC | Drag::CursorD) {
                    t.start_cur + dy as f32 / self.plot.area.h as f32
                } else {
                    t.start_cur + dx as f32 / self.plot.area.w as f32
                }
                .clamp(0.0, 1.0);
                match t.drag {
                    Drag::CursorA => self.m.cur_a = v,
                    Drag::CursorB => self.m.cur_b = v,
                    Drag::CursorC => self.m.cur_c = v,
                    Drag::CursorD => self.m.cur_d = v,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// A lift: it ends the drag, finishes a zone or a zoom box, or is a tap.
    fn touch_up(&mut self, x: i32, y: i32) {
        let t = &mut self.touch;
        let was = (t.down, t.drag, t.x0, t.y0);
        t.down = false;
        t.drag = Drag::None;
        if !was.0 {
            return;
        }
        if let Drag::Zone(k) = was.1 {
            self.finish_zone(k);
            return;
        }
        if was.1 == Drag::ZoomBox {
            self.finish_zoom_box();
            return;
        }
        if self.dialog.is_some() {
            self.dialog = None;
            return;
        }
        if self.m.touch_lock {
            // the Menu button ("Locked") is the one touch target left: it unlocks
            if self.menu_btn().contains(was.2, was.3) {
                self.key(key::TOUCHLOCK);
            }
            return;
        }
        // a press on a list that did not move it is a tap on what is under the finger
        if let Drag::Scroll(_, g) = was.1 {
            if matches!(g, scroll::Grip::Content { .. }) && (x - was.2).abs() < 16 && (y - was.3).abs() < scroll::SLOP {
                self.tap(was.2, was.3);
            }
            return;
        }
        if (was.1 == Drag::None || was.1 == Drag::Pending || was.1 == Drag::ViewEdge)
            && (x - was.2).abs() < 16
            && (y - was.3).abs() < 16
        {
            self.tap(was.2, was.3);
        }
    }

    /// A box magnifies both axes without changing source scales or acquisition.
    fn finish_zoom_box(&mut self) {
        let path = std::mem::take(&mut self.zoom_box.path);
        let map = self.zoom_box.map.take();
        if path.len() != 2 {
            return;
        }
        let ((x0, y0), (x1, y1)) = (path[0], path[1]);
        // A plain tap ends box drawing; valid boxes can be drawn repeatedly.
        if (x1 - x0).abs() < 12 || (y1 - y0).abs() < 12 {
            if (x1 - x0).abs() < 12 && (y1 - y0).abs() < 12 {
                self.zoom_box.arm = false;
            }
            return;
        }
        let Some((a, tdiv, delay)) = map else { return };
        if a.w < 8 || tdiv <= 0.0 {
            return;
        }
        let ppd = a.w as f32 / HDIV;
        let at = |x: i32| {
            let x = x.clamp(a.x, a.x + a.w - 1);
            delay + (x - (a.x + a.w / 2)) as f32 / ppd * tdiv
        };
        let (t0, t1) = (at(x0.min(x1)), at(x0.max(x1)));
        let span = t1 - t0;
        if span <= 0.0 {
            return;
        }
        // finest step whose window still holds the box, and not slower than the main time base
        let scales = tscales();
        let mut z = 0;
        while z < self.m.tscale && scales[z] * HDIV < span * 0.999 {
            z += 1;
        }
        let on = self.m.zoom;
        let (factor, center) = self.zoom_vertical_transform(a);
        let low = y0.min(y1).clamp(a.y, a.y + a.h);
        let high = y0.max(y1).clamp(a.y, a.y + a.h);
        let midpoint = (low + high) as f32 * 0.5;
        let next_center = center + (0.5 - (midpoint - a.y as f32) / a.h as f32) * VDIV / factor;
        let next_factor = (factor * a.h as f32 / (high - low).max(1) as f32).clamp(1.0, 1024.0);
        if !on {
            self.zoom_view.saved = Some((self.m.tscale, self.m.tfine, self.m.delay));
        }
        self.m.zscale = z;
        self.m.zdelay = (t0 + t1) * 0.5;
        self.wrote([super::requests::Field::Zoom, super::requests::Field::ZoomDelay]);
        self.m.zoom = true;
        self.zoom_view.vfactor = next_factor;
        self.zoom_view.vcenter = next_center;
        self.clamp_zoom();
        self.zoom_box.arm = true;
        self.dirty_map = true;
        if !on {
            self.relayout();
        }
    }

    /// Turns the drawn screen path into zone `k` (waveform coordinates of its source channel).
    fn finish_zone(&mut self, k: usize) {
        let shape = self.zone_trig.arm.is_some_and(|a| a.1);
        self.zone_trig.arm = None;
        let path = std::mem::take(&mut self.input.zone_path);
        let a = self.plot.area;
        let (tdiv, delay) = self.view();
        let ch = &self.m.ch[self.m.zones[k].src];
        let ppx = a.w as f64 / HDIV as f64;
        let to_wave = |(x, y): (i32, i32)| {
            let t = (x - (a.x + a.w / 2)) as f64 / ppx * tdiv as f64 + delay as f64;
            let v = self.zoom_divs_at(a, (y - a.y) as f32 / a.h as f32) as f64 * ch.volts_per_div() as f64
                - ch.offset as f64;
            (t, v)
        };
        let ok = if shape {
            path.len() >= 3
        } else {
            path.len() == 2 && (path[0].0 - path[1].0).abs() > 4 && (path[0].1 - path[1].1).abs() > 4
        };
        if !ok {
            self.toast("Zone too small");
            return;
        }
        let points = path.into_iter().map(to_wave).collect();
        let z = &mut self.m.zones[k];
        z.pts = points;
        z.on = true;
        self.toast(&format!("Zone {} set", k + 1));
    }

    /// Zones (green = must intersect, red = must not) and the zone being drawn.
    pub(super) fn draw_zones(&self, cv: &mut Canvas) {
        let a = self.plot.area;
        let (tdiv, delay) = self.view();
        let ppx = a.w as f64 / HDIV as f64;
        cv.set_clip(a);
        for (k, z) in self.m.zones.iter().enumerate() {
            if z.pts.len() < 2 || !self.shows(z.src) {
                continue;
            }
            let ch = &self.m.ch[z.src];
            let px = |(t, v): (f64, f64)| {
                let x = a.x as f64 + a.w as f64 / 2.0 + (t - delay as f64) / tdiv as f64 * ppx;
                let y = self.zoom_y_of_divs(a, ((v + ch.offset as f64) / ch.volts_per_div() as f64) as f32) as f64;
                (x.clamp(-1e4, 1e4).round() as i32, y.clamp(-1e4, 1e4).round() as i32)
            };
            let poly: Vec<(i32, i32)> = z.polygon().into_iter().map(px).collect();
            let col = if !z.on {
                DIM
            } else if z.inside {
                GREEN
            } else {
                RED
            };
            for i in 0..poly.len() {
                let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
                cv.line(p.0, p.1, q.0, q.1, col);
                cv.line(p.0 + 1, p.1, q.0 + 1, q.1, col);
            }
            let (lx, ly) = poly.iter().fold((i32::MAX, i32::MAX), |(x, y), p| (x.min(p.0), y.min(p.1)));
            cv.text(&self.fonts().s, lx + 4, ly + 14, &format!("Z{}", k + 1), col);
        }
        // the path being drawn is in screen coordinates: once, over the whole plot
        if self.plot.cur_win != 0 {
            cv.no_clip();
            return;
        }
        cv.set_clip(self.plot.grid);
        if self.zone_trig.arm.is_some_and(|a| a.1) {
            for w in self.input.zone_path.windows(2) {
                cv.line(w[0].0, w[0].1, w[1].0, w[1].1, ACCENT);
            }
        }
        if self.zone_trig.arm.is_some_and(|a| !a.1) && self.input.zone_path.len() == 2 {
            let ((x0, y0), (x1, y1)) = (self.input.zone_path[0], self.input.zone_path[1]);
            for (p, q) in [((x0, y0), (x1, y0)), ((x1, y0), (x1, y1)), ((x1, y1), (x0, y1)), ((x0, y1), (x0, y0))] {
                cv.line(p.0, p.1, q.0, q.1, ACCENT);
            }
        }
        cv.no_clip();
    }

    pub fn tap(&mut self, x: i32, y: i32) {
        if self.load_slot_tap(x, y) {
            return;
        }
        let box_button =
            self.m.zoom && self.zoom_controls().iter().any(|(rect, text)| *text == "Box" && rect.contains(x, y));
        if !box_button {
            self.zoom_box.arm = false;
        }
        if self.workspace_popup_tap(x, y) {
            return;
        }
        if self.single_btn().contains(x, y) {
            self.key(key::SINGLE);
            return;
        }
        if !self.full_on() && self.m.bar_compact && self.workspace_footer_tap(x, y) {
            return;
        }
        if self.power.open {
            self.power_tap(x, y);
            return;
        }
        if self.wlan.osk.is_some() {
            return self.osk_tap(x, y);
        }
        if self.meas_cfg_tap(x, y) {
            return;
        }
        if self.dialog.is_some() {
            self.dialog = None;
            return;
        }
        if self.tap_menu(x, y) {
            return;
        }
        if self.fft_label_tap(x, y) {
            return;
        }
        if self.waves_board_tap(x, y) {
            return;
        }
        if let Some(r) = self.live_ref_fit_rect() {
            if r.contains(x, y) {
                self.fit_shown_reference();
                return;
            }
        }
        if !self.menu_open && (self.measurement_navigation_tap(x, y) || self.strip_tap(x, y)) {
            return;
        }
        if self.auto_bar_tap(x, y) {
            return;
        }
        if self.full_btn().1.contains(x, y) {
            self.toggle_expand();
            return;
        }
        if !self.menu_open && self.eye_open() && self.eye_pane_rect().contains(x, y) {
            if self.eye_tap(x, y) || self.eye_column_tap(x, y) {
                return;
            }
            let a = self.eye_pane_rect();
            if y < a.y + workspace::HEADER {
                self.eye_header_tap(x, y);
            }
            return;
        }
        if self.zoom_btn().1.contains(x, y) && !self.view_on() {
            self.set_zoom(!self.m.zoom);
            return;
        }
        if self.win_btn().1.contains(x, y) && self.plot_btns_shown() {
            return self.toggle_menu(MenuId::Windows);
        }
        if self.zoom_close_tap(x, y) {
            return;
        }
        if self.view_on() && self.view_btn().contains(x, y) {
            return self.toggle_menu(MenuId::ViewMore);
        }
        if !self.menu_open && self.m.view == AView::Eye && !self.xy && (self.eye_tap(x, y) || self.eye_column_tap(x, y))
        {
            return;
        }
        if self.table_tap(x, y) || self.pane_tap(x, y) {
            return;
        }
        if self.eye_tap(x, y) {
            return;
        }
        if self.full_on() {
            // no top bar and no cards: only what is over the plot
            if let Some((h, _)) = self.results_rects() {
                if Rect::new(h.x, h.y - 5, h.w, h.h + 10).contains(x, y) {
                    self.results.folded = !self.results.folded;
                    return;
                }
            }
            if self.menu_open && self.plot.grid.contains(x, y) {
                self.close_menu();
            }
            return;
        }
        self.tap_top_bar(x, y);
    }

    /// A tap while the power dialog is open: it closes; Power off or Restart begins the drain unless an update runs.
    fn power_tap(&mut self, x: i32, y: i32) {
        self.power.open = false;
        let (_, [off, restart, _]) = self.pwr_layout();
        if (off.contains(x, y) || restart.contains(x, y)) && self.update_busy() {
            // a cut now leaves recovery half-written (docs/update.md)
            self.toast("Update running: wait until it is done");
        } else if off.contains(x, y) {
            // the drain first: a log it ends says so in the log, the screen says what comes
            self.close_begin(PowerAction::Off);
            self.toast("Powering off ...");
        } else if restart.contains(x, y) {
            self.close_begin(PowerAction::Restart);
            self.toast("Restarting ...");
        }
    }

    /// A tap on the top bar, the menu button or the results header; the rest goes to the cards.
    fn tap_top_bar(&mut self, x: i32, y: i32) {
        let pill = self.run_pill();
        if self.top_hit(pill).contains(x, y) {
            return self.key(key::RUNSTOP);
        }
        if let Some((b, _)) = self.status_boxes().into_iter().find(|(_, r)| self.top_hit(*r).contains(x, y)) {
            return self.toggle_menu(b.page);
        }
        if self.view_box_tap(x, y) {
            return;
        }
        // sample rate, depth and mode in the top bar: the page that sets them
        let end = self.view_box().map_or(self.top_buttons().first().map_or(self.top_right(), |b| b.2.x), |v| v.x) - 4;
        if self.top_hit(Rect::new(pill.x + pill.w, pill.y, end - pill.x - pill.w, pill.h)).contains(x, y) {
            return self.toggle_menu(if self.record_mode() { MenuId::Ref } else { MenuId::Acquire });
        }
        for (b, _, r) in self.top_buttons() {
            if self.top_hit(r).contains(x, y) {
                return match b {
                    TopBtn::Menu(id) => self.toggle_menu(id),
                    TopBtn::Live => self.return_to_live(),
                };
            }
        }
        if self.menu_btn().contains(x, y) {
            return self.toggle_menu(MenuId::Main);
        }
        // header of the results overlay (40 px touch area): fold / unfold
        if let Some((h, _)) = self.results_rects() {
            if Rect::new(h.x, h.y - 5, h.w, h.h + 10).contains(x, y) {
                self.results.folded = !self.results.folded;
                return;
            }
        }
        self.tap_cards(x, y);
    }

    /// A tap on the channel, LA, generator, time, record or trigger cards, or on the grid to close the menu.
    fn tap_cards(&mut self, x: i32, y: i32) {
        let (chs, tr, trg) = self.cards();
        for (c, r) in chs.iter().enumerate() {
            if r.contains(x, y) {
                if !self.m.ch[c].on {
                    self.request_edit(|ui| {
                        ui.m.ch[c].on = true;
                        ui.wrote([super::requests::Field::Enabled(c)]);
                        ui.settings_changed();
                    });
                } else if self.m.n_on() > 1 && self.m.active != c {
                    // as the channel key: with several channels on, the first tap only selects; the next opens the
                    // menu. Another channel's menu would show the wrong channel: it closes.
                    self.m.active = c;
                    if self.menu_open && matches!(self.menu, MenuId::Channel(_)) {
                        self.close_menu();
                    }
                    return self.select_workspace_source(WaveId::Ch(c));
                }
                self.m.active = c;
                return self.toggle_menu(MenuId::Channel(c));
            }
        }
        let (la, gen) = self.aux_cards();
        if la.is_some_and(|r| r.contains(x, y)) {
            // like a channel: an LA that is off comes on with its page
            if self.m.la.on {
                return self.toggle_menu(MenuId::La);
            }
            return self.la_key(); // says so when there is no probe
        }
        if gen.is_some_and(|r| r.contains(x, y)) {
            // only the page: an output does not come on by touching a card
            return self.toggle_menu(MenuId::Afg);
        }
        if tr.contains(x, y) {
            // the zoom/delay line: tap it to toggle zoom without opening Horizontal
            if y >= tr.y + tr.h / 2 {
                let on = !self.m.zoom;
                self.set_zoom(on);
                return;
            }
            return self.toggle_menu(MenuId::Horizontal);
        }
        if self.record_mode() {
            for (slot, rect) in self.record_cards() {
                if rect.contains(x, y) {
                    self.ref_page.sel = slot;
                    self.offline.slot = slot;
                    self.sources.a = WaveId::Ref(slot);
                    if x >= rect.x + rect.w - 42 && y < rect.y + 28 {
                        if let Some(reference) = self.refs[slot].as_mut() {
                            reference.on = !reference.on;
                        }
                        return;
                    }
                    return self.toggle_menu(MenuId::Ref);
                }
            }
        }
        if trg.contains(x, y) {
            if self.record_mode() {
                let (run, live) = Self::session_buttons(trg);
                if run.contains(x, y) {
                    self.key(key::RUNSTOP);
                } else if live.contains(x, y) {
                    self.return_to_live();
                } else {
                    self.toggle_menu(MenuId::Trigger);
                }
                return;
            }
            // the buttons are low: each takes its half of the card for the finger
            if x >= Self::trig_parts(trg).0.x - 6 {
                return self.adjust(if y < trg.y + trg.h / 2 { Item::TrigSrc } else { Item::TrigMode }, 1);
            }
            return self.toggle_menu(MenuId::Trigger);
        }
        if self.menu_open && self.plot.grid.contains(x, y) {
            self.close_menu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testkit::demo_ui;

    #[test]
    fn held_zoom_pan_starts_in_requested_coordinates() {
        check_zoom_drag(Drag::Overview);
    }

    #[test]
    fn held_zoom_pan_edges_keep_the_requested_span() {
        check_zoom_drag(Drag::ZoomLeft);
        check_zoom_drag(Drag::ZoomRight);
    }

    fn check_zoom_drag(drag: Drag) {
        use crate::ui::requests::Field;
        for held in [false, true] {
            let mut ui = demo_ui();
            ui.m.zoom = true;
            ui.m.tscale = 10;
            ui.m.tfine = 1.0;
            ui.m.zscale = 8;
            ui.m.zdelay = tscales()[10];
            ui.wrote([Field::Time, Field::Zoom, Field::ZoomDelay]);
            if held {
                ui.m.tscale = 5;
                ui.m.zscale = 5;
                ui.m.zdelay = 0.0;
            }
            ui.plot.grid.w = 800;
            let overview = Ui::split_zoom(ui.plot.grid).0;
            let side = if drag == Drag::ZoomLeft { -1.0 } else { 1.0 };
            let edge = ui.m.zdelay + side * tscales()[ui.m.zscale] * HDIV * 0.5;
            let x = overview.x + overview.w / 2 + (edge / ui.m.time_per_div() * 800.0 / HDIV).round() as i32;
            ui.touch_down(x, 10, PressHits { in_plot: true, zmap: None, grip: None });
            ui.touch_start_drag(drag);
            let dx = if drag == Drag::Overview { 50 } else { 0 };
            ui.touch_drag_to(x + dx, 10);
            let requested = ui.requested();
            assert_eq!(requested.zscale, 8);
            let shift = dx as f32 * HDIV / 800.0 * tscales()[10];
            assert!((requested.zdelay - (tscales()[10] + shift)).abs() < tscales()[0]);
            assert!(ui.m.zscale <= ui.m.tscale);
        }
    }

    // Break it catches: a report packing the picture of the step before (the menu still open, the address still in the
    // top bar), because the GPU kept the frame of its step and handed it back one step later
    #[test]
    fn a_screenshot_and_a_report_take_the_picture_of_their_step() {
        let mut a = Asks::default();
        assert!(!a.picture_now());
        a.report = Some("r.tar".into());
        assert!(a.picture_now(), "report");
        a.report = None;
        a.shot = Some(String::new());
        assert!(a.picture_now(), "screenshot");
    }

    #[test]
    fn stored_and_sim_panel_arms_request_memory_recovery() {
        for sim in [false, true] {
            for k in [key::RUNSTOP, key::SINGLE] {
                let mut ui = demo_ui();
                ui.refs[0] = Some(RefWave::test(vec![0.0, 1.0, 0.0], 1e-9, 0.0));
                ui.offline.on = !sim;
                ui.offline.slot = 0;
                ui.session_is_sim = sim;
                ui.m.sim_slot = 0;
                ui.memory_hold(true);
                assert!(ui.record_mode());
                ui.key(k);
                assert_eq!(ui.m.run, RunState::Run);
                assert!(ui.take_memory_run(), "accepted panel arm must request latch recovery");
                assert!(!ui.take_memory_run());
            }
        }
        let mut ui = demo_ui();
        ui.offline.on = true;
        ui.memory_hold(true);
        ui.key(key::SINGLE);
        assert_eq!(ui.m.run, RunState::Stop);
        assert!(!ui.take_memory_run(), "an empty source must not request recovery");
    }

    #[test]
    fn scpi_recovery_requests_require_an_accepted_stored_or_sim_arm() {
        for sim in [false, true] {
            for loaded in [false, true] {
                for command in [":RUN", ":SING"] {
                    let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
                    if loaded {
                        ui.refs[0] = Some(RefWave::test(vec![0.0, 1.0, 0.0], 1e-9, 0.0));
                    }
                    ui.offline.on = !sim;
                    ui.offline.slot = 0;
                    ui.session_is_sim = sim;
                    ui.m.sim_slot = 0;
                    ui.memory_hold(true);
                    assert!(ui.record_mode());
                    crate::ui::testkit::q(&mut scpi, &mut ui, &cv, command);
                    assert_eq!(ui.m.run == RunState::Run, loaded, "{sim} {loaded} {command}");
                    assert_eq!(ui.take_memory_run(), loaded, "{sim} {loaded} {command}");
                    assert!(!ui.take_memory_run());
                    if !loaded {
                        assert_eq!(
                            crate::ui::testkit::toast_text(&ui),
                            Some("Load a waveform or start a simulation first")
                        );
                    }
                }
            }
        }
    }

    fn wheel(ui: &mut Ui, steps: i32, alt: bool) {
        ui.handle(Ev::Wheel { x: 10, y: 10, steps, ctrl: false, shift: false, alt });
    }

    /// What a turn left: the menu's focus and the whole setup.
    fn state(ui: &Ui) -> (usize, String) {
        (ui.focus, crate::store::setup_text(&ui.m))
    }

    /// With a menu open the wheel is Multi 1, with Alt the trigger level (5 steps a notch): each as `knob <name> <n>`
    /// of a script turns it, and the turn changes something.
    #[test]
    fn the_wheel_turns_multi1_in_a_menu_and_the_trigger_level_with_alt() {
        let (mut wheeled, mut scripted, untouched) = (demo_ui(), demo_ui(), demo_ui());
        for ui in [&mut wheeled, &mut scripted] {
            ui.open_menu(MenuId::Channel(0));
        }
        wheel(&mut wheeled, 2, false);
        crate::cmd::run(&mut scripted, "knob multi1 +2");
        assert_eq!(state(&wheeled), state(&scripted));
        assert_ne!(state(&wheeled).0, untouched.focus, "Multi 1 moved the focus");

        let (mut wheeled, mut scripted, untouched) = (demo_ui(), demo_ui(), demo_ui());
        wheel(&mut wheeled, -3, true);
        crate::cmd::run(&mut scripted, "knob tlevel -15");
        assert_eq!(state(&wheeled), state(&scripted));
        assert_ne!(state(&wheeled).1, state(&untouched).1, "the trigger level moved");
    }
}
