// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Tests of STOP and SINGLE: the final raw frame of a deep record and its measurements, the record read again in
//! STOP, Clear and RUN after STOP, `*OPC?` after `:STOP`, and the stamps of SINGLE after Default. The other tests
//! of the acquisition are in `acquisition_tests.rs`.

#[cfg(oos_board = "mho")]
#[test]
fn counted_single_count_edit_stops_without_a_replacement() {
    use super::scpi_operations::OperationState;
    use super::*;
    use crate::board::{Frame, HwShared};
    use crate::scpi::Program;

    crate::board::mho::test_own_seeded();
    for (panel, queued) in [(true, false), (false, false), (true, true), (false, true)] {
        let shared: HwShared = Default::default();
        shared.lock().unwrap().mho_raw.own = true;
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        let (mut scpi, _, cv) = testkit::scpi_session();
        ui.m.acq = AcqMode::Average;
        scpi.exec_line(&mut ui, &cv, ":ACQ:AVER 1024");
        ui.panel_key(key::SINGLE);
        ui.step(0.02);
        let stamp = ui.m.hw_stamp;
        let mut fence = Program::new("*OPC?");
        assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
        let operation = ui.scpi_operations();
        {
            let mut g = shared.lock().unwrap();
            assert_eq!(g.stamp, stamp);
            assert!(g.want.as_ref().unwrap().single);
            g.mho_raw.average_generation = Some(stamp);
        }
        scpi.exec_line(&mut ui, &cv, ":CHAN1:LAB:CONT test;:ACQ:AVER 1024");
        ui.step(0.02);
        assert_eq!(ui.m.hw_stamp, stamp, "display and no-op edits must not rearm the shot");
        assert_eq!(operation.state(&ui), OperationState::Pending);
        {
            let mut g = shared.lock().unwrap();
            if queued {
                g.mho_raw.average_commit_revision = Some(g.mho_raw.revision);
                g.frame = Frame {
                    seq: 1,
                    stamp,
                    hw_peak: Some(false),
                    own_average: Some((1024, ui.m.hw_avg_clear, Some(1024))),
                    ..Frame::default()
                };
                let f = g.frame.clone();
                g.queue.push_back(f);
            }
        }
        if panel {
            ui.open_menu(MenuId::Acquire);
            let d = ui.dlg_layout().unwrap();
            let r = d.rows.iter().find(|r| r.it == Item::AcqAvg).unwrap().ctrl;
            ui.tap(r.right() - 3, r.y + r.h / 2);
        } else {
            scpi.exec_line(&mut ui, &cv, ":ACQ:AVER 2048");
        }
        assert_eq!(ui.m.avg_count, 2048, "2048 is only on the own-path count ladder");
        for _ in 0..3 {
            ui.step(0.02);
        }
        assert_eq!(ui.m.run, RunState::Stop, "panel={panel}, queued={queued}");
        assert_eq!(ui.m.hw_stamp, stamp, "a settings edit must not make a new Single stamp");
        assert!(ui.last[0].is_none());
        assert_eq!(operation.state(&ui), OperationState::Cancelled);
        assert_eq!(scpi.poll_program(&mut ui, &cv, &mut fence), Some(Vec::new()));
        assert!(scpi.exec_line(&mut ui, &cv, ":SYST:ERR?").starts_with(b"-410,"));
        let g = shared.lock().unwrap();
        assert!(g.hold && g.queue.is_empty());
        assert!(g.mho_raw.average_commit_revision.is_none());
        assert_eq!(g.frame.seq, 0);
        assert!(g.want.is_none(), "cancellation withdraws the request before the owner acknowledges STOP");
        drop(g);

        scpi.exec_line(&mut ui, &cv, ":ACQ:AVER 16;:SINGLE");
        ui.step(0.02);
        assert_eq!(ui.m.hw_stamp, stamp + 1);
        assert_eq!(ui.m.run, RunState::Run);
        assert_eq!(ui.scpi_operations().state(&ui), OperationState::Pending);
        assert!(shared.lock().unwrap().want.as_ref().unwrap().single);

        let mut next = Program::new("*OPC?");
        assert!(scpi.poll_program(&mut ui, &cv, &mut next).is_none());
        {
            let mut g = shared.lock().unwrap();
            g.mho_raw.average_generation = Some(stamp + 1);
            g.mho_raw.average_commit_revision = Some(g.mho_raw.revision);
            g.queue.push_back(Frame {
                seq: 2,
                stamp: stamp + 1,
                hw_peak: Some(false),
                own_average: Some((16, ui.m.hw_avg_clear, Some(16))),
                ch: [vec![0.1; 100], Vec::new(), Vec::new(), Vec::new()],
                dt: 1e-8,
                pre: 50,
                ..Frame::default()
            });
        }
        ui.step(0.02);
        assert_eq!(ui.m.run, RunState::Stop);
        assert_eq!(scpi.poll_program(&mut ui, &cv, &mut next), Some(b"1".to_vec()));
        assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, 2);
    }
}

