// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::super::tests::{settings, CHANNELS, G1};
use super::super::*;
use super::{dyadic, filtered_code, FineCodes};
use crate::mho::{
    first_frame::{lane_residuals, own_fine_codes},
    horizontal::{dt_fs, view_for_lanes, Horizontal, DEPTH},
};
use AnalogChannel::{Ch1, Ch2, Ch4};
use Request::{Full, Limit20, Limit250};

const PATTERNS: [[Request; 4]; 3] = [[Limit250, Full, Limit20, Full], [Limit20; 4], [Full, Limit20, Limit20, Limit20]];

/// Every mask with every source in it.
fn routes() -> impl Iterator<Item = (u32, AnalogChannel)> {
    (1..16).flat_map(|mask| CHANNELS.into_iter().filter(move |ch| mask & ch.mask() != 0).map(move |ch| (mask, ch)))
}

fn post_fines(dt: i64) -> [i64; 7] {
    [0, -1, -dt / 2 + 1, -dt / 2, -dt / 2 - 1, -3 * dt / 10, -dt + 1]
}

/// A separate model of the arithmetic only: the numerator times `2^32` with the binary32 fraction as an exact
/// integer multiple of `2^-32`, rounded half away from zero by floor division. It takes the residuals and the lane
/// mapping from the shared functions; the hand cases below check those.
fn reference(plan: &NormalPlan, post_fine: i64) -> [Option<u32>; 4] {
    let Settings { shape, rate, .. } = *plan.settings();
    let dt = i128::from(dt_fs(rate));
    let residuals = lane_residuals(shape);
    std::array::from_fn(|lane| {
        let input = match shape.lane_mode() {
            LaneMode::Quad => CHANNELS[lane],
            _ => shape.physical_input(lane)?,
        };
        if lane >= shape.lanes() as usize {
            return None;
        }
        let mut n = (7 * dt + i128::from(post_fine) + i128::from(residuals[lane])) << 32;
        if plan.final_control() == Control::Enabled {
            let fraction = f64::from(plan.input(input).first_pass.fine_fraction) * 2_f64.powi(32);
            assert_eq!(fraction.fract(), 0.0);
            n += fraction as i128 * dt - (dt << 31);
        }
        let d = dt << 32;
        let code = if n >= 0 { (2 * n + d) / (2 * d) } else { -((-2 * n + d) / (2 * d)) };
        Some(u32::try_from(code).unwrap())
    })
}

#[test]
fn every_mask_source_and_high_rate_matches_the_exact_model() {
    let mut filtered = 0;
    for (mask, source) in routes() {
        for rate in [G1, 2 * G1, 4 * G1] {
            for requests in PATTERNS {
                for calibration_bypass in [false, true] {
                    let request = Settings { calibration_bypass, ..settings(mask, source, rate, requests) };
                    let Ok(plan) = NormalPlan::new(request, PairPhase::First) else {
                        assert!(rate > request.shape.lane_mode().max_rate());
                        continue;
                    };
                    filtered += usize::from(plan.final_control() == Control::Enabled);
                    for post_fine in post_fines(dt_fs(rate)) {
                        let codes = plan.fine_codes(post_fine).unwrap();
                        assert_eq!(codes.lanes, reference(&plan, post_fine), "{mask:#06b} {source:?} {rate}");
                        assert_eq!(codes.lanes.iter().flatten().count(), request.shape.lanes() as usize);
                        assert_eq!(codes.legacy_truncated, None);
                    }
                }
            }
        }
    }
    assert_eq!(filtered, 80, "plans with the filter enabled");
}

fn view(rate_timebase_fs: i64, layout: LaneMode, delay_fs: i64) -> crate::mho::horizontal::View {
    let h = Horizontal { timebase_fs: rate_timebase_fs, depth: DEPTH, delay_fs };
    view_for_lanes(&h, layout, Processing::Normal).unwrap()
}

