// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::super::{adc_start, Board, HwShared, Pass};
use super::*;

fn shadows(o: &Own) -> Shadows {
    let afe = std::array::from_fn(|i| {
        let ch = ff::AnalogChannel::from_index(i).unwrap();
        if ch == o.primary {
            o.afe
        } else {
            o.others[i].as_ref().map_or_else(|| ff::AfeShadow::new(ch, [0; 64]), |other| other.afe)
        }
    });
    Shadows { adc: adc_start::Shadows { logical: [[0; 128]; 2], written: [[None; 128]; 2] }, afe }
}

fn board() -> (HwShared, Board) {
    let out: HwShared = std::sync::Arc::new(std::sync::Mutex::new(ready()));
    let io = Board {
        mask: Some(9),
        pair: true,
        ready: 1,
        counted_gate: true,
        counter_lock: Some(out.clone()),
        ..Board::default()
    };
    (out, io)
}

#[test]
fn playback_stops_before_entering_a_pair_and_swapping_its_source() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut state = shadows(&o);
    let mut pending = Pending::default();
    io.pair = false;
    o.session.arm_simulated_layout(&mut io).unwrap();
    o.session.armed().unwrap().read(&mut io, 1).unwrap();
    assert!(o.session.has_capture_or_playback());
    io.pair = true;
    for (display, source) in [(1, 3), (9, 0)] {
        let mut r = request(display, source, None);
        r.settings.inputs[3].probe = 10.;
        let token = publish(&mut pending, &mut lock(&out), &start, &o, r);
        io.log.clear();
        let reads = io.reads.len();
        assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Published(1));
        assert_eq!(io.reads.len(), reads + 1);
        let stop = io.log.iter().position(|e| e.0 == 'w' && e.1 == 0x4004).unwrap();
        let change = io.log.iter().position(|e| matches!(e.0, 'a' | 'g') || e.1 == 0x2004).unwrap();
        assert!(stop < change);
        assert_eq!(io.log.iter().any(|e| e.1 == 0x3000), source == 3);
        assert_eq!(o.primary.index(), source);
        assert_eq!(o.scope().mask(), 9);
        assert_eq!(o.conversion(), pending.next.as_ref().unwrap().result.as_ref().unwrap().conversion);
        let g = lock(&out);
        assert_eq!(g.queue.len(), 1);
        assert_eq!(g.frame.ch[0].len(), 10_000);
        assert_eq!(g.frame.ch[3].is_empty(), display == 1);
        assert_eq!(g.frame.range[3].is_none(), display == 1);
        assert_eq!(g.frame.own_scale[3].is_none(), display == 1);
        assert_eq!(g.frame.seq, o.seq);
    }
}

#[test]
fn rejected_shadows_leave_the_record_and_session_available() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut pending = Pending::default();
    let token = publish(&mut pending, &mut lock(&out), &start, &o, request(9, 3, None));
    lock(&out).mho_raw.record = Some(retained::Record { seq: 8, slot: 0, conversion: o.conversion() });
    for bad in 0..3 {
        let mut state = shadows(&o);
        match bad {
            0 => {
                let mut words = [0; 64];
                words[0x2f] = 1;
                state.afe[3] = ff::AfeShadow::new(ff::AnalogChannel::Ch4, words);
            }
            1 => state.adc.logical[1][0x15] = 0x80,
            _ => state.adc.logical[0][0x14] = 0x800,
        }
        let before = state.adc.clone();
        assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Held);
        assert_eq!(state.adc, before);
        assert!(io.log.is_empty());
        assert_eq!(lock(&out).mho_raw.record.unwrap().seq, 8);
        assert!(o.session.configured().is_ok());
    }
    let mut state = shadows(&o);
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Published(1));
    assert!(io.afe.iter().any(|a| a.0 == 3));
    assert_eq!(state.afe[3], o.afe);
    assert!(state.adc.written[0][0x54].is_some());
    let before = io.log.len();
    // Narrowing leaves the low delay half set by this pair.
    let token = publish(&mut pending, &mut lock(&out), &start, &o, request(1, 0, None));
    assert!(pending.hold(&lock(&out), &mut o, token).contains("delay_low: true"));
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Held);
    assert_eq!(io.log.len(), before);
}

#[test]
fn prior_high_rate_history_refuses_before_idle() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut scope = o.scope();
    scope.fpga.adjust |= 16;
    o.session = fixture_session(scope);
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    let token = publish(&mut pending, &mut lock(&out), &start, &o, request(9, 3, None));
    assert!(pending.hold(&lock(&out), &mut o, token).contains("high-rate"));
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Held);
    assert!(io.log.is_empty());
}

#[test]
fn a_stopped_window_keeps_its_conversion_across_an_edit() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    let mut r = request(9, 3, None);
    r.settings.time = crate::model::tscales().iter().position(|&s| s == 10e-6).unwrap();
    r.settings.inputs[3].probe = 10.;
    r.settings.sweep = TrigMode::Single;
    let token = publish(&mut pending, &mut lock(&out), &start, &o, r);
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Published(1));
    let conversion = o.conversion();
    assert_eq!(conversion.input(3).unwrap().1, 10.);
    assert!(!o.session.has_capture_or_playback());
    lock(&out).hold = true;
    let token = publish(&mut pending, &mut lock(&out), &start, &o, request(9, 0, None));
    let before = io.log.len();
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Held);
    assert_eq!(io.log.len(), before);
    let record = lock(&out).mho_raw.record.unwrap();
    assert_eq!((record.seq, record.slot, record.conversion), (1, 0, conversion));
}

#[test]
fn a_surviving_counter_source_starts_again_after_the_transition() {
    let (mut start, fixture_owner) = fixture();
    let (mut o, out, mut io) = super::super::counter::counting(0);
    o.average_unit = fixture_owner.average_unit;
    start.shape = o.scope().shape;
    io.mask = Some(9);
    io.pair = true;
    io.counted_gate = true;
    io.counter_lock = Some(out.clone());
    io.log.clear();
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    let token = publish(&mut pending, &mut lock(&out), &start, &o, request(1, 0, Some(3)));
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Published(1));
    let g = lock(&out);
    assert!(g.counter.is_none() && g.frame.ch[3].is_empty());
    let revision = g.mho_raw.revision;
    drop(g);
    let at = |word| io.log.iter().position(|&e| e == ('w', 0x2210, word)).unwrap();
    let adc = io.log.iter().position(|e| e.1 == 0x3000).unwrap();
    assert!(at(0x1001) < adc && adc < at(0x1081));
    let t = io.now;
    for elapsed in [400_000, 500_000, 849_999, 850_000] {
        io.now = t + elapsed;
        o.serve_counter(&mut io, &out, revision);
        assert_eq!(lock(&out).counter.is_some(), elapsed == 850_000);
    }
    assert_eq!(super::super::writes(&io, 0x2210), [0x1001, 0x1081, 0x1084, 0x1081]);
}