#[cfg(oos_board = "mho")]
#[test]
fn counted_single_explicit_replacement_and_stop_keep_separate_receipts() {
    use super::scpi_operations::OperationState;
    use super::*;
    use crate::board::{Frame, HwShared};
    use crate::scpi::Program;

    crate::board::mho::test_own_seeded();
    let shared: HwShared = Default::default();
    shared.lock().unwrap().mho_raw.own = true;
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let (mut scpi, _, cv) = testkit::scpi_session();
    (ui.m.acq, ui.m.avg_count) = (AcqMode::Average, 16);
    scpi.exec_line(&mut ui, &cv, ":SINGLE");
    ui.step(0.02);
    let stamp = ui.m.hw_stamp;
    let first = ui.scpi_operations();
    // Not yet claimed: ordinary Average Single still rearms after a setting edit.
    scpi.exec_line(&mut ui, &cv, ":ACQ:AVER 32");
    assert!(shared.lock().unwrap().want.is_none());
    ui.step(0.02);
    assert_eq!(ui.m.hw_stamp, stamp + 1);
    assert_eq!(ui.m.run, RunState::Run);
    assert_eq!(first.state(&ui), OperationState::Cancelled);

    shared.lock().unwrap().mho_raw.average_generation = Some(stamp + 1);
    let second = ui.scpi_operations();
    scpi.exec_line(&mut ui, &cv, ":SINGLE");
    ui.step(0.02);
    assert_eq!(ui.m.hw_stamp, stamp + 2);
    assert_eq!(second.state(&ui), OperationState::Cancelled);
    let third = ui.scpi_operations();
    {
        let mut g = shared.lock().unwrap();
        g.mho_raw.average_generation = Some(stamp + 2);
        g.mho_raw.average_commit_revision = Some(g.mho_raw.revision);
        g.queue.push_back(Frame {
            stamp: stamp + 2,
            hw_peak: Some(false),
            own_average: Some((32, ui.m.hw_avg_clear, Some(32))),
            ..Frame::default()
        });
    }
    let mut stop = Program::new(":STOP;*OPC?");
    assert!(scpi.poll_program(&mut ui, &cv, &mut stop).is_none());
    ui.step(0.02);
    assert_eq!(ui.m.hw_stamp, stamp + 2);
    assert_eq!(ui.m.run, RunState::Stop);
    assert!(shared.lock().unwrap().hold);
    assert!(ui.last[0].is_none());
    assert_eq!(third.state(&ui), OperationState::Cancelled);
    assert_eq!(scpi.poll_program(&mut ui, &cv, &mut stop), Some(b"1".to_vec()));
}

#[cfg(oos_board = "mho")]
fn counted_pair() -> (super::Ui, crate::board::HwShared) {
    use super::*;
    crate::board::mho::test_own_seeded();
    let shared: crate::board::HwShared = Default::default();
    shared.lock().unwrap().mho_raw.own = true;
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    for (i, ch) in ui.m.ch.iter_mut().enumerate() {
        ch.on = i == 0 || i == 3;
    }
    ui.m.set_trigger_wave(WaveId::Ch(0), false);
    ui.m.set_sweep(TrigMode::Normal);
    (ui.m.acq, ui.m.avg_count) = (AcqMode::Average, 16);
    (ui, shared)
}

#[cfg(oos_board = "mho")]
fn queue_counted(ui: &super::Ui, shared: &crate::board::HwShared, seq: u64) {
    use crate::board::Frame;
    let mut g = shared.lock().unwrap();
    let want = g.want.as_ref().unwrap();
    assert!(want.own_seeded && want.single);
    assert_eq!(want.chans.iter().map(|c| c.ch).collect::<Vec<_>>(), [1, 4]);
    g.mho_raw.average_generation = Some(ui.m.hw_stamp);
    g.mho_raw.average_commit_revision = Some(g.mho_raw.revision);
    let samples = vec![0.1; 100];
    g.frame = Frame {
        seq,
        stamp: ui.m.hw_stamp,
        hw_peak: Some(false),
        own_average: Some((16, ui.m.hw_avg_clear, Some(16))),
        ch: [samples.clone(), Vec::new(), Vec::new(), samples],
        dt: 1e-8,
        pre: 50,
        ..Frame::default()
    };
    let f = g.frame.clone();
    g.queue.push_back(f);
}

#[cfg(oos_board = "mho")]
fn tap_trigger_option(ui: &mut super::Ui, item: super::Item, option: &str) {
    use super::*;
    ui.open_menu(MenuId::Trigger);
    let d = ui.dlg_layout().unwrap();
    let row = d.rows.iter().find(|r| r.it == item).unwrap();
    let Ctl::Seg(opts, _) = &row.ctl else { panic!("expected segmented trigger options") };
    let i = opts.iter().position(|o| o == option).unwrap() as i32;
    let r = row.ctrl;
    ui.tap(r.x + (2 * i + 1) * r.w / (2 * opts.len() as i32), r.y + r.h / 2);
}

#[cfg(oos_board = "mho")]
#[test]
fn counted_single_fresh_arm_does_not_inherit_the_previous_receipt() {
    use super::*;
    use crate::scpi::Program;

    for panel in [false, true] {
        let (mut ui, shared) = counted_pair();
        let (mut scpi, _, cv) = testkit::scpi_session();
        let mut first = Program::new(":SINGLE;*OPC?");
        assert!(scpi.poll_program(&mut ui, &cv, &mut first).is_none());
        ui.step(0.02);
        queue_counted(&ui, &shared, 1);
        ui.step(0.02);
        ui.step(0.02);
        assert_eq!(ui.m.run, RunState::Stop);
        assert_eq!(scpi.poll_program(&mut ui, &cv, &mut first), Some(b"1".to_vec()));

        let before;
        let mut next = if panel {
            tap_trigger_option(&mut ui, Item::TrigMode, "Normal");
            before = ui.m.hw_stamp;
            tap_trigger_option(&mut ui, Item::TrigMode, "Single");
            Program::new("*OPC?")
        } else {
            scpi.exec_line(&mut ui, &cv, ":RUN");
            ui.step(0.02);
            assert!(!shared.lock().unwrap().want.as_ref().unwrap().single);
            before = ui.m.hw_stamp;
            Program::new(":SINGLE;:CHAN1:LAB:CONT test;*OPC?")
        };
        assert!(scpi.poll_program(&mut ui, &cv, &mut next).is_none(), "panel={panel}");
        assert_eq!(ui.m.run, RunState::Run);
        scpi.exec_line(&mut ui, &cv, ":CHAN1:LAB:CONT followup");
        assert!(scpi.poll_program(&mut ui, &cv, &mut next).is_none());
        ui.step(0.02);
        assert_eq!(ui.m.hw_stamp, before + 1);
        assert!(scpi.poll_program(&mut ui, &cv, &mut next).is_none());
        queue_counted(&ui, &shared, 2);
        ui.step(0.02);
        assert_eq!(scpi.poll_program(&mut ui, &cv, &mut next), Some(b"1".to_vec()));
        assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, 2);
    }
}

