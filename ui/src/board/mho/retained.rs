// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The stopped own path's retained-page request. Only the acquisition thread accesses the FPGA.
use crate::board::{lock, Frame, HwShared};
use oos_hal::mho::first_frame as ff;
use std::ops::Range;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

/// A stopped capture's native record, as it was taken: its pages and their metadata come from these, never from the
/// screen's settings at the time of the read.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Record {
    pub seq: u64,
    pub slot: u32,
    /// The view of the capture, as the HAL validated it: the record's depth, sample interval and position.
    pub view: ff::View,
    pub shape: ff::AcquisitionShape,
    /// Each captured input's settings and probe ratio at the capture, which turn its codes into volts.
    pub inputs: [Option<(ff::Settings, f64)>; crate::model::NCH],
}

impl Record {
    pub fn depth(&self) -> u32 {
        self.view.depth
    }

    pub fn dt(&self) -> f64 {
        self.view.dt as f64 / 1e15
    }

    /// The time of the record's first sample from the trigger point.
    pub fn t0(&self) -> f64 {
        (self.view.h.delay_fs - i64::from(self.view.depth) * self.view.dt / 2) as f64 / 1e15
    }
}

/// Whether an own-path frame is its acquisition's whole native record, which a RAW read may return as it is: samples,
/// not Peak pairs, and as many of each input as the record is deep (`Frame::acq`). A view's frame holds that many only
/// when its window is the whole record, uncompressed (`own::whole_record`).
pub(crate) fn whole(f: &Frame) -> bool {
    let mut inputs = f.ch.iter().filter(|v| !v.is_empty()).peekable();
    f.hw_peak == Some(false) && !f.envelope && inputs.peek().is_some() && inputs.all(|v| v.len() == f.acq.1)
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
