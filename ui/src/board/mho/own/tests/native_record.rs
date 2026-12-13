// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! RAW, and MAXimum while stopped, on the own path: the native record behind the record shown, read from the frame
//! only where the frame is the whole record, else from the stopped retained record or not at all, never from the
//! screen. The screen, the remote session and the owner run on the test's thread; only the page reads of the stopped
//! owner run beside it, on a board that answers each playback with codes that name their lane and sample.

use super::*;
use crate::model::{mdepths, tscales, AcqMode, RunState, TrigMode, WaveId, VSCALES};
use crate::scpi::Scpi;
use crate::ui::{testkit, Ui};
use std::sync::atomic::AtomicBool;

/// The code a page read gives for sample `n` of the record of wire lane `lane`.
fn code(lane: usize, n: u32) -> u16 {
    (30_000 + 4_000 * lane as u32 + n % 3_989) as u16
}

/// The stopped board for page reads: each playback answered with `code` of every lane from the main window's start.
#[derive(Default)]
struct Pages {
    lanes: usize,
    start: u32,
    reads: usize,
}

impl Bus for Pages {
    fn wr(&mut self, off: u32, v: u32) {
        if off == ff::spu::MAIN_WINDOW_START {
            self.start = v;
        }
    }
    fn rd(&mut self, off: u32) -> u32 {
        if off == 0x4034 {
            1 << 13
        } else {
            0
        }
    }
}

impl adc_start::Io for Pages {
    fn sleep_us(&mut self, _: u64) {}
    fn now_us(&mut self) -> u64 {
        0
    }
}

impl ff::Io for Pages {
    fn afe_write(&mut self, _: usize, _: u8, _: u16) -> Result<(), String> {
        Ok(())
    }
    fn gear(&mut self, _: usize, _: u8) -> Result<(), String> {
        Ok(())
    }
    fn c2h(&mut self, bytes: usize) -> Result<Vec<u8>, String> {
        self.reads += 1;
        let points = (bytes - 16) / 2 / self.lanes;
        let mut out = vec![0u8; 16];
        for i in 0..points as u32 {
            for lane in 0..self.lanes {
                out.extend(code(lane, self.start + i).to_le_bytes());
            }
        }
        Ok(out)
    }
}

fn step_index(values: &[f32], value: f32) -> usize {
    values.iter().position(|&v| (v - value).abs() <= value * 1e-6).unwrap()
}

/// The owner on the inputs of `mask`, triggered by the lowest of them, each with its own calibration.
pub(super) fn owner(mask: u32) -> Own {
    let mut o = own();
    let primary = ff::AnalogChannel::from_index(mask.trailing_zeros() as usize).unwrap();
    let shape = ff::AcquisitionShape::from_mask(mask, primary).unwrap();
    let mut scope = ff::Scope { shape, ..o.scope() };
    if shape.lanes() == 2 {
        scope.fpga.s105c = ff::coarse_gain_word(1);
    }
    o.session = fixture_session(scope);
    o.primary = primary;
    o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal).unwrap();
    let words = *o.afe.words();
    for (_, ch) in shape.active() {
        let book = book_for(ch.index());
        let cal = book.cal(&ff::FIRST).unwrap();
        let afe = ff::AfeShadow::new(ch, words);
        if ch == primary {
            (o.book, o.cal, o.afe) = (book, cal, afe);
        } else {
            o.others[ch.index()] = Some(Other { settings: o.settings, cal, book, afe, probe: 1.0 });
        }
    }
    o
}

struct Bench {
    out: HwShared,
    o: Own,
    ui: Ui,
    scpi: Scpi,
    cv: crate::gfx::Canvas,
}

impl Bench {
    /// The inputs of `mask` at 50 mV/div, `tdiv` and `depth` with `acq`: a Single taken by the owner and the screen
    /// stopped on its frame.
    fn single(mask: u32, tdiv: f32, depth: u32, acq: AcqMode) -> Self {
        let mut b = Self::new(mask, tdiv, depth, acq, |_| {});
        b.arm();
        b.take(Board { mask: Some(mask), ready: 1, ..Default::default() });
        b
    }