#[cfg(oos_board = "mho")]
#[test]
fn counted_single_live_trigger_source_edit_discards_queued_completion() {
    use super::*;
    use crate::scpi::Program;

    for panel in [true, false] {
        let (mut ui, shared) = counted_pair();
        let (mut scpi, _, cv) = testkit::scpi_session();
        let mut fence = Program::new(":SINGLE;*OPC?");
        assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
        ui.step(0.02);
        queue_counted(&ui, &shared, 1);
        let stamp = ui.m.hw_stamp;
        if panel {
            tap_trigger_option(&mut ui, Item::TrigSrc, "CH4");
        } else {
            scpi.exec_line(&mut ui, &cv, ":TRIG:EDGE:SOUR CHAN4");
        }
        assert_eq!(ui.m.trigger_wave(), WaveId::Ch(3));
        ui.step(0.02);
        assert_eq!(ui.m.run, RunState::Stop, "panel={panel}");
        assert_eq!(ui.m.hw_stamp, stamp);
        assert!(ui.last[0].is_none());
        assert!(shared.lock().unwrap().queue.is_empty());
        assert_eq!(scpi.poll_program(&mut ui, &cv, &mut fence), Some(Vec::new()));
        assert!(scpi.exec_line(&mut ui, &cv, ":SYST:ERR?").starts_with(b"-410,"));
    }
}

// Break it catches (docs/fork/stop-exact.md): a STOP that keeps the pair record on screen while the measurements
// show an older raw record, a final frame not taken or taken after the stop, frames after it taken, the hardware
// left arming in STOP or held in RUN, a STOP waiting forever, a plain STOP of a shallow record waiting at all
#[test]
fn stop_shows_the_final_raw_frame_of_a_deep_record() {
    use super::*;
    crate::deepmeas::force(Some(true));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.run = RunState::Run;
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    ui.m.meas = vec![(Meas::Vavg, WaveId::Ch(0))];
    ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 1e-3).abs() < 1e-9).unwrap();
    let window = ui.m.time_per_div() as f64 * HDIV as f64;
    let n = 40_000usize;
    let frame = |seq: u64, envelope: bool, acq: usize, v: Vec<f32>| crate::board::Frame {
        seq,
        dt: window * 1.2 / n as f64,
        pre: n / 2,
        ch: [v, Vec::new(), Vec::new(), Vec::new()],
        envelope,
        acq: (1e9, acq),
        ..Default::default()
    };
    let raw = |top: f32| -> Vec<f32> { (0..n).map(|i| if (i / 50) % 4 == 0 { top } else { 0.0 }).collect() };
    let pairs: Vec<f32> = (0..n).map(|i| if i % 2 == 0 { 0.0 } else { 1.0 }).collect();
    let steps = |ui: &mut Ui, k: usize| {
        for _ in 0..k {
            ui.step(0.02);
        }
    };
    shared.lock().unwrap().queue.push_back(frame(1, true, 10_000_000, pairs.clone()));
    steps(&mut ui, 3);
    assert!(!shared.lock().unwrap().hold);
    // STOP on a pair record: the thread is held and asked for the final frame, the UI waits for it
    ui.m.run = RunState::Stop;
    steps(&mut ui, 2);
    {
        let g = shared.lock().unwrap();
        assert!(g.hold && g.final_req == 1);
    }
    assert!(
        ui.stop.final_until.is_some()
            && ui.last[0].as_ref().is_some_and(|r| r.raw.as_ref().is_some_and(|x| x.frame.envelope))
    );
    // the thread: the last frame of the batch in progress, then the newest frame raw, then the answer
    {
        let mut g = shared.lock().unwrap();
        g.queue.push_back(frame(2, true, 10_000_000, pairs.clone()));
        g.queue.push_back(frame(3, false, 10_000_000, raw(2.0)));
        g.final_ack = 1;
    }
    steps(&mut ui, 2);
    assert!(ui.stop.final_until.is_none());
    let shown = ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| (r.frame.seq, r.frame.envelope));
    assert_eq!(shown, Some((3, false)), "the final raw frame is the record shown");
    let avg = ui.meas(0, Meas::Vavg);
    assert!((avg - 0.5).abs() < 0.03, "mean of the record shown: {}", avg);
    assert_eq!(ui.m.status, TrigStatus::Stop);
    // frames after it stay unseen in STOP
    shared.lock().unwrap().queue.push_back(frame(4, false, 10_000_000, raw(4.0)));
    steps(&mut ui, 2);
    assert_eq!(ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.seq), Some(3));
    assert!(shared.lock().unwrap().hold);
    // RUN: armed again
    ui.m.run = RunState::Run;
    steps(&mut ui, 1);
    assert!(!shared.lock().unwrap().hold);
    // no answer: the STOP ends after STOP_FINAL_WAIT anyway
    shared.lock().unwrap().queue.clear();
    shared.lock().unwrap().queue.push_back(frame(5, true, 10_000_000, pairs.clone()));
    steps(&mut ui, 2);
    ui.m.run = RunState::Stop;
    steps(&mut ui, 2);
    assert!(ui.stop.final_until.is_some());
    steps(&mut ui, (STOP_FINAL_WAIT / 0.02) as usize + 2);
    assert!(ui.stop.final_until.is_none() && ui.m.status == TrigStatus::Stop);
    // a shallow record: STOP holds the thread at once and waits for its last record as well (#24), which the thread
    // answers without a raw read
    ui.m.run = RunState::Run;
    steps(&mut ui, 1);
    shared.lock().unwrap().queue.push_back(frame(6, false, 100_000, raw(1.0)));
    steps(&mut ui, 2);
    ui.m.run = RunState::Stop;
    steps(&mut ui, 1);
    assert!(ui.stop.final_until.is_some() && shared.lock().unwrap().hold && shared.lock().unwrap().final_req == 3);
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    steps(&mut ui, 1);
    assert!(ui.stop.final_until.is_none() && ui.m.status == TrigStatus::Stop);
    crate::deepmeas::force(None);
}

