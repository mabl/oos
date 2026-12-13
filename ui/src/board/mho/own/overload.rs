// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A developer's observation of the front ends' overload inputs while the own path holds the board (docs/mho.md,
//! "Observing the overload inputs"): only with `OOS_MHO_OBSERVE_OVERLOAD=1` in oos-ui's environment, read only. A
//! thread of its own reads the four lines (`acq::afe::OVERLOAD_NAMES`) every 100 us as the stock software asks
//! (`acq::afe::OVERLOAD_SAMPLE_US`) and logs what it saw: each line's level at entry, its falls from high to low, its
//! read errors, and the longest time it was not seen. What it sees switches nothing, and it is no protection: the
//! mapping of the lines, their level at 1 MOhm and the delay of a fall are not known (protocols/mho-acquisition.md,
//! section 8.1). The owner starts it once the board is prepared and ends it, joined, before its release or failure
//! (`run`); it takes no other lock and no shared state. The scope's build aborts on a panic (ui/Cargo.toml), so nothing
//! here may panic: logging is best effort (a failed write to stderr is ignored), and an abort takes the lines with the
//! process. When a panic unwinds (tests, development builds), dropping the observer still stops and joins its thread,
//! and a panicked thread is reported.

use oos_hal::mho::acq::afe::{OVERLOAD_NAMES, OVERLOAD_SAMPLE_US};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

/// The environment variable that asks for the observation, and its one value that does.
const ENV: &str = "OOS_MHO_OBSERVE_OVERLOAD";
const PERIOD: Duration = Duration::from_micros(OVERLOAD_SAMPLE_US);
/// The gaps the summary counts: longer than two periods, 1 ms and 10 ms.
const OVER: [Duration; 3] =
    [Duration::from_micros(2 * OVERLOAD_SAMPLE_US), Duration::from_millis(1), Duration::from_millis(10)];

type Log = Arc<dyn Fn(String) + Send + Sync>;

/// Time since the observation began, a read of one line (CH1 first) and the wait for the next round.
trait Sampler {
    fn now(&mut self) -> Duration;
    fn read(&mut self, ch: usize) -> Result<bool, String>;
    /// Wait `d` or until the observation is asked to end; true when it is.
    fn wait(&mut self, d: Duration) -> bool;
}

/// The end of the observation asked for: the sender dropped.
struct Stop(Receiver<()>);

impl Stop {
    fn wait(&self, d: Duration) -> bool {
        !matches!(self.0.recv_timeout(d), Err(RecvTimeoutError::Timeout))
    }
}

/// The four lines, requested as inputs, and a monotonic clock.
struct Gpio {
    lines: [oos_hal::mho::afe_bus::Line; 4],
    t0: std::time::Instant,
    stop: Stop,
}

impl Gpio {
    fn open(stop: Stop) -> Result<Gpio, String> {
        use oos_hal::mho::afe_bus::Line;
        let mut lines = Vec::with_capacity(4);
        for name in OVERLOAD_NAMES {
            lines.push(Line::input(name).map_err(|e| format!("{}: {}", name, e))?);
        }
        let lines = <[Line; 4]>::try_from(lines).map_err(|_| "not four lines".to_string())?;
        Ok(Gpio { lines, t0: std::time::Instant::now(), stop })
    }
}

impl Sampler for Gpio {
    fn now(&mut self) -> Duration {
        self.t0.elapsed()
    }
    fn read(&mut self, ch: usize) -> Result<bool, String> {
        self.lines[ch].get().map_err(|e| e.to_string())
    }
    fn wait(&mut self, d: Duration) -> bool {
        self.stop.wait(d)
    }
}

/// What one line showed.
#[derive(Clone, Debug, Default, PartialEq)]
struct Seen {
    /// The first round's read; None when it failed.
    entry: Option<bool>,
    /// The last good read.
    level: Option<bool>,
    reads: u64,
    falls: u64,
    errors: u64,
    /// The start of the last good read (the observation's start before one): a failed read does not move it.
    seen: Duration,
    /// The longest time from the start of one good read to the end of the next, or to the end of the observation.
    worst: Duration,
    /// How many of those times were longer than each of `OVER`.
    over: [u64; 3],
}

