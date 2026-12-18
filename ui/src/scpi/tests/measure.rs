// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of `:MEASure`, `:CURSor` and the eye page's figures (scpi/measure.rs, scpi/cursor.rs, scpi/analysis.rs). A
//! test of a new command of these goes here; its query also goes into ui/tests/scpi.txt, its line into docs/scpi.md
//! (AGENTS.md).

use super::*;

#[test]
fn selected_catalog_rows_are_exported_and_setup_clear_accepts_an_empty_catalog() {
    let (mut s, mut ui, cv) = session();
    for amplitude in [2.0, 0.5] {
        let mut csv = String::from("Time (s),Volts\n");
        for i in 0..1000 {
            csv.push_str(&format!(
                "{:.12e},{}\n",
                i as f64 * 1e-6,
                amplitude * (i as f64 * std::f64::consts::TAU / 20.0).sin()
            ));
        }
        ui.load_waveform_auto(csv.as_bytes(), "power.csv").unwrap();
    }
    ui.set_offline(true);
    ui.m.meas_full_record = true;
    ui.m.meas.clear();
    ui.m.meas2.clear();
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:SET cat = 90:R1:R2:3:4;:SYST:ERR?"), "0,\"No error\"");
    let end = std::time::Instant::now() + Duration::from_secs(10);
    let answer = loop {
        let answer = line(&mut s, &mut ui, &cv, ":MEAS:STRIP?");
        let value = answer.rsplit(',').next().unwrap().parse::<f64>().unwrap();
        if value.abs() < 1e30 {
            assert!((value - 0.5).abs() < 0.01, "{answer}");
            break answer;
        }
        assert!(std::time::Instant::now() < end, "{answer}");
        ui.step(0.0);
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(answer.starts_with("CAT90,R1,R2,CHAN3,CHAN4,"), "{answer}");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:READOUT?"), answer);
    assert_eq!(captures(&ui), 0.0, "SCPI row exports are not acquisitions");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:SET cat = ;:SYST:ERR?"), "0,\"No error\"");
    assert!(ui.m.cat.is_empty());
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:STRIP?"), "");
}

#[test]
fn strip_and_readout_export_the_configured_row_levels_and_physical_time() {
    let (mut s, mut ui, cv) = session();
    let mut csv = String::from("Time (s),Volts\n");
    for i in 0..800 {
        let k = i % 400;
        let v = match k {
            0..=99 => -0.5,
            100..=199 => -0.5 + (k - 100) as f64 / 99.0,
            200..=299 => 0.5,
            _ => 0.5 - (k - 300) as f64 / 99.0,
        };
        csv.push_str(&format!("{:.12e},{v}\n", 0.001 + i as f64 * 1e-9));
    }
    ui.load_waveform_bytes(csv.as_bytes(), "row-levels.csv").unwrap();
    ui.m.run = RunState::Stop;
    ui.m.meas_full_record = true;
    let id = WaveId::Ref(0);
    ui.m.meas = vec![(Meas::Rise, id), (Meas::TVmax, id)];
    ui.m.meas2.clear();
    ui.set_meas_refs(0, 0.2, 0.8);
    ui.set_meas_refs(1, 0.2, 0.8);
    let shared = ui.meas_at(id, Meas::Rise);
    let own = ui.fact_meas(Meas::Rise, id);
    assert!(own < shared * 0.85, "row {own}, shared {shared}");
    let time = ui.fact_meas(Meas::TVmax, id);
    assert!((time - (0.001 + 199e-9)).abs() < 1e-13, "{time}");
    let expected = format!("{},R1,{};{},R1,{}", meas_token(Meas::Rise), e(own), meas_token(Meas::TVmax), e(time));
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:STRIP?"), expected);
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:READOUT?"), expected);
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
    assert_eq!(captures(&ui), 0.0);
}

#[test]
fn measurement_gating_screen_tracks_pan_while_none_measures_the_full_record() {
    let (mut s, mut ui, cv) = session();
    ui.set_offline(true);
    let mut csv = String::from("Time (s),Volts\n");
    for index in 0..4000 {
        let amplitude = if index < 2000 { 0.25 } else { 0.75 };
        let value = if index % 40 < 20 { -amplitude } else { amplitude };
        csv.push_str(&format!("{},{}\n", index as f64 * 1e-9, value));
    }
    ui.load_waveform_bytes(csv.as_bytes(), "gate-regions.csv").unwrap();
    line(&mut s, &mut ui, &cv, ":TIM:SCAL 1e-8;:TIM:OFFS 1e-6;:MEAS:GAT SCREEN");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:GATING?"), "SCREEN");
    let vpp = |s: &mut Scpi, ui: &mut Ui| line(s, ui, &cv, ":MEAS:ITEM? VPP,R1").parse::<f64>().unwrap();
    let first = vpp(&mut s, &mut ui);
    assert!(
        (first - 0.5).abs() < 1e-6,
        "first screen Vpp {first}, timebase {:?}, delay {}, zoom {}, state {}",
        ui.m.time_per_div(),
        ui.m.delay,
        ui.m.zoom,
        ui.workflow_state()
    );
    line(&mut s, &mut ui, &cv, ":TIM:OFFS 3e-6");
    assert!((vpp(&mut s, &mut ui) - 1.5).abs() < 1e-6, "SCREEN follows the stopped viewport");

    line(&mut s, &mut ui, &cv, ":MEAS:GATING NONE");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:GAT?"), "NONE");
    assert!((vpp(&mut s, &mut ui) - 1.5).abs() < 1e-6);
    line(&mut s, &mut ui, &cv, ":TIM:OFFS 1e-6");
    assert!((vpp(&mut s, &mut ui) - 1.5).abs() < 1e-6, "NONE keeps the full record while panning");

    line(&mut s, &mut ui, &cv, ":MEAS:GAT SCREEN");
    assert!((vpp(&mut s, &mut ui) - 0.5).abs() < 1e-6, "restoring SCREEN recomputes the stopped gate");
    assert_eq!((ui.m.run, captures(&ui)), (RunState::Stop, 0.0), "gate changes and pan must not acquire");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");

    line(&mut s, &mut ui, &cv, ":MEAS:GAT unsupported");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:GAT?"), "SCREEN");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"));
}