// Break it catches (docs/fork/stop-exact.md): after the final raw frame of a deep record the view read again in
// STOP (`stop_replay`, min/max pairs of the whole record) replaced the record measured, so Mean, RMS, Std dev and
// AC RMS went to NaN one step after the STOP; a view counted in the statistics; a raw window read for a view far
// zoomed in not measured; the raw record of the STOP not measured again once the view is pairs again
#[test]
fn stop_measures_the_final_raw_frame_while_the_views_are_drawn_from_pairs() {
    use super::*;
    crate::deepmeas::force(Some(true));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.run = RunState::Run;
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    let ch1 = WaveId::Ch(0);
    let kinds = [Meas::Vavg, Meas::Vrms, Meas::StdDev, Meas::VrmsAc, Meas::Vmax];
    ui.m.meas = kinds.iter().map(|&k| (k, ch1)).collect();
    ui.m.meas2.clear();
    ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 1e-3).abs() < 1e-9).unwrap();
    let window = ui.m.time_per_div() as f64 * HDIV as f64;
    let n = 40_000usize;
    let frame = |seq: u64, envelope: bool, v: Vec<f32>| crate::board::Frame {
        seq,
        dt: window * 1.2 / n as f64,
        pre: n / 2,
        ch: [v, Vec::new(), Vec::new(), Vec::new()],
        envelope,
        acq: (1e9, 10_000_000),
        ..Default::default()
    };
    // what the thread answers for a view in STOP: the stored record read again, trigger at the point given
    let view = |seq: u64, envelope: bool, v: Vec<f32>| crate::board::Frame {
        fixed_ti: Some((n / 2) as f64),
        ..frame(seq, envelope, v)
    };
    // a square of a quarter duty, 2 V high: mean 0.5, RMS 1, std dev and AC RMS sqrt(0.75)
    let raw: Vec<f32> = (0..n).map(|i| if (i / 50) % 4 == 0 { 2.0 } else { 0.0 }).collect();
    let raw_head = raw[..200].to_vec();
    let pairs: Vec<f32> = (0..n).map(|i| if i % 2 == 0 { 0.0 } else { 2.0 }).collect();
    let steps = |ui: &mut Ui, k: usize| {
        for _ in 0..k {
            ui.step(0.02);
        }
    };
    let check = |ui: &Ui, what: &str| {
        let sd = 0.75f64.sqrt();
        for (k, want) in kinds.into_iter().zip([0.5, 1.0, sd, sd, 2.0]) {
            let v = ui.meas(0, k);
            assert!((v - want).abs() < 0.03, "{}: {:?} {} instead of {}", what, k, v, want);
        }
    };
    shared.lock().unwrap().queue.push_back(frame(1, true, pairs.clone()));
    steps(&mut ui, 3);
    ui.m.run = RunState::Stop;
    steps(&mut ui, 2);
    {
        let mut g = shared.lock().unwrap();
        g.queue.push_back(frame(2, false, raw.clone()));
        g.final_ack = 1;
    }
    steps(&mut ui, 2);
    assert!(ui.stop.final_until.is_none());
    check(&ui, "the final raw frame");
    let counted = ui.results.rows[0].n;
    assert!(counted > 0);
    // the view of the STOP read again as pairs: drawn, while the raw frame stays the record measured
    steps(&mut ui, 1);
    assert!(shared.lock().unwrap().stop_view.is_some(), "the UI asks for the view read again");
    assert!(shared.lock().unwrap().keep_replay(view(3, true, pairs.clone())));
    steps(&mut ui, 2);
    check(&ui, "the view read as pairs");
    assert_eq!(ui.results.rows[0].n, counted, "the view counted in the statistics");
    let measured = |ui: &Ui| ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.seq);
    let drawn = |ui: &Ui| ui.stop_picture().and_then(|r| r.raw.as_ref()).map(|r| (r.frame.seq, r.frame.envelope));
    assert_eq!(measured(&ui), Some(2));
    assert_eq!(drawn(&ui), Some((3, true)), "the pairs read for the view are drawn");
    // `:WAVeform` NORMal reads that picture, RAW the raw frame of the STOP (#552: NORMal gave the raw window)
    let pic = ui.stop_picture().map(|r| r.ch[0].clone()).unwrap();
    let norm = ui.channel_page(0, false, 1, 0).map(|(v, _, _)| v).unwrap();
    let finite = |v: &[f32]| v.iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect::<Vec<_>>();
    assert_eq!(norm, finite(&pic), "NORMal reads the picture drawn, not the record measured");
    let raw = ui.channel_page(0, true, 1, 0).map(|(v, _, _)| v).unwrap();
    assert_eq!(raw.len(), n, "RAW reads the raw frame of the STOP");
    assert_eq!(raw[..200], raw_head[..], "RAW: its samples");
    // zoomed in and out (a new time base clears the statistics, as any setting): the screen part of the raw frame
    for d in [-1, 1] {
        ui.adjust(Item::HScale, d);
        steps(&mut ui, 1);
        assert!(shared.lock().unwrap().keep_replay(view(4, true, pairs.clone())));
        steps(&mut ui, 2);
        check(&ui, "a new view read as pairs");
        assert!(ui.results.rows.iter().all(|s| s.n == 0), "the record of the STOP counted for the view");
        assert_eq!(measured(&ui), Some(2));
        assert_eq!(drawn(&ui), Some((4, true)));
    }
    // far zoomed in the thread reads every sample of the view: that window is the record measured, as before
    ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 10e-6).abs() < 1e-11).unwrap();
    steps(&mut ui, 1);
    assert!(shared.lock().unwrap().keep_replay(view(5, false, vec![3.0; n])));
    steps(&mut ui, 2);
    assert_eq!(measured(&ui), Some(5));
    assert_eq!(drawn(&ui), None, "the raw window is drawn as the record shown");
    let raw = ui.channel_page(0, true, 1, 0).unwrap().0;
    assert_eq!(raw.len(), n, "RAW retains the accepted capture across a far raw view");
    assert_eq!(raw[..200], raw_head[..]);
    ui.m.meas_full_record = true;
    ui.measure_last();
    assert!((ui.meas(0, Meas::Vavg) - 0.5).abs() < 1e-3, "full-record measurement uses the accepted capture");
    ui.m.meas_full_record = false;
    ui.measure_last();

    assert!((ui.meas(0, Meas::Vavg) - 3.0).abs() < 1e-3, "mean of the raw window {}", ui.meas(0, Meas::Vavg));
    // zoomed out again: pairs, measured from the raw frame of the STOP again
    ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 1e-3).abs() < 1e-9).unwrap();
    steps(&mut ui, 1);
    assert!(shared.lock().unwrap().keep_replay(view(6, true, pairs.clone())));
    steps(&mut ui, 2);
    assert_eq!((measured(&ui), drawn(&ui)), (Some(2), Some((6, true))));
    check(&ui, "pairs after the raw window");
    assert!(ui.results.rows.iter().all(|s| s.n == 0));
    // RUN: the record of the STOP is let go
    ui.m.run = RunState::Run;
    shared.lock().unwrap().queue.push_back(frame(7, true, pairs.clone()));
    steps(&mut ui, 2);
    assert!(ui.stop.raw.is_none() && ui.stop_picture().is_none());
    crate::deepmeas::force(None);
}

