// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::mho::calfiles;
use crate::mho::fir::{
    convolve,
    plan::{PairPhase, Settings as PlanSettings},
    selection::{InputSetting, Model},
    AdcSample, WaveformGain, TAPS,
};
use crate::mho::first_frame::RateCells;
use crate::mho::first_frame::{
    channel_book, tests::payloads, Coupling, Horizontal, Sweep, Vertical, Wpu, RATE_MAX, SCALE_NV, SINGLE_HIGH_RATE,
};
use AnalogChannel::{Ch1, Ch2, Ch3, Ch4};

const CHANNELS: [AnalogChannel; 4] = [Ch1, Ch2, Ch3, Ch4];
const SPECIAL: i64 = 2_750_000_000;
const ORDINARY: i64 = 500_000_000;
const US: i64 = 1_000_000_000;

/// The written words of the held readout's neutral bank conversion, as the FPGA's model gives them.
const NEUTRAL: WaveformGain = WaveformGain { gain_q10: 512, offset: 16_384 };

fn scale(ch: AnalogChannel) -> i64 {
    if ch == Ch1 {
        SPECIAL
    } else {
        ORDINARY
    }
}

fn band(ch: AnalogChannel) -> Band {
    if ch == Ch3 {
        Band::Limit20
    } else {
        Band::Full
    }
}

/// Settings of `mask` triggered by `source` on `model` at `rate`: CH1 on the special range, CH3 at 20 MHz, the rest
/// Full, all at 1 MOhm.
fn plan_settings(model: Model, mask: u32, source: AnalogChannel, rate: u64) -> PlanSettings {
    PlanSettings {
        model,
        shape: AcquisitionShape::from_mask(mask, source).unwrap(),
        processing: Processing::Normal,
        rate,
        inputs: std::array::from_fn(|i| InputSetting {
            input: CHANNELS[i],
            impedance: Impedance::OneMegohm,
            request: if band(CHANNELS[i]) == Band::Limit20 { Request::Limit20 } else { Request::Full },
            scale_nv: scale(CHANNELS[i]),
            hardware_code: Some(3),
        }),
        calibration_bypass: false,
    }
}

fn plan(model: Model, mask: u32, source: AnalogChannel) -> NormalPlan {
    NormalPlan::new(plan_settings(model, mask, source, SINGLE_HIGH_RATE), PairPhase::First).unwrap()
}

/// Each input's capture setting at its plan scale and band; offsets and couplings distinct per physical input.
fn setting(ch: AnalogChannel) -> Settings {
    let i = ch.index() as i64;
    let vertical = Vertical { scale_nv: scale(ch), coupling: Coupling::Dc, band: band(ch) };
    Settings { offset_nv: (i - 2) * 37_000_000, level_nv: 0, sweep: Sweep::Auto, vertical }
}

const PROBES: [f64; 4] = [1.0, 10.0, 0.5, 100.0];
/// Raw record gains, distinct per input: effective 1.0, 1.25, 1.5 (code 2) and 500 (near the cap).
const GAINS: [f64; 4] = [1.0, 1.25, 3.0, 1000.0];

/// Each physical input's calibration book, from one payload set whose records carry `gains`.
fn books(gains: [f64; 4]) -> [crate::mho::first_frame::Book; 4] {
    let mut p = payloads(SCALE_NV, Band::Full, [0, 1, 1, 1, 0, 3, 0]);
    let ladder = crate::dho::afe::scale_ladder();
    for ch in 0..4 {
        p[1].copy_within(96..128, 32 * ch);
        for bank in [0, 2, 3] {
            for slot in 0..ladder.len() {
                let from = calfiles::vertical_offset(bank, 3, slot).unwrap();
                let to = calfiles::vertical_offset(bank, ch, slot).unwrap();
                p[0].copy_within(from..from + 52, to);
                p[0][to + 40..to + 48].copy_from_slice(&gains[ch].to_le_bytes());
            }
        }
    }
    std::array::from_fn(|ch| channel_book(&p[0], &p[1], &p[2], &p[3], &p[4], 17, ch).unwrap())
}

/// Each physical input's checked calibration of its own setting.
fn cals(gains: [f64; 4]) -> [Cal; 4] {
    let books = books(gains);
    std::array::from_fn(|ch| books[ch].cal(&setting(CHANNELS[ch]).vertical).unwrap())
}

