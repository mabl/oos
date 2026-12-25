// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The generation of the request between the screen and the owner: the screen and the owner on one thread, the
//! screen's steps run where the owner would be preempted (inside the read of the stream, between two commits, after
//! the publication), so every interleaving is deterministic.

use super::*;
use crate::model::{tscales, AcqMode, RunState, TrigMode, TrigType, WaveId, WhenKind, VSCALES};
use crate::scpi::Scpi;
use crate::ui::{testkit, Ui};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Edge,
    Pulse,
    Average,
    Counted,
}

/// The screen with its remote session, for steps taken from inside the owner's pass.
pub(super) struct Screen {
    pub ui: Ui,
    pub scpi: Scpi,
    pub cv: crate::gfx::Canvas,
}

impl Screen {
    /// One remote command line and the screen's step after it.
    pub(super) fn edit(&mut self, line: &str) {
        self.scpi.exec_line(&mut self.ui, &self.cv, line);
        self.ui.step(0.02);
    }

    /// One remote command line, without a step.
    pub(super) fn scpi_line(&mut self, line: &str) {
        self.scpi.exec_line(&mut self.ui, &self.cv, line);
    }

    pub(super) fn lit(&self) -> (usize, usize) {
        let lit = |map: &[u16]| map.iter().filter(|&&x| x > 0).count();
        (lit(&self.ui.ph.map[3]), lit(&self.ui.phz.map[3]))
    }
}

fn step_index(values: &[f32], value: f32) -> usize {
    values.iter().position(|&v| (v - value).abs() <= value * 1e-6).unwrap()
}

/// The own path on CH4 alone (the owner's fixture), at 200 us/div and 10k points in NORMAL, the request published by
/// one step of the screen.
pub(super) fn screen(out: &HwShared, kind: Kind, single: bool) -> Rc<RefCell<Screen>> {
    let mut s = unstepped(out, kind);
    if single {
        s.scpi.exec_line(&mut s.ui, &s.cv, ":SINGLE");
    }
    s.ui.step(0.02);
    let g = lock(out);
    let w = g.want.as_ref().unwrap();
    assert!(w.own_seeded && w.single == single && w.chans.iter().any(|c| c.ch == FIXTURE_CHANNEL + 1));
    drop(g);
    Rc::new(RefCell::new(s))
}

/// `screen` before its first step: nothing published yet.
pub(super) fn unstepped(out: &HwShared, kind: Kind) -> Screen {
    crate::board::mho::test_own_seeded();
    unseeded(out, kind)
}

/// `unstepped` before the screen holds the start's settings (`Want::own_seeded`): the owner waits.
pub(super) fn unseeded(out: &HwShared, kind: Kind) -> Screen {
    {
        let mut g = lock(out);
        g.mho_raw.own = true;
        g.mho_raw.owner = retained::Owner::Ready;
    }
    let mut ui = Ui::new(crate::wave::Source::Hw { shared: out.clone(), seen: 0 });
    let m = &mut ui.m;
    for (c, ch) in m.ch.iter_mut().enumerate() {
        ch.on = c == FIXTURE_CHANNEL;
    }
    let ch = &mut m.ch[FIXTURE_CHANNEL];
    (ch.probe, ch.offset, ch.vscale) = (1.0, 0.0, step_index(&VSCALES, 0.05));
    m.set_trigger_wave(WaveId::Ch(FIXTURE_CHANNEL), false);
    m.trig_level = 0.0;
    if kind == Kind::Pulse {
        (m.trig_type, m.trig_when, m.trig_t1, m.trig_t2) = (TrigType::Pulse, WhenKind::Gt, 400e-6, 550e-6);
    }
    m.tscale = step_index(&tscales(), 200e-6);
    m.mdepth = crate::model::mdepths().iter().position(|d| d.1 == 10_000).unwrap();
    m.set_sweep(TrigMode::Normal);
    m.run = RunState::Run;
    if matches!(kind, Kind::Average | Kind::Counted) {
        (m.acq, m.avg_count, m.avg_hw) = (AcqMode::Average, 2, true);
    }
    let (scpi, _, cv) = testkit::scpi_session();
    Screen { ui, scpi, cv }
}

