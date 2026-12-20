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
    /// The capture's conversion: its shape, its view as the HAL validated it (the record's depth, sample interval and
    /// position), and each captured input's settings and probe ratio, which turn its codes into volts.
    pub conversion: ff::Conversion,
}

impl Record {
    pub fn view(&self) -> ff::View {
        self.conversion.view()
    }

    pub fn shape(&self) -> ff::AcquisitionShape {
        self.conversion.shape()
    }

    /// Input `c`'s settings and probe ratio at the capture; `None` when it was not captured.
    pub fn input(&self, c: usize) -> Option<(ff::Settings, f64)> {
        self.conversion.input(c)
    }

    pub fn depth(&self) -> u32 {
        self.view().depth
    }

    pub fn dt(&self) -> f64 {
        self.view().dt as f64 / 1e15
    }

    /// The time of the record's first sample from the trigger point.
    pub fn t0(&self) -> f64 {
        let v = self.view();
        (v.h.delay_fs - i64::from(v.depth) * v.dt / 2) as f64 / 1e15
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

/// Where the own path's owner is (G-ACQ-57). The screen knows the own path from the launch (`Retained::own`), but
/// takes its frames, pages and receipts only from a ready owner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Owner {
    /// launched: the board's lock, the hand-over and its checks not yet taken
    #[default]
    Starting,
    /// the board taken: acquires for the screen
    Ready,
    /// ending, everything it published withdrawn (`withdraw`): a failure's cleanup, or the screen's request to end
    Ending,
    /// ended: the disposition of an orderly end, or the failure with its cleanup
    Ended(Result<String, String>),
}

impl Owner {
    pub fn ended(&self) -> bool {
        matches!(self, Owner::Ending | Owner::Ended(_))
    }
}

#[derive(Default)]
pub(crate) struct Retained {
    #[cfg(test)]
    pub layout_edit: u64,
    /// STOP edits change the preview but leave an admitted read's capture identity intact.
    #[cfg(test)]
    pub running_layout_edit: u64,
    pub own: bool,
    pub counter_epoch: u64,
    pub counter_status: Option<(&'static str, Instant)>,
    pub owner: Owner,
    /// The owner's thread, for the screen's orderly end to join (`own::retire`).
    #[cfg(target_os = "linux")]
    pub(super) thread: Option<std::thread::JoinHandle<()>>,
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

/// What a page asked of an owner that ended gets.
pub(crate) const ENDED: &str = "the acquisition has ended";

/// The owner ends (`Owner::Ending`, unless it has): under the caller's lock everything the screen could still take of
/// it goes at once: the queued frames, the rate and depth of the latest frame, the stopped record, a page waiting for
/// it, the Average progress and the request. The generation advances, so a capture or page in flight publishes
/// nothing. What the screen accepted before stays.
pub(crate) fn withdraw(g: &mut crate::board::Shared) {
    g.counter = None;
    g.counter_want = None;
    g.mho_raw.counter_status = None;
    let r = &mut g.mho_raw;
    if !r.owner.ended() {
        r.owner = Owner::Ending;
    }
    r.revision += 1;
    (r.frame_revision, r.record) = (None, None);
    r.single_trials = None;
    (r.average_progress, r.average_generation, r.average_commit_revision) = (None, None, None);
    if let Some(p) = r.page.take() {
        let _ = p.reply.send(Err(ENDED.into()));
    }
    g.discard_queue(crate::board::pipe::Cause::ObsoleteView, crate::board::pipe::counters());
    crate::board::request::withdraw_hw(g);
    g.force = false;
}

/// One page, with no UI/board lock held over the wait. The deadline only abandons the reply.
/// The hardware owner must still finish or fail the transfer before doing any other I/O.
pub(crate) fn read(shared: &HwShared, generation: u64, channel: usize, range: Range<u32>) -> Result<Vec<f32>, String> {
    let (reply, result) = mpsc::sync_channel(1);
    let wait = Duration::from_secs(2);
    {
        let mut g = lock(shared);
        if g.mho_raw.owner != Owner::Ready || !g.hold || g.mho_raw.record.is_none_or(|r| r.seq != generation) {
            return Err("no matching stopped deep record".into());
        }
        if g.mho_raw.page.is_some() || g.mho_raw.inflight {
            return Err("a retained read is already pending".into());
        }
        g.mho_raw.page = Some(Page { seq: generation, channel, range, expires: Instant::now() + wait, reply });
    }
    result.recv_timeout(wait).map_err(|_| "retained read did not complete")?
}