    /// The screen and the owner on the inputs of `mask` at 50 mV/div, `tdiv` and `depth` with `acq`, the model then
    /// changed by `prepare`.
    fn new(mask: u32, tdiv: f32, depth: u32, acq: AcqMode, prepare: impl FnOnce(&mut crate::model::Model)) -> Self {
        crate::board::mho::test_own_seeded();
        let out: HwShared = Default::default();
        {
            let mut g = lock(&out);
            g.mho_raw.own = true;
            g.mho_raw.owner = retained::Owner::Ready;
        }
        let o = owner(mask);
        let mut ui = Ui::new(crate::wave::Source::Hw { shared: out.clone(), seen: 0 });
        let m = &mut ui.m;
        for (c, ch) in m.ch.iter_mut().enumerate() {
            ch.on = mask & (1 << c) != 0;
            (ch.probe, ch.offset, ch.vscale) = (1.0, 0.0, step_index(&VSCALES, 0.05));
        }
        m.set_trigger_wave(WaveId::Ch(o.primary.index()), false);
        m.trig_level = 0.0;
        m.tscale = step_index(&tscales(), tdiv);
        m.mdepth = mdepths().iter().position(|d| d.1 == u64::from(depth)).unwrap();
        m.set_sweep(TrigMode::Normal);
        m.run = RunState::Run;
        if acq == AcqMode::Average {
            (m.avg_count, m.avg_hw) = (2, true);
        }
        m.acq = acq;
        prepare(m);
        let (scpi, _, cv) = testkit::scpi_session();
        Bench { out, o, ui, scpi, cv }
    }

    /// `:SINGLE`, published by the screen's step.
    fn arm(&mut self) {
        self.q(":SINGLE");
        self.ui.step(0.02);
    }

    /// The owner's capture on `board` and one step of the screen, which takes its frame: the Single complete and the
    /// hold published by then.
    fn take(&mut self, mut board: Board) {
        let status = || lock(&self.out).status.clone();
        assert_eq!(self.o.pass(&mut board, &self.out, &mut ok).unwrap(), Pass::Published(1), "{}", status());
        self.ui.step(0.02);
        assert_eq!(self.ui.m.run, RunState::Stop);
        assert!(lock(&self.out).hold, "held with the Single's last record");
    }

    fn q(&mut self, line: &str) -> String {
        testkit::q(&mut self.scpi, &mut self.ui, &self.cv, line).trim().to_owned()
    }

    /// `line` answered while the stopped owner serves page reads beside it, and the playbacks it made.
    fn read(&mut self, line: &str) -> (String, usize) {
        let (answers, reads) = self.read_lines(&[line.to_owned()]);
        (answers.into_iter().next().unwrap(), reads)
    }

    /// `lines` answered one after the other while the stopped owner serves page reads beside them.
    fn read_lines(&mut self, lines: &[String]) -> (Vec<String>, usize) {
        let mut pages = Pages { lanes: self.o.scope().lanes() as usize, ..Default::default() };
        let done = AtomicBool::new(false);
        let (o, out) = (&mut self.o, &self.out);
        let answers = std::thread::scope(|s| {
            let pages = &mut pages;
            let done = &done;
            s.spawn(move || {
                if lock(out).mho_raw.owner.ended() {
                    assert_eq!(o.pass(pages, out, &mut ok).unwrap(), Pass::End);
                    return;
                }
                while !done.load(Ordering::Acquire) {
                    assert_eq!(o.pass(pages, out, &mut ok).unwrap(), Pass::Held);
                    std::thread::yield_now();
                }
            });
            let answers = lines
                .iter()
                .map(|line| testkit::q(&mut self.scpi, &mut self.ui, &self.cv, line).trim().to_owned())
                .collect();
            done.store(true, Ordering::Release);
            answers
        });
        (answers, pages.reads)
    }