fn inputs(mask: u32, cals: &[Cal; 4]) -> [Option<PlannedInput<'_>>; 4] {
    std::array::from_fn(|i| (mask & CHANNELS[i].mask() != 0).then(|| (setting(CHANNELS[i]), PROBES[i], &cals[i])))
}

/// The uncompressed 1 GSa/s Normal view of one input at 10 us/div, its whole 100k record.
fn view_1g() -> View {
    let h = Horizontal { timebase_fs: 10 * US, depth: 100_000, delay_fs: 0 };
    let v = AcquisitionShape::Single(Ch4).view(&h, Processing::Normal, RateCells::HIGH).unwrap();
    assert_eq!((v.rate, v.compression), (SINGLE_HIGH_RATE, 1));
    v
}

/// The checked binding: `planned` for one input, the simulation seam for groups.
fn bind(plan: &NormalPlan, view: &View, inputs: [Option<PlannedInput>; 4]) -> Result<Conversion, Error> {
    if plan.settings().shape.lanes() == 1 {
        Conversion::planned(plan, view, inputs)
    } else {
        Conversion::planned_grouped_sim(plan, view, inputs)
    }
}

fn wpu(ch: AnalogChannel, cals: &[Cal; 4]) -> Wpu {
    let s = setting(ch);
    wpu_of(cals[ch.index()].record.gain, s.vertical.coupling, s.offset_nv, s.vertical.scale_nv)
}

/// The unity path's word for a split input's neutral word, from the written words: `32 G + O + floor(h G / (64 p))`
/// with `h` the neutral word less 32768, saturated; the floor by hand from truncating division.
fn reference(w: &Wpu, p: i64, word: u16) -> u16 {
    let (g, o) = (i64::from(w.gain_word), i64::from(w.offset_word as i32));
    let t = (i64::from(word) - 32_768) * g;
    let floor = if t < 0 && t % (64 * p) != 0 { t / (64 * p) - 1 } else { t / (64 * p) };
    (32 * g + o + floor).clamp(0, 65_535) as u16
}

/// Neutral words of each sampled lane, from ADC ramps and full-scale runs through the lane's own uploaded taps,
/// interleaved as the wire carries them.
fn wire(plan: &NormalPlan, points: usize) -> Vec<u16> {
    let shape = plan.settings().shape;
    let lanes = shape.lanes() as usize;
    let mut out = vec![0u16; lanes * points];
    for (lane, ch) in shape.active() {
        let adc = |n: usize| {
            let x = ((n * (37 + 11 * lane)) % 4096) as i16 - 2048;
            let code = if (n / 50).is_multiple_of(2) { x } else { 2047 - 4095 * ((n / 25) % 2) as i16 };
            AdcSample::from_code(code).unwrap()
        };
        let taps = plan.taps(ch, TapBasis::OosCandidate).unwrap().unwrap();
        for n in 0..points {
            out[n * lanes + lane] = NEUTRAL.word(convolve(&taps, &std::array::from_fn(|k| adc(n + TAPS - 1 - k))));
        }
    }
    out
}

/// The split design's tap numerator `p` of `ch` (taps at p/8 of unity), if its upload is split.
fn numerator(plan: &NormalPlan, ch: AnalogChannel, cals: &[Cal; 4]) -> Option<i64> {
    plan.split_readout(ch, &wpu(ch, cals))?;
    let design = plan.input(ch).second_pass?.candidate()?.design;
    Some(i64::from(design.scaling()?.numerator()))
}