#[test]
fn a_remote_eye_view_analyzes_a_stopped_reference_without_another_capture() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, ":SIM:PRES \"USB 2.0 HS\";:SIM:PLAY ON;:STOP");
    let acquired = captures(&ui);
    line(&mut s, &mut ui, &cv, ":VIEW EYE");
    let unit_interval: f64 = line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI").parse().unwrap();
    assert!((unit_interval * 480e6 - 1.0).abs() < 0.02, "UI {unit_interval}");
    let edges: f64 = line(&mut s, &mut ui, &cv, ":EYE:ITEM? EDGES").parse().unwrap();
    assert!(edges > 1000.0, "Eye needs the full reference, got {edges} edges");
    assert_eq!(captures(&ui), acquired, "opening Eye must not acquire another window");
    assert_eq!(ui.m.run, RunState::Stop);

    let source = ui.m.eye_src;
    let before = line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI");
    for (src, clock) in [(WaveId::Ref(3), None), (source, Some(WaveId::Ref(3)))] {
        ui.m.eye_src = src;
        ui.m.eye_b = clock;
        line(&mut s, &mut ui, &cv, ":VIEW EYE");
        assert_eq!(line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI"), "9.9E37");
        let readout = line(&mut s, &mut ui, &cv, ":MEAS:READOUT?");
        for name in crate::ui::EYE_ITEMS {
            assert!(readout.split(';').any(|part| part == format!("{},9.9E37", name.to_ascii_uppercase())));
        }
        ui.m.eye_src = source;
        ui.m.eye_b = None;
        line(&mut s, &mut ui, &cv, ":VIEW EYE");
        assert_eq!(line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI"), before);
        let readout = line(&mut s, &mut ui, &cv, ":MEAS:READOUT?");
        assert!(readout.split(';').any(|part| part == format!("UI,{before}")));
    }
}

#[test]
fn stopped_eye_readings_follow_channel_display_without_reopening_eye() {
    for (channel, clock) in [(1, None), (2, Some(WaveId::Ch(1)))] {
        let (mut s, mut ui, cv) = session();
        line(&mut s, &mut ui, &cv, ":CHAN2:DISP ON");
        for _ in 0..20 {
            ui.step(0.02);
        }
        ui.m.eye_src = WaveId::Ch(0);
        ui.m.eye_b = clock;
        line(&mut s, &mut ui, &cv, ":VIEW EYE;:STOP");
        for _ in 0..20 {
            ui.step(0.02);
        }
        let before = line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI");
        assert_ne!(before, "9.9E37");
        let acquired = captures(&ui);
        line(&mut s, &mut ui, &cv, &format!(":CHAN{channel}:DISP OFF"));
        assert_eq!(line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI"), "9.9E37");
        ui.step(0.02);
        let readout = line(&mut s, &mut ui, &cv, ":MEAS:READOUT?");
        for name in crate::ui::EYE_ITEMS {
            assert!(readout.split(';').any(|part| part == format!("{},9.9E37", name.to_ascii_uppercase())));
        }
        line(&mut s, &mut ui, &cv, &format!(":CHAN{channel}:DISP ON"));
        assert_eq!(line(&mut s, &mut ui, &cv, ":EYE:ITEM? UI"), before);
        ui.step(0.02);
        let readout = line(&mut s, &mut ui, &cv, ":MEAS:READOUT?");
        assert!(readout.split(';').any(|part| part == format!("UI,{before}")));
        assert_eq!(captures(&ui), acquired);
    }
}

#[test]
fn cursors_and_a_readout_round_trip() {
    let (mut s, mut ui, cv) = reference_session();
    line(&mut s, &mut ui, &cv, ":TIM:MAIN:SCAL 1e-6;:TIM:MAIN:OFFS 0;:REF:VSC 1,1;:REF:VOFF 1,0");
    line(
        &mut s,
        &mut ui,
        &cv,
        ":CURS:MODE MAN;:CURS:MAN:TYPE TIME;:CURS:MAN:SOUR R1;:CURS:MAN:CAX 0;:CURS:MAN:CBX 1e-6",
    );
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MODE?;:CURS:MAN:TYPE?;:CURS:MAN:SOUR?"), "MAN;TIME;R1");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MAN:CAX?"), "0.000000E+00");
    let dx: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:XDEL?").parse().unwrap();
    let inv: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:IXD?").parse().unwrap();
    assert!((dx - 1e-6).abs() < 1e-9, "{dx}");
    assert!((inv - 1e6).abs() < 1.0, "{inv}");

    line(&mut s, &mut ui, &cv, ":CURS:MAN:TYPE AMPL;:CURS:MAN:CAY 0.5;:CURS:MAN:CBY -0.5");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MODE?;:CURS:MAN:TYPE?"), "MAN;AMPL");
    let ay: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:AYV?").parse().unwrap();
    let dy: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:YDEL?").parse().unwrap();
    assert!((ay - 0.5).abs() < 1e-4, "{ay}");
    assert!((dy + 1.0).abs() < 1e-3, "{dy}");

    line(&mut s, &mut ui, &cv, ":CURS:MODE XY;:CURS:XY:AX 1e-6;:CURS:XY:AY 0.25");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MODE?"), "XY");
    let ax: f64 = line(&mut s, &mut ui, &cv, ":CURS:XY:AX?").parse().unwrap();
    let y: f64 = line(&mut s, &mut ui, &cv, ":CURS:XY:AY?").parse().unwrap();
    assert!((ax - 1e-6).abs() < 1e-9 && (y - 0.25).abs() < 1e-4, "{ax} {y}");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MODE OFF;:CURS:MAN:XDEL?"), "9.9E37");

    line(&mut s, &mut ui, &cv, ":MEAS:CLE;:MEAS:SOUR R1;:MEAS:ITEM VPP;:MEAS:ITEM RRDELAY,CHAN1,CHAN2");
    let strip = line(&mut s, &mut ui, &cv, ":MEAS:STR?");
    assert!(strip.contains("VPP,R1,"), "{strip}");
    assert!(strip.contains("RRDELAY,CHAN1,CHAN2,"), "{strip}");
    let vpp: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? VPP").parse().unwrap();
    assert!((vpp - 1.0).abs() < 1e-3, "the saved square is 1 Vpp, got {vpp}");
    line(&mut s, &mut ui, &cv, ":MEAS:CLE");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:STR?"), "");

    line(&mut s, &mut ui, &cv, ":DVM:ENAB ON;:DVM:SOUR CHAN2;:DVM:MODE ACRMS");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DVM:ENAB?;:DVM:SOUR?;:DVM:MODE?"), "1;CHAN2;ACRMS");
    // the counter where the board offers it (`Board::counter`; refused on the MHO900)
    if crate::board::Board::counter(crate::board::board()) {
        line(&mut s, &mut ui, &cv, ":COUN:ENAB ON;:COUN:MODE PER;:COUN:NDIG 6");
        assert_eq!(line(&mut s, &mut ui, &cv, ":COUN:ENAB?;:COUN:MODE?;:COUN:NDIG?"), "1;PER;6");
    }
    assert!(!line(&mut s, &mut ui, &cv, ":DVM:CURR?;:COUN:CURR?").is_empty());
    line(&mut s, &mut ui, &cv, ":COUN:TOT:CLE");
}