impl Seen {
    fn gap(&mut self, until: Duration) {
        let gap = until.saturating_sub(self.seen);
        self.worst = self.worst.max(gap);
        for (n, bound) in self.over.iter_mut().zip(OVER) {
            *n += u64::from(gap > bound);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Report {
    lines: [Seen; 4],
    rounds: u64,
    span: Duration,
}

fn level(l: Option<bool>) -> &'static str {
    match l {
        Some(true) => "high",
        Some(false) => "low",
        None => "unknown",
    }
}

fn ms(d: Duration) -> String {
    format!("{:.3} ms", d.as_secs_f64() * 1e3)
}

/// The rounds until the observation is asked to end: one read of every line, CH1 first, a round every `period` (at
/// once when a round took longer). The first fall and the first read error of each line are logged when seen, the
/// later ones counted.
fn observe(s: &mut impl Sampler, period: Duration, log: &Log) -> Report {
    let mut r = Report::default();
    loop {
        let round = s.now();
        for (ch, line) in r.lines.iter_mut().enumerate() {
            let start = s.now();
            let read = s.read(ch);
            let end = s.now();
            let name = OVERLOAD_NAMES[ch];
            match read {
                Ok(high) => {
                    line.gap(end);
                    line.seen = start;
                    line.reads += 1;
                    if line.level == Some(true) && !high {
                        line.falls += 1;
                        if line.falls == 1 {
                            log(format!(
                                "CH{} {name} fell from high to low at {} (later falls counted)",
                                ch + 1,
                                ms(end)
                            ));
                        }
                    }
                    line.level = Some(high);
                    if r.rounds == 0 {
                        line.entry = Some(high);
                    }
                }
                Err(e) => {
                    line.errors += 1;
                    if line.errors == 1 {
                        log(format!(
                            "CH{} {name}: read failed at {}: {e} (not a level; later failures counted)",
                            ch + 1,
                            ms(end)
                        ));
                    }
                }
            }
        }
        if r.rounds == 0 {
            let at: Vec<String> =
                r.lines.iter().enumerate().map(|(ch, l)| format!("CH{} {}", ch + 1, level(l.entry))).collect();
            log(format!("at entry {}", at.join(", ")));
        }
        r.rounds += 1;
        let now = s.now();
        if s.wait((round + period).saturating_sub(now)) {
            break;
        }
    }
    r.span = s.now();
    for line in &mut r.lines {
        line.gap(r.span);
    }
    r
}

/// The summary logged at the end, a line per input.
fn summary(r: &Report) -> Vec<String> {
    let mut out = vec![format!(
        "observation ended after {} in {} rounds; no level of these lines shows an input safe",
        ms(r.span),
        r.rounds
    )];
    for (ch, l) in r.lines.iter().enumerate() {
        out.push(format!(
            "CH{} {}: at entry {}, last {}, {} reads, {} falls, {} read errors, longest unseen {} \
             (over {}/{}/{}: {}/{}/{})",
            ch + 1,
            OVERLOAD_NAMES[ch],
            level(l.entry),
            level(l.level),
            l.reads,
            l.falls,
            l.errors,
            ms(l.worst),
            ms(OVER[0]),
            ms(OVER[1]),
            ms(OVER[2]),
            l.over[0],
            l.over[1],
            l.over[2],
        ));
    }
    out
}

/// The observing thread: asked to end when `stop` is dropped, joined then.
pub(super) struct Monitor {
    stop: Option<Sender<()>>,
    thread: Option<std::thread::JoinHandle<Report>>,
    log: Log,
}

impl Monitor {
    /// Ask the thread to end and join it: what it saw, or Err when it panicked. A read in progress is waited for.
    fn finish(&mut self) -> Option<Result<Report, String>> {
        self.stop.take();
        let thread = self.thread.take()?;
        Some(thread.join().map_err(|_| "the observing thread panicked: what it saw is lost".to_string()))
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        match self.finish() {
            Some(Ok(r)) => summary(&r).into_iter().for_each(|l| (self.log)(l)),
            Some(Err(e)) => (self.log)(e),
            None => {}
        }
    }
}

/// The observation for the life of the owner's hold of the board.
pub(super) enum Observer {
    /// Not asked for: no line requested.
    Off,
    /// Asked for but not running: why, logged again at its end.
    Refused(String, Log),
    On(Monitor),
}

impl Observer {
    /// The observation if `OOS_MHO_OBSERVE_OVERLOAD=1`; nothing else touches a line.
    pub(super) fn start() -> Observer {
        let log: Log = Arc::new(|s| {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "oos-ui mho: overload inputs: {}", s);
        });
        begin(std::env::var_os(ENV), Gpio::open, PERIOD, log)
    }

    /// End it, joined, with its summary in the log; a refused one says again that nothing was observed.
    pub(super) fn end(self) {
        match self {
            Observer::Off => {}
            Observer::Refused(why, log) => log(format!("not observed: {why}")),
            Observer::On(monitor) => drop(monitor),
        }
    }
}

fn begin<S: Sampler + Send + 'static>(
    var: Option<std::ffi::OsString>,
    open: impl FnOnce(Stop) -> Result<S, String>,
    period: Duration,
    log: Log,
) -> Observer {
    match var {
        None => return Observer::Off,
        Some(v) if v != "1" => {
            log(format!("{ENV}={v:?} is not 1: not observed"));
            return Observer::Off;
        }
        Some(_) => {}
    }
    let (tx, rx) = mpsc::channel();
    let refused = |why: String, log: Log| {
        log(format!("not observed: {why}"));
        Observer::Refused(why, log)
    };
    let mut s = match open(Stop(rx)) {
        Ok(s) => s,
        Err(e) => return refused(e, log),
    };
    log(format!(
        "observing {} every {} us, read only, for development: what it sees switches nothing and is no protection",
        OVERLOAD_NAMES.join(", "),
        period.as_micros()
    ));
    let thread_log = log.clone();
    let spawned =
        std::thread::Builder::new().name("mho-overload".into()).spawn(move || observe(&mut s, period, &thread_log));
    match spawned {
        Ok(thread) => Observer::On(Monitor { stop: Some(tx), thread: Some(thread), log }),
        Err(e) => refused(format!("its thread: {e}"), log),
    }
}

#[cfg(test)]
pub(super) mod tests;
