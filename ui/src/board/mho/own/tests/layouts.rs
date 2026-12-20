// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::{candidate::*, evaluation, fixture_session, input_at, native_record, payloads, Own};
use super::{ff, retained, Asked};
use crate::board::{evaluate::Field, lock, CounterWant, Frame, Shared};
use crate::model::{AcqMode, Coupling, TrigMode, TrigType};

mod simulation;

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

fn ready() -> Shared {
    let mut g = Shared::default();
    g.mho_raw.own = true;
    g.mho_raw.owner = retained::Owner::Ready;
    g
}

fn publish(p: &mut Pending, g: &mut Shared, start: &Start, o: &Own, r: Request) -> Generation {
    let proposal = Generation::accept(g, r).prepare(start, o);
    p.publish(g, proposal).unwrap()
}

#[test]
fn latest_accepted_edit_wins_in_both_completion_orders() {
    let (start, o) = fixture();
    let mut outcomes = Vec::new();
    for stop in [false, true] {
        for older_first in [true, false] {
            let mut g = ready();
            g.hold = stop;
            let mut p = Pending::default();
            let a = Generation::accept(&mut g, request(1, 0, None));
            let b = Generation::accept(&mut g, request(9, 3, None));
            assert_eq!(g.mho_raw.revision, 0);
            let (first, second) = if older_first { (a, b) } else { (b, a) };
            let x = p.publish(&mut g, first.prepare(&start, &o)).is_ok();
            if older_first {
                assert!(p.next.is_none());
                assert_eq!((g.mho_raw.revision, g.mho_raw.counter_epoch), (0, 0));
            }
            let y = p.publish(&mut g, second.prepare(&start, &o)).is_ok();
            outcomes.push((stop, older_first, x, y, p.next.unwrap().request.settings.source, g.mho_raw.revision));
        }
    }
    assert_eq!(
        outcomes,
        [
            (false, true, false, true, Some(3), 1),
            (false, false, true, false, Some(3), 1),
            (true, true, false, true, Some(3), 0),
            (true, false, true, false, Some(3), 0)
        ]
    );
}

#[test]
fn staged_pulse_invalidates_a_preview_with_identical_scope_words() {
    let (start, mut o) = fixture();
    let mut p = Pending::default();
    let mut g = ready();
    let token = publish(&mut p, &mut g, &start, &o, request(9, 3, None));
    let before = o.scope();
    let pulse = ff::Pulse::new(ff::PulsePolarity::Positive, ff::PulseWhen::Greater, (400_000_000_000, 550_000_000_000))
        .unwrap();
    let mut io = super::Board::default();
    o.session.configured().unwrap().set_trigger(
        &mut io,
        ff::Trigger::Pulse { pulse, noise_reject: false },
        (&o.settings, 1.),
    );
    assert!(io.log.is_empty());
    assert_eq!(o.scope(), before);
    assert_eq!(p.hold(&g, &mut o, token), "layout no longer eligible");
}

#[test]
fn applied_impedance_is_checked_again_after_planning() {
    let (start, mut o) = fixture();
    let mut p = Pending::default();
    let mut g = ready();
    let token = publish(&mut p, &mut g, &start, &o, request(9, 3, None));
    let mut words = *o.afe.words();
    words[0x2f] |= 1;
    o.afe = ff::AfeShadow::new(o.primary, words);
    assert_eq!(p.hold(&g, &mut o, token), "applied input requires 1 MOhm");
}

#[test]
fn roles_source_and_conversion_invalidate_frames_and_counter_generations() {
    let (start, mut o) = fixture();
    let mut g = ready();
    let mut p = Pending::default();
    let a = request(1, 0, Some(3));
    let first = publish(&mut p, &mut g, &start, &o, a);
    let stale = Generation::accept(&mut g, a).prepare(&start, &o);
    assert_eq!(p.hold(&g, &mut o, first), "superseded proposal");
    let mut probe = a;
    probe.settings.inputs[0].probe = 10.;
    for (revision, r) in [
        (1, a),
        (2, request(9, 0, Some(3))),
        (3, request(9, 3, Some(3))),
        (4, a),
        (5, probe),
        (6, request(3, 0, Some(3))),
        (7, request(3, 0, None)),
    ] {
        g.counter = Some(Default::default());
        g.mho_raw.counter_status = Some(("old", std::time::Instant::now()));
        crate::board::mho::frames::publish_locked(&mut g, Frame::default(), revision, 0);
        let token = publish(&mut p, &mut g, &start, &o, r);
        assert_eq!((g.mho_raw.revision, g.mho_raw.counter_epoch), (revision, revision));
        assert_eq!(g.queue.is_empty(), revision != 1);
        assert_eq!(g.counter.is_none() && g.mho_raw.counter_status.is_none(), revision != 1);
        assert!(p.hold(&g, &mut o, token).contains("unqualified"));
        if revision != 1 {
            assert_ne!(g.mho_raw.frame_revision, Some(revision));
            assert_eq!(p.hold(&g, &mut o, first), "superseded proposal");
        }
    }
    assert!(p.publish(&mut g, stale).is_err());
    assert_eq!(o.scope().shape, start.shape);
}

