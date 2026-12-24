// SPDX-License-Identifier: GPL-2.0-or-later

//! Host polling from an already running analog Roll configuration. No Roll configuration writes.

use super::{plan, Batch, Processing, MS};
use crate::mho::adc_start::TRANSMIT;
use crate::mho::first_frame::tests::{test_cal, Board};
use crate::mho::first_frame::{
    read_once, spu, wpu, AcquisitionShape, AnalogChannel, Band, CaptureRange, Scope, Sweep, FIRST_HORIZONTAL, ROLL,
    SCAN,
};
use std::io::{self, Read};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    // STOP and RUN can leave the settings generation unchanged.
    start: u64,
    generation: u64,
}

const RUN: Run = Run { start: 1, generation: 7 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Rolling(Run),
    Stopped,
    Ordinary,
    Failed,
}

struct Owner {
    phase: Phase,
    scope: Scope,
    board: Board,
    request: u64,
}

// Each result stands alone. Its identity belongs to the host request, even for repeated data.
struct Segment {
    run: Run,
    request: u64,
    batch: Batch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    BeforeSnapshot,
    AfterSnapshot,
    AfterRead,
    Commit,
}

// Keep the start and return of each underlying read in the same trace as the register accesses.
struct Traced<'a, R>(&'a mut Board, &'a mut R);

impl<R: Read> Read for Traced<'_, R> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.0.log.push(('d', data.len() as u32, 0));
        let result = self.1.read(data);
        self.0.log.push(('e', result.as_ref().map_or(u32::MAX, |&n| n as u32), 0));
        result
    }
}

impl Owner {
    fn running() -> Self {
        let shape = AcquisitionShape::Single(AnalogChannel::Ch2);
        let mut scope = Scope { shape, s4008: ROLL | shape.mask(), ..Scope::default() };
        scope.fpga.s4004 = 1;
        scope.fpga.s1010 = 0x3000_0021;
        Self { phase: Phase::Rolling(RUN), scope, board: Board::default(), request: 0 }
    }

    fn stop(&mut self) {
        if matches!(self.phase, Phase::Rolling(_)) {
            self.scope.with(&mut self.board, |q| q.stop());
            self.phase = Phase::Stopped;
        }
    }

    fn ordinary(&mut self) -> Result<(), String> {
        self.stop();
        if self.phase != Phase::Stopped {
            return Err("cannot arm".into());
        }
        let gain = wpu(test_cal().record.gain);
        let view = self.scope.horizontal(&mut self.board, &FIRST_HORIZONTAL, &gain, Band::Full, Sweep::Auto)?;
        let range = CaptureRange::new(view.cap, 0, 1.try_into().unwrap())?;
        self.scope.capture(&mut self.board, range);
        self.phase = Phase::Ordinary;
        Ok(())
    }

    // One exclusive borrow covers the snapshot, one synchronous read and the decision to release
    // the whole batch. A changed request withdraws the result without interrupting the transfer.
    fn poll(
        &mut self,
        mut snapshot: impl FnMut(u32) -> Result<u32, &'static str>,
        stream: &mut impl Read,
        mut wanted: impl FnMut(Check) -> Option<Run>,
    ) -> Result<Option<Segment>, String> {
        let Phase::Rolling(run) = self.phase else { return Err("Roll inactive".into()) };
        if wanted(Check::BeforeSnapshot) != Some(run) {
            self.stop();
            return Ok(None);
        }
        self.scope.with(&mut self.board, |q| {
            let low = q.s.fpga.s1010 & !(1 << 28);
            for word in [low, low | (1 << 28), low] {
                q.s.fpga.s1010 = word;
                q.w(TRANSMIT, word);
            }
        });
        let mut count = |offset| {
            self.board.log.push(('r', offset, 0));
            snapshot(offset)
        };
        let output = count(0x11e8);
        let display = count(0x11ec);
        let next = plan(self.scope.shape, Processing::Normal, 1_000_000, 50 * MS, output, display);
        let next = next.inspect_err(|_| self.stop())?;
        if wanted(Check::AfterSnapshot) != Some(run) {
            self.stop();
            return Ok(None);
        }
        let Some(next) = next else { return Ok(None) };
        self.request += 1;
        // A read failure takes precedence over concurrent cancellation. Nothing can restart
        // this owner after a potentially partial transfer.
        self.phase = Phase::Failed;
        let bytes = read_once(Traced(&mut self.board, stream), next.bytes)?;
        self.phase = Phase::Rolling(run);
        if wanted(Check::AfterRead) != Some(run) {
            self.stop();
            return Ok(None);
        }
        let batch = next.decode(&bytes).inspect_err(|_| self.stop())?;
        if wanted(Check::Commit) != Some(run) {
            self.stop();
            return Ok(None);
        }
        Ok(Some(Segment { run, request: self.request, batch }))
    }
}

