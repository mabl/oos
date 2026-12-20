// SPDX-License-Identifier: GPL-2.0-or-later

//! Nominal geometry of a single centred main view. No trigger or frame identity.

use super::packed::{Display, Raw};
use crate::mho::{
    first_frame::{AcquisitionShape, AnalogChannel},
    horizontal::{view_for_lanes, Horizontal, LaneMode, Processing},
    start_inputs,
};
use crate::model::Limits;

mod transaction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawGrid {
    words: u32,
    step_fs: i64,
    // Relative to the requested window centre.
    first_fs: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayGrid {
    bins: u32,
    width_fs: i64,
}

#[derive(Clone, Copy)]
struct Normal {
    input: AnalogChannel,
    adc_hz: u64,
    logic_input_hz: u64,
    raw: RawGrid,
    display: DisplayGrid,
}

impl Normal {
    /// Compute nominal geometry only. The caller must establish a fresh Single acquisition
    /// at the base scale with zoom off.
    fn prepare(
        shape: AcquisitionShape,
        channels: usize,
        limits: &Limits,
        h: Horizontal,
        processing: Processing,
    ) -> Option<Self> {
        if !matches!(channels, 2 | 4) || processing != Processing::Normal {
            return None;
        }
        let AcquisitionShape::Single(input) = start_inputs::fitted(shape, channels).ok()? else {
            return None;
        };
        if h.depth != 10_000 || h.delay_fs != 0 {
            return None;
        }
        let v = view_for_lanes(&h, LaneMode::Single, processing).ok()?;
        if !matches!((h.timebase_fs, v.rate), (200_000_000_000, 5_000_000) | (1_000_000_000_000, 1_000_000))
            || u64::from(h.depth) > limits.mem(1, true).min(limits.mem(1, false))
            || !limits.srate(1).is_finite()
            || v.rate as f64 > limits.srate(1)
            || v.compression != 1
            || v.points != h.depth
        {
            return None;
        }
        // The 4:1 interpolation restores the ADC step on these two grids.
        let raw = RawGrid { words: v.points, step_fs: v.dt, first_fs: -5 * h.timebase_fs };
        let display = DisplayGrid { bins: v.points / 10, width_fs: v.dt * 10 };
        Raw::size(raw.words)?;
        Display::size(display.bins)?;
        Some(Self { input, adc_hz: v.rate, logic_input_hz: v.rate / 4, raw, display })
    }
}

mod tests {
    use super::*;
    use crate::mho::horizontal::HighRes;

    const A: Horizontal = Horizontal { depth: 10_000, delay_fs: 0, timebase_fs: 1_000_000_000_000 };
    const B: Horizontal = Horizontal { timebase_fs: 200_000_000_000, ..A };

    #[test]
    fn both_grids_require_exactly_one_fitted_input_and_keep_its_identity() {
        let limits = Limits::standard();
        for channels in [2, 4] {
            for mask in 0..=16 {
                for source in 0..4 {
                    let input = AnalogChannel::from_index(source).unwrap();
                    for (h, adc, logic, step, first, width) in [
                        (A, 1_000_000, 250_000, 1_000_000_000, -5_000_000_000_000, 10_000_000_000),
                        (B, 5_000_000, 1_250_000, 200_000_000, -1_000_000_000_000, 2_000_000_000),
                    ] {
                        let plan = AcquisitionShape::from_mask(mask, input)
                            .ok()
                            .and_then(|shape| Normal::prepare(shape, channels, &limits, h, Processing::Normal));
                        if mask != 1 << source || source >= channels {
                            assert!(plan.is_none());
                            continue;
                        }
                        let p = plan.unwrap();
                        assert_eq!(p.input, input);
                        assert_eq!((p.adc_hz, p.logic_input_hz), (adc, logic));
                        assert_eq!(p.raw, RawGrid { words: 10_000, step_fs: step, first_fs: first });
                        assert_eq!(p.display, DisplayGrid { bins: 1000, width_fs: width });
                        assert_eq!(Raw::size(p.raw.words), Some(20_016));
                        assert_eq!(Display::size(p.display.bins), Some(2000));
                    }
                }
            }
        }
    }

    #[test]
    fn no_nearest_grid_or_hidden_change_of_depth_mode_or_position() {
        let shape = AcquisitionShape::Single(AnalogChannel::Ch2);
        let limits = Limits::standard();
        for h in [
            Horizontal { depth: 0, ..A },
            Horizontal { depth: 1000, ..A },
            Horizontal { depth: 100_000, ..B },
            Horizontal { delay_fs: -1, ..B },
            Horizontal { delay_fs: 1, ..A },
            Horizontal { timebase_fs: 500_000_000_000, ..B },
        ] {
            assert!(Normal::prepare(shape, 2, &limits, h, Processing::Normal).is_none());
        }
        for mode in [Processing::Average(2), Processing::Peak, Processing::HighRes(HighRes::Six)] {
            assert!(Normal::prepare(shape, 4, &limits, A, mode).is_none());
        }
        for channels in [0, 1, 3, 5] {
            assert!(Normal::prepare(shape, channels, &limits, B, Processing::Normal).is_none());
        }
    }

    #[test]
    fn both_depth_limits_and_the_analog_rate_limit_apply() {
        let shape = AcquisitionShape::Single(AnalogChannel::Ch3);
        let accepts = |limits: &Limits, h| Normal::prepare(shape, 4, limits, h, Processing::Normal).is_some();
        let mut limits = Limits::standard();
        limits.max_mem_la[0] = 9999;
        assert!(!accepts(&limits, A));
        limits.max_mem_la[0] = 10_000;
        limits.max_mem[0] = 9999;
        assert!(!accepts(&limits, B));
        limits.max_mem[0] = 10_000;
        limits.max_srate[0] = 1e6;
        assert!(accepts(&limits, A));
        assert!(!accepts(&limits, B));
        limits.max_srate[0] = f64::NAN;
        assert!(!accepts(&limits, A));
    }
}