pub(super) fn owner(kind: Kind) -> Own {
    let mut o = own();
    if kind == Kind::Counted {
        o.bench_average = average_single::Bench::Synthetic;
    }
    o
}

// Break it catches: a capture read across a change of the time base drawn as a record of the new one (in the read,
// between the reads of a batch, or queued), its rate and depth shown for the new setting, the request published only
// after a display path took the old frames, a Single, Pulse or Average capture of the old request completing the new
// one, a counted Average Single edited after its claim not ending in STOP.
#[test]
fn a_time_base_change_takes_no_capture_of_the_old_request() {
    use Kind::*;
    for (kind, single, frames, in_read) in [
        (Edge, false, 1, true),
        (Edge, false, 3, true),
        (Edge, true, 1, true),
        (Pulse, false, 1, true),
        (Pulse, false, 1, false),
        (Pulse, true, 1, false),
        (Average, false, 1, true),
        (Average, false, 1, false),
        (Average, true, 1, true),
        (Average, true, 1, false),
        (Counted, true, 1, true),
        (Counted, true, 1, false),
    ] {
        let case = format!("{kind:?} single={single} frames={frames} in_read={in_read}");
        let out: HwShared = Default::default();
        let s = screen(&out, kind, single);
        let mut o = owner(kind);
        let mut b = Board { ready: frames, counted_gate: kind == Counted, ..Default::default() };
        let revision = {
            let edit = s.clone();
            let changed = move || edit.borrow_mut().edit(":TIM:SCAL 1e-4");
            if in_read {
                b.after_read = Some(Box::new(changed));
                let revision = lock(&out).mho_raw.revision;
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm, "{case}");
                assert!(!o.session.has_capture_or_playback(), "{case}: stopped after the read");
                revision
            } else {
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(frames), "{case}");
                assert_eq!(lock(&out).queue.len(), frames as usize, "{case}");
                assert!(s.borrow().ui.src.hw_rate_depth().is_some(), "{case}");
                let revision = lock(&out).mho_raw.revision;
                changed();
                revision
            }
        };
        assert_eq!(o.session.pulse_active(), kind == Pulse, "{case}");
        s.borrow_mut().ui.step(0.02);
        let screen = s.borrow_mut();
        let g = lock(&out);
        assert!(g.queue.is_empty(), "{case}");
        assert_eq!(screen.ui.counts.records, 0, "{case}");
        assert_eq!(screen.lit(), (0, 0), "{case}");
        drop(g);
        assert_eq!(screen.ui.src.hw_rate_depth(), None, "{case}: no rate or depth of the old request");
        if kind == Counted {
            // A claimed counted shot ends in STOP without a replacement.
            let g = lock(&out);
            assert!(g.hold && g.frame.seq == 0, "{case}");
            drop(g);
            assert_eq!(screen.ui.m.run, RunState::Stop, "{case}");
            continue;
        }
        assert!(lock(&out).mho_raw.revision > revision, "{case}");
        assert!((lock(&out).want.as_ref().unwrap().tdiv - 1e-4).abs() < 1e-10, "{case}");
        // The new request is acquired and taken.
        drop(screen);
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        assert_eq!(screen.ui.counts.records, 1, "{case}");
        assert_eq!(screen.ui.src.hw_rate_depth(), Some((10e6, 10_000)), "{case}");
        assert!(screen.lit().0 > 0, "{case}");
    }
}