#[test]
fn cursor_setters_preserve_genuine_statistics_and_pending_single() {
    let (mut scpi, mut ui, canvas) = session();
    for _ in 0..4 {
        ui.step(0.05);
    }
    let statistics = ui.measurement_statistics_snapshot_for_test();
    assert!(statistics.iter().any(|&(count, _)| count >= 3));
    let record = ui.record_volts(0).to_vec();
    ui.m.trig_level = 100.0;
    ui.key(crate::ui::key::SINGLE);
    let stamp = ui.m.hw_stamp;
    let source = ui.m.trigger_wave();
    let mut waiting = Program::new("*OPC?;:RUN");
    assert!(scpi.poll_program(&mut ui, &canvas, &mut waiting).is_none());
    for command in [
        ":CURS:MODE MAN",
        ":CURS:MAN:TYPE TIME",
        ":CURS:MAN:SOUR CHAN1",
        ":CURS:MAN:CAX 0",
        ":CURS:MAN:CBX 1e-8",
        ":CURS:MAN:TYPE AMPL",
        ":CURS:MAN:CAY 0.2",
        ":CURS:MAN:CBY -0.2",
        ":CURS:MODE XY",
        ":CURS:XY:AX 0",
        ":CURS:XY:AY 0.1",
        ":CURS:XY:BX 1e-8",
        ":CURS:XY:BY -0.1",
        ":CURS:MODE TRAC",
        ":CURS:TRAC:SOUR2 CHAN1",
        ":CURS:MODE OFF",
    ] {
        line(&mut scpi, &mut ui, &canvas, command);
        assert_eq!(ui.measurement_statistics_snapshot_for_test(), statistics, "{command}");
        assert_eq!(ui.record_volts(0), record, "{command}");
        assert_eq!(ui.m.hw_stamp, stamp, "{command}");
        assert_eq!(ui.m.trigger_wave(), source);
        assert_eq!(ui.m.trig_mode, TrigMode::Single);
        assert!(scpi.poll_program(&mut ui, &canvas, &mut waiting).is_none(), "{command}");
    }
    assert_eq!(line(&mut scpi, &mut ui, &canvas, ":SYST:ERR?"), "0,\"No error\"");
}

#[test]
fn manual_cursors_keep_time_and_voltage_together() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, ":TIM:MAIN:SCAL 1e-6;:TIM:MAIN:OFFS 0;:CHAN1:SCAL 1;:CHAN1:OFFS 0");
    line(
        &mut s,
        &mut ui,
        &cv,
        ":CURS:MODE MAN;:CURS:MAN:CAX 0;:CURS:MAN:CBX 1e-6;:CURS:MAN:CAY 0.5;:CURS:MAN:CBY -0.5",
    );
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MODE?"), "XY", "both axes are the screen's XY cursors");
    let ax: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:CAX?").parse().unwrap();
    let bx: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:CBX?").parse().unwrap();
    let ay: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:CAY?").parse().unwrap();
    let by: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:CBY?").parse().unwrap();
    assert!((ax).abs() < 1e-9 && (bx - 1e-6).abs() < 1e-9, "times {ax} {bx}");
    assert!((ay - 0.5).abs() < 1e-4 && (by + 0.5).abs() < 1e-4, "volts {ay} {by}");
    line(&mut s, &mut ui, &cv, ":CURS:MODE OFF;:CURS:MAN:TYPE AMPL;:CURS:MAN:CAY 0.25;:CURS:MAN:CAX 0");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MODE?"), "XY");
    let kept: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:CAY?").parse().unwrap();
    let moved: f64 = line(&mut s, &mut ui, &cv, ":CURS:MAN:CAX?").parse().unwrap();
    assert!((kept - 0.25).abs() < 1e-4 && moved.abs() < 1e-9, "voltage survived the time cursor: {kept} {moved}");
}

#[test]
fn track_cursor_b_follows_its_own_channel() {
    let (mut s, mut ui, cv) = session();
    line(
        &mut s,
        &mut ui,
        &cv,
        "*CLS;:CURS:MODE TRAC;:CURS:TRAC:SOUR1 CHAN1;:CURS:TRAC:SOUR2 CHAN2;:CURS:TRAC:CAX 0;:CURS:TRAC:CBX 1e-6",
    );
    for _ in 0..4 {
        ui.step(0.05);
    }
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:TRAC:SOUR1?;:CURS:TRAC:SOUR2?"), "CHAN1;CHAN2");
    let ay = line(&mut s, &mut ui, &cv, ":CURS:TRAC:AYV?");
    let by = line(&mut s, &mut ui, &cv, ":CURS:TRAC:BYV?");
    assert!(ay.parse::<f64>().unwrap().is_finite() && by.parse::<f64>().unwrap().is_finite(), "{ay} {by}");
    line(&mut s, &mut ui, &cv, "*CLS;:CURS:MODE MAN;:CURS:MAN:SOUR2 CHAN2");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224"), "manual mode keeps one source");
}

#[test]
fn statistics_channel_labels_and_the_zoom_window_round_trip() {
    let (mut s, mut ui, cv) = reference_session();
    line(&mut s, &mut ui, &cv, ":CHAN1:LAB:CONT Vbus;:CHAN1:UNIT AMP;:CHAN1:VERN ON;:CHAN1:POS 0.2");
    assert_eq!(
        line(&mut s, &mut ui, &cv, ":CHAN1:LAB:CONT?;:CHAN1:LAB:SHOW?;:CHAN1:UNIT?;:CHAN1:VERN?"),
        "Vbus;1;AMP;1"
    );
    let pos: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:OFFS?").parse().unwrap();
    assert!((pos - 0.2).abs() < 1e-4, "{pos}");
    line(&mut s, &mut ui, &cv, ":CHAN1:LAB:SHOW OFF");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN1:LAB:SHOW?;:CHAN1:LAB:CONT?"), "0;");

    line(&mut s, &mut ui, &cv, ":TIM:MAIN:SCAL 1e-3;:TIM:HREF:MODE TRIG;:TIM:VERN ON;:TIM:DEL:ENAB ON;:TIM:DEL:SCAL 1e-4;:TIM:DEL:OFFS 0;:TIM:XY:ENAB ON");
    assert_eq!(line(&mut s, &mut ui, &cv, ":TIM:HREF:MODE?;:TIM:VERN?;:TIM:DEL:ENAB?;:TIM:XY:ENAB?"), "TRIG;1;1;1");
    let z: f64 = line(&mut s, &mut ui, &cv, ":TIM:DEL:SCAL?").parse().unwrap();
    assert!((z - 1e-4).abs() < 1e-8, "{z}");

    line(&mut s, &mut ui, &cv, ":MEAS:CLE;:MEAS:STAT:DISP ON;:MEAS:STAT:ITEM VPP,R1;:RUN");
    ui.step(0.25);
    ui.step(0.25);
    let current: f64 = line(&mut s, &mut ui, &cv, ":MEAS:STAT:ITEM? CURR,VPP,R1").parse().unwrap();
    let mean: f64 = line(&mut s, &mut ui, &cv, ":MEAS:STAT:ITEM? AVER,VPP,R1").parse().unwrap();
    let n: f64 = line(&mut s, &mut ui, &cv, ":MEAS:STAT:ITEM? CNT,VPP,R1").parse().unwrap();
    assert!((current - 1.0).abs() < 1e-3, "{current}");
    assert!((mean - 1.0).abs() < 1e-3 && n >= 2.0, "mean {mean} count {n}");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:STAT:DISP?;:MEAS:STR?"), "1;VPP,R1,1.000000E+00");
    line(&mut s, &mut ui, &cv, ":MEAS:STAT:RES");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:STAT:ITEM? CNT,VPP,R1"), "0.000000E+00");
}

