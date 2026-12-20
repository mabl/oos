// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Id {
    State(usize),
    NoRelayEffect,
    Blocking,
    InterruptProcessing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Args {
    Unmatched,
    Rejected,
    Pair(u8, u8),
}

// Only full relay headers, decimal pairs and the ordinary rejected argument case for
// merged prefixes. Other handlers are injected as effects, never parsed as commands.
// Track only known-low relay 0 drives. No interrupt timing, contact or restart model.
#[derive(Default)]
struct Controller {
    partial: Vec<u8>,
    queue: VecDeque<Id>,
    dropped: usize,
    dispatched: Vec<(Id, Args)>,
    low: [bool; 2],
    interrupted: bool,
}

impl Controller {
    fn receive(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.interrupted {
                return;
            }
            match byte {
                b'\r' => (),
                b'\n' => self.complete(),
                _ => {
                    self.partial.push(byte);
                    if self.partial.len() == 256 {
                        self.partial.clear();
                    }
                }
            }
        }
    }

    fn complete(&mut self) {
        let mut args = Args::Unmatched;
        for unit in self.partial.split(|&b| b == b';') {
            args = Args::Unmatched;
            let unit = unit.strip_prefix(b":").unwrap_or(unit);
            let mut fields = unit.splitn(2, |&b| b == b' ');
            let header = fields.next().unwrap();
            let Some(ch) = ["AFG:RELAY:CH1:STATE", "AFG:RELAY:CH2:STATE"]
                .iter()
                .position(|h| header.eq_ignore_ascii_case(h.as_bytes()))
            else {
                continue;
            };
            if self.queue.len() == 10 {
                self.dropped += 1;
            } else {
                self.queue.push_back(Id::State(ch));
            }
            // A merged three-value line leaves the second argument unset. In the
            // ordinary case the relay handler rejects it without changing the drive.
            args = Args::Rejected;
            if let Some((r, s)) =
                fields.next().and_then(|b| std::str::from_utf8(b).ok()).and_then(|s| s.split_once(','))
            {
                if let (Ok(r), Ok(s)) = (r.parse::<u32>(), s.parse::<u32>()) {
                    args = Args::Pair(r as u8, s as u8);
                }
            }
        }
        self.partial.clear();
        if let Some(id) = self.queue.pop_front() {
            self.dispatched.push((id, args));
            match id {
                Id::State(ch) => match args {
                    Args::Pair(0, 0) => self.low[ch] = true,
                    Args::Unmatched | Args::Pair(0, 1) => self.low[ch] = false,
                    _ => (),
                },
                Id::InterruptProcessing => {
                    self.interrupted = true;
                    self.low = [false; 2];
                }
                Id::NoRelayEffect | Id::Blocking => (),
            }
        }
    }
}

#[derive(Default)]
struct Fake {
    now: Duration,
    starts: Vec<(Duration, [u8; 25])>,
    controller: Controller,
    fail_wait: Option<usize>,
    fail_burst: Option<usize>,
    short: Option<(usize, usize)>,
    glitch: Option<usize>,
    delayed: Option<usize>,
    pending: VecDeque<Vec<u8>>,
    ready: Duration,
}

const BLOCK: Duration = Duration::from_millis(380);

impl Fake {
    // Whole bursts arrive instantaneously. Only the injected blocking handlers take time.
    fn advance(&mut self, duration: Duration) {
        self.ready = self.ready.max(self.now);
        self.now += duration;
        while self.ready <= self.now && !self.controller.interrupted {
            let Some(bytes) = self.pending.pop_front() else { break };
            let before = self.controller.dispatched.len();
            self.controller.receive(&bytes);
            if matches!(self.controller.dispatched.get(before), Some((Id::Blocking, _))) {
                self.ready += BLOCK;
            }
        }
    }
}

impl Link for Fake {
    fn quiet(&mut self, duration: Duration) -> io::Result<()> {
        if self.fail_wait == Some(self.starts.len()) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.advance(duration);
        Ok(())
    }

