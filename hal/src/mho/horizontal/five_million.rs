// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host calculations below selector admission. No 5M view is available for capture.

use super::*;
use LaneMode::{Pair, Quad, Single};
use Processing::Normal;

const DEPTH: u32 = 5_000_000;
const MS: i64 = 1_000_000_000_000;

#[test]
fn normal_rates_and_bank_sizes_do_not_grant_a_selector() {
    for (layout, q, bank) in [(Single, 262_144, 60), (Pair, 524_288, 30), (Quad, 1_048_576, 15)] {
        let lanes = layout.lanes();
        assert_eq!(allocation(DEPTH, lanes), q);
        assert_eq!(frame_cap(q), bank);
        for (time, rate, dt) in [(MS, 500_000_000, 2_000_000), (5 * MS, 50_000_000, 20_000_000)] {
            assert_eq!(explicit_rate(DEPTH, time, layout, Normal, RateCells::STANDARD), rate);
            assert_eq!(dt_fs(rate), dt);
            assert_eq!(run_frames(dt, time, DEPTH, lanes, bank), 1);
            let h = Horizontal { depth: DEPTH, timebase_fs: time, delay_fs: 0 };
            assert!(view_at(&h, layout, Normal, RateCells::STANDARD).unwrap_err().contains("depth 5M"));
        }
        // A ready single input would take the high cell directly at 500 us/div.
        let h = Horizontal { depth: DEPTH, timebase_fs: MS / 2, delay_fs: 0 };
        assert_eq!(explicit_rate(DEPTH, MS / 2, layout, Normal, RateCells::STANDARD), 500_000_000);
        let ready = RateCells::when(true, true, Normal);
        assert_eq!(
            explicit_rate(DEPTH, MS / 2, layout, Normal, ready),
            if layout == Single { 1_000_000_000 } else { 500_000_000 }
        );
        assert!(view_at(&h, layout, Normal, ready).unwrap_err().contains("depth 5M"));
    }
}

#[test]
fn exact_divisors_for_full_and_half_record_windows_fit_one_read() {
    // Reference windows at 1 and 5 ms/div. Four lanes fit 524 points per pixel;
    // the next density would exceed the framed stream limit.
    let bytes = |points, lanes| PerLanePoints(points).aggregate(lanes).framed_bytes().read_len(1);
    assert_eq!(bytes(524_000, 4), Some(4_192_016));
    assert_eq!(bytes(525_000, 4), None);
    for (lanes, cap, full, half) in [
        (1, PIXEL_POINTS_MAX, (5, 1_000_000, 2_000_016), (4, 625_000, 1_250_016)),
        (2, PIXEL_POINTS_MAX, (5, 1_000_000, 4_000_016), (4, 625_000, 2_500_016)),
        (4, 524, (10, 500_000, 4_000_016), (5, 500_000, 4_000_016)),
    ] {
        assert_eq!(bytes(DEPTH, lanes), None);
        for (pixel, length, (divisor, points, size)) in [(5000, 5_000_000, full), (2500, 2_500_000, half)] {
            assert_eq!(window_compression(pixel, length, cap), Some(divisor));
            assert_eq!(i64::from(points) * divisor, length);
            assert_eq!(tx8(points), points);
            assert_eq!(bytes(points, lanes), Some(size));
        }
    }
}
