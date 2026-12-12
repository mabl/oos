// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's ADC data lines (protocols/mho-acquisition.md, "ADC data lines"): each ADC sends its samples over 28
//! lines, each with an input delay of 32 taps in the FPGA. This module scans the taps of every line against the ADCs'
//! test pattern and loads, for every line of an ADC, the middle of its passing taps in one common window. **Verified on
//! the unit** (an MHO934, mho-dev-57, issue #248): it ends the samples far off the signal, over six starts. The words
//! are the ones the stock start was seen to use (a trace with `mho-poll`); what a set check bit means is **assumed**
//! (which value forms the windows changes from start to start). OOS runs it at every start unless
//! `/oos/mho-adc-lines-off` is there.
//!
//! **Line numbering** (every log and report of OOS uses it): line n, 0 to 27, of the ADC selected in 0x1014 bits 19:12.
//! Lines 0 to 13 are group 0 and lines 14 to 27 group 1. A delay word (`DELAY`) loads line n with bit 28 (group 0) or
//! bit 29 (group 1) and the one-hot line mask bit 12 + (n mod 14). Its check is bit n mod 14 of the low halfword of
//! `CHECK[0]` (group 0) or `CHECK[1]` (group 1), which is bit n of the combined feedback word the training searches
//! (`adc_start::feedback`). Which of the ADC's output pairs, and which sample bit, line n carries is not established.

use super::acq;
use super::bus::Bus;

/// The ADC select (bits 19:12: 1 = ADC 0, 2 = ADC 1), the gray coding (bit 3) and the check's latch (bit 2).
pub const SELECT: u32 = 0x1014;
const SELECT_ADC: u32 = 0xff << 12;
pub const GRAY: u32 = 1 << 3;
pub const LATCH: u32 = 1 << 2;
/// The delay word: the tap in bits 8:0, a one-hot line mask in bits 27:12, bit 28 for lines 0 to 13, bit 29 for lines
/// 14 to 27. A write with bit 28 or 29 loads the tap into the masked lines; a write without them ends the load.
pub const DELAY: u32 = 0x1018;
const GROUP_LO: u32 = 1 << 28;
const GROUP_HI: u32 = 1 << 29;
/// The check of lines 0 to 13 and 14 to 27 against the test pattern, one bit per line in bits 13:0.
pub const CHECK: [u32; 2] = [0x1024, 0x1028];

/// Lines per ADC, lines per group (one check word, one group bit), taps per line.
pub const LINES: usize = 28;
pub const GROUP: usize = 14;
pub const TAPS: usize = 32;
/// The narrowest run of equal check bits taken as a window: the stock training's minimum for its reference (ADC 0's
/// feedback bit 2), which accepts the other lines by their match at the reference's taps (`MARGIN_RUN`);
/// and the windows of the calibration here.
pub const MIN_RUN: usize = 9;

/// OOS's margin report on the data lines: a line whose own run at its applied tap (`adc_start::run_at`) is narrower
/// than this is named in a warning. It is OOS's margin, not a stock limit: the stock training requires a run of at least
/// `MIN_RUN` taps only of its reference (ADC 0's feedback bit 2) and accepts every line whose feedback holds
/// the reference's level at the reference's centre, left or right tap, whatever that line's own run; OOS's line check
/// (every line at its applied tap) is what stops a start.
pub const MARGIN_RUN: usize = MIN_RUN;

/// The lines (by index) whose run in `runs` is under `MARGIN_RUN`, with their runs.
pub fn thin_lines(runs: &[usize; LINES]) -> Vec<(usize, usize)> {
    (0..LINES).filter(|&i| runs[i] < MARGIN_RUN).map(|i| (i, runs[i])).collect()
}

/// The margin report's warning for unit `u` with the lines under the margin `thin`, None when there are none.
pub fn margin_warning(u: usize, thin: &[(usize, usize)]) -> Option<String> {
    (!thin.is_empty()).then(|| {
        let l: Vec<String> = thin.iter().map(|(i, n)| format!("{} ({} taps)", i, n)).collect();
        format!(
            "WARNING: ADC {} data line(s) {} hold the reference's level over fewer than {} taps around their applied \
             taps (OOS's margin report, not a failure: stock accepts a line by its match at the reference's centre, \
             left or right tap)",
            u,
            l.join(", "),
            MARGIN_RUN
        )
    })
}

/// The margin report's warning over several starts for unit `u`, `thin` the lines under the margin of each start: the
/// lines under it in any start and in how many starts; None when none was.
pub fn spread_warning(u: usize, thin: &[&[(usize, usize)]]) -> Option<String> {
    let k = thin.iter().filter(|t| !t.is_empty()).count();
    let mut l: Vec<usize> = thin.iter().flat_map(|t| t.iter().map(|x| x.0)).collect();
    l.sort();
    l.dedup();
    let l: Vec<String> = l.iter().map(usize::to_string).collect();
    (k > 0).then(|| {
        format!(
            "WARNING: ADC {} data line(s) {} under OOS's margin of {} taps in {} of {} starts (OOS's margin report, not \
             a failure)",
            u,
            l.join("+"),
            MARGIN_RUN,
            k,
            thin.len()
        )
    })
}

/// The ADC register whose bits 11:8 choose the output: test pattern while scanning, normal data otherwise.
pub const ADC_MODE: u32 = 0x0d;
const MODE_FIELD: u16 = 0xf << 8;
const MODE_TEST: u16 = 0x5 << 8;
pub const MODE_NORMAL: u16 = 0x2 << 8;

/// One ADC's scan: `grid[tap]` holds the 28 check bits at that tap, line 0 in bit 0.
pub type Grid = [u32; TAPS];

fn delay_word(tap: u32, lines: u32, groups: u32) -> u32 {
    (tap & 0x1ff) | (lines & 0xffff) << 12 | groups
}

/// The writes that load `tap` into every line of the selected ADC.
pub fn load_all(tap: u32) -> [(u32, u32); 2] {
    [(DELAY, delay_word(tap, 0xffff, GROUP_LO | GROUP_HI)), (DELAY, delay_word(tap, 0, 0))]
}

/// The writes that load `tap` into line `line` (0..28) of the selected ADC.
pub fn load_line(line: usize, tap: u32) -> [(u32, u32); 2] {
    let group = if line < GROUP { GROUP_LO } else { GROUP_HI };
    [(DELAY, delay_word(tap, 1 << (line % GROUP), group)), (DELAY, delay_word(tap, 0, 0))]
}

/// 0x1014 with ADC `adc` (0 or 1) selected and the gray coding off, from `base` (the recording's).
pub fn select(base: u32, adc: usize) -> u32 {
    with_adc(base & !(GRAY | LATCH), adc)
}

/// 0x1014 `word` with ADC `adc` (0 or 1) selected and every other bit kept.
pub fn with_adc(word: u32, adc: usize) -> u32 {
    (word & !SELECT_ADC) | ((adc as u32 + 1) << 12)
}

/// The ADC mode register's value `v` with the test pattern on (`test`) or the normal data.
pub fn mode(v: u16, test: bool) -> u16 {
    (v & !MODE_FIELD) | if test { MODE_TEST } else { MODE_NORMAL }
}

/// The ADC mode register's value `v` with its pattern field (bits 11:8) at `pattern`: 0x2 the normal data, 0x5 and
/// 0x9 the two test patterns; only the low four bits of `pattern` count.
pub fn mode_pattern(v: u16, pattern: u16) -> u16 {
    (v & !MODE_FIELD) | ((pattern & 0xf) << 8)
}

/// The runs of equal bits in `bits` (taps 0..TAPS) with a change on both sides: (first tap, length, bit).
fn bounded_runs(bits: &[bool; TAPS]) -> Vec<(usize, usize, bool)> {
    let mut runs = Vec::new();
    let mut start = 0;
    for t in 1..=TAPS {
        if t == TAPS || bits[t] != bits[start] {
            if start > 0 && t < TAPS {
                runs.push((start, t - start, bits[start]));
            }
            start = t;
        }
    }
    runs
}

fn line_bits(grid: &Grid, line: usize) -> [bool; TAPS] {
    std::array::from_fn(|t| grid[t] >> line & 1 != 0)
}

/// The value of the passing taps: the bit of most windows (bounded runs of at least `MIN_RUN`) over both ADCs' lines;
/// `None` without a window.
pub fn passing(grids: &[Grid]) -> Option<bool> {
    let (mut set, mut clear) = (0, 0);
    for g in grids {
        for l in 0..LINES {
            for (_, n, b) in bounded_runs(&line_bits(g, l)) {
                if n >= MIN_RUN {
                    if b {
                        set += 1
                    } else {
                        clear += 1
                    }
                }
            }
        }
    }
    match (set, clear) {
        (0, 0) => None,
        (s, c) => Some(s > c),
    }
}

/// The runs of equal bits in `bits` (taps 0..TAPS): (first tap, length, bit), the ones at the scan's ends included.
fn runs(bits: &[bool; TAPS]) -> Vec<(usize, usize, bool)> {
    let mut runs = Vec::new();
    let mut start = 0;
    for t in 1..=TAPS {
        if t == TAPS || bits[t] != bits[start] {
            runs.push((start, t - start, bits[start]));
            start = t;
        }
    }
    runs
}

fn median(mut v: Vec<usize>) -> Option<usize> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

/// One ADC's common window: the median middle and width of its lines' bounded runs of `pass` of at least `MIN_RUN`
/// taps; `None` without one.
pub fn window(grid: &Grid, pass: bool) -> Option<(usize, usize)> {
    let found: Vec<(usize, usize)> = (0..LINES)
        .flat_map(|l| bounded_runs(&line_bits(grid, l)))
        .filter(|&(_, n, b)| b == pass && n >= MIN_RUN)
        .map(|(s, n, _)| (s + n / 2, n))
        .collect();
    Some((median(found.iter().map(|f| f.0).collect())?, median(found.iter().map(|f| f.1).collect())?))
}

