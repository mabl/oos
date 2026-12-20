// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of the settings of `:CHANnel`, `:TRIGger`, `:ACQuire` (scpi/dispatch.rs), `:MASK`, `:HISTogram`, `:MATH`
//! and `:DISPlay`. A test of a new command of these goes here, or into the file of its subsystem in this folder
//! when it gets one; its query also goes into ui/tests/scpi.txt, its line into docs/scpi.md (AGENTS.md).

use super::*;
use crate::settings::testkit::{changed, instances, GROUPS};

// Break it catches: the MHO900's High res profile off its own path answered as an undefined header (-113) or taken,
// instead of the settings conflict of a defined command in a state that does not take it; the DHO800/DHO900, which
// has no such command, answering anything but -113.
#[test]
fn the_high_res_profile_off_the_own_path_is_a_settings_conflict() {
    let (mut s, mut ui, cv) = session();
    let want = if cfg!(oos_board = "mho") { "-221,\"Settings conflict\"" } else { "-113,\"Undefined header\"" };
    for cmd in [":ACQuire:HRESolution:PROFile?", ":ACQuire:HRESolution:PROFile 8"] {
        // a query answers with its error, which is also queued; a command only queues it
        let r = line(&mut s, &mut ui, &cv, cmd);
        assert!(r.is_empty() || r.starts_with(want), "{cmd}: {r}");
        let e = line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?");
        assert!(e.starts_with(want), "{cmd}: {e}");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"", "{cmd}: one error");
    }
}

#[test]
fn digital_trigger_source_queries_preserve_identity_and_secondary_channel() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, ":LA:STAT ON;:TRIG:EDGE:SOUR D7");
    assert_eq!(ui.m.trig_line(), Some(7), "D7 must be the active digital source");
    assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:EDGE:SOUR?;:TRIG:SOUR?;:TRIG:SOUR2?"), "D7;D7;CHAN4");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");

    line(&mut s, &mut ui, &cv, ":TRIG:EDGE:SOUR CHAN2");
    assert_eq!(ui.m.trig_line(), None);
    assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:EDGE:SOUR?;:TRIG:SOUR2?"), "CHAN2;CHAN4");
}

#[test]
fn reference_trigger_source_query_takes_precedence_over_a_stale_la_selection() {
    let (mut s, mut ui, cv) = reference_session();
    ui.m.la.on = true;
    ui.m.trig_la = Some(7);
    assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:EDGE:SOUR?;:TRIG:SOUR?"), "R1;R1");
}

// Break it catches: :CHANnel<n>:OFFSet took any value and only the next frame limited it to the range of the scale,
// so a query in the same line answered an offset the scope never used, and an offset set before a larger scale was
// cut or kept depending on whether a frame ran between the two commands (OOS Plus, W4R)
#[test]
fn a_channel_offset_from_a_script_stays_in_the_range_of_its_scale() {
    let (mut s, mut ui, cv) = session();
    let (low, high) =
        if cfg!(oos_board = "dho") { ("2.000000E+00", "1.200000E+01") } else { ("1.000000E+00", "1.000000E+01") };
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN1:SCAL 0.01;:CHAN1:OFFS 100;:CHAN1:OFFS?"), low);
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN1:OFFS -100;:CHAN1:OFFS?"), format!("-{low}"));
    // a smaller scale brings an offset into its range at once
    line(&mut s, &mut ui, &cv, ":CHAN2:SCAL 1;:CHAN2:OFFS 20");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN2:SCAL 0.1;:CHAN2:OFFS?"), high);
    // the same commands give the same offset with or without a frame between them
    let (mut s2, mut ui2, _) = session();
    for cmd in [":CHAN1:SCAL 0.01", ":CHAN1:OFFS 3", ":CHAN1:SCAL 0.5"] {
        line(&mut s2, &mut ui2, &cv, cmd);
        ui2.step(0.04);
    }
    line(&mut s, &mut ui, &cv, ":CHAN1:SCAL 0.01;:CHAN1:OFFS 3;:CHAN1:SCAL 0.5");
    assert_eq!(ui.m.ch[0].offset, ui2.m.ch[0].offset);
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN1:OFFS?"), "3.000000E+00");
}

#[test]
fn channel_zero_bias_shifts_the_reading() {
    let (mut s, mut ui, cv) = session();
    for _ in 0..8 {
        ui.step(0.05);
    }
    let before: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? VAVG,CHAN1").parse().unwrap();
    assert!(before.is_finite() && before < 1e37, "{before}");
    line(&mut s, &mut ui, &cv, ":CHAN1:BIAS 0.25");
    for _ in 0..4 {
        ui.step(0.05);
    }
    let after: f64 = line(&mut s, &mut ui, &cv, ":MEAS:ITEM? VAVG,CHAN1").parse().unwrap();
    assert!((before - after - 0.25).abs() < 0.05, "before {before} after {after}");
}

