// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The stopped own path's retained-page request. Only the acquisition thread accesses the FPGA.
use crate::board::{lock, HwShared};
use std::ops::Range;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Record {
    pub seq: u64,
    pub slot: u32,
    pub depth: u32,
    pub dt: f64,
    pub t0: f64,
    pub shape: oos_hal::mho::first_frame::AcquisitionShape,
    pub scale: [Option<(f64, f64)>; crate::model::NCH],
}

pub(crate) struct Page {
    pub seq: u64,
    pub channel: usize,
    pub range: Range<u32>,
    pub expires: Instant,
    pub reply: SyncSender<Result<Vec<f32>, String>>,
}

#[derive(Default)]
pub(crate) struct Retained {
    pub own: bool,
    pub live: bool,
    pub inflight: bool,
    pub record: Option<Record>,
    pub page: Option<Page>,
    /// The generation of the effective request: advanced, and the queue emptied, whenever what the owner would
    /// acquire changes (`own::sync`); the owner publishes a frame only while the generation of its arm is current.
    pub revision: u64,
    /// The owner's capture mask with its starting comparator, for the screen's `own::sync`.
    pub shape: Option<oos_hal::mho::first_frame::AcquisitionShape>,
    /// The effective request of `revision`.
    #[cfg(target_os = "linux")]
    pub(super) request: Option<super::own::Asked>,
    /// The generation `Shared::frame` was published in; its rate and depth describe the request only while current.
    pub frame_revision: Option<u64>,
    /// An ordinary Single's stamp and how many of its candidates the screen consumed without ending it (a zone miss,
    /// a segment of several): the owner publishes one candidate a trial and arms the next only when asked.
    pub single_trials: Option<(u64, u64)>,
    /// Single stamp, completed updates, requested updates.
    pub average_progress: Option<(u64, u32, u32)>,
    pub average_abort: Option<u64>,
    pub average_generation: Option<u64>,
    pub average_stop: Option<u64>,
    pub average_commit_revision: Option<u64>,
    pub average_software_trigger: bool,
}

/// One page, with no UI/board lock held over the wait. The deadline only abandons the reply.
/// The hardware owner must still finish or fail the transfer before doing any other I/O.
pub(crate) fn read(shared: &HwShared, generation: u64, channel: usize, range: Range<u32>) -> Result<Vec<f32>, String> {
    let (reply, result) = mpsc::sync_channel(1);
    let wait = Duration::from_secs(2);
    {
        let mut g = lock(shared);
        if !g.mho_raw.live || !g.hold || g.mho_raw.record.is_none_or(|r| r.seq != generation) {
            return Err("no matching stopped deep record".into());
        }
        if g.mho_raw.page.is_some() || g.mho_raw.inflight {
            return Err("a retained read is already pending".into());
        }
        g.mho_raw.page = Some(Page { seq: generation, channel, range, expires: Instant::now() + wait, reply });
    }
    result.recv_timeout(wait).map_err(|_| "retained read did not complete")?
}
