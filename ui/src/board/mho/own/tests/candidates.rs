// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! An ordinary Single's candidates: the screen and the owner on one thread (`requests`), the board answering its
//! first `flat_reads` reads with a level below the zone and the trigger, the next with the ramp.

use super::requests::{owner, screen, Kind, Screen};
use super::*;
use crate::model::RunState;
use crate::ui::OperationState::{Cancelled, Complete, Pending};
use std::cell::RefCell;
use std::rc::Rc;

/// The own path in RUN with a zone around the ramp's start (`zone`) and `segments` software segments, in Peak (`peak`),
/// then Single.
fn single(out: &HwShared, kind: Kind, zone: bool, segments: usize, peak: bool) -> Rc<RefCell<Screen>> {
    let s = screen(out, kind, false);
    {
        let mut screen = s.borrow_mut();
        let m = &mut screen.ui.m;
        m.segments = segments;
        if peak {
            m.acq = crate::model::AcqMode::Peak;
        }
        if zone {
            m.zones[0] = crate::zone::Zone {
                src: FIXTURE_CHANNEL,
                on: true,
                inside: true,
                pts: vec![(-7e-4, -1e-4), (1e-4, 0.1)],
            };
        }
        screen.edit(":SINGLE");
        let m = &screen.ui.m;
        assert_eq!((m.segments, m.zones[0].on, m.acq == crate::model::AcqMode::Peak), (segments, zone, peak), "kept");
    }
    s
}

fn run(screen: &Screen) -> RunState {
    screen.ui.m.run
}

// Break it catches: the owner holding after the first candidate when the screen rejects it (a zone miss) or needs more
// (segments), a next candidate taken before the screen consumed the last, a new stamp or receipt per candidate, a
// capture after the final one, a next trial taken as a new request, the stopped record of another candidate behind the
// final one.
#[test]
fn a_rejected_or_partial_candidate_takes_the_next_one_of_the_same_single() {
    use Kind::*;
    for (kind, zone, segments, peak) in [
        (Edge, true, 0, false),
        (Pulse, true, 0, false),
        (Average, true, 0, false),
        (Counted, true, 0, false),
        (Edge, false, 2, false),
        (Pulse, false, 2, false),
        (Edge, true, 2, false),
        (Pulse, true, 2, false),
        (Edge, true, 0, true),
        (Edge, false, 2, true),
    ] {
        let case = format!("{kind:?} zone={zone} segments={segments} peak={peak}");
        let out: HwShared = Default::default();
        let s = single(&out, kind, zone, segments, peak);
        let mut o = owner(kind);
        let flat_reads = usize::from(zone);
        let mut b = Board { ready: 1, flat_reads, counted_gate: kind == Counted, ..Default::default() };
        let candidates = flat_reads + segments.max(1);
        let (receipt, stamp) = {
            let screen = s.borrow();
            (screen.ui.scpi_operations(), screen.ui.m.hw_stamp)
        };
        let mut revision = None;
        for i in 0..candidates {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}: candidate {i}");
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}: one at a time, {i}");
            let now = lock(&out).mho_raw.revision;
            assert_eq!(*revision.get_or_insert(now), now, "{case}: a next trial is no new request, {i}");
            let mut screen = s.borrow_mut();
            assert_eq!(receipt.state(&screen.ui), Pending, "{case}: {i}");
            screen.ui.step(0.02);
            assert_eq!(screen.ui.m.hw_stamp, stamp, "{case}: one stamp for every candidate");
            let last = i + 1 == candidates;
            assert_eq!(receipt.state(&screen.ui), if last { Complete } else { Pending }, "{case}: {i}");
            assert_eq!(run(&screen), if last { RunState::Stop } else { RunState::Run }, "{case}: {i}");
            assert_eq!(screen.ui.counts.records, (i + 1).saturating_sub(flat_reads) as u64, "{case}: {i}");
        }
        let seq = lock(&out).frame.seq;
        for _ in 0..3 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}: nothing after the final");
            s.borrow_mut().ui.step(0.02);
        }
        let g = lock(&out);
        assert!(g.hold && g.queue.is_empty() && g.frame.seq == seq, "{case}");
        assert_eq!(Some(g.mho_raw.revision), revision, "{case}: nor is the end of the Single");
        assert_eq!(
            g.mho_raw.record.map(|r| r.seq),
            peak.then_some(seq),
            "{case}: the final candidate's stopped record"
        );
        drop(g);
        assert_eq!(b.reads.len(), candidates, "{case}");
    }
}

