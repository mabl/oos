// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod supervision;

const US: Duration = Duration::from_micros(1);

type Script = Box<dyn FnMut(usize, usize) -> (Result<bool, String>, Duration) + Send>;

/// Injected time: every read takes 1 us plus what the script adds, a wait takes what it is asked; the script gives
/// each read's result by round and input. It ends after `rounds` rounds.
struct Fake {
    t: Duration,
    round: usize,
    rounds: usize,
    script: Script,
}

impl Sampler for Fake {
    fn now(&mut self) -> Duration {
        self.t
    }
    fn read(&mut self, ch: usize) -> Result<bool, String> {
        let (read, delay) = (self.script)(self.round, ch);
        self.t += US + delay;
        read
    }
    fn wait(&mut self, d: Duration) -> bool {
        self.t += d;
        self.round += 1;
        self.round >= self.rounds
    }
}

fn logger() -> (Log, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    (Arc::new(move |s| sink.lock().unwrap().push(s)), lines)
}

fn observed(rounds: usize, script: impl FnMut(usize, usize) -> bool + Send + 'static) -> (Report, Vec<String>) {
    let mut script = script;
    faulty(rounds, move |round, ch| (Ok(script(round, ch)), Duration::ZERO))
}

fn faulty(
    rounds: usize,
    script: impl FnMut(usize, usize) -> (Result<bool, String>, Duration) + Send + 'static,
) -> (Report, Vec<String>) {
    let (log, lines) = logger();
    let mut fake = Fake { t: Duration::ZERO, round: 0, rounds, script: Box::new(script) };
    let report = observe(&mut fake, PERIOD, &log);
    let lines = lines.lock().unwrap().clone();
    (report, lines)
}

fn count(log: &[String], what: &str) -> usize {
    log.iter().filter(|l| l.contains(what)).count()
}

// Break it catches: a round that drifts from the 100 us cadence, a gap measured without the read's own time, an entry
// level or summary that misses a line
#[test]
fn steady_high_inputs_are_seen_every_period() {
    let (r, log) = observed(5, |_, _| true);
    assert_eq!(r.rounds, 5);
    assert_eq!(r.span, 500 * US, "five rounds of 100 us, the last wait included");
    for (ch, l) in r.lines.iter().enumerate() {
        assert_eq!((l.entry, l.level, l.reads, l.falls, l.errors), (Some(true), Some(true), 5, 0, 0), "CH{}", ch + 1);
        // from the start of one read to the end of the next: 100 us apart, plus the read's 1 us
        assert_eq!(l.worst, 101 * US, "CH{}", ch + 1);
        assert_eq!(l.over, [0; 3]);
    }
    assert_eq!(log, ["at entry CH1 high, CH2 high, CH3 high, CH4 high"]);
    let s = summary(&r);
    assert_eq!(s.len(), 5);
    assert!(s[0].contains("no level of these lines shows an input safe"));
    assert!(s[1].starts_with("CH1 afe_overload_ch1: at entry high, last high, 5 reads, 0 falls, 0 read errors"));
    assert!(s[4].starts_with("CH4 afe_overload_ch4:"));
    assert!(s[1].contains("longest unseen 0.101 ms"));
}

// Break it catches: a line low at entry taken for a fall, a rise counted, a later fall missed or logged twice
#[test]
fn a_line_low_at_entry_is_reported_and_falls_only_after_a_rise() {
    let (r, log) = observed(8, |round, ch| match ch {
        1 => (3..5).contains(&round) || round == 6,
        2 => false,
        _ => true,
    });
    assert_eq!((r.lines[1].entry, r.lines[1].level, r.lines[1].falls), (Some(false), Some(false), 2));
    assert_eq!((r.lines[2].entry, r.lines[2].level, r.lines[2].falls), (Some(false), Some(false), 0));
    assert_eq!(log[0], "at entry CH1 high, CH2 low, CH3 low, CH4 high");
    assert_eq!(count(&log, "fell"), 1, "only the first fall is logged: {:?}", log);
    assert!(log[1].starts_with("CH2 afe_overload_ch2 fell from high to low at 0.502 ms"), "{}", log[1]);
    assert!(summary(&r)[2].contains("at entry low, last low, 8 reads, 2 falls"));
}

// Break it catches: a fall given to another input, or lost when several inputs fall in the same round
#[test]
fn falls_are_counted_by_input_alone_and_in_every_combination() {
    for mask in 1..16usize {
        let (r, log) = observed(4, move |round, ch| mask & 1 << ch == 0 || round % 2 == 0);
        for ch in 0..4 {
            let falls = if mask & 1 << ch != 0 { 2 } else { 0 };
            assert_eq!(r.lines[ch].falls, falls, "mask {:#x} CH{}", mask, ch + 1);
            let logged = count(&log, &format!("CH{} {} fell", ch + 1, OVERLOAD_NAMES[ch]));
            assert_eq!(logged, falls.min(1) as usize, "mask {:#x} CH{}", mask, ch + 1);
        }
        assert_eq!(count(&log, "fell"), mask.count_ones() as usize);
    }
}