    /// The answer to `line` as bytes, a block's payload without its header.
    fn block(&mut self, line: &str) -> Vec<u8> {
        let answer = self.scpi.exec_line(&mut self.ui, &self.cv, line);
        let digits = (answer[1] - b'0') as usize;
        let len: usize = std::str::from_utf8(&answer[2..2 + digits]).unwrap().parse().unwrap();
        answer[2 + digits..2 + digits + len].to_vec()
    }

    fn preamble(&mut self, channel: usize, mode: &str) -> Vec<f64> {
        let pre = self.q(&format!(":WAV:SOUR CHAN{};:WAV:MODE {mode};:WAV:FORM ASC;:WAV:PRE?", channel + 1));
        pre.split(',').map(|x| x.parse().unwrap()).collect()
    }

    fn error(&mut self) -> String {
        self.q(":SYST:ERR?")
    }

    /// The volts of `channel`'s native samples `first..=last` (1-based) as the capture's settings give them.
    fn expected(&self, record: retained::Record, channel: usize, first: u32, last: u32) -> Vec<f32> {
        let (s, probe) = record.inputs[channel].unwrap();
        let lane = record.shape.wire_lane(ff::AnalogChannel::from_index(channel).unwrap()).unwrap();
        let codes: Vec<u16> = (first - 1..last).map(|n| code(lane, n)).collect();
        let volts = ff::volts(&codes, ff::ground(s.offset_nv, s.vertical.scale_nv), ff::increment(s.vertical.scale_nv));
        volts.into_iter().map(|v| v * probe as f32).collect()
    }