#[test]
fn measurement_gate_changes_burst_outside_and_duration() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, ":TIM:SCAL 1e-3");
    for _ in 0..8 {
        ui.step(0.05);
    }
    line(&mut s, &mut ui, &cv, "*CLS;:MEAS:BURS:IDLE 0;:MEAS:OUTS BOTH;:MEAS:NPER 1;:MEAS:EDG CLOC");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:OUTS?;:MEAS:NPER?;:MEAS:EDG?"), "BOTH;1;CLOC");
    let idle: f64 = line(&mut s, &mut ui, &cv, ":MEAS:BURS:IDLE?").parse().unwrap();
    assert!(idle.abs() < 1e-15, "{idle}");
    let one: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? NPER,CHAN1").parse().unwrap();
    line(&mut s, &mut ui, &cv, ":MEAS:NPER 2");
    let two: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? NPER,CHAN1").parse().unwrap();
    assert!(one.is_finite() && one < 1e37 && (two / one - 2.0).abs() < 0.15, "one {one} two {two}");
    line(&mut s, &mut ui, &cv, ":MEAS:NPER 1;:MEAS:EDG DATA");
    let data: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? NPER,CHAN1").parse().unwrap();
    assert!((data / one - 0.5).abs() < 0.15, "clock {one} data {data}");
    let burst: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? BWID,CHAN1").parse().unwrap();
    assert!(burst.is_finite() && burst < 1e37, "{burst}");
    line(&mut s, &mut ui, &cv, ":MEAS:BURS:IDLE 1e-6");
    let split: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? BWID,CHAN1").parse().unwrap();
    assert!(split > 1e37, "a gap shorter than the half period splits the burst, {split}");
    let mut csv = String::from("Time (s),Volts\n");
    for index in 0..2000 {
        let value = if index % 100 < 10 { 1.0 } else { 0.0 };
        csv.push_str(&format!("{},{}\n", index as f64 * 1e-6, value));
    }
    ui.load_waveform_bytes(csv.as_bytes(), "pulse.csv").unwrap();
    line(&mut s, &mut ui, &cv, ":MEAS:OUTS ABOV");
    let above: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? TOUT,R1").parse().unwrap();
    line(&mut s, &mut ui, &cv, ":MEAS:OUTS BEL");
    let below: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? TOUT,R1").parse().unwrap();
    assert!(above > 0.0 && below > above * 5.0, "a 10 % pulse is high briefly, above {above} below {below}");
    line(&mut s, &mut ui, &cv, ":MEAS:NPER 0;:MEAS:BURS:IDLE -1;:MEAS:EDG BOTH");
    let err = line(&mut s, &mut ui, &cv, ":SYST:ERR?");
    assert!(err.starts_with("-224,"), "{err}");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:NPER?;:MEAS:EDG?"), "1;DATA");
}

#[test]
fn indexed_measurement_clear_removes_only_the_selected_row() {
    let (mut s, mut ui, cv) = session();
    ui.m.meas = vec![(Meas::Freq, WaveId::Ch(0)), (Meas::Vpp, WaveId::Ch(1))];
    ui.m.meas2 = vec![(0, WaveId::Ch(0), WaveId::Ch(1))];
    ui.m.cat = vec![(90, WaveId::Ch(0), WaveId::Ch(1), WaveId::Ch(2), WaveId::Ch(3))];
    for invalid in ["ITEM0", "ITEM5", "ITEM-1", "ITEM", "AL", "ALLX", "ITEM1,ITEM2", "ITEM999999999999999999999999"] {
        let before = (ui.m.meas.clone(), ui.m.meas2.clone(), ui.m.cat.clone());
        let answer = line(&mut s, &mut ui, &cv, &format!(":MEAS:CLEAR {invalid};:SYST:ERR?"));
        assert!(answer.starts_with("-224,"), "{invalid}: {answer}");
        assert_eq!((ui.m.meas.clone(), ui.m.meas2.clone(), ui.m.cat.clone()), before);
    }
    line(&mut s, &mut ui, &cv, ":MEAS:CLEAR item2");
    assert_eq!(ui.m.meas, vec![(Meas::Freq, WaveId::Ch(0))]);
    assert_eq!(ui.m.meas2.len(), 1);
    assert_eq!(ui.m.cat.len(), 1);
    line(&mut s, &mut ui, &cv, ":MEASURE:CLEAR ITEM2");
    assert!(ui.m.meas2.is_empty());
    assert_eq!(ui.m.cat.len(), 1);
    line(&mut s, &mut ui, &cv, ":MEAS:CLEAR ITEM2");
    assert!(ui.m.cat.is_empty());
    line(&mut s, &mut ui, &cv, ":MEAS:CLEAR");
    assert!(ui.m.meas.is_empty());
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
}

#[test]
fn measurement_clear_all_accepts_empty_and_case_insensitive_all() {
    let (mut s, mut ui, cv) = session();
    for command in [":MEAS:CLE", ":MEAS:CLE ALL", ":MEASURE:CLEAR all", ":MEAS:CLEAR AlL"] {
        ui.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
        ui.m.meas2 = vec![(0, WaveId::Ch(0), WaveId::Ch(1))];
        ui.m.cat = vec![(90, WaveId::Ch(0), WaveId::Ch(1), WaveId::Ch(2), WaveId::Ch(3))];
        line(&mut s, &mut ui, &cv, command);
        assert!(ui.m.meas.is_empty() && ui.m.meas2.is_empty() && ui.m.cat.is_empty(), "{command}");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
    }
}

/// `:MEASure:ITEM?` of a record whose measurement is still on the worker, and of a capture of settings left since,
/// waits through the query's fence (ADR 0109); the tests set the screen's clock (`Ui::now`) themselves.
mod fence {
    use super::*;

    const FREQ: &str = ":MEASure:ITEM? FREQuency,CHANnel1";
    const VPP: &str = ":MEASure:ITEM? VPP,CHANnel1";
    /// Longer than the frame loop measures (`BACKGROUND_MEASUREMENT_POINTS`).
    const DEEP: usize = 600_000;

    fn text(answer: Option<Vec<u8>>) -> String {
        String::from_utf8(answer.expect("an answer")).unwrap()
    }

    fn value(answer: &str) -> f64 {
        answer.trim().parse().unwrap()
    }

    /// A stopped demo session whose record is a deep capture of CH1 measured in full.
    fn deep() -> (Scpi, Ui, Canvas) {
        let (s, mut ui, cv) = session();
        ui.m.run = RunState::Stop;
        ui.m.meas_full_record = true;
        ui.m.meas = vec![(Meas::Freq, WaveId::Ch(0))];
        ui.m.meas2.clear();
        ui.meas_load_capture(DEEP, 0.25, 0);
        (s, ui, cv)
    }