// Break it catches: frames of an Average request queued before the switch to Normal drawn by the zoom or the fast
// path, the rate of the Average record shown for Normal, the accepted trace cleared by the switch.
#[test]
fn queued_average_frames_are_not_drawn_after_normal_with_the_zoom_on() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Average, false);
    s.borrow_mut().ui.m.zoom = true;
    let mut o = owner(Kind::Average);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(screen.ui.counts.records, 1);
    let maps = (screen.ui.ph.map[3].clone(), screen.ui.phz.map[3].clone());
    assert!(screen.lit().0 > 0 && screen.lit().1 > 0);
    drop(screen);
    b.ready = 2;
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(2));
    let dropped = lock(&out).dropped;
    let mut screen = s.borrow_mut();
    screen.edit(":ACQuire:TYPE NORMal");
    assert_eq!(screen.ui.m.acq, AcqMode::Normal);
    screen.ui.step(0.02);
    assert_eq!(lock(&out).dropped, dropped + 2, "both queued Average frames left out");
    assert_eq!(screen.ui.counts.records, 1);
    assert!(screen.ui.ph.map[3] == maps.0 && screen.ui.phz.map[3] == maps.1, "the accepted trace stays, alone");
    assert_eq!(screen.ui.src.hw_rate_depth(), None);
}

// Break it catches: a position change within the sample the board already takes treated as a new request (the queued
// capture dropped), or one to the next sample not.
#[test]
fn a_position_within_the_same_sample_keeps_the_queued_capture() {
    for (to, kept) in [(-4.009e-6f32, true), (-4.02e-6, false)] {
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Edge, false);
        {
            let mut screen = s.borrow_mut();
            let m = &mut screen.ui.m;
            m.tscale = step_index(&tscales(), 2e-6);
            m.mdepth = crate::model::mdepths().iter().position(|d| d.1 == 1000).unwrap();
            m.delay = -4e-6;
            screen.ui.step(0.02);
        }
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let revision = lock(&out).mho_raw.revision;
        let mut screen = s.borrow_mut();
        screen.ui.m.delay = to;
        screen.ui.step(0.02);
        assert_eq!(lock(&out).mho_raw.revision == revision, kept, "{to}");
        assert_eq!(screen.ui.counts.records, u64::from(kept), "{to}");
    }
}

// Break it catches: a commit that checks the generation once for the whole batch (or not at all), the frames of a
// batch after a change published, the retained record of a batch set although its last frame was left out.
#[test]
fn a_change_between_two_frames_of_a_batch_takes_the_rest_out() {
    let out = shared(want_at(false, 0.0, 0.0));
    let shape = ff::AcquisitionShape::Single(ff::AnalogChannel::Ch4);
    lock(&out).mho_raw.shape = Some(shape);
    let revision = {
        let mut g = lock(&out);
        sync(&mut g);
        g.mho_raw.revision
    };
    let record = |seq| retained::Record {
        seq,
        slot: 0,
        conversion: ff::Conversion::direct(shape, ff::view(&ff::FIRST_HORIZONTAL).unwrap(), |_| (own().settings, 1.0)),
    };
    let mut seq = 0;
    let changed = out.clone();
    let frames = (0..3).map(|i| {
        if i == 1 {
            lock(&changed).want.as_mut().unwrap().tdiv = 1e-4;
        }
        Ok(Frame { dt: 2e-7, ..Frame::default() })
    });
    assert!(!commit(&out, &mut seq, (revision, 0), frames, Some(record(3))).unwrap());
    let g = lock(&out);
    assert_eq!((seq, g.decoded, g.frame.seq), (1, 1, 1), "the first frame only");
    assert!(g.queue.is_empty() && g.mho_raw.record.is_none(), "the published frame left out with the change");
    assert_eq!(g.mho_raw.revision, revision + 1);
    drop(g);
    let frames = (0..3).map(|_| Ok(Frame { dt: 1e-7, ..Frame::default() }));
    let revision = revision + 1;
    assert!(commit(&out, &mut seq, (revision, 0), frames, Some(record(4))).unwrap());
    let g = lock(&out);
    assert_eq!(g.queue.iter().map(|f| f.seq).collect::<Vec<_>>(), [2, 3, 4]);
    assert_eq!(g.mho_raw.record.map(|r| r.seq), Some(4));
    assert_eq!(g.mho_raw.frame_revision, Some(revision));
}

