// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The menu rows of the settings table (settings.rs): kind, label, value, options and a step, from the row of each
//! item. What a change sets off besides what its row makes start over (`Setting::resets`, `settings_changed_by`) is
//! here, per item.

use super::*;
use crate::settings::Setting;

/// The items the table answers for, by setup key.
const ITEMS: [(Item, &str); 93] = [
    (Item::Persist, "persist"),
    (Item::Intensity, "intensity"),
    (Item::GridStyle, "grid"),
    (Item::GridBright, "grid_bright"),
    (Item::GridFrame, "grid_frame"),
    (Item::ColorGrade, "color_grade"),
    (Item::Dots, "dots"),
    (Item::BottomBar, "bar"),
    (Item::TextSize, "text_size"),
    (Item::Hdmi, "hdmi"),
    (Item::WinLayout, "density"),
    (Item::PaneSel, "pane"),
    (Item::TrigSlope, "slope"),
    (Item::TrigMode, "trig_mode"),
    (Item::TrigHoldoff, "holdoff"),
    (Item::TrigNoise, "trig_nrej"),
    (Item::TrigAutoNoise, "auto_nrej"),
    (Item::TrigCoup, "trig_coup"),
    (Item::TrigSlope2, "trig_slope2"),
    (Item::TrigPol, "trig_pol"),
    (Item::TrigT1, "trig_t1"),
    (Item::TrigT2, "trig_t2"),
    (Item::VidStd, "video_std"),
    (Item::VidSync, "video_sync"),
    (Item::VidLine, "video_line"),
    (Item::WinModeI, "win_mode"),
    (Item::NthIdle, "nth_idle"),
    (Item::NthN, "nth_n"),
    (Item::Setup, "setup"),
    (Item::Hold, "hold"),
    (Item::AcqMode, "acq"),
    (Item::AcqCores, "cores"),
    (Item::AcqAvg, "avg_count"),
    (Item::AcqAvgHw, "avg_hw"),
    (Item::AcqSegHw, "seg_hw"),
    (Item::AcqAutoDepth, "auto_depth"),
    (Item::FftWin, "fft_win"),
    (Item::FftUnit, "fft_unit"),
    (Item::FftCenter, "fft_center"),
    (Item::FftSpan, "fft_span"),
    (Item::MathFc, "math_fc"),
    (Item::MathBw, "math_bw"),
    (Item::DvmOn, "dvm on"),
    (Item::DvmMode, "dvm mode"),
    (Item::CntOn, "counter on"),
    (Item::CntMode, "counter mode"),
    (Item::CntDigits, "counter digits"),
    (Item::ChFine, "fine_v"),
    (Item::ChExpand, "v_expand_gnd"),
    (Item::MaskOn, "mask_on"),
    (Item::MaskAction, "mask_stop"),
    (Item::MaskInvert, "mask_inv"),
    (Item::Histogram, "hist"),
    (Item::BodeMode, "bode_mode"),
    (Item::BodeStart, "bode start"),
    (Item::BodeStop, "bode stop"),
    (Item::BodePoints, "bode points"),
    (Item::BodeAmp, "bode amp"),
    (Item::BodeLink, "bode_link"),
    (Item::BodeSwTime, "bode_sweep time"),
    (Item::BodeSwLog, "bode_sweep log"),
    (Item::BodeUnit, "bode_unit"),
    (Item::BodeAmpUnit, "bode_amp_unit"),
    (Item::BodeSyncEdge, "bode_sweep edge"),
    (Item::BodeSyncLvl, "bode_sweep level"),
    (Item::BodeRef, "bode_sweep ref"),
    (Item::LaOn, "la on"),
    (Item::SpecCenter, "spec center"),
    (Item::SpecWin, "spec win"),
    (Item::SpecTrace, "spec trace"),
    (Item::SpecRef, "spec ref"),
    (Item::SpecWf, "spec wf"),
    (Item::SpecDist, "spec dist"),
    (Item::SpecAcprW, "spec_acpr width"),
    (Item::SpecAcprS, "spec_acpr spacing"),
    (Item::SpecMargin, "spec_margin"),
    (Item::EyePlace, "eye_place"),
    (Item::EyeBer, "eye_more ber"),
    (Item::EyePnLo, "eye_more pn_lo"),
    (Item::EyePnHi, "eye_more pn_hi"),
    (Item::EyeNpj, "eye_more npj"),
    (Item::EyeNotch, "eye_more notch"),
    (Item::EyeHp, "eye_more hp"),
    (Item::PowMode, "power mode"),
    (Item::PowFline, "power_more fline"),
    (Item::PowFsw, "power_more fsw"),
    (Item::HExpandI, "h_expand"),
    (Item::AutoRoll, "auto_roll"),
    (Item::MeasLabels, "meas_labels"),
    (Item::StripDock, "strip_dock"),
    (Item::BusOn, "bus_on"),
    (Item::BusPos, "bus_pos"),
    (Item::BusRw, "bus_rw"),
];

