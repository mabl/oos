// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host calculations at 5M, below the selector check that refuses it: no 5M view is available for capture.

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

/// Layout, allocation, bank size, then per window (1M, 2.5M and 5M samples) the divisor, the points per lane and
/// the bytes of the one frame a capture reads.
type Lanes = (LaneMode, u32, u32, [(u32, u32, usize); 3]);
const LANES_AT_5M: [Lanes; 3] = [
    (Single, 262_144, 60, [(1, 1_000_000, 2_000_016), (4, 625_000, 1_250_016), (5, 1_000_000, 2_000_016)]),
    (Pair, 524_288, 30, [(1, 1_000_000, 4_000_016), (4, 625_000, 2_500_016), (5, 1_000_000, 4_000_016)]),
    // One read holds 524 points per pixel on four lanes: a window of 1000 per pixel is halved, 2500 and 5000 go to 500.
    (Quad, 1_048_576, 15, [(2, 500_000, 4_000_016), (5, 500_000, 4_000_016), (10, 500_000, 4_000_016)]),
];

fn at(layout: LaneMode, timebase_fs: i64, delay_fs: i64, cells: RateCells) -> Result<ViewFields, String> {
    let h = Horizontal { depth: DEPTH, timebase_fs, delay_fs };
    assert!(view_at(&h, layout, Normal, cells).unwrap_err().contains("the depth 5M points is not covered"));
    geometry(&h, layout, Normal, cells)
}

// Break it catches: the samples per pixel, the centred window, the divisor (the four-lane density included), the pre and
// post points, the allocation or the frames of a capture off at 5M; a read of another size than one frame.
#[test]
fn the_window_and_its_read_follow_from_the_time_base() {
    const STANDARD: RateCells = RateCells::STANDARD;
    const HIGH: RateCells = RateCells::HIGH;
    for (layout, q, cap, windows) in LANES_AT_5M {
        // Time base, cells, rate, period, window start, which window.
        for (time, cells, rate, dt, start, window) in [
            (MS / 5, STANDARD, 500_000_000, 2_000_000, 2_000_000, 0),
            (MS / 2, STANDARD, 500_000_000, 2_000_000, 1_250_000, 1),
            (MS, STANDARD, 500_000_000, 2_000_000, 0, 2),
            (MS, HIGH, 500_000_000, 2_000_000, 0, 2),
            (2 * MS, STANDARD, 250_000_000, 4_000_000, 0, 2),
            (5 * MS, STANDARD, 50_000_000, 20_000_000, 1_250_000, 1),
            (10 * MS, STANDARD, 50_000_000, 20_000_000, 0, 2),
            (20 * MS, STANDARD, 25_000_000, 40_000_000, 0, 2),
        ] {
            let (compression, points, bytes) = windows[window];
            let expected = ViewFields {
                h: Horizontal { depth: DEPTH, timebase_fs: time, delay_fs: 0 },
                processing: Normal,
                depth: 5_000_000,
                rate,
                dt,
                memory_start: start,
                memory_length: [1_000_000, 2_500_000, 5_000_000][window],
                compression,
                points,
                pre: 2_500_000,
                post: 2_500_000,
                post_fine: 0,
                q,
                cap,
                run_frames: 1,
            };
            assert_eq!(at(layout, time, 0, cells), Ok(expected), "{layout:?} {}", timebase_text(time));
            assert_eq!(frame_bytes(points, layout.lanes()), bytes);
            assert!(bytes <= READ_MAX);
        }
        // 1 us/div: five samples a pixel from the middle of the record, uncompressed on every layout.
        let v = at(layout, MS / 1000, 0, STANDARD).unwrap();
        assert_eq!((v.memory_start, v.memory_length, v.compression, v.points), (2_497_500, 5000, 1, 5000));
        assert_eq!((v.pre, v.post, v.run_frames), (2_500_000, 2_500_000, 1));
        // The 1 GSa/s cell of one lane has 5000 samples a pixel at 500 us/div; grouped lanes keep 2500.
        let v = at(layout, MS / 2, 0, HIGH).unwrap();
        let expected = if layout == Single {
            (1_000_000_000, 1_000_000, 0, 5_000_000, 5)
        } else {
            (500_000_000, 2_000_000, 1_250_000, 2_500_000, windows[1].0)
        };
        assert_eq!((v.rate, v.dt, v.memory_start, v.memory_length, v.compression), expected);
    }
}

// Break it catches: a trigger point outside the record taken or one at its last sample refused, the window moved with the
// position, a position between two samples not rounded up; a record beyond half the capture's limit taken.
#[test]
fn position_and_capture_time_limits_hold() {
    for (layout, ..) in LANES_AT_5M {
        for (time, limit, dt, start, text) in [
            (MS, 4_999_998_000_000, 2_000_000, 0, "4999.998 us"),
            (5 * MS, 49_999_980_000_000, 20_000_000, 1_250_000, "49999.98 us"),
        ] {
            let counts = |delay| {
                at(layout, time, delay, RateCells::STANDARD).map(|v| (v.pre, v.post, v.post_fine, v.memory_start))
            };
            assert_eq!(counts(limit), Ok((1, 4_999_999, 0, start)));
            assert_eq!(counts(-limit), Ok((4_999_999, 1, 0, start)));
            assert_eq!(counts(dt / 2), Ok((2_499_999, 2_500_001, -dt / 2, start)));
            for beyond in [limit + 1, -limit - 1, i64::MIN, i64::MAX] {
                let why = counts(beyond).unwrap_err();
                assert!(why.contains(text) && why.contains("the trigger point inside the record"), "{why}");
            }
        }
        // 500 ms of record and 1 s of timeout at 50 ms/div; 20 ms/div, 600 ms in all, is taken above.
        assert_eq!(
            at(layout, 50 * MS, 0, RateCells::STANDARD).unwrap_err(),
            "50 ms/div at 5M points: the record and AUTO's timeout take longer than 1000 ms"
        );
    }
}
