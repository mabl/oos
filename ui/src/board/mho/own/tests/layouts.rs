// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::{candidate::*, evaluation, fixture_session, input_at, native_record, payloads, Own};
use crate::board::{evaluate::Field, CounterWant};
use crate::model::{AcqMode, Coupling, TrigMode, TrigType};

fn fixture() -> (Start, Own) {
    let mut o = native_record::owner(1);
    let mut scope = o.scope();
    scope.fpga.s105c = 0x5555_5555;
    o.session = fixture_session(scope);
    o.average_unit.model = "MHO984".into();
    o.average_unit.hw_code = 3;
    o.average_unit.fpga_version = 0x2026_0110;
    let make = |ch| payloads(ch, |_, key| input_at(key));
    let mut files = make(0);
    for ch in 1..4 {
        for (dst, src) in files.iter_mut().zip(make(ch)).take(2) {
            for (d, s) in dst.iter_mut().zip(src) {
                *d |= s;
            }
        }
    }
    (Start { shape: o.scope().shape, channels: 4, selector: 17, counter_enabled: true, payloads: files }, o)
}

fn request(display: u32, source: usize, count: Option<usize>) -> Request {
    let mut settings = evaluation::initial(source);
    settings.sweep = TrigMode::Normal;
    for (i, input) in settings.inputs.iter_mut().enumerate() {
        input.on = display & (1 << i) != 0;
    }
    let counter = count.map(|ch| (CounterWant { ch, mode: 0, digits: 3, clear: 0 }, 0.02));
    Request { settings, counter }
}

#[test]
fn hidden_roles_use_the_target_books_and_record_without_changing_visibility() {
    let (start, mut o) = fixture();
    o.unit_limits.max_mem = [100_000, 10_000, 1000];
    let mut r = request(1, 3, Some(1));
    r.settings.inputs[1].probe = 2.;
    r.settings.level = -0.01;
    let p = start.plan(&o, r, false, 0).unwrap();
    assert_eq!(p.requested, r);
    assert_eq!(p.current.shape, start.shape);
    assert_eq!(p.desired.displayed, 1);
    assert_eq!(p.desired.shape.mask(), 11);
    assert_eq!(p.desired.shape.lanes(), 4);
    assert_eq!(p.evaluated.effective.inputs.map(|k| k.on), [true, false, false, false]);
    assert!(p.evaluated.holds.iter().any(|h| h.0 == Field::Depth));
    assert_eq!(p.evaluated.plan.view.depth, 1000);
    assert_eq!(p.asked.shape.trigger().index(), 3);
    assert_eq!(p.inputs[1].as_ref().unwrap().0.level_nv, 10_000_000);
    assert_eq!(p.inputs[3].as_ref().unwrap().0.level_nv, -10_000_000);
    assert!(p.inputs[2].is_none());
    assert!(p.qualification_hold().contains("hidden"));
    r.settings.source = Some(1);
    let p = start.plan(&o, r, false, 0).unwrap();
    assert_eq!(p.desired.shape.mask(), 3);
    assert_eq!(p.evaluated.plan.view.depth, 10_000);
    assert_eq!(p.inputs[1].as_ref().unwrap().0.level_nv, -5_000_000);
    assert!(p.evaluated.plan.want.chans[1].counter_level.is_none());
    assert_eq!(start.plan(&o, request(0, 3, None), false, 0).unwrap().desired.shape.mask(), 8);
}

#[test]
fn counter_demand_tracks_continuous_acquisition() {
    let (start, mut o) = fixture();
    let mut r = request(1, 0, Some(3));
    for (stop, single, mask) in [(false, false, 9), (true, false, 1), (false, true, 1), (false, false, 9)] {
        r.settings.sweep = if single { TrigMode::Single } else { TrigMode::Auto };
        let p = start.plan(&o, r, stop, 1).unwrap();
        assert_eq!(p.desired.shape.mask(), mask);
        assert_eq!(p.counter_hold.is_some(), stop || single);
        assert_eq!(p.requested, r);
    }
    o.average_unit.hw_code = 0;
    assert_eq!(start.plan(&o, r, false, 1).unwrap().desired.counter, None);
}

#[test]
fn refused_targets_leave_the_start_and_request_intact() {
    let (mut start, mut o) = fixture();
    let r = request(9, 3, None);
    for i in 0..5 {
        let mut bad = r;
        match i {
            0 => bad.settings.mode = AcqMode::Average,
            1 => bad.settings.trigger = TrigType::Pulse,
            2 => bad.settings.source = None,
            3 => bad.settings.inputs[0].coupling = Coupling::Dc50,
            _ => bad.settings.source = Some(4),
        }
        assert!(start.plan(&o, bad, false, 0).is_err());
    }
    start.channels = 2;
    assert!(start.plan(&o, r, false, 0).is_err());
    start.channels = 4;
    let saved = std::mem::take(&mut start.payloads[4]);
    assert!(start.plan(&o, r, false, 0).is_err());
    assert!(o.session.configured().is_ok());
    start.payloads[4] = saved;
    o.unit_limits.max_srate[1] = 1.;
    assert!(start.plan(&o, r, false, 0).is_err());
    o.unit_limits.max_srate[1] = 500e6;
    assert_eq!(start.plan(&o, r, false, 0).unwrap().requested, r);
    assert_eq!(o.scope().shape, start.shape);
}