    /// A RAW page of `channel` through the remote session, checked sample by sample against the record.
    fn page(&mut self, channel: usize, first: u32, last: u32) {
        let record = lock(&self.out).mho_raw.record.unwrap();
        self.q(&format!(
            ":WAV:SOUR CHAN{};:WAV:MODE RAW;:WAV:FORM ASC;:WAV:STAR {first};:WAV:STOP {last}",
            channel + 1
        ));
        let (data, reads) = self.read(":WAV:DATA?");
        assert_eq!(reads, 1, "CH{} {first}..={last}: one playback", channel + 1);
        let digits = data.as_bytes()[1] - b'0';
        let got: Vec<f64> = data[2 + digits as usize..].split(',').map(|x| x.parse().unwrap()).collect();
        let want = self.expected(record, channel, first, last);
        assert_eq!(got.len(), want.len(), "CH{} {first}..={last}", channel + 1);
        for (k, (g, w)) in got.iter().zip(&want).enumerate() {
            assert!((g - *w as f64).abs() <= 1e-6 * (*w as f64).abs() + 1e-9, "CH{} sample {}", channel + 1, k + 1);
        }
        assert_eq!(self.error(), "0,\"No error\"");
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs() + 1e-15
}

// Break it catches: a frame chosen as the native record by the depth or the menu rather than by what the view
// transfers (a centred window, compression or Peak pairs), the owner keeping a record to play back for Average or
// HighRes, which it cannot play back, or none for a Normal window.
#[test]
fn the_owner_and_the_screen_agree_which_frames_are_the_whole_record() {
    let mut o = own();
    let mut seen = [0usize; 4];
    for mask in [FIXTURE_MASK, PAIR_MASK, 0b1111] {
        let shape = ff::AcquisitionShape::from_mask(mask, ff::AnalogChannel::Ch4).unwrap();
        for processing in [
            ff::Processing::Normal,
            ff::Processing::Peak,
            ff::Processing::Average(2),
            ff::Processing::HighRes(ff::HighRes::Six),
        ] {
            let timebases = (6..=18u32).flat_map(|e| [1, 2, 5].map(|k| k * 10i64.pow(e)));
            for timebase_fs in timebases.filter(|&s| ff::timebase_on_grid(s)) {
                for depth in std::iter::once(ff::AUTO_DEPTH).chain(ff::DEPTHS) {
                    let h = ff::Horizontal { timebase_fs, depth, delay_fs: 0 };
                    let Ok(v) = shape.view(&h, processing) else { continue };
                    let mut f = empty_frame(&v);
                    for (_, ch) in shape.active() {
                        f.ch[ch.index()] = vec![0.0; v.points as usize];
                    }
                    let whole = v.memory_start == 0 && v.memory_length == v.depth && v.compression == 1 && !v.peak();
                    let case = format!("{mask:#x} {processing:?} {timebase_fs} fs {} points", v.depth);
                    assert_eq!(whole_record(&v), whole, "{case}");
                    assert_eq!(retained::whole(&f), whole, "{case}");
                    o.view = v;
                    let playback = matches!(processing, ff::Processing::Normal | ff::Processing::Peak);
                    assert_eq!(o.retained(1, 0).is_some(), !whole && playback, "{case}");
                    seen[usize::from(v.memory_start != 0) + 2 * usize::from(v.compression != 1)] += 1;
                }
            }
        }
    }
    assert!(seen.iter().all(|&n| n > 0), "whole, windowed, compressed, both: {seen:?}");
}

// Break it catches: a Single's receipt completed before the hold that lets RAW read its stopped record is published,
// so that `*OPC?` and then `:WAV:POINts?` answer 1 and 0; also at the last record of a software segmented recording.
#[test]
fn a_single_is_readable_when_its_receipt_completes() {
    for segments in [0, 1, 2] {
        let mut b = Bench::new(FIXTURE_MASK, 10e-6, 10_000, AcqMode::Normal, |m| m.segments = segments);
        let line = ":WAV:SOUR CHAN4;:WAV:MODE RAW;:WAV:STAR 1;:WAV:STOP 10000;:SINGLE;*OPC?;:WAV:POIN?";
        let mut program = crate::scpi::Program::new(line);
        assert!(b.scpi.poll_program(&mut b.ui, &b.cv, &mut program).is_none(), "segments {segments}");
        b.ui.step(0.02);
        let mut board = Board { mask: Some(FIXTURE_MASK), ready: 1, ..Default::default() };
        if segments == 2 {
            assert_eq!(b.o.pass(&mut board, &b.out, &mut ok).unwrap(), Pass::Published(1));
            b.ui.step(0.02);
            assert!(b.scpi.poll_program(&mut b.ui, &b.cv, &mut program).is_none());
        }
        assert_eq!(b.o.pass(&mut board, &b.out, &mut ok).unwrap(), Pass::Published(1));
        b.ui.step(0.02);
        let answer = b.scpi.poll_program(&mut b.ui, &b.cv, &mut program).map(String::from_utf8);
        assert_eq!(answer, Some(Ok("1;10000".into())), "segments {segments}");
    }
}

// Break it catches: the second arm overwrote the owner's slot, so a STOP edit changes the scale of the first
// segment's native samples even though the screen still has them all.
#[test]
fn a_whole_segment_keeps_its_scale_after_arming_over_its_slot() {
    let mut b = Bench::new(FIXTURE_MASK, 200e-6, 10_000, AcqMode::Normal, |m| m.segments = 2);
    b.arm();
    let mut board = Board { ready: 1, ..Default::default() };
    assert_eq!(b.o.pass(&mut board, &b.out, &mut ok).unwrap(), Pass::Published(1));
    b.ui.step(0.02);
    assert_eq!(b.ui.counts.records, 1);
    let mut looks = 0;
    let pass = b.o.pass(&mut board, &b.out, &mut || {
        looks += 1;
        if looks == 2 {
            b.scpi.exec_line(&mut b.ui, &b.cv, ":STOP");
            b.ui.step(0.02);
        }
        Ok(())
    });
    assert_eq!(pass.unwrap(), Pass::Rearm);
    assert_eq!(b.ui.m.run, RunState::Stop);
    assert_eq!(b.ui.counts.records, 1);
    b.q(":CHAN4:SCAL 0.001;:CHAN4:OFFS 0.002;:WAV:STAR 1;:WAV:STOP 10000");
    b.ui.step(0.02);
    let pre = b.preamble(FIXTURE_CHANNEL, "RAW");
    assert_eq!(pre[2], 10_000.0);
    assert!(close(pre[7], 0.05 * 8.0 / 250.0), "capture scale: {pre:?}");
    assert_eq!(pre[8], 0.0);
}

// Break it catches: the centred 5k transfer of a 10k record at 10 us/div given as the native record (RAW and stopped
// MAXimum with 5000 points, the screen's origin), pages not aligned to the window or cut at the record's end, a page
// beyond the record answered with part of it.
#[test]
fn a_windowed_record_is_read_from_the_retained_record() {
    let mut b = Bench::single(FIXTURE_MASK, 10e-6, 10_000, AcqMode::Normal);
    let v = b.o.view;
    assert_eq!((v.memory_start, v.memory_length, v.compression), (2500, 5000, 1));
    let record = lock(&b.out).mho_raw.record.expect("a window keeps the record");
    assert_eq!(record.view, v);
    let ch = FIXTURE_CHANNEL;
    for mode in ["RAW", "MAX"] {
        b.q(":WAV:STAR 1;:WAV:STOP 10000");
        let pre = b.preamble(ch, mode);
        assert_eq!(pre[2], 10_000.0, "{mode}");
        assert!(close(pre[4], v.dt as f64 / 1e15), "{mode}: {pre:?}");
        assert!(close(pre[5], -5_000.0 * v.dt as f64 / 1e15), "{mode}: {pre:?}");
    }
    b.q(":WAV:STAR 1;:WAV:STOP 100000000");
    assert_eq!(b.preamble(ch, "NORM")[2], b.ui.channel_points(ch, false) as f64, "NORMal stays the screen");
    for (first, last) in [(1, 10_000), (2_497, 2_510), (7_499, 7_503), (9_993, 10_000), (10_000, 10_000)] {
        b.page(ch, first, last);
    }
    b.ui.set_offline(true);
    b.q(":WAV:STAR 1;:WAV:STOP 10000");
    assert_eq!(b.preamble(ch, "RAW")[2], 10_000.0, "an offline session reads the same record");
    b.ui.set_offline(false);
    b.q(":WAV:STAR 9999;:WAV:STOP 10001");
    assert_eq!(b.preamble(ch, "RAW")[2], 0.0);
    let (data, reads) = b.read(":WAV:DATA?");
    assert!(data.starts_with("-230,") && reads == 0, "refused before any playback: {data}");
    assert!(b.error().starts_with("-230,"));
}

/// A rising edge through 0 V between transferred samples 2504 and 2505, flat beyond it.
fn late_edge(i: u16) -> u16 {
    (32_768 + (i32::from(i) * 2 - 5_009) * 3_000).clamp(20_000, 45_000) as u16
}

// Break it catches: the retained record's origin taken from the nominal trigger point when the screen accepted the
// software trigger elsewhere in the frame (here 4.5 samples later): the record's sample 2501, the frame's first, then
// lies at another time than the same sample on the screen.
#[test]
fn a_retained_window_keeps_the_accepted_trigger() {
    let mut b = Bench::new(FIXTURE_MASK, 10e-6, 10_000, AcqMode::Normal, |_| {});
    b.arm();
    b.take(Board { mask: Some(FIXTURE_MASK), ready: 1, wave: Some(late_edge), ..Default::default() });
    let ch = FIXTURE_CHANNEL;
    let dt = b.o.view.dt as f64 / 1e15;
    let (_, frame_dt, frame_t0) = b.ui.raw_info(ch).unwrap();
    assert!(close(frame_dt, dt));
    let accepted = -frame_t0 / dt;
    assert!((accepted - 2_500.0).abs() >= 2.0, "the screen's trigger moved from the nominal point: {accepted}");
    b.q(":WAV:STAR 1;:WAV:STOP 10000");
    let pre = b.preamble(ch, "RAW");
    assert!(close(pre[5], frame_t0 - 2_500.0 * dt), "{pre:?}, frame origin {frame_t0}");
    b.q(":WAV:STAR 2501;:WAV:STOP 2510");
    assert!(close(b.preamble(ch, "RAW")[5], frame_t0), "the frame's first sample at the screen's time");
}

// Break it catches: a four-input record compressed to fit one read (500k transferred of 1M at 200 us/div) answered
// with the screen's points, a page of one input taken from another's lane, a page beyond the four-lane budget sent to
// the board.
#[test]
fn every_input_of_a_compressed_four_input_record_reads_its_own_lane() {
    let mut b = Bench::single(0b1111, 200e-6, 1_000_000, AcqMode::Normal);
    let v = b.o.view;
    assert!(v.compression > 1 && v.memory_start == 0, "{v:?}");
    for ch in 0..4 {
        b.q(":WAV:STAR 1;:WAV:STOP 1000000");
        let pre = b.preamble(ch, "RAW");
        assert_eq!(pre[2], 1_000_000.0, "CH{}", ch + 1);
        assert!(close(pre[4], v.dt as f64 / 1e15), "{pre:?}");
        b.page(ch, 1, 4_100);
        b.page(ch, 999_990, 1_000_000);
    }
    b.q(":WAV:SOUR CHAN2;:WAV:STAR 1;:WAV:STOP 250001");
    let (data, reads) = b.read(":WAV:DATA?");
    assert!(data.starts_with("-230,") && reads == 0, "refused before any playback: {data}");
}

// Break it catches: a pair's window read from the wrong lane, or its record kept for only the trigger source.
#[test]
fn both_inputs_of_a_windowed_pair_read_their_own_lane() {
    let mut b = Bench::single(PAIR_MASK, 10e-6, 10_000, AcqMode::Normal);
    assert_ne!(b.o.view.memory_start, 0);
    for ch in [0, FIXTURE_CHANNEL] {
        b.page(ch, 2_490, 2_600);
    }
    b.q(":WAV:SOUR CHAN2;:WAV:MODE RAW;:WAV:STAR 1;:WAV:STOP 8");
    assert_eq!(b.q(":WAV:PRE?").split(',').nth(2), Some("0"), "an input that was not captured");
}

// Break it catches: the whole record of a Normal or Average frame no longer read from the frame itself (or played
// back), its BYTE and WORD codes quantised to a scale edited in STOP (1 mV/div clips a 50 mV/div capture), and Peak
// pairs read as samples instead of from the retained record.
#[test]
fn a_whole_frame_is_read_with_its_capture_scale_and_peak_is_retained() {
    for (acq, counted) in [(AcqMode::Normal, false), (AcqMode::Average, false), (AcqMode::Average, true)] {
        let mut b = Bench::new(FIXTURE_MASK, 200e-6, 10_000, acq, |_| {});
        if counted {
            b.o.bench_average = average_single::Bench::Synthetic;
        }
        b.arm();
        b.take(Board { ready: 1, counted_gate: counted, ..Default::default() });
        if counted {
            assert_eq!(lock(&b.out).frame.own_average.and_then(|a| a.2), Some(2));
        }
        assert_eq!((b.o.view.memory_start, b.o.view.compression, b.o.view.points), (0, 1, 10_000));
        assert!(lock(&b.out).mho_raw.record.is_none(), "{acq:?}: no playback");
        let frame = b.ui.channel_page(FIXTURE_CHANNEL, true, 1, 10_000).unwrap().0;
        b.q(":WAV:STAR 1;:WAV:STOP 10000");
        let before = b.preamble(FIXTURE_CHANNEL, "RAW");
        assert_eq!(before[2], 10_000.0, "{acq:?}");
        assert!(close(before[7], 0.05 * 8.0 / 250.0), "{acq:?}: the capture's 50 mV/div: {before:?}");
        b.q(":CHAN4:SCAL 0.001;:CHAN4:OFFS 0.002");
        b.ui.step(0.02);
        for (format, width) in [("BYTE", 1), ("WORD", 2), ("ASC", 0)] {
            b.q(&format!(":WAV:FORM {format}"));
            let pre: Vec<f64> = b.q(":WAV:PRE?").split(',').map(|x| x.parse().unwrap()).collect();
            let codes = if width == 2 { 60_000.0 } else { 250.0 };
            assert!(close(pre[7], 0.05 * 8.0 / codes), "{acq:?} {format}: the capture's scale: {pre:?}");
            assert_eq!((pre[4], pre[5], pre[8]), (before[4], before[5], 0.0), "{acq:?} {format}: the capture's origin");
            let payload = b.block(":WAV:DATA?");
            let got: Vec<f64> = match width {
                0 => std::str::from_utf8(&payload).unwrap().split(',').map(|x| x.parse().unwrap()).collect(),
                1 => payload.iter().map(|&c| (f64::from(c) - pre[8] - pre[9]) * pre[7]).collect(),
                _ => payload
                    .chunks(2)
                    .map(|w| (f64::from(u16::from_le_bytes([w[0], w[1]])) - pre[8] - pre[9]) * pre[7])
                    .collect(),
            };
            assert_eq!(got.len(), frame.len(), "{acq:?} {format}");
            let step = if width == 0 { 1e-6 } else { pre[7] / 2.0 + 1e-12 };
            for (k, (g, f)) in got.iter().zip(&frame).enumerate() {
                assert!((g - *f as f64).abs() <= step.max(1e-6 * (*f as f64).abs()), "{acq:?} {format} sample {k}");
            }
            assert_eq!(b.error(), "0,\"No error\"", "{acq:?} {format}");
        }
        assert_eq!(b.read(":WAV:FORM ASC;:WAV:DATA?").1, 0, "{acq:?}: the frame, no playback");
    }
    let mut b = Bench::single(FIXTURE_MASK, 200e-6, 10_000, AcqMode::Peak);
    assert!(lock(&b.out).mho_raw.record.is_some(), "Peak keeps the record");
    b.page(FIXTURE_CHANNEL, 1, 64);
    b.page(FIXTURE_CHANNEL, 9_990, 10_000);
}

// Break it catches: an Average window (which the board cannot play back) answered with its transferred frame or the
// screen.
#[test]
fn an_average_window_is_unavailable() {
    let mut b = Bench::single(FIXTURE_MASK, 10e-6, 10_000, AcqMode::Average);
    assert_eq!((b.o.view.memory_start, b.o.view.memory_length), (2500, 5000));
    assert!(lock(&b.out).mho_raw.record.is_none());
    for mode in ["RAW", "MAX"] {
        b.q(":WAV:STAR 1;:WAV:STOP 8");
        assert_eq!(b.preamble(FIXTURE_CHANNEL, mode)[2], 0.0, "{mode}");
        let (data, reads) = b.read(":WAV:DATA?");
        assert!(data.starts_with("-230,\"no stopped deep record") && reads == 0, "{mode}: {data}");
        assert!(b.error().starts_with("-230,\"no stopped deep record"), "{mode}");
    }
    assert_eq!(b.preamble(FIXTURE_CHANNEL, "NORM")[2], 8.0, "NORMal stays the screen");
}

// Break it catches: a page's reply sent while its transfer still counts as pending, so that the next page asked for at
// once is refused as "already pending"; also after a page the owner refused (a stale record) or dropped (expired).
#[test]
fn consecutive_pages_follow_each_other_at_once() {
    let mut b = Bench::single(FIXTURE_MASK, 10e-6, 10_000, AcqMode::Normal);
    let record = lock(&b.out).mho_raw.record.unwrap();
    let lines: Vec<String> =
        (0..64u32).map(|k| format!(":WAV:STAR {};:WAV:STOP {};:WAV:DATA?", 1 + 150 * k, 8 + 150 * k)).collect();
    b.q(":WAV:SOUR CHAN4;:WAV:MODE RAW;:WAV:FORM ASC");
    let (answers, reads) = b.read_lines(&lines);
    assert_eq!(reads, 64);
    for (k, answer) in answers.iter().enumerate() {
        assert!(answer.starts_with('#'), "page {k}: {answer}");
    }
    assert_eq!(b.error(), "0,\"No error\"");
    // The reply taken while the owner cannot clear anything: the transfer is already over.
    let (reply, result) = std::sync::mpsc::sync_channel(0);
    let expires = std::time::Instant::now() + std::time::Duration::from_secs(60);
    lock(&b.out).mho_raw.page =
        Some(retained::Page { seq: record.seq, channel: FIXTURE_CHANNEL, range: 0..8, expires, reply });
    let done = AtomicBool::new(false);
    let (o, out) = (&mut b.o, &b.out);
    let (page, pending) = std::thread::scope(|s| {
        let done = &done;
        s.spawn(move || {
            let mut pages = Pages { lanes: 1, ..Default::default() };
            while !done.load(Ordering::Acquire) {
                assert_eq!(o.pass(&mut pages, out, &mut ok).unwrap(), Pass::Held);
            }
        });
        let taken = loop {
            let g = lock(out);
            if let Ok(page) = result.try_recv() {
                break (page, g.mho_raw.inflight);
            }
            drop(g);
            std::thread::yield_now();
        };
        done.store(true, Ordering::Release);
        taken
    });
    assert_eq!((page.map(|v| v.len()), pending), (Ok(8), false), "the reply comes after the transfer is over");
    let (stale, expired) = (std::sync::mpsc::sync_channel(1), std::sync::mpsc::sync_channel(1));
    let now = std::time::Instant::now();
    for (seq, expires, reply) in
        [(record.seq + 1, now + std::time::Duration::from_secs(60), stale.0), (record.seq, now, expired.0)]
    {
        lock(&b.out).mho_raw.page = Some(retained::Page { seq, channel: FIXTURE_CHANNEL, range: 0..8, expires, reply });
        let mut pages = Pages { lanes: 1, ..Default::default() };
        assert_eq!(b.o.pass(&mut pages, &b.out, &mut ok).unwrap(), Pass::Held);
        assert!(!lock(&b.out).mho_raw.inflight && lock(&b.out).mho_raw.page.is_none());
        assert_eq!(pages.reads, 0);
    }
    assert_eq!(stale.1.try_recv().unwrap(), Err("the stopped record has changed".into()));
    assert!(expired.1.try_recv().is_err(), "an expired page is dropped");
    b.page(FIXTURE_CHANNEL, 1, 8);
}

// Break it catches: page metadata or volts taken from the screen's settings after a STOP edit instead of the
// capture's, and a record that no longer backs the picture (dropped, of another frame, the owner stopped, RUN)
// answered with the screen.
#[test]
fn a_stopped_record_keeps_its_settings_and_a_stale_one_is_unavailable() {
    let mut b = Bench::single(FIXTURE_MASK, 10e-6, 10_000, AcqMode::Normal);
    let ch = FIXTURE_CHANNEL;
    b.q(":WAV:STAR 1;:WAV:STOP 10000");
    let before = b.preamble(ch, "RAW");
    b.q(":CHAN4:SCAL 0.2;:CHAN4:OFFS 0.1;:TIM:SCAL 2e-5;:TIM:OFFS 1e-6");
    b.ui.step(0.02);
    assert_eq!(b.ui.m.run, RunState::Stop);
    assert_eq!(b.preamble(ch, "RAW"), before, "the capture's scale, offset and time");
    b.page(ch, 4_000, 4_100);
    let record = lock(&b.out).mho_raw.record;
    let stale = |b: &mut Bench, why: &str| {
        b.q(":WAV:STAR 1;:WAV:STOP 8");
        assert_eq!(b.preamble(ch, "RAW")[2], 0.0, "{why}");
        let (data, reads) = b.read(":WAV:DATA?");
        assert!(data.starts_with("-230,") && reads == 0, "{why}: {data}");
        assert!(b.error().starts_with("-230,"), "{why}");
    };
    lock(&b.out).mho_raw.record = None;
    stale(&mut b, "dropped");
    lock(&b.out).mho_raw.record = record.map(|r| retained::Record { seq: r.seq + 1, ..r });
    stale(&mut b, "of another frame");
    lock(&b.out).mho_raw.record = record;
    lock(&b.out).mho_raw.owner = retained::Owner::Ending;
    stale(&mut b, "the owner stopped");
    lock(&b.out).mho_raw.owner = retained::Owner::Ready;
    b.ui.m.run = RunState::Run;
    stale(&mut b, "RUN");
}