#[test]
fn acquisition_deskew_reference_color_and_thresholds_round_trip() {
    let (mut s, mut ui, cv) = reference_session();
    line(&mut s, &mut ui, &cv, ":ACQ:TYPE AVER;:ACQ:AVER 100;:ACQ:ULTR:MAXF 100");
    assert_eq!(line(&mut s, &mut ui, &cv, ":ACQ:TYPE?;:ACQ:AVER?;:ACQ:ULTR:MAXF?"), "AVER;64;100");
    line(&mut s, &mut ui, &cv, ":ACQ:TYPE HRES;:ACQ:ULTR:MAXF 0");
    assert_eq!(line(&mut s, &mut ui, &cv, ":ACQ:TYPE?;:ACQ:ULTR:MAXF?"), "HRES;0");

    line(&mut s, &mut ui, &cv, ":CHAN1:BIAS 0.25");
    let bias: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:BIAS?").parse().unwrap();
    assert!((bias - 0.25).abs() < 1e-6, "{bias}");
    line(&mut s, &mut ui, &cv, "*CLS;:CHAN1:BIAS nan");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"), "a non-finite zero bias is refused");
    let held_bias: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:BIAS?").parse().unwrap();
    assert!((held_bias - 0.25).abs() < 1e-6, "{held_bias}");
    line(&mut s, &mut ui, &cv, ":CHAN1:BIAS 0");

    line(&mut s, &mut ui, &cv, "*CLS;:CHAN1:OFFS 0.5;:CHAN1:SCAL 1;:CHAN1:EXP GND");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN1:EXP?;:CHAN2:EXP?"), "GND;GND");
    line(&mut s, &mut ui, &cv, ":CHAN1:SCAL 2");
    let grown: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:OFFS?").parse().unwrap();
    assert!((grown - 1.0).abs() < 1e-4, "ground expand keeps the zero in place, offset {grown}");
    line(&mut s, &mut ui, &cv, ":CHAN1:EXP CENT;:CHAN1:SCAL 1");
    let held: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:OFFS?").parse().unwrap();
    assert!((held - 1.0).abs() < 1e-4, "center expand leaves the offset, {held}");
    line(&mut s, &mut ui, &cv, ":CHAN1:EXP FOO");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"));
    assert_eq!(line(&mut s, &mut ui, &cv, ":CHAN1:EXP?"), "CENT");

    line(&mut s, &mut ui, &cv, ":CHAN1:TCAL 2e-8");
    let skew: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:TCAL?").parse().unwrap();
    assert!((skew - 2e-8).abs() < 1e-12, "{skew}");
    line(&mut s, &mut ui, &cv, ":TIM:SCAL 2e-5;:CHAN1:TCAL 1e-9");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"), "a slow time base refuses a deskew change");
    let held: f64 = line(&mut s, &mut ui, &cv, ":CHAN1:TCAL?").parse().unwrap();
    assert!((held - 2e-8).abs() < 1e-12, "{held}");

    line(&mut s, &mut ui, &cv, ":REF:VSC 1,0.5;:REF:VOFF 1,0.1;:REF:RES 1;:REF:COL 1,RED");
    let vsc: f64 = line(&mut s, &mut ui, &cv, ":REF:VSC? 1").parse().unwrap();
    let voff: f64 = line(&mut s, &mut ui, &cv, ":REF:VOFF? 1").parse().unwrap();
    assert!((vsc - 1.0).abs() < 1e-6 && voff.abs() < 1e-9, "reset scale {vsc} offset {voff}");
    assert_eq!(line(&mut s, &mut ui, &cv, ":REF:COL? 1"), "RED");

    line(&mut s, &mut ui, &cv, "*CLS;:MEAS:SET:PSA CHAN2;:MEAS:SET:PSB R1");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:SET:DSA?;:MEAS:SET:DSB?;:MEAS:SOUR?"), "CHAN2;R1;CHAN2");
    line(&mut s, &mut ui, &cv, ":MEAS:SET:PSA MATH1");
    assert!(
        line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"),
        "a measurement source is a channel or a reference"
    );
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:SOUR?"), "CHAN2");

    line(&mut s, &mut ui, &cv, ":MEAS:SET:MIN 20;:MEAS:SET:MAX 80");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:SET:MIN?;:MEAS:SET:MAX?"), "20;80");
    line(&mut s, &mut ui, &cv, ":MEAS:SET:MAX 10");
    assert!(
        line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"),
        "the upper threshold must stay above the lower"
    );
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:SET:MAX?"), "80");

    // the runt thresholds the same way (review U6)
    line(&mut s, &mut ui, &cv, "*CLS;:TRIG:TYPE RUNT;:TRIG:RUNT:UPP 1.5;:TRIG:RUNT:LOW 0.25");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("0,"), "thresholds in order are taken");
    line(&mut s, &mut ui, &cv, ":TRIG:RUNT:LOW 2");
    let error = line(&mut s, &mut ui, &cv, ":SYST:ERR?");
    assert!(error.starts_with("-224,"), "the lower threshold must stay below the upper: {error}");
    line(&mut s, &mut ui, &cv, ":TRIG:RUNT:UPP 0.1");
    let error = line(&mut s, &mut ui, &cv, ":SYST:ERR?");
    assert!(error.starts_with("-224,"), "the upper threshold must stay above the lower: {error}");
    let upper: f64 = line(&mut s, &mut ui, &cv, ":TRIG:RUNT:UPP?").parse().unwrap();
    let lower: f64 = line(&mut s, &mut ui, &cv, ":TRIG:RUNT:LOW?").parse().unwrap();
    assert!((upper - 1.5).abs() < 1e-6 && (lower - 0.25).abs() < 1e-6, "{upper} {lower}");
}

