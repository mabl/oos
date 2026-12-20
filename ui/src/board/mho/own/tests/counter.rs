// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::board::CounterWant;

fn enable(out: &HwShared, ch: usize) {
    let mut g = lock(out);
    g.mho_raw.own = true;
    g.mho_raw.owner = retained::Owner::Ready;
    g.counter_want = Some(CounterWant { ch, mode: 0, digits: 3, clear: 0 });
    g.mho_raw.counter_epoch += 1;
}

#[test]
fn counter_identity_is_exact() {
    for (model, hw_code, fpga_version, allowed) in [
        ("MHO984", 3, 0x2026_0110, true),
        ("MHO984", 3, 0, false),
        ("MHO984", 3, 0x2026_0111, false),
        ("MHO984", 4, 0x2026_0110, false),
        ("MHO954", 3, 0x2026_0110, false),
    ] {
        let unit = average_single::Unit { model: model.into(), hw_code, fpga_version };
        assert_eq!(super::super::counter::supported(&unit), allowed, "{unit:?}");
    }
}

pub(super) fn counting(mode: usize) -> (Own, HwShared, Board) {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let out = shared(want(false, false));
    enable(&out, FIXTURE_CHANNEL);
    lock(&out).counter_want.as_mut().unwrap().mode = mode;
    let mut io = Board {
        ready: 1,
        snapshot: [1_000_000, 1 << 31, 3_000_000, 0, 250, 0, 4_000_000, 1 << 31],
        ..Default::default()
    };
    let mut o = own();
    for t in [0, 500_000, 850_000] {
        io.now = t;
        o.serve_counter(&mut io, &out, 0);
    }
    assert!(lock(&out).counter.is_some());
    (o, out, io)
}

#[test]
fn counter_missed_request_after_split_cannot_publish_the_second_snapshot() {
    let (mut o, out, mut io) = counting(0);
    let mut b = io.snapshot;
    b[4] = 125;
    io.next_snapshot = Some(b);
    for status in ["UNSTABLE", "WAIT", "REPEAT", "PERIOD"] {
        io.now += 350_000;
        if status == "PERIOD" {
            io.snapshot[4] = 100;
        }
        o.serve_counter(&mut io, &out, 0);
        let g = lock(&out);
        assert_eq!(g.mho_raw.counter_status.unwrap().0, status);
        assert_eq!(g.counter.is_some(), status == "PERIOD");
    }
    assert_eq!(writes(&io, 0x2218), [1; 5]);
}

#[test]
fn counter_transaction_keeps_admission_locked() {
    let (mut o, out, mut io) = counting(0);
    io.counter_lock = Some(out.clone());
    io.now += 350_000;
    o.serve_counter(&mut io, &out, 0);
    lock(&out).counter_want = None;
    o.serve_counter(&mut io, &out, 0);
    assert_eq!(writes(&io, 0x2218), [1, 1]);
}

#[test]
fn counter_failed_dma_allows_no_auxiliary_cleanup() {
    let (mut o, out, mut io) = counting(2);
    io.counter_lock = Some(out.clone());
    io.short = 1;
    assert!(o.pass(&mut io, &out, &mut ok).is_err());
    let dma = io.log.iter().rposition(|e| e.0 == 'c').unwrap();
    assert!(!io.log[dma + 1..].iter().any(|e| (0x2210..=0x2240).contains(&e.1)));
    assert!(!o.session.can_request_stop());
}

#[test]
fn counter_refusals_and_faults_end_totalize() {
    for case in ["holdoff", "input", "watch"] {
        let (mut o, out, mut io) = counting(2);
        io.counter_lock = Some(out.clone());
        let mut bad = want(false, false);
        match case {
            "holdoff" => bad.holdoff = 1.0,
            "input" => bad.chans[0].fifty = true,
            _ => {}
        }
        lock(&out).want = Some(bad);
        if case == "watch" {
            assert!(o.pass(&mut io, &out, &mut || Err("watch".into())).is_err());
        } else {
            assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Held);
        }
        assert_eq!(writes(&io, 0x2210).last(), Some(&0x1001), "{case}");
        assert!(lock(&out).counter.is_none());
        if case != "watch" {
            lock(&out).want = Some(want(false, false));
            io.now += 1_000_000;
            assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
            assert!(lock(&out).counter.is_none());
            assert_eq!(writes(&io, 0x2210).last(), Some(&0x1083));
        }
    }
}

