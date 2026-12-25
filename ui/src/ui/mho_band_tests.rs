// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900 own path's 20 MHz hold at 1 GSa/s on the screen (G-ACQ-59): the menu's pick of the limit it shows, and
//! a recall of the same set-up during a Single. The board's own tests are in `board/mho/mod.rs`, the autoset's end in
//! `autoset.rs`.

use super::scpi_operations::OperationState;
use super::*;
use crate::board::HwShared;
use crate::model::{BW_20M, BW_AUTO, BW_FULL};
use crate::scpi::{Program, Scpi};

/// The screen of an own start on CH`channel + 1` alone (`board::mho::test_own_hold`), at 1 us/div and 10k points
/// (1 GSa/s) in NORMAL, every input asking for Auto, after one step: the hold is on and the request published.
pub(super) fn screen(channel: usize) -> (Ui, HwShared, Scpi, Canvas) {
    crate::board::mho::test_own_seeded();
    crate::board::mho::test_own_hold(1 << channel, channel);
    let shared: HwShared = Default::default();
    {
        let mut g = shared.lock().unwrap();
        g.mho_raw.own = true;
        g.mho_raw.owner = crate::board::mho::retained::Owner::Ready;
    }
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    for (c, k) in ui.m.ch.iter_mut().enumerate() {
        (k.on, k.bw) = (c == channel, BW_AUTO);
    }
    ui.m.set_trigger_wave(WaveId::Ch(channel), false);
    ui.m.trig_level = 0.0;
    ui.m.tscale = tscales().iter().position(|&t| t == 1e-6).unwrap();
    ui.m.mdepth = mdepths().iter().position(|d| d.1 == 10_000).unwrap();
    ui.m.set_sweep(TrigMode::Normal);
    ui.m.run = RunState::Run;
    let (scpi, _, cv) = testkit::scpi_session();
    ui.step(0.02);
    assert!(ui.m.bw_held, "CH{}: 1 GSa/s", channel + 1);
    assert_eq!(published_mhz(&shared), 20);
    (ui, shared, scpi, cv)
}

/// The bandwidth limit of the published request's input, in MHz (0: full).
pub(super) fn published_mhz(shared: &HwShared) -> u32 {
    shared.lock().unwrap().want.as_ref().unwrap().chans[0].vertical.bw_mhz
}

#[test]
fn restored_segments_start_fresh_on_a_panel_single() {
    use crate::board::mho::test_own_memory;
    let (mut ui, shared, mut scpi, cv) = screen(0);
    test_own_memory(Some([10_000; 3]));
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:MDEP 10M;:ACQ:TYPE AVER;:ACQ:SEGM 10");
    ui.step(0.02);
    assert_eq!((ui.m.acq, ui.m.segments), (AcqMode::Average, 0));
    let entry = || super::records::HistoryEntry::new(Ui::blank_record(), None);
    ui.history.recs.push_back(entry());
    ui.seg.n = 1;
    test_own_memory(None);
    ui.panel_key(key::SINGLE);
    let receipt = ui.scpi_operations();
    let stamp = ui.m.hw_stamp;
    let clear = ui.m.hw_avg_clear;
    ui.step(0.02);
    assert_eq!((ui.m.acq, ui.m.segments), (AcqMode::Normal, 10));
    assert!(ui.history.recs.is_empty());
    assert_eq!(ui.seg.n, 0);
    let revision = shared.lock().unwrap().mho_raw.revision;
    ui.history.recs.push_back(entry());
    ui.seg.n = 1;
    for _ in 0..2 {
        assert_eq!(receipt.state(&ui), OperationState::Pending);
        assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), (stamp + 1, clear + 1));
        assert_eq!((ui.history.recs.len(), ui.seg.n), (1, 1));
        assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
        assert_eq!(shared.lock().unwrap().stamp, stamp + 1);
        ui.step(0.02);
    }
}

#[test]
fn pending_depth_queries_share_the_mode_projection_without_publishing() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:MDEP 10M;:ACQ:SEGM 10;:ACQ:AVER:HARD OFF;:ACQ:TYPE AVER");
    ui.step(0.02);
    assert_eq!((ui.m.acq, ui.m.segments, ui.m.avg_hw), (AcqMode::Normal, 10, false));
    ui.select_option(Item::AcqDepth, "10k");
    ui.results.rows.push(Default::default());
    let before = ui.m.clone();
    let requests = ui.requests.clone();
    let publication = || {
        let g = shared.lock().unwrap();
        (g.stamp, g.mho_raw.revision, g.want.clone())
    };
    let old = publication();
    let query = ":ACQ:TYPE?;:ACQ:SEGM?;:ACQ:AVER:HARD?;:ACQ:SRAT?";
    for _ in 0..2 {
        assert_eq!(testkit::q(&mut scpi, &mut ui, &cv, query), "AVER;0;1;5.000000E+06");
        assert!(ui.m == before);
        assert_eq!(ui.requests, requests);
        assert_eq!(publication(), old);
        assert_eq!(ui.results.rows.len(), 1);
    }
    ui.step(0.02);
    assert_eq!(testkit::q(&mut scpi, &mut ui, &cv, query), "AVER;0;1;5.000000E+06");
    assert_ne!(publication(), old);
}

// Break it catches: a pick of the 20 MHz the menu shows during the hold left as no change, so the request stays Auto
// after it; a pick of another limit lost or applied during the hold.
#[test]
fn a_pick_of_the_limit_shown_at_1_gsas_is_the_request() {
    for i in 0..NCH {
        let (mut ui, shared, ..) = screen(i);
        assert_eq!(ui.value(Item::ChBw(i)), "20 MHz");
        ui.select_option(Item::ChBw(i), "20 MHz");
        assert_eq!((ui.m.ch[i].bw, ui.value(Item::ChBw(i)).as_str()), (BW_20M, "20 MHz"), "CH{}", i + 1);
        ui.step(0.02);
        ui.m.tscale = tscales().iter().position(|&t| t == 2e-6).unwrap();
        ui.step(0.02);
        assert!(!ui.m.bw_held);
        assert_eq!((ui.m.ch[i].bw, published_mhz(&shared)), (BW_20M, 20), "CH{}: kept below 1 GSa/s", i + 1);
        ui.m.tscale = tscales().iter().position(|&t| t == 1e-6).unwrap();
        ui.step(0.02);
        ui.select_option(Item::ChBw(i), "Full");
        ui.step(0.02);
        assert_eq!((ui.m.ch[i].bw, ui.value(Item::ChBw(i)).as_str()), (BW_FULL, "20 MHz"));
        assert_eq!(published_mhz(&shared), 20);
    }
}