/// Each line's tap, all in the same window of the ADC so that every line takes the same sample: the middle of the
/// line's run of `pass` that holds the window's middle, else of its nearest such run below it, else above it. A run
/// cut off by the scan's end counts as `width` wide (its middle may lie on tap 0 or 31); a bounded run narrower than
/// `MIN_RUN` is no window. A line without a run gets the window's middle. `None` for every line without a window.
pub fn choose(grid: &Grid, pass: bool) -> [Option<u32>; LINES] {
    let Some((mid, width)) = window(grid, pass) else { return [None; LINES] };
    std::array::from_fn(|l| {
        let middle = |(s, n): (usize, usize)| -> usize {
            match (s == 0, s + n == TAPS) {
                (true, false) => (s + n).saturating_sub(width - width / 2),
                (false, true) => (s + width / 2).min(TAPS - 1),
                _ => s + n / 2,
            }
        };
        let cand: Vec<(usize, usize)> = runs(&line_bits(grid, l))
            .into_iter()
            .filter(|&(s, n, b)| b == pass && (n >= MIN_RUN || s == 0 || s + n == TAPS))
            .map(|(s, n, _)| (s, n))
            .collect();
        let holds = cand.iter().find(|&&(s, n)| (s..s + n).contains(&mid));
        let below = cand.iter().filter(|&&(s, n)| s + n <= mid).max_by_key(|&&(s, _)| s);
        let above = cand.iter().filter(|&&(s, _)| s > mid).min_by_key(|&&(s, _)| s);
        Some(holds.or(below).or(above).map_or(mid, |&r| middle(r)) as u32)
    })
}

/// The line of ADC 0 whose window all lines follow with `Rule::Reference`.
pub const REF_LINE: usize = 2;

/// How the taps are chosen: `Own` the common window of each ADC by `choose`, with the passing value of most windows;
/// `Reference` every line of both ADCs at the window of one reference line (`reference`, `follow`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    Own,
    Reference,
}

/// The reference line's window: the first run of equal check bits, either value, of at least `MIN_RUN` taps with a
/// change on both sides, counted from tap 1. `centre` is its middle (the upper of two), `value` its bit, `first` its
/// second tap, `last` its last tap, `width` its length. All zero (value clear) when the line has no such run.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RefWindow {
    pub centre: usize,
    pub value: bool,
    pub first: usize,
    pub last: usize,
    pub width: usize,
}

/// The window of `line` in `grid` as `Rule::Reference` takes it; `None` when the line has none.
pub fn reference(grid: &Grid, line: usize) -> Option<RefWindow> {
    let (start, width, value) = bounded_runs(&line_bits(grid, line)).into_iter().find(|&(_, n, _)| n >= MIN_RUN)?;
    Some(RefWindow { centre: start + width / 2, value, first: start + 1, last: start + width - 1, width })
}

/// The selected tap and the observed width of its contiguous run, including runs cut off by a scan boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub tap: u32,
    pub width: usize,
}

/// Use the first matching probe (centre, left, right) to find its actual run. Keep stock's left-only tap if it
/// belongs to that run, to avoid moving an already matching choice. Otherwise take the lower middle of the
/// observed run. In particular, stock counts right-only matches from the centre, which can select a non-match.
pub(super) fn select_window(grid: &Grid, line: usize, r: &RefWindow) -> Option<Window> {
    let at = |t: usize| (grid[t] >> line & 1 != 0) == r.value;
    let probe = [r.centre, r.first, r.last].into_iter().find(|&t| at(t))?;
    let start = (0..probe).rev().take_while(|&t| at(t)).last().unwrap_or(probe);
    let last = (probe + 1..TAPS).take_while(|&t| at(t)).last().unwrap_or(probe);
    let middle = start + (last - start) / 2;
    let left_choice = last.saturating_sub(r.width / 2);
    let tap = if probe == r.first && (start..=last).contains(&left_choice) { left_choice } else { middle };
    Some(Window { tap: tap as u32, width: last - start + 1 })
}

/// Stock's previous tap, for comparison in the start report only. Never used to apply a tap.
pub(super) fn previous_tap(grid: &Grid, line: usize, r: &RefWindow) -> Option<usize> {
    let at = |t: usize| (grid[t] >> line & 1 != 0) == r.value;
    if !at(r.centre) && at(r.first) {
        let last = (r.first..TAPS).take_while(|&t| at(t)).last()?;
        return Some(last.saturating_sub(r.width / 2));
    }
    if !at(r.centre) && !at(r.last) {
        return None;
    }
    let left = (0..=r.centre).rev().take_while(|&t| at(t)).count();
    let right = (r.centre + 1..TAPS).take_while(|&t| at(t)).count();
    Some((r.centre + right).saturating_sub((left + right) / 2))
}

/// Each group's taps at the reference window, or no taps for that group if any line misses all three probes.
pub fn follow(grid: &Grid, r: &RefWindow) -> [Option<u32>; LINES] {
    let mut out = [None; LINES];
    for (g, group) in out.as_chunks_mut::<GROUP>().0.iter_mut().enumerate() {
        for (i, t) in group.iter_mut().enumerate() {
            *t = select_window(grid, g * GROUP + i, r).map(|w| w.tap);
        }
        if group.contains(&None) {
            group.fill(None);
        }
    }
    out
}

/// For a group of 14 lines (`group` 0 or 1) that `follow` failed: each line's tap in its run of the reference's value
/// nearest to the reference's middle (the lower of two as near), the middle of what the scan shows of that run; the
/// reference's middle when the line has no such run.
pub fn nearest(grid: &Grid, r: &RefWindow, group: usize) -> [u32; GROUP] {
    std::array::from_fn(|i| {
        let near = runs(&line_bits(grid, group * GROUP + i))
            .into_iter()
            .filter(|&(_, _, b)| b == r.value)
            .min_by_key(|&(s, n, _)| (s.saturating_sub(r.centre) + r.centre.saturating_sub(s + n - 1), s));
        near.map_or(r.centre, |(s, n, _)| s + n / 2) as u32
    })
}

/// What a calibration found: each ADC's scan, the passing value, each ADC's taps, and with `Rule::Reference` the
/// reference window (`None` there when the reference line had none) and the groups `(adc, group)` that `follow`
/// failed and `nearest` chose.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub grids: [Grid; 2],
    pub pass: Option<bool>,
    pub taps: [[Option<u32>; LINES]; 2],
    pub reference: Option<Option<RefWindow>>,
    pub nearest: Vec<(usize, usize)>,
}

impl Outcome {
    /// The scan and the taps as text for the log: per ADC and line the 32 check bits (tap 0 first) and the tap loaded.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("ADC data lines: passing bit {:?}", self.pass)];
        if let Some(r) = self.reference {
            out.push(format!("ADC data lines: reference window of ADC 0 line {}: {:?}", REF_LINE, r));
            out.push(format!("ADC data lines: groups (ADC, group) at the nearest run: {:?}", self.nearest));
        }
        for (a, g) in self.grids.iter().enumerate() {
            for l in 0..LINES {
                let bits: String = line_bits(g, l).iter().map(|&b| if b { '1' } else { '.' }).collect();
                let tap = self.taps[a][l].map_or("-".into(), |t| t.to_string());
                out.push(format!("ADC {} line {:2}: {} tap {}", a, l, bits, tap));
            }
        }
        out
    }
}

/// Scans both ADCs and loads the chosen taps. `base_1014` is the recording's 0x1014, written back at the end;
/// `adc_mode` the recording's ADC mode register of each ADC (its bits 11:8 must be the normal data, else nothing is
/// done); `rule` how the taps are chosen; `sleep_us` waits. The acquisition must be stopped. With `Rule::Reference` a
/// reference line without a window gives the all-zero window, and a group of lines that fails keeps the common tap.
pub fn calibrate(
    bus: &mut dyn Bus,
    base_1014: u32,
    adc_mode: [u16; 2],
    rule: Rule,
    sleep_us: &mut dyn FnMut(u64),
) -> Result<Outcome, String> {
    if adc_mode.iter().any(|&v| v & MODE_FIELD != MODE_NORMAL) {
        return Err(format!("ADC mode register {:#x} not at normal data: {:#06x?}", ADC_MODE, adc_mode));
    }
    let mut adc = |bus: &mut dyn Bus, n: usize, v: u16| {
        for (o, w) in acq::adc_write(n as u32, ADC_MODE, v).into_iter().flatten() {
            bus.wr(o, w);
            sleep_us(acq::ADC_SPI_WAIT_US);
        }
    };
    let mut grids = [[0u32; TAPS]; 2];
    for (n, &v) in adc_mode.iter().enumerate() {
        adc(bus, n, mode(v, true));
    }
    for (n, grid) in grids.iter_mut().enumerate() {
        let sel = select(base_1014, n);
        bus.wr(SELECT, sel);
        for (t, row) in grid.iter_mut().enumerate() {
            bus.apply(&load_all(t as u32));
            bus.wr(SELECT, sel | LATCH);
            bus.wr(SELECT, sel);
            *row = (bus.rd(CHECK[0]) & 0x3fff) | (bus.rd(CHECK[1]) & 0x3fff) << GROUP;
        }
    }
    let own = passing(&grids);
    let found = reference(&grids[0], REF_LINE);
    let mut fell = Vec::new();
    let (pass, taps, reference) = match rule {
        Rule::Own => (own, [choose(&grids[0], own.unwrap_or(false)), choose(&grids[1], own.unwrap_or(false))], None),
        Rule::Reference => {
            let r = found.unwrap_or_default();
            let mut taps = [follow(&grids[0], &r), follow(&grids[1], &r)];
            for (n, lines) in taps.iter_mut().enumerate() {
                for g in 0..LINES / GROUP {
                    if lines[g * GROUP].is_none() {
                        fell.push((n, g));
                        for (i, t) in nearest(&grids[n], &r, g).into_iter().enumerate() {
                            lines[g * GROUP + i] = Some(t);
                        }
                    }
                }
            }
            (Some(r.value), taps, Some(found))
        }
    };
    for (n, lines) in taps.iter().enumerate().filter(|_| pass.is_some()) {
        bus.wr(SELECT, select(base_1014, n));
        if let Some((mid, _)) = window(&grids[n], own.unwrap_or(false)) {
            bus.apply(&load_all(mid as u32));
        }
        for (l, tap) in lines.iter().enumerate() {
            if let Some(t) = tap {
                bus.apply(&load_line(l, *t));
            }
        }
    }
    for (n, &v) in adc_mode.iter().enumerate() {
        adc(bus, n, v);
    }
    bus.wr(SELECT, base_1014);
    let taps = if pass.is_some() { taps } else { [[None; LINES]; 2] };
    Ok(Outcome { grids, pass, taps, reference, nearest: fell })
}