#[test]
fn counter_stop_or_single_with_a_record_withdraws_before_the_next_step() {
    use super::requests::{screen, Kind, Screen};
    for stop in [":STOP", ":SINGLE"] {
        crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Edge, false);
        let mut screen = s.borrow_mut();
        screen.edit(":COUN:SOUR CHAN4;:COUN:ENAB ON;:COUN:MODE TOT;:COUN:NDIG 3");
        let mut o = own();
        let mut io = Board { ready: 1, ..Default::default() };
        for t in [0, 600_000, 1_000_000] {
            io.now = t;
            assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
            screen.ui.step(0.02);
        }
        assert!(screen.ui.counts.records > 0);
        let Screen { ui, scpi, cv } = &mut *screen;
        assert_eq!(ui.counter_reading(), Some(0.0));
        let reply = crate::ui::testkit::q(scpi, ui, cv, &format!("{stop};:RUN;:COUN:STAT?"));
        assert_eq!(reply, "WAIT,9.9E37", "{stop}");
        assert!(lock(&out).counter_want.is_none());
    }
}

#[test]
fn counter_selects_the_physical_bank_in_every_layout() {
    for mask in 1u32..=15 {
        for source in 0..4 {
            if mask & (1 << source) == 0 {
                continue;
            }
            let primary = ff::AnalogChannel::from_index(source).unwrap();
            let shape = ff::AcquisitionShape::from_mask(mask, primary).unwrap();
            crate::board::mho::test_own_hold(mask, source);
            for counted in 0..4 {
                let mut o = own();
                o.session = fixture_session(ff::Scope { shape, ..o.scope() });
                o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
                o.primary = primary;
                let mut io = Board { mask: Some(mask), ready: 1, ..Default::default() };
                let mut w = want_at(false, 0.0, 0.02);
                w.trig.ch = source + 1;
                w.chans = shape
                    .active()
                    .map(|(_, ch)| {
                        let i = ch.index();
                        let book = book_for(i);
                        let cal = book.cal(&ff::FIRST).unwrap();
                        let afe = ff::AfeShadow::new(ch, *o.afe.words());
                        if ch == primary {
                            (o.book, o.cal, o.afe) = (book, cal, afe);
                        } else {
                            o.others[i] = Some(Other { settings: o.settings, cal, book, afe, probe: 1.0 });
                        }
                        super::super::super::Chan {
                            ch: i + 1,
                            counter_level: (counted == i).then_some(0.1),
                            probe: if i == source { 1.0 } else { 10.0 },
                            ..w.chans[0].clone()
                        }
                    })
                    .collect();
                let out = shared(w);
                enable(&out, counted);
                assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1));
                assert_eq!(o.scope().shape, shape);
                if mask & (1 << counted) == 0 {
                    assert!(writes(&io, 0x2210).is_empty());
                    continue;
                }
                let c = counted as u32 + 1;
                assert_eq!(writes(&io, 0x2210), [1 | c << 5 | c << 10]);
                let settings = o.channel_state(counted).0;
                assert_eq!(settings.level_nv, if counted == source { 20_000_000 } else { 10_000_000 });
                let cal = o.others[counted].as_ref().map_or(&o.cal, |other| &other.cal);
                let a = ff::EdgeFilter::default().levels(&settings, wave(&settings, cal).0.effective).words().0;
                assert_eq!(writes(&io, ff::trig::LEVEL_A[counted]).last(), Some(&a));
            }
        }
    }
}

#[test]
fn counter_does_not_wait_for_a_trigger_or_publish_after_stop() {
    let mut o = own();
    let out = shared(want(false, false));
    enable(&out, FIXTURE_CHANNEL);
    let mut io = Board::default();
    o.serve_counter(&mut io, &out, 0);
    assert!(io.log.is_empty());
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    io.snapshot = [1_000_000, 1 << 31, 3_000_000, 0, 250, 0, 4_000_000, 1 << 31];
    for t in [0, 500_000, 850_000] {
        io.now = t;
        o.serve_counter(&mut io, &out, 0);
    }
    assert_eq!(lock(&out).counter.unwrap().period, Some(0.001));
    io.now = 1_200_000;
    o.serve_counter(&mut io, &out, 0);
    assert_eq!(writes(&io, 0x2218), [1, 1]);
    assert_eq!(lock(&out).mho_raw.counter_status.unwrap().0, "REPEAT");
    assert!(lock(&out).counter.is_none());
    lock(&out).counter_want.as_mut().unwrap().mode = 2;
    for t in [1_300_000, 1_800_000, 2_150_000] {
        io.now = t;
        o.serve_counter(&mut io, &out, 0);
    }
    assert_eq!(writes(&io, 0x2218), [1, 1]);
    assert_eq!(lock(&out).counter.unwrap().total, 0);
    lock(&out).hold = true;
    o.serve_counter(&mut io, &out, 0);
    assert!(lock(&out).counter.is_none());
    assert_eq!(writes(&io, 0x2210).last(), Some(&(1 | 4 << 10)));
}