#[test]
fn fine_factor_storage_alone_keeps_statistics_and_the_waiting_shot() {
    use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel};
    let (mut ui, shared, mut scpi, cv) = screen(0);
    shared.lock().unwrap().mho_raw.shape = Some(AcquisitionShape::Single(AnalogChannel::from_index(0).unwrap()));
    scpi.exec_line(&mut ui, &cv, ":CHAN1:OFFS 0;:CHAN1:VERN ON;:CHAN1:SCAL 0.05;:SINGLE");
    ui.step(0.02);
    let shot = ui.scpi_operations();
    let mut fence = Program::new("*OPC?");
    assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    ui.results.rows.push(Default::default());
    let stamp = (ui.m.hw_stamp, ui.m.hw_avg_clear);
    let revision = shared.lock().unwrap().mho_raw.revision;
    scpi.exec_line(&mut ui, &cv, ":SYST:SET ch1.vfine=1.00000000001");
    ui.step(0.02);
    assert_eq!(ui.requested().ch[0].vfine, 1.00000000001);
    assert_eq!(ui.m.ch[0].connector_scale(), 0.05);
    assert_eq!(ui.results.rows.len(), 1);
    assert_eq!(shot.state(&ui), OperationState::Pending);
    assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), stamp);
    assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
}

#[test]
fn fine_scale_write_back_keeps_the_waiting_shot_and_the_published_gain() {
    use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel};
    for c in 0..NCH {
        let (mut ui, shared, mut scpi, cv) = screen(c);
        shared.lock().unwrap().mho_raw.shape = Some(AcquisitionShape::Single(AnalogChannel::from_index(c).unwrap()));
        let ch = format!(":CHAN{}", c + 1);
        let line = format!("{ch}:VERN ON;{ch}:SCAL 0.05065;{ch}:PROB 10;:SINGLE");
        scpi.exec_line(&mut ui, &cv, &line);
        ui.step(0.02);
        let shot = ui.scpi_operations();
        let published = || {
            let g = shared.lock().unwrap();
            (g.want.clone(), g.mho_raw.revision)
        };
        let before = published();
        let stamp = (ui.m.hw_stamp, ui.m.hw_avg_clear);
        let text = crate::store::setup_text(&ui.requested());
        let (mut recalled, ..) = screen(c);
        let (m, bad) = recalled.live_setup(&text);
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(m.ch[c].vfine, ui.m.ch[c].vfine);
        let mut fence = Program::new("*OPC?");
        ui.results.rows.push(Default::default());
        // Moving the trace within the same gain row changes the display
        // and clears statistics once. The original acquisition still waits.
        scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL 0.508"));
        ui.step(0.02);
        assert_eq!(ui.m.ch[c].volts_per_div(), 0.508);
        assert!(ui.results.rows.is_empty());
        assert_eq!(published(), before);
        assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), stamp);
        assert_eq!(shot.state(&ui), OperationState::Pending);
        assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
        ui.results.rows.push(Default::default());
        for _ in 0..2 {
            let reply = scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL?"));
            let value = std::str::from_utf8(&reply).unwrap().trim();
            scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL {value}"));
            ui.step(0.02);
            assert_eq!(ui.m.ch[c].volts_per_div(), 0.508);
            assert_eq!(shot.state(&ui), OperationState::Pending);
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
            assert_eq!(published(), before);
            assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), stamp);
            assert_eq!(ui.results.rows.len(), 1);
        }
    }
}