// Break it catches: the stored record read again in STOP (`stop_replay`) counted as a new record in the statistics,
// the trend and the catalog, once at the STOP and once for every view after it
#[test]
fn stop_reads_the_record_again_without_counting_it() {
    use super::*;
    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    ui.m.trig_level = 0.0;
    ui.m.ch[0].offset = 0.0;
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    ui.m.meas = vec![(Meas::Vmax, WaveId::Ch(0))];
    ui.m.meas2.clear();
    let (n, dt) = (12_500usize, 0.8e-9);
    let frame = |seq: u64, top: f32| {
        let v: Vec<f32> = (0..n).map(|k| if (k + n / 2) % 1000 < 200 { top } else { -1.0 }).collect();
        let ch = [v, Vec::new(), Vec::new(), Vec::new()];
        crate::board::Frame { seq, dt, pre: n / 2, ch, acq: (1.0 / dt, n), ..Default::default() }
    };
    shared.lock().unwrap().queue.push_back(frame(1, 1.0));
    ui.step(0.05);
    assert_eq!(ui.results.rows[0].n, 1);
    let seq = |ui: &Ui| ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.seq);
    ui.m.run = RunState::Stop;
    ui.step(0.05);
    // the STOP waits for the thread's last record (#24); the thread holds and answers
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    ui.step(0.05);
    ui.step(0.05);
    // the record of the STOP holds the whole acquisition: nothing is read again, it stays as it is (#24: read again,
    // the view was a record of another length and origin, which replaced it between two queries of a client)
    assert!(shared.lock().unwrap().stop_view.is_none(), "the whole record of the STOP read again");
    assert_eq!(seq(&ui), Some(1));
    assert_eq!(ui.results.rows[0].n, 1, "the record of the STOP counted again");
    // a new view: the statistics start over, the record of the STOP is drawn and measured for it from its own
    // samples, not counted
    for k in [1, -1] {
        ui.adjust(Item::HScale, k);
        ui.step(0.05);
        ui.step(0.05);
        assert!(shared.lock().unwrap().stop_view.is_none(), "the whole record of the STOP read again for a view");
        assert_eq!(seq(&ui), Some(1));
        assert!((ui.meas(0, Meas::Vmax) - 1.0).abs() < 1e-3, "Vmax {}", ui.meas(0, Meas::Vmax));
        assert!(ui.results.rows.iter().all(|s| s.n == 0), "the record of the STOP counted for the view");
    }
    crate::deepmeas::force(None);
}

// Break it catches: Clear in STOP releasing the hold (the hold asked for a record shown): the thread armed while
// stopped, overwrote the stored record and filled the queue, which the next RUN took; a source started in STOP
// without its first record
#[test]
fn clear_in_stop_keeps_the_hardware_held() {
    use super::*;
    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    let (n, dt) = (12_500usize, 0.8e-9);
    let frame = |seq: u64| {
        let ch = [vec![0.5; n], Vec::new(), Vec::new(), Vec::new()];
        crate::board::Frame { seq, dt, pre: n / 2, ch, acq: (1.0 / dt, n), ..Default::default() }
    };
    // started in STOP: not held until the first record is here
    ui.m.run = RunState::Stop;
    ui.step(0.05);
    assert!(!shared.lock().unwrap().hold, "a source started in STOP gets its first record");
    shared.lock().unwrap().queue.push_back(frame(1));
    ui.step(0.05);
    ui.step(0.05);
    assert!(ui.last[0].is_some() && shared.lock().unwrap().hold);
    ui.stop.final_until = Some(ui.now + STOP_FINAL_WAIT);
    let old_stamp = ui.m.hw_stamp;
    ui.clear_display();
    assert_ne!(ui.m.hw_stamp, old_stamp);
    // A final raw read that started before CLEAR finishes after it.
    shared.lock().unwrap().queue.push_back(crate::board::Frame { stamp: old_stamp, ..frame(2) });
    assert!(ui.channel_page(0, true, 1, 0).is_none(), "Clear must discard the accepted STOP capture immediately");
    for _ in 0..3 {
        ui.step(0.05);
    }
    assert!(ui.last[0].is_none() && shared.lock().unwrap().hold, "Clear in STOP released the hardware");
    ui.m.run = RunState::Run;
    ui.step(0.05);
    assert!(!shared.lock().unwrap().hold);
    crate::deepmeas::force(None);
}

// Break it catches: RUN after STOP taking a frame queued before the RUN (the batch in progress at the STOP) as the
// first record of the run, before the thread dropped the queue on its next pass
#[test]
fn run_after_stop_takes_no_frame_from_before() {
    use super::*;
    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    let (n, dt) = (12_500usize, 0.8e-9);
    let frame = |seq: u64| {
        let ch = [vec![0.5; n], Vec::new(), Vec::new(), Vec::new()];
        crate::board::Frame { seq, dt, pre: n / 2, ch, acq: (1.0 / dt, n), ..Default::default() }
    };
    let seq = |ui: &Ui| ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.seq);
    shared.lock().unwrap().queue.push_back(frame(1));
    ui.step(0.05);
    ui.m.run = RunState::Stop;
    ui.step(0.05);
    assert!(shared.lock().unwrap().hold);
    // the batch in progress at the STOP is read and queued: until the thread holds it is taken, the record of the
    // STOP, the one the thread reads again for the views (#24)
    shared.lock().unwrap().queue.push_back(frame(2));
    ui.step(0.05);
    assert_eq!(seq(&ui), Some(2));
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    ui.step(0.05);
    // held: a frame queued after that is no record of the STOP
    shared.lock().unwrap().queue.push_back(frame(3));
    ui.step(0.05);
    assert_eq!(seq(&ui), Some(2));
    ui.m.run = RunState::Run;
    ui.step(0.05);
    assert_eq!(seq(&ui), Some(2), "a frame acquired before the RUN became the first record of the run");
    // what the thread acquires after the RUN, under the identity the RUN published, is taken
    let run = ui.m.hw_stamp;
    shared.lock().unwrap().queue.push_back(crate::board::Frame { stamp: run, ..frame(4) });
    ui.step(0.05);
    assert_eq!(seq(&ui), Some(4));
    crate::deepmeas::force(None);
}

