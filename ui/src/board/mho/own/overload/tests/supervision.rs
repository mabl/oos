// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host model only. These are arbitrary clock ticks, with no qualified electrical
//! deadlines. A successful fake write says nothing about the load at a connector.

use super::{Fake, Sampler, US};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

mod blocked;

const FRESH: u64 = 10;
const RISE: u64 = 4;
const WRITE: u64 = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Queued(u64),
    Entering,
    AwaitHigh(u64),
    Active,
    Returning(u64),
    Reported,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    UnexpectedHigh,
    NoRise,
    Fall,
    Stale,
    Read,
    MonitorLost,
    Writer,
}

#[derive(Clone, Copy, Default)]
struct Line {
    generation: u64,
    phase: Phase,
    sample: Option<(u64, bool)>,
    fault: Option<Fault>,
    // Independent of the write report. A late reply cannot resolve uncertainty.
    unknown: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Generation {
    owner: u64,
    ch: usize,
    revision: u64,
}

// Neither settings nor a retained capture contain this single-use action.
struct Consent(Generation, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    Enter(Generation),
    Adjust(Generation),
    Release(usize),
}

#[derive(Debug, PartialEq, Eq)]
enum Exit {
    Pending,
    WritesReported,
    Uncertain,
}

struct Supervisor {
    owner: u64,
    enabled: u8,
    prepared: u8, // synthetic premise: known starting state and checked return for this input
    lines: [Line; 4],
    now: u64,
    busy: Option<(Write, u64)>,
    ordinary: [Option<Generation>; 4],
    closing: bool,
    monitor_lost: bool,
    terminal: bool,
}

impl Supervisor {
    fn new(enabled: u8, prepared: u8) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            owner: NEXT.fetch_add(1, Ordering::Relaxed),
            enabled,
            prepared,
            lines: [Line::default(); 4],
            now: 0,
            busy: None,
            ordinary: [None; 4],
            closing: false,
            monitor_lost: false,
            terminal: false,
        }
    }

    fn generation(&self, ch: usize) -> Generation {
        Generation { owner: self.owner, ch, revision: self.lines[ch].generation }
    }

    fn baseline(&self, ch: usize) -> bool {
        let line = self.lines[ch];
        !self.closing
            && !self.terminal
            && !self.monitor_lost
            && self.enabled & self.prepared & (1 << ch) != 0
            && line.sample.is_some_and(|(start, high)| !high && self.now - start < FRESH)
    }

    fn eligible(&self, ch: usize) -> bool {
        let line = self.lines[ch];
        self.baseline(ch) && line.phase == Phase::Idle && line.fault.is_none()
    }

    fn user_action(&self, ch: usize) -> Option<Consent> {
        self.eligible(ch).then(|| Consent(self.generation(ch), self.now))
    }

    fn submit(&mut self, Consent(g, at): Consent) -> bool {
        if self.generation(g.ch) != g || self.now - at >= FRESH || !self.eligible(g.ch) {
            return false;
        }
        let line = &mut self.lines[g.ch];
        line.generation += 1;
        line.phase = Phase::Queued(at);
        true
    }

    fn accepts_result(&self, g: Generation) -> bool {
        self.generation(g.ch) == g && self.lines[g.ch].phase == Phase::Active && !self.closing && !self.terminal
    }

    fn revoke(&mut self, ch: usize, fault: Option<Fault>) {
        let line = &mut self.lines[ch];
        line.generation += 1;
        line.fault = line.fault.or(fault);
        line.sample = None;
        line.phase = match line.phase {
            Phase::Queued(_) => Phase::Idle,
            Phase::Entering | Phase::AwaitHigh(_) | Phase::Active => Phase::Returning(self.now),
            // Repeated withdrawal must never extend the writer deadline.
            other => other,
        };
    }

    fn revoke_all(&mut self, fault: Option<Fault>) {
        for ch in 0..4 {
            self.revoke(ch, fault);
        }
    }

    fn shutdown(&mut self) {
        self.closing = true;
        self.revoke_all(None);
    }

    fn exit(&self) -> Exit {
        if self.terminal {
            Exit::Uncertain
        } else if self.closing
            && self.busy.is_none()
            && self.lines.iter().all(|l| matches!(l.phase, Phase::Idle | Phase::Reported))
        {
            Exit::WritesReported
        } else {
            Exit::Pending
        }
    }

    fn monitor_lost(&mut self) {
        self.monitor_lost = true;
        self.revoke_all(Some(Fault::MonitorLost));
    }

    // An explicit external qualification premise is separate from the detector
    // and transport. Acknowledgement alone never queues another entry.
    fn acknowledge(&mut self, ch: usize, requalified: bool) -> bool {
        if !requalified || !self.baseline(ch) || !matches!(self.lines[ch].phase, Phase::Idle | Phase::Reported) {
            return false;
        }
        let line = &mut self.lines[ch];
        line.fault = None;
        line.phase = Phase::Idle;
        line.generation += 1;
        true
    }

    fn fail_writer(&mut self) {
        self.terminal = true;
        self.revoke_all(Some(Fault::Writer));
        for line in &mut self.lines {
            if matches!(line.phase, Phase::Returning(_) | Phase::Failed) {
                line.unknown = true;
            }
        }
    }

    // Independently callable while either the sampler or the writer is inside a fake call.
    fn deadlines(&mut self) {
        if !self.terminal
            && (self.busy.is_some_and(|(_, start)| self.now - start >= WRITE)
                || self.lines.iter().any(|l| matches!(l.phase, Phase::Returning(t) if self.now - t >= WRITE)))
        {
            self.fail_writer();
        }
        for ch in 0..4 {
            let line = self.lines[ch];
            if matches!(line.phase, Phase::AwaitHigh(t) if self.now - t >= RISE) {
                self.revoke(ch, Some(Fault::NoRise));
            } else if line.sample.is_some_and(|(t, _)| self.now - t >= FRESH)
                && matches!(line.phase, Phase::Queued(_) | Phase::Entering | Phase::AwaitHigh(_) | Phase::Active)
            {
                self.revoke(ch, Some(Fault::Stale));
            } else if matches!(line.phase, Phase::Queued(at) if self.now - at >= FRESH) {
                // Expiry consumes the action but leaves a fresh detector baseline intact.
                self.lines[ch].phase = Phase::Idle;
                self.lines[ch].generation += 1;
            }
        }
    }

    fn sample(&mut self, g: Generation, start: u64, read: Result<bool, String>) {
        self.deadlines();
        let Ok(high) = read else {
            self.revoke_all(Some(Fault::Read));
            return;
        };
        let ch = g.ch;
        if self.generation(ch) != g || self.monitor_lost {
            return;
        }
        if self.now - start >= FRESH {
            self.revoke(ch, Some(Fault::Stale));
            return;
        }
        let line = &mut self.lines[ch];
        let fell = line.sample.is_some_and(|(_, was)| was && !high);
        line.sample = Some((start, high));
        match line.phase {
            Phase::Idle | Phase::Queued(_) if high => self.revoke(ch, Some(Fault::UnexpectedHigh)),
            Phase::Entering | Phase::AwaitHigh(_) if fell => self.revoke(ch, Some(Fault::Fall)),
            Phase::AwaitHigh(_) if high => {
                line.generation += 1;
                line.phase = Phase::Active;
            }
            Phase::Active if !high => self.revoke(ch, Some(Fault::Fall)),
            _ => {}
        }
    }

    // Only one transaction can be in flight. A release bypasses all queued
    // entries, including a lower-numbered channel waiting for the same writer.
    fn next(&mut self) -> Option<Write> {
        self.deadlines();
        if self.busy.is_some() {
            return None;
        }
        if let Some(ch) = self.lines.iter().position(|l| matches!(l.phase, Phase::Returning(_))) {
            return Some(Write::Release(ch));
        }
        for ch in 0..4 {
            if let Some(g) = self.ordinary[ch] {
                if self.accepts_result(g) {
                    return Some(Write::Adjust(g));
                }
                self.ordinary[ch] = None;
            }
        }
        let ch = (0..4).find(|&i| matches!(self.lines[i].phase, Phase::Queued(_)) && self.baseline(i))?;
        Some(Write::Enter(self.generation(ch)))
    }

    fn claim(&mut self) -> Option<Write> {
        let write = self.next()?;
        match write {
            Write::Enter(g) => self.lines[g.ch].phase = Phase::Entering,
            Write::Adjust(g) => self.ordinary[g.ch] = None,
            Write::Release(_) => {}
        }
        self.busy = Some((write, self.now));
        Some(write)
    }

    fn complete(&mut self, write: Write, ok: bool) {
        self.deadlines();
        assert_eq!(self.busy.take().unwrap().0, write);
        if !ok {
            self.fail_writer();
        }
        match write {
            Write::Enter(g) if self.generation(g.ch) == g => {
                let line = &mut self.lines[g.ch];
                line.phase = Phase::AwaitHigh(self.now);
                line.generation += 1; // require a new read after the entry report
            }
            Write::Enter(_) => {} // already revoked: leave the release pending
            Write::Adjust(_) => {}
            Write::Release(ch) => {
                let line = &mut self.lines[ch];
                line.phase = if ok { Phase::Reported } else { Phase::Failed };
                line.generation += 1;
                line.sample = None;
            }
        }
    }
}