#[test]
fn a_mask_counts_passes_and_failures() {
    let (mut s, mut ui, cv) = session();
    for _ in 0..20 {
        ui.step(0.05);
    }
    line(&mut s, &mut ui, &cv, "*CLS;:MASK:SOUR CHAN1;:MASK:X 0.5;:MASK:Y 0.5;:MASK:ENAB ON;:MASK:CRE;:MASK:OPER RUN");
    assert_eq!(
        line(&mut s, &mut ui, &cv, ":SYST:ERR?"),
        "0,\"No error\"",
        "the demo record must be there to build a mask"
    );
    assert_eq!(line(&mut s, &mut ui, &cv, ":MASK:ENAB?;:MASK:SOUR?;:MASK:OPER?"), "1;CHAN1;RUN");
    let x: f64 = line(&mut s, &mut ui, &cv, ":MASK:X?").parse().unwrap();
    let y: f64 = line(&mut s, &mut ui, &cv, ":MASK:Y?").parse().unwrap();
    assert!((x - 0.5).abs() < 1e-6 && (y - 0.5).abs() < 1e-6, "{x} {y}");
    for _ in 0..10 {
        ui.step(0.05);
    }
    let passed: u64 = line(&mut s, &mut ui, &cv, ":MASK:PASS?").parse().unwrap();
    let failed: u64 = line(&mut s, &mut ui, &cv, ":MASK:FAIL?").parse().unwrap();
    let total: u64 = line(&mut s, &mut ui, &cv, ":MASK:TOT?").parse().unwrap();
    assert_eq!(total, passed + failed);
    assert!(total > 0, "a running mask must count frames, pass {passed} fail {failed}");
    line(&mut s, &mut ui, &cv, ":MASK:RES");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MASK:PASS?;:MASK:FAIL?;:MASK:TOT?"), "0;0;0");
    line(&mut s, &mut ui, &cv, ":MASK:OPER STOP");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MASK:OPER?"), "STOP");
}

#[test]
fn histogram_type_source_and_result() {
    let (mut s, mut ui, cv) = session();
    for _ in 0..8 {
        ui.step(0.05);
    }
    line(&mut s, &mut ui, &cv, "*CLS;:HIST:ENAB ON;:HIST:TYPE VERT;:HIST:SOUR CHAN1");
    assert_eq!(line(&mut s, &mut ui, &cv, ":HIST:ENAB?;:HIST:TYPE?;:HIST:SOUR?"), "1;VERT;CHAN1");
    line(&mut s, &mut ui, &cv, ":HIST:TYPE HOR");
    assert_eq!(line(&mut s, &mut ui, &cv, ":HIST:TYPE?"), "HOR");
    let result = line(&mut s, &mut ui, &cv, ":HIST:STAT:RES?");
    let sum: u64 = result.split([',', ':']).nth(1).unwrap_or("0").parse().unwrap_or(0);
    assert!(sum > 0 && result.contains("Mean:") && result.contains("Sigma:"), "{result}");
    line(&mut s, &mut ui, &cv, ":HIST:ENAB OFF");
    assert_eq!(line(&mut s, &mut ui, &cv, ":HIST:ENAB?"), "0");
    let off = line(&mut s, &mut ui, &cv, ":HIST:STAT:RES?");
    assert!(off.starts_with("Sum:0,"), "{off}");
}