    /// A running session on the hardware (no acquisition thread: the test brings the captures and publishes the
    /// requests) whose record is a capture of the published settings, a square of 0.5 V peak to peak.
    fn running() -> (Scpi, Ui, Canvas) {
        let mut ui = Ui::new(Source::Hw { shared: Default::default(), seen: 0 });
        ui.m.run = RunState::Run;
        ui.m.meas_full_record = true;
        ui.m.meas.clear();
        ui.m.meas2.clear();
        ui.meas_publish_request();
        ui.meas_load_capture(2000, 0.25, ui.m.hw_stamp);
        (Scpi::open(0), ui, Canvas::new(crate::ui::W, crate::ui::H))
    }

    /// Break it catches: 9.9E37 at once for a value the worker has a moment later. The query parks, and once the
    /// frame loop took the worker's result it answers it and the command after it runs.
    #[test]
    fn a_value_still_on_the_worker_is_waited_for() {
        let (mut s, mut ui, cv) = deep();
        let mut query = Program::new(&format!("{FREQ};*IDN?"));
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "its value is not there yet");
        assert!(query.parked());
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "nothing taken from the worker yet");
        ui.meas_settle();
        let answer = text(s.poll_program(&mut ui, &cv, &mut query));
        let (freq, idn) = answer.split_once(';').expect("both answers");
        assert!((value(freq) - 25e6).abs() < 1.0 && idn.starts_with("OOS,"), "{answer}");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
    }

    /// Break it catches: a wait without end, an error for a value that was only late, and a wait where the program
    /// holds an answer already or the MCP tool asks (both answer at once).
    #[test]
    fn a_value_that_does_not_come_in_time_answers_unavailable() {
        let (mut s, mut ui, cv) = deep();
        assert_eq!(line(&mut s, &mut ui, &cv, FREQ), "9.9E37", "the MCP path does not wait");
        let idn = line(&mut s, &mut ui, &cv, &format!("*IDN?;{FREQ}"));
        assert!(idn.starts_with("OOS,") && idn.ends_with(";9.9E37"), "{idn}");
        let mut query = Program::new(FREQ);
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
        ui.now += 2.9;
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "its time is not up");
        ui.now += 0.1;
        assert_eq!(text(s.poll_program(&mut ui, &cv, &mut query)), "9.9E37");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
    }

    /// Break it catches: the value of a capture taken before a setting change, in RUN, answered as the new settings'
    /// one; first while the step has not published the change yet (the command in the same message), then while the
    /// hardware still shows the record of the settings before. The capture of the new settings answers.
    #[test]
    fn a_query_after_a_setting_change_waits_for_a_capture_of_the_new_settings() {
        let (mut s, mut ui, cv) = running();
        assert!((value(&line(&mut s, &mut ui, &cv, VPP)) - 0.5).abs() < 1e-6, "a capture of the settings shown");
        let old = ui.m.hw_stamp;
        let mut query = Program::new(&format!(":CHANnel1:SCALe 0.5;{VPP}"));
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the change is not published yet");
        assert!(query.parked());
        ui.meas_publish_request();
        assert_ne!(ui.m.hw_stamp, old, "the step moved the stamp");
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the record is of the settings before");
        assert!(ui.fact_pair(0, WaveId::Ch(0), WaveId::Ch(0)).is_nan(), "nor is a pair of it answered");
        ui.meas_load_capture(2000, 0.4, ui.m.hw_stamp);
        assert!((value(&text(s.poll_program(&mut ui, &cv, &mut query))) - 0.8).abs() < 1e-6);
        // no capture of the new settings within 3 s (Normal without a trigger): unavailable, no error
        let mut query = Program::new(&format!(":CHANnel1:SCALe 0.2;{VPP}"));
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none());
        ui.meas_publish_request();
        ui.now += 3.0;
        assert_eq!(text(s.poll_program(&mut ui, &cv, &mut query)), "9.9E37");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
    }

    /// Break it catches: the strip and the readout parking their program like `:MEASure:ITEM?` (they answer what
    /// there is at once, as before), and a row of the strip losing the value of the record shown while it waits.
    #[test]
    fn the_strip_and_the_readout_never_wait() {
        for query in [":MEASure:STRip?", ":MEASure:READout?"] {
            let (mut s, mut ui, cv) = deep();
            let mut program = Program::new(query);
            let answer = s.poll_program(&mut ui, &cv, &mut program);
            assert!(answer.is_some() && !program.parked(), "{query} parked");
            let (mut s, mut ui, cv) = running();
            ui.m.meas = vec![(Meas::Vpp, WaveId::Ch(0))];
            let mut program = Program::new(&format!(":CHANnel1:SCALe 0.5;{query}"));
            let answer = text(s.poll_program(&mut ui, &cv, &mut program));
            assert!(!program.parked(), "{query} parked after a change");
            assert!(answer.starts_with("VPP,CHAN1,"), "{answer}");
        }
    }

    /// A running session on the hardware whose captures come through the step's queue (`Ui::step`), CH1 alone at
    /// 1 us/div (no acquisition thread: the test queues the frames).
    fn stepped() -> (Scpi, Ui, Canvas, crate::board::HwShared) {
        crate::deepmeas::force(Some(false));
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.run = RunState::Run;
        ui.m.tscale = crate::model::tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
        ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
        ui.m.meas.clear();
        ui.m.meas2.clear();
        (Scpi::open(0), ui, Canvas::new(crate::ui::W, crate::ui::H), shared)
    }

    /// A capture of CH1 taken under the settings stamp `stamp`: a square of `amplitude` volts peak, raw, or as the
    /// min/max pairs of the live compression (`compress::live`).
    fn capture(seq: u64, pairs: bool, amplitude: f32, stamp: u64) -> crate::board::Frame {
        let (n, dt) = (12_500usize, 0.8e-9);
        let high = |k: usize| if pairs { k % 2 == 1 } else { k % 40 >= 20 };
        let v: Vec<f32> = (0..n).map(|k| if high(k) { amplitude } else { -amplitude }).collect();
        let basic = crate::board::BasicStats::of(&v);
        crate::board::Frame {
            seq,
            dt,
            pre: n / 2,
            ch: [v, Vec::new(), Vec::new(), Vec::new()],
            basic: [basic, Default::default(), Default::default(), Default::default()],
            envelope: pairs,
            acq: (1.0 / dt, n),
            stamp,
            ..Default::default()
        }
    }

    /// Break it catches (review of #1026, point 1): with the live compression a pair frame of the new settings keeps
    /// the measurement of the last raw record (`compress::hold`), which is of the settings before; the query released
    /// on the pair frame's stamp answered that value. Raw, change, pair, then raw: only the raw record of the new
    /// settings answers, measured on the frame loop and in the background; a pair frame after it answers its value.
    #[test]
    fn a_pair_frame_of_new_settings_does_not_release_the_value_of_the_raw_record_before() {
        for background in [false, true] {
            let (mut s, mut ui, cv, shared) = stepped();
            if background {
                ui.measure_in_background();
            }
            let step = |ui: &mut Ui| {
                ui.step(0.05);
                ui.meas_settle_background();
            };
            step(&mut ui);
            shared.lock().unwrap().queue.push_back(capture(1, false, 0.25, ui.m.hw_stamp));
            step(&mut ui);
            let answer = value(&line(&mut s, &mut ui, &cv, VPP));
            assert!((answer - 0.5).abs() < 1e-3, "the raw capture of the settings shown: {answer}");
            let old = ui.m.hw_stamp;
            let mut query = Program::new(&format!(":CHANnel1:SCALe 0.5;{VPP}"));
            assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the change is not published yet");
            step(&mut ui);
            assert_ne!(ui.m.hw_stamp, old, "the step moved the stamp");
            shared.lock().unwrap().queue.push_back(capture(2, true, 0.4, ui.m.hw_stamp));
            step(&mut ui);
            assert_eq!(ui.meas_shown_frame(), Some((2, true)), "the pair frame of the new settings is shown");
            let early = s.poll_program(&mut ui, &cv, &mut query).map(|a| text(Some(a)));
            assert!(early.is_none(), "answered on the pair frame with the raw record before: {early:?} ({background})");
            shared.lock().unwrap().queue.push_back(capture(3, false, 0.4, ui.m.hw_stamp));
            step(&mut ui);
            let answer = value(&text(s.poll_program(&mut ui, &cv, &mut query)));
            assert!((answer - 0.8).abs() < 1e-3, "the raw record of the new settings: {answer} ({background})");
            // the next pair frame holds that value: answered at once
            shared.lock().unwrap().queue.push_back(capture(4, true, 0.4, ui.m.hw_stamp));
            step(&mut ui);
            let mut query = Program::new(VPP);
            let held = s.poll_program(&mut ui, &cv, &mut query).map(|a| value(&text(Some(a))));
            assert!(held.is_some_and(|v| (v - 0.8).abs() < 1e-3), "the value held of these settings: {held:?}");
            crate::deepmeas::force(None);
        }
    }

    /// A running session as `stepped`, Mean and RMS of CH1 in the background, measured once on a raw capture of
    /// 0.25 V and the worker then busy: the session, the queue and the settings stamp.
    fn busy_after_raw() -> (Ui, crate::board::HwShared, u64) {
        let (_, mut ui, _, shared) = stepped();
        ui.m.meas = vec![(Meas::Vavg, WaveId::Ch(0)), (Meas::Vrms, WaveId::Ch(0))];
        ui.measure_in_background();
        ui.step(0.05);
        let stamp = ui.m.hw_stamp;
        shared.lock().unwrap().queue.push_back(capture(1, false, 0.25, stamp));
        ui.step(0.05);
        ui.meas_settle_background();
        let rows = ui.measurement_row_values_for_test();
        assert!(rows.len() == 2 && rows.iter().all(|v| v.is_finite()), "{rows:?}");
        assert_eq!(rows[1], 0.25);
        ui.meas_worker_busy_for_test(true);
        (ui, shared, stamp)
    }

    /// Break it catches: with the live compression, a raw record shown while the background worker is busy replaced
    /// as the newest by the next pair picture before the worker is free (Mean and RMS then stayed at the raw record
    /// before; a pair record measured showed `----`). Raw, pair, raw while busy, pair: the waiting raw record is
    /// measured, and the pair pictures after it keep its values.
    #[test]
    fn live_pair_measurement_rows_keep_the_waiting_raw_record() {
        let (mut ui, shared, stamp) = busy_after_raw();
        for (seq, pairs, amplitude) in [(2, true, 0.4), (3, false, 0.5), (4, true, 0.4)] {
            shared.lock().unwrap().queue.push_back(capture(seq, pairs, amplitude, stamp));
            ui.step(0.05);
        }
        ui.meas_worker_busy_for_test(false);
        ui.meas_settle_background();
        assert_eq!(ui.meas_shown_frame(), Some((4, true)));
        let raw = ui.measurement_row_values_for_test();
        assert!(raw[0].is_finite() && raw[0].abs() < 0.002, "Mean: {raw:?}");
        assert_eq!(raw[1], 0.5, "RMS of the waiting raw record, not the raw one before or a pair");
        for seq in 5..8 {
            shared.lock().unwrap().queue.push_back(capture(seq, true, 0.4, stamp));
            ui.step(0.05);
            ui.meas_settle_background();
            assert_eq!(ui.measurement_row_values_for_test(), raw);
        }
        crate::deepmeas::force(None);
    }

    /// Break it catches: the live compression's raw record and a newer pair frame in one step (two batches since the
    /// last step): the raw one never became the record shown, and the worker measured nothing new.
    #[test]
    fn a_raw_record_behind_a_pair_frame_in_one_step_is_measured() {
        let (mut ui, shared, stamp) = busy_after_raw();
        shared.lock().unwrap().queue.push_back(capture(2, true, 0.4, stamp));
        ui.step(0.05);
        {
            let mut g = shared.lock().unwrap();
            g.queue.push_back(capture(3, false, 0.5, stamp));
            g.queue.push_back(capture(4, true, 0.4, stamp));
        }
        ui.step(0.05);
        assert_eq!(ui.meas_shown_frame(), Some((4, true)));
        ui.meas_worker_busy_for_test(false);
        ui.meas_settle_background();
        assert_eq!(ui.measurement_row_values_for_test()[1], 0.5, "RMS of the raw record behind the pair frame");
        crate::deepmeas::force(None);
    }

    /// Break it catches: a raw record kept for the busy worker (a copy each) in a view where no pair frame comes, as
    /// when the compression is allowed but its factor is 1: there every record is raw and the newest is measured.
    #[test]
    fn raw_records_without_pairs_are_not_kept_for_the_worker() {
        let (mut ui, shared, stamp) = busy_after_raw();
        for seq in 2..5 {
            shared.lock().unwrap().queue.push_back(capture(seq, false, 0.5, stamp));
            ui.step(0.05);
            assert_eq!(ui.meas_pending_for_test(), None, "frame {seq}");
        }
        ui.meas_worker_busy_for_test(false);
        ui.meas_settle_background();
        assert_eq!(ui.measurement_row_values_for_test()[1], 0.5);
        crate::deepmeas::force(None);
    }

    /// Break it catches: the worker, free again, measuring the newest record when that is a pair record (Mean and RMS
    /// `----`): here the raw record before it was not kept, as no pair frame had come yet.
    #[test]
    fn the_worker_never_measures_a_pair_record() {
        let (mut ui, shared, stamp) = busy_after_raw();
        for (seq, pairs) in [(2, false), (3, true)] {
            shared.lock().unwrap().queue.push_back(capture(seq, pairs, 0.5, stamp));
            ui.step(0.05);
        }
        ui.meas_worker_busy_for_test(false);
        ui.meas_settle_background();
        assert_eq!(ui.meas_shown_frame(), Some((3, true)));
        let rows = ui.measurement_row_values_for_test();
        assert!(rows[0].is_finite() && rows[0].abs() < 0.002 && rows[1] == 0.25, "the raw record before: {rows:?}");
        crate::deepmeas::force(None);
    }

    /// Break it catches (review of #1026, point 1, deep memory): with raw deep reads (`deepmeas::hold`) a pair frame
    /// of a deep record of the new settings keeps the measurement of the last raw window, of the settings before; the
    /// query released on the pair frame's stamp answered that value. Raw, change, pair, then raw and pair in one step,
    /// on the frame loop and in the background.
    #[test]
    fn a_deep_pair_frame_of_new_settings_does_not_release_the_value_of_the_raw_window_before() {
        for background in [false, true] {
            let (mut s, mut ui, cv, shared) = stepped();
            crate::deepmeas::force(Some(true));
            // a measurement that needs samples asks for the raw deep reads (`deepmeas::want`)
            ui.m.meas = vec![(Meas::Vavg, WaveId::Ch(0))];
            ui.m.tscale = crate::model::tscales().iter().position(|&x| (x - 1e-3).abs() < 1e-9).unwrap();
            if background {
                ui.measure_in_background();
            }
            let n = 40_000usize;
            let dt = ui.m.time_per_div() as f64 * crate::model::HDIV as f64 * 1.2 / n as f64;
            // a 10 M record at 1.25 GSa/s: its screen window read raw, or the whole record as min/max pairs
            let deep = |seq: u64, pairs: bool, amplitude: f32, stamp: u64| {
                let f = capture(seq, pairs, amplitude, stamp);
                let ch = [(0..n).map(|k| f.ch[0][k % f.ch[0].len()]).collect(), Vec::new(), Vec::new(), Vec::new()];
                crate::board::Frame { dt, pre: n / 2, ch, acq: (1.25e9, 10_000_000), ..f }
            };
            let step = |ui: &mut Ui| {
                ui.step(0.05);
                ui.meas_settle_background();
            };
            step(&mut ui);
            shared.lock().unwrap().queue.push_back(deep(1, false, 0.25, ui.m.hw_stamp));
            step(&mut ui);
            let answer = value(&line(&mut s, &mut ui, &cv, VPP));
            assert!((answer - 0.5).abs() < 1e-3, "the raw window of the settings shown: {answer}");
            let old = ui.m.hw_stamp;
            let mut query = Program::new(&format!(":CHANnel1:SCALe 0.5;{VPP}"));
            assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the change is not published yet");
            step(&mut ui);
            assert_ne!(ui.m.hw_stamp, old, "the step moved the stamp");
            shared.lock().unwrap().queue.push_back(deep(2, true, 0.4, ui.m.hw_stamp));
            step(&mut ui);
            assert_eq!(ui.meas_shown_frame(), Some((2, true)), "the deep pair frame of the new settings is shown");
            let early = s.poll_program(&mut ui, &cv, &mut query).map(|a| text(Some(a)));
            assert!(early.is_none(), "answered on the pair frame with the raw window before: {early:?} ({background})");
            // the raw window and a pair frame after it in one step: the pair frame is shown, the raw window measured
            // (`step_measure`'s hold)
            shared
                .lock()
                .unwrap()
                .queue
                .extend([deep(3, false, 0.4, ui.m.hw_stamp), deep(4, true, 0.4, ui.m.hw_stamp)]);
            step(&mut ui);
            assert_eq!(ui.meas_shown_frame(), Some((4, true)), "the pair frame after the raw window is shown");
            let answer = value(&text(s.poll_program(&mut ui, &cv, &mut query)));
            assert!((answer - 0.8).abs() < 1e-3, "the raw window of the new settings: {answer} ({background})");
            shared.lock().unwrap().queue.push_back(deep(5, true, 0.4, ui.m.hw_stamp));
            step(&mut ui);
            let mut query = Program::new(VPP);
            let held = s.poll_program(&mut ui, &cv, &mut query).map(|a| value(&text(Some(a))));
            assert!(held.is_some_and(|v| (v - 0.8).abs() < 1e-3), "the value held of these settings: {held:?}");
            crate::deepmeas::force(None);
        }
    }

    /// Break it catches (review of #1026, point 2; #1038): a view read again in STOP after a setting change carries
    /// the stamp of the new settings (`Replay`), not that of its samples; RUN with the query in the same message
    /// released it on that stamp and answered the samples of the settings before. The samples' own stamp
    /// (`Frame::captured`, set by the thread: `hw/stop_tests.rs`) is the one compared.
    #[test]
    fn run_after_a_view_read_again_under_new_settings_does_not_answer_the_samples_before() {
        let (mut s, mut ui, cv, shared) = stepped();
        // a part of a deeper record (not the whole acquisition): STOP reads its views again
        let partial = |seq, amplitude, stamp| {
            let f = capture(seq, false, amplitude, stamp);
            crate::board::Frame { acq: (f.acq.0, 4 * f.acq.1), ..f }
        };
        ui.step(0.05);
        shared.lock().unwrap().queue.push_back(partial(1, 0.25, ui.m.hw_stamp));
        ui.step(0.05);
        assert!((value(&line(&mut s, &mut ui, &cv, VPP)) - 0.5).abs() < 1e-3);
        ui.m.run = RunState::Stop;
        ui.step(0.05);
        {
            let mut g = shared.lock().unwrap();
            g.final_ack = g.final_req;
        }
        ui.step(0.05);
        let old = ui.m.hw_stamp;
        assert_eq!(line(&mut s, &mut ui, &cv, ":CHANnel1:SCALe 0.5;*OPC?"), "1");
        ui.step(0.05);
        assert_ne!(ui.m.hw_stamp, old, "the step moved the stamp");
        // as the thread reads it (`hw/stop.rs`): the samples of the STOP, of the stamp before, under the stamp of the
        // view asked for
        let (captured, fixed_ti) = (Some(old), Some(6250.0));
        let view = crate::board::Frame { captured, fixed_ti, ..partial(2, 0.25, ui.m.hw_stamp) };
        assert!(shared.lock().unwrap().keep_replay(view), "the thread read the view again");
        ui.step(0.05);
        ui.step(0.05);
        assert_eq!(ui.meas_shown_frame(), Some((2, false)), "the view read again is the record shown");
        let mut query = Program::new(&format!(":RUN;{VPP}"));
        let early = s.poll_program(&mut ui, &cv, &mut query).map(|a| text(Some(a)));
        assert!(early.is_none(), "answered on RUN with the samples of the settings before: {early:?}");
        ui.step(0.05);
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "no capture of the new settings yet");
        shared.lock().unwrap().queue.push_back(partial(3, 0.4, ui.m.hw_stamp));
        ui.step(0.05);
        assert!((value(&text(s.poll_program(&mut ui, &cv, &mut query))) - 0.8).abs() < 1e-3);
        crate::deepmeas::force(None);
    }

    /// Break it catches: a STOPped record waited for after a setting change, which no capture follows (ADR 0109: in
    /// STOP the record shown is the one measured).
    #[test]
    fn in_stop_a_setting_change_measures_the_record_shown() {
        let (mut s, mut ui, cv) = running();
        ui.m.run = RunState::Stop;
        let mut query = Program::new(&format!(":CHANnel1:SCALe 0.5;{VPP}"));
        let answer = text(s.poll_program(&mut ui, &cv, &mut query));
        assert!((value(&answer) - 0.5).abs() < 1e-6, "{answer}");
    }

    /// Host-side model of a running session whose board reports the FPGA's Average (16 records), CH1 alone at 1 us/div:
    /// the frames come through the step's simulated queue, `capture` made as an average frame with `hw_avg` set. Nothing
    /// here ran on a unit; that the FPGA's average behaves this way is not yet verified on hardware.
    #[cfg(oos_board = "dho")]
    fn averaged() -> (Scpi, Ui, Canvas, crate::board::HwShared) {
        let (s, mut ui, cv, shared) = stepped();
        (ui.m.acq, ui.m.avg_hw, ui.m.avg_count) = (AcqMode::Average, true, 16);
        use crate::board::Board as _;
        assert!(crate::board::board().avg_hw(&ui.m), "the FPGA averages these settings");
        (s, ui, cv, shared)
    }

    #[cfg(oos_board = "dho")]
    fn averaged_capture(seq: u64, amplitude: f32, stamp: u64) -> crate::board::Frame {
        crate::board::Frame { hw_avg: true, ..capture(seq, false, amplitude, stamp) }
    }

    /// Break it catches (stale Average), as a host test of the logic: the value of an average frame read before a
    /// setting change answered as the new settings' one. A frame built under the settings before (it carries their
    /// stamp) is the record shown until the change is published and for as long as the new settings' first average
    /// has not come; a late frame of the old stamp, which the thread read before it saw the change, does not release
    /// the query either. Only an average of the new settings answers. The frames are simulated; how the FPGA's average
    /// delivers them is not yet verified on hardware.
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_hardware_average_before_a_setting_change_is_not_answered_after_it() {
        let (mut s, mut ui, cv, shared) = averaged();
        ui.step(0.05);
        let old = ui.m.hw_stamp;
        shared.lock().unwrap().queue.push_back(averaged_capture(1, 0.25, old));
        ui.step(0.05);
        assert_eq!(ui.meas_shown_frame(), Some((1, false)), "the average is the record shown");
        let answer = value(&line(&mut s, &mut ui, &cv, VPP));
        assert!((answer - 0.5).abs() < 1e-3, "the average of the settings shown answers: {answer}");
        let mut query = Program::new(&format!(":CHANnel1:SCALe 0.5;{VPP}"));
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the change is not published yet");
        ui.step(0.05);
        assert_ne!(ui.m.hw_stamp, old, "the step moved the stamp");
        assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "the average is of the settings before");
        assert!(ui.fact_pair(0, WaveId::Ch(0), WaveId::Ch(0)).is_nan(), "nor is a pair of it answered");
        // the thread's average read before it saw the change, delivered after it
        shared.lock().unwrap().queue.push_back(averaged_capture(2, 0.25, old));
        ui.step(0.05);
        let early = s.poll_program(&mut ui, &cv, &mut query).map(|a| text(Some(a)));
        assert!(early.is_none(), "answered with an average of the settings before: {early:?}");
        shared.lock().unwrap().queue.push_back(averaged_capture(3, 0.4, ui.m.hw_stamp));
        ui.step(0.05);
        let answer = value(&text(s.poll_program(&mut ui, &cv, &mut query)));
        assert!((answer - 0.8).abs() < 1e-3, "the average of the new settings: {answer}");
        crate::deepmeas::force(None);
    }

    /// Break it catches (stale Average): a SINGLE pressed again with the same settings, which the hardware average
    /// starts over for (`hw_avg_restart`), answering the average of the press before. The press moves the stamp and
    /// asks the thread to clear its average; the query waits for the average of the new press.
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_new_single_does_not_answer_the_hardware_average_of_the_press_before() {
        let (mut s, mut ui, cv, shared) = averaged();
        ui.m.trig_mode = TrigMode::Single;
        ui.step(0.05);
        shared.lock().unwrap().queue.push_back(averaged_capture(1, 0.25, ui.m.hw_stamp));
        ui.step(0.05);
        let answer = value(&line(&mut s, &mut ui, &cv, VPP));
        assert!((answer - 0.5).abs() < 1e-3, "the average of the press shown: {answer}");
        // the press is over, a new one arms
        ui.m.run = RunState::Stop;
        ui.step(0.05);
        let (stamp, clear) = (ui.m.hw_stamp, shared.lock().unwrap().avg_clear);
        ui.m.run = RunState::Run;
        let mut query = Program::new(VPP);
        ui.step(0.05);
        assert_ne!(ui.m.hw_stamp, stamp, "the new press moved the stamp");
        assert!(shared.lock().unwrap().avg_clear > clear, "the thread is asked to clear its average");
        let early = s.poll_program(&mut ui, &cv, &mut query).map(|a| text(Some(a)));
        assert!(early.is_none(), "answered with the average of the press before: {early:?}");
        shared.lock().unwrap().queue.push_back(averaged_capture(2, 0.4, ui.m.hw_stamp));
        ui.step(0.05);
        let answer = value(&text(s.poll_program(&mut ui, &cv, &mut query)));
        assert!((answer - 0.8).abs() < 1e-3, "the average of the new press: {answer}");
        crate::deepmeas::force(None);
    }
}

