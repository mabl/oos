// SPDX-License-Identifier: GPL-2.0-or-later

//! Leaving a reference, Take over or SIM session gives back the live set-up from before it, whichever way it is left,
//! and holds nothing of it for a later Live.
use super::*;

#[cfg(oos_board = "mho")]
#[test]
fn rejected_coupling_aliases_leave_the_previous_setting_on_every_input() {
    let (mut scpi, mut ui, cv) = testkit::scpi_session();
    for n in 1..=4 {
        for alias in [format!("ch0{n}"), format!("ch+{n}")] {
            let line = format!(":CHAN{n}:COUP AC;:SYST:SET {alias}.coupling=Dc50;:CHAN{n}:COUP?;:SYST:ERR?");
            let reply = String::from_utf8(scpi.exec_line(&mut ui, &cv, &line)).unwrap();
            assert!(reply.starts_with("AC;-224,"), "{reply}");
            assert_eq!(ui.m.ch[n - 1].coupling, Coupling::Ac);
        }
        let line = format!(":SYST:SET ch{n}.coupling=Dc50;:CHAN{n}:COUP?;:SYST:ERR?");
        assert_eq!(scpi.exec_line(&mut ui, &cv, &line), b"DC;0,\"No error\"");
        assert!(testkit::toast_text(&ui).unwrap().contains("50 Ohm"));
    }
}

#[cfg(oos_board = "mho")]
#[test]
fn the_coupling_menu_cycles_both_ways_without_dc50() {
    let mut ui = testkit::demo_ui();
    for c in 0..4 {
        let item = Item::ChCoupling(c);
        for (dir, cycle) in [(-1, ["GND", "AC", "DC"]), (1, ["AC", "GND", "DC"])] {
            for value in cycle {
                ui.adjust(item, dir);
                assert_eq!(ui.value(item), value);
            }
        }
        assert_eq!(ui.options(item), ["DC", "AC", "GND"]);
    }
}

#[cfg(oos_board = "mho")]
#[test]
fn startup_and_slot_recall_discard_dc50_even_before_a_step() {
    use crate::model::Coupling;
    let (mut ui, shared, ..) = super::mho_band_tests::screen(0);
    let dir = std::env::temp_dir().join(format!("oos-mho-coupling-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    ui.files.dir = dir.clone();
    for k in &mut ui.m.ch {
        k.coupling = Coupling::Dc50;
    }
    let legacy = oos_store::setup_text(&ui.m, false, None);
    assert!(!crate::startup_text(&ui).contains("Dc50"));
    ui.activate(Item::StoreSaveSetup);
    assert!(!std::fs::read_to_string(ui.setup_path()).unwrap().contains("Dc50"));
    let (boot, bad) = ui.live_setup(&legacy);
    assert!(bad.is_empty());
    assert!(boot.ch.iter().all(|k| k.coupling == Coupling::Dc));
    std::fs::write(ui.setup_path(), legacy).unwrap();
    ui.recall_setup();
    assert!(ui.m.ch.iter().all(|k| k.coupling == Coupling::Dc));
    for i in 0..4 {
        assert!(!ui.options(Item::ChCoupling(i)).iter().any(|v| v == "DC50"));
        assert_eq!(ui.m.ch[i].coupling, Coupling::Dc);
    }
    ui.step(0.02);
    assert!(shared.lock().unwrap().want.as_ref().unwrap().chans.iter().all(|k| !k.fifty));
    std::fs::remove_dir_all(dir).unwrap();
}

fn square_ref() -> RefWave {
    let v = (0..1000).map(|i| (i % 50) as f32 / 50.0).collect::<Vec<_>>();
    RefWave { input: Default::default(), src: 1, label: "r".into(), ..RefWave::test(v, 1e-9, 0.0) }
}

/// What a session must not take with it: the channels, the time base and the measurements.
fn live_setup(u: &Ui) -> (Vec<bool>, usize, Vec<(Meas, WaveId)>) {
    (u.m.ch.iter().map(|c| c.on).collect(), u.m.tscale, u.m.meas.clone())
}

#[test]
fn reference_session_offsets_answer_immediately_and_leave_live_volts_alone() {
    let (mut scpi, mut u, cv) = testkit::scpi_session();
    scpi.exec_line(&mut u, &cv, ":CHAN1:SCAL 0.05;:CHAN1:OFFS -3");
    u.step(0.05);
    u.refs[0] = Some(square_ref());
    assert!(u.set_trigger_source(WaveId::Ref(0), false));
    u.step(0.05);
    assert!(u.record_mode());
    let limit = if cfg!(oos_board = "dho") { 2. } else { 1. };
    for line in [
        ":CHAN1:SCAL 0.05;:CHAN1:OFFS 5;:CHAN1:OFFS?",
        ":CHAN1:SCAL 1;:CHAN1:OFFS 5;:CHAN1:SCAL 0.05;:CHAN1:OFFS?",
        ":CHAN1:PROB 10;:CHAN1:OFFS 5;:CHAN1:PROB 1;:CHAN1:OFFS?",
    ] {
        let reply = testkit::q(&mut scpi, &mut u, &cv, line);
        assert_eq!(reply.trim().parse::<f32>().unwrap(), limit, "{line}");
        u.step(0.05);
        assert_eq!(testkit::q(&mut scpi, &mut u, &cv, ":CHAN1:OFFS?"), reply);
    }
    assert!(u.set_trigger_source(WaveId::Ch(0), false));
    u.step(0.05);
    assert!(!u.record_mode());
    assert_eq!(u.requested().ch[0].offset, -3.);
    assert_eq!(u.m.ch[0].offset, -limit);
    u.set_vertical_scale(0, 0.1);
    assert_eq!(u.m.ch[0].offset, -3.);
}

#[test]
fn trigger_source_back_on_a_channel_brings_back_the_live_setup() {
    let mut u = crate::ui::testkit::demo_ui();
    for c in 0..3 {
        u.m.ch[c].on = true;
    }
    u.m.tscale = 10;
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(1)), (Meas::Rise, WaveId::Ch(2))];
    u.step(0.05);
    u.refs[0] = Some(square_ref());
    let before = live_setup(&u);
    // Trigger > Source: R1, then CH2
    assert!(u.set_trigger_source(WaveId::Ref(0), false));
    u.step(0.05);
    assert!(u.record_mode());
    assert!(u.set_trigger_source(WaveId::Ch(1), false));
    u.step(0.05);
    assert!(!u.record_mode() && u.workflow_hold.is_none());
    assert_eq!(live_setup(&u), before, "the channels, time base and measurements of before R1");
    assert_eq!(u.m.trigger_wave(), WaveId::Ch(1));
    // settings made since are what the next session gives back, not those of the first
    u.m.tscale = 14;
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(1))];
    let later = live_setup(&u);
    assert!(u.set_trigger_source(WaveId::Ref(0), false));
    u.step(0.05);
    u.return_to_live();
    u.step(0.05);
    assert_eq!(live_setup(&u), later);
}