fn detector(read: Result<bool, String>) -> Fake {
    Fake { t: Duration::ZERO, round: 0, rounds: 1, script: Box::new(move |_, _| (read.clone(), US)) }
}

fn level(s: &mut Supervisor, ch: usize, high: bool) {
    s.sample(s.generation(ch), s.now, detector(Ok(high)).read(ch));
}

fn queue(s: &mut Supervisor, ch: usize) {
    level(s, ch, false);
    assert!(s.submit(s.user_action(ch).unwrap()));
}

fn active(s: &mut Supervisor, ch: usize) -> Generation {
    queue(s, ch);
    let write = s.claim().unwrap();
    assert_eq!(write, Write::Enter(s.generation(ch)));
    s.complete(write, true);
    level(s, ch, true);
    let g = s.generation(ch);
    assert!(s.accepts_result(g));
    g
}

#[test]
fn fresh_samples_cannot_extend_consent_in_the_queue() {
    let mut s = Supervisor::new(15, 15);
    level(&mut s, 0, false);
    let consent = s.user_action(0).unwrap();
    s.now = FRESH - 1;
    level(&mut s, 0, false);
    assert!(s.submit(consent));
    s.now = FRESH;
    level(&mut s, 0, false);
    assert_eq!(s.claim(), None);
    assert_eq!(s.lines[0].phase, Phase::Idle);
    assert!(s.user_action(0).is_some());
}