#[test]
fn held_fine_scale_survives_the_slot() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    let dir = std::env::temp_dir().join(format!("oos-fine-slot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    ui.files.dir = dir.clone();
    scpi.exec_line(&mut ui, &cv, ":CHAN1:PROB 1;:CHAN1:VERN ON;:CHAN1:SCAL 100");
    assert_eq!(ui.requested().ch[0].connector_scale(), 100.);
    ui.activate(Item::StoreSaveSetup);
    ui.recall_setup();
    ui.step(0.02);
    assert_eq!(ui.m.ch[0].connector_scale(), 10.);
    assert_eq!(ui.requested().ch[0].connector_scale(), 100.);
    assert_eq!(scpi.exec_line(&mut ui, &cv, ":SYST:GET? ch1.vfine;:CHAN1:SCAL?"), b"10;1.000000E+01");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn grouped_slot_keeps_the_live_comparator_and_single() {
    grouped_slot(false);
}

#[test]
fn grouped_slot_answers_the_effective_source_before_the_step() {
    grouped_slot(true);
}

fn grouped_slot(query: bool) {
    let dir = std::env::temp_dir().join(format!("oos-group-slot-{}-{query}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for mask in (1u32..16).filter(|m| matches!(m.count_ones(), 2 | 3)) {
        for c in (0..4).filter(|i| mask & (1 << i) != 0) {
            let other = mask.trailing_ones() as usize;
            let (mut ui, shared, mut scpi, cv) = screen(c);
            ui.files.dir = dir.clone();
            crate::board::mho::test_own_hold(mask, c);
            ui.step(0.02);
            let n = c + 1;
            let set = format!(
                ":CHAN{n}:PROB 1;:CHAN{n}:SCAL 1;:CHAN{n}:OFFS 0;:TRIG:EDGE:LEV 0.05;\
                 :TRIG:SOUR CHAN{};:TRIG:EDGE:LEV 0.15;:SINGLE",
                other + 1
            );
            scpi.exec_line(&mut ui, &cv, &set);
            ui.step(0.02);
            assert_eq!((ui.m.trig_src, ui.m.trig_level), (c, 0.05));
            let mut fence = Program::new("*OPC?");
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
            let receipt = ui.scpi_operations();
            let stamp = (ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision);
            ui.activate(Item::StoreSaveSetup);
            if query {
                // The live comparator can change independently of the slot.
                scpi.exec_line(&mut ui, &cv, &format!(":TRIG:SOUR CHAN{n};:TRIG:EDGE:LEV 0.1"));
            }
            ui.recall_setup();
            let get = ":SYST:GET? trig_src;:SYST:GET? trig_level";
            assert_eq!(scpi.exec_line(&mut ui, &cv, get), format!("{other};0.15").as_bytes());
            if query {
                let q = ":TRIG:SOUR?;:TRIG:EDGE:SOUR?;:TRIG:PULS:SOUR?;:TRIG:EDGE:LEV?;:TRIG:PULS:LEV?";
                let expected = format!("CHAN{n};CHAN{n};CHAN{n};1.000000E-01;1.000000E-01");
                assert_eq!(scpi.exec_line(&mut ui, &cv, q), expected.as_bytes());
                continue;
            }
            assert_eq!(scpi.exec_line(&mut ui, &cv, ":TRIG:SOUR?"), format!("CHAN{n}").as_bytes());
            ui.step(0.02);
            assert_eq!((ui.m.trig_src, ui.m.trig_level), (c, 0.05));
            assert_eq!(receipt.state(&ui), OperationState::Pending);
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
            assert_eq!(stamp, (ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision));
            let active = (0..4).find(|&i| i != c && mask & (1 << i) != 0).unwrap();
            scpi.exec_line(&mut ui, &cv, &format!(":TRIG:SOUR CHAN{}", active + 1));
            assert_eq!(receipt.state(&ui), OperationState::Cancelled);
            ui.step(0.02);
            let changed = ui.scpi_operations();
            assert_eq!(changed.state(&ui), OperationState::Pending);
            ui.recall_setup();
            assert_eq!(changed.state(&ui), OperationState::Cancelled);
            assert_eq!((ui.m.trig_src, ui.m.trig_level), (c, 0.05));
            crate::board::mho::test_own_hold(mask | (1 << other), c);
            ui.step(0.02);
            assert_eq!((ui.m.trig_src, ui.m.trig_level), (other, 0.15));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn setup_recall_of_held_volts_keeps_the_waiting_single_until_release() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    let dir = std::env::temp_dir().join(format!("oos-held-slot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    ui.files.dir = dir.clone();
    scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.05;:CHAN1:OFFS 0;:TRIG:EDGE:LEV 3;:SINGLE");
    ui.step(0.02);
    let mut fence = Program::new("*OPC?");
    assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    let receipt = ui.scpi_operations();
    let stamp = (ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision);
    ui.results.rows.push(Default::default());
    ui.activate(Item::StoreSaveSetup);
    scpi.exec_line(&mut ui, &cv, ":TRIG:EDGE:LEV 4");
    ui.recall_setup();
    ui.step(0.02);
    assert_eq!((ui.requested().trig_level, ui.m.trig_level), (3., 0.225));
    assert_eq!(receipt.state(&ui), OperationState::Pending);
    assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    assert_eq!(stamp, (ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision));
    assert_eq!(ui.results.rows.len(), 1);
    scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 1");
    assert_eq!(scpi.poll_program(&mut ui, &cv, &mut fence), Some(Vec::new()));
    assert!(ui.results.rows.is_empty());
    assert_eq!(ui.m.trig_level, 3.);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn setup_slot_keeps_precise_requests_and_leaves_stop_in_force() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    let dir = std::env::temp_dir().join(format!("oos-request-slot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    ui.files.dir = dir.clone();
    let set = ":STOP;:CHAN1:PROB 10;:CHAN1:VERN ON;:CHAN1:SCAL 0.5065;:TRIG:HOLD 5.0000000001";
    scpi.exec_line(&mut ui, &cv, set);
    let scale = ui.requested().ch[0].vfine;
    let stamp = (ui.m.hw_stamp, ui.m.hw_avg_clear);
    let revision = shared.lock().unwrap().mho_raw.revision;
    ui.activate(Item::StoreSaveSetup);
    let get = ":SYST:GET? holdoff;:TRIG:HOLD?;:SYST:GET? ch1.vfine;:SYST:ERR?";
    let expected = format!("5.0000000001;9.900000E-01;{scale};0,\"No error\"");
    assert_eq!(scpi.exec_line(&mut ui, &cv, get), expected.as_bytes());
    assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), stamp);
    assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
    scpi.exec_line(&mut ui, &cv, ":CHAN1:PROB 1;:CHAN1:SCAL 1;:TRIG:HOLD 0");
    ui.recall_setup();
    assert_eq!(ui.m.run, RunState::Stop);
    assert_eq!(ui.m.ch[0].probe, 10.);
    assert_eq!(ui.m.ch[0].connector_scale(), 0.05065);
    assert_eq!(scpi.exec_line(&mut ui, &cv, get), expected.as_bytes());
    std::fs::remove_dir_all(dir).unwrap();
}

// Break it catches: a recall of the set-up the screen has, at 1 GSa/s during a Single, taken as a new hold whose
// name counts as a change: the Single armed again, its `*OPC?` cancelled, the request published anew.
#[test]
fn a_recall_of_the_same_setup_at_1_gsas_keeps_a_pending_single() {
    for i in 0..NCH {
        let (mut ui, shared, mut scpi, cv) = screen(i);
        let dir = std::env::temp_dir().join(format!("oos-mho-band-{}-{}", i, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ui.files.dir = dir.clone();
        scpi.exec_line(&mut ui, &cv, ":SINGLE");
        ui.step(0.02);
        std::fs::write(ui.setup_path(), crate::store::setup_text(&ui.m)).unwrap();
        let mut fence = Program::new("*OPC?");
        assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
        let operation = ui.scpi_operations();
        let published = |s: &HwShared| {
            let g = s.lock().unwrap();
            (g.want.clone(), g.mho_raw.revision)
        };
        let (receipt, before) = (ui.ops.single, published(&shared));
        assert!(before.0.as_ref().unwrap().single);
        ui.recall_setup();
        ui.step(0.02);
        ui.step(0.02);
        assert!(ui.m.bw_held);
        assert_eq!(operation.state(&ui), OperationState::Pending, "CH{}", i + 1);
        assert_eq!((ui.ops.single, published(&shared)), (receipt, before), "CH{}", i + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Break it catches: a pick of 20 MHz or Full from the menu or the remote session during a waiting Single at 1 GSa/s,
// which the hold resolves to the 20 MHz the owner already takes, taken as a new Single: the Single armed again, its
// `*OPC?` cancelled, the generation advanced (G-ACQ-62).
#[test]
fn a_band_pick_the_hold_resolves_to_the_same_band_keeps_a_waiting_single() {
    use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel};
    for i in 0..NCH {
        for edit in ["menu 20 MHz", "menu Full", "20M", "FULL"] {
            let case = format!("CH{} {edit}", i + 1);
            let (mut ui, shared, mut scpi, cv) = screen(i);
            // the owner's first look, as it arms
            shared.lock().unwrap().mho_raw.shape =
                Some(AcquisitionShape::Single(AnalogChannel::from_index(i).unwrap()));
            scpi.exec_line(&mut ui, &cv, ":SINGLE");
            ui.step(0.02);
            let mut fence = Program::new("*OPC?");
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none(), "{case}");
            let operation = ui.scpi_operations();
            let published = |s: &HwShared| {
                let g = s.lock().unwrap();
                (g.want.clone(), g.stamp, g.mho_raw.revision)
            };
            let (receipt, before) = (ui.ops.single, published(&shared));
            assert!(before.0.as_ref().unwrap().single, "{case}");
            ui.results.rows.push(Default::default());
            ui.results.rows[0].n = 7;
            match edit {
                "menu 20 MHz" => ui.select_option(Item::ChBw(i), "20 MHz"),
                "menu Full" => ui.select_option(Item::ChBw(i), "Full"),
                band => {
                    scpi.exec_line(&mut ui, &cv, &format!(":CHAN{}:BWL {band}", i + 1));
                }
            }
            assert_ne!(ui.m.ch[i].bw, BW_AUTO, "{case}: the request changed");
            assert_eq!(ui.results.rows[0].n, 7, "{case}: immediately");
            ui.step(0.02);
            assert_eq!(ui.results.rows[0].n, 7, "{case}: after the hold");
            assert!(ui.m.bw_held, "{case}");
            assert_eq!(operation.state(&ui), OperationState::Pending, "{case}");
            assert_eq!((ui.ops.single, published(&shared)), (receipt, before), "{case}");
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none(), "{case}");
        }
    }
}

// A selection outside a one-input start used to restart the Single before
// the board resolved it. Exercise the guard both before and after the step.
#[test]
fn a_held_source_or_channel_key_keeps_the_armed_single() {
    for c in 0..NCH {
        // The fixture remembers the initial level on the first input.
        // Give every selector the same level for this comparison.
        let other = (c + 1) % NCH;
        for edit in ["menu", "key", "command", "setup"] {
            let (mut ui, shared, mut scpi, cv) = screen(c);
            ui.m.trig_kept = Default::default();
            // A substituted source cannot keep a 1 GSa/s record.
            // Keep the channel-only case at the high rate.
            if edit != "key" {
                scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-6");
            }
            scpi.exec_line(&mut ui, &cv, ":SINGLE");
            ui.step(0.02);
            let mut fence = Program::new("*OPC?");
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
            let state =
                |ui: &Ui| (ui.ops.single, ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision);
            let before = state(&ui);
            ui.results.rows.push(Default::default());
            ui.results.rows[0].n = 7;
            match edit {
                "menu" => ui.adjust(Item::TrigSrc, 1),
                "key" => {
                    ui.panel_key(key::CH1 + other as u8);
                    ui.panel_key(0);
                }
                "command" => {
                    scpi.exec_line(&mut ui, &cv, &format!(":TRIG:EDGE:SOUR CHAN{}", other + 1));
                }
                _ => {
                    scpi.exec_line(&mut ui, &cv, &format!(":SYST:SET trig_src = {other}"));
                }
            }
            for step in [false, true] {
                if step {
                    ui.step(0.02);
                    assert_eq!(ui.m.trig_src, c);
                    assert!(!ui.m.ch[other].on);
                }
                let requested = ui.requested();
                if edit == "key" {
                    assert!(requested.ch[other].on);
                } else {
                    assert_eq!(requested.trig_src, other);
                }
                assert!(ui.single_armed, "{c} {edit} step={step}");
                assert_eq!(state(&ui), before, "{c} {edit} step={step}");
                assert_eq!(ui.results.rows[0].n, 7);
                assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
            }
        }
    }
}

#[test]
fn panel_source_and_type_steps_keep_the_started_inputs_in_either_order() {
    for mask in 1u32..16 {
        for start in (0..NCH).filter(|c| mask & (1 << c) != 0) {
            for source_first in [true, false] {
                let (mut ui, shared, mut scpi, cv) = screen(start);
                crate::board::mho::test_own_hold(mask, start);
                scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-6");
                ui.m.trig_kept = Default::default();
                for step in 1..=NCH {
                    let requested = (start + step) % NCH;
                    let effective = if mask & (1 << requested) != 0 { requested } else { start };
                    if source_first {
                        ui.adjust(Item::TrigSrc, 1);
                        ui.step(0.02);
                    }
                    ui.select_option(Item::TrigType, "Pulse");
                    ui.step(0.02);
                    if !source_first {
                        ui.adjust(Item::TrigSrc, 1);
                        ui.step(0.02);
                    }
                    assert_eq!((ui.requested().trig_src, ui.m.trig_src), (requested, effective));
                    let want = shared.lock().unwrap().want.clone().unwrap();
                    assert_eq!(want.trig.ch, effective + 1);
                    assert!(matches!(want.trig.pulse, Some(Ok(_))));
                    let applied = want.chans.iter().fold(0u32, |bits, k| bits | (1 << (k.ch - 1)));
                    assert_eq!(applied, mask);
                    assert!(want.chans.iter().all(|k| !k.fifty));
                    ui.select_option(Item::TrigType, "Edge");
                    ui.step(0.02);
                    assert_eq!(ui.m.trig_src, effective);
                    assert_eq!(ui.m.trig_type, TrigType::Edge);
                }
            }
        }
    }
}

#[test]
fn autoset_owns_the_first_record_after_a_menu_edit_with_depth_held() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 5e-8;:ACQ:MDEP 1K");
    ui.step(0.02);
    let pair = |m: &Model| (tscales()[m.tscale], mdepths()[m.mdepth].1);
    assert_eq!(pair(&ui.m), (50e-9, 10_000));
    ui.select_option(Item::ChBw(0), "20 MHz");
    let before = ui.requests.clone();
    assert_eq!(pair(&ui.requested()), (50e-9, 1_000));
    assert!(ui.m.mho_record.is_some());
    ui.auto_start();
    assert_eq!(ui.preview_rate_depth(), (5e6, 1_000_000));
    ui.step(0.02);
    assert!(ui.auto_running());
    assert_eq!(pair(&ui.m), (20e-3, 0));
    let first = shared.lock().unwrap().want.clone().unwrap();
    assert_eq!((first.tdiv, first.depth), (f64::from(20e-3f32), None));
    assert_eq!(ui.shown_rate_depth(), (5e6, 1_000_000));

    ui.auto_cancel("cancelled");
    ui.step(0.02);
    assert_eq!(ui.m.run, RunState::Stop);
    assert_eq!(ui.requests, before);
    assert_eq!(pair(&ui.requested()), (50e-9, 1_000));
    assert_eq!(pair(&ui.m), (50e-9, 10_000));
    assert_eq!(ui.m.ch[0].bw, BW_20M);
    scpi.exec_line(&mut ui, &cv, ":RUN;:TIM:SCAL 1e-7");
    ui.step(0.02);
    assert_eq!(pair(&ui.m), (100e-9, 1_000));
    assert_eq!(shared.lock().unwrap().want.as_ref().unwrap().depth.unwrap().1, 1_000);
}

#[test]
fn time_priority_knob_walks_the_request_and_explicit_replacements_keep_single() {
    use crate::board::mho::test_own_memory;
    let (mut ui, shared, mut scpi, cv) = screen(0);
    ui.m.fine_t = false;
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 1e-7;:ACQ:MDEP 1K");
    crate::cmd::run(&mut ui, "knob hscale 1");
    assert_eq!(ui.shown_rate_depth(), (500e6, 10_000));
    ui.step(0.02);
    assert_eq!(tscales()[ui.m.tscale], 50e-9);
    scpi.exec_line(&mut ui, &cv, ":SINGLE");
    ui.step(0.02);
    let shot = ui.scpi_operations();
    ui.results.rows.push(Default::default());
    let revision = shared.lock().unwrap().mho_raw.revision;
    for command in [":ACQ:MDEP 1K", ":TIM:SCAL 5e-8", ":ACQ:MDEP 10K"] {
        scpi.exec_line(&mut ui, &cv, command);
        ui.step(0.02);
        assert_eq!(shot.state(&ui), OperationState::Pending);
        assert_eq!(ui.results.rows.len(), 1);
        assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
    }
    crate::cmd::run(&mut ui, "knob hscale -1");
    ui.step(0.02);
    assert_eq!(shot.state(&ui), OperationState::Cancelled);
    assert_eq!((tscales()[ui.m.tscale], mdepths()[ui.m.mdepth].1), (100e-9, 10_000));
    test_own_memory(Some([1_000; 3]));
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 5e-8");
    ui.step(0.02);
    assert_eq!(tscales()[ui.m.tscale], 200e-9);
    let next = ui.scpi_operations();
    crate::cmd::run(&mut ui, "knob hscale 1");
    ui.step(0.02);
    assert_eq!(tscales()[ui.requested().tscale], 20e-9);
    assert_eq!(next.state(&ui), OperationState::Pending);
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-7");
    ui.step(0.02);
    assert_eq!(next.state(&ui), OperationState::Pending);
    test_own_memory(None);
    ui.step(0.02);
    assert_eq!((tscales()[ui.m.tscale], mdepths()[ui.m.mdepth].1), (200e-9, 10_000));
    assert_eq!(next.state(&ui), OperationState::Cancelled);
}

#[test]
fn fast_1k_knob_steps_and_an_explicit_write_keep_single() {
    use crate::board::mho::test_own_memory;
    let (mut ui, _, mut scpi, cv) = screen(0);
    crate::board::mho::test_fast_1k(true);
    test_own_memory(Some([1_000; 3]));
    ui.m.fine_t = false;
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 1e-7;:ACQ:MDEP 1K");
    crate::cmd::run(&mut ui, "knob hscale 1");
    assert_eq!(ui.shown_rate_depth(), (500e6, 1_000));
    scpi.exec_line(&mut ui, &cv, ":SINGLE");
    ui.step(0.02);
    let shot = ui.scpi_operations();
    for command in [":ACQ:MDEP 10K", ":TIM:SCAL 5e-8", ":ACQ:MDEP 1K"] {
        scpi.exec_line(&mut ui, &cv, command);
        ui.step(0.02);
        assert_eq!(shot.state(&ui), OperationState::Pending, "{command}");
    }
    crate::cmd::run(&mut ui, "knob hscale 1");
    ui.step(0.02);
    assert_eq!((tscales()[ui.m.tscale], mdepths()[ui.m.mdepth].1), (20e-9, 1_000));
    assert_eq!(shot.state(&ui), OperationState::Cancelled);
    test_own_memory(None);
}

#[test]
fn rate_permission_change_without_an_edit_rearms_single_and_clears_statistics() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    crate::board::mho::test_stray_ready(false);
    scpi.exec_line(&mut ui, &cv, ":CHAN1:BWL 20M;:TRIG:EDGE:SOUR CHAN2;:SINGLE");
    ui.step(0.02);
    let old = ui.scpi_operations();
    let depth = || shared.lock().unwrap().want.as_ref().unwrap().depth.unwrap().1;
    assert_eq!(depth(), 10_000);
    ui.results.rows.push(Default::default());
    crate::board::mho::test_stray_ready(true);
    ui.step(0.02);
    assert_eq!(depth(), 1_000);
    assert_eq!(old.state(&ui), OperationState::Cancelled);
    assert!(ui.results.rows.is_empty());
    let current = ui.scpi_operations();
    ui.results.rows.push(Default::default());
    ui.step(0.02);
    assert_eq!(current.state(&ui), OperationState::Pending);
    assert_eq!(ui.results.rows.len(), 1);
}

#[test]
fn a_substituted_source_changes_the_shot_only_when_the_record_moves() {
    for c in 0..NCH {
        for panel in [false, true] {
            let (mut ui, shared, mut scpi, cv) = screen(c);
            ui.m.trig_kept = Default::default();
            scpi.exec_line(&mut ui, &cv, ":SINGLE");
            ui.step(0.02);
            let old = ui.scpi_operations();
            ui.results.rows.push(Default::default());
            let other = (c + 1) % NCH;
            let line = format!(":TRIG:EDGE:SOUR CHAN{}", other + 1);
            if panel {
                ui.adjust(Item::TrigSrc, 1);
            } else {
                scpi.exec_line(&mut ui, &cv, &line);
            }
            ui.step(0.02);
            assert_eq!(old.state(&ui), OperationState::Cancelled);
            assert!(ui.results.rows.is_empty());
            assert_eq!((ui.requested().trig_src, ui.m.trig_src), (other, c));
            assert_eq!(mdepths()[ui.requested().mdepth].1, 10_000);
            assert_eq!(mdepths()[ui.m.mdepth].1, 1_000);
            assert!(!ui.m.bw_held);
            let current = ui.scpi_operations();
            let stamp = ui.m.hw_stamp;
            let revision = shared.lock().unwrap().mho_raw.revision;
            ui.results.rows.push(Default::default());
            scpi.exec_line(&mut ui, &cv, &line);
            ui.step(0.02);
            assert_eq!(current.state(&ui), OperationState::Pending);
            assert_eq!(ui.results.rows.len(), 1);
            assert_eq!((ui.m.hw_stamp, shared.lock().unwrap().mho_raw.revision), (stamp, revision));
            scpi.exec_line(&mut ui, &cv, &format!(":TRIG:EDGE:SOUR CHAN{}", c + 1));
            ui.step(0.02);
            assert_eq!(current.state(&ui), OperationState::Cancelled);
            assert!(ui.m.bw_held);
            assert_eq!(mdepths()[ui.m.mdepth].1, 10_000);
        }
    }
}

#[test]
fn inactive_input_and_pulse_settings_wait_for_their_consumer() {
    for c in 0..NCH {
        let (mut ui, shared, mut scpi, cv) = screen(c);
        let other = (c + 1) % NCH;
        scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-6;:SINGLE");
        ui.step(0.02);
        let old = ui.scpi_operations();
        let before = shared.lock().unwrap().mho_raw.revision;
        ui.results.rows.push(Default::default());
        ui.adjust(Item::ChCoupling(other), 1);
        ui.select_option(Item::ChBw(other), "20 MHz");
        scpi.exec_line(&mut ui, &cv, ":SYST:SET trig_when=Out");
        ui.step(0.02);
        assert_eq!(ui.m.trig_when, WhenKind::Out);
        assert_eq!(ui.requested().ch[other].bw, BW_20M);
        assert_ne!(ui.requested().ch[other].coupling, Coupling::Dc50);
        assert_eq!(ui.results.rows.len(), 1);
        assert_eq!(old.state(&ui), OperationState::Pending);
        assert_eq!(shared.lock().unwrap().mho_raw.revision, before);
        ui.select_option(Item::TrigType, "Pulse");
        ui.step(0.02);
        assert_eq!(ui.m.trig_type, TrigType::Pulse);
        assert_eq!((ui.requested().trig_when, ui.m.trig_when), (WhenKind::Out, WhenKind::Gt));
        assert_eq!(old.state(&ui), OperationState::Cancelled);
        assert!(ui.results.rows.is_empty());
        ui.adjust(Item::TrigWhen, 1);
        ui.step(0.02);
        assert_eq!(ui.requested().trig_when, WhenKind::Gt);
    }
}

#[test]
fn a_real_source_change_on_a_pair_starts_over() {
    for c in 0..NCH {
        let other = c ^ 1;
        let (mut ui, _, mut scpi, cv) = screen(c);
        crate::board::mho::test_own_hold((1 << c) | (1 << other), c);
        ui.step(0.02);
        scpi.exec_line(&mut ui, &cv, ":SINGLE");
        ui.step(0.02);
        let old = ui.scpi_operations();
        ui.results.rows.push(Default::default());
        scpi.exec_line(&mut ui, &cv, &format!(":TRIG:EDGE:SOUR CHAN{}", other + 1));
        assert_eq!(ui.m.trig_src, other);
        assert!(ui.results.rows.is_empty());
        assert_eq!(old.state(&ui), OperationState::Cancelled);
    }
}

#[test]
fn held_level_and_position_steps_keep_single_until_the_record_opens() {
    for c in 0..NCH {
        for replace in [false, true] {
            let (mut ui, shared, mut scpi, cv) = screen(c);
            let ch = format!(":CHAN{}", c + 1);
            let setup = format!("{ch}:SCAL 0.05;{ch}:OFFS 0;:TRIG:EDGE:LEV 3;:TIM:OFFS 0.001;:SINGLE");
            scpi.exec_line(&mut ui, &cv, &setup);
            ui.step(0.02);
            let receipt = ui.scpi_operations();
            let mut fence = Program::new("*OPC?");
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
            ui.results.rows.push(Default::default());
            let stamp = (ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision);
            let held = (ui.m.trig_level, ui.m.delay);
            assert_eq!(held, (0.225, 4.999e-6));
            ui.adjust(Item::TrigLevel, 1);
            ui.adjust(Item::HDelay, 1);
            let step = (3. + 0.05 / 25., 0.001 + 1e-6 / 25.);
            assert_eq!((ui.requested().trig_level, ui.requested().delay), step);
            let query = ":TRIG:EDGE:LEV?;:TIM:OFFS?";
            assert_eq!(testkit::q(&mut scpi, &mut ui, &cv, query), "2.250000E-01;4.999000E-06");
            ui.step(0.02);
            if replace {
                scpi.exec_line(&mut ui, &cv, ":TRIG:EDGE:LEV 0.225;:TIM:OFFS 4.999e-6");
            }
            for _ in 0..2 {
                ui.step(0.02);
                assert_eq!((ui.m.trig_level, ui.m.delay), held);
                assert_eq!(stamp, (ui.m.hw_stamp, ui.m.hw_avg_clear, shared.lock().unwrap().mho_raw.revision));
                assert_eq!(receipt.state(&ui), OperationState::Pending);
                assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
                assert_eq!(ui.results.rows.len(), 1);
            }
            scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL 1;:TIM:SCAL 0.02;:ACQ:MDEP 100M"));
            assert_eq!(scpi.poll_program(&mut ui, &cv, &mut fence), Some(Vec::new()));
            assert!(ui.results.rows.is_empty());
            ui.step(0.02);
            assert_eq!((ui.m.trig_level, ui.m.delay), if replace { held } else { step });
        }
    }
}

#[test]
fn steps_beyond_the_level_limit_keep_statistics_until_the_effective_level_moves() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TRIG:EDGE:LEV 100");
    let limit = ui.m.trig_level;
    assert!(limit < 100.0);
    ui.results.rows.push(Default::default());
    ui.adjust(Item::TrigLevel, 1);
    ui.step(0.02);
    let request = ui.requested().trig_level;
    assert!(request > 100.0);
    ui.panel_key(0xea);
    ui.step(0.02);
    assert!(ui.requested().trig_level > request);
    assert_eq!(ui.m.trig_level, limit);
    assert_eq!(ui.results.rows.len(), 1);
    scpi.exec_line(&mut ui, &cv, ":TRIG:EDGE:LEV 0");
    assert!(ui.results.rows.is_empty());
}

#[test]
fn autoset_search_and_cancel_preserve_a_held_mode_and_its_controls() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":CHAN1:SCAL 0.05;:CHAN1:OFFS 5;:TRIG:EDGE:LEV -5;:TIM:OFFS 0.2");
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:MDEP 10M;:ACQ:SEGM 10;:ACQ:AVER:HARD OFF;:ACQ:TYPE AVER");
    ui.step(0.02);
    assert_eq!(ui.m.acq, AcqMode::Normal);
    ui.select_option(Item::ChBw(0), "20 MHz");
    let before = ui.requests.clone();
    assert_eq!(ui.m.mho_record.unwrap().mode, AcqMode::Average);
    ui.auto_start();
    assert_eq!(ui.preview_rate_depth(), (5e6, 1_000_000));
    ui.step(0.02);
    assert!(ui.auto_running());
    assert_eq!(ui.m.acq, AcqMode::Peak);
    assert_eq!((ui.m.ch[0].offset, ui.m.delay), (0., 0.));
    assert!(shared.lock().unwrap().want.as_ref().unwrap().peak);
    ui.auto_cancel("cancelled");
    ui.step(0.02);
    assert_eq!(ui.requests, before);
    assert_eq!((ui.m.ch[0].offset, ui.m.trig_level), (1., -1.225));
    assert_eq!((ui.requested().trig_level, ui.requested().delay), (-5., 0.2));
    assert_eq!((ui.m.acq, ui.m.segments, ui.m.avg_hw), (AcqMode::Normal, 10, false));
    scpi.exec_line(&mut ui, &cv, ":RUN;:ACQ:MDEP 10K");
    ui.step(0.02);
    assert_eq!((ui.m.acq, ui.m.segments, ui.m.avg_hw), (AcqMode::Average, 0, true));
}

#[test]
fn mode_steps_start_at_the_request_and_equal_picks_replace_it() {
    for panel in [false, true] {
        let (mut ui, shared, mut scpi, cv) = screen(0);
        scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:MDEP 10M;:ACQ:TYPE PEAK;:SINGLE");
        ui.step(0.02);
        let old = ui.scpi_operations();
        let revision = shared.lock().unwrap().mho_raw.revision;
        ui.results.rows.push(Default::default());
        for (name, mode) in [("AVER", AcqMode::Average), ("HRES", AcqMode::HiRes)] {
            if panel {
                ui.adjust(Item::AcqMode, 1);
            } else {
                scpi.exec_line(&mut ui, &cv, &format!(":ACQ:TYPE {name}"));
            }
            ui.step(0.02);
            assert_eq!((ui.requested().acq, ui.m.acq), (mode, AcqMode::Normal));
        }
        scpi.exec_line(&mut ui, &cv, ":ACQ:AVER 64;:ACQ:HRES:PROF 8;:ACQ:AVER:HARD ON");
        if panel {
            ui.select_option(Item::AcqMode, "Normal");
        } else {
            scpi.exec_line(&mut ui, &cv, ":ACQ:TYPE NORM");
        }
        ui.step(0.02);
        assert_eq!(ui.requested().acq, AcqMode::Normal);
        assert_eq!(old.state(&ui), OperationState::Pending);
        assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
        assert_eq!(ui.results.rows.len(), 1);
        scpi.exec_line(&mut ui, &cv, ":ACQ:MDEP 10K");
        ui.step(0.02);
        assert_eq!(ui.m.acq, AcqMode::Normal);
        assert_eq!(old.state(&ui), OperationState::Cancelled);
        assert!(ui.results.rows.is_empty());
        ui.select_option(Item::AcqMode, "Average");
        ui.step(0.02);
        assert_eq!((ui.m.acq, ui.m.avg_count), (AcqMode::Average, 64));
    }
}

#[test]
fn a_ceiling_change_rearms_single_once_when_average_returns() {
    use crate::board::mho::test_own_memory;
    let (mut ui, shared, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:MDEP 10M;:ACQ:TYPE AVER;:SINGLE");
    ui.step(0.02);
    for (limit, mode) in [(Some([10_000; 3]), AcqMode::Average), (None, AcqMode::Normal)] {
        let old = ui.scpi_operations();
        let stamp = ui.m.hw_stamp;
        let clear = ui.m.hw_avg_clear;
        ui.results.rows.push(Default::default());
        test_own_memory(limit);
        ui.step(0.02);
        assert_eq!(ui.m.acq, mode);
        assert_eq!(old.state(&ui), OperationState::Cancelled);
        assert!(ui.results.rows.is_empty());
        assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), (stamp + 1, clear + 1));
        assert_eq!(shared.lock().unwrap().stamp, stamp + 1);
        let current = ui.scpi_operations();
        let revision = shared.lock().unwrap().mho_raw.revision;
        ui.results.rows.push(Default::default());
        ui.step(0.02);
        assert_eq!(current.state(&ui), OperationState::Pending);
        assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
        assert_eq!((ui.m.hw_stamp, ui.m.hw_avg_clear), (stamp + 1, clear + 1));
        assert_eq!(ui.results.rows.len(), 1);
    }
}

#[test]
fn equal_segment_and_fpga_picks_replace_the_held_preferences() {
    for panel in [false, true] {
        let (mut ui, shared, mut scpi, cv) = screen(0);
        scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:TYPE AVER;:ACQ:SEGM 10;:ACQ:AVER:HARD OFF;:SINGLE");
        ui.step(0.02);
        let before = (ui.m.hw_avg_clear, ui.m.hw_stamp, ui.ops.single);
        let revision = shared.lock().unwrap().mho_raw.revision;
        ui.results.rows.push(Default::default());
        assert_eq!((ui.requested().segments, ui.requested().avg_hw), (10, false));
        if panel {
            ui.select_option(Item::AcqSeg, "Off");
            ui.select_option(Item::AcqAvgHw, "On");
        } else {
            scpi.exec_line(&mut ui, &cv, ":ACQ:SEGM OFF;:ACQ:AVER:HARD ON");
        }
        ui.step(0.02);
        assert_eq!((ui.requested().segments, ui.requested().avg_hw), (0, true));
        assert_eq!((ui.m.hw_avg_clear, ui.m.hw_stamp, ui.ops.single), before);
        assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
        assert_eq!(ui.results.rows.len(), 1);
        scpi.exec_line(&mut ui, &cv, ":ACQ:TYPE NORM");
        ui.step(0.02);
        assert_eq!((ui.m.segments, ui.m.avg_hw), (0, true));
    }
}

#[test]
fn a_held_segment_pick_keeps_average_but_clear_and_single_still_act() {
    let (mut ui, shared, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-4;:ACQ:TYPE AVER;:ACQ:AVER 2;:SINGLE");
    ui.step(0.02);
    assert_eq!(ui.m.acq, AcqMode::Average);
    let before = (ui.m.hw_avg_clear, ui.m.hw_stamp, ui.ops.single);
    let revision = shared.lock().unwrap().mho_raw.revision;
    ui.results.rows.push(Default::default());
    ui.adjust(Item::AcqSeg, 1);
    ui.step(0.02);
    assert!(ui.requested().segments > 0);
    assert_eq!(ui.m.segments, 0);
    assert_eq!((ui.m.hw_avg_clear, ui.m.hw_stamp, ui.ops.single), before);
    assert_eq!(shared.lock().unwrap().mho_raw.revision, revision);
    assert_eq!(ui.results.rows.len(), 1);
    ui.panel_key(key::SINGLE);
    assert_ne!(ui.ops.single, before.2);
    ui.step(0.02);
    let clears = ui.m.hw_avg_clear;
    scpi.exec_line(&mut ui, &cv, ":CLE");
    assert!(ui.m.hw_avg_clear > clears);
    assert!(ui.results.rows.is_empty());
}

#[test]
fn a_held_offset_preserves_single_until_an_effective_edit() {
    for c in 0..NCH {
        let (mut ui, shared, mut scpi, cv) = screen(c);
        let ch = format!(":CHAN{}", c + 1);
        scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL 0.05;{ch}:OFFS 5;:SINGLE"));
        ui.step(0.02);
        let receipt = ui.scpi_operations();
        let stamp = ui.m.hw_stamp;
        let revision = shared.lock().unwrap().mho_raw.revision;
        ui.results.rows.push(Default::default());
        ui.adjust(Item::ChOffset(c), -1);
        assert_eq!(ui.requested().ch[c].offset, 5. - 0.05 / 25.);
        ui.step(0.02);
        for value in [3., 1.] {
            scpi.exec_line(&mut ui, &cv, &format!("{ch}:OFFS {value}"));
            ui.step(0.02);
            assert_eq!(ui.requested().ch[c].offset, value);
            assert_eq!(ui.m.ch[c].offset, 1.);
            assert_eq!(ui.results.rows.len(), 1);
            assert!(ui.single_armed);
            assert_eq!(receipt.state(&ui), OperationState::Pending);
            assert_eq!((ui.m.hw_stamp, shared.lock().unwrap().mho_raw.revision), (stamp, revision));
        }
        scpi.exec_line(&mut ui, &cv, &format!("{ch}:SCAL 1"));
        assert_eq!(ui.m.ch[c].offset, 1.);
        assert!(ui.results.rows.is_empty());
        assert_eq!(receipt.state(&ui), OperationState::Cancelled);
    }
}

#[test]
fn an_offset_recalled_on_the_own_path_uses_only_the_started_inputs() {
    for c in 0..NCH {
        let (mut ui, shared, mut scpi, cv) = screen(c);
        let other = (c + 1) % NCH;
        let mut saved = ui.m.clone();
        for k in &mut saved.ch {
            k.offset = 5.;
            k.vscale = VSCALES.iter().position(|&s| s == 0.05).unwrap();
        }
        let (m, bad) = ui.live_setup(&crate::store::setup_text(&saved));
        assert!(bad.is_empty());
        ui.m = m;
        ui.step(0.02);
        assert_eq!(ui.m.ch[c].offset, 1.);
        assert_eq!(ui.m.ch[other].offset, 5.);
        assert!(ui.requested().ch.iter().all(|k| k.offset == 5.));
        scpi.exec_line(&mut ui, &cv, &format!(":CHAN{}:SCAL 1", c + 1));
        assert_eq!(ui.m.ch[c].offset, 5.);
        ui.step(0.02);
        let owner = shared.lock().unwrap();
        let inputs = &owner.want.as_ref().unwrap().chans;
        assert_eq!(inputs.len(), 1);
        assert_eq!((inputs[0].ch, inputs[0].vertical.offset), (c + 1, 5.));
    }
}

#[test]
fn a_held_switch_does_not_hide_another_effective_change() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":SINGLE");
    ui.step(0.02);
    ui.results.rows.push(Default::default());
    let old = ui.scpi_operations();
    ui.request_edit(|ui| {
        ui.m.ch[0].on = false;
        ui.wrote([requests::Field::Enabled(0)]);
        ui.m.zones[0].src = (ui.m.zones[0].src + 1) % NCH;
        ui.settings_changed();
    });
    assert!(ui.results.rows.is_empty());
    assert_eq!(old.state(&ui), OperationState::Cancelled);
}

#[test]
#[cfg(target_os = "linux")]
fn a_plan_change_between_a_held_pick_and_the_step_resets_statistics() {
    let (mut ui, _, _, _) = screen(0);
    ui.results.rows.push(Default::default());
    ui.select_option(Item::ChBw(0), "20 MHz");
    assert_eq!(ui.results.rows.len(), 1);
    crate::board::mho::test_stray_ready(false);
    ui.step(0.02);
    crate::board::mho::test_stray_ready(true);
    assert!(!ui.m.bw_held);
    assert!(ui.results.rows.is_empty());
}

#[test]
#[cfg(target_os = "linux")]
fn successive_no_ops_keep_the_first_plan_until_the_step() {
    for ready in [true, false] {
        let (mut ui, _, _, _) = screen(0);
        ui.results.rows.push(Default::default());
        ui.select_option(Item::ChBw(0), "20 MHz");
        crate::board::mho::test_stray_ready(ready);
        ui.adjust(Item::HDelay, 0);
        ui.step(0.02);
        crate::board::mho::test_stray_ready(true);
        assert_eq!(ui.m.bw_held, ready);
        assert_eq!(ui.results.rows.len(), usize::from(ready));
    }
}

#[test]
fn vertical_only_zoom_reset_is_an_action() {
    for workspace in [true, false] {
        let (mut ui, ..) = screen(0);
        ui.set_zoom(true);
        ui.m.zscale = ui.m.tscale;
        ui.m.zdelay = ui.m.delay;
        ui.zoom_view.vfactor = 4.0;
        ui.zoom_view.vcenter = 1.0;
        ui.results.rows.push(Default::default());
        ui.dirty_map = false;
        if workspace {
            ui.workspace_action(workspace::Action::ZoomReset);
        } else {
            ui.reset_zoom();
        }
        assert_eq!((ui.zoom_view.vfactor, ui.zoom_view.vcenter), (1.0, 0.0));
        assert!(ui.dirty_map && ui.results.rows.is_empty(), "workspace={workspace}");
    }
}

#[test]
fn accepted_run_forms_keep_the_action_reset() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    for cmd in [":RUN", ":RUN 1", "run 0"] {
        ui.results.rows.push(Default::default());
        let reply = scpi.exec_line(&mut ui, &cv, &format!("{cmd};:SYST:ERR?"));
        assert!(reply.starts_with(b"0,"), "{cmd}: {}", String::from_utf8_lossy(&reply));
        assert!(ui.results.rows.is_empty(), "{cmd}");
    }
}

#[test]
fn equal_zoom_enable_keeps_statistics_on_the_own_path() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    for (on, keep) in [(false, true), (true, false), (true, true), (false, false)] {
        ui.results.rows.clear();
        ui.results.rows.push(Default::default());
        scpi.exec_line(&mut ui, &cv, &format!(":TIM:DEL:ENAB {}", u8::from(on)));
        assert_eq!(ui.m.zoom, on);
        assert_eq!(ui.results.rows.len(), usize::from(keep), "on={on}");
    }
}