#[test]
fn stop_freezes_the_record_and_resume_rechecks_a_pending_single() {
    let (start, mut o) = fixture();
    let mut g = ready();
    let mut p = Pending::default();
    g.stamp = 8;
    let mut r = request(9, 3, Some(1));
    r.settings.sweep = TrigMode::Single;
    let first = publish(&mut p, &mut g, &start, &o, r);
    let asked = p.next.as_ref().unwrap().result.as_ref().unwrap().asked;
    o.single_done = Asked { revision: g.mho_raw.revision, ..asked }.single_arm();
    assert_eq!(p.hold(&g, &mut o, first), "Single already answered");
    g.mho_raw.single_trials = Some((8, 1));
    assert_eq!(p.hold(&g, &mut o, first), "superseded proposal");
    let trial = publish(&mut p, &mut g, &start, &o, r);
    assert!(p.hold(&g, &mut o, trial).contains("unqualified"));
    assert_eq!(g.mho_raw.revision, 1);
    g.mho_raw.record = Some(retained::Record { seq: 42, slot: 3, conversion: o.conversion() });
    g.hold = true;
    g.final_req = 2;
    g.mho_raw.single_trials = None;
    assert_eq!(p.hold(&g, &mut o, trial), "stopped");
    let mut bad = r;
    bad.settings.source = None;
    let stale = Generation::accept(&mut g, bad).prepare(&start, &o);
    for edit in [bad, request(2, 1, None), r] {
        let token = publish(&mut p, &mut g, &start, &o, edit);
        assert_eq!(p.hold(&g, &mut o, token), "stopped");
        assert_eq!(p.next.as_ref().unwrap().request, edit);
        assert_eq!((g.mho_raw.revision, g.final_ack), (1, 0));
        let record = g.mho_raw.record.unwrap();
        assert_eq!((record.seq, record.slot, record.shape(), record.view()), (42, 3, start.shape, o.view));
        assert_eq!(record.input(0), Some((o.settings, o.probe)));
        assert!(record.input(3).is_none());
    }
    assert!(p.publish(&mut g, stale).is_err());
    g.hold = false;
    let token = publish(&mut p, &mut g, &start, &o, r);
    assert_eq!(g.mho_raw.revision, 2);
    g.mho_raw.inflight = true;
    assert_eq!(p.hold(&g, &mut o, token), "capture or playback pending");
    g.mho_raw.inflight = false;
    assert!(p.hold(&g, &mut o, token).contains("unqualified"));
    let refused = publish(&mut p, &mut g, &start, &o, bad);
    assert_eq!(p.hold(&g, &mut o, refused), "no analog source");
    assert_eq!(p.hold(&g, &mut o, token), "superseded proposal");
    assert_eq!(g.mho_raw.record.unwrap().seq, 42);
    g.stamp += 1;
    let recovered = publish(&mut p, &mut g, &start, &o, r);
    assert!(p.hold(&g, &mut o, recovered).contains("unqualified"));
    retained::withdraw(&mut g);
    assert_eq!(p.hold(&g, &mut o, recovered), "owner unavailable");
    assert!(g.mho_raw.record.is_none());
}

#[test]
fn an_admitted_read_can_finish_in_stop_but_cannot_replace_the_resumed_record() {
    let (start, mut o) = fixture();
    let out: super::HwShared = std::sync::Arc::new(std::sync::Mutex::new(ready()));
    let mut p = Pending::default();
    let r = request(1, 0, None);
    publish(&mut p, &mut lock(&out), &start, &o, r);
    let generation = lock(&out).mho_raw.revision;
    let record = retained::Record { seq: 1, slot: 0, conversion: o.conversion() };
    let mut seq = 0;
    let frame = || std::iter::once(Ok(Frame::default()));
    {
        let mut g = lock(&out);
        g.hold = true;
        g.final_req += 1;
        publish(&mut p, &mut g, &start, &o, request(8, 3, None));
    }
    assert!(super::commit(&out, &mut seq, (generation, 0), frame(), Some(record)).unwrap());
    {
        let mut g = lock(&out);
        assert_eq!(g.mho_raw.record.unwrap().shape(), start.shape);
        g.hold = false;
        let token = publish(&mut p, &mut g, &start, &o, r);
        assert!(p.hold(&g, &mut o, token).contains("unqualified"));
        assert_eq!(g.mho_raw.revision, generation + 1);
        assert!(g.queue.is_empty());
    }
    assert!(!super::commit(&out, &mut seq, (generation, 0), frame(), None).unwrap());
    assert_eq!(seq, 1);
    assert_eq!(lock(&out).mho_raw.record.unwrap().seq, 1);
}

#[test]
fn a_short_dma_ends_even_a_prepared_change() {
    let (mut start, _) = fixture();
    let (mut o, out, mut io) = super::counter::counting(2);
    start.shape = o.scope().shape;
    let mut p = Pending::default();
    let r = request(9, 0, None);
    let token = publish(&mut p, &mut lock(&out), &start, &o, r);
    assert!(p.hold(&lock(&out), &mut o, token).contains("unqualified"));
    io.counter_lock = Some(out.clone());
    io.short = 1;
    assert!(o.pass(&mut io, &out, &mut super::ok).is_err());
    let last = io.log.len();
    assert_eq!(p.hold(&lock(&out), &mut o, token), "owner unavailable");
    assert!(start.plan(&o, r, false, 0).is_err());
    assert!(o.session.configured().is_err());
    let range = super::ff::CaptureRange::new(o.view.cap, 0, std::num::NonZeroU32::MIN).unwrap();
    assert!(o.session.arm(&mut io, range).is_err());
    assert_eq!(io.log.len(), last);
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