// Break it catches: `:COUNter` answered (a stored setting, NaN for a reading) or switched on where the board does not
// offer the counter (the MHO900), instead of the error a model without the hardware gets; or refused where it does.
#[test]
fn counter_commands_are_refused_where_the_board_does_not_offer_the_counter() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, ":COUNter:ENABle ON");
    if crate::board::Board::counter(crate::board::board()) {
        assert_eq!(line(&mut s, &mut ui, &cv, ":COUNter:ENABle?"), "1");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
        return;
    }
    assert!(!ui.m.cnt_on, "the counter stays off");
    assert!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?").starts_with("-241,\"Hardware missing\" no frequency counter"));
    // no reading, not even NaN: the query is refused as a model without the hardware refuses it
    let r = line(&mut s, &mut ui, &cv, ":COUNter:CURRent?");
    assert!(r.parse::<f64>().is_err() && !r.contains("9.9E37"), "{}", r);
    let e = if r.is_empty() { line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?") } else { r };
    assert!(e.starts_with("-241,\"Hardware missing\""), "{}", e);
}

// Break it catches: `:CALibrate` accepted (a start the acquisition never takes, a status of none) where the board does
// not run the self-calibration (the MHO900), instead of the error a model without the hardware gets; or refused where
// it does.
#[test]
fn calibrate_commands_are_refused_where_the_board_does_not_offer_the_self_calibration() {
    let (mut s, mut ui, cv) = session();
    let offered = crate::board::Board::selfcal(crate::board::board());
    line(&mut s, &mut ui, &cv, ":CALibrate:STARt 1");
    let e = line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?");
    assert_eq!(e.starts_with("-241,\"Hardware missing\" no self-calibration"), !offered, "{}", e);
    if !offered {
        let r = line(&mut s, &mut ui, &cv, ":CALibrate:STATus?");
        let e = if r.is_empty() { line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?") } else { r };
        assert!(e.starts_with("-241,\"Hardware missing\""), "{}", e);
    }
}