/// The ADC's preamble code (protocols/mho-acquisition.md, "ADC core alignment"): one code in bits 7:0, the other in
/// bits 23:16, at the step 0x1014 bits 9:8 choose.
pub const PREAMBLE: u32 = 0x1030;
const STEP: u32 = 0x3 << 8;
/// 0x1014 bits 31:24 while measuring.
pub const ALIGN_MODE: u32 = 0x1400_0000;
/// The alignment word's enable bits (4 and 12) above its two fields (3:0 and 11:8).
const ALIGN_EN: u32 = 0x1010;
const ALIGN_FIELDS: u32 = 0x0f0f;

/// The alignment words of both ADCs from their preamble codes at step 0 (`codes[adc][step]`): each field the code
/// modulo 4; when a field of 2 has the larger of the two ADCs' codes at its place (the codes in the other order), every
/// field of 2, of both ADCs, becomes 4. **Assumed**, as the stock start (its trace agrees: 0x00650065 gave 0x1111).
pub fn align_words(codes: [[u32; 4]; 2]) -> [u32; 2] {
    let ab = |n: usize| [codes[n][0] & 0xff, (codes[n][0] >> 16) & 0xff];
    let (a, b) = (ab(0), ab(1));
    let mut f = [a.map(|x| x % 4), b.map(|x| x % 4)];
    let other = (0..2).any(|i| (f[0][i] == 2 && a[i] > b[i]) || (f[1][i] == 2 && b[i] > a[i]));
    if other {
        f.iter_mut().flatten().filter(|x| **x == 2).for_each(|x| *x = 4);
    }
    f.map(|[c, d]| c | d << 8 | ALIGN_EN)
}

/// What the core alignment read and wrote: each ADC's four preamble codes and its alignment word.
#[derive(Clone, Debug, PartialEq)]
pub struct CoreAlign {
    pub codes: [[u32; 4]; 2],
    pub words: [u32; 2],
}

impl CoreAlign {
    pub fn line(&self) -> String {
        format!(
            "ADC core alignment: preamble codes {:08x?} {:08x?}, 0x1020 = {:#06x} {:#06x}",
            self.codes[0], self.codes[1], self.words[0], self.words[1]
        )
    }
}

/// Measures both ADCs' alignment words as the stock start does (cold-boot.md section 3.5 for one ADC): the words off,
/// the preamble codes read at the four steps of 0x1014 bits 9:8, the words written (fields first, then enabled).
/// `base_1014` is written back at the end. The acquisition must be stopped and the ADCs at normal data.
pub fn core_align(bus: &mut dyn Bus, base_1014: u32) -> CoreAlign {
    core_align_with(bus, AlignWords::Plan(base_1014))
}

/// Where the core alignment's words of 0x1014 and 0x1020 come from and what it leaves there.
pub enum AlignWords<'a> {
    /// The plan's 0x1014 (oos-ui's replay, `core_align`): every 0x1014 word is made from it, with bits 31:24 at
    /// `ALIGN_MODE`, the gray coding and the latch off, its step but while the codes are read; each ADC's 0x1020 from 0;
    /// the plan's word written back at the end.
    Plan(u32),
    /// The words as the stock start keeps them (the bring-up's start, `adc_start`): 0x1014 as last written (bits 31:24
    /// already `ALIGN_MODE`) and one 0x1020 word for both ADCs, each carrying every bit from one write to the next, so
    /// the step stays where the codes left it and ADC 1's fields go out with the enables ADC 0's set; each ADC selected
    /// again before its codes are read; 0x1014 left as the alignment leaves it. Both words are updated.
    Kept { select: &'a mut u32, align: &'a mut u32 },
}

/// The core alignment of `core_align` with the words of `words`: per ADC 0x1020's enables cleared, per ADC the preamble
/// codes at the four steps, per ADC the fields of `align_words` written, then the enables. `CoreAlign::words` holds the
/// last word written to each ADC.
pub fn core_align_with(bus: &mut dyn Bus, words: AlignWords) -> CoreAlign {
    let (plan, mut sel, mut align) = match &words {
        AlignWords::Plan(base) => (Some(*base), ((base & 0x00ff_ffff) | ALIGN_MODE) & !(GRAY | LATCH), [0; 2]),
        AlignWords::Kept { select, align } => (None, **select, [**align; 2]),
    };
    // one 0x1020 word for both ADCs when kept, one each from the plan
    let slot = |n: usize| if plan.is_some() { n } else { 0 };
    let put = |bus: &mut dyn Bus, v: u32| {
        bus.wr(SELECT, v);
        v
    };
    for n in 0..2 {
        sel = put(bus, with_adc(sel, n));
        align[slot(n)] &= !ALIGN_EN;
        bus.wr(super::settings::ALIGN, align[slot(n)]);
    }
    let mut codes = [[0u32; 4]; 2];
    for (n, c) in codes.iter_mut().enumerate() {
        if plan.is_none() {
            sel = put(bus, with_adc(sel, n));
        }
        for (k, code) in c.iter_mut().enumerate() {
            sel = put(bus, (with_adc(sel, n) & !STEP) | (k as u32) << 8);
            *code = bus.rd(PREAMBLE);
        }
    }
    if let Some(base) = plan {
        sel = (sel & !STEP) | (base & STEP);
    }
    let fields = align_words(codes).map(|w| w & ALIGN_FIELDS);
    let mut last = [0u32; 2];
    for n in 0..2 {
        sel = put(bus, with_adc(sel, n));
        let w = &mut align[slot(n)];
        *w = (*w & !ALIGN_FIELDS) | fields[n];
        bus.wr(super::settings::ALIGN, *w);
        *w |= ALIGN_EN;
        bus.wr(super::settings::ALIGN, *w);
        last[n] = *w;
    }
    match words {
        AlignWords::Plan(base) => bus.wr(SELECT, base),
        AlignWords::Kept { select, align: a } => {
            *select = sel;
            *a = align[0];
        }
    }
    CoreAlign { codes, words: last }
}

/// The ADCs, 0 and 1.
pub const ADCS: usize = 2;

/// The line check repeated over a time (`adc_start::run_with`, OOS's addition, after the check's first reads and
/// before data mode 4): per ADC the judgements made (one calibration pulse and the two reads of `CHECK` each), per
/// line the judgements in which its bit of the low halfwords did not hold the reference's level (failed), and those
/// in which its bit of the high halfwords was set (no meaning known; 0 at every tap inside the stock training's
/// windows seen).
/// Each judgement is of the test pattern (data mode 2), not of samples; what one judgement covers (how many bits, over
/// how long) is not known, so this counts failed judgements of the training pattern; it is not a bit-error rate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineCheckCount {
    pub us: u64,
    pub judgements: [usize; ADCS],
    pub failed: [[usize; LINES]; ADCS],
    pub high: [[usize; LINES]; ADCS],
}

impl LineCheckCount {
    /// The bit of line `line` in the low (`high` false) or high halfword of the check words `r` of its group.
    pub fn bit(r: (u32, u32), line: usize, high: bool) -> bool {
        let word = if line < GROUP { r.0 } else { r.1 };
        word >> (line % GROUP + if high { 16 } else { 0 }) & 1 != 0
    }

    /// Counts one judgement of unit `unit` (its reads `r`) against the reference's level `polarity`.
    pub fn add(&mut self, unit: usize, r: (u32, u32), polarity: bool) {
        self.judgements[unit] += 1;
        for l in 0..LINES {
            self.failed[unit][l] += (Self::bit(r, l, false) != polarity) as usize;
            self.high[unit][l] += Self::bit(r, l, true) as usize;
        }
    }
}

/// The longest the line check may be repeated (`adc_start::run_with`), µs.
pub const LINE_CHECK_LIMIT_US: u64 = 600_000_000;

/// The repeated line check for the log, per ADC: the judgements, the failed ones over all lines and their rate (failed
/// over lines times judgements), the lines with a failure (index and count), and the same for the high halfwords' bits.
pub fn line_check_count_lines(c: &LineCheckCount) -> Vec<String> {
    let lines = |v: &[usize; LINES]| {
        let w: Vec<String> = (0..LINES).filter(|&l| v[l] > 0).map(|l| format!("{} ({})", l, v[l])).collect();
        if w.is_empty() {
            "none".to_string()
        } else {
            w.join(", ")
        }
    };
    (0..ADCS)
        .map(|u| {
            let n = c.judgements[u];
            let f: usize = c.failed[u].iter().sum();
            let h: usize = c.high[u].iter().sum();
            let rate = if n == 0 { 0.0 } else { f as f64 / (n * LINES) as f64 };
            format!(
                "line check over {} s (judgements of the training pattern, each line at its tap): ADC {} {} judgements \
                 of {} lines, {} failed (rate {:.3e} per line and judgement), lines with a failure: {}; high-halfword \
                 bits set {} (lines: {})",
                c.us / 1_000_000,
                u,
                n,
                LINES,
                f,
                rate,
                lines(&c.failed[u]),
                h,
                lines(&c.high[u])
            )
        })
        .collect()
}