#[test]
fn bypass_codes_match_the_own_writer_where_it_runs() {
    // 50 and 500 MSa/s for every layout, 1 GSa/s for one input. Filter flags do not enter bypass codes.
    for (mask, source) in routes() {
        let shape = AcquisitionShape::from_mask(mask, source).unwrap();
        let mut timebases = vec![20_000_000_000, 2_000_000_000];
        if shape.lane_mode() == LaneMode::Single {
            timebases.push(1_000_000_000);
        }
        for timebase_fs in timebases {
            let dt = view(timebase_fs, shape.lane_mode(), 0).dt;
            for delay_fs in [0, 1, dt / 2 - 1, dt / 2, dt / 2 + 1, dt - 1, -dt / 2, -dt / 2 - 1] {
                let v = view(timebase_fs, shape.lane_mode(), delay_fs);
                let own = own_fine_codes(shape, &v);
                let filters = if v.rate > RATE_MAX { 1 } else { 2 };
                for requests in [[Limit20; 4], [Full, Limit20, Full, Limit20]].into_iter().take(filters) {
                    let plan = NormalPlan::new(settings(mask, source, v.rate, requests), PairPhase::Unknown).unwrap();
                    assert_eq!(plan.final_control(), Control::Bypass);
                    let FineCodes { lanes, legacy_truncated } = plan.fine_codes(v.post_fine).unwrap();
                    let rounded: Vec<_> = lanes.into_iter().flatten().collect();
                    if v.rate > RATE_MAX || shape.lane_mode() != LaneMode::Single {
                        assert_eq!(rounded, own, "{mask:#06b} {source:?} {delay_fs}");
                        assert_eq!(legacy_truncated, None);
                        continue;
                    }
                    // The legacy single writer truncates: one code lower from -dt/2 up to just below zero.
                    assert_eq!(legacy_truncated.into_iter().collect::<Vec<_>>(), own);
                    let differs = (-v.dt / 2..0).contains(&v.post_fine);
                    assert_eq!(rounded[0], own[0] + u32::from(differs), "{delay_fs}");
                }
            }
        }
    }
}

#[test]
fn filtered_pair_uses_each_input_fraction_and_the_half_period() {
    // CH1 at 250 MHz (fraction 0.4) with CH4 at 20 MHz on the adjacent mean (fraction 0), at 1 GSa/s.
    for (source, residual) in [(Ch1, [0, -250_000]), (Ch4, [250_000, 0])] {
        let request = settings(0b1001, source, G1, [Limit250, Limit20, Limit20, Limit20]);
        assert_eq!(lane_residuals(request.shape)[..2], residual);
        let plan = NormalPlan::new(request, PairPhase::First).unwrap();
        assert_eq!(plan.input(Ch4).second_pass, Some(Profile::ADJACENT_MEAN));
        assert_eq!(plan.input(Ch4).first_pass.fine_fraction, 0.0);
        let codes = |plan: &NormalPlan, post_fine| plan.fine_codes(post_fine).unwrap().lanes;
        // CH1 6.9 and 6.25 (CH1 source) or 7.15 and 6.5 (CH4 source) samples.
        let expected = if source == Ch1 { [7, 6] } else { [7, 7] };
        assert_eq!(codes(&plan, 0), [Some(expected[0]), Some(expected[1]), None, None]);
        // Calibration bypass drops both terms: 7 and 6.75 or 7.25 and 7.
        let bypass = NormalPlan::new(Settings { calibration_bypass: true, ..request }, PairPhase::Second).unwrap();
        assert_eq!(codes(&bypass, 0), [Some(7), Some(7), None, None]);
    }
}

#[test]
fn three_inputs_on_four_lanes_time_the_inactive_slot_with_its_own_fraction() {
    // CH2 is inactive at 500 MHz (fraction 0.1) and enables the shared filter; CH4 triggers.
    let request = settings(0b1101, Ch4, G1, [Limit20, Full, Limit20, Limit20]);
    assert_eq!(lane_residuals(request.shape), [750_000, 250_000, 500_000, 0]);
    let plan = NormalPlan::new(request, PairPhase::Unknown).unwrap();
    assert_eq!(plan.final_control(), Control::Enabled);
    // 6.85, 6.45, 6.6 and 6.1 samples.
    assert_eq!(plan.fine_codes(-400_000).unwrap().lanes, [7, 6, 7, 6].map(Some));
    // 6.95, 6.55, 6.7 and 6.2: CH2 rounds up only with its own fraction (6.45 without).
    assert_eq!(plan.fine_codes(-300_000).unwrap().lanes, [7, 7, 7, 6].map(Some));
    let bypass = NormalPlan::new(Settings { calibration_bypass: true, ..request }, PairPhase::Unknown).unwrap();
    assert_eq!(bypass.fine_codes(-400_000).unwrap().lanes, [Some(7); 4]);
    // With CH2 at 20 MHz too, the filter stays off and no lane takes a term.
    let off = NormalPlan::new(settings(0b1101, Ch4, G1, [Limit20; 4]), PairPhase::Unknown).unwrap();
    assert_eq!(off.fine_codes(-400_000).unwrap(), bypass.fine_codes(-400_000).unwrap());
}

