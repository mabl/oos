// SPDX-License-Identifier: GPL-2.0-or-later

//! Host-only Single transaction. Steps describe requests; an error can follow a side effect.
//! A gate transition and matching indices cannot identify an event or fence a memory writer.

use super::*;
use crate::mho::first_frame::{decode, CaptureRange, Frame};
use crate::mho::horizontal::PerLanePoints;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Stop,
    Gate,
    ArmWithLogic(u32, u32),
    Current,
    Base,
    PlayIndexed(u32, u32),
    SelectRaw,
    ReadAnalog(usize),
    AnalogOff,
    LogicOn,
    PlayLastLow,
    PlayLastHigh,
    RunPlayback(u32),
    ReadRaw(usize),
    SelectDisplay,
    ReadDisplay(usize),
    LogicOff,
    AnalogOn,
}
use Step::*;

struct Copies {
    generation: u64,
    geometry: Normal,
    analog: Frame,
    raw: Raw,
    display: Display,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Spent,
    Stale,
    Cancelled,
    UserStopped,
    Detached,
    GateOrRange,
    UnknownEffect,
    ReadFailed,
    UnsafeBuffer,
    WrongLength,
    UnsafeRestore,
}

struct Owner {
    generation: u64,
    cancelled: bool,
    user_stop: bool,
    attached: bool,
    spent: bool,
    before: bool,
    after: bool,
    current: u32,
    base: u32,
    // Independent assumptions of the fake. No DMA retirement mechanism is modelled.
    buffer_available: bool,
    restore_allowed: bool,
    scratch: Vec<u8>,
    log: Vec<Step>,
    inject: Option<(usize, Fault)>,
    read_failed: bool,
    reported: usize,
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    Ambiguous,
    Cancel,
    UserStop,
    Detach,
    Replace,
    ReadError,
    Count(usize),
    Unreleased,
    DenyRestore,
}

impl Owner {
    fn check(&self, generation: u64) -> Result<(), Failure> {
        if self.generation != generation {
            return Err(Failure::Stale);
        }
        if self.cancelled {
            return Err(Failure::Cancelled);
        }
        if self.user_stop {
            return Err(Failure::UserStopped);
        }
        if !self.attached {
            return Err(Failure::Detached);
        }
        if !self.buffer_available {
            return Err(Failure::UnsafeBuffer);
        }
        Ok(())
    }

    fn step(&mut self, generation: u64, step: Step) -> Result<(), Failure> {
        self.check(generation)?;
        self.log.push(step);
        if let Some((at, fault)) = self.inject {
            if self.log.len() == at {
                match fault {
                    Fault::Ambiguous => return Err(Failure::UnknownEffect),
                    Fault::Cancel => self.cancelled = true,
                    Fault::UserStop => self.user_stop = true,
                    Fault::Detach => self.attached = false,
                    Fault::Replace => self.generation += 1,
                    Fault::ReadError => self.read_failed = true,
                    Fault::Count(n) => self.reported = n,
                    Fault::Unreleased => self.buffer_available = false,
                    Fault::DenyRestore => self.restore_allowed = false,
                }
            }
        }
        self.check(generation)
    }

    fn read(&mut self, generation: u64, request: Step) -> Result<&[u8], Failure> {
        let (size, marker) = match request {
            ReadAnalog(n) => (n, 1),
            ReadRaw(n) => (n, 2),
            ReadDisplay(n) => (n, 3),
            _ => unreachable!(),
        };
        self.check(generation)?;
        self.scratch.resize(size, 0);
        self.scratch.fill(marker);
        // Distinguish both ends of each simulated transfer, even on a reported short read.
        self.scratch[0] = 0xa0 | marker;
        self.scratch[size - 1] = 0xb0 | marker;
        self.reported = size;
        self.step(generation, request)?;
        // Even a full buffer can accompany an error. Leave it with the spent owner.
        if self.read_failed {
            return Err(Failure::ReadFailed);
        }
        if self.reported != size || self.scratch.len() != size {
            return Err(Failure::WrongLength);
        }
        Ok(&self.scratch)
    }

    /// The caller reserves one slot and one exclusive generation for a new Single. It supplies
    /// that generation's fitted main view at base scale, zoom off, with thresholds, analog processing
    /// and logic acquisition configured. Any competing playback, arm, view or probe change must
    /// invalidate the generation. The fake samples cancellation and user STOP at step boundaries.
    /// User STOP can arrive within the same generation, independently of the owner's stop requests.
    fn single(&mut self, generation: u64, plan: Normal, range: CaptureRange) -> Result<Copies, Failure> {
        if std::mem::replace(&mut self.spent, true) {
            return Err(Failure::Spent);
        }
        self.check(generation)?;
        if range.count() != 1 {
            return Err(Failure::GateOrRange);
        }
        let slot = range.base();
        let mask = plan.input.mask();
        let points = plan.raw.words;
        let analog_size = PerLanePoints(points).aggregate(1).framed_bytes().read_len(1).ok_or(Failure::WrongLength)?;
        let raw_size = Raw::size(points).ok_or(Failure::WrongLength)?;
        let display_size = Display::size(plan.display.bins).ok_or(Failure::WrongLength)?;

        self.step(generation, Stop)?;
        self.step(generation, Gate)?;
        if self.before {
            return Err(Failure::GateOrRange);
        }
        self.step(generation, ArmWithLogic(mask, slot))?;
        // One scripted observation at the caller's decision point. No polling or timeout policy.
        self.step(generation, Gate)?;
        if !self.after {
            return Err(Failure::GateOrRange);
        }
        self.step(generation, Current)?;
        let current = self.current;
        self.step(generation, Base)?;
        if current != slot || self.base != slot {
            return Err(Failure::GateOrRange);
        }

        // Stop capture, then stop/reset for the indexed playback request.
        self.step(generation, Stop)?;
        self.step(generation, Stop)?;
        self.step(generation, PlayIndexed(mask, slot))?;
        self.step(generation, SelectRaw)?;
        let bytes = self.read(generation, ReadAnalog(analog_size))?;
        let analog = decode(bytes, 1, points).map_err(|_| Failure::WrongLength)?.remove(0);

        self.step(generation, AnalogOff)?;
        self.step(generation, LogicOn)?;
        self.step(generation, Stop)?;
        self.step(generation, PlayLastLow)?;
        self.step(generation, PlayLastHigh)?;
        self.step(generation, RunPlayback(mask))?;
        self.step(generation, SelectRaw)?;
        let bytes = self.read(generation, ReadRaw(raw_size))?;
        let raw = Raw::decode(points, bytes).ok_or(Failure::WrongLength)?;
        self.step(generation, SelectDisplay)?;
        let bytes = self.read(generation, ReadDisplay(display_size))?;
        let display = Display::decode(plan.display.bins, bytes).ok_or(Failure::WrongLength)?;

        self.step(generation, Stop)?;
        for step in [SelectRaw, LogicOff, AnalogOn] {
            if !self.restore_allowed {
                return Err(Failure::UnsafeRestore);
            }
            self.step(generation, step)?;
        }
        if !self.restore_allowed {
            return Err(Failure::UnsafeRestore);
        }
        Ok(Copies { generation, geometry: plan, analog, raw, display })
    }
}

mod tests;