/// The ADC register whose bits 10:8 hold the ADC's sync delay (0 to 7), and the one whose bit 1 tells after a sync
/// whether the ADC met it (protocols/mho-acquisition.md, "ADC sync delay"). Neither has a write mask.
pub const SYNC_DELAY: u32 = 0x06;
const SYNC_FIELD: u16 = 0x7 << 8;
pub const SYNC_STATUS: u32 = 0x07;
const SYNC_MET: u16 = 1 << 1;
/// The wait after each new delay, in microseconds, and between the sync pulse's writes.
const SYNC_SETTLE_US: u64 = 20_000;
const SYNC_PULSE_US: u64 = 200;
/// 0x1000 bit 1: the ADCs' sync, pulsed 0, 1, 0.
const SYNC_BIT: u32 = 1 << 1;

/// What the sync-delay search read and chose: per ADC the status bit after each delay 0..7, the delay taken (None
/// when no step from 1 to 0 was found) and the register value written.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncDelay {
    pub met: [[bool; 8]; 2],
    pub chosen: [Option<u16>; 2],
    pub words: [u16; 2],
}

impl SyncDelay {
    pub fn line(&self) -> String {
        let bits = |m: &[bool; 8]| m.iter().map(|&b| if b { '1' } else { '0' }).collect::<String>();
        format!(
            "ADC sync delay: ADC 0 met {} -> {:?}, ADC 1 met {} -> {:?}; register {:#04x} = {:#06x} {:#06x}",
            bits(&self.met[0]),
            self.chosen[0],
            bits(&self.met[1]),
            self.chosen[1],
            SYNC_DELAY,
            self.words[0],
            self.words[1]
        )
    }
}

/// The delay taken from the status bits: the last delay before the bit goes from 1 to 0, searched from `from`.
pub fn sync_choice(met: &[bool; 8], from: usize) -> Option<u16> {
    (from.max(1)..8).find(|&d| met[d - 1] && !met[d]).map(|d| d as u16 - 1)
}

/// Searches each ADC's sync delay as the stock start is assumed to (protocols/mho-acquisition.md, "ADC sync delay"):
/// for each delay 0..7 the delay written into `SYNC_DELAY` bits 10:8 of `reg06` (the recording's), a wait, a sync pulse
/// on 0x1000 bit 1 (`s1000` the shadow without it), and `SYNC_STATUS` bit 1 read. ADC 0 takes the last delay before the
/// bit goes from 1 to 0, ADC 1 the same searched above ADC 0's; an ADC without such a step keeps the recording's value.
/// A last sync pulse follows. The acquisition must be stopped.
pub fn sync_delay(bus: &mut dyn Bus, reg06: [u16; 2], s1000: u32, sleep_us: &mut dyn FnMut(u64)) -> SyncDelay {
    let spi = |bus: &mut dyn Bus, words: Option<[(u32, u32); 2]>, sleep_us: &mut dyn FnMut(u64)| {
        for (o, w) in words.into_iter().flatten() {
            bus.wr(o, w);
            sleep_us(acq::ADC_SPI_WAIT_US);
        }
    };
    let pulse = |bus: &mut dyn Bus, sleep_us: &mut dyn FnMut(u64)| {
        for v in [s1000 & !SYNC_BIT, s1000 | SYNC_BIT, s1000 & !SYNC_BIT] {
            bus.wr(0x1000, v);
            sleep_us(SYNC_PULSE_US);
        }
    };
    let with = |n: usize, d: u16| (reg06[n] & !SYNC_FIELD) | (d & 7) << 8;
    let mut met = [[false; 8]; 2];
    for (n, m) in met.iter_mut().enumerate() {
        for (d, bit) in m.iter_mut().enumerate() {
            spi(bus, acq::adc_write(n as u32, SYNC_DELAY, with(n, d as u16)), sleep_us);
            sleep_us(SYNC_SETTLE_US);
            pulse(bus, sleep_us);
            spi(bus, acq::adc_read(n as u32, SYNC_STATUS), sleep_us);
            let x = bus.rd(acq::ADC_SPI_READ);
            *bit = x & acq::ADC_SPI_VALID != 0 && x as u16 & SYNC_MET != 0;
        }
    }
    let first = sync_choice(&met[0], 1);
    let chosen = [first, first.and_then(|d| sync_choice(&met[1], d as usize + 1))];
    let words = [0, 1].map(|n| chosen[n].map_or(reg06[n], |d| with(n, d)));
    for (n, &w) in words.iter().enumerate() {
        spi(bus, acq::adc_write(n as u32, SYNC_DELAY, w), sleep_us);
    }
    pulse(bus, sleep_us);
    SyncDelay { met, chosen, words }
}

/// 0x1014 bit 1 arms a capture of the selected ADC's parallel samples, bits 7:4 pick a pair of them, which `CAPTURE`
/// returns: the earlier sample in bits 31:16, the later in bits 15:0 (protocols/mho-acquisition.md, "ADC sample
/// capture"; **assumed**, not yet verified on hardware).
const CAPTURE_ARM: u32 = 1 << 1;
const CAPTURE_PICK: u32 = 0xf << 4;
pub const CAPTURE: u32 = 0x102c;
/// The ADC mode register's bits 11:8 for the ADCs' second test pattern (the first: `MODE_TEST`).
const MODE_TEST_2: u16 = 0x9 << 8;
/// Samples per ADC in one capture: 16 pairs.
pub const CAPTURED: usize = 32;

/// One capture: its name (the ADC data it was taken with) and the 32 samples of each ADC.
pub type Capture = (&'static str, [[u16; CAPTURED]; 2]);

/// Reads the capture of both ADCs' parallel samples with the normal data and with the two test patterns, for the log:
/// for each ADC the capture armed (0x1014 bit 1 cleared, then set) and the 16 pairs read. `adc_mode` the recording's
/// ADC mode register of each ADC (bits 11:8 at the normal data, else nothing is done); it and 0x1014 (`base_1014`) are
/// written back at the end. The acquisition must be stopped.
pub fn capture(
    bus: &mut dyn Bus,
    base_1014: u32,
    adc_mode: [u16; 2],
    sleep_us: &mut dyn FnMut(u64),
) -> Result<Vec<Capture>, String> {
    if adc_mode.iter().any(|&v| v & MODE_FIELD != MODE_NORMAL) {
        return Err(format!("ADC mode register {:#x} not at normal data: {:#06x?}", ADC_MODE, adc_mode));
    }
    let set_mode = |bus: &mut dyn Bus, field: u16, sleep_us: &mut dyn FnMut(u64)| {
        for (n, &v) in adc_mode.iter().enumerate() {
            for (o, w) in acq::adc_write(n as u32, ADC_MODE, (v & !MODE_FIELD) | field).into_iter().flatten() {
                bus.wr(o, w);
                sleep_us(acq::ADC_SPI_WAIT_US);
            }
        }
        sleep_us(1000);
    };
    let mut out = Vec::new();
    for (name, field) in [("data", MODE_NORMAL), ("test 0x5", MODE_TEST), ("test 0x9", MODE_TEST_2)] {
        set_mode(bus, field, sleep_us);
        let mut got = [[0u16; CAPTURED]; 2];
        for (n, g) in got.iter_mut().enumerate() {
            let sel = select(base_1014, n) & !(CAPTURE_ARM | CAPTURE_PICK);
            bus.wr(SELECT, sel);
            bus.wr(SELECT, sel | CAPTURE_ARM);
            sleep_us(100);
            for p in 0..CAPTURED / 2 {
                bus.wr(SELECT, sel | CAPTURE_ARM | (p as u32) << 4);
                let r = bus.rd(CAPTURE);
                g[2 * p] = (r >> 16) as u16;
                g[2 * p + 1] = r as u16;
            }
        }
        out.push((name, got));
    }
    set_mode(bus, MODE_NORMAL, sleep_us);
    bus.wr(SELECT, base_1014);
    Ok(out)
}

/// A capture as log lines, one per ADC.
pub fn capture_lines(c: &Capture) -> [String; 2] {
    [0, 1].map(|n| {
        let s: Vec<String> = c.1[n].iter().map(|v| format!("{:04x}", v)).collect();
        format!("ADC capture {}, ADC {}: {}", c.0, n, s.join(" "))
    })
}

/// Each ADC's eight cores have a bank of eight registers from 0x10 (core k at 0x10 + 8k): bit 14 of the bank's fourth
/// register starts the core's own calibration, bit 6 of its seventh tells it is done (protocols/mho-acquisition.md,
/// "ADC core calibration"; **assumed**, not yet verified on hardware). Neither bit is under a write mask.
const CORES: usize = 8;
const CORE_START: u32 = 0x13;
const CORE_DONE: u32 = 0x16;
const CORE_START_BIT: u16 = 1 << 14;
const CORE_DONE_BIT: u16 = 1 << 6;
/// How long a core may take, in polls of 1 ms.
const CORE_POLLS: u32 = 2000;

/// What the core calibration saw: per ADC and core the polls until done, None when it did not finish in time.
#[derive(Clone, Debug, PartialEq)]
pub struct CoreCal {
    pub polls: [[Option<u32>; CORES]; 2],
}

impl CoreCal {
    pub fn line(&self) -> String {
        let f = |p: &Option<u32>| p.map_or("-".to_string(), |n| n.to_string());
        format!(
            "ADC core calibration: polls until done, ADC 0: {}; ADC 1: {}",
            self.polls[0].iter().map(f).collect::<Vec<_>>().join(" "),
            self.polls[1].iter().map(f).collect::<Vec<_>>().join(" ")
        )
    }
}

/// Runs each ADC core's own calibration: bit 14 set in every core's start register (`start`, the recording's values of
/// 0x13, 0x1b, ... 0x4b of each ADC), then for each core in turn its done bit polled every millisecond for up to two
/// seconds and its start bit cleared again once done. A core that does not finish keeps its bit set; the ones after it
/// are not waited for. The acquisition must be stopped.
pub fn core_cal(bus: &mut dyn Bus, start: [[u16; CORES]; 2], sleep_us: &mut dyn FnMut(u64)) -> CoreCal {
    let spi = |bus: &mut dyn Bus, words: Option<[(u32, u32); 2]>, sleep_us: &mut dyn FnMut(u64)| {
        for (o, w) in words.into_iter().flatten() {
            bus.wr(o, w);
            sleep_us(acq::ADC_SPI_WAIT_US);
        }
    };
    let reg = |base: u32, k: usize| base + 8 * k as u32;
    for (n, regs) in start.iter().enumerate() {
        for (k, &v) in regs.iter().enumerate() {
            spi(bus, acq::adc_write(n as u32, reg(CORE_START, k), v | CORE_START_BIT), sleep_us);
        }
    }
    let mut polls = [[None; CORES]; 2];
    'all: for (n, regs) in start.iter().enumerate() {
        for (k, &v) in regs.iter().enumerate() {
            let mut done = None;
            for p in 0..CORE_POLLS {
                spi(bus, acq::adc_read(n as u32, reg(CORE_DONE, k)), sleep_us);
                let x = bus.rd(acq::ADC_SPI_READ);
                if x & acq::ADC_SPI_VALID != 0 && x as u16 & CORE_DONE_BIT != 0 {
                    done = Some(p);
                    break;
                }
                sleep_us(1000);
            }
            polls[n][k] = done;
            if done.is_none() {
                break 'all;
            }
            spi(bus, acq::adc_write(n as u32, reg(CORE_START, k), v & !CORE_START_BIT), sleep_us);
        }
    }
    CoreCal { polls }
}