/// Stops or restarts the Single the remote way `how` between the first and the second segment.
fn restart(s: &Rc<RefCell<Screen>>, o: &mut Own, b: &mut Board, out: &HwShared, how: &str) {
    let mut screen = s.borrow_mut();
    let screen = &mut *screen;
    let line = match how {
        "running" => ":SINGLE",
        "inline" => ":STOP;:SINGLE",
        "stepped" => {
            screen.edit(":STOP");
            assert_eq!(o.pass(b, out, &mut ok).unwrap(), Pass::Held, "{how}");
            screen.ui.step(0.02);
            ":SINGLE"
        }
        _ => unreachable!(),
    };
    screen.scpi.exec_line(&mut screen.ui, &screen.cv, line);
}

// Break it catches: a Single pressed again (while running, after a STOP the screen did not see, or after a STOP it did)
// completing on the segments of the old set, the old receipt completed by the new set, a candidate of the old Single
// read across the new Single's press published.
#[test]
fn a_new_single_starts_a_fresh_set_of_segments() {
    for how in ["running", "inline", "stepped", "in-read"] {
        let out: HwShared = Default::default();
        let s = single(&out, Kind::Edge, false, 2, false);
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{how}");
        let old = s.borrow().ui.scpi_operations();
        s.borrow_mut().ui.step(0.02);
        assert_eq!((s.borrow().ui.counts.records, old.state(&s.borrow().ui)), (1, Pending), "{how}");
        if how == "in-read" {
            let press = s.clone();
            b.after_read = Some(Box::new(move || {
                let mut screen = press.borrow_mut();
                let screen = &mut *screen;
                screen.scpi.exec_line(&mut screen.ui, &screen.cv, ":SINGLE");
                screen.ui.step(0.02);
            }));
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Rearm, "{how}");
            assert!(lock(&out).queue.is_empty(), "{how}: the old Single's second candidate left out");
        } else {
            restart(&s, &mut o, &mut b, &out, how);
        }
        let new = s.borrow().ui.scpi_operations();
        assert_eq!(old.state(&s.borrow().ui), Cancelled, "{how}");
        s.borrow_mut().ui.step(0.02);
        for i in 0..2 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{how}: {i}");
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{how}: {i}");
            let mut screen = s.borrow_mut();
            screen.ui.step(0.02);
            assert_eq!(screen.ui.counts.records, 2 + i as u64, "{how}: {i}");
            assert_eq!(new.state(&screen.ui), if i == 1 { Complete } else { Pending }, "{how}: {i}, a fresh set");
            assert_eq!(old.state(&screen.ui), Cancelled, "{how}: {i}");
        }
        assert_eq!(run(&s.borrow()), RunState::Stop, "{how}");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{how}");
        assert_eq!(b.reads.len(), if how == "in-read" { 4 } else { 3 }, "{how}");
    }
}

// Break it catches: a next candidate armed after STOP (asked for before it, or by a step that saw the STOP, also after
// later trials), a fresh Single starting from the old one's trials, the stopped Single's receipt completed by the
// fresh one.
#[test]
fn stop_between_candidates_arms_nothing_until_a_fresh_single() {
    for misses in [0, 1, 2] {
        let case = format!("misses={misses}");
        let out: HwShared = Default::default();
        let s = single(&out, Kind::Edge, true, 0, false);
        let mut o = owner(Kind::Edge);
        let before = misses.max(1);
        let mut b = Board { ready: 1, flat_reads: before + 1, ..Default::default() };
        let old = s.borrow().ui.scpi_operations();
        for i in 0..before {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}: {i}");
            if i < misses {
                // the zone miss asks for the next candidate, which the STOP withdraws before the owner arms it
                s.borrow_mut().ui.step(0.02);
                assert_eq!(lock(&out).mho_raw.single_trials.map(|t| t.1), Some(i as u64 + 1), "{case}: {i}");
            }
        }
        s.borrow_mut().edit(":STOP");
        assert_eq!(old.state(&s.borrow().ui), Cancelled, "{case}");
        for _ in 0..3 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}");
            s.borrow_mut().ui.step(0.02);
        }
        assert_eq!((b.reads.len(), s.borrow().ui.counts.records), (before, 0), "{case}");
        s.borrow_mut().edit(":SINGLE");
        let new = s.borrow().ui.scpi_operations();
        for (i, last) in [(1, false), (2, true)] {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}: {i}");
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}: {i}");
            s.borrow_mut().ui.step(0.02);
            assert_eq!(new.state(&s.borrow().ui), if last { Complete } else { Pending }, "{case}: {i}");
        }
        assert_eq!((b.reads.len(), s.borrow().ui.counts.records), (before + 2, 1), "{case}");
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}");
        assert_eq!(old.state(&s.borrow().ui), Cancelled, "{case}");
    }
}