// Break it catches: a failed read taken as low or as a fresh sample, an error logged at every sample, a fall across
// failed reads lost, another input disturbed
#[test]
fn read_errors_are_counted_apart_and_never_refresh_a_line() {
    let (r, log) = faulty(8, |round, ch| match (ch, round) {
        (2, 1..=4) => (Err("GPIO read: EIO".into()), Duration::ZERO),
        (2, 5..) => (Ok(false), Duration::ZERO),
        _ => (Ok(true), Duration::ZERO),
    });
    let l = &r.lines[2];
    assert_eq!((l.entry, l.level, l.reads, l.errors, l.falls), (Some(true), Some(false), 4, 4, 1));
    // seen last at the start of round 0's read (2 us), next at the end of round 5's (503 us)
    assert_eq!(l.worst, 501 * US);
    assert_eq!(l.over, [1, 0, 0]);
    assert_eq!(count(&log, "read failed"), 1, "{:?}", log);
    assert!(log.iter().any(|m| m
        == "CH3 afe_overload_ch3: read failed at 0.103 ms: GPIO read: EIO \
                                     (not a level; later failures counted)"));
    for ch in [0, 1, 3] {
        assert_eq!((r.lines[ch].errors, r.lines[ch].worst), (0, 101 * US));
    }
    assert!(summary(&r)[3].contains("4 reads, 1 falls, 4 read errors, longest unseen 0.501 ms"));
}

// Break it catches: an input never read reported with a level, or as seen recently
#[test]
fn an_input_that_never_reads_is_unseen_for_the_whole_observation() {
    let (r, log) =
        faulty(6, |_, ch| if ch == 3 { (Err("gone".into()), Duration::ZERO) } else { (Ok(true), Duration::ZERO) });
    let l = &r.lines[3];
    assert_eq!((l.entry, l.level, l.reads, l.errors), (None, None, 0, 6));
    assert_eq!(l.worst, r.span);
    assert_eq!(log[1], "at entry CH1 high, CH2 high, CH3 high, CH4 unknown");
    assert!(summary(&r)[4].contains("at entry unknown, last unknown, 0 reads"));
}

// Break it catches: a stalled read left out of the gap of its own input or of the inputs read after it, a late round
// that still waits a whole period
#[test]
fn a_stalled_read_counts_in_every_gap_it_delays() {
    let (r, _) = faulty(5, |round, ch| {
        (Ok(true), if (round, ch) == (2, 1) { 50 * Duration::from_millis(1) } else { Duration::ZERO })
    });
    // round 2 starts at 200 us; CH2's read ends at 50.202 ms; round 3 follows at once
    assert_eq!(r.lines[0].worst, 50_005 * US, "CH1: seen at 200 us, next at 50.205 ms");
    for ch in 1..4 {
        assert_eq!(r.lines[ch].worst, 50_101 * US, "CH{}", ch + 1);
    }
    // CH2's held read may have sampled at its start: its next gap runs from there too
    let over: Vec<_> = r.lines.iter().map(|l| l.over).collect();
    assert_eq!(over, [[1; 3], [2; 3], [1; 3], [1; 3]]);
}

// Break it catches: a line requested without the opt-in or with another value, a refusal that is silent or forgotten
#[test]
fn only_the_opt_in_requests_the_lines_and_a_refusal_stays_visible() {
    for var in [None, Some("0"), Some(""), Some("yes")] {
        let (log, lines) = logger();
        let observer = begin(
            var.map(std::ffi::OsString::from),
            |_| -> Result<Fake, String> { panic!("a line requested without OOS_MHO_OBSERVE_OVERLOAD=1") },
            PERIOD,
            log,
        );
        assert!(matches!(observer, Observer::Off));
        assert_eq!(lines.lock().unwrap().len(), usize::from(var.is_some()), "{:?}", var);
    }
    let (log, lines) = logger();
    let observer =
        begin(Some("1".into()), |_| -> Result<Fake, String> { Err("afe_overload_ch1: not found".into()) }, PERIOD, log);
    assert!(matches!(&observer, Observer::Refused(why, _) if why == "afe_overload_ch1: not found"));
    observer.end();
    assert_eq!(*lines.lock().unwrap(), ["not observed: afe_overload_ch1: not found"; 2]);
}

/// The hold of CH3's first read: `stopped` once the read, held, saw the end asked for; then it waits for `release`.
pub(in crate::board::mho::own) struct Hold {
    pub stopped: Receiver<()>,
    pub release: Sender<()>,
}