/// The sample phases at 4 GSa/s (two ADCs of eight cores) and the period of the ADCs' test pattern 9 in samples at
/// 4 GSa/s (eight of each phase's own: four high, four low).
pub const PHASES: usize = 16;
/// The ADC mode register's pattern field for test pattern 9 (`mode_pattern`).
pub const PATTERN9: u16 = 0x9;
const PATTERN9_PERIOD: u32 = 8 * PHASES as u32;
/// Test pattern 9's rising edges per phase, in samples at 4 GSa/s from phase 0's (modulo the pattern's period), with
/// alignment words that put a square's step into one clean edge: the same after a full start, an oos-ui restart and a
/// start without the bring-up (protocols/mho-acquisition.md, "Alignment words from test pattern 9").
pub const PATTERN9_LANES: [u32; PHASES] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 26, 27, 28, 29, 126, 127];

/// Each phase's first rising edge of test pattern 9 in the record `codes` (one sample per entry at 4 GSa/s), as the
/// sample's index modulo the pattern's period; None when a phase holds no rising edge. High is above `centre`, the
/// read-out code of the screen's centre, where the records of `tools/mho-test.py` (bytes) split it too: the pattern
/// has more than two codes, so the middle of its smallest and largest one puts the edges elsewhere (an MHO934,
/// mho-dev-88, issue #248).
pub fn pattern9_times(codes: &[u16], centre: u16) -> Option<[u32; PHASES]> {
    let mut out = [0; PHASES];
    for (p, t) in out.iter_mut().enumerate() {
        let high: Vec<bool> = codes.iter().skip(p).step_by(PHASES).map(|&c| c > centre).collect();
        let i = (1..high.len()).find(|&i| !high[i - 1] && high[i])?;
        *t = (PHASES * i + p) as u32 % PATTERN9_PERIOD;
    }
    Some(out)
}

/// How many phases of `times` (`pattern9_times`) lie as in `PATTERN9_LANES`, whatever phase the record starts on.
pub fn lanes_match(times: &[u32; PHASES]) -> usize {
    (0..PATTERN9_PERIOD)
        .map(|d| {
            (0..PHASES)
                .filter(|&p| (times[p] + d) % PATTERN9_PERIOD == PATTERN9_LANES[(p + d as usize) % PHASES])
                .count()
        })
        .max()
        .unwrap_or(0)
}

/// The fields of the alignment word 0x1020 (per ADC, the lowest bit of each), each of which moves one class of the
/// phases modulo 4, and the values tried for each (5 to 7 act as 4).
const FIELDS: [(usize, u32); 4] = [(0, 0), (0, 8), (1, 0), (1, 8)];
const VALUES: u32 = 5;

/// The search for both ADCs' alignment words from test pattern 9: from the measured words, each field set to each
/// value in turn, the value whose record matches `PATTERN9_LANES` best kept for the next field; it ends when all
/// phases match or every field was tried.
#[derive(Clone, Debug, PartialEq)]
pub struct AlignSearch {
    /// The words found so far, and how many phases they match.
    pub words: [u32; 2],
    pub best: usize,
    field: usize,
    value: u32,
    trying: Option<[u32; 2]>,
    started: bool,
}

impl AlignSearch {
    pub fn new(words: [u32; 2]) -> AlignSearch {
        AlignSearch { words, best: 0, field: 0, value: 0, trying: None, started: false }
    }