// Break it catches: STOP during the read of an edge capture taking its frame out (the newest of the run, which the
// STOP's final request waits for), a held owner moving the generation.
#[test]
fn stop_during_an_edge_read_keeps_its_frame() {
    let out = shared(want_at(false, 0.0, 0.0));
    let mut o = own();
    let stop = out.clone();
    let mut b = Board { ready: 1, after_read: Some(Box::new(move || lock(&stop).hold = true)), ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let revision = lock(&out).mho_raw.revision;
    assert_eq!(lock(&out).queue.len(), 1);
    lock(&out).want.as_mut().unwrap().tdiv = 1e-4;
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    let g = lock(&out);
    assert_eq!((g.queue.len(), g.mho_raw.revision), (1, revision), "a held request is compared at its release");
}

// Break it catches: a held pass that, after a blocking page read, answers a final request or empties a request the
// screen published during the read (a RUN, then STOP again), so that the next STOP is answered before its frame or
// RUN arms nothing.
#[test]
fn a_page_read_does_not_answer_a_newer_request() {
    for again in [false, true] {
        let out = shared(want_at(false, 0.0, 0.0));
        let mut o = own();
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let (reply, result) = std::sync::mpsc::sync_channel(1);
        {
            let mut g = lock(&out);
            (g.hold, g.final_req) = (true, 1);
            g.mho_raw.record = Some(retained::Record {
                seq: o.seq,
                slot: 0,
                conversion: ff::Conversion::direct(o.scope().shape, o.view, |_| (o.settings, 1.0)),
            });
            let expires = std::time::Instant::now() + std::time::Duration::from_secs(3600);
            g.mho_raw.page = Some(retained::Page { seq: o.seq, channel: 3, range: 0..8, expires, reply });
        }
        let screen = out.clone();
        b.after_read = Some(Box::new(move || {
            let mut g = lock(&screen);
            // RUN: the release with the request; with `again` STOP once more, with the next final request.
            g.hold = again;
            g.final_req = 2;
            g.want = Some(want_at(false, 0.0, 0.0));
        }));
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        assert!(result.try_recv().unwrap().is_ok(), "the page read");
        let g = lock(&out);
        assert_eq!(g.final_ack, 0, "again={again}: neither request answered by the held pass");
        assert!(g.want.is_some(), "again={again}: the published request stays");
        drop(g);
        if again {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            assert_eq!(lock(&out).final_ack, 2, "the next held pass answers it");
        }
    }
}

// Break it catches: a stored-reference session playing in RUN or Single releasing the own path from an acknowledged
// STOP, or publishing the live request, so that the owner arms behind the reference.
#[test]
fn a_reference_session_keeps_the_own_path_held() {
    for single in [false, true] {
        let line = if single { "Single" } else { "RUN" };
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Edge, false);
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        screen.edit(":STOP");
        drop(screen);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
        let g = lock(&out);
        assert!(g.want.is_none() && g.final_ack == g.final_req, "acknowledged STOP");
        drop(g);
        let mut screen = s.borrow_mut();
        screen.ui.set_offline(true);
        // The reference session plays: the screen runs, on its own records.
        if single {
            screen.ui.m.set_sweep(TrigMode::Single);
        }
        screen.ui.m.run = RunState::Run;
        screen.ui.step(0.02);
        screen.ui.step(0.02);
        assert_eq!(screen.ui.m.run, RunState::Run, "{line}");
        drop(screen);
        let g = lock(&out);
        assert!(g.hold && g.want.is_none(), "{line}: held, nothing published");
        drop(g);
        let n = b.log.len();
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{line}");
        assert!(!b.log[n..].iter().any(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0), "{line}");
    }
}

// Break it catches: a Single armed with the hand-over's settings before the screen held them (G-ACQ-58), and the
// Single counted as done before the screen's request came (the screen waits for ever).
#[test]
fn a_single_is_armed_only_once_the_screen_holds_the_starts_settings() {
    let mut early = want(false, true);
    early.own_seeded = false;
    let out = shared(early);
    let mut o = own();
    let mut b = Board { ready: 1, ..Default::default() };
    for _ in 0..2 {
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "nothing before seeding");
    }
    assert!(b.reads.is_empty() && lock(&out).queue.is_empty() && !o.session.has_capture_or_playback());
    lock(&out).want = Some(want(false, true));
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "the Single of the seeded screen");
    assert_eq!(lock(&out).queue.len(), 1, "only the frame of the screen's request");
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
}