    fn burst(&mut self, line: &[u8; 25]) -> io::Result<usize> {
        let index = self.starts.len();
        self.starts.push((self.now, *line));
        if self.fail_burst == Some(index) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let len = match self.short {
            Some((i, n)) if i == index => n,
            _ => line.len(),
        };
        let mut bytes = line[..len].to_vec();
        if self.glitch == Some(index) {
            bytes.insert(0, 0xff);
        }
        self.pending.push_back(bytes);
        self.advance(Duration::ZERO);
        if self.delayed == Some(index) {
            self.advance(Duration::from_millis(270));
        }
        Ok(len)
    }
}

#[test]
fn quiet_then_sixteen_separate_bursts_without_catching_up() {
    let mut fake = Fake { delayed: Some(3), ..Fake::default() };
    request_off(&mut fake).unwrap();
    assert_eq!(fake.starts.len(), 16);
    assert_eq!(fake.starts[0].0, Duration::from_secs(12));
    for (i, (time, line)) in fake.starts.iter().enumerate() {
        if i > 0 {
            assert!(*time - fake.starts[i - 1].0 >= Duration::from_millis(200));
        }
        assert_eq!(line, format!(":AFG:RELay:CH{}:STATe 0,0\n", i % 2 + 1).as_bytes());
    }
    assert_eq!(fake.controller.low, [true; 2]);
    assert!(fake.controller.queue.is_empty());
}

#[test]
fn conditional_drain_and_receive_ring_budget() {
    // Exercise the proposed bound, without deriving a duration from the controller clock.
    let mut fake = Fake::default();
    request_off(&mut fake).unwrap();
    let mut ready = BLOCK * 29;
    assert!(ready < fake.starts[0].0);
    // Budget ten blocking handlers including one from a partial line. Count whole bursts
    // on arrival and remove them when parsing can start. Ignore byte processing time.
    let mut pending = VecDeque::new();
    for (i, (time, line)) in fake.starts.iter().enumerate() {
        while pending.front().is_some_and(|start| start <= time) {
            pending.pop_front();
        }
        ready = ready.max(*time);
        pending.push_back(ready);
        assert!(pending.len() * line.len() <= 256);
        if i < 10 {
            ready += BLOCK;
        }
    }
}

#[test]
fn ten_blocks_leave_unprocessed_lines_at_sender_return() {
    let mut fake = Fake::default();
    // Snapshot within line 1: nine stale IDs plus one from a partial unit, just
    // before the first relay ID would be posted. That ID will be dropped.
    fake.controller.queue.resize(10, Id::Blocking);
    request_off(&mut fake).unwrap();
    let first = fake.starts[0].0;
    assert_eq!(fake.now - first, Duration::from_secs(3));
    assert_eq!(fake.controller.dispatched.len(), 8);
    assert_eq!(fake.pending.len(), 8);
    assert_eq!(fake.controller.low, [false; 2]);
    fake.advance(Duration::from_millis(799));
    assert_eq!(fake.controller.dispatched.len(), 10);
    assert_eq!(fake.controller.queue.front(), Some(&Id::State(1)));
    assert_eq!(fake.controller.low, [false; 2]);
    fake.advance(Duration::from_millis(1));
    assert_eq!(fake.now - first, BLOCK * 10);
    assert!(fake.pending.is_empty());
    assert_eq!(
        fake.controller.dispatched[10..12],
        [(Id::State(1), Args::Pair(0, 0)), (Id::State(0), Args::Pair(0, 0))]
    );
    assert_eq!(fake.controller.low, [true; 2]);
}

#[test]
fn successful_bursts_cannot_detect_interrupted_processing() {
    let mut fake = Fake::default();
    fake.controller.low = [true; 2];
    fake.controller.queue.push_back(Id::InterruptProcessing);
    request_off(&mut fake).unwrap();
    assert_eq!(fake.starts.len(), 16);
    assert!(fake.controller.interrupted);
    assert_eq!(fake.controller.dispatched.len(), 1);
    assert_eq!(fake.controller.low, [false; 2]);
}

#[test]
fn merged_partial_rejects_the_arguments_but_unmatched_input_can_change_a_drive() {
    let mut c = Controller { low: [true; 2], ..Controller::default() };
    c.queue.push_back(Id::State(0));
    c.receive(b":AFG:RELay:CH2:STATe 0,1");
    c.receive(OFF[0]);
    assert_eq!(c.dispatched, [(Id::State(0), Args::Rejected)]);
    assert_eq!(c.low, [true; 2]);
    assert_eq!(c.queue.front(), Some(&Id::State(1)));
    c.receive(b"\n");
    assert_eq!(c.dispatched[1], (Id::State(1), Args::Unmatched));
    assert_eq!(c.low, [true, false]);
}