#[test]
fn ties_round_away_and_fractions_keep_their_binary32_value() {
    // A 20 MHz input beside a filtered one: 6.5 samples exactly, rounded up; one fs less rounds down.
    let pair = NormalPlan::new(settings(0b0011, Ch1, G1, [Limit20, Full, Limit20, Limit20]), PairPhase::First);
    let pair = pair.unwrap();
    assert_eq!(lane_residuals(pair.settings().shape)[..2], [0, -250_000]);
    assert_eq!(pair.fine_codes(0).unwrap().lanes[0], Some(7));
    assert_eq!(pair.fine_codes(-1).unwrap().lanes[0], Some(6));
    // 350 MHz at 50 ohm, fraction -0.2 at 1 GSa/s: the binary32 value lies below -0.2, so a decimal tie of
    // 5.5 samples rounds down; one fs more rounds up.
    let mut single = settings(1, Ch1, G1, [Full, Limit20, Limit20, Limit20]);
    single.model = Model::Mho934;
    single.inputs[0].impedance = Impedance::FiftyOhm;
    let plan = NormalPlan::new(single, PairPhase::Unknown).unwrap();
    assert_eq!(plan.input(Ch1).first_pass.fine_fraction, -0.2);
    assert_eq!(plan.fine_codes(-800_000).unwrap().lanes[0], Some(5));
    assert_eq!(plan.fine_codes(-799_999).unwrap().lanes[0], Some(6));
    // At 1 MOhm the fraction is 0.1, whose binary32 value lies above: the decimal tie rounds up either way.
    single.inputs[0].impedance = Impedance::OneMegohm;
    let plan = NormalPlan::new(single, PairPhase::Unknown).unwrap();
    assert_eq!(plan.input(Ch1).first_pass.fine_fraction, 0.1);
    assert_eq!(plan.fine_codes(-100_000).unwrap().lanes[0], Some(7));
    assert_eq!(plan.fine_codes(-100_001).unwrap().lanes[0], Some(6));
}

#[test]
fn rate_boundaries_use_their_own_period() {
    // Special 500 MHz on a CH1+CH4 pair at 2 GSa/s: fraction 0.2, dt 500 ps.
    let mut request = settings(0b1001, Ch4, 2 * G1, [Full, Limit20, Limit20, Limit20]);
    request.inputs[0].scale_nv = 3_000_000_000;
    let plan = NormalPlan::new(request, PairPhase::First).unwrap();
    // CH1: (3.5 + 0.25 - 0.25 + 0.1) / 0.5 = 7.2; CH4: (3.5 - 0.25) / 0.5 = 6.5.
    assert_eq!(plan.fine_codes(0).unwrap().lanes, [Some(7), Some(7), None, None]);
    // One input at 4 GSa/s, 250 MHz at 1 MOhm: fraction 0.06, dt 250 ps; 6.56 samples.
    let plan = NormalPlan::new(settings(1, Ch1, 4 * G1, [Limit250; 4]), PairPhase::Unknown).unwrap();
    assert_eq!(plan.fine_codes(0).unwrap().lanes[0], Some(7));
    assert_eq!(plan.fine_codes(-62_500).unwrap().lanes[0], Some(6));
    // 500 MSa/s takes no filter term even for the same requests.
    let plan = NormalPlan::new(settings(1, Ch1, RATE_MAX, [Limit250; 4]), PairPhase::Unknown).unwrap();
    assert_eq!(
        plan.fine_codes(-1_000_000).unwrap(),
        FineCodes { lanes: [Some(7), None, None, None], legacy_truncated: Some(6) }
    );
}

#[test]
fn invalid_timing_is_refused() {
    let plan = NormalPlan::new(settings(1, Ch1, 300_000_000, [Limit20; 4]), PairPhase::Unknown).unwrap();
    assert_eq!(plan.fine_codes(0), Err(Error::SamplePeriod));
    let plan = NormalPlan::new(settings(0b0011, Ch2, G1, [Limit20; 4]), PairPhase::Unknown).unwrap();
    for post_fine in [1, -1_000_000, i64::MIN, i64::MAX] {
        assert_eq!(plan.fine_codes(post_fine), Err(Error::PostFine(post_fine)));
    }
    assert!(plan.fine_codes(-999_999).is_ok());
    for fraction in [f32::NAN, f32::INFINITY, f32::MAX] {
        assert_eq!(filtered_code(7_000_000, 1_000_000, fraction), None);
    }
    assert_eq!(dyadic(-0.0), Some((0, 0)));
    assert_eq!(dyadic(0.75), Some((3, 2)));
    assert_eq!(dyadic(-6.0), Some((-6, 0)));
    assert_eq!(dyadic(f32::from_bits(1)), Some((1, 149)));
    assert_eq!(filtered_code(7_000_000, 1_000_000, f32::from_bits(1)), None);
}