// Break it catches: an owner that looked before the screen's STOP (held, or withdrawing the next trial on an empty
// screen) clearing the accepted candidate's stopped record and arming over it, because STOP keeps the generation.
#[test]
fn stop_after_the_owners_look_arms_nothing_and_keeps_the_accepted_record() {
    for (zone, segments, peak) in [(false, 2, true), (true, 0, false)] {
        let case = format!("zone={zone} segments={segments} peak={peak}");
        let out: HwShared = Default::default();
        let s = single(&out, Kind::Edge, zone, segments, peak);
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, flat_reads: usize::from(zone), ..Default::default() };
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{case}");
        s.borrow_mut().ui.step(0.02);
        assert_eq!(s.borrow().ui.counts.records, u64::from(!zone), "{case}");
        let record = lock(&out).mho_raw.record.map(|r| r.seq);
        assert_eq!(record.is_some(), peak, "{case}");
        // the owner's look at the next trial, then the screen's STOP before the owner takes the lock that arms
        let now = asked(&out, o.scope(), o.primary).unwrap();
        assert_eq!((now.hold, now.trial), (false, 1), "{case}");
        s.borrow_mut().edit(":STOP");
        assert!(lock(&out).hold, "{case}: STOP holds even before the first hit");
        let range = ff::CaptureRange::new(o.view.cap, 0, std::num::NonZeroU32::new(1).unwrap()).unwrap();
        assert_eq!(o.claim(&out, &now, false, range), None, "{case}");
        assert_eq!(lock(&out).mho_raw.record.map(|r| r.seq), record, "{case}: the accepted record kept");
        for _ in 0..2 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{case}");
            s.borrow_mut().ui.step(0.02);
        }
        assert_eq!(lock(&out).mho_raw.record.map(|r| r.seq), record, "{case}");
        assert_eq!(b.reads.len(), 1, "{case}");
    }
}

// Break it catches: the segments or a zone changed from the panel (which edits the model without a settings edit)
// while a Single runs, completing it on segments counted before the change, or on a candidate the old zone qualified,
// under the old receipt.
#[test]
fn a_panel_edit_of_segments_or_zones_starts_the_single_again() {
    for edit in ["segments", "zone drawn", "zone cleared"] {
        let out: HwShared = Default::default();
        let zone = edit != "segments";
        let s = single(&out, Kind::Edge, zone, 2, false);
        let mut o = owner(Kind::Edge);
        let mut b = Board { ready: 1, ..Default::default() };
        if edit == "segments" {
            // a finished set, segments off, then a Single that misses its zone before the panel asks for segments
            for _ in 0..2 {
                assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{edit}");
                s.borrow_mut().ui.step(0.02);
            }
            assert_eq!(run(&s.borrow()), RunState::Stop, "{edit}");
            let mut screen = s.borrow_mut();
            screen.ui.m.segments = 0;
            screen.ui.m.zones[0] = crate::zone::Zone {
                src: FIXTURE_CHANNEL,
                on: true,
                inside: true,
                pts: vec![(-7e-4, -1e-4), (1e-4, 0.1)],
            };
            screen.edit(":SINGLE");
            b.flat_reads = b.reads.len() + 1;
        }
        let old = s.borrow().ui.scpi_operations();
        let records = s.borrow().ui.counts.records;
        assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{edit}");
        s.borrow_mut().ui.step(0.02);
        assert_eq!(s.borrow().ui.counts.records, records + u64::from(edit != "segments"), "{edit}");
        {
            let mut screen = s.borrow_mut();
            let m = &mut screen.ui.m;
            match edit {
                "segments" => m.segments = 2,
                "zone drawn" => m.zones[0].pts = vec![(-7e-4, -1e-4), (2e-4, 0.1)],
                _ => m.zones[0] = crate::zone::Zone { src: FIXTURE_CHANNEL, ..Default::default() },
            }
            screen.ui.step(0.02);
            assert_eq!(old.state(&screen.ui), Cancelled, "{edit}: a settings edit of the Single");
        }
        let new = s.borrow().ui.scpi_operations();
        for i in 0..2 {
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1), "{edit}: {i}");
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held, "{edit}: {i}");
            s.borrow_mut().ui.step(0.02);
            assert_eq!(new.state(&s.borrow().ui), if i == 1 { Complete } else { Pending }, "{edit}: {i}, a fresh set");
        }
        assert_eq!(run(&s.borrow()), RunState::Stop, "{edit}");
    }
}
