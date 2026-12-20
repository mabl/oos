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
use oos_hal::mho::fir::{
    plan::{NormalPlan, PairPhase, Settings as PlanSettings},
    selection::{Impedance, InputSetting, Model, Request},
};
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
    /// a record sample answered with word 0 on every lane
    zero: Option<u32>,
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
                let word = if self.zero == Some(self.start + i) { 0 } else { code(lane, self.start + i) };
                out.extend(word.to_le_bytes());
            }
        }
        Ok(out)
    }
}

/// What `ask` gives while the stopped owner `o` serves page reads beside it from `pages`, and the playbacks it made.
fn serving<T>(o: &mut Own, out: &HwShared, mut pages: Pages, ask: impl FnOnce() -> T) -> (T, usize) {
    pages.lanes = o.scope().lanes() as usize;
    let done = AtomicBool::new(false);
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
        let answers = ask();
        done.store(true, Ordering::Release);
        answers
    });
    (answers, pages.reads)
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
    o.view = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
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
        let (scpi, ui, cv) = (&mut self.scpi, &mut self.ui, &self.cv);
        let ask = || lines.iter().map(|line| testkit::q(scpi, ui, cv, line).trim().to_owned()).collect();
        serving(&mut self.o, &self.out, Pages::default(), ask)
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
        let (s, probe) = record.input(channel).unwrap();
        let lane = record.shape().wire_lane(ff::AnalogChannel::from_index(channel).unwrap()).unwrap();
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
                    let Ok(v) = shape.view(&h, processing, ff::RateCells::HIGH) else { continue };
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
                    assert_eq!(o.retained(1, 0, o.conversion()).is_some(), !whole && playback, "{case}");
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
    assert_eq!(record.view(), v);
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