#[test]
fn applied_fields_decide_even_after_an_intervening_layout() {
    let (start, _) = fixture();
    let mut o = native_record::owner(3);
    let mut scope = o.scope();
    scope.s1080 = 0x00f0_00f0;
    scope.s1084 = 0x0078_0078;
    scope.fpga.s105c = 0xaaaa_5555;
    o.session = fixture_session(scope);
    for (mask, reason) in [(1, "delay_low: true"), (5, "delay_second: true"), (7, "omitted_gain: true")] {
        assert!(start.plan(&o, request(mask, 0, None), false, 0).err().unwrap().contains(reason));
    }
    let r = request(15, 0, None);
    assert_eq!(start.plan(&o, r, false, 0).unwrap().current.mask(), 3);
    scope.fpga.adjust |= 16;
    o.session = fixture_session(scope);
    assert!(start.plan(&o, r, false, 0).err().unwrap().contains("high-rate"));
}

#[test]
fn matching_unit_needs_counter_opt_in_before_reserving_a_lane() {
    let (mut start, mut o) = fixture();
    o.unit_limits.max_mem = [10_000, 1000, 1000];
    let r = request(1, 0, Some(3));
    for (enabled, mask, depth) in [(false, 1, 10_000), (true, 9, 1000), (false, 1, 10_000)] {
        start.counter_enabled = enabled;
        let plan = start.plan(&o, r, false, 0).unwrap();
        assert_eq!((plan.desired.shape.mask(), plan.evaluated.plan.view.depth), (mask, depth));
        assert_eq!(plan.desired.counter.is_some(), enabled);
        assert_eq!(plan.counter_hold, (!enabled).then_some("counter disabled"));
        assert_eq!(plan.inputs[3].is_some(), enabled);
        assert_eq!(plan.requested, r);
    }
}

#[test]
fn preview_matches_a_fresh_pair_and_a_triple_with_a_hole() {
    use super::ff;
    let (mut start, o) = fixture();
    // Distinguish all offset banks and every gain quarter and core.
    for bank in 0..11 {
        for i in 0..16 {
            start.payloads[4][0x70 * bank + 2 * i] = (16 * bank + i) as u8;
            if bank < 4 {
                start.payloads[4][0x70 * bank + 0x20 + 2 * i] = (16 * bank + i) as u8;
                start.payloads[4][0x4d0 + 0x40 * bank + 4 * i] = bank as u8;
            }
        }
    }
    for (mask, lanes, bank, quarters, fine) in [
        (9, [Some(0), None, None, Some(1)], 6, [0, 3, 0, 3], [0, 0, 3, 3]),
        (13, [Some(0), None, Some(2), Some(3)], 10, [0, 1, 2, 3], [0, 1, 2, 3]),
    ] {
        let mut r = request(mask, 3, None);
        r.settings.delay = 0.53e-6;
        r.settings.level = 0.08;
        for (i, k) in r.settings.inputs.iter_mut().enumerate() {
            k.scale = [0.05, 0.1, 0.2, 0.5][i];
            k.probe = (1 << i) as f32;
        }
        let plan = start.plan(&o, r, false, 0).unwrap();
        // Build a fresh owner from the explicit physical-to-wire map. Supply only the
        // expected ADC fields so a different bank selection cannot agree by construction.
        let mut fresh = native_record::owner(mask);
        let mut scope = fresh.scope();
        scope.shape = ff::AcquisitionShape::from_mask(mask, ff::AnalogChannel::Ch4).unwrap();
        fresh.session = fixture_session(scope);
        let h = ff::Horizontal { delay_fs: 600_000_000, ..ff::FIRST_HORIZONTAL };
        fresh.view = scope.shape.view(&h, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
        let [v, l, z, b, a] = &start.payloads;
        let mut selected = vec![0; a.len()];
        for i in 0..16 {
            for index in
                [0x70 * bank + 2 * i, 0x70 * quarters[i % 4] + 0x20 + 2 * i, 0x4d0 + 0x40 * fine[i / 4] + 4 * i]
            {
                selected[index] = a[index];
            }
        }
        let mut books = ff::layout_books([v, l, z, b, &selected], 17, scope.shape).unwrap();
        for (i, lane) in lanes.into_iter().enumerate() {
            let Some(lane) = lane else {
                assert!(plan.inputs[i].is_none() && plan.conversion.input(i).is_none());
                continue;
            };
            let book = books[lane].take().unwrap();
            let vertical =
                ff::Vertical { scale_nv: [50_000_000, 100_000_000, 200_000_000, 500_000_000][i], ..ff::FIRST };
            let settings = ff::Settings {
                vertical,
                offset_nv: 0,
                level_nv: if i == 3 { 10_000_000 } else { 0 },
                sweep: ff::Sweep::Normal,
            };
            let cal = book.cal(&vertical).unwrap();
            assert_eq!(plan.inputs[i].as_ref(), Some(&(settings, cal.clone())));
            let probe = [1., 2., 4., 8.][i];
            if i == 0 {
                (fresh.book, fresh.cal, fresh.settings, fresh.probe) = (book, cal, settings, probe);
            } else {
                let other = fresh.others[i].as_mut().unwrap();
                (other.book, other.cal, other.settings, other.probe) = (book, cal, settings, probe);
            }
        }
        assert_eq!(plan.asked.vertical.unwrap().delay_fs, h.delay_fs);
        assert_eq!(plan.evaluated.plan.view, fresh.view);
        assert_eq!(plan.conversion, fresh.conversion());
    }
}
