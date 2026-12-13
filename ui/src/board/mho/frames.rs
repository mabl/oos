// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What both acquisition threads of the MHO900 (`own`, `hw`) do with a frame they made: hand it to the screen.

use crate::board::pipe::{Cause, Counters};
use crate::board::{lock, Frame, HwShared};

/// Frames the queue holds at most: the screen takes the newest.
pub(super) const QUEUE_MAX: usize = 4;

/// Hands a frame to the screen with the screen's stamp `stamp` (`Shared::stamp`) of the request the frame was armed
/// for, counted in the process's pipeline counters (`publish_counted`).
pub(super) fn publish_as(out: &HwShared, f: Frame, seq: u64, stamp: u64) {
    publish_locked(&mut lock(out), f, seq, stamp);
}

/// The same publication under the lock in which the caller accepted the frame.
pub(super) fn publish_locked(g: &mut crate::board::Shared, f: Frame, seq: u64, stamp: u64) {
    publish_counted(g, f, seq, stamp, crate::board::pipe::counters());
}

/// `publish_as` with the pipeline's counters `c` (ADR 0088): the frame acquired into the thread's intake,
/// queued as the newest (charged by the queue, which counts a frame the ledger refuses itself: `Queue::full`, not in
/// `dropped`), the oldest beyond `QUEUE_MAX` left out under `QueueFull` and in `dropped` where the queue counts them
/// (`Frame::queue_counts`), then the frame out of the intake: the queue holds it or a cause counts it.
fn publish_counted(g: &mut crate::board::Shared, mut f: Frame, seq: u64, stamp: u64, c: &Counters) {
    g.mho_raw.frame_revision = Some(g.mho_raw.revision);
    (f.seq, f.stamp) = (seq, stamp);
    c.acquire(1);
    g.decoded += 1;
    g.frame = f.clone();
    g.queue.push_back(f);
    let mut full = 0;
    while g.queue.len() > QUEUE_MAX {
        full += g.queue.pop_front().map_or(0, |old| u64::from(old.queue_counts()));
    }
    g.dropped += full;
    c.exclude(Cause::QueueFull, full);
    Counters::leave(&c.intake, 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::pipe;
    use std::sync::atomic::Ordering::Relaxed;

    /// The pipeline's counters as `:SYSTem:PIPeline:COUNt?` reads them: acquired, dropped (by cause and in total), in
    /// flight in the intake and in the queue.
    fn read(c: &Counters, out: &HwShared) -> (u64, [u64; Cause::ALL.len()], u64, u64, u64) {
        let (named, dropped) = c.by_cause();
        let g = lock(out);
        (c.read().0, named, dropped, c.intake.load(Relaxed), g.queued())
    }

    // Break it catches: a published frame not counted acquired, left in the thread's intake, the oldest of a full queue
    // left out without its cause or twice, a frame the queue does not count (re-read, drawn by the workers) counted as
    // making room, the newest not the screen's frame, the stamp of the publication instead of the arm.
    #[test]
    fn a_published_frame_is_acquired_queued_and_its_room_counted_once() {
        let out: HwShared = Default::default();
        let c = Counters::default();
        lock(&out).stamp = 9;
        for k in 0..QUEUE_MAX as u64 {
            publish_counted(&mut lock(&out), Frame::default(), k + 1, 3, &c);
        }
        let mut idle = [0; Cause::ALL.len()];
        assert_eq!(read(&c, &out), (4, idle, 0, 0, 4));
        publish_counted(&mut lock(&out), Frame::default(), 5, 3, &c);
        idle[Cause::QueueFull as usize] = 1;
        assert_eq!(read(&c, &out), (5, idle, 1, 0, 4), "the oldest made room");
        let g = lock(&out);
        assert_eq!((g.decoded, g.dropped, g.frame.seq, g.frame.stamp), (5, 1, 5, 3));
        assert_eq!(g.queue.front().map(|f| f.seq), Some(2));
        drop(g);
        // a frame the queue does not count makes room uncounted
        lock(&out).queue = Default::default();
        lock(&out).queue.push_back(Frame { reread: true, ..Default::default() });
        lock(&out).queue.extend((0..QUEUE_MAX - 1).map(|_| Frame::default()));
        publish_counted(&mut lock(&out), Frame::default(), 6, 3, &c);
        assert_eq!(read(&c, &out).1[Cause::QueueFull as usize], 1);
        assert_eq!((c.read().0, c.intake.load(Relaxed), lock(&out).dropped), (6, 0, 1));
    }

    /// Workers whose ledger refuses every retained record (the retained records at their bound).
    struct Refusing(&'static Counters);

    impl pipe::Workers for Refusing {
        fn accepting(&self) -> bool {
            false
        }
        fn retain(&self) -> pipe::Retain {
            pipe::Retain::Refused(self.0)
        }
        fn take_buffer(&self) -> Option<Box<dyn std::any::Any + Send>> {
            None
        }
        fn feed(&self, _: pipe::Feed) {}
        fn help(&self, _: &mut pipe::Helper) -> bool {
            false
        }
        fn help_done(&self, _: &mut pipe::Helper) {}
    }

    // Break it catches: a frame the ledger refused counted a second time under QueueFull or in `dropped` beside the
    // queue's own count (`Queue::full`), or left in the thread's intake.
    #[test]
    fn a_frame_the_ledger_refuses_is_counted_once_by_the_queue() {
        let c: &'static Counters = Box::leak(Box::default());
        let _workers = pipe::stand_in(Box::leak(Box::new(Refusing(c))));
        let out: HwShared = Default::default();
        publish_counted(&mut lock(&out), Frame::default(), 1, 0, c);
        let mut once = [0; Cause::ALL.len()];
        once[Cause::QueueFull as usize] = 1;
        assert_eq!(read(c, &out), (1, once, 1, 0, 0));
        let g = lock(&out);
        assert_eq!((g.queue.full, g.dropped, g.decoded, g.frame.seq), (1, 0, 1, 1));
    }
}