#[test]
fn a_deferred_source_hold_does_not_mask_a_later_qualifier_edit() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TIM:SCAL 2e-6;:SINGLE");
    ui.step(0.02);
    let receipt = ui.scpi_operations();
    let stamp = ui.m.hw_stamp;
    ui.results.rows.push(Default::default());
    ui.adjust(Item::TrigSrc, 1);
    assert_eq!(receipt.state(&ui), OperationState::Pending);
    assert_eq!(ui.results.rows.len(), 1);
    // The panel draws a zone before the step applies the source hold.
    ui.m.zones[0].src = (ui.m.zones[0].src + 1) % NCH;
    ui.step(0.02);
    assert_eq!(receipt.state(&ui), OperationState::Cancelled);
    assert_eq!(ui.m.trig_src, 0);
    assert_eq!(ui.m.hw_stamp, stamp + 1);
    assert!(ui.results.rows.is_empty());
}

#[test]
fn an_equal_setter_keeps_the_fence_but_a_real_edit_and_back_cancels_it() {
    let (mut ui, _, mut scpi, cv) = screen(0);
    scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0;:SINGLE");
    ui.step(0.02);
    let mut fence = Program::new("*OPC?");
    assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    ui.results.rows.push(Default::default());
    scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 0;:CHAN1:COUP DC50");
    assert_eq!(ui.m.ch[0].coupling, Coupling::Dc);
    assert_eq!(ui.requested().ch[0].coupling, Coupling::Dc);
    assert_eq!(ui.results.rows.len(), 1);
    assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none());
    scpi.exec_line(&mut ui, &cv, ":TIM:OFFS 1e-6;:TIM:OFFS 0");
    assert_eq!(ui.m.delay, 0.0);
    assert!(ui.results.rows.is_empty());
    assert_eq!(scpi.poll_program(&mut ui, &cv, &mut fence), Some(Vec::new()));
    assert!(scpi.exec_line(&mut ui, &cv, ":SYST:ERR?").starts_with(b"-410,"));
}