const SNAPSHOT: [(char, u32, u32); 5] = [
    ('w', 0x1010, 0x2000_0021),
    ('w', 0x1010, 0x3000_0021),
    ('w', 0x1010, 0x2000_0021),
    ('r', 0x11e8, 0),
    ('r', 0x11ec, 0),
];

fn check_poll(owner: &Owner, snapshot: bool, transfer: Option<(u32, u32)>, stopped: bool) {
    let mut expected = Board::default();
    if snapshot {
        expected.log.extend(SNAPSHOT);
    }
    if let Some((asked, returned)) = transfer {
        expected.log.extend([('d', asked, 0), ('e', returned, 0)]);
    }
    if stopped {
        // Require the full HAL stop after any transfer has returned, including the reset pulses.
        Owner::running().scope.with(&mut expected, |q| q.stop());
        assert_eq!(owner.phase, Phase::Stopped);
        assert_eq!(owner.scope.fpga.s4004 & 1, 0);
        assert_ne!(owner.scope.s4008 & ROLL, 0);
    }
    assert_eq!(owner.board.log, expected.log);
}

fn counts(output: u32, display: u32) -> impl FnMut(u32) -> Result<u32, &'static str> {
    move |offset| match offset {
        0x11e8 => Ok(output),
        0x11ec => Ok(display),
        _ => panic!("unexpected snapshot address"),
    }
}

#[test]
fn a_missed_pulse_can_repeat_a_whole_batch_without_extending_the_previous_one() {
    let mut owner = Owner::running();
    let mut stream = &[0x35; 864][..];
    let mut latched = [0, 0];
    // The display count 4095 checks the 12-bit decode. It is not a fill level to expect.
    for (pulse, expected) in [(Some([26, 4095]), 0), (Some([55, 1]), 1), (None, 2)] {
        // No indication of a missed pulse reaches the reader. Both banks keep their old words.
        if let Some(new) = pulse {
            latched = new;
        }
        let result = owner.poll(counts(latched[0], latched[1]), &mut stream, |_| Some(RUN)).unwrap();
        check_poll(&owner, true, (expected != 0).then_some((432, 432)), false);
        assert_eq!(owner.scope.fpga.s1010, 0x2000_0021);
        owner.board.log.clear();
        assert_eq!(stream.len(), 864 - 432 * expected);
        if expected == 0 {
            assert!(result.is_none());
            continue;
        }
        let segment = result.unwrap();
        assert_eq!((segment.run, segment.request), (RUN, expected as u64));
        assert_eq!(segment.batch.codes[1], vec![0x3535; 200]);
        assert_eq!(segment.batch.valid, 99_800..100_000);
        assert_eq!(segment.batch.origin_fs, -MS);
    }
    // A later marker after an empty poll has no known offset from either previous batch.
    let mut stream = &[0x84; 216][..];
    assert!(owner.poll(counts(0, 27), &mut stream, |_| Some(RUN)).unwrap().is_none());
    let later = owner.poll(counts(27, 27), &mut stream, |_| Some(RUN)).unwrap().unwrap();
    assert_eq!(later.request, 3);
    assert_eq!(later.batch.codes[1], vec![0x8484; 100]);
    assert_eq!(later.batch.origin_fs, -MS / 2);
}

#[test]
fn a_failed_snapshot_stops_before_reading_the_stream() {
    for bad in [0x11e8, 0x11ec] {
        let mut owner = Owner::running();
        let mut stream = &[0; 216][..];
        let snapshot = |off| if off == bad { Err("snapshot failed") } else { Ok(27) };
        assert!(owner.poll(snapshot, &mut stream, |_| Some(RUN)).is_err());
        check_poll(&owner, true, None, true);
        assert_eq!(stream.len(), 216);
    }
}