/// The FFT's band moves as on the stock firmware of a DHO804 (verified on the unit, stock 00.01.05): each step below
/// and the band it leaves, start, stop, span, centre, all clamped without an error.
#[test]
fn the_fft_band_moves_as_on_the_stock() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, "*CLS;:MATH1:FFT:SOUR CHAN1;:MATH1:FFT:FREQ:END 1875;:MATH1:FFT:FREQ:STAR 0");
    let steps: [(&str, [f64; 4]); 11] = [
        ("", [0.0, 1875.0, 1875.0, 937.5]),
        (":MATH1:FFT:HSC 1000", [437.5, 1437.5, 1000.0, 937.5]),
        (":MATH1:FFT:HCEN 2000", [1500.0, 2500.0, 1000.0, 2000.0]),
        (":MATH1:FFT:HCEN 100", [0.0, 200.0, 200.0, 100.0]),
        (":MATH1:FFT:HSC 5", [95.0, 105.0, 10.0, 100.0]),
        (":MATH1:FFT:FREQ:STAR 500", [95.0, 105.0, 10.0, 100.0]),
        (":MATH1:FFT:FREQ:END 3000", [95.0, 3000.0, 2905.0, 1547.5]),
        (":MATH1:FFT:FREQ:END 400", [95.0, 400.0, 305.0, 247.5]),
        (":MATH1:FFT:FREQ:STAR 2995", [390.0, 400.0, 10.0, 395.0]),
        (":MATH1:FFT:HSC 1e9", [0.0, 625e6, 625e6, 312.5e6]),
        (":MATH1:FFT:HCEN 2e9", [624_999_990.0, 625e6, 10.0, 624_999_995.0]),
    ];
    for (cmd, want) in steps {
        if !cmd.is_empty() {
            line(&mut s, &mut ui, &cv, cmd);
        }
        let got: Vec<f64> =
            line(&mut s, &mut ui, &cv, ":MATH1:FFT:FREQ:STAR?;:MATH1:FFT:FREQ:END?;:MATH1:FFT:HSC?;:MATH1:FFT:HCEN?")
                .split(';')
                .map(|x| x.parse().unwrap())
                .collect();
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() <= 1e-6 * w.abs().max(1.0), "after {cmd:?}: {got:?}, want {want:?}");
        }
    }
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("0,"), "no error, as on the stock");
    // a span below the minimum, as a setup file may hold, is widened by the next band command
    (ui.m.fft_center, ui.m.fft_span) = (100.0, 1.0);
    line(&mut s, &mut ui, &cv, ":MATH1:FFT:HCEN 100");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:FFT:HSC?").parse::<f64>().ok(), Some(10.0));
}

/// `:MATH<n>:FFT:UNIT` as on the stock firmware (DB or VRMS, DB by default); `:FFT:SCALe` is in the unit's steps,
/// and a new unit starts the scale over (10 dB/div, or the source's V/div).
#[test]
fn the_fft_unit_switches_the_scale_between_db_and_vrms() {
    let (mut s, mut ui, cv) = session();
    let num = |x: String| x.parse::<f64>().unwrap();
    line(&mut s, &mut ui, &cv, "*CLS;:MATH1:FFT:SOUR CHAN1");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:FFT:UNIT?"), "DB");
    assert_eq!(num(line(&mut s, &mut ui, &cv, ":MATH1:FFT:SCAL?")), 10.0);
    line(&mut s, &mut ui, &cv, ":MATH1:FFT:UNIT VRMS");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:FFT:UNIT?"), "VRMS");
    let vpd = num(line(&mut s, &mut ui, &cv, ":CHAN1:SCAL?"));
    assert!((num(line(&mut s, &mut ui, &cv, ":MATH1:FFT:SCAL?")) - vpd).abs() < 1e-9 * vpd.max(1.0));
    line(&mut s, &mut ui, &cv, ":MATH1:FFT:SCAL 0.2");
    assert!((num(line(&mut s, &mut ui, &cv, ":MATH1:SCAL?")) - 0.2).abs() < 1e-9);
    line(&mut s, &mut ui, &cv, ":MATH1:FFT:UNIT DB");
    assert_eq!(num(line(&mut s, &mut ui, &cv, ":MATH1:FFT:SCAL?")), 10.0);
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("0,"));
}

