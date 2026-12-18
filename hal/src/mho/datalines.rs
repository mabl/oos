// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's ADC data lines (protocols/mho-acquisition.md, "ADC data lines"): each ADC sends its samples over 28
//! lines, each with an input delay of 32 taps in the FPGA. This module holds the words and the pure steps the own
//! start's
//! line training uses (`adc_start`): the delay loads, the reference window and each line's tap in it, the core
//! alignment and the repeated line check. The meaning of a set check bit is **assumed**: the value forming
//! the windows changes from start to start.
//!
//! **Line numbering** (every log and report of OOS uses it): line n, 0 to 27, of the ADC selected in 0x1014 bits 19:12.
//! Lines 0 to 13 are group 0 and lines 14 to 27 group 1. A delay word (`DELAY`) loads line n with bit 28 (group 0) or
//! bit 29 (group 1) and the one-hot line mask bit 12 + (n mod 14). Its check is bit n mod 14 of the low halfword of
//! `CHECK[0]` (group 0) or `CHECK[1]` (group 1), which is bit n of the combined feedback word the training searches
//! (`adc_start::feedback`). Which of the ADC's output pairs, and which sample bit, line n carries is not established.

use super::bus::Bus;

/// The ADC select (bits 19:12: 1 = ADC 0, 2 = ADC 1), the gray coding (bit 3) and the check's latch (bit 2).
pub const SELECT: u32 = 0x1014;
/// The ADCs' alignment word.
pub const ALIGN: u32 = 0x1020;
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
/// The narrowest run of equal check bits taken as a window: the training sequence's minimum for its reference (ADC 0's
/// feedback bit 2), which accepts the other lines by their match at the reference's taps (`MARGIN_RUN`);
/// and the windows of the calibration here.
pub const MIN_RUN: usize = 9;

