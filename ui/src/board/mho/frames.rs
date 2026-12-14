// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What both acquisition threads of the MHO900 (`own`, `hw`) do with a frame they made: hand it to the screen.

use crate::board::{lock, Frame, HwShared};

/// Frames the queue holds at most: the screen takes the newest.
pub(super) const QUEUE_MAX: usize = 4;

/// Hands a frame to the screen: the newest in the queue, the oldest dropped beyond `QUEUE_MAX`.
pub(super) fn publish(out: &HwShared, f: Frame, seq: u64) {
    let stamp = lock(out).stamp;
    publish_as(out, f, seq, stamp)
}

/// `publish` with the screen's stamp `stamp` (`Shared::stamp`) of the settings the frame was taken with (its arm).
pub(super) fn publish_as(out: &HwShared, mut f: Frame, seq: u64, stamp: u64) {
    f.seq = seq;
    let mut g = lock(out);
    f.stamp = stamp;
    g.decoded += 1;
    g.queue.push_back(f.clone());
    while g.queue.len() > QUEUE_MAX {
        g.queue.pop_front();
        g.dropped += 1;
    }
    g.frame = f;
}