#[test]
fn a_math_trace_sets_operator_scale_fft_and_filter() {
    let (mut s, mut ui, cv) = session();
    line(
        &mut s,
        &mut ui,
        &cv,
        "*CLS;:MATH1:DISP ON;:MATH1:OPER ADD;:MATH1:SOUR1 CHAN1;:MATH1:SOUR2 CHAN2;:MATH1:SCAL 0.2;:MATH1:OFFS 1",
    );
    assert_eq!(
        line(&mut s, &mut ui, &cv, ":MATH1:DISP?;:MATH1:OPER?;:MATH1:SOUR1?;:MATH1:SOUR2?"),
        "1;ADD;CHAN1;CHAN2"
    );
    let scale: f64 = line(&mut s, &mut ui, &cv, ":MATH1:SCAL?").parse().unwrap();
    let offset: f64 = line(&mut s, &mut ui, &cv, ":MATH1:OFFS?").parse().unwrap();
    assert!((scale - 0.2).abs() < 1e-9 && (offset - 1.0).abs() < 1e-6, "{scale} {offset}");
    line(&mut s, &mut ui, &cv, ":MATH2:OPER INTG;:MATH2:SOUR1 MATH1");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH2:OPER?;:MATH2:SOUR1?"), "INTG;MATH1");
    line(&mut s, &mut ui, &cv, ":MATH1:SOUR1 MATH1");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224"), "a trace cannot use itself");
    line(&mut s, &mut ui, &cv, ":MATH1:FFT:SOUR CHAN1;:MATH1:FFT:WIND BLAC;:MATH1:FFT:SCAL 10");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:OPER?;:MATH1:FFT:SOUR?;:MATH1:FFT:WIND?"), "FFT;CHAN1;BLAC");
    let db: f64 = line(&mut s, &mut ui, &cv, ":MATH1:FFT:SCAL?").parse().unwrap();
    assert!((db - 10.0).abs() < 1e-9, "{db}");
    line(&mut s, &mut ui, &cv, ":MATH1:FILT:TYPE BPAS;:MATH1:FILT:W1 1000;:MATH1:FILT:W2 3000");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:FILT:TYPE?;:MATH1:OPER?"), "BPAS;BPAS");
    let w1: f64 = line(&mut s, &mut ui, &cv, ":MATH1:FILT:W1?").parse().unwrap();
    let w2: f64 = line(&mut s, &mut ui, &cv, ":MATH1:FILT:W2?").parse().unwrap();
    assert!((w1 - 1000.0).abs() < 1e-3 && (w2 - 3000.0).abs() < 1e-3, "{w1} {w2}");
    line(&mut s, &mut ui, &cv, ":MATH1:EXPR \"2*CH1-CH2\"");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:EXPR?;:MATH1:OPER?"), "2*CH1-CH2;EXPR");
    line(&mut s, &mut ui, &cv, ":MATH1:DISP OFF");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MATH1:DISP?;:MATH1:OPER?"), "0;OFF");
}

#[test]
fn a_live_force_trigger_asks_the_hardware_thread_to_pulse() {
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.run = RunState::Stop;
    let mut s = Scpi::open(0);
    let cv = Canvas::new(crate::ui::W, crate::ui::H);
    line(&mut s, &mut ui, &cv, ":TFOR");
    assert!(shared.lock().unwrap().force, "the acquisition thread pulses the FPGA force bit");
    assert_eq!(ui.m.run, RunState::Run);
    shared.lock().unwrap().force = false;
    ui.key(crate::ui::key::FORCE);
    assert!(shared.lock().unwrap().force, "the screen queues the same request");
}

#[test]
fn display_type_persistence_brightness_and_grid() {
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, "*CLS;:DISP:TYPE VECT;:DISP:GRAD:TIME 0.1;:DISP:WBR 50;:DISP:GRID HALF");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:TYPE?;:DISP:GRAD:TIME?;:DISP:WBR?;:DISP:GRID?"), "VECT;0.1;50;HALF");
    line(&mut s, &mut ui, &cv, ":DISP:GRAD:TIME 0.2");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GRAD:TIME?"), "0.1", "0.2 s snaps to the screen's 100 ms step");
    line(&mut s, &mut ui, &cv, ":DISP:GRAD:TIME INF;:DISP:TYPE DOTS;:DISP:GRID NONE;:DISP:WBR 7");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GRAD:TIME?;:DISP:TYPE?;:DISP:GRID?;:DISP:WBR?"), "INF;DOTS;NONE;10");
    // Display > Dots has a third choice: Auto, and the two of before keep their words
    for (arg, want) in [("AUTO", "AUTO"), ("VECTors", "VECT"), ("auto", "AUTO"), ("DOTS", "DOTS")] {
        line(&mut s, &mut ui, &cv, &format!(":DISP:TYPE {}", arg));
        assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:TYPE?"), want, "{}", arg);
    }

    line(&mut s, &mut ui, &cv, "*CLS;:DISP:GBR 40;:DISP:RUL OFF;:DISP:COL ON");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GBR?;:DISP:RUL?;:DISP:COL?"), "40;0;1");
    line(&mut s, &mut ui, &cv, ":DISP:GBR 3");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GBR?"), "10", "grid brightness stays at the screen floor");
    line(&mut s, &mut ui, &cv, ":DISP:GBR 101");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"));
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GBR?"), "10");

    line(&mut s, &mut ui, &cv, "*CLS;:TIM:ROLL 0;:TIM:MODE XY;:TIM:XY:Z CHAN3");
    assert_eq!(
        line(&mut s, &mut ui, &cv, ":TIM:ROLL?;:TIM:MODE?;:TIM:XY:ENAB?;:TIM:XY:X?;:TIM:XY:Y?;:TIM:XY:Z?"),
        "0;XY;1;CHAN1;CHAN2;CHAN3"
    );
    line(&mut s, &mut ui, &cv, ":TIM:MODE ROLL");
    assert!(
        line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"),
        "roll is the auto-roll switch, not a timebase mode"
    );
    line(&mut s, &mut ui, &cv, ":TIM:XY:X CHAN2");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"), "the XY plot is CH1 against CH2");
    assert_eq!(line(&mut s, &mut ui, &cv, ":TIM:MODE?;:TIM:XY:X?;:TIM:XY:Z?"), "XY;CHAN1;CHAN3");
    line(&mut s, &mut ui, &cv, ":TIM:MODE MAIN;:TIM:XY:Z NONE");
    assert_eq!(line(&mut s, &mut ui, &cv, ":TIM:MODE?;:TIM:XY:ENAB?;:TIM:XY:Z?"), "MAIN;0;NONE");

    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:IND?"), "0");
    line(&mut s, &mut ui, &cv, ":MEAS:IND ON");
    assert_eq!(line(&mut s, &mut ui, &cv, ":CURS:MEAS:IND?"), "1");
    line(&mut s, &mut ui, &cv, ":CURS:MEAS:IND OFF");
    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:IND?"), "0");
}