/// A thread's sampler: injected time, the real stop, and CH3's first read held when asked, until the end is asked for
/// and the test releases it.
struct Held {
    t: Duration,
    stop: Stop,
    hold: Option<(Sender<()>, Receiver<()>)>,
    panic: bool,
    dropped: Arc<AtomicBool>,
}

impl Sampler for Held {
    fn now(&mut self) -> Duration {
        self.t
    }
    fn read(&mut self, ch: usize) -> Result<bool, String> {
        assert!(!self.panic, "a sampler that panics");
        if let Some((stopped, release)) = self.hold.take_if(|_| ch == 2) {
            let _ = self.stop.0.recv();
            stopped.send(()).unwrap();
            release.recv().unwrap();
            self.t += 30 * Duration::from_millis(1);
        }
        self.t += US;
        Ok(true)
    }
    fn wait(&mut self, d: Duration) -> bool {
        let stop = self.stop.wait(d);
        if !stop {
            self.t += d;
        }
        stop
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

/// The observer, the hold of its read when asked for, whether its sampler is gone, and its log.
pub(in crate::board::mho::own) type Running = (Observer, Option<Hold>, Arc<AtomicBool>, Arc<Mutex<Vec<String>>>);

/// An observer on a thread whose sampler holds CH3's first read (`hold`) or panics at its first read (`panic`).
pub(in crate::board::mho::own) fn held(hold: bool, panic: bool) -> Running {
    let (stopped, stopped_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = dropped.clone();
    let (log, lines) = logger();
    let held = hold.then_some((stopped, release_rx));
    // an hour's period: a stop that waited for it would never let the test end
    let open = move |stop| Ok(Held { t: Duration::ZERO, stop, hold: held, panic, dropped: flag });
    let observer = begin(Some("1".into()), open, Duration::from_secs(3600), log);
    (observer, hold.then_some(Hold { stopped: stopped_rx, release }), dropped, lines)
}

// Break it catches: a stop that waits out the period, a join that returns before a read in progress, a thread left
// running after its end
#[test]
fn the_end_interrupts_the_wait_and_waits_for_a_read_in_progress() {
    let (observer, _, dropped, _) = held(false, false);
    let Observer::On(mut monitor) = observer else { panic!("not observing") };
    let r = monitor.finish().unwrap().unwrap();
    assert_eq!(r.rounds, 1, "the first round is read whole, then the wait ends at once");
    assert!(dropped.load(Ordering::SeqCst));

    let (observer, hold, dropped, _) = held(true, false);
    let (Observer::On(mut monitor), Some(hold)) = (observer, hold) else { panic!("not observing") };
    let finisher = std::thread::spawn(move || monitor.finish());
    hold.stopped.recv().unwrap();
    assert!(!finisher.is_finished(), "the end was asked for while CH3's read is held");
    assert!(!dropped.load(Ordering::SeqCst));
    hold.release.send(()).unwrap();
    let r = finisher.join().unwrap().unwrap().unwrap();
    assert!(dropped.load(Ordering::SeqCst));
    assert_eq!(r.rounds, 1);
    assert!(r.lines.iter().all(|l| l.reads == 1));
    assert_eq!(r.lines[2].worst, 30_003 * US, "CH3 unseen from the start to the end of its held read");
    assert_eq!(r.span, 30_004 * US, "the end did not wait out the period");
}

// Break it catches: an end that returns before the thread is joined, or without the summary
#[test]
fn the_owners_end_joins_the_thread_and_logs_the_summary() {
    let (observer, _, dropped, lines) = held(false, false);
    observer.end();
    assert!(dropped.load(Ordering::SeqCst));
    let log = lines.lock().unwrap();
    assert!(
        log[0].starts_with("observing afe_overload_ch1, afe_overload_ch2, afe_overload_ch3, afe_overload_ch4 every")
    );
    assert_eq!(count(&log, "observation ended"), 1);
    assert_eq!(count(&log, "afe_overload_ch"), 5);
}

// Break it catches (with unwinding): a panicked observer not reported, or an owner's unwinding that leaves the
// observing thread running
#[test]
fn a_panic_is_reported_and_an_unwinding_owner_joins_the_thread() {
    let (observer, _, dropped, lines) = held(false, true);
    observer.end();
    assert!(dropped.load(Ordering::SeqCst));
    assert_eq!(count(&lines.lock().unwrap(), "the observing thread panicked"), 1);

    let (observer, hold, dropped, lines) = held(true, false);
    let hold = hold.unwrap();
    let owner = std::thread::spawn(move || {
        let _observer = observer;
        panic!("the owner fails");
    });
    hold.stopped.recv().unwrap();
    assert!(!owner.is_finished(), "the unwinding owner waits for the held read");
    hold.release.send(()).unwrap();
    assert!(owner.join().is_err());
    assert!(dropped.load(Ordering::SeqCst));
    assert_eq!(count(&lines.lock().unwrap(), "observation ended"), 1);
}
