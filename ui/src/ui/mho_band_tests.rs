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
            match edit {
                "menu 20 MHz" => ui.select_option(Item::ChBw(i), "20 MHz"),
                "menu Full" => ui.select_option(Item::ChBw(i), "Full"),
                band => {
                    scpi.exec_line(&mut ui, &cv, &format!(":CHAN{}:BWL {band}", i + 1));
                }
            }
            assert_ne!(ui.m.ch[i].bw, BW_AUTO, "{case}: the request changed");
            ui.step(0.02);
            assert!(ui.m.bw_held, "{case}");
            assert_eq!(operation.state(&ui), OperationState::Pending, "{case}");
            assert_eq!((ui.ops.single, published(&shared)), (receipt, before), "{case}");
            assert!(scpi.poll_program(&mut ui, &cv, &mut fence).is_none(), "{case}");
        }
    }
}