    /// The words to write and try next, given how many phases the last words tried matched (None when they gave no
    /// pattern); the first call tries the measured words. None when the search is over: `words` holds the result.
    pub fn next(&mut self, hit: Option<usize>) -> Option<[u32; 2]> {
        if let Some(t) = self.trying.take() {
            let h = hit.unwrap_or(0);
            if h > self.best {
                (self.best, self.words) = (h, t);
            }
        } else if !self.started {
            self.started = true;
            self.trying = Some(self.words);
            return self.trying;
        }
        while self.best < PHASES && self.field < FIELDS.len() {
            let (n, bit) = FIELDS[self.field];
            let v = self.value;
            (self.field, self.value) = if v + 1 == VALUES { (self.field + 1, 0) } else { (self.field, v + 1) };
            let mut t = self.words;
            t[n] = (t[n] & !(0xf << bit)) | v << bit | ALIGN_EN;
            if t != self.words {
                self.trying = Some(t);
                return self.trying;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two ADCs whose cores report done after `after` reads of their done register once their start bit is set.
    struct Cores {
        start: [[u16; CORES]; 2],
        reads: [[u32; CORES]; 2],
        after: u32,
        answer: u32,
    }

    impl Bus for Cores {
        fn wr(&mut self, off: u32, v: u32) {
            if off != acq::ADC_SPI || v & (1 << 26) != 0 {
                return;
            }
            let n = if v & (1 << 25) != 0 { 1 } else { 0 };
            let reg = ((v >> 16) & 0x7f) as usize;
            if !(0x10..0x50).contains(&reg) {
                return;
            }
            let (k, r) = ((reg - 0x10) / 8, (reg - 0x10) % 8);
            if v & (1 << 23) == 0 && r == 3 {
                self.start[n][k] = v as u16;
            } else if v & (1 << 23) != 0 && r == 6 {
                let started = self.start[n][k] & CORE_START_BIT != 0;
                if started {
                    self.reads[n][k] += 1;
                }
                let done = started && self.reads[n][k] > self.after;
                self.answer = acq::ADC_SPI_VALID | if done { 0x40 } else { 0 };
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            if off == acq::ADC_SPI_READ {
                self.answer
            } else {
                0
            }
        }
    }

    // Break it catches: the start bit not set in every core first, the done bit read from another register or bit, the
    // start bit not cleared after done, a core that never finishes waited for without end.
    #[test]
    fn each_core_is_started_and_its_start_bit_cleared_when_done() {
        let rec = [[0x1b9bu16; CORES], [0x0b9b; CORES]];
        let mut b = Cores { start: [[0; CORES]; 2], reads: [[0; CORES]; 2], after: 2, answer: 0 };
        let c = core_cal(&mut b, rec, &mut |_| {});
        assert_eq!(c.polls, [[Some(2); CORES]; 2]);
        assert_eq!(b.start, rec);
        assert!(c.line().starts_with("ADC core calibration: polls until done, ADC 0: 2 2 2"));
        let mut b = Cores { start: [[0; CORES]; 2], reads: [[0; CORES]; 2], after: u32::MAX, answer: 0 };
        let c = core_cal(&mut b, rec, &mut |_| {});
        assert_eq!(c.polls[0][0], None);
        assert_eq!(b.start[1][7], 0x0b9b | CORE_START_BIT);
    }

    /// A capture that returns the pick and the ADC in each pair, and records the writes.
    struct Captured {
        sel: u32,
        writes: Vec<(u32, u32)>,
    }

    impl Bus for Captured {
        fn wr(&mut self, off: u32, v: u32) {
            self.writes.push((off, v));
            if off == SELECT {
                self.sel = v;
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            let (adc, p) = ((self.sel >> 12) & 0xff, (self.sel >> 4) & 0xf);
            if off == CAPTURE {
                ((adc << 8) | (p * 2)) << 16 | (adc << 8) | (p * 2 + 1)
            } else {
                0
            }
        }
    }

    // Break it catches: the capture not armed before the picks, a pair split the wrong way round or put at the wrong
    // place, the ADC select wrong, the ADC mode or 0x1014 not written back.
    #[test]
    fn the_capture_reads_sixteen_pairs_of_each_adc_and_sets_everything_back() {
        let mut b = Captured { sel: 0, writes: Vec::new() };
        let c = capture(&mut b, 0x0400_0001, [0x0200, 0x0200], &mut |_| {}).unwrap();
        assert_eq!(c.iter().map(|c| c.0).collect::<Vec<_>>(), ["data", "test 0x5", "test 0x9"]);
        let want = |adc: u16| -> [u16; CAPTURED] { std::array::from_fn(|i| (adc + 1) << 8 | i as u16) };
        assert_eq!(c[1].1, [want(0), want(1)]);
        assert!(capture_lines(&c[0])[1].starts_with("ADC capture data, ADC 1: 0200 0201 "));
        let sel: Vec<u32> = b.writes.iter().filter(|w| w.0 == SELECT).map(|w| w.1).collect();
        assert_eq!(&sel[..3], [0x0400_1001, 0x0400_1003, 0x0400_1003]);
        assert_eq!(sel.last(), Some(&0x0400_0001));
        let modes: Vec<u32> =
            b.writes.iter().filter(|w| w.0 == acq::ADC_SPI && w.1 & (1 << 26) == 0).map(|w| w.1 & 0xffff).collect();
        assert_eq!(modes, [0x0200, 0x0200, 0x0500, 0x0500, 0x0900, 0x0900, 0x0200, 0x0200]);
        assert!(capture(&mut b, 0, [0x0500, 0x0200], &mut |_| {}).is_err());
    }

    // Break it catches: the delay taken on the wrong side of the step from 1 to 0, ADC 1 searched from 0 instead of
    // above ADC 0's delay, an ADC without a step given a delay.
    #[test]
    fn the_sync_delay_is_the_last_before_the_status_bit_drops() {
        let m = |s: &str| -> [bool; 8] { std::array::from_fn(|i| s.as_bytes()[i] == b'1') };
        assert_eq!(sync_choice(&m("11100000"), 1), Some(2));
        assert_eq!(sync_choice(&m("00111000"), 1), Some(4));
        assert_eq!(sync_choice(&m("11111111"), 1), None);
        assert_eq!(sync_choice(&m("00000000"), 1), None);
        // ADC 1 searched above ADC 0's delay 2: its step at 1 is not taken, the one at 6 is
        assert_eq!(sync_choice(&m("10000011"), 3), None);
        assert_eq!(sync_choice(&m("11001110"), 3), Some(6));
    }

    /// Two ADCs behind the SPI bridge whose sync status bit is 1 for the delays in `met[adc]`.
    struct Adcs {
        met: [[bool; 8]; 2],
        reg06: [u16; 2],
        answer: u32,
        writes: Vec<(u32, u32)>,
    }

    impl Bus for Adcs {
        fn wr(&mut self, off: u32, v: u32) {
            self.writes.push((off, v));
            if off == acq::ADC_SPI && v & (1 << 26) == 0 {
                let n = if v & (1 << 25) != 0 { 1 } else { 0 };
                let reg = (v >> 16) & 0x7f;
                if v & (1 << 23) != 0 && reg == SYNC_STATUS {
                    let d = ((self.reg06[n] >> 8) & 7) as usize;
                    self.answer = acq::ADC_SPI_VALID | if self.met[n][d] { 2 } else { 0 };
                } else if v & (1 << 23) == 0 && reg == SYNC_DELAY {
                    self.reg06[n] = v as u16;
                }
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            if off == acq::ADC_SPI_READ {
                self.answer
            } else {
                0
            }
        }
    }

    // Break it catches: a delay written into other bits than 10:8 or the rest of the register lost, the status read
    // before the sync pulse, the chosen delays not written back, no last sync pulse.
    #[test]
    fn the_sync_delay_search_writes_each_delay_and_keeps_the_chosen_one() {
        let m = |s: &str| -> [bool; 8] { std::array::from_fn(|i| s.as_bytes()[i] == b'1') };
        let mut b = Adcs { met: [m("11100000"), m("00011110")], reg06: [0, 0], answer: 0, writes: Vec::new() };
        let r = sync_delay(&mut b, [0x1234, 0x0034], 0x80, &mut |_| {});
        assert_eq!(r.chosen, [Some(2), Some(6)]);
        assert_eq!(r.words, [0x1234 & !0x700 | 0x200, 0x0634]);
        assert_eq!(b.reg06, r.words);
        let pulses: Vec<u32> = b.writes.iter().filter(|w| w.0 == 0x1000).map(|w| w.1).collect();
        assert_eq!(pulses.len(), 3 * 17);
        assert_eq!(&pulses[pulses.len() - 3..], [0x80, 0x82, 0x80]);
        // ADC 0 without a step: both keep the recording's value
        let mut b = Adcs { met: [m("11111111"), m("11100000")], reg06: [0, 0], answer: 0, writes: Vec::new() };
        let r = sync_delay(&mut b, [0x0300, 0x0500], 0, &mut |_| {});
        assert_eq!((r.chosen, r.words), ([None, None], [0x0300, 0x0500]));
    }

    // Break it catches: a field taken from another bit than the code's low two, the enable bits missing, the rule for
    // a field of 2 left out, applied to that field alone or in the wrong order.
    #[test]
    fn the_alignment_word_is_each_preamble_code_modulo_4() {
        let at = |a: u32, b: u32| [a | b << 16, 0, 0, 0];
        // the stock trace: 0x00650065 on both ADCs gave 0x1111
        assert_eq!(align_words([at(0x65, 0x65); 2]), [0x1111, 0x1111]);
        assert_eq!(align_words([at(0x64, 0x67), at(0x68, 0x6b)]), [0x1310, 0x1310]);
        // a field of 2 on the ADC whose code is the larger: every 2 becomes 4
        assert_eq!(align_words([at(0x66, 0x65), at(0x64, 0x65)]), [0x1114, 0x1110]);
        assert_eq!(align_words([at(0x62, 0x65), at(0x66, 0x65)]), [0x1114, 0x1114]);
        // the 2 in bits 11:8 has equal codes on both ADCs, and becomes 4 because the 2 in bits 3:0 of ADC 0 has the
        // larger code: the rule is for every field, not the one that has the larger code
        assert_eq!(align_words([at(0x66, 0x62), at(0x62, 0x62)]), [0x1414, 0x1414]);
        assert_eq!(align_words([at(0x66, 0x65); 2]), [0x1112, 0x1112], "equal codes: 2 stays");
    }

    /// A bus whose ADC n answers `codes[n]` in both bytes at step 0, one more per step.
    struct Codes {
        sel: u32,
        writes: Vec<(u32, u32)>,
        codes: [u32; 2],
    }

    impl Bus for Codes {
        fn wr(&mut self, off: u32, v: u32) {
            self.writes.push((off, v));
            if off == SELECT {
                self.sel = v;
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            assert_eq!(off, PREAMBLE, "the codes are read from 0x1030 only");
            let c = self.codes[((self.sel >> 12) & 0xff) as usize - 1] + ((self.sel >> 8) & 3);
            c | c << 16
        }
    }

    impl Codes {
        /// The last alignment word written while ADC `n` was selected.
        fn last_word(&self, n: usize) -> Option<u32> {
            let mut sel = 0;
            let mut last = None;
            for &(o, v) in &self.writes {
                match o {
                    SELECT => sel = v,
                    super::super::settings::ALIGN if (sel >> 12) & 0xff == n as u32 + 1 => last = Some(v),
                    _ => {}
                }
            }
            last
        }
    }

    // Break it catches: the codes read at another step or from the wrong ADC, a word written to the wrong ADC or
    // enabled before its fields, 0x1014 not set back.
    #[test]
    fn the_core_alignment_reads_each_adc_and_writes_its_word() {
        let mut u = Codes { sel: 0, writes: vec![], codes: [0x65, 0x67] };
        let c = core_align(&mut u, 0x0400_2301);
        assert_eq!(c.codes[0], [0x0065_0065, 0x0066_0066, 0x0067_0067, 0x0068_0068]);
        assert_eq!(c.words, [0x1111, 0x1313]);
        let ends: Vec<(u32, u32)> = u.writes[u.writes.len() - 7..].to_vec();
        assert_eq!(
            ends,
            [
                (0x1014, 0x1400_1301),
                (0x1020, 0x0101),
                (0x1020, 0x1111),
                (0x1014, 0x1400_2301),
                (0x1020, 0x0303),
                (0x1020, 0x1313),
                (0x1014, 0x0400_2301)
            ]
        );
        assert_eq!(&u.writes[..2], [(0x1014, 0x1400_1301), (0x1020, 0)]);
        assert!(c.line().contains("0x1313"));
    }

    // Break it catches: the plan's gray coding or latch left on while measuring, its step not restored for the words,
    // its bits 31:24 kept while measuring, the plan's word not written back whole.
    #[test]
    fn the_plans_word_comes_back_with_its_step() {
        let mut u = Codes { sel: 0, writes: vec![], codes: [0x65, 0x67] };
        let c = core_align(&mut u, 0x2b00_210d);
        assert_eq!(c.words, [0x1111, 0x1313]);
        let s = |v: u32| (SELECT, v);
        let a = |v: u32| (0x1020, v);
        assert_eq!(
            u.writes,
            [
                s(0x1400_1101),
                a(0),
                s(0x1400_2101),
                a(0),
                s(0x1400_1001),
                s(0x1400_1101),
                s(0x1400_1201),
                s(0x1400_1301),
                s(0x1400_2001),
                s(0x1400_2101),
                s(0x1400_2201),
                s(0x1400_2301),
                s(0x1400_1101),
                a(0x0101),
                a(0x1111),
                s(0x1400_2101),
                a(0x0303),
                a(0x1313),
                s(0x2b00_210d)
            ]
        );
    }

    // Break it catches: the stock start's kept words choosing other alignment words than the replay's for the same
    // codes, a word that does not reach its ADC, the kept 0x1020 made per ADC (ADC 1's fields without the enables ADC
    // 0's set), the step set back or 0x1014 written back when kept, ADC 1 not selected again before its codes.
    #[test]
    fn the_kept_words_align_as_the_replay_does() {
        for codes in [[0x65, 0x65], [0x66, 0x62], [0x62, 0x66], [0x64, 0x6b], [0x66, 0x66]] {
            let mut p = Codes { sel: 0, writes: vec![], codes };
            let plan = core_align(&mut p, 0x0400_2301);
            let (mut sel, mut align) = (0x14f0_0001, 0x0303);
            let mut k = Codes { sel: 0, writes: vec![], codes };
            let kept = core_align_with(&mut k, AlignWords::Kept { select: &mut sel, align: &mut align });
            assert_eq!((kept.codes, kept.words), (plan.codes, plan.words), "{:x?}", codes);
            for n in 0..2 {
                assert_eq!(p.last_word(n), Some(plan.words[n]));
                assert_eq!(k.last_word(n), Some(plan.words[n]));
            }
            assert_eq!((sel, align), (0x14f0_2301, plan.words[1]));
            assert_eq!(k.writes.len(), 20);
            assert_eq!(
                &k.writes[..4],
                [(SELECT, 0x14f0_1001), (0x1020, 0x0303), (SELECT, 0x14f0_2001), (0x1020, 0x0303)]
            );
            assert_eq!(&k.writes[4..6], [(SELECT, 0x14f0_1001), (SELECT, 0x14f0_1001)]);
            assert_eq!(
                &k.writes[8..10],
                [(SELECT, 0x14f0_1301), (SELECT, 0x14f0_2301)],
                "ADC 0 left at step 3, then ADC 1"
            );
            let f = plan.words.map(|w| w & ALIGN_FIELDS);
            assert_eq!(
                &k.writes[14..],
                [
                    (SELECT, 0x14f0_1301),
                    (0x1020, f[0]),
                    (0x1020, f[0] | ALIGN_EN),
                    (SELECT, 0x14f0_2301),
                    (0x1020, f[1] | ALIGN_EN),
                    (0x1020, f[1] | ALIGN_EN)
                ]
            );
        }
    }

    // Break it catches: a line's tap off its window's middle, a run cut off by the scan's end centred as it is, a narrow
    // run taken, a line without a run left alone, the passing value taken from the wrong side.
    #[test]
    fn each_line_takes_the_middle_of_its_window() {
        // line 0: clear (passing) from tap 6 to 21 (16 taps), line 1: from 10 to 18 (9), line 2: from 0 to 20 (touches
        // the start: no window), line 3: a run of 5 only; every other line like line 0
        let mut g: Grid = [0; TAPS];
        for (t, row) in g.iter_mut().enumerate() {
            let mut w = (1u32 << LINES) - 1;
            for l in [0usize].into_iter().chain(4..LINES) {
                if (6..22).contains(&t) {
                    w &= !(1 << l);
                }
            }
            if (10..19).contains(&t) {
                w &= !(1 << 1);
            }
            if t < 21 {
                w &= !(1 << 2);
            }
            if (12..17).contains(&t) {
                w &= !(1 << 3);
            }
            *row = w;
        }
        assert_eq!(passing(&[g, g]), Some(false));
        let taps = choose(&g, false);
        assert_eq!(taps[0], Some(14));
        assert_eq!(taps[1], Some(14));
        // line 2's run is cut off at tap 0: taken as 16 wide, it ends at tap 20; line 3 has no window and gets the middle
        assert_eq!(taps[2], Some(13));
        assert_eq!(taps[3], Some(14));
        assert_eq!(taps[27], Some(14));
    }

    /// The scan of an MHO934 (issue #248, mho-dev-56), ADC 0 then ADC 1, tap 0 first, '1' a set check bit. On ADC 0 the
    /// lines 14 to 27 pass where lines 0 to 13 fail, with the changes at the same taps.
    const MHO934: [&str; 2 * LINES] = [
        "1111..............111111111111..",
        "111111.............1111111111111",
        "11111..............1111111111111",
        "111111...............11111111111",
        "111111...............11111111111",
        "11111...............111111111111",
        "11111.............11111111111111",
        "11111..............1111111111111",
        "1111..............1111111111111.",
        "11111.............11111111111111",
        "11111..............111111111111.",
        "1111.............1111111111111..",
        "11111.............1111111111111.",
        "1111..............1111111111111.",
        ".....1111111111111..............",
        ".....1111111111111..............",
        "......1111111111111.............",
        ".......1111111111111............",
        ".......111111111111.............",
        ".....1111111111111.............1",
        "......1111111111111.............",
        ".....111111111111..............1",
        "......1111111111111.............",
        "......111111111111..............",
        ".......1111111111111............",
        "......1111111111111.............",
        ".....11111111111111.............",
        "......1111111111111.............",
        "1111111111..............11111111",
        "1111111111..............11111111",
        "111111111111..............111111",
        "111111111111..............111111",
        "111111111111..............111111",
        "11111111111...............111111",
        "11111111111.............11111111",
        "111111111..............111111111",
        "11111111111..............1111111",
        "11111111111..............1111111",
        "11111111111..............1111111",
        "11111111111..............1111111",
        "1111111111..............11111111",
        "1111111111..............11111111",
        "11111111111..............1111111",
        "11111111111...............111111",
        "11111111111..............1111111",
        "1111111111..............11111111",
        "11111111111..............1111111",
        "11111111111...............111111",
        "1111111111..............11111111",
        "1111111111.............111111111",
        "11111111111.............11111111",
        "11111111111.............11111111",
        "11111111111.............11111111",
        "1111111111..............11111111",
        "1111111111..............11111111",
        "1111111111..............11111111",
    ];

    fn grid(rows: &[&str]) -> Grid {
        std::array::from_fn(|t| (0..LINES).fold(0, |w, l| w | ((rows[l].as_bytes()[t] == b'1') as u32) << l))
    }

    // Break it catches (dev-56 on that unit): lines 14 to 27 of ADC 0 left at the scan's last tap or put in the window
    // after the one of lines 0 to 13, so a sample's bits come from two samples.
    #[test]
    fn every_line_of_an_adc_takes_the_same_window() {
        let g = [grid(&MHO934[..LINES]), grid(&MHO934[LINES..])];
        assert_eq!(passing(&g), Some(false));
        assert_eq!(window(&g[0], false), Some((12, 14)));
        let a = choose(&g[0], false);
        assert!(a[..14].iter().all(|t| matches!(t, Some(10..=13))), "{a:?}");
        assert!(a[14..].iter().all(|&t| t == Some(0)), "{a:?}");
        let b = choose(&g[1], false);
        assert!(b.iter().all(|t| matches!(t, Some(16..=19))), "{b:?}");
    }

    // Break it catches: the reference taken as the widest run or only a clear one, a run at the scan's ends taken, the
    // middle of an even run rounded down, the second tap of the run off by one.
    #[test]
    fn the_reference_is_the_first_closed_run_of_either_value() {
        let mut g: Grid = [0; TAPS];
        // line 2: set from 0 to 3 (open at the start), clear 4 to 15 (12, closed: the reference), set 16 to 31
        for (t, row) in g.iter_mut().enumerate() {
            *row = if !(4..16).contains(&t) { 1 << REF_LINE } else { 0 };
        }
        let r = reference(&g, REF_LINE).unwrap();
        assert_eq!(r, RefWindow { centre: 10, value: false, first: 5, last: 15, width: 12 });
        // set from 2 to 12 (11) comes first and wins although the clear run after it is wider
        for (t, row) in g.iter_mut().enumerate() {
            *row = if (2..13).contains(&t) { 1 << REF_LINE } else { 0 };
        }
        assert_eq!(
            reference(&g, REF_LINE).unwrap(),
            RefWindow { centre: 7, value: true, first: 3, last: 12, width: 11 }
        );
        // only runs touching an end: none
        for (t, row) in g.iter_mut().enumerate() {
            *row = if t < 20 { 1 << REF_LINE } else { 0 };
        }
        assert_eq!(reference(&g, REF_LINE), None);
    }

    // Break it catches: a group whose window lies a bit period away from the reference's moved there (the break of the
    // own rule on the MHO954: groups 12 to 25 taps apart), one failing line not failing its group, the run from the
    // reference's first tap centred on its own width.
    #[test]
    fn every_line_follows_the_reference_window() {
        let g = [grid(&MHO934[..LINES]), grid(&MHO934[LINES..])];
        let r = reference(&g[0], REF_LINE).unwrap();
        let a = follow(&g[0], &r);
        let b = follow(&g[1], &r);
        let lo = r.first.saturating_sub(r.width) as u32;
        let hi = (r.last + r.width) as u32;
        for t in a.iter().chain(b.iter()).flatten() {
            assert!((lo..=hi).contains(t), "{r:?} {a:?} {b:?}");
        }
        // a line with the reference's value at none of the three taps fails its group only
        let mut bad = g[0];
        for row in bad.iter_mut() {
            *row ^= 1 << 20;
        }
        let c = follow(&bad, &r);
        assert!(c[..GROUP].iter().all(|t| t.is_some()) && c[GROUP..].iter().all(|t| t.is_none()), "{c:?}");
        // a run over the first tap but not the middle (taps 0 to 9): its end, 9, less half the reference's width (6),
        // not the middle of its own 10 taps
        let mut f: Grid = [0; TAPS];
        let w = RefWindow { centre: 10, value: false, first: 5, last: 15, width: 12 };
        for (t, row) in f.iter_mut().enumerate() {
            *row = if t <= 9 { 0 } else { (1 << LINES) - 1 };
        }
        assert_eq!(follow(&f, &w)[0], Some(3));
        // a group half a period off (runs of the value at taps 0 to 3 and 16 to 28, none at 5, 10 or 15) fails, and
        // takes the nearer run: 16 to 28 is 6 taps from the middle, 0 to 3 is 7
        let mut h: Grid = [0; TAPS];
        for (t, row) in h.iter_mut().enumerate() {
            *row = if t <= 3 || (16..=28).contains(&t) { 0 } else { (1 << LINES) - 1 };
        }
        assert!(follow(&h, &w).iter().all(|t| t.is_none()));
        assert_eq!(nearest(&h, &w, 1), [22; GROUP]);
    }

    #[test]
    fn probes_select_contiguous_runs_of_either_polarity() {
        let grid = |in_run: &dyn Fn(usize) -> bool, polarity| {
            std::array::from_fn(|t| if in_run(t) == polarity { (1 << LINES) - 1 } else { 0 })
        };
        for polarity in [false, true] {
            let r = reference(&grid(&|t| (8..20).contains(&t), polarity), REF_LINE).unwrap();
            for (lo, hi, old, tap) in [
                (17, 25, Some(14), Some(20)),
                (9, 11, Some(4), Some(9)),
                (8, 9, None, None),        // The reference probes its second tap, not its first.
                (0, 10, Some(3), Some(3)), // Keep a valid left-only tap in a censored run.
                (19, 32, Some(14), Some(25)),
                (8, 20, Some(13), Some(13)),
                (0, 0, None, None),
            ] {
                let g = grid(&|t| (lo..hi).contains(&t), polarity);
                assert_eq!(previous_tap(&g, 0, &r), old);
                assert_eq!(select_window(&g, 0, &r), tap.map(|tap| Window { tap, width: hi - lo }));
                assert_eq!(follow(&g, &r), [tap; LINES]);
            }
            let eyes = |t| (8..11).contains(&t) || (13..16).contains(&t) || (18..21).contains(&t);
            assert_eq!(select_window(&grid(&eyes, polarity), 0, &r), Some(Window { tap: 14, width: 3 }));
            let side_eyes = |t| (8..11).contains(&t) || (18..21).contains(&t);
            assert_eq!(select_window(&grid(&side_eyes, polarity), 0, &r), Some(Window { tap: 9, width: 3 }));
        }
    }

    // Break it catches: the group bit or the one-hot mask of a line wrong, the load not ended, the ADC select field or
    // the gray bit left as recorded.
    #[test]
    fn the_delay_and_select_words() {
        assert_eq!(load_all(7), [(DELAY, 0x3fff_f007), (DELAY, 7)]);
        assert_eq!(load_line(0, 9), [(DELAY, 0x1000_1009), (DELAY, 9)]);
        assert_eq!(load_line(13, 2), [(DELAY, 0x1200_0002), (DELAY, 2)]);
        assert_eq!(load_line(14, 11), [(DELAY, 0x2000_100b), (DELAY, 11)]);
        assert_eq!(select(0x1400_230d, 0), 0x1400_1301);
        assert_eq!(select(0x1400_2301, 1), 0x1400_2301);
        assert_eq!(mode(0x520f, true), 0x550f);
        assert_eq!(mode(0x550f, false), 0x520f);
        assert_eq!(mode_pattern(0x520f, 0x9), 0x590f);
        assert_eq!(mode_pattern(0x590f, 0x12), 0x520f);
    }

    /// A unit whose lines pass from tap 5 to 24 on ADC 0 and 8 to 27 on ADC 1 (check bit clear), and keep what was loaded.
    struct Unit {
        sel: u32,
        tap: u32,
        loaded: [[Option<u32>; LINES]; 2],
        writes: Vec<(u32, u32)>,
    }

    impl Bus for Unit {
        fn wr(&mut self, off: u32, v: u32) {
            self.writes.push((off, v));
            let adc = ((self.sel >> 12) & 0xff) as usize - 1;
            match off {
                SELECT => self.sel = v,
                DELAY => {
                    self.tap = v & 0x1ff;
                    let mask = (v >> 12) & 0xffff;
                    for l in 0..LINES {
                        let g = if l < GROUP { GROUP_LO } else { GROUP_HI };
                        if v & g != 0 && mask & (1 << (l % GROUP)) != 0 && mask != 0xffff {
                            self.loaded[adc][l] = Some(self.tap);
                        }
                    }
                }
                _ => {}
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            let adc = ((self.sel >> 12) & 0xff) as usize - 1;
            let ok = if adc == 0 { 5..25 } else { 8..28 };
            if ok.contains(&self.tap) {
                0
            } else {
                match off {
                    0x1024 | 0x1028 => 0x3fff,
                    _ => 0,
                }
            }
        }
    }

    // Break it catches: the scan on one ADC only, the taps loaded into the wrong ADC, 0x1014 or the ADC mode register
    // not set back, a scan with the ADC mode not at normal data.
    #[test]
    fn a_calibration_loads_each_adcs_middle_and_sets_everything_back() {
        let mut u = Unit { sel: 0x1400_1301, tap: 0, loaded: [[None; LINES]; 2], writes: vec![] };
        let o = calibrate(&mut u, 0x1400_2301, [0x520f, 0x520f], Rule::Own, &mut |_| {}).unwrap();
        assert_eq!(o.pass, Some(false));
        assert!(u.loaded[0].iter().all(|&t| t == Some(15)), "{:?}", u.loaded[0]);
        assert!(u.loaded[1].iter().all(|&t| t == Some(18)), "{:?}", u.loaded[1]);
        assert_eq!(u.sel, 0x1400_2301);
        let last_adc: Vec<u32> = u.writes.iter().filter(|w| w.0 == acq::ADC_SPI).map(|w| w.1 & 0xffff).collect();
        assert_eq!(&last_adc[last_adc.len() - 4..], [0x520f, 0x520f, 0x520f, 0x520f]);
        assert_eq!(o.lines().len(), 1 + 2 * LINES);
        let mut v = Unit { sel: 0x1400_1301, tap: 0, loaded: [[None; LINES]; 2], writes: vec![] };
        assert!(calibrate(&mut v, 0x1400_2301, [0x550f, 0x520f], Rule::Own, &mut |_| {}).is_err());
        assert!(v.writes.is_empty());
    }
    /// A record of test pattern 9 at 4 GSa/s whose phases' rising edges lie at `edges` (samples modulo 128).
    fn pattern9(edges: [u32; PHASES], len: usize) -> Vec<u16> {
        (0..len)
            .map(|i| {
                let p = i % PHASES;
                let k = ((i as u32 + PATTERN9_PERIOD - edges[p]) % PATTERN9_PERIOD) / PHASES as u32;
                if k < 4 {
                    0x3000
                } else {
                    0x1000
                }
            })
            .collect()
    }

    #[test]
    fn the_clean_lanes_match_in_every_phase_whatever_phase_a_record_starts_on() {
        let rec = pattern9(PATTERN9_LANES, 1024);
        assert_eq!(pattern9_times(&rec, 0x2000).map(|t| lanes_match(&t)), Some(PHASES));
        assert_eq!(pattern9_times(&rec[5..], 0x2000).map(|t| lanes_match(&t)), Some(PHASES));
        let mut late = PATTERN9_LANES;
        for p in [2, 6, 10, 14] {
            late[p] = (late[p] + 16) % PATTERN9_PERIOD;
        }
        assert_eq!(pattern9_times(&pattern9(late, 1024), 0x2000).map(|t| lanes_match(&t)), Some(12));
        assert_eq!(pattern9_times(&[0x2000; 1024], 0x2000), None);
        // ADC 1's pattern half a period off ADC 0's: the pattern's counters not started together (no ADC sync)
        let mut half = PATTERN9_LANES;
        for p in (1..PHASES).step_by(2) {
            half[p] = (half[p] + 64) % PATTERN9_PERIOD;
        }
        assert_eq!(pattern9_times(&pattern9(half, 1024), 0x2000).map(|t| lanes_match(&t)), Some(8));
    }

    #[test]
    fn the_search_keeps_the_value_that_matches_best_field_by_field() {
        let mut s = AlignSearch::new([0x1414, 0x1111]);
        assert_eq!(s.next(None), Some([0x1414, 0x1111]));
        // ADC 0's low field: 0 (12 phases), 1 (14), 2, 3, 4 (12)
        assert_eq!(s.next(Some(12)), Some([0x1410, 0x1111]));
        assert_eq!(s.next(Some(12)), Some([0x1411, 0x1111]));
        assert_eq!(s.next(Some(14)), Some([0x1412, 0x1111]));
        assert_eq!(s.next(Some(12)), Some([0x1413, 0x1111]));
        assert_eq!(s.next(Some(12)), Some([0x1414, 0x1111]));
        // its high field from the word kept
        assert_eq!(s.next(Some(12)), Some([0x1011, 0x1111]));
        assert_eq!(s.next(Some(16)), None);
        assert_eq!((s.words, s.best), ([0x1011, 0x1111], 16));
        let mut none = AlignSearch::new([0x1010, 0x1010]);
        let mut tried = 0;
        let mut hit = None;
        while none.next(hit).is_some() {
            (tried, hit) = (tried + 1, Some(3));
        }
        assert_eq!((tried, none.words, none.best), (1 + 4 * 4, [0x1010, 0x1010], 3));
    }
}