#[test]
fn ordinary_work_follows_release_and_cannot_reapply_a_revoked_generation() {
    let mut s = Supervisor::new(15, 15);
    let kept = active(&mut s, 0);
    let stale = active(&mut s, 3);
    s.ordinary[0] = Some(kept);
    s.ordinary[3] = Some(stale);
    level(&mut s, 3, false);
    assert_eq!(s.claim(), Some(Write::Release(3)));
    s.complete(Write::Release(3), true);
    assert_eq!(s.claim(), Some(Write::Adjust(kept)));
    s.complete(Write::Adjust(kept), true);
    assert_eq!(s.claim(), None);
    assert_eq!(s.ordinary, [None; 4]);
}

#[test]
fn consent_is_bound_to_the_owner_enabled_input_and_revision() {
    for mask in 0..16 {
        for ch in 0..4 {
            let mut s = Supervisor::new(mask, 0);
            level(&mut s, ch, false);
            assert!(s.user_action(ch).is_none());
            s.prepared = 15;
            assert_eq!(s.user_action(ch).is_some(), mask & (1 << ch) != 0);
            s.enabled = 15;
            assert_eq!(s.claim(), None);
            let old = s.user_action(ch).unwrap();
            let expired = s.user_action(ch).unwrap();
            s.now = FRESH;
            level(&mut s, ch, false);
            assert!(!s.submit(expired));
            let duplicate = s.user_action(ch).unwrap();
            let mut restarted = Supervisor::new(15, 15);
            level(&mut restarted, ch, false);
            assert!(!restarted.submit(old));
            assert_eq!(restarted.claim(), None);
            let g = active(&mut s, ch);
            s.revoke_all(None); // recall, role change or client loss
            assert!(!s.accepts_result(g));
            let release = Write::Release(ch);
            assert_eq!(s.claim(), Some(release));
            level(&mut s, ch, false);
            s.complete(release, true);
            assert_eq!(s.lines[ch].fault, None);
            assert!(!s.acknowledge(ch, true));
            level(&mut s, ch, false);
            assert!(s.acknowledge(ch, true));
            assert!(!s.submit(duplicate));
            assert_eq!(s.claim(), None);
            assert_ne!(active(&mut s, ch), g);
            assert!(!s.accepts_result(g));
        }
    }
}