#[test]
fn grid_style_keeps_measurement_statistics() {
    use crate::board::{board, Board};
    use oos_dsp::measure::Meas;

    let (mut s, mut ui, mut cv) = session();
    let source = WaveId::Ch(0);
    let kinds = [Meas::Vpp, Meas::Vrms];
    line(&mut s, &mut ui, &cv, ":DISP:GRID FULL;:MEAS:GAT SCREEN;:TIM:SCAL 1e-3;:MEAS:STAT:DISP ON");
    ui.m.meas = kinds.map(|kind| (kind, source)).to_vec();
    for _ in 0..4 {
        ui.step(0.05);
    }
    let stats = |ui: &Ui| kinds.map(|kind| ui.meas_remote_stat(kind, source));
    let before = stats(&ui);
    for (count, current, min, max, mean, dev) in before {
        assert!(count >= 2 && [current, min, max, mean, dev].into_iter().all(f64::is_finite), "{before:?}");
    }
    ui.m.trig_mode = TrigMode::Single;
    ui.scpi_arm_operation();
    let single = ui.scpi_operations();
    let capture = board().want(&ui.m);
    assert_eq!(single.state(&ui), crate::ui::OperationState::Pending);
    ui.render(&mut cv);
    let full = cv.px.clone();

    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GRID?"), "FULL");
    assert!(line(&mut s, &mut ui, &cv, ":DISP:GRID NONE").is_empty());
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GRID?"), "NONE");
    assert_eq!(ui.m.grid, Grid::None);
    assert_eq!(stats(&ui), before);
    assert_eq!(single.state(&ui), crate::ui::OperationState::Pending);
    assert_eq!(board().want(&ui.m), capture);
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
    ui.render(&mut cv);
    assert!(cv.px != full, "the rendered graticule changes");

    assert!(line(&mut s, &mut ui, &cv, ":DISP:GRID LIGHT").is_empty());
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "-224,\"Illegal parameter value\" LIGHT");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GRID?"), "NONE");
    assert_eq!(stats(&ui), before);
    assert_eq!(single.state(&ui), crate::ui::OperationState::Pending);

    assert_eq!(line(&mut s, &mut ui, &cv, ":MEAS:GAT?"), "SCREEN");
    let time_per_div = ui.m.time_per_div();
    line(&mut s, &mut ui, &cv, ":TIM:SCAL 2e-3");
    assert_ne!(ui.m.time_per_div(), time_per_div);
    assert!(stats(&ui).iter().all(|row| row.0 == 0));

    ui.m.trig_mode = TrigMode::Auto;
    for _ in 0..4 {
        ui.step(0.05);
    }
    assert!(stats(&ui).iter().all(|row| row.0 >= 2));
    let counted = stats(&ui);
    line(&mut s, &mut ui, &cv, ":DISP:GBR 50");
    assert_eq!(line(&mut s, &mut ui, &cv, ":DISP:GBR?"), "50");
    assert_eq!(stats(&ui), counted, "grid brightness keeps the statistics rows");
    line(&mut s, &mut ui, &cv, ":CHAN1:SCAL 2");
    assert!(stats(&ui).iter().all(|row| row.0 == 0), "a new V/div resets both statistics rows");
}