#[test]
fn queued_relay_ids_take_arguments_from_later_lines() {
    for depth in 0..=9 {
        for channel in 0..2 {
            for cut in 0..25 {
                let mut fake = Fake::default();
                fake.controller.queue.resize(depth, Id::NoRelayEffect);
                fake.controller.receive(&OFF[channel][..cut]);
                request_off(&mut fake).unwrap();
                let c = fake.controller;
                assert_eq!(c.low, [true; 2]);
                assert_eq!(c.dropped, 0);
                assert!(c.partial.is_empty());
                assert!(c.dispatched.iter().skip(1).all(|(_, args)| *args == Args::Pair(0, 0)));
                let n = c.queue.len();
                assert!(n <= 9);
                assert_eq!(c.queue, (16 - n..16).map(|i| Id::State(i % 2)).collect::<VecDeque<_>>());
                if cut == 0 {
                    assert_eq!(n, depth);
                    assert_eq!(c.dispatched[depth + 1], (Id::State(1), Args::Pair(0, 0)));
                    assert_eq!(c.dispatched[depth + 2], (Id::State(0), Args::Pair(0, 0)));
                }
            }
        }
    }
}

#[test]
fn full_queue_drops_new_ids_but_latches_the_last_units_values() {
    let mut fake = Fake::default();
    let c = &mut fake.controller;
    c.queue.push_back(Id::State(1));
    c.queue.resize(9, Id::NoRelayEffect);
    c.receive(b"AFG:RELAY:CH1:STATE 3,0;:AFG:RELAY:CH2:STATE 4,0;\r");
    request_off(&mut fake).unwrap();
    let c = fake.controller;
    assert_eq!(c.dropped, 2);
    assert_eq!(c.dispatched[0], (Id::State(1), Args::Pair(0, 0)));
    assert_eq!(c.dispatched[9].0, Id::State(0));
    assert_eq!(c.dispatched[10].0, Id::State(1));
    assert_eq!(c.dispatched[11].0, Id::State(0));
    assert_eq!(c.low, [true; 2]);
    assert_eq!(c.queue.len(), 9);
    assert!(c.queue.iter().all(|id| matches!(id, Id::State(_))));
}

#[test]
fn unmatched_unit_still_dispatches_and_a_late_fault_can_leave_a_drive_unknown() {
    let mut c = Controller::default();
    c.receive(b"AFG:RELAY:CH2:STATE 0,0;AFG:RELAY:CH1:STATE 0,0;CH2:STATE 0,0\n\n");
    assert_eq!(c.dispatched, [(Id::State(1), Args::Unmatched), (Id::State(0), Args::Unmatched)]);
    for index in 0..16 {
        let mut fake = Fake { glitch: Some(index), ..Fake::default() };
        fake.controller.queue.resize(2, Id::NoRelayEffect);
        request_off(&mut fake).unwrap();
        assert_eq!(fake.controller.low == [true; 2], index < 13);
    }
}

#[test]
fn assembler_wraps_at_256_payload_bytes() {
    let mut fake = Fake::default();
    fake.controller.receive(&[b'x'; 255]);
    fake.controller.receive(b"\rx");
    request_off(&mut fake).unwrap();
    assert_eq!(fake.controller.dispatched.len(), 16);
}

#[test]
fn wait_and_burst_errors_stop_immediately_even_mid_line() {
    for i in 0..16 {
        let mut fake = Fake { fail_wait: Some(i), ..Fake::default() };
        assert_eq!(request_off(&mut fake).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(fake.starts.len(), i);
        let mut fake = Fake { fail_burst: Some(i), ..Fake::default() };
        assert_eq!(request_off(&mut fake).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(fake.starts.len(), i + 1);
        for cut in 0..25 {
            let mut fake = Fake { short: Some((i, cut)), ..Fake::default() };
            assert_eq!(request_off(&mut fake).unwrap_err().kind(), io::ErrorKind::WriteZero);
            assert_eq!(fake.starts.len(), i + 1);
            assert_eq!(fake.controller.partial, OFF[i % 2][..cut]);
        }
    }
}