// Break it catches (#24): `*OPC?` after `:STOP` answered before the record of the STOP was in place, so a client's
// next queries read the last running record and then the record of the STOP; a RUN while it waits completing it
#[test]
fn opc_after_stop_waits_for_the_record_of_the_stop() {
    use super::scpi_operations::OperationState;
    use super::*;
    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    let (n, dt) = (12_500usize, 0.8e-9);
    let frame = |seq: u64| {
        let ch = [vec![0.5; n], Vec::new(), Vec::new(), Vec::new()];
        crate::board::Frame { seq, dt, pre: n / 2, ch, acq: (1.0 / dt, n), ..Default::default() }
    };
    let ack = || {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    };
    shared.lock().unwrap().queue.push_back(frame(1));
    ui.step(0.05);
    assert_eq!(ui.scpi_operations().state(&ui), OperationState::Complete, "nothing to wait for while running");
    // `:STOP;*OPC?` in one line: the fence is taken before the step has seen the STOP
    ui.m.run = RunState::Stop;
    let fence = ui.scpi_operations();
    assert_eq!(fence.state(&ui), OperationState::Pending);
    ui.step(0.05);
    shared.lock().unwrap().queue.push_back(frame(2));
    ui.step(0.05);
    assert_eq!(fence.state(&ui), OperationState::Pending, "answered before the thread held");
    ack();
    ui.step(0.05);
    assert_eq!(fence.state(&ui), OperationState::Complete);
    assert_eq!(ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.seq), Some(2));
    // a STOP already settled: nothing to wait for
    assert_eq!(ui.scpi_operations().state(&ui), OperationState::Complete);
    // RUN while a STOP waits: the fence is cancelled, not completed
    ui.m.run = RunState::Run;
    ui.step(0.05);
    shared.lock().unwrap().queue.push_back(frame(3));
    ui.step(0.05);
    ui.m.run = RunState::Stop;
    let fence = ui.scpi_operations();
    ui.step(0.05);
    ui.m.run = RunState::Run;
    ui.step(0.05);
    assert_eq!(fence.state(&ui), OperationState::Cancelled);
    // the thread never answers: after the time limit the STOP stands, but a waiting `*OPC?` is cancelled, not told 1
    shared.lock().unwrap().queue.push_back(frame(4));
    ui.step(0.05);
    ui.m.run = RunState::Stop;
    let fence = ui.scpi_operations();
    for _ in 0..(STOP_FINAL_WAIT / 0.05) as usize + 2 {
        ui.step(0.05);
    }
    assert!(ui.stop.final_until.is_none());
    assert_eq!(fence.state(&ui), OperationState::Cancelled);
    crate::deepmeas::force(None);
}

// Break it catches: the Default key (`*RST`) set the hardware session's stamp back to 0. The next SINGLE counted it up
// to a stamp the acquisition thread had already finished a SINGLE with, so it armed nothing and the SINGLE never ended
// (unit 2026-11-20, the second `*RST` in one oos-ui process)
#[test]
fn default_keeps_the_stamps_of_the_hardware_session() {
    use super::*;
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let (n, dt) = (12_500usize, 0.8e-9);
    // the stamps of the SINGLEs the thread finished: it arms nothing for a SINGLE whose stamp is one of them
    // (`single_wants_more` in board/dho/hw/settings.rs), so such a SINGLE gets no frame and never ends
    let mut done: Vec<u64> = Vec::new();
    let mut single = |ui: &mut Ui| {
        ui.m.trig_mode = TrigMode::Single;
        ui.m.run = RunState::Run;
        ui.step(0.05);
        let stamp = ui.m.hw_stamp;
        if !done.contains(&stamp) {
            let ch = [vec![0.5; n], Vec::new(), Vec::new(), Vec::new()];
            let f =
                crate::board::Frame { seq: stamp, stamp, dt, pre: n / 2, ch, acq: (1.0 / dt, n), ..Default::default() };
            shared.lock().unwrap().queue.push_back(f);
            done.push(stamp);
        }
        ui.step(0.05);
        ui.step(0.05);
        let seq = ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).map(|r| r.frame.seq);
        let ended = ui.m.run == RunState::Stop && seq == Some(stamp);
        ui.m.trig_mode = TrigMode::Auto;
        ui.m.run = RunState::Stop;
        ui.step(0.05);
        ended
    };
    assert!(single(&mut ui) && single(&mut ui), "SINGLE with its own frame");
    let clear = ui.m.hw_avg_clear;
    ui.key(crate::ui::key::DEFAULT);
    assert!(ui.m.hw_avg_clear >= clear, "the average count went back");
    assert!(single(&mut ui), "the SINGLE after Default never ended");
}

#[test]
fn raw_fallback_and_no_trigger_run_retain_the_accepted_envelope_capture() {
    use super::*;
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let frame = |seq, envelope, value| crate::board::Frame {
        seq,
        envelope,
        dt: 1e-9,
        pre: 500,
        ch: [vec![value; 1000], Vec::new(), Vec::new(), Vec::new()],
        acq: (1e9, 10_000_000),
        ..Default::default()
    };
    let capture = crate::wave::hw_record(&ui.m, frame(1, true, 0.5));
    let expected: Vec<f32> = capture.ch[0].iter().map(|v| if v.is_finite() { *v } else { 0.0 }).collect();
    ui.stop.raw = Some(capture);
    ui.last[0] = Some(crate::wave::hw_record(&ui.m, frame(2, false, 3.0)));
    ui.m.run = RunState::Stop;
    assert_eq!(ui.channel_page(0, true, 1, 0).unwrap().0, expected);
    ui.m.run = RunState::Run;
    ui.step(0.01);
    assert_eq!(ui.last[0].as_ref().unwrap().raw.as_ref().unwrap().frame.seq, 1);
    assert!(ui.stop.raw.is_none());
    assert!(shared.lock().unwrap().queue.is_empty());
}