/// The item of instance n of a numbered family.
type Instance = fn(usize) -> Item;

/// The items of a numbered family, by the item of an instance and the row's key.
const NUMBERED: [(Instance, &str); 4] = [
    (Item::ChOn, "ch<n>.on"),
    (Item::ChBw, "ch<n>.bw"),
    (Item::ChInvert, "ch<n>.invert"),
    (Item::ChUnit, "ch<n>.unit"),
];

/// The row of an item and the index of its instance (0 for a row that is not numbered).
fn row(it: Item) -> Option<(&'static Setting, usize)> {
    let numbered = || NUMBERED.iter().find_map(|&(f, key)| (0..NCH).find(|&n| f(n) == it).map(|n| (key, n)));
    let (key, n) = ITEMS.iter().find(|(i, _)| *i == it).map(|&(_, key)| (key, 0)).or_else(numbered)?;
    crate::settings::find(key).map(|s| (s, n))
}

impl Ui {
    pub(super) fn item_field(it: Item) -> Option<super::requests::Field> {
        use super::requests::Field;
        if let Some((s, n)) = row(it) {
            return Field::key(&s.key_at(n));
        }
        Some(match it {
            Item::ChCoupling(c) => Field::Coupling(c),
            Item::ChProbe(c) => Field::Probe(c),
            Item::ChOffset(c) => Field::Offset(c),
            Item::AcqDepth => Field::Depth,
            Item::AcqSeg => Field::Segments,
            Item::TrigType => Field::Trigger,
            Item::TrigWhen => Field::Condition,
            Item::TrigLevel => Field::Level,
            Item::TrigLevel2 => Field::Lower,
            Item::HDelay => Field::Delay,
            Item::ZScale => Field::Zoom,
            Item::ZDelay => Field::ZoomDelay,
            _ => return None,
        })
    }

    pub(super) fn setting_kind(it: Item) -> Option<Kind> {
        row(it).map(|(s, _)| if s.is_number() { Kind::Value } else { Kind::Choice })
    }