#[test]
fn shared_monitor_loss_cancels_queued_entries_and_returns_every_possibly_engaged_line() {
    for mask in 1..16 {
        let mut s = Supervisor::new(15, 15);
        for ch in 0..4 {
            if mask & (1 << ch) != 0 {
                active(&mut s, ch);
            }
        }
        for ch in 0..4 {
            if mask & (1 << ch) == 0 {
                queue(&mut s, ch);
            }
        }
        s.monitor_lost();
        let mut returned = 0;
        while let Some(write) = s.claim() {
            let Write::Release(ch) = write else { panic!("entry after monitor loss") };
            returned |= 1 << ch;
            s.complete(write, true);
        }
        assert_eq!(returned, mask);
        assert!(s.lines.iter().all(|l| l.fault == Some(Fault::MonitorLost)));
    }
}

#[test]
fn detector_failures_revoke_before_any_late_read_can_restore_the_input() {
    for ch in 0..4 {
        for fault in [Fault::UnexpectedHigh, Fault::NoRise, Fault::Fall, Fault::Stale, Fault::Read, Fault::MonitorLost]
        {
            let mut s = Supervisor::new(15, 15);
            assert!(s.user_action(ch).is_none());
            if fault == Fault::UnexpectedHigh {
                level(&mut s, ch, true);
                assert_eq!(s.lines[ch].fault, Some(fault));
                assert!(s.user_action(ch).is_none());
                continue;
            }
            queue(&mut s, ch);
            let write = s.claim().unwrap();
            let pending = s.generation(ch);
            s.complete(write, true);
            s.sample(pending, 0, Ok(true));
            assert_eq!(s.lines[ch].phase, Phase::AwaitHigh(0));
            let g = s.generation(ch);
            if fault != Fault::NoRise {
                level(&mut s, ch, true);
                assert!(!s.accepts_result(g), "work prepared before the rise");
            }
            let g = s.generation(ch);
            match fault {
                Fault::NoRise => {
                    level(&mut s, ch, false);
                    s.now = RISE;
                    level(&mut s, ch, true);
                }
                Fault::Fall => level(&mut s, ch, false),
                Fault::Stale => {
                    s.now = FRESH;
                    s.deadlines();
                }
                Fault::Read => s.sample(g, 0, detector(Err("read".into())).read(ch)),
                Fault::MonitorLost => s.monitor_lost(),
                _ => unreachable!(),
            }
            assert!(!s.accepts_result(g));
            s.sample(g, 0, Ok(true));
            let release = Write::Release(ch);
            assert_eq!(s.claim(), Some(release));
            s.complete(release, true);
            level(&mut s, ch, false);
            assert_eq!(s.lines[ch].fault, Some(fault));
            assert!(!s.acknowledge(ch, false));
            assert!(s.user_action(ch).is_none());
            assert_eq!(s.claim(), None);
        }
    }
}

#[test]
fn one_writer_prioritizes_release_and_preserves_faults_across_failed_cleanup() {
    let mut s = Supervisor::new(15, 15);
    active(&mut s, 3);
    active(&mut s, 1);
    queue(&mut s, 0);
    level(&mut s, 3, false);
    assert_eq!(s.claim(), Some(Write::Release(3)));
    assert_eq!(s.claim(), None);
    s.complete(Write::Release(3), false);
    assert_eq!(s.lines[3].fault, Some(Fault::Fall));
    assert_eq!(s.lines[3].phase, Phase::Failed);
    assert!(s.terminal && s.lines[3].unknown);
    assert_eq!(s.exit(), Exit::Uncertain);
    assert_eq!(s.claim(), Some(Write::Release(1)));
    s.complete(Write::Release(1), true);
    assert_eq!(s.claim(), None);
    level(&mut s, 3, false);
    assert!(!s.acknowledge(3, true));
    assert!(s.user_action(0).is_none());
}

#[test]
fn shutdown_during_entry_revokes_before_the_writer_reports() {
    for ok in [true, false] {
        let mut s = Supervisor::new(15, 15);
        queue(&mut s, 2);
        let write = s.claim().unwrap();
        s.shutdown();
        assert_eq!(s.exit(), Exit::Pending);
        assert_eq!(s.claim(), None);
        s.complete(write, ok);
        assert_eq!(s.claim(), Some(Write::Release(2)));
        s.complete(Write::Release(2), true);
        assert_eq!(s.lines[2].unknown, !ok);
        assert_eq!(s.terminal, !ok);
        assert_eq!(s.exit(), if ok { Exit::WritesReported } else { Exit::Uncertain });
        assert_eq!(s.claim(), None);
    }
}