/// The origin of STOP's read again in the probes below: the record the screen saw, one the queue left out (an obsolete
/// view) before the screen saw it, or none (the batch gave its newest no number).
#[derive(Clone, Copy)]
enum Origin {
    Seen,
    LeftOut,
    Absent,
}

/// Records while running (1, and 2 as `origin` says), STOP's read again of record 2 (its own number 3), record 4 after
/// RUN, through the frame loop without the deposit workers (draw-pipeline plan, step 2a). Per delivery: the screen's
/// share of `used`, the balance of what the test acquired against used, left out by the queue and still queued, and
/// what the step's picture showed.
fn stop_reread_probe(origin: Origin) -> Vec<(u64, bool, Option<crate::stages::Picture>)> {
    use super::*;
    let _out = crate::drawpipe::keep_out();
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let wave = (0..4096).map(|i| ((i as f32 - 2048.0) / 300.0).sin()).collect();
    let f = crate::board::Frame { dt: 1e-9, pre: 2048, ch: [wave, vec![], vec![], vec![]], ..Default::default() };
    let mut acquired = 0;
    let mut out = Vec::new();
    for run in [true, false, true] {
        ui.m.run = if run { RunState::Run } else { RunState::Stop };
        ui.step(0.02);
        let mut hw = crate::board::lock(&shared);
        let stamp = ui.m.hw_stamp;
        let frame = |seq, stamp| crate::board::Frame { seq, stamp, ..f.clone() };
        if !run {
            let known = !matches!(origin, Origin::Absent);
            hw.queue.push_back(crate::board::Frame { reread: true, origin: known.then_some(2), ..frame(3, stamp) });
            hw.final_ack = hw.final_req;
        } else if acquired == 0 {
            hw.queue.push_back(frame(1, stamp));
            match origin {
                Origin::Seen => hw.queue.push_back(frame(2, stamp)),
                // of settings the screen has left: counted an obsolete view when the screen takes from the queue
                Origin::LeftOut => hw.queue.push_back(frame(2, stamp.wrapping_sub(1))),
                Origin::Absent => {}
            }
        } else {
            hw.queue.push_back(frame(4, stamp));
        }
        acquired += hw.queued();
        drop(hw);
        ui.step(0.02);
        assert!(run || ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).is_some_and(|r| r.frame.reread));
        let hw = crate::board::lock(&shared);
        let balanced = acquired == ui.counts.used + hw.dropped + hw.queued();
        out.push((ui.counts.used, balanced, ui.counts.picture));
    }
    out
}

// Break it catches: STOP's read again counted used, of a record the screen saw, of one the queue left out before the
// screen saw it (used and left out both), or without the number of its record; a step that shows only the read again
// classed as a new picture (`:SYSTem:PIPeline:PICTures?`).
#[test]
fn a_stop_read_again_earns_no_use_whatever_its_origin() {
    use crate::stages::Picture::{New, NoBatch};
    for (origin, used) in [(Origin::Seen, [2, 2, 3]), (Origin::LeftOut, [1, 1, 2]), (Origin::Absent, [1, 1, 2])] {
        let got = stop_reread_probe(origin);
        let want: Vec<_> = used.iter().zip([New, NoBatch, New]).map(|(&u, p)| (u, true, Some(p))).collect();
        assert_eq!(got, want, "origin {}", ["seen", "left out", "absent"][origin as usize]);
    }
}

// Break it catches: an AC trigger that moved the record to a crossing of the software level far from the hardware
// point (trigger.md 7), which STOP then kept as the origin of the record shown and of every view after it
#[test]
fn stop_keeps_the_hardware_point_of_an_ac_record_without_a_near_edge() {
    use super::*;
    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    (ui.m.trig_level, ui.m.trig_coup, ui.m.ch[0].offset) = (0.0, TrigCoup::Ac, 0.0);
    for c in 1..NCH {
        ui.m.ch[c].on = false;
    }
    // the only rising crossing of the frame's mean 2000 samples after the hardware point, beyond the near window
    let (n, dt) = (12_500usize, 0.8e-9);
    let v: Vec<f32> = (0..n).map(|k| if k >= n / 2 + 2000 { 1.0 } else { -1.0 }).collect();
    let ch = [v, Vec::new(), Vec::new(), Vec::new()];
    let f = crate::board::Frame { seq: 1, dt, pre: n / 2, ch, acq: (1.0 / dt, n), ..Default::default() };
    shared.lock().unwrap().queue.push_back(f);
    ui.step(0.05);
    // the record's origin as a sample of its frame, and the frame's number
    let origin = |ui: &Ui| {
        let r = ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).expect("a record of samples");
        (r.frame.seq, r.i0 as f64 - r.t0 / r.frame.dt)
    };
    let at_pre = |ui: &Ui, what: &str| {
        let (seq, ti) = origin(ui);
        assert!(seq == 1 && (ti - (n / 2) as f64).abs() < 1e-6, "{what}: origin {ti} of record {seq}");
    };
    at_pre(&ui, "RUN");
    ui.m.run = RunState::Stop;
    ui.step(0.05);
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    ui.step(0.05);
    ui.step(0.05);
    at_pre(&ui, "STOP");
    assert_eq!(ui.stop.ti_off, Some(0.0));
    // a new view of the record of the STOP keeps it
    ui.adjust(Item::HScale, -1);
    ui.step(0.05);
    ui.step(0.05);
    at_pre(&ui, "a new view");
    crate::deepmeas::force(None);
}