    pub(super) fn setting_label(it: Item) -> Option<&'static str> {
        row(it).map(|(s, _)| s.label)
    }

    pub(super) fn setting_value(&self, it: Item) -> Option<String> {
        // the Bode amplitude is kept in Vpp and shown in the unit its menu has (#52)
        if it == Item::BodeAmp && self.m.bode_rms {
            return Some(si_short(self.m.bode_amp / crate::settings::bode::VPP_PER_VRMS, "Vrms"));
        }
        row(it).map(|(s, n)| s.shown(&self.m, n))
    }

    pub(super) fn setting_options(&self, it: Item) -> Option<Vec<String>> {
        #[cfg(oos_board = "mho")]
        if it == Item::AcqAvg && self.src.is_hw() && crate::board::mho::own_seeded() {
            return Some(crate::board::mho::OWN_AVERAGES.into_iter().map(|n| n.to_string()).collect());
        }
        row(it).map(|(s, _)| s.options())
    }

    pub(super) fn setting_adjust(&mut self, it: Item, d: i32) -> bool {
        #[cfg(oos_board = "mho")]
        if it == Item::AcqAvg && self.src.is_hw() && crate::board::mho::own_seeded() {
            let counts = crate::board::mho::OWN_AVERAGES;
            let old = self.requested().avg_count;
            let i = counts.partition_point(|&n| n <= old).saturating_sub(1);
            self.m.avg_count = counts[i.saturating_add_signed(d as isize).min(counts.len() - 1)];
            self.wrote([super::requests::Field::Count]);
            self.settings_changed();
            return true;
        }
        let Some((s, n)) = row(it) else { return false };
        #[cfg(oos_board = "mho")]
        if it == Item::TrigHoldoff && self.own_holdoff_active() {
            if let crate::settings::Ty::Seconds { ladder, .. } = s.ty {
                self.step_own_holdoff(ladder, d);
                return true;
            }
        }
        let before = (s.get)(&self.m, n);
        let bode_mode = self.m.bode_mode;
        if let Some(field) = Self::item_field(it).filter(|_| !self.record_mode()) {
            // Keep the row's other effects (for example a sweep change) on the live session.
            self.requests.apply(field, &mut self.m);
            s.step(&mut self.m, n, d);
            self.wrote([field]);
        } else {
            s.step(&mut self.m, n, d);
        }
        match it {
            // the statistics card follows the dock the strip uses
            Item::StripDock => {
                self.workspace.measure_docked = true;
                self.workspace.measure_float = None;
                self.relayout();
            }
            // a new density sets the windows, the lower pane and the panel bars up
            Item::WinLayout => {
                self.full.asked = false;
                self.apply_density();
            }
            // Split takes the new pane as the one it keeps, with two stacked traces for none
            Item::PaneSel => {
                if self.m.density == Density::Split {
                    self.m.split_pane = self.m.pane;
                    let prev = self.m.win_layout;
                    self.m.win_layout = if self.m.pane == 0 { WinLayout::Rows } else { WinLayout::One };
                    if self.m.win_layout != prev && self.m.win_layout != WinLayout::One {
                        self.spread_wins();
                        if self.m.zoom {
                            self.toast("Windows show while zoom is off");
                        }
                    }
                } else if self.m.pane != 0 && self.pane_h() == 0 {
                    self.toast("No room for a second pane here: fewer LA lanes or the scope view");
                }
            }
            // the Layout costs the panel frames; a new mode sets the other picture up after the settings changed
            Item::Hdmi => {
                if self.m.hdmi == HdmiMode::Layout {
                    self.toast("HDMI Layout: a second picture each monitor frame, the panel may get fewer frames");
                }
                self.settings_changed_by(s.resets);
                self.sync_full();
                return true;
            }
            // only the inputs the model has switch on
            Item::ChOn(c) => {
                self.m.ch[c].on &= c < n_ch();
                if self.m.ch[c].on && self.m.run == RunState::Run {
                    self.m.floor_live_tdiv();
                }
                self.select_a_channel_that_is_on(c);
            }
            // only a model with the LA port switches it on
            Item::LaOn => self.m.la.on &= crate::ui::la::available(),
            // only a board that offers the counter switches it on
            Item::CntOn => {
                self.m.cnt_on &= crate::board::board().counter();
                #[cfg(oos_board = "mho")]
                if !self.m.cnt_on && self.src.mho_own() {
                    self.src.hw_counter(None);
                }
            }
            // the persistence map of the old time does not hold for the new one
            Item::Persist => self.ph.clear(),
            Item::Dots | Item::BottomBar => self.dirty_map = true,
            // a switched-on test without a mask builds one from the source
            Item::MaskOn if self.m.mask_on && self.mask_sw.mask.is_none() => self.create_mask(),
            Item::MaskInvert => self.build_mask(),
            // the menu's Single also starts the acquisition
            Item::TrigMode if self.m.trig_mode == TrigMode::Single => {
                self.m.run = RunState::Run;
                self.scpi_arm_operation();
                self.settings_changed_after_single();
                return true;
            }
            Item::AcqAvgHw if self.m.avg_hw && !board().avg_hw(&self.m) => {
                self.toast("HW average needs a count of 2..1024 and ordinary records: software average")
            }
            // the points of the last sweep are of the other mode, as with `:BODE:MODE`
            Item::BodeMode => self.bode_mode_changed_from(bode_mode),
            // an analyser page starts its averaging again
            Item::SpecCenter
            | Item::SpecWin
            | Item::SpecTrace
            | Item::SpecRef
            | Item::SpecWf
            | Item::SpecDist
            | Item::SpecAcprW
            | Item::SpecAcprS
            | Item::SpecMargin
            | Item::EyeBer
            | Item::EyePnLo
            | Item::EyePnHi
            | Item::EyeNpj
            | Item::EyeNotch
            | Item::EyeHp
            | Item::PowMode
            | Item::PowFline
            | Item::PowFsw => self.ana_restart(it),
            // a new place moves the eye: `eye_set_place` compares it with the old one, and keeps the eye beside the
            // trace when there is no room under it; Full, Side and Under also bring a floated eye back into its place
            Item::EyePlace => {
                let place = self.m.eye_place;
                (s.put)(&mut self.m, n, before);
                self.workspace.eye_float = None;
                self.eye_set_place(place);
            }
            // the other limit applies from now on
            Item::AcqSegHw => self.m.segments = self.seg_count(),
            _ => {}
        }
        // what the row's change makes start over (settings.rs, `Setting::resets`), as its SCPI command does
        self.settings_changed_by(s.resets);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_grid_choice_keeps_measurement_statistics_with_single_armed() {
        let mut ui = crate::ui::testkit::demo_ui();
        let source = WaveId::Ch(0);
        let kinds = [Meas::Vpp, Meas::Vrms];
        ui.m.meas = kinds.map(|kind| (kind, source)).to_vec();
        ui.set_stats_shown(true);
        for _ in 0..4 {
            ui.step(0.05);
        }
        let stats = |ui: &Ui| kinds.map(|kind| ui.meas_remote_stat(kind, source));
        let before = stats(&ui);
        for (count, current, min, max, mean, dev) in before {
            assert!(count >= 2 && [current, min, max, mean, dev].into_iter().all(f64::is_finite), "{before:?}");
        }
        ui.m.trig_mode = TrigMode::Single;
        ui.single_armed = true;
        let capture = board().want(&ui.m);
        let mut cv = Canvas::new(W, H);
        ui.m.grid = Grid::Full;
        ui.render(&mut cv);
        let dot = mix(BG, GRID_DOT, ui.m.grid_bright * 255 / 100);
        assert!(cv.px.contains(&dot), "Full shows dotted division lines");

        ui.select_option(Item::GridStyle, "Light");
        assert_eq!(ui.value(Item::GridStyle), "Light");
        assert_eq!(ui.m.grid, Grid::Light);
        assert_eq!(stats(&ui), before);
        assert!(ui.single_armed);
        assert_eq!(ui.m.run, RunState::Run);
        assert_eq!(board().want(&ui.m), capture);
        ui.render(&mut cv);
        assert!(!cv.px.contains(&dot), "Light removes dotted division lines");

        let noise_reject = ui.m.trig_nrej;
        assert!(ui.setting_adjust(Item::TrigNoise, 1));
        assert_ne!(ui.m.trig_nrej, noise_reject);
        assert!(stats(&ui).iter().all(|row| row.0 == 0));
    }

    /// The item is in the Display menu, in its Windows page (with the Split density, so the lower pane shows), in the
    /// Horizontal menu, in the Measure settings, in the DVM menu, in the Mask menu, in the LA menu, in the Bus menu, in
    /// a menu of an analyser page, in the Acquire menu (in Average mode with segments, so their rows show; HW average
    /// and Auto memory show only with a hardware source, which the demo is not), in a Channel menu or its More page, in the Bode menu
    /// of a generator, in the Math menu of an operator, or in the Trigger menu of a trigger type (with a time range, so
    /// both limits show, and the video trigger on line n, so its line shows).
    fn in_a_menu(it: Item) -> bool {
        let mut u = crate::ui::testkit::demo_ui();
        (u.m.acq, u.m.segments, u.m.density) = (AcqMode::Average, 10, Density::Split);
        let channels = (0..NCH).flat_map(|c| [MenuId::Channel(c), MenuId::ChMore(c)]);
        if it == Item::AcqAvgHw
            || it == Item::AcqAutoDepth
            || [
                MenuId::Display,
                MenuId::Windows,
                MenuId::Horizontal,
                MenuId::Measure,
                MenuId::Dvm,
                MenuId::Acquire,
                MenuId::Mask,
                MenuId::La,
                MenuId::Bus,
                MenuId::Spectrum,
                MenuId::Eye,
            ]
            .into_iter()
            .chain(channels)
            .any(|m| u.items(m).contains(&it))
        {
            return true;
        }
        // the rows of each page of the power analysis
        if crate::settings::power::MODES.iter().any(|&p| {
            u.m.pw_mode = p;
            u.items(MenuId::Power).contains(&it)
        }) {
            return true;
        }
        // the free sweep's rows (with no input channel, so the reference level shows), the connection of an external
        // generator
        u.m.bode_sw_in = 0;
        if (0..crate::model::bode::GENERATORS.len()).any(|g| {
            u.m.bode_gen = g;
            u.items(MenuId::Bode).contains(&it)
        }) {
            return true;
        }
        // the FFT's centre with a span set
        u.m.fft_span = 1e3;
        if crate::math::MATH_OPS.iter().any(|&op| {
            u.m.math = op;
            u.items(MenuId::Math).contains(&it)
        }) {
            return true;
        }
        (u.m.trig_when, u.m.video_sync) = (WhenKind::In, crate::model::VSync::Line);
        TRIG_TYPES.iter().any(|&t| {
            u.m.trig_type = t;
            u.items(MenuId::Trigger).contains(&it)
        })
    }

    /// The menu item of a row; a numbered row by the item of its first instance.
    fn item_of(s: &Setting) -> Item {
        let it = ITEMS.iter().find(|(_, k)| *k == s.key).map(|(i, _)| *i);
        let it = it.or_else(|| NUMBERED.iter().find(|(_, k)| *k == s.key).map(|(f, _)| f(0)));
        it.unwrap_or_else(|| panic!("{}: no menu item in ITEMS or NUMBERED", s.key))
    }

    #[test]
    fn every_row_has_its_item_and_a_step_changes_it() {
        for s in crate::settings::all() {
            // the counter's rows on a board that does not offer it (`Board::counter`): no menu has them
            if crate::settings::meters::COUNTER_SLICES.iter().flat_map(|g| g.iter()).any(|r| r.key == s.key)
                && !crate::board::Board::counter(crate::board::board())
            {
                continue;
            }
            let it = item_of(s);
            assert!(in_a_menu(it), "{:?} is in no menu", it);
            let mut u = crate::ui::testkit::demo_ui();
            assert_eq!(u.item_label(it), s.label);
            let before = u.value(it);
            u.adjust(it, 1);
            if u.value(it) == before {
                u.adjust(it, -1);
            }
            assert_ne!(u.value(it), before, "{:?}", it);
            assert_eq!(u.value(it), s.shown(&u.m, 0), "{:?}", it);
            if !s.is_number() {
                assert!(u.options(it).contains(&u.value(it)), "{:?}", it);
            }
        }
    }

    /// A running Single that has seen its trigger, a drawn picture and counted statistics.
    fn armed(ui: &mut Ui) {
        (ui.m.trig_mode, ui.m.run) = (TrigMode::Single, RunState::Run);
        ui.single_armed = true;
        ui.dirty_map = false;
        ui.results.rows = vec![MStat { n: 7, ..MStat::default() }];
    }

    /// What started over since `armed`: the picture, the Single (while it is still a running Single), the statistics.
    fn started_over(ui: &Ui) -> (bool, Option<bool>, bool) {
        let single = ui.m.trig_mode == TrigMode::Single && ui.m.run == RunState::Run;
        (ui.dirty_map, single.then_some(!ui.single_armed), ui.results.rows.is_empty())
    }

    /// A change of a row starts over what the row says (`Setting::resets`), in the menu as over SCPI: `Statistics`
    /// the picture, an armed Single and the statistics of the measurements, `Picture` the first two, `Nothing` none
    /// of them.
    #[test]
    fn a_row_resets_alike_in_the_menu_and_over_scpi() {
        use crate::settings::testkit::{changed, GROUPS};
        use crate::settings::Resets;
        use crate::ui::testkit::{q, scpi_session};
        // a row whose menu action draws the plot anew by itself: the dock of the strip resizes the plot, and
        // `relayout` makes new phosphor maps for the new size (the Single and the statistics stay)
        const REDRAWS_ITSELF: [&str; 1] = ["strip_dock"];
        let expected = |s: &Setting, ui: &Ui, menu: bool| {
            let single = ui.m.trig_mode == TrigMode::Single && ui.m.run == RunState::Run;
            match s.resets {
                Resets::Statistics => (true, single.then_some(true), true),
                Resets::Picture { .. } => (true, single.then_some(true), false),
                Resets::Nothing { .. } => (menu && REDRAWS_ITSELF.contains(&s.key), single.then_some(false), false),
            }
        };
        for (slices, root, _, _) in GROUPS {
            for s in slices.iter().flat_map(|g| g.iter()) {
                // the counter's rows on a board that does not offer it: refused (`Board::counter`)
                if root == ":COUNter" && !crate::board::Board::counter(crate::board::board()) {
                    continue;
                }
                let mut ui = crate::ui::testkit::demo_ui();
                armed(&mut ui);
                assert!(ui.setting_adjust(item_of(s), 1), "{}", s.key);
                assert_eq!(started_over(&ui), expected(s, &ui, true), "{}: the menu row", s.key);
                let crate::settings::Scpi::Cmd(c) = s.scpi else { continue };
                let (mut sc, mut ui, cv) = scpi_session();
                armed(&mut ui);
                let cmd = format!("{}:{} {}", root.replace("<n>", "1"), c, s.query(&changed(s, 0), 0));
                assert_eq!(q(&mut sc, &mut ui, &cv, &cmd), "", "{}", cmd);
                assert_eq!(started_over(&ui), expected(s, &ui, false), "{}: {}", s.key, cmd);
            }
        }
    }

    /// A row whose value a measurement reads (the settings key of its module, `MeasModule::settings` in measures/,
    /// which the catalog keeps its results by) changes what is measured: its change starts the statistics over. The
    /// rows are found from the readers, each instance changed by a step of its menu.
    #[test]
    fn a_row_a_measurement_reads_starts_the_statistics_over() {
        use crate::settings::testkit::{changed, instances};
        use crate::settings::Resets;
        let read = |m: &Model| {
            let key = |module: &&dyn crate::measures::MeasModule| {
                let mut v = vec![];
                module.settings(m, &mut v);
                v
            };
            crate::measures::MODULES.iter().map(key).collect::<Vec<_>>()
        };
        let default = read(&Model::default());
        let mut found = vec![];
        for s in crate::settings::all() {
            if instances(s).any(|n| read(&changed(s, n)) != default) {
                assert_eq!(
                    s.resets,
                    Resets::Statistics,
                    "{}: a measurement reads it, its change keeps the statistics",
                    s.key
                );
                found.push(s.key);
            }
        }
        // the inputs of the jitter and the power measurements of the catalog; the list only shows that the readers
        // were found, the rule above holds for any row
        let expected = [
            "eye_more ber",
            "eye_more pn_lo",
            "eye_more pn_hi",
            "eye_more npj",
            "eye_more notch",
            "eye_more hp",
            "power_more fline",
            "power_more fsw",
        ];
        assert_eq!(found, expected);
    }

    /// `:HISTogram:ENABle` is a switch on the row of `:HISTogram:TYPE`: on and off start over what the menu's
    /// Histogram does (the picture and a Single, not the statistics). `:HISTogram:SOURce` sets the measurement source
    /// and starts them over.
    #[test]
    fn the_histogram_switch_resets_as_its_menu_row() {
        use crate::ui::testkit::{q, scpi_session};
        let picture = (true, Some(true), false);
        for (from, d, to) in [(Hist::Off, 1, Hist::Vertical), (Hist::Vertical, -1, Hist::Off)] {
            let mut ui = crate::ui::testkit::demo_ui();
            ui.m.hist = from;
            armed(&mut ui);
            assert!(ui.setting_adjust(Item::Histogram, d));
            assert_eq!(ui.m.hist, to);
            assert_eq!(started_over(&ui), picture, "the menu from {:?}", from);
        }
        let commands = [
            (Hist::Off, ":HIST:ENAB ON", Hist::Vertical, picture),
            (Hist::Horizontal, ":HIST:ENAB OFF", Hist::Off, picture),
            (Hist::Vertical, ":HIST:SOUR CHAN2", Hist::Vertical, (true, Some(true), true)),
        ];
        for (from, cmd, to, expected) in commands {
            let (mut sc, mut ui, cv) = scpi_session();
            ui.m.hist = from;
            armed(&mut ui);
            assert_eq!(q(&mut sc, &mut ui, &cv, cmd), "", "{}", cmd);
            assert_eq!(ui.m.hist, to, "{}", cmd);
            assert_eq!(started_over(&ui), expected, "{}", cmd);
        }
    }

    /// A new Bode mode clears the points of the last sweep, which are of the mode before, in the menu as with
    /// `:BODE:MODE`; the same mode set again keeps them.
    #[test]
    fn a_new_bode_mode_clears_the_last_sweep_in_the_menu_and_over_scpi() {
        use crate::ui::testkit::{q, scpi_session};
        let swept = |ui: &mut Ui| {
            ui.bode.points = vec![(1e3, -3.0, 45.0), (1e4, -20.0, 90.0)];
            ui.bode.cursor = 1;
        };
        let mut ui = crate::ui::testkit::demo_ui();
        swept(&mut ui);
        assert!(ui.setting_adjust(Item::BodeMode, 1));
        assert!(ui.bode.points.is_empty() && ui.bode.cursor == 0, "the menu kept the points");
        for (cmd, cleared) in [(":BODE:MODE LOOP", false), (":BODE:MODE PSRR", true)] {
            let (mut sc, mut ui, cv) = scpi_session();
            swept(&mut ui);
            assert_eq!(q(&mut sc, &mut ui, &cv, cmd), "", "{}", cmd);
            assert_eq!((ui.bode.points.is_empty(), ui.bode.cursor == 0), (cleared, cleared), "{}", cmd);
        }
    }

    /// The pane, the grid, the layout of the windows, the dock of the strip and the bus keep the statistics; what is
    /// measured starts them over: a channel's scale and offset, the time base and its delay, the trigger level (not
    /// rows of the settings table) and the acquisition mode.
    #[test]
    fn a_change_of_the_screen_keeps_the_statistics_a_new_scale_clears_them() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.m.meas = vec![(Meas::Vpp, WaveId::Ch(0))];
        let count = |ui: &mut Ui| {
            for _ in 0..4 {
                ui.step(0.05);
            }
            ui.results.rows.first().map_or(0, |r| r.n)
        };
        for it in [Item::PaneSel, Item::GridStyle, Item::GridBright, Item::WinLayout, Item::StripDock, Item::BusOn] {
            let n = ui.results.rows.first().map_or(0, |r| r.n);
            let more = count(&mut ui);
            assert!(more > n, "{:?}: no new results", it);
            assert!(ui.setting_adjust(it, 1));
            assert_eq!(ui.results.rows.first().map_or(0, |r| r.n), more, "{:?} cleared the statistics", it);
        }
        for it in [Item::ChScale(0), Item::ChOffset(0), Item::HScale, Item::HDelay, Item::TrigLevel, Item::AcqMode] {
            assert!(count(&mut ui) >= 2);
            ui.adjust(it, 1);
            assert!(ui.results.rows.iter().all(|r| r.n == 0), "{:?} kept the statistics", it);
        }
    }
}