/// What each split lane restores to: the reference words the input's own unity conversion would give.
fn restored(plan: &NormalPlan, wire: &[u16], cals: &[Cal; 4]) -> Vec<u16> {
    let shape = plan.settings().shape;
    let lanes = shape.lanes() as usize;
    let mut out = wire.to_vec();
    for (lane, ch) in shape.active() {
        let Some(p) = numerator(plan, ch, cals) else { continue };
        let w = wpu(ch, cals);
        for word in out.iter_mut().skip(lane).step_by(lanes) {
            *word = reference(&w, p, *word);
        }
    }
    out
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

fn direct(shape: AcquisitionShape, view: View) -> Conversion {
    Conversion::direct(shape, view, |ch| (setting(ch), PROBES[ch.index()]))
}

// Break it catches: the direct path no longer the decoding times the probe ratio, bit for bit, a lane taken
// from another input's slot (pair order, a sparse quad's empty slot), the limits off the output word's ends, or wire
// words that are not whole lane groups converted.
#[test]
fn direct_is_the_present_conversion_on_every_shape() {
    for mask in 1..16u32 {
        for source in CHANNELS.into_iter().filter(|ch| mask & ch.mask() != 0) {
            let shape = AcquisitionShape::from_mask(mask, source).unwrap();
            let c = direct(shape, view_1g());
            let lanes = shape.lanes() as usize;
            let wire: Vec<u16> = (0..lanes * 300).map(|i| (i * 7919 % 65_536) as u16).collect();
            for ch in CHANNELS {
                let Some(lane) = shape.wire_lane(ch) else {
                    assert_eq!(c.volts(ch, &wire), Err(Error::NotSampled(ch)));
                    assert_eq!((c.input(ch.index()), c.limits(ch)), (None, None));
                    continue;
                };
                let (s, probe) = (setting(ch), PROBES[ch.index()]);
                let codes: Vec<u16> = wire.iter().skip(lane).step_by(lanes).copied().collect();
                let (g, inc) = (ground(s.offset_nv, s.vertical.scale_nv), increment(s.vertical.scale_nv));
                let want: Vec<f32> = volts(&codes, g, inc).into_iter().map(|x| x * probe as f32).collect();
                assert_eq!(bits(&c.volts(ch, &wire).unwrap()), bits(&want), "{mask:#x} {ch:?}");
                let lim = volts(&[0, u16::MAX], g, inc);
                assert_eq!(c.limits(ch), Some((lim[0] * probe as f32, lim[1] * probe as f32)));
                assert_eq!(c.input(ch.index()), Some((s, probe)));
                let short = wire.len() - 1;
                assert_eq!(c.volts(ch, &wire[..short]).is_err(), lanes > 1, "{mask:#x} {ch:?}: a partial group");
            }
        }
    }
    let quad = direct(AcquisitionShape::from_mask(0b1101, Ch1).unwrap(), view_1g());
    assert_eq!(quad.volts(Ch1, &[32_768; 7]), Err(Error::Length(7)));
}

// Break it catches: a split lane read directly or restored twice, another lane's readout or bank words on it, a
// unity, adjacent-mean or unsampled input restored, or a trigger source moving a readout between inputs.
#[test]
fn split_lanes_restore_to_their_reference_words_and_others_stay_direct() {
    let cals = cals(GAINS);
    let mut cases = [0; 2];
    for model in [Model::Mho934, Model::Mho954] {
        for mask in [0b0001, 0b1000, 0b1001, 0b1101, 0b1111] {
            for source in CHANNELS.into_iter().filter(|ch| mask & ch.mask() != 0) {
                let plan = plan(model, mask, source);
                let shape = plan.settings().shape;
                let planned = bind(&plan, &view_1g(), inputs(mask, &cals)).unwrap();
                let direct = direct(shape, view_1g());
                let neutral = wire(&plan, 400);
                let reference = restored(&plan, &neutral, &cals);
                for (_, ch) in shape.active() {
                    let split = numerator(&plan, ch, &cals).is_some();
                    cases[usize::from(split)] += 1;
                    let got = planned.volts(ch, &neutral).unwrap();
                    assert_eq!(bits(&got), bits(&direct.volts(ch, &reference).unwrap()), "{model:?} {mask:#x} {ch:?}");
                    assert_eq!(split, got != direct.volts(ch, &neutral).unwrap(), "{model:?} {mask:#x} {ch:?}");
                    assert_eq!(planned.limits(ch), direct.limits(ch));
                }
                assert_eq!(planned.volts(Ch2, &neutral).is_err(), mask & Ch2.mask() == 0);
            }
        }
    }
    assert!(cases.iter().all(|&n| n > 0), "direct and split lanes: {cases:?}");
    // The sparse quad: CH1 special 500 MHz, CH3 the adjacent mean, CH4 unity 500 MHz; the empty slot is CH2's.
    let plan = plan(Model::Mho954, 0b1101, Ch3);
    assert_eq!(CHANNELS.map(|ch| numerator(&plan, ch, &cals)), [Some(6), None, None, None]);
}

// Break it catches: a word out of the design's reach restored to some value, a partial lane returned, or the
// refusal reaching another input's lane; saturation at either end of the output word taken for a refusal.
#[test]
fn an_unreadable_word_refuses_the_lane_and_saturation_is_kept() {
    let cals = cals(GAINS);
    let plan = plan(Model::Mho934, 0b1001, Ch4);
    let shape = plan.settings().shape;
    let c = bind(&plan, &view_1g(), inputs(0b1001, &cals)).unwrap();
    // CH1 (2.75 V on the special range) and CH4 both ordinary 350 MHz at 7/8; reach [-59008, 58994].
    let (low, high) = (NEUTRAL.word(-59_008), NEUTRAL.word(58_994));
    let lane = shape.wire_lane(Ch4).unwrap();
    // CH4's words: both ends of the reach, a negative fraction and the origin; CH1's lane holds the origin.
    let words = [low, high, 32_767, 32_768];
    let mut wire = [32_768u16; 8];
    for (k, &word) in words.iter().enumerate() {
        wire[2 * k + lane] = word;
    }
    let w = wpu(Ch4, &cals);
    let want = words.map(|word| reference(&w, 7, word));
    assert_eq!(want[..2], [0, 65_535], "CH4's gain saturates both ends");
    let mut reference_wire = wire;
    for (k, &word) in want.iter().enumerate() {
        reference_wire[2 * k + lane] = word;
    }
    let present = direct(shape, view_1g());
    assert_eq!(bits(&c.volts(Ch4, &wire).unwrap()), bits(&present.volts(Ch4, &reference_wire).unwrap()));
    for (k, bad) in [(0, low - 1), (2, high + 1), (1, 0), (3, u16::MAX)] {
        let mut wire = wire;
        wire[2 * k + lane] = bad;
        assert_eq!(c.volts(Ch4, &wire), Err(Error::Unreadable(Ch4, k)), "{bad}");
        assert!(c.volts(Ch1, &wire).is_ok(), "CH1's lane is its own");
    }
}

// Break it catches: a held readout bound to a view it does not describe (Peak, another rate, compressed, not the
// shape's), a grouped plan bound to a real view through `planned`, or a conversion used with another capture.
#[test]
fn a_plan_binds_only_its_own_view() {
    let cals = cals(GAINS);
    let single = plan(Model::Mho934, 0b1000, Ch4);
    let ok = Conversion::planned(&single, &view_1g(), inputs(0b1000, &cals)).unwrap();
    let shape = AcquisitionShape::Single(Ch4);
    let peak = shape.view(&crate::mho::first_frame::FIRST_HORIZONTAL, Processing::Peak, RateCells::HIGH).unwrap();
    let slow = shape.view(&crate::mho::first_frame::FIRST_HORIZONTAL, Processing::Normal, RateCells::HIGH).unwrap();
    let deep = Horizontal { timebase_fs: 1000 * US, depth: 10_000_000, delay_fs: 0 };
    let compressed = shape.view(&deep, Processing::Normal, RateCells::HIGH).unwrap();
    assert_eq!((compressed.rate, compressed.compression > 1), (SINGLE_HIGH_RATE, true));
    let other = AcquisitionShape::Single(Ch1).view(&view_1g().h, Processing::Normal, RateCells::HIGH).unwrap();
    for (v, why) in [(peak, "Peak"), (slow, "another rate"), (compressed, "compressed")] {
        assert_eq!(Conversion::planned(&single, &v, inputs(0b1000, &cals)), Err(Error::View), "{why}");
        assert_eq!(ok.check(shape, &v), Err(Error::Stale), "{why}");
    }
    assert_eq!(other, view_1g(), "a single input's view does not name the input");
    assert_eq!(ok.check(shape, &view_1g()), Ok(()));
    assert_eq!(ok.check(shape.with_trigger(Ch4).unwrap(), &view_1g()), Ok(()));
    let pair = plan(Model::Mho934, 0b1001, Ch4);
    assert_eq!(Conversion::planned(&pair, &view_1g(), inputs(0b1001, &cals)), Err(Error::View), "no grouped 1 GSa/s");
    assert!(Conversion::planned_grouped_sim(&pair, &view_1g(), inputs(0b1001, &cals)).is_ok());
    for v in [peak, slow, compressed] {
        assert_eq!(Conversion::planned_grouped_sim(&pair, &v, inputs(0b1001, &cals)), Err(Error::View));
    }
    let c = Conversion::planned_grouped_sim(&pair, &view_1g(), inputs(0b1001, &cals)).unwrap();
    let ch1 = pair.settings().shape.with_trigger(Ch1).unwrap();
    assert_eq!(c.check(ch1, &view_1g()), Err(Error::Stale), "another trigger source");
    // A plan without uploads (500 MSa/s) still needs its own rate and Normal view, but takes a compressed one.
    let mut bypass = plan_settings(Model::Mho934, 0b1000, Ch4, RATE_MAX);
    let h = Horizontal { timebase_fs: 2000 * US, depth: 10_000_000, delay_fs: 0 };
    let low = shape.view(&h, Processing::Normal, RateCells::HIGH).unwrap();
    assert_eq!((low.rate, low.compression > 1), (RATE_MAX, true));
    let bypass_plan = NormalPlan::new(bypass, PairPhase::First).unwrap();
    let c = Conversion::planned(&bypass_plan, &low, inputs(0b1000, &cals)).unwrap();
    assert_eq!(c, direct(shape, low), "no split: the present conversion");
    assert_eq!(Conversion::planned(&bypass_plan, &view_1g(), inputs(0b1000, &cals)), Err(Error::View));
    bypass.calibration_bypass = true;
    let calibrating = NormalPlan::new(bypass, PairPhase::First).unwrap();
    assert_eq!(Conversion::planned(&calibrating, &low, inputs(0b1000, &cals)), Err(Error::CalibrationBypass));
}

// Break it catches: an upload without an OOS design or taps read directly (a 50 Ohm profile at 1 GSa/s, a 2 GSa/s
// profile, either on a sampled input or beside the adjacent mean), or a 50 Ohm input bound, sampled or only uploaded
// (an inactive input's bank in a sparse quad).
#[test]
fn every_upload_needs_its_oos_design() {
    let cals = cals(GAINS);
    let mut fifty = plan_settings(Model::Mho934, 0b0001, Ch1, SINGLE_HIGH_RATE);
    fifty.inputs[0].impedance = Impedance::FiftyOhm;
    let fifty = NormalPlan::new(fifty, PairPhase::First).unwrap();
    assert_eq!(fifty.input(Ch1).second_pass.map(|p| p.id()), Some(38));
    assert_eq!(Conversion::planned(&fifty, &view_1g(), inputs(0b0001, &cals)), Err(Error::Impedance(Ch1)));
    let two = NormalPlan::new(plan_settings(Model::Mho934, 0b1000, Ch4, 2 * SINGLE_HIGH_RATE), PairPhase::First);
    let two = two.unwrap();
    assert_eq!(two.input(Ch4).second_pass.map(|p| p.id()), Some(24));
    assert_eq!(two.split_readout(Ch4, &wpu(Ch4, &cals)), None, "no candidate, no readout");
    assert_eq!(bind(&two, &view_1g(), inputs(0b1000, &cals)), Err(Error::MissingCandidate(Ch4)));
    // CH2 is not sampled, but its bank is uploaded: at 50 Ohm nothing binds.
    let mut sparse = plan_settings(Model::Mho934, 0b1101, Ch4, SINGLE_HIGH_RATE);
    sparse.inputs[1].impedance = Impedance::FiftyOhm;
    let sparse = NormalPlan::new(sparse, PairPhase::First).unwrap();
    assert!(matches!(sparse.actions()[1], Action::Upload { .. }));
    assert_eq!(bind(&sparse, &view_1g(), inputs(0b1101, &cals)), Err(Error::Impedance(Ch2)));
    // A 2 GSa/s pair: CH1 at 20 MHz takes the adjacent mean, CH4's profile has no OOS design.
    let mut pair = plan_settings(Model::Mho934, 0b1001, Ch4, 2 * SINGLE_HIGH_RATE);
    pair.inputs[0].request = Request::Limit20;
    let pair = NormalPlan::new(pair, PairPhase::First).unwrap();
    assert!(pair.taps(Ch1, TapBasis::OosCandidate).unwrap().is_some());
    assert_eq!(pair.input(Ch4).second_pass.map(|p| p.id()), Some(24));
    assert_eq!(bind(&pair, &view_1g(), inputs(0b1001, &cals)), Err(Error::MissingCandidate(Ch4)));
}

// Break it catches: a sampled input bound without its setting, off the grid, to another scale or band, with a probe
// ratio that cannot scale volts, or with a calibration of another input, scale or band, or an impossible gain.
#[test]
fn every_sampled_input_brings_its_own_checked_calibration() {
    let good = cals(GAINS);
    let plan = plan(Model::Mho934, 0b1101, Ch1);
    let v = view_1g();
    assert!(bind(&plan, &v, inputs(0b1101, &good)).is_ok());
    for ch in [Ch1, Ch3, Ch4] {
        let i = ch.index();
        let mut missing = inputs(0b1101, &good);
        missing[i] = None;
        assert_eq!(bind(&plan, &v, missing), Err(Error::MissingInput(ch)));
        for probe in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut bad = inputs(0b1101, &good);
            bad[i] = bad[i].map(|(s, _, c)| (s, probe, c));
            assert_eq!(bind(&plan, &v, bad), Err(Error::Probe(ch)), "{probe}");
        }
        let mut swapped = inputs(0b1101, &good);
        swapped[i] = swapped[i].map(|(s, p, _)| (s, p, &good[(i + 1) % 4]));
        assert_eq!(bind(&plan, &v, swapped), Err(Error::Calibration(ch)), "another input's calibration");
        let mut scaled = inputs(0b1101, &good);
        scaled[i] = scaled[i].map(|(mut s, p, c)| {
            s.vertical.scale_nv = 200_000_000;
            (s, p, c)
        });
        assert_eq!(bind(&plan, &v, scaled), Err(Error::Setting(ch)));
    }
    let mut limited = inputs(0b1101, &good);
    limited[0] = limited[0].map(|(mut s, p, c)| {
        s.vertical.band = Band::Limit20;
        (s, p, c)
    });
    assert_eq!(bind(&plan, &v, limited), Err(Error::Setting(Ch1)));
    // CH4's calibration of the 20 MHz bank for its Full setting.
    let p = payloads(SCALE_NV, Band::Full, [0, 1, 1, 1, 0, 3, 0]);
    let book = channel_book(&p[0], &p[1], &p[2], &p[3], &p[4], 17, 3).unwrap();
    let narrow = book.cal(&Vertical { band: Band::Limit20, ..setting(Ch4).vertical }).unwrap();
    let mut wrong = inputs(0b1101, &good);
    wrong[3] = wrong[3].map(|(s, p, _)| (s, p, &narrow));
    assert_eq!(bind(&plan, &v, wrong), Err(Error::Calibration(Ch4)));
    // A gain beyond the waveform cap has a calibration for GND only: refused for DC, taken by GND (waveform gain 0).
    let books = books([1.0, 1.25, 3.0, 2000.0]);
    let gnd = Vertical { coupling: Coupling::Gnd, ..setting(Ch4).vertical };
    assert!(books[3].cal(&setting(Ch4).vertical).is_err());
    let grounded_cal = books[3].cal(&gnd).unwrap();
    let mut on_dc = inputs(0b1101, &good);
    on_dc[3] = on_dc[3].map(|(s, p, _)| (s, p, &grounded_cal));
    assert_eq!(bind(&plan, &v, on_dc), Err(Error::Calibration(Ch4)));
    let mut grounded = on_dc;
    grounded[3] = grounded[3].map(|(mut s, p, c)| {
        s.vertical.coupling = Coupling::Gnd;
        (s, p, c)
    });
    assert!(bind(&plan, &v, grounded).is_ok());
    // An off-grid scale has no calibration; the plan and the setting both at it are still refused.
    let mut off = plan_settings(Model::Mho934, 0b1000, Ch4, SINGLE_HIGH_RATE);
    off.inputs[3].scale_nv = 500_000_001;
    let off = NormalPlan::new(off, PairPhase::First).unwrap();
    let mut at = inputs(0b1000, &good);
    at[3] = at[3].map(|(mut s, p, c)| {
        s.vertical.scale_nv = 500_000_001;
        (s, p, c)
    });
    assert_eq!(Conversion::planned(&off, &v, at), Err(Error::Setting(Ch4)));
}