#[test]
fn fine_display_and_saved_reference_keep_volts_while_raw_keeps_the_capture_gain() {
    for c in 0..4 {
        let mask = 1 << c;
        crate::board::mho::test_own_hold(mask, c);
        let mut b = Bench::new(mask, 10e-6, 10_000, AcqMode::Normal, |_| {});
        let ch = format!(":CHAN{}", c + 1);
        b.q(&format!("{ch}:VERN ON;{ch}:SCAL 0.05065;{ch}:PROB 10"));
        b.arm();
        b.take(Board { mask: Some(mask), ready: 1, ..Default::default() });
        b.q(":WAV:STAR 1;:WAV:STOP 10000");
        let raw = b.preamble(c, "RAW");
        assert!(close(raw[7], 0.51 * 8. / 250.));
        assert!(close(b.preamble(c, "NORM")[7], 0.5065 * 8. / 250.));
        b.page(c, 4000, 4100);
        assert!(b.ui.ref_source_set(0, c));
        b.ui.ref_save_slot().unwrap();
        let saved = b.ui.ref_page(0, 1, 32).unwrap();
        assert!(close(saved.3, 0.5065));
        let (native, dt, origin) = b.ui.channel_page(c, true, 1, 0).unwrap();
        let start = ((saved.2 - origin) / dt).round() as usize;
        assert_eq!(saved.1, dt);
        assert_eq!(saved.0, native[start..start + saved.0.len()]);
        b.q(&format!("{ch}:PROB 1;{ch}:SCAL 0.00101;{ch}:OFFS 0.002"));
        b.ui.step(0.02);
        assert_eq!(b.ui.m.run, RunState::Stop);
        assert_eq!(b.ui.ref_page(0, 1, 32).unwrap(), saved);
        b.q(":WAV:STAR 1;:WAV:STOP 10000");
        assert_eq!(b.preamble(c, "RAW"), raw);
        b.page(c, 4000, 4100);
    }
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

/// The uncompressed 1 GSa/s Normal view of one input at 10 us/div: its whole 100k record.
fn view_1g(o: &Own) -> ff::View {
    let h = ff::Horizontal { timebase_fs: 10_000_000_000, depth: 100_000, delay_fs: 0 };
    let v = ff::AcquisitionShape::Single(o.primary).view(&h, ff::Processing::Normal, ff::RateCells::HIGH).unwrap();
    assert_eq!((v.rate, v.compression), (ff::SINGLE_HIGH_RATE, 1));
    v
}

/// The held Normal FIR plan on an MHO934 at 1 GSa/s of the owner's capture shape `shape`, each captured input at its
/// scale and band (an input not captured at 50 mV/div, Full).
fn held_plan(o: &Own, shape: ff::AcquisitionShape) -> NormalPlan {
    let input = |c: usize| {
        let ch = ff::AnalogChannel::from_index(c).unwrap();
        let v = shape.wire_lane(ch).map_or(ff::FIRST, |_| o.channel_state(c).0.vertical);
        InputSetting {
            input: ch,
            impedance: Impedance::OneMegohm,
            request: if v.band == ff::Band::Limit20 { Request::Limit20 } else { Request::Full },
            scale_nv: v.scale_nv,
            hardware_code: Some(3),
        }
    };
    let settings = PlanSettings {
        model: Model::Mho934,
        shape,
        processing: ff::Processing::Normal,
        rate: ff::SINGLE_HIGH_RATE,
        inputs: std::array::from_fn(input),
        calibration_bypass: false,
    };
    NormalPlan::new(settings, PairPhase::First).unwrap()
}

/// The owner's calibration of input `c`.
fn cal_of(o: &Own, c: usize) -> &ff::Cal {
    o.others[c].as_ref().map_or(&o.cal, |x| &x.cal)
}

/// The held conversion of `plan` on `view` with each captured input's own setting, probe ratio and calibration: the
/// checked binding for one input, its simulation seam for a group.
fn held(o: &Own, plan: &NormalPlan, view: &ff::View) -> Result<ff::Conversion, ff::ConversionError> {
    let shape = plan.settings().shape;
    let inputs = std::array::from_fn(|c| {
        let ch = ff::AnalogChannel::from_index(c).unwrap();
        shape.wire_lane(ch).map(|_| (o.channel_state(c).0, o.channel_state(c).1, cal_of(o, c)))
    });
    if shape.lanes() == 1 {
        ff::Conversion::planned(plan, view, inputs)
    } else {
        ff::Conversion::planned_grouped_sim(plan, view, inputs)
    }
}

/// The unity path's word for a split input's neutral word, from its written bank words: `32 G + O + floor(h G /
/// (64 p))`, `h` the word less 32768 and `p` the taps' numerator, saturated; the floor by hand.
fn reference(o: &Own, plan: &NormalPlan, ch: ff::AnalogChannel, word: u16) -> u16 {
    let s = o.channel_state(ch.index()).0;
    let w = ff::wpu_of(cal_of(o, ch.index()).record.gain, s.vertical.coupling, s.offset_nv, s.vertical.scale_nv);
    if plan.split_readout(ch, &w).is_none() {
        return word;
    }
    let design = plan.input(ch).second_pass.and_then(|p| p.candidate()).unwrap().design;
    let p = i64::from(design.scaling().unwrap().numerator());
    let (g, offset) = (i64::from(w.gain_word), i64::from(w.offset_word as i32));
    let t = (i64::from(word) - 32_768) * g;
    let floor = if t < 0 && t % (64 * p) != 0 { t / (64 * p) - 1 } else { t / (64 * p) };
    (32 * g + offset + floor).clamp(0, 65_535) as u16
}

/// The wire words of the record's samples `range` as the page board answers them, or each lane's reference word.
fn record_wire(o: &Own, range: std::ops::Range<u32>, to: Option<&NormalPlan>) -> Vec<u16> {
    let shape = o.scope().shape;
    let mut out = Vec::new();
    for n in range {
        for lane in 0..shape.lanes() as usize {
            let word = code(lane, n);
            out.push(match (to, shape.physical_input(lane)) {
                (Some(plan), Some(ch)) => reference(o, plan, ch, word),
                _ => word,
            });
        }
    }
    out
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Every consumer's part of a frame, compared bit for bit.
fn same_frame(a: &Frame, b: &Frame, case: &str) {
    for c in 0..4 {
        assert_eq!(bits(&a.ch[c]), bits(&b.ch[c]), "{case} CH{}", c + 1);
        let stats = |f: &Frame| (f.basic[c].valid, f.basic[c].values.map(f64::to_bits));
        assert_eq!(stats(a), stats(b), "{case} CH{}: basic statistics", c + 1);
        assert_eq!((a.range[c], a.own_scale[c]), (b.range[c], b.own_scale[c]), "{case} CH{}", c + 1);
    }
    assert_eq!((a.dt, a.pre, a.nominal_ti, a.acq, a.hw_peak), (b.dt, b.pre, b.nominal_ti, b.acq, b.hw_peak), "{case}");
}

fn wire_frame(codes: Vec<u16>) -> ff::Frame {
    ff::Frame { prefix: [0; 16], codes }
}

/// The planned frame of the record's first `depth` samples, checked against the present frame of their reference
/// words; whether each captured input was restored.
fn held_frame(b: &Bench, plan: &NormalPlan, planned: &ff::Conversion, case: &str) -> (Frame, [bool; 4]) {
    let depth = b.o.view.depth;
    let frame = b.o.frame_of(&wire_frame(record_wire(&b.o, 0..depth, None)), planned).unwrap();
    let reference = wire_frame(record_wire(&b.o, 0..depth, Some(plan)));
    same_frame(&frame, &b.o.screen_frame(&reference).unwrap(), case);
    let unrestored = b.o.screen_frame(&wire_frame(record_wire(&b.o, 0..depth, None))).unwrap();
    let restored = std::array::from_fn(|c| bits(&frame.ch[c]) != bits(&unrestored.ch[c]));
    (frame, restored)
}

/// The held conversion refuses a frame with a word out of reach, or of words that are not whole lane groups, and a
/// capture of another view of the owner.
fn held_refusals(b: &mut Bench, planned: &ff::Conversion, views: [ff::View; 2]) {
    let shape = b.o.scope().shape;
    let mut bad = record_wire(&b.o, 0..16, None);
    bad[7 * shape.lanes() as usize + shape.wire_lane(ff::AnalogChannel::Ch4).unwrap()] = 0;
    let unreadable = Err(ff::ConversionError::Unreadable(ff::AnalogChannel::Ch4, 7));
    assert_eq!(b.o.frame_of(&wire_frame(bad), planned).map(|_| ()), unreadable);
    if shape.lanes() > 1 {
        let short = wire_frame(record_wire(&b.o, 0..16, None)[..7].to_vec());
        assert_eq!(b.o.frame_of(&short, planned).map(|_| ()), Err(ff::ConversionError::Length(7)));
    }
    for v in views {
        b.o.view = v;
        let words = wire_frame(record_wire(&b.o, 0..16, None));
        assert_eq!(b.o.frame_of(&words, planned).map(|_| ()), Err(ff::ConversionError::Stale), "{v:?}");
        assert!(b.o.screen_frame(&words).is_ok());
    }
}

// Break it catches: a split input's words converted without restoration or restored twice, the screen's frame and
// the stopped record's page of the same samples converted differently, a refused word answered with a partial frame
// or page, or the held conversion used for a capture of another view (5 MSa/s, Peak). The owner captures CH4 at
// 1 GSa/s as it admits it (20 MHz); the test then gives it a Full setting with its calibration, which the owner does
// not admit at this rate, so that the held plan uploads the ordinary 350 MHz split design.
#[test]
fn a_held_split_readout_reaches_frames_and_pages_as_its_reference_words() {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    let mut b = Bench::new(FIXTURE_MASK, 1e-6, 10_000, AcqMode::Normal, |_| {});
    valid_stray(&mut b.o);
    b.arm();
    b.take(Board { mask: Some(FIXTURE_MASK), ready: 1, ..Default::default() });
    assert_eq!((b.o.view.rate, b.o.settings.vertical.band), (ff::SINGLE_HIGH_RATE, ff::Band::Limit20));
    assert!(lock(&b.out).mho_raw.record.is_none(), "a whole record is read from its frame");
    b.o.settings.vertical.band = ff::Band::Full;
    b.o.cal = b.o.book.cal(&b.o.settings.vertical).unwrap();
    let shape = b.o.scope().shape;
    let plan = held_plan(&b.o, shape);
    let planned = held(&b.o, &plan, &b.o.view).unwrap();
    let (frame, restored) = held_frame(&b, &plan, &planned, "CH4");
    assert_eq!(restored, [false, false, false, true]);
    let record = retained::Record { seq: lock(&b.out).frame.seq, slot: 0, conversion: planned };
    assert_eq!(record.view(), b.o.view, "a record plays back the view of its own conversion");
    lock(&b.out).mho_raw.record = Some(record);
    let (out, depth) = (b.out.clone(), b.o.view.depth);
    let page = |range: std::ops::Range<u32>| retained::read(&out, record.seq, FIXTURE_CHANNEL, range);
    let (pages, reads) = serving(&mut b.o, &b.out, Pages::default(), || [page(0..depth), page(4_000..4_100)]);
    assert_eq!(reads, 2);
    let [whole, part] = pages.map(Result::unwrap);
    assert_eq!(bits(&whole), bits(&frame.ch[FIXTURE_CHANNEL]), "the whole record's page is the frame");
    assert_eq!(bits(&part), bits(&frame.ch[FIXTURE_CHANNEL][4_000..4_100]));
    let zero = Pages { zero: Some(4_007), ..Default::default() };
    let (refused, _) = serving(&mut b.o, &b.out, zero, || page(4_000..4_100));
    assert!(refused.unwrap_err().contains("outside its split readout's reach"), "no page");
    let (out, seq) = (b.out.clone(), record.seq);
    let (other, reads) = serving(&mut b.o, &b.out, Pages::default(), || retained::read(&out, seq, 0, 0..8));
    assert_eq!((other, reads), (Err("the stopped record has changed".into()), 0), "CH1 was not captured");
    let low = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
    let peak = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Peak, ff::RateCells::STANDARD).unwrap();
    held_refusals(&mut b, &planned, [low, peak]);
}

// Break it catches: the same for groups, a split input read with another input's bank words or lane (a pair's order,
// a sparse quad's empty slot), or a unity or adjacent-mean input restored. No group is admitted at 1 GSa/s, so the
// held plan binds through the simulation seam to the trigger input's 1 GSa/s view, and only frames are converted:
// the board's session cannot play back a view it did not capture.
#[test]
fn a_held_split_readout_of_a_group_reaches_its_frames_as_its_reference_words() {
    for mask in [PAIR_MASK, 0b1101] {
        let mut b = Bench::new(mask, 10e-6, 10_000, AcqMode::Normal, |m| m.ch[2].bw = crate::model::BW_20M);
        b.arm();
        b.take(Board { mask: Some(mask), ready: 1, ..Default::default() });
        let captured = b.o.view;
        let shape = b.o.scope().shape;
        b.o.view = view_1g(&b.o);
        let plan = held_plan(&b.o, shape);
        assert_eq!(held(&b.o, &plan, &captured).map(|_| ()), Err(ff::ConversionError::View), "{mask:#x}");
        let planned = held(&b.o, &plan, &b.o.view).unwrap();
        let (_, restored) = held_frame(&b, &plan, &planned, &format!("{mask:#x}"));
        let want = std::array::from_fn(|c| mask & (1 << c) != 0 && c != 2);
        assert_eq!(restored, want, "{mask:#x}: CH3 is the adjacent mean");
        // A group has no Peak view: its capture's view and another rate's.
        let other = shape.view(&ff::FIRST_HORIZONTAL, ff::Processing::Normal, ff::RateCells::STANDARD).unwrap();
        held_refusals(&mut b, &planned, [captured, other]);
    }
}

// Break it catches: a held conversion kept across a trigger change (another source of the same inputs), so that a
// frame or page of the new capture is read through the old capture's binding.
#[test]
fn a_held_readout_of_another_trigger_source_is_refused() {
    let mut b = Bench::single(PAIR_MASK, 10e-6, 10_000, AcqMode::Normal);
    let captured = lock(&b.out).mho_raw.record.unwrap();
    let source = [ff::AnalogChannel::Ch1, ff::AnalogChannel::Ch4].into_iter().find(|&ch| ch != b.o.primary);
    let other = captured.shape().with_trigger(source.unwrap()).unwrap();
    b.o.view = view_1g(&b.o);
    let stale = held(&b.o, &held_plan(&b.o, other), &b.o.view).unwrap();
    assert_eq!(stale.shape(), other);
    let wire = wire_frame(record_wire(&b.o, 0..8, None));
    assert_eq!(b.o.frame_of(&wire, &stale).map(|_| ()), Err(ff::ConversionError::Stale));
    let current = held(&b.o, &held_plan(&b.o, captured.shape()), &b.o.view).unwrap();
    assert!(b.o.frame_of(&wire, &current).is_ok());
    lock(&b.out).mho_raw.record = Some(retained::Record { conversion: stale, ..captured });
    let out = b.out.clone();
    let page = || retained::read(&out, captured.seq, FIXTURE_CHANNEL, 0..8);
    let (refused, reads) = serving(&mut b.o, &b.out, Pages::default(), page);
    assert_eq!((refused, reads), (Err("the stopped record has changed".into()), 0));
}