#[test]
fn a_channel_key_in_sim_brings_back_the_live_setup() {
    let mut u = crate::ui::testkit::demo_ui();
    u.m.ch[0].on = true;
    u.m.ch[1].on = true;
    u.m.tscale = 20;
    u.m.meas = vec![(Meas::Freq, WaveId::Ch(1))];
    u.step(0.05);
    let before = live_setup(&u);
    u.sim_play_set(true).unwrap();
    u.wait_sim_generation();
    u.step(0.05);
    assert!(u.record_mode());
    u.key(key::CH1 + 1);
    u.step(0.05);
    assert!(!u.record_mode() && u.workflow_hold.is_none());
    assert_eq!(live_setup(&u), before, "not SIM's time base and measurements");
    assert_eq!((u.m.trigger_wave(), u.m.run), (WaveId::Ch(1), RunState::Run), "CH2 acquires");
}

#[test]
fn take_over_and_live_bring_back_the_live_setup() {
    // left by the top bar's Live, and by Record = With live in the Reference menu
    for with_live in [false, true] {
        let mut u = crate::ui::testkit::demo_ui();
        u.m.ch[0].on = false;
        u.m.ch[1].on = true;
        u.m.active = 1;
        u.m.meas = vec![(Meas::Freq, WaveId::Ch(1)), (Meas::Rise, WaveId::Ch(1))];
        u.m.view = AView::Spectrum;
        u.m.tscale = 10;
        u.step(0.05);
        u.refs[0] = Some(square_ref());
        let before = (live_setup(&u), u.m.view);
        // Reference menu > Record: Take over
        u.adjust(Item::Offline, 1);
        u.step(0.05);
        assert!(u.record_mode());
        if with_live {
            u.adjust(Item::Offline, -1);
        } else {
            u.return_to_live();
        }
        u.step(0.05);
        assert!(!u.record_mode() && u.workflow_hold.is_none());
        assert_eq!((live_setup(&u), u.m.view), before, "with live: {with_live}");
    }
}

/// A storage directory of this test alone.
fn store(u: &mut Ui, name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oos-session-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    u.files.dir = dir.clone();
    dir
}

#[test]
fn a_setup_recalled_in_sim_is_what_live_keeps() {
    let mut u = crate::ui::testkit::demo_ui();
    let dir = store(&mut u, "recall");
    u.m.tscale = 20;
    u.step(0.05);
    let mut saved = u.m.clone();
    saved.tscale = 25;
    saved.ch[3].on = true;
    saved.meas = vec![(Meas::Rise, WaveId::Ch(3))];
    std::fs::write(u.setup_path(), crate::store::setup_text(&saved)).unwrap();
    u.sim_play_set(true).unwrap();
    u.wait_sim_generation();
    u.step(0.05);
    assert!(u.record_mode());
    u.recall_setup();
    u.step(0.05);
    let recalled = live_setup(&u);
    assert_eq!((recalled.1, recalled.2.clone()), (25, saved.meas.clone()));
    u.return_to_live();
    u.step(0.05);
    assert_eq!(live_setup(&u), recalled, "Live keeps the recalled set-up");
    let _ = std::fs::remove_dir_all(&dir);
}