// Break it catches: a view of a deep record the thread reads again in STOP (`hw::stop`, `Frame::fixed_ti` at the
// hardware point) drawn without the software offset of the record shown at the STOP (`stop.ti_off`), so the edge of the
// last RUN picture jumps in the zoom of the same event; or a near-only frame (trigger.md 7) whose only crossing lies
// far from the hardware point moved there in STOP after RUN kept the point.
#[test]
fn a_stop_view_read_again_keeps_the_trigger_of_the_last_run_picture() {
    use super::*;
    crate::deepmeas::force(Some(false));
    // the rising step after the hardware point: 40 samples, inside the near window; 2000, outside it
    for (after, mode) in [(40usize, TrigMode::Auto), (2000, TrigMode::Normal)] {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.tscale = tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
        (ui.m.trig_level, ui.m.trig_mode, ui.m.ch[0].offset) = (0.0, mode, 0.0);
        for c in 1..NCH {
            ui.m.ch[c].on = false;
        }
        let step_at = |n: usize, k: usize| -> Vec<f32> { (0..n).map(|i| if i >= k { 1.0 } else { -1.0 }).collect() };
        // a full-rate frame of a record ten times as deep: STOP reads its views again from the ring
        let (n, dt) = (12_500usize, 0.8e-9);
        let deep = (1.0 / dt, 10 * n);
        let ch = [step_at(n, n / 2 + after), Vec::new(), Vec::new(), Vec::new()];
        let run = crate::board::Frame { seq: 1, dt, pre: n / 2, ch, acq: deep, full_rate: true, ..Default::default() };
        shared.lock().unwrap().queue.push_back(run);
        ui.step(0.05);
        // the trigger of the record shown as a sample of its frame, and the frame's number
        let origin = |ui: &Ui| {
            let r = ui.last[0].as_ref().and_then(|r| r.raw.as_ref()).expect("a record of samples");
            (r.frame.seq, r.i0 as f64 - r.t0 / r.frame.dt)
        };
        let (seq, ti) = origin(&ui);
        let moved = ti - (n / 2) as f64;
        assert_eq!(seq, 1, "after {after}: the RUN record");
        match after {
            40 => assert!((moved - 40.0).abs() <= 1.0, "a near edge is taken: {moved} samples after the point"),
            _ => assert!(moved.abs() < 1e-6, "a far crossing leaves the point: moved {moved}"),
        }
        ui.m.run = RunState::Stop;
        ui.step(0.05);
        {
            let mut g = shared.lock().unwrap();
            g.final_ack = g.final_req;
        }
        ui.step(0.05);
        ui.step(0.05);
        assert_eq!(ui.stop.ti_off.map(|o| (o / dt * 1e6).round() / 1e6), Some((moved * 1e6).round() / 1e6));
        // zoomed in: the thread reads the part of the record around the event again, its trigger at the hardware point
        ui.adjust(Item::HScale, -1);
        ui.step(0.05);
        assert!(shared.lock().unwrap().stop_view.is_some(), "after {after}: the UI asks for the view read again");
        let (m, at) = (6000usize, 3000usize);
        let ch = [step_at(m, at + after), Vec::new(), Vec::new(), Vec::new()];
        let view = crate::board::Frame {
            seq: 2,
            dt,
            pre: at,
            fixed_ti: Some(at as f64),
            ch,
            acq: deep,
            full_rate: true,
            ..Default::default()
        };
        assert!(shared.lock().unwrap().keep_replay(view));
        ui.step(0.05);
        ui.step(0.05);
        let (seq, ti) = origin(&ui);
        assert_eq!(seq, 2, "after {after}: the view read again is shown");
        let got = ti - at as f64;
        assert!((got - moved).abs() < 1e-6, "after {after}: STOP view {got} samples from the point, RUN {moved}");
    }
    crate::deepmeas::force(None);
}

// Break it catches: a start edge that leaves the history or a hardware segment selected when segmented recording is
// off (the next STOP then refuses the final raw frame), that discards the history records then, or that keeps the raw
// frame of a record shown from playback, so that a STOP before a record of this run asks the hardware for a final
// frame on behalf of the record played. A history record has no raw frame, a hardware segment's has one.
#[test]
fn starting_without_segments_leaves_playback_and_stop_takes_no_final_frame_of_it() {
    use super::*;
    // the screen's own frame loop, as on the host: the deposit workers of another test must not take the records
    let _out = crate::drawpipe::keep_out();
    let frame = |seq: u64| crate::board::Frame {
        seq,
        dt: 1e-9,
        pre: 500,
        ch: [vec![0.5; 1000], Vec::new(), Vec::new(), Vec::new()],
        acq: (1e9, 1000),
        ..Default::default()
    };
    for mode in [TrigMode::Auto, TrigMode::Single] {
        let shared: crate::board::HwShared = Default::default();
        let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        ui.m.segments = 0;
        ui.m.run = RunState::Run;
        shared.lock().unwrap().queue.push_back(frame(1));
        ui.step(0.02);
        ui.history_step(-1);
        ui.step(0.02);
        assert!(ui.history.pos.is_some());
        // a hardware segment shown as an earlier recording left it: selected, with its view, stamps and raw frame
        (ui.seg.pos, ui.seg.view, ui.seg.times) = (Some(3), Some(Default::default()), vec![Some(0.0)]);
        let raw = crate::wave::Raw { frame: std::sync::Arc::new(frame(9)), i0: 0, i1: 8, t0: 0.0, conditioned: true };
        ui.last[0].as_mut().unwrap().raw = Some(raw);
        let n = ui.history.recs.len();
        assert!(n > 0);
        ui.m.trig_mode = mode;
        ui.m.run = RunState::Run;
        ui.step(0.02);
        assert!(ui.history.pos.is_none() && ui.seg.pos.is_none(), "{mode:?}");
        assert!(ui.seg.view.is_none() && ui.seg.times.is_empty(), "{mode:?}");
        assert_eq!((ui.history.recs.len(), shared.lock().unwrap().seg.run), (n, 0), "{mode:?}");
        // the record shown is still the one played, now without a raw frame: STOP has no frame of this run to finish
        assert!(ui.last[0].as_ref().is_some_and(|r| r.raw.is_none()), "{mode:?}");
        assert!(!ui.stop_wants_final(), "{mode:?}");
    }
}