#[test]
fn frozen_math_scpi_preserves_reference_ids_expression_parser_and_cycles() {
    let (mut scpi, mut ui, canvas) = reference_session();
    ui.commit_waveform_traces_at(
        vec![crate::store::WaveTrace {
            envelope: false,
            v: vec![0.0, 1.0, 0.0, 1.0],
            dt: 1e-9,
            t0: 2e-6,
            label: "math R2".into(),
        }],
        "R2",
        1,
    )
    .unwrap();
    line(
        &mut scpi,
        &mut ui,
        &canvas,
        ":MATH1:OPER SUBT;:MATH1:SOUR1 R1;:MATH1:SOUR2 R2;:MATH2:OPER ADD;:MATH2:SOUR1 MATH1;:MATH2:SOUR2 R1",
    );
    assert_eq!(
        line(&mut scpi, &mut ui, &canvas, ":MATH1:SOUR1?;:MATH1:SOUR2?;:MATH2:SOUR1?;:MATH2:SOUR2?"),
        "R1;R2;MATH1;R1"
    );
    assert_eq!((ui.m.math_ch(0).a, ui.m.math_ch(0).b), (MATH_REF_BASE, MATH_REF_BASE + 1));
    assert_eq!(ui.m.math_ch(1).a, NCH);
    line(&mut scpi, &mut ui, &canvas, ":MATH1:EXPR R1 - R2");
    assert_eq!(ui.m.math_ch(0).op, MathOp::Expr);
    assert_eq!(line(&mut scpi, &mut ui, &canvas, ":MATH1:EXPR?"), "R1 - R2");
    let old = ui.m.math_ch(0);
    line(&mut scpi, &mut ui, &canvas, ":MATH1:SOUR1 MATH1");
    assert_eq!(ui.m.math_ch(0), old);
    assert!(line(&mut scpi, &mut ui, &canvas, ":SYST:ERR?").starts_with("-224,"));
    line(&mut scpi, &mut ui, &canvas, ":MATH1:FFT:SOUR R2");
    assert_eq!(ui.m.math_ch(0).a, MATH_REF_BASE + 1);
    assert_eq!(line(&mut scpi, &mut ui, &canvas, ":SYST:ERR?"), "0,\"No error\"");
}

// Break it catches: Run after a Single went to Auto whatever the sweep before the Single was, so a Normal sweep was
// lost (seen on a DHO924S, over SCPI and with the Run/Stop key).
#[test]
fn run_after_single_goes_back_to_the_sweep_before_it() {
    let (mut s, mut ui, cv) = session();
    for sweep in ["NORM", "AUTO"] {
        line(&mut s, &mut ui, &cv, &format!(":TRIG:SWE {sweep};:SING"));
        assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:SWE?"), "SING");
        line(&mut s, &mut ui, &cv, ":RUN");
        assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:SWE?"), sweep, "after :SINGle and :RUN");
        // the sweep set to Single, then Run
        line(&mut s, &mut ui, &cv, ":TRIG:SWE SING;:RUN");
        assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:SWE?"), sweep, "after :TRIGger:SWEep SINGle and :RUN");
        // the keys: Single, then Run/Stop twice (stop, run)
        ui.key(crate::ui::key::SINGLE);
        ui.key(crate::ui::key::RUNSTOP);
        ui.key(crate::ui::key::RUNSTOP);
        assert_eq!(line(&mut s, &mut ui, &cv, ":TRIG:SWE?"), sweep, "after the Single key and Run/Stop");
    }
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
}

/// A value of every row with a command, set over SCPI, reads back and is in the model (the rows: oos-model's
/// `settings::testkit`).
#[test]
fn a_changed_value_set_over_scpi_reads_back() {
    for (slices, root, _, _) in GROUPS {
        // the counter on a board that does not offer it is refused (`Board::counter`)
        if root == ":COUNter" && !crate::board::Board::counter(crate::board::board()) {
            continue;
        }
        for s in slices.iter().flat_map(|g| g.iter()) {
            let crate::settings::Scpi::Cmd(c) = s.scpi else { continue };
            for n in instances(s) {
                let m = changed(s, n);
                let want = s.query(&m, n);
                let root = root.replace("<n>", &(n + 1).to_string());
                let (mut sc, mut ui, cv) = session();
                assert_eq!(line(&mut sc, &mut ui, &cv, &format!("{}:{} {}", root, c, want)), "");
                // the query in the short form of the root (`:DISP`)
                let short: String = root.chars().filter(|c| !c.is_ascii_lowercase()).collect();
                assert_eq!(line(&mut sc, &mut ui, &cv, &format!("{}:{}?", short, c)), want, "{} {}", s.key, n);
                for k in instances(s) {
                    assert_eq!((s.get)(&ui.m, k), (s.get)(&m, k), "{} {} {}", s.key, n, k);
                }
                assert!(line(&mut sc, &mut ui, &cv, ":SYSTem:ERRor?").starts_with("0,"), "{}", s.key);
            }
        }
    }
}

// Break it catches: :ACQuire:MDEPth:AUTO taken as the memory depth itself (a fixed or Auto depth set by the word),
// the record of Auto depth lost when a fixed depth is chosen, a bad word changing it instead of -224
#[test]
fn auto_memory_is_its_own_command_beside_the_memory_depth() {
    let (mut s, mut ui, cv) = session();
    assert_eq!(line(&mut s, &mut ui, &cv, ":ACQuire:MDEPth:AUTO?"), "EXT");
    assert_eq!(line(&mut s, &mut ui, &cv, ":ACQ:MDEP 1M;:ACQ:MDEP:AUTO SCR;:ACQ:MDEP:AUTO?"), "SCR");
    assert_eq!((mdepths()[ui.m.mdepth].1, ui.m.auto_depth), (1_000_000, AutoDepth::Screen));
    assert_eq!(line(&mut s, &mut ui, &cv, ":ACQ:MDEP AUTO;:ACQ:MDEP:AUTO?"), "SCR");
    assert_eq!(mdepths()[ui.m.mdepth].1, 0);
    line(&mut s, &mut ui, &cv, ":ACQ:MDEP:AUTO 1M");
    assert!(line(&mut s, &mut ui, &cv, ":SYST:ERR?").starts_with("-224,"));
    assert_eq!(line(&mut s, &mut ui, &cv, ":ACQ:MDEP:AUTO?;:ACQuire:MDEPth:AUTO EXTended;:ACQ:MDEP:AUTO?"), "SCR;EXT");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
}

