// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded reads of an accepted stopped record (docs/protocols/mho-acquisition.md).
//! Use ordinary framed playback so both screen and native reads keep the same delay setup;
//! this is not the headerless export path, which selects different delay codes.

use super::*;
use std::ops::Range;

/// One page uses at most a million aggregate lane words, plus the 16-byte ordinary frame prefix.
/// One exact C2H read is required; the XDMA driver's timeout belongs to each internal descriptor
/// batch, not the page as a whole. A failed transfer must not be retried on this stream.
const RAW_WORDS_MAX: u32 = 1_000_000;

/// Validate a page for a single input or two-input layout.
pub fn check_retained_page(depth: u32, pair: bool, page: &Range<u32>) -> Result<(), &'static str> {
    aligned_window(depth, if pair { PAIR_LANES } else { LANES }, page).map(drop)
}

pub fn check_retained_page_for(depth: u32, shape: AcquisitionShape, page: &Range<u32>) -> Result<(), &'static str> {
    aligned_window(depth, shape.lanes(), page).map(drop)
}

fn aligned_window(depth: u32, lanes: u32, page: &Range<u32>) -> Result<Range<u32>, &'static str> {
    if page.start >= page.end || page.end > depth {
        return Err("the requested page is outside the retained record");
    }
    let first = page.start & !7;
    let end = page.end.checked_add(7).ok_or("the page end is too large")? & !7;
    if end > depth || end - first > RAW_WORDS_MAX / lanes {
        return Err("the aligned page does not fit; select a shorter waveform page");
    }
    Ok(first..end)
}

impl<I: Io> Seq<'_, I> {
    fn main_window(&mut self, start: u32, length: u32, points: u32, divisor: u32) {
        self.w(spu::MAIN_WINDOW_LENGTH, length + divisor + spu::MAIN_WINDOW_EXTRA);
        self.w(spu::MAIN_WINDOW_START, start);
        self.w(spu::SINC_LENGTH_MAIN, length + spu::SINC_INPUT_EXTRA);
        self.w(spu::COMPRESSION_MAIN, compression_word(divisor));
        self.w(spu::TRANSMIT_MAIN, tx8(points));
    }
}

impl Scope {
    /// Read one native page (zero-based per-lane indices), without arming another capture. `slot`
    /// must be an accepted frame of `view` in the current, stopped generation, with unchanged
    /// configuration. On a DMA error the caller must retire the stream and publish no data.
    pub(super) fn read_retained(
        &mut self,
        io: &mut impl Io,
        view: &View,
        slot: u32,
        page: Range<u32>,
    ) -> Result<Frame, String> {
        if matches!(view.processing, Processing::HighRes(_)) {
            return Err("the HighRes export delay setup is not covered".into());
        }
        if view.processing.average_count().is_some() {
            return Err("the Average export window setup is not covered".into());
        }
        if self.fpga.s4004 & SCU_RUN != 0
            || slot >= view.cap.saturating_mul(2)
            || (self.s1004 & spu::PEAK != 0) != view.peak()
            || self.shape.view_again(view).as_ref() != Ok(view)
        {
            return Err("the retained frame is not in a stopped capture bank".into());
        }
        let lanes = self.lanes();
        let window = aligned_window(view.depth, lanes, &page)?;
        let points = window.end - window.start;
        let range = CaptureRange::new(view.cap, slot, NonZeroU32::MIN)?;
        self.with(io, |s| {
            s.main_window(window.start, points, points, 1);
            s.play(range);
            let data = s.io.c2h(frame_bytes(points, lanes))?;
            let mut frame = decode_lanes(&data, 1, points, lanes)?.pop().ok_or("no retained frame")?;
            s.stop();
            s.main_window(view.memory_start, view.memory_length, view.points, view.compression);
            let word = |p| PerLanePoints(p - window.start).aggregate(lanes).0 as usize;
            frame.codes.copy_within(word(page.start)..word(page.end), 0);
            frame.codes.truncate(word(page.end) - word(page.start));
            Ok(frame)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_million_native_page_coordinates_are_per_lane() {
        use super::super::tests::{writes_to, Board};
        for mask in 1u32..=15 {
            let source = AnalogChannel::from_index(mask.trailing_zeros() as usize).unwrap();
            let shape = AcquisitionShape::from_mask(mask, source).unwrap();
            let length = match mask.count_ones() {
                1 => 1_000_000,
                2 => 500_000,
                _ => 250_000,
            };
            for start in [0, 2_000_000, 5_000_000 - length] {
                let end = start + length;
                let window = aligned_window(5_000_000, shape.lanes(), &(start + 1..end - 1)).unwrap();
                assert_eq!(window, start..end);
                assert_eq!(frame_bytes(length, shape.lanes()), 2_000_016);
                assert!(check_retained_page_for(5_000_000, shape, &(start..end + 1)).is_err());
                // Check the window registers independently of retained view admission.
                let mut io = Board::default();
                Scope { shape, ..Scope::default() }.with(&mut io, |s| s.main_window(window.start, length, length, 1));
                assert_eq!(writes_to(&io, spu::MAIN_WINDOW_START), [start]);
                assert_eq!(writes_to(&io, spu::MAIN_WINDOW_LENGTH), [length + 721]);
                assert_eq!(writes_to(&io, spu::SINC_LENGTH_MAIN), [length + 56]);
                assert_eq!(writes_to(&io, spu::TRANSMIT_MAIN), [length]);
                assert_eq!(writes_to(&io, spu::COMPRESSION_MAIN), [0x4000_0001]);
            }
        }
    }

    #[test]
    fn aligned_page_stays_in_the_record_and_fits_the_lane_budget() {
        assert_eq!(aligned_window(10_000_000, 2, &(9_500_001..10_000_000)), Ok(9_500_000..10_000_000));
        assert!(aligned_window(10_000_000, 2, &(9_499_999..10_000_000)).is_err());
        assert!(aligned_window(10_000_000, 2, &(9_500_000..10_000_001)).is_err());
        assert!(aligned_window(u32::MAX, 1, &(u32::MAX - 1..u32::MAX)).is_err());
        assert!(aligned_window(10_000_000, 2, &(0..0)).is_err());
        assert!(frame_bytes(RAW_WORDS_MAX / 2, 2) <= READ_MAX);
        let quad = AcquisitionShape::from_mask(0b1101, AnalogChannel::Ch3).unwrap();
        assert!(check_retained_page_for(10_000_000, quad, &(0..250_000)).is_ok());
        assert!(check_retained_page_for(10_000_000, quad, &(0..250_001)).is_err());
    }
}