// Break it catches: a hand-over of one input (or of any group) armed before the screen held the start's settings, in
// AUTO, NORMAL or SINGLE, for every capture mask and comparator the own start can hand over (G-ACQ-58).
#[test]
fn no_layout_arms_before_the_screen_holds_the_starts_settings() {
    for mask in 1u32..=15 {
        for source in (0..4).filter(|i| mask & (1 << i) != 0) {
            let primary = ff::AnalogChannel::from_index(source).unwrap();
            let shape = ff::AcquisitionShape::from_mask(mask, primary).unwrap();
            let mut o = own();
            o.session = fixture_session(ff::Scope { shape, ..o.scope() });
            o.primary = primary;
            o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
            for (_, ch) in shape.active() {
                let book = book_for(ch.index());
                let cal = book.cal(&ff::FIRST).unwrap();
                let afe = ff::AfeShadow::new(ch, *o.afe.words());
                if ch == primary {
                    (o.book, o.cal, o.afe) = (book, cal, afe);
                } else {
                    o.others[ch.index()] = Some(Other { settings: o.settings, cal, book, afe, probe: 1.0 });
                }
            }
            for (auto, single) in [(true, false), (false, false), (false, true)] {
                let mut w = want(auto, single);
                (w.own_seeded, w.trig.ch) = (false, source + 1);
                let out = shared(w);
                let mut b = Board { mask: Some(mask), ready: 1, ..Default::default() };
                for _ in 0..2 {
                    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{mask:#x} CH{}", source + 1);
                }
                let armed = b.log.iter().any(|&(op, r, v)| op == 'w' && r == 0x4004 && v & ff::SCU_RUN != 0);
                assert!(b.reads.is_empty() && !armed && lock(&out).queue.is_empty(), "{mask:#x} CH{}", source + 1);
            }
        }
    }
}

// Break it catches: STOP and RUN with unchanged settings, both while an edge or pulse read is in flight, taking the
// capture of the run before as the first record of the new run.
#[test]
fn a_capture_read_across_stop_and_run_is_not_a_record_of_the_new_run() {
    for kind in [Kind::Edge, Kind::Pulse] {
        for setup in [None, Some(":ACQ:MDEP AUTO;:TIM:SCAL 1e-9"), Some(":TIM:SCAL 5e-8;:ACQ:MDEP 1K")] {
            crate::board::mho::test_fast_1k(setup.is_some());
            read_across_stop_and_run(kind, setup);
        }
    }
}

fn read_across_stop_and_run(kind: Kind, setup: Option<&str>) {
    let out: HwShared = Default::default();
    let s = screen(&out, kind, false);
    if let Some(line) = setup {
        s.borrow_mut().edit(line);
    }
    let mut o = owner(kind);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    if setup.is_some() {
        assert_eq!((o.view.depth, o.view.rate, o.view.run_frames), (1000, ff::RATE_MAX, 2080));
        assert_eq!(o.session.pulse_active(), matches!(kind, Kind::Pulse));
    }
    s.borrow_mut().ui.step(0.02);
    assert_eq!(s.borrow().ui.counts.records, 1, "{kind:?}: one accepted trace");
    let edit = s.clone();
    b.after_read = Some(Box::new(move || {
        let mut screen = edit.borrow_mut();
        screen.edit(":STOP");
        screen.edit(":RUN");
    }));
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm, "{kind:?}");
    let mut screen = s.borrow_mut();
    screen.ui.step(0.02);
    assert_eq!(screen.ui.counts.records, 1, "{kind:?}: nothing of the run before");
    drop(screen);
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{kind:?}");
    s.borrow_mut().ui.step(0.02);
    assert_eq!(s.borrow().ui.counts.records, 2, "{kind:?}: the new run's capture");
}