#[test]
fn stop_restart_and_changed_settings_withdraw_the_entire_request() {
    use Check::*;
    for change in [None, Some(Run { start: 2, ..RUN }), Some(Run { generation: 8, ..RUN })] {
        for at in [BeforeSnapshot, AfterSnapshot, AfterRead, Commit] {
            for count in [0, 27] {
                if count == 0 && matches!(at, AfterRead | Commit) {
                    continue;
                }
                let mut owner = Owner::running();
                let mut stream = &[0; 216][..];
                let wanted = |check| if check == at { change } else { Some(RUN) };
                assert!(owner.poll(counts(count, 20), &mut stream, wanted).unwrap().is_none());
                let transfer = matches!(at, AfterRead | Commit).then_some((216, 216));
                check_poll(&owner, at != BeforeSnapshot, transfer, true);
                assert_eq!(stream.is_empty(), matches!(at, AfterRead | Commit));
                assert!(owner.poll(counts(27, 0), &mut stream, |_| Some(RUN)).is_err());
            }
        }
    }
}

#[test]
fn stop_leaves_roll_selected_until_ordinary_capture_rearms() {
    let mut owner = Owner::running();
    let mut stream = &[0; 432][..];
    assert!(owner.poll(counts(27, 0), &mut stream, |_| Some(RUN)).unwrap().is_some());
    owner.stop();
    check_poll(&owner, true, Some((216, 216)), true);
    owner.board.log.clear();
    owner.ordinary().unwrap();
    // Include every mode write and RUN, and both fine enables (the stop repeats the playback word).
    let mut sequence = Vec::new();
    for &(op, off, value) in &owner.board.log {
        if op != 'w' {
            continue;
        }
        let field = match off {
            spu::COMPRESSION_MAIN | spu::TRANSMIT_AUX | spu::TRANSMIT_MAIN => value,
            0x4008 => value & (ROLL | SCAN),
            0x4080 => value & (1 << 28),
            0x1154 if value & (1 << 10) != 0 => 1 << 10,
            0x4004 if value & 1 != 0 => 1,
            _ => continue,
        };
        sequence.push((off, field));
    }
    assert_eq!(
        sequence,
        [
            (0x4008, ROLL), // analog processing on
            (0x4008, ROLL), // logic processing off
            (0x1170, 0x4000_0001),
            (0x11fc, 1000),
            (0x11f0, 10_000),
            (0x4008, ROLL), // zoom off
            (0x4080, 1 << 28),
            (0x1154, 1 << 10),
            (0x4080, 1 << 28),
            (0x4080, 1 << 28),
            (0x4080, 1 << 28),
            (0x4008, 0), // Roll off
            (0x4008, 0), // Scan off
            (0x4008, 0), // input mask
            (0x4004, 1),
        ]
    );
    assert!(owner.board.reads.is_empty());
    assert_ne!(owner.scope.s4080 & (1 << 28), 0);
    assert_ne!(owner.scope.s1154 & (1 << 10), 0);
    assert_eq!(owner.scope.s4008 & (ROLL | SCAN), 0);
    assert_eq!(owner.scope.fpga.s4004 & 1, 1);
    assert!(owner.poll(counts(27, 0), &mut stream, |_| Some(RUN)).is_err());
    assert_eq!(stream.len(), 216);
}

#[test]
fn a_failed_transfer_is_terminal_even_if_stop_arrives_during_the_read() {
    use std::cell::Cell;
    struct Stream<'a> {
        calls: usize,
        report: Option<usize>,
        wanted: &'a Cell<Option<Run>>,
    }
    impl Read for Stream<'_> {
        fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            assert_eq!(data.len(), 432);
            data.fill(0x55);
            self.wanted.set(None);
            self.report.ok_or(io::ErrorKind::Interrupted.into())
        }
    }
    for report in [None, Some(0), Some(216), Some(431), Some(432), Some(433)] {
        let mut owner = Owner::running();
        let wanted = Cell::new(Some(RUN));
        let mut stream = Stream { calls: 0, report, wanted: &wanted };
        let result = owner.poll(counts(54, 1), &mut stream, |_| wanted.get());
        assert_eq!(wanted.get(), None);
        let returned = report.map_or(u32::MAX, |n| n as u32);
        check_poll(&owner, true, Some((432, returned)), report == Some(432));
        if report == Some(432) {
            assert!(result.unwrap().is_none());
            assert_eq!(owner.phase, Phase::Stopped);
            assert_eq!(stream.calls, 1);
            continue;
        }
        assert!(result.is_err());
        let events = owner.board.log.len();
        owner.stop();
        assert!(owner.ordinary().is_err());
        assert!(owner.poll(counts(54, 1), &mut stream, |_| Some(RUN)).is_err());
        assert_eq!(owner.phase, Phase::Failed);
        assert_eq!(owner.board.log.len(), events);
        assert_eq!(stream.calls, 1);
    }
}
