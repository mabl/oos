// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use std::num::NonZeroU32;

const GENERATION: u64 = 17;

fn fixture(slot: u32) -> Owner {
    Owner {
        generation: GENERATION,
        cancelled: false,
        user_stop: false,
        attached: true,
        spent: false,
        before: false,
        after: true,
        current: slot,
        base: slot,
        buffer_available: true,
        restore_allowed: true,
        scratch: Vec::new(),
        log: vec![],
        inject: None,
        read_failed: false,
        reported: 0,
    }
}

fn cases(mut run: impl FnMut(Normal, CaptureRange, u32)) {
    for (timebase_fs, slot) in [(1_000_000_000_000, 0), (200_000_000_000, 8)] {
        let h = Horizontal { depth: 10_000, timebase_fs, delay_fs: 0 };
        let range = CaptureRange::new(8, slot, NonZeroU32::MIN).unwrap();
        for channels in [2, 4] {
            for index in 0..channels {
                let shape = AcquisitionShape::Single(AnalogChannel::from_index(index).unwrap());
                let plan = Normal::prepare(shape, channels, &Limits::standard(), h, Processing::Normal).unwrap();
                run(plan, range, 1 << index);
            }
        }
    }
}

fn expected(mask: u32, slot: u32) -> Vec<Step> {
    vec![
        Stop,
        Gate,
        ArmWithLogic(mask, slot),
        Gate,
        Current,
        Base,
        Stop,
        Stop,
        PlayIndexed(mask, slot),
        SelectRaw,
        ReadAnalog(20_016),
        AnalogOff,
        LogicOn,
        Stop,
        PlayLastLow,
        PlayLastHigh,
        RunPlayback(mask),
        SelectRaw,
        ReadRaw(20_016),
        SelectDisplay,
        ReadDisplay(2000),
        Stop,
        SelectRaw,
        LogicOff,
        AnalogOn,
    ]
}

#[test]
fn one_arm_and_three_owned_copies_survive_reuse_of_the_same_buffer() {
    cases(|plan, range, mask| {
        let mut owner = fixture(range.base());
        let step = plan.raw.step_fs;
        let result = owner.single(GENERATION, plan, range).unwrap();
        assert_eq!(owner.single(GENERATION, plan, range).err(), Some(Failure::Spent));
        assert_eq!(owner.log, expected(mask, range.base()));
        owner.scratch.fill(0);
        assert_eq!(result.generation, GENERATION);
        assert_eq!(result.geometry.input.mask(), mask);
        assert_eq!(result.geometry.raw.step_fs, step);
        assert_eq!(result.geometry.display.width_fs, 10 * step);
        let mut analog = vec![0x0101; 10_000];
        let mut raw = vec![0x0202; 10_000];
        let mut display = vec![0x0303; 1000];
        analog[9999] = 0xb101;
        raw[9999] = 0xb202;
        display[0] = 0x03a3;
        display[999] = 0xb303;
        assert_eq!(result.analog.prefix, std::array::from_fn(|i| if i == 0 { 0xa1 } else { 1 }));
        assert_eq!(result.analog.codes, analog);
        assert_eq!(result.raw.prefix, std::array::from_fn(|i| if i == 0 { 0xa2 } else { 2 }));
        assert_eq!(result.raw.words, raw);
        assert_eq!(result.display.words, display);
    });
}

#[test]
fn reject_stale_entry_and_inconsistent_gate_or_indices_before_playback() {
    use Failure::*;
    cases(|plan, range, mask| {
        let slot = range.base();
        for (mut owner, error, end) in [
            (Owner { cancelled: true, ..fixture(slot) }, Cancelled, 0),
            (Owner { user_stop: true, ..fixture(slot) }, UserStopped, 0),
            (Owner { attached: false, ..fixture(slot) }, Detached, 0),
            (Owner { generation: GENERATION + 1, ..fixture(slot) }, Stale, 0),
            (Owner { buffer_available: false, ..fixture(slot) }, UnsafeBuffer, 0),
            (Owner { before: true, ..fixture(slot) }, GateOrRange, 2),
            (Owner { after: false, ..fixture(slot) }, GateOrRange, 4),
            (Owner { current: slot + 1, ..fixture(slot) }, GateOrRange, 6),
            (Owner { base: slot + 1, ..fixture(slot) }, GateOrRange, 6),
        ] {
            assert_eq!(owner.single(GENERATION, plan, range).err(), Some(error));
            assert_eq!(owner.log, expected(mask, slot)[..end]);
        }
        let mut owner = fixture(slot);
        let batch = CaptureRange::new(8, slot, NonZeroU32::new(2).unwrap()).unwrap();
        assert_eq!(owner.single(GENERATION, plan, batch).err(), Some(GateOrRange));
        assert!(owner.log.is_empty());
    });
}

#[test]
fn every_interruption_is_terminal_even_after_the_last_effect() {
    cases(|plan, range, mask| {
        let trace = expected(mask, range.base());
        let reject = |at: usize, fault, error| {
            let mut owner = fixture(range.base());
            owner.inject = Some((at, fault));
            // Reserve extra capacity to distinguish the original host allocation from a copy.
            // This checks the fake owner's storage only; it cannot establish DMA retirement.
            owner.scratch = Vec::with_capacity(20_016 + 127);
            let allocation = (owner.scratch.as_ptr(), owner.scratch.capacity());
            let check = |owner: &Owner| {
                assert_eq!(owner.log, trace[..at], "{at} {fault:?}");
                if matches!(fault, Fault::UserStop) {
                    assert_eq!(owner.generation, GENERATION);
                    assert!(!owner.cancelled);
                }
                let (size, marker) = match trace[at - 1] {
                    ReadAnalog(_) => (20_016, 1),
                    ReadRaw(_) => (20_016, 2),
                    ReadDisplay(_) => (2000, 3),
                    _ => return,
                };
                assert_eq!((owner.scratch.as_ptr(), owner.scratch.capacity()), allocation);
                assert_eq!(owner.scratch.len(), size);
                assert_eq!(owner.scratch[0], 0xa0 + marker);
                assert!(owner.scratch[1..size - 1].iter().all(|&b| b == marker));
                assert_eq!(owner.scratch[size - 1], 0xb0 + marker);
            };
            assert_eq!(owner.single(GENERATION, plan, range).err(), Some(error), "{at} {fault:?}");
            check(&owner);
            assert_eq!(owner.single(GENERATION, plan, range).err(), Some(Failure::Spent));
            check(&owner);
        };
        for (index, step) in trace.iter().enumerate() {
            let at = index + 1;
            reject(at, Fault::Ambiguous, Failure::UnknownEffect);
            reject(at, Fault::Cancel, Failure::Cancelled);
            reject(at, Fault::UserStop, Failure::UserStopped);
            reject(at, Fault::Detach, Failure::Detached);
            reject(at, Fault::Replace, Failure::Stale);
            if let ReadAnalog(n) | ReadRaw(n) | ReadDisplay(n) = *step {
                reject(at, Fault::ReadError, Failure::ReadFailed);
                for count in [0, n - 1, n + 1, usize::MAX] {
                    reject(at, Fault::Count(count), Failure::WrongLength);
                }
                reject(at, Fault::Unreleased, Failure::UnsafeBuffer);
            }
            if at >= trace.len() - 3 {
                reject(at, Fault::DenyRestore, Failure::UnsafeRestore);
            }
        }
    });
}