// Break it catches: the edge slope, which a pulse trigger does not use, changing the request: a waiting pulse capture
// stopped, or a queued one dropped.
#[test]
fn the_edge_slope_does_not_change_a_pulse_request() {
    let mut w = want_at(false, 0.0, 0.0);
    w.trig.pulse = crate::board::Board::want(&super::super::super::Mho, &pulse_model()).trig.pulse;
    assert!(w.trig.pulse.is_some_and(|p| p.is_ok()));
    let out = shared(w.clone());
    let mut slope = w;
    slope.trig.slope = Slope::Falling;
    let mut b = Board { gate_after: 3, ready: 1, ..Default::default() };
    let mut o = own();
    let mut looks = 0;
    let mut io = Watch { b: &mut b, at: 1, out: out.clone(), looks: &mut looks, swap: Some(slope) };
    assert_eq!(o.pass(&mut io, &out, &mut ok).unwrap(), Pass::Published(1), "waiting: kept");
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Pulse, false);
    let mut o = owner(Kind::Pulse);
    let mut b = Board { ready: 1, ..Default::default() };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
    let revision = lock(&out).mho_raw.revision;
    let mut screen = s.borrow_mut();
    screen.ui.m.slope = crate::model::Slope::Fall;
    screen.ui.step(0.02);
    assert_eq!(lock(&out).mho_raw.revision, revision, "queued: kept");
    assert_eq!(screen.ui.counts.records, 1);
}

fn pulse_model() -> crate::model::Model {
    let mut m = crate::model::Model::default();
    (m.trig_type, m.trig_when, m.trig_t1, m.trig_t2) = (TrigType::Pulse, WhenKind::Gt, 400e-6, 550e-6);
    m
}

// The old owner's cancellation follows the CLEAR. It cannot replace the receipt carried to the new stamp.
#[test]
fn clear_during_a_counted_read_stops_the_shot_under_the_new_stamp() {
    let out: HwShared = Default::default();
    let s = screen(&out, Kind::Counted, true);
    let mut o = owner(Kind::Counted);
    let edit = s.clone();
    let old = lock(&out).stamp;
    let mut b = Board {
        ready: 1,
        counted_gate: true,
        after_read: Some(Box::new(move || {
            let Screen { ui, scpi, cv } = &mut *edit.borrow_mut();
            scpi.exec_line(ui, cv, ":CLEar");
        })),
        ..Default::default()
    };
    assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm);
    {
        let g = lock(&out);
        assert_ne!(g.stamp, old);
        assert_eq!(g.mho_raw.average_abort, Some(g.stamp));
        assert!(g.want.is_none() && g.queue.is_empty());
    }
    for _ in 0..3 {
        s.borrow_mut().ui.step(0.02);
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
    }
    assert_eq!(s.borrow().ui.m.run, RunState::Stop);
    assert_eq!(b.reads.len(), 1);
    assert_eq!(s.borrow().ui.counts.records, 0);
}

// Break it catches: CLEAR during an edge read, in RUN or in Single, letting the capture read before it fill the cleared
// screen, or leaving no fresh capture (RUN) or no completion (Single) after it.
#[test]
fn clear_during_a_read_takes_that_capture_out() {
    for single in [false, true] {
        let out: HwShared = Default::default();
        let s = screen(&out, Kind::Edge, single);
        let mut o = owner(Kind::Edge);
        let edit = s.clone();
        let mut b = Board {
            ready: 1,
            after_read: Some(Box::new(move || edit.borrow_mut().edit(":CLEar"))),
            ..Default::default()
        };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm, "single={single}");
        s.borrow_mut().ui.step(0.02);
        assert_eq!(s.borrow().ui.counts.records, 0, "single={single}");
        assert_eq!(s.borrow().lit(), (0, 0), "single={single}");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "single={single}: a fresh capture");
        let mut screen = s.borrow_mut();
        screen.ui.step(0.02);
        assert_eq!(screen.ui.counts.records, 1, "single={single}");
        assert!(screen.lit().0 > 0);
        if single {
            screen.ui.step(0.02);
            assert_eq!(screen.ui.m.run, RunState::Stop, "the Single completes");
        }
    }
}
