// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

fn hook(out: &HwShared, f: impl FnOnce(&mut Shared) + 'static) -> Box<dyn FnOnce()> {
    let shared = out.clone();
    Box::new(move || f(&mut shared.try_lock().expect("lock held during board I/O")))
}

fn edit(g: &mut Shared) {
    let _ = Generation::accept(g, request(9, 0, None));
}

fn stop(g: &mut Shared) {
    g.hold = true;
    g.final_req += 1;
}

#[test]
fn stop_before_read_admission_prevents_playback() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    let token = publish(&mut pending, &mut lock(&out), &start, &o, window(9));
    io.on_poll = Some(hook(&out, stop));
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Rearm);
    assert!(io.reads.is_empty());
    assert!(!io.log.contains(&('w', 0x400c, 0x6000_0000)));
    assert!(lock(&out).mho_raw.record.is_none());
    assert!(o.session.configured().is_ok());
}

#[test]
fn admitted_normal_read_survives_stop_and_stopped_edits_only() {
    for case in ["stop", "stopped edit", "resume", "running edit"] {
        let (start, mut o) = fixture();
        let (out, mut io) = board();
        let mut pending = Pending::default();
        let mut state = shadows(&o);
        let token = publish(&mut pending, &mut lock(&out), &start, &o, window(9));
        io.after_read = Some(hook(&out, move |g| {
            if case == "running edit" {
                edit(g);
            }
            stop(g);
            if case == "stopped edit" {
                edit(g);
            }
            if case == "resume" {
                g.hold = false;
                super::super::super::advance(g);
            }
        }));
        let result = pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap();
        let g = lock(&out);
        assert_eq!(io.reads.len(), 1);
        assert_eq!(g.final_ack, 0);
        if matches!(case, "stop" | "stopped edit") {
            assert_eq!(result, Pass::Published(1), "{case}");
            assert_eq!((g.mho_raw.frame_revision, g.queue.len(), o.seq), (Some(1), 1, 1));
            let record = g.mho_raw.record.unwrap();
            assert_eq!((record.seq, record.slot, record.conversion), (1, 0, o.conversion()));
            assert_eq!(record.input(3).unwrap().1, 10.);
        } else {
            assert_eq!(result, Pass::Rearm, "{case}");
            assert!(g.queue.is_empty() && g.mho_raw.record.is_none());
        }
    }
}

fn supersede(arm: bool) {
    let (start, mut o) = fixture();
    crate::board::mho::test_own_hold(1, 0);
    let (out, mut io) = board();
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    let token = publish(&mut pending, &mut lock(&out), &start, &o, request(1, 0, Some(3)));
    if arm {
        io.on_arm = Some(hook(&out, edit));
    } else {
        io.on_poll = Some(hook(&out, edit));
    }
    assert_eq!(pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap(), Pass::Rearm);
    let controls = super::super::super::writes(&io, 0x2210);
    if arm {
        assert!(controls.is_empty(), "{controls:x?}");
    } else {
        assert_eq!(controls, [0x1081, 0x1001]);
    }
    assert!(io.reads.is_empty());
    assert!(o.session.configured().is_ok());
    let g = lock(&out);
    assert_eq!(g.mho_raw.revision, 1);
    assert!(g.counter.is_none() && g.queue.is_empty() && g.mho_raw.record.is_none());
}

#[test]
fn edit_during_arm_prevents_counter_and_read() {
    supersede(true);
}

#[test]
fn edit_during_poll_selects_counter_source_zero_before_playback() {
    supersede(false);
}

#[test]
fn stale_preflight_failure_keeps_the_new_status() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    o.session.arm_simulated_layout(&mut io).unwrap();
    let token = publish(&mut pending, &mut lock(&out), &start, &o, window(9));
    state.adc.logical[1][0x15] = 0x80;
    io.on_stop = Some(hook(&out, |g| {
        edit(g);
        g.status = "new edit".into();
    }));
    let result = pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap();
    assert_eq!(lock(&out).status, "new edit");
    assert_eq!(result, Pass::Rearm);
    assert!(io.reads.is_empty() && io.afe.is_empty());
}

#[test]
fn a_superseded_transfer_still_reports_a_short_read() {
    let (start, mut o) = fixture();
    let (out, mut io) = board();
    let mut pending = Pending::default();
    let mut state = shadows(&o);
    let token = publish(&mut pending, &mut lock(&out), &start, &o, window(9));
    io.after_read = Some(hook(&out, edit));
    io.short = 1;
    let why = pending.simulate(&mut o, &mut io, &out, token, &mut state).unwrap_err();
    assert!(why.contains("read returned"), "{why}");
    assert!(!o.session.can_request_stop());
    assert_eq!(io.reads.len(), 1);
    assert!(lock(&out).queue.is_empty());
    o.session.shutdown(Some(&mut io), || Ok("mock supplies".into())).unwrap();
}