// Break it catches: a known header whose value was bad answered -113 "Undefined header" (#120): its setter answered
// None for the value as for a header it did not know, and the dispatcher went on to the end of its branches. By IEEE
// 488.2 -113 is a header that is not known; a bad value of a known one is -224 with the value, and changes nothing
#[test]
fn a_bad_value_of_a_known_header_is_224_and_an_unknown_header_113() {
    let mut bad = vec![
        (":TRIGger:HOLDoff", "11", ":TRIGger:HOLDoff?"),
        (":CHANnel1:OFFSet", "1e39", ":CHANnel1:OFFSet?"),
        (":CHANnel1:PROBe", "0", ":CHANnel1:PROBe?"),
        (":ACQuire:MDEPth", "200M", ":ACQuire:MDEPth?"),
        (":ACQuire:MDEPth", "7", ":ACQuire:MDEPth?"),
        (":TRIGger:EDGE:SOURce", "D0", ":TRIGger:EDGE:SOURce?"),
        (":CHANnel1:SCALe", "-1", ":CHANnel1:SCALe?"),
        (":CHANnel1:BWLimit", "x", ":CHANnel1:BWLimit?"),
        (":CHANnel1:DISPlay", "x", ":CHANnel1:DISPlay?"),
        (":TRIGger:SWEep", "x", ":TRIGger:SWEep?"),
        (":TRIGger:EDGE:LEVel", "x", ":TRIGger:EDGE:LEVel?"),
        (":ACQuire:CORes", "x", ":ACQuire:CORes?"),
        (":ACQuire:SEGMents", "x", ":ACQuire:SEGMents?"),
        (":ACQuire:SEGMents:INTerval", "x", ":ACQuire:SEGMents:INTerval?"),
        (":TIMebase:MAIN:SCALe", "x", ":TIMebase:MAIN:SCALe?"),
        (":TIMebase:MAIN:OFFSet", "x", ":TIMebase:MAIN:OFFSet?"),
        (":TRIGger:RS232:WIDTh", "9", ":TRIGger:RS232:WIDTh?"),
        (":TRIGger:IIC:DBYTes", "6", ":TRIGger:IIC:DBYTes?"),
    ];
    // MHO accepts the compatibility spelling and answers DC with a refusal notice.
    if cfg!(oos_board = "dho") {
        bad.push((":CHANnel1:COUPling", "DC50", ":CHANnel1:COUPling?"));
    }
    for (header, value, query) in bad {
        let (mut s, mut ui, cv) = session();
        let before = line(&mut s, &mut ui, &cv, query);
        line(&mut s, &mut ui, &cv, &format!("{header} {value}"));
        let want = format!("-224,\"Illegal parameter value\" {value}");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), want, "{header} {value}");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"", "{header} {value}");
        assert_eq!(line(&mut s, &mut ui, &cv, query), before, "{header} {value} changed the setting");
    }
    // nor is a refused value taken as a change of the settings (that clears the measurement statistics, Copilot on
    // #516); a good one still is
    let (mut s, mut ui, cv) = session();
    ui.m.run = RunState::Run;
    ui.dirty_map = false;
    line(&mut s, &mut ui, &cv, ":TRIGger:HOLDoff 11");
    assert!(!ui.dirty_map, "a refused value marked the settings changed");
    line(&mut s, &mut ui, &cv, ":TRIGger:HOLDoff 0.001");
    assert!(ui.dirty_map, "a taken value did not mark the settings changed");
    // a logic line is a source of :TRIGger:EDGE:SOURce only; the trigger's own source refuses it as any other
    let (mut s, mut ui, cv) = session();
    line(&mut s, &mut ui, &cv, ":TRIGger:SOURce D3");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "-224,\"Invalid trigger source\"");
    for unknown in
        [":TRIGger:HOLDover 1", ":CHANnel1:OFFSit 1", ":CHANnel9:OFFSet 1", ":ACQuire:FOO 7", ":TRIGger:RS232:FOO 1"]
    {
        let (mut s, mut ui, cv) = session();
        line(&mut s, &mut ui, &cv, unknown);
        let got = line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?");
        assert!(got.starts_with("-113,\"Undefined header\""), "{unknown}: {got}");
    }
}