/// OOS's margin report on the data lines: a line whose own run at its applied tap (`adc_start::run_at`) is narrower
/// than this is named in a warning. It is OOS's margin, not a hardware limit: the training sequence requires a run of
/// at least `MIN_RUN` taps only of its reference (ADC 0's feedback bit 2) and accepts every line whose feedback holds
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
             taps (OOS's margin report, not a failure: a line passes by matching at the reference's centre, \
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

/// 0x1014 `word` with ADC `adc` (0 or 1) selected and every other bit kept.
pub fn with_adc(word: u32, adc: usize) -> u32 {
    (word & !SELECT_ADC) | ((adc as u32 + 1) << 12)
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

/// Use the first matching probe (centre, left, right) to find its actual run. Keep the left-only tap if it
/// belongs to that run, to avoid moving an already matching choice. Otherwise take the lower middle of the
/// observed run. In particular, counting right-only matches from the centre can select a non-match.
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

/// Previous tap, for comparison in the start report only. Never used to apply a tap.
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
/// field of 2, of both ADCs, becomes 4. **Assumed**. Example: 0x00650065 gave 0x1111.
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

/// Measures both ADCs' alignment words (cold-boot.md section 3.5 for one ADC), on the words
/// the start sequence keeps: 0x1014 as last written (`select`, bits 31:24 already `ALIGN_MODE`) and one 0x1020 word for
/// both ADCs (`align`), each carrying every bit from one write to the next, so the step stays where the codes left it
/// and ADC 1's fields go out with the enables ADC 0's set. Per ADC 0x1020's enables cleared; per ADC, selected again,
/// the preamble codes at the four steps of 0x1014 bits 9:8; per ADC the fields of `align_words` written, then the
/// enables. Both words are updated, 0x1014 left as the alignment leaves it; `CoreAlign::words` holds the last word
/// written to each ADC. The acquisition must be stopped and the ADCs at normal data.
pub fn core_align(bus: &mut dyn Bus, select: &mut u32, align: &mut u32) -> CoreAlign {
    let put = |bus: &mut dyn Bus, v: u32| {
        bus.wr(SELECT, v);
        v
    };
    let mut sel = *select;
    for n in 0..2 {
        sel = put(bus, with_adc(sel, n));
        *align &= !ALIGN_EN;
        bus.wr(ALIGN, *align);
    }
    let mut codes = [[0u32; 4]; 2];
    for (n, c) in codes.iter_mut().enumerate() {
        sel = put(bus, with_adc(sel, n));
        for (k, code) in c.iter_mut().enumerate() {
            sel = put(bus, (with_adc(sel, n) & !STEP) | (k as u32) << 8);
            *code = bus.rd(PREAMBLE);
        }
    }
    let fields = align_words(codes).map(|w| w & ALIGN_FIELDS);
    let mut last = [0u32; 2];
    for n in 0..2 {
        sel = put(bus, with_adc(sel, n));
        *align = (*align & !ALIGN_FIELDS) | fields[n];
        bus.wr(ALIGN, *align);
        *align |= ALIGN_EN;
        bus.wr(ALIGN, *align);
        last[n] = *align;
    }
    *select = sel;
    CoreAlign { codes, words: last }
}

/// The ADCs, 0 and 1.
pub const ADCS: usize = 2;

/// The line check repeated over a time (`adc_start::run_with`, OOS's addition, after the check's first reads and
/// before data mode 4): per ADC the judgements made (one calibration pulse and the two reads of `CHECK` each), per
/// line the judgements in which its bit of the low halfwords did not hold the reference's level (failed), and those
/// in which its bit of the high halfwords was set (no meaning known; 0 at every tap inside the training sequence's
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The training sequence's reference line (ADC 0's feedback bit 2).
    const REF_LINE: usize = 2;

    // Break it catches: a field taken from another bit than the code's low two, the enable bits missing, the rule for
    // a field of 2 left out, applied to that field alone or in the wrong order.
    #[test]
    fn the_alignment_word_is_each_preamble_code_modulo_4() {
        let at = |a: u32, b: u32| [a | b << 16, 0, 0, 0];
        // alignment example: 0x00650065 on both ADCs gave 0x1111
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
                    super::ALIGN if (sel >> 12) & 0xff == n as u32 + 1 => last = Some(v),
                    _ => {}
                }
            }
            last
        }
    }

    // Break it catches: the codes read at another step or from the wrong ADC, a word that does not reach its ADC or is
    // enabled before its fields, the kept 0x1020 made per ADC (ADC 1's fields without the enables ADC 0's set), the
    // step set back or 0x1014 written back, ADC 1 not selected again before its codes.
    #[test]
    fn the_core_alignment_keeps_the_expected_words() {
        for codes in [[0x65, 0x65], [0x66, 0x62], [0x62, 0x66], [0x64, 0x6b], [0x66, 0x66]] {
            let (mut sel, mut align) = (0x14f0_0001, 0x0303);
            let mut k = Codes { sel: 0, writes: vec![], codes };
            let kept = core_align(&mut k, &mut sel, &mut align);
            let read = |n: usize| -> [u32; 4] {
                std::array::from_fn(|step| {
                    let c = codes[n] + step as u32;
                    c | c << 16
                })
            };
            assert_eq!(kept.codes, [read(0), read(1)], "{:x?}", codes);
            let words = align_words(kept.codes);
            assert_eq!(kept.words, words, "{:x?}", codes);
            for n in 0..2 {
                assert_eq!(k.last_word(n), Some(words[n]));
            }
            assert_eq!((sel, align), (0x14f0_2301, words[1]));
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
            let f = words.map(|w| w & ALIGN_FIELDS);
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
        let (mut sel, mut align) = (0x1400_2301, 0);
        let c = core_align(&mut Codes { sel: 0, writes: vec![], codes: [0x65, 0x67] }, &mut sel, &mut align);
        assert_eq!(c.words, [0x1111, 0x1313]);
        assert!(c.line().contains("0x1313"));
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
            }
            let eyes = |t| (8..11).contains(&t) || (13..16).contains(&t) || (18..21).contains(&t);
            assert_eq!(select_window(&grid(&eyes, polarity), 0, &r), Some(Window { tap: 14, width: 3 }));
            let side_eyes = |t| (8..11).contains(&t) || (18..21).contains(&t);
            assert_eq!(select_window(&grid(&side_eyes, polarity), 0, &r), Some(Window { tap: 9, width: 3 }));
        }
    }

    // Break it catches: the group bit or the one-hot mask of a line wrong, the load not ended, the ADC select field
    // wrong or another bit of 0x1014 lost.
    #[test]
    fn the_delay_and_select_words() {
        assert_eq!(load_all(7), [(DELAY, 0x3fff_f007), (DELAY, 7)]);
        assert_eq!(load_line(0, 9), [(DELAY, 0x1000_1009), (DELAY, 9)]);
        assert_eq!(load_line(13, 2), [(DELAY, 0x1200_0002), (DELAY, 2)]);
        assert_eq!(load_line(14, 11), [(DELAY, 0x2000_100b), (DELAY, 11)]);
        assert_eq!(with_adc(0x1400_230d, 0), 0x1400_130d);
        assert_eq!(with_adc(0x1400_2301, 1), 0x1400_2301);
    }
}
