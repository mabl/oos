// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::mho::fir::{design::Design, readout::SplitReadout, support::Support};
use AnalogChannel::{Ch1, Ch2, Ch3, Ch4};
use Request::{Full, Limit20, Limit200, Limit250};

pub(super) const CHANNELS: [AnalogChannel; 4] = [Ch1, Ch2, Ch3, Ch4];
pub(super) const G1: u64 = SINGLE_HIGH_RATE;

pub(super) fn settings(mask: u32, source: AnalogChannel, rate: u64, requests: [Request; 4]) -> Settings {
    Settings {
        model: Model::Mho984,
        shape: AcquisitionShape::from_mask(mask, source).unwrap(),
        processing: Processing::Normal,
        rate,
        inputs: std::array::from_fn(|i| InputSetting {
            input: CHANNELS[i],
            impedance: Impedance::OneMegohm,
            request: requests[i],
            scale_nv: 500_000_000,
            hardware_code: Some(3),
        }),
        calibration_bypass: false,
    }
}

fn ids(plan: &NormalPlan) -> [Option<u8>; 4] {
    CHANNELS.map(|ch| plan.input(ch).second_pass.map(Profile::id))
}

#[test]
fn all_masks_and_sources_keep_settings_and_use_physical_order() {
    for mask in 1..16 {
        for ch in CHANNELS {
            if mask & ch.mask() == 0 {
                assert!(AcquisitionShape::from_mask(mask, ch).is_err());
                continue;
            }
            let requests = [Full, Limit20, Full, Limit20];
            let low = settings(mask, ch, RATE_MAX, requests);
            let plan = NormalPlan::new(low, PairPhase::Unknown).unwrap();
            assert_eq!(plan.settings(), &low);
            assert_eq!(plan.settings().shape.trigger(), ch);
            assert_eq!(plan.bank_owners(), [None; 4]);
            assert_eq!(plan.next_pair_phase(), PairPhase::Unknown);
            assert_eq!(ids(&plan), [None; 4]);
            assert!(plan.fits_own_fir_envelope());

            let high = settings(mask, ch, G1, [Limit250, Full, Limit250, Full]);
            let plan = NormalPlan::new(high, PairPhase::First).unwrap();
            assert_eq!(plan.settings(), &high);
            assert!(!plan.fits_own_fir_envelope());
            assert_eq!(plan.next_pair_phase(), PairPhase::First);
            assert_eq!(ids(&plan), [Some(31), Some(43), Some(31), Some(43)]);
            assert_eq!(plan.final_control(), Control::Enabled);
            let ordered: Vec<_> = CHANNELS.into_iter().filter(|input| input.mask() & mask != 0).collect();
            let expected = match ordered.as_slice() {
                [a] => [*a; 4],
                [a, b] => [*a, *a, *b, *b],
                _ => CHANNELS,
            };
            assert_eq!(plan.bank_owners(), expected.map(Some));
            check_trace(&plan, TapBasis::OosCandidate);

            // Wider rates have no OOS candidates yet: the first upload refuses the whole trace.
            for rate in [2 * G1, 4 * G1] {
                let fast = settings(mask, ch, rate, [Limit250, Full, Limit250, Full]);
                if rate > fast.shape.lane_mode().max_rate() {
                    assert_eq!(NormalPlan::new(fast, PairPhase::First), Err(Error::Reference(Ch1, Hold::LaneLayout)));
                    continue;
                }
                let plan = NormalPlan::new(fast, PairPhase::First).unwrap();
                let first = plan.input(ordered[0]).second_pass.unwrap();
                assert_eq!(
                    plan.simulate(TapBasis::OosCandidate),
                    Err(Error::MissingTaps(first, TapBasis::OosCandidate))
                );
            }
        }
    }
}

// Break it catches: a two-input model planned with CH3 or CH4 in its mask, a four-input model refused, the check made
// per input so that a two-input model's inactive CH3 and CH4 settings refuse its plan.
#[test]
fn every_mask_and_source_fits_the_models_inputs() {
    let models =
        [Model::Mho934, Model::Mho954, Model::Mho982, Model::Mho984, Model::Mho994, Model::Mho98, Model::Mho984D];
    for model in models {
        let inputs = model.profile().channels;
        let mut admitted = 0;
        for mask in 1..16u32 {
            for source in CHANNELS.into_iter().filter(|ch| mask & ch.mask() != 0) {
                let request = Settings { model, ..settings(mask, source, RATE_MAX, [Full; 4]) };
                let fits = mask >> inputs == 0;
                match NormalPlan::new(request, PairPhase::Unknown) {
                    Ok(plan) => {
                        assert!(fits, "{model:?} {mask:#x} {source:?}");
                        assert_eq!(plan.settings(), &request);
                        admitted += 1;
                    }
                    Err(e) => {
                        let absent = CHANNELS.into_iter().find(|ch| mask & ch.mask() != 0 && ch.index() >= inputs);
                        assert_eq!((fits, Some(e)), (false, absent.map(Error::ModelInputs)), "{model:?} {mask:#x}");
                    }
                }
            }
        }
        assert_eq!(admitted, if inputs == 2 { 4 } else { 32 }, "{model:?}");
    }
}

fn check_trace(plan: &NormalPlan, basis: TapBasis) {
    let trace = plan.simulate(basis).unwrap();
    if basis == TapBasis::OosCandidate {
        crate::mho::first_frame::fir::check_writes(&trace);
    }
    let mut trace = trace.into_iter();
    for (input, action) in CHANNELS.into_iter().zip(plan.actions()) {
        match action {
            Action::Bypass => {
                assert_eq!(trace.next(), Some(Event::Control(Control::Bypass)));
                assert_eq!(trace.next(), Some(Event::OutputCount64));
            }
            Action::MaskedOut => assert_eq!(plan.taps(input, basis), Ok(None)),
            Action::Upload { banks, .. } => {
                assert_eq!(trace.next(), Some(Event::Control(Control::Load)));
                assert_eq!(trace.next(), Some(Event::OutputCount64));
                let taps = plan.taps(input, basis).unwrap().unwrap();
                for bank in banks.clone() {
                    for index in 0..64 {
                        let source = match plan.settings.shape.lane_mode() {
                            LaneMode::Single => (index * 4 + bank) & 63,
                            LaneMode::Pair => (index * 2 + (bank & 1)) & 63,
                            LaneMode::Quad => index,
                        };
                        assert_eq!(trace.next(), Some(Event::Coefficient { bank, index, value: taps[source] }));
                    }
                }
                assert_eq!(trace.next(), Some(Event::Control(Control::Enabled)));
                assert_eq!(trace.next(), Some(Event::OutputCount64));
            }
        }
    }
    assert_eq!(trace.next(), Some(Event::OutputCount64));
    assert_eq!(trace.next(), None);
}

#[test]
fn both_passes_keep_inactive_requests_and_limits() {
    let reqs = [Limit20, Full, Limit20, Limit20];
    for (mask, ids_expected, owners, enabled) in [
        (0b0001, [None, Some(43), None, None], [None; 4], Control::Bypass),
        (0b0101, [None, Some(43), None, None], [None; 4], Control::Bypass),
        (
            0b0011,
            [Some(47), Some(43), Some(47), Some(47)],
            [Some(Ch1), Some(Ch1), Some(Ch2), Some(Ch2)],
            Control::Enabled,
        ),
        (0b1101, [Some(47), Some(43), Some(47), Some(47)], CHANNELS.map(Some), Control::Enabled),
    ] {
        let plan = NormalPlan::new(settings(mask, Ch1, G1, reqs), PairPhase::First).unwrap();
        assert_eq!(CHANNELS.map(|ch| plan.input(ch).first_pass.profile.map(Profile::id)), [None, Some(43), None, None]);
        assert_eq!(ids(&plan), ids_expected);
        assert_eq!(plan.bank_owners(), owners);
        assert_eq!(plan.final_control(), enabled);
        assert_eq!(plan.input(Ch1).selection.effective, Effective::Mhz20);
        assert_eq!(plan.input(Ch1).selection.bank, 0);
        assert_eq!(plan.input(Ch1).first_pass.fine_fraction, 0.0);
        assert_eq!(plan.input(Ch2).selection.bank, 3);
        assert!(!plan.fits_own_fir_envelope());
        check_trace(&plan, TapBasis::OosCandidate);
    }
}

#[test]
fn counter_history_is_not_inferred_from_mask_or_bypass() {
    let pair = settings(0b1001, Ch4, 2 * G1, [Full, Limit20, Limit20, Limit20]);
    let mut pair = pair;
    pair.inputs[0].scale_nv = 3_000_000_000;
    for phase in [PairPhase::Unknown, PairPhase::Second] {
        assert_eq!(NormalPlan::new(pair, phase), Err(Error::PairPhase(phase)));
    }
    let plan = NormalPlan::new(pair, PairPhase::First).unwrap();
    assert_eq!(ids(&plan), [Some(35), Some(47), Some(47), Some(47)]);
    assert_eq!(plan.input(Ch1).first_pass.fine_fraction, 0.2);
    assert_eq!(plan.next_pair_phase(), PairPhase::First);
    assert_eq!(plan.actions()[1..3], [Action::MaskedOut, Action::MaskedOut]);
    check_trace(&plan, TapBasis::StockCompatible);
    assert!(matches!(plan.simulate(TapBasis::OosCandidate), Err(Error::MissingTaps(_, TapBasis::OosCandidate))));

    pair.calibration_bypass = true;
    let bypass = NormalPlan::new(pair, PairPhase::Second).unwrap();
    assert_eq!(ids(&bypass), ids(&plan));
    assert_eq!(bypass.actions(), &[const { Action::Bypass }; 4]);
    assert_eq!(bypass.next_pair_phase(), PairPhase::Second);
    assert_eq!(bypass.bank_owners(), [None; 4]);
    check_trace(&bypass, TapBasis::StockCompatible);

    let single = settings(2, Ch2, G1, [Full, Limit20, Limit20, Limit20]);
    let plan = NormalPlan::new(single, PairPhase::Unknown).unwrap();
    assert_eq!(plan.actions()[0], Action::MaskedOut);
    assert_eq!(plan.next_pair_phase(), PairPhase::First);
    assert_eq!(plan.final_control(), Control::Bypass);
}

#[test]
fn filtered_quad_restarts_pair_phase_even_when_it_was_unknown() {
    let quad = settings(0b1101, Ch4, G1, [Limit20, Full, Limit20, Limit20]);
    for phase in [PairPhase::Unknown, PairPhase::Second] {
        let plan = NormalPlan::new(quad, phase).unwrap();
        assert_eq!(plan.final_control(), Control::Enabled);
        assert_eq!(plan.next_pair_phase(), PairPhase::First);
        assert_eq!(plan.bank_owners(), CHANNELS.map(Some));
        check_trace(&plan, TapBasis::OosCandidate);
    }
}

#[test]
fn inactive_pair_bypass_preserves_the_next_bank_group() {
    let mut pair = settings(0b1001, Ch4, 2 * G1, [Full, Limit200, Limit20, Limit20]);
    pair.inputs[0].scale_nv = 3_000_000_000;
    let plan = NormalPlan::new(pair, PairPhase::First).unwrap();
    assert_eq!(ids(&plan), [Some(35), None, Some(47), Some(47)]);
    assert_eq!(plan.actions()[1..3], [Action::Bypass, Action::MaskedOut]);
    assert_eq!(plan.bank_owners(), [Some(Ch1), Some(Ch1), Some(Ch4), Some(Ch4)]);
    assert_eq!(plan.final_control(), Control::Enabled);
    assert_eq!(plan.next_pair_phase(), PairPhase::First);
    check_trace(&plan, TapBasis::StockCompatible);
}

#[test]
fn refuses_global_bypass_and_stale_banks() {
    for (mask, requests, error) in [
        (0b0001, [Full, Limit20, Limit20, Limit200], Error::InconsistentEnable),
        (0b1001, [Full, Limit20, Limit20, Limit200], Error::InconsistentEnable),
        (0b1001, [Limit200, Limit20, Limit20, Full], Error::StaleBank(Ch1)),
        (0b1110, [Limit200, Full, Limit20, Limit20], Error::StaleBank(Ch1)),
    ] {
        let settings = self::settings(mask, if mask & 1 != 0 { Ch1 } else { Ch4 }, G1, requests);
        assert_eq!(NormalPlan::new(settings, PairPhase::First), Err(error));
    }
}

#[test]
fn admits_no_new_requests_even_when_the_reference_is_known() {
    let mut base = settings(0b1000, Ch4, G1, [Limit20; 4]);
    let plan = NormalPlan::new(base, PairPhase::Unknown).unwrap();
    assert!(plan.fits_own_fir_envelope());
    assert_eq!(plan.next_pair_phase(), PairPhase::Unknown);
    for rate in [G1, 2 * G1, 4 * G1] {
        let mut low_z = base;
        low_z.rate = rate;
        low_z.inputs[0].impedance = Impedance::FiftyOhm;
        assert!(!NormalPlan::new(low_z, PairPhase::Unknown).unwrap().fits_own_fir_envelope());
        if rate > G1 {
            let mut bypass = base;
            bypass.rate = rate;
            assert!(!NormalPlan::new(bypass, PairPhase::Unknown).unwrap().fits_own_fir_envelope());
        }
    }
    for mask in [0b1001, 0b1101, 0b1111] {
        let grouped = settings(mask, Ch4, G1, [Limit20; 4]);
        assert!(!NormalPlan::new(grouped, PairPhase::Unknown).unwrap().fits_own_fir_envelope());
    }
    base.inputs[0].request = Full;
    base.inputs[0].scale_nv = 100_000;
    assert!(!NormalPlan::new(base, PairPhase::Unknown).unwrap().fits_own_fir_envelope());
}

#[test]
fn rejects_unknown_or_inconsistent_requests_before_simulation() {
    let base = settings(1, Ch1, G1, [Full; 4]);
    let cases = [
        (Settings { processing: Processing::Peak, ..base }, Error::NotNormal),
        (Settings { rate: 0, ..base }, Error::Reference(Ch1, Hold::RateNotCovered)),
        (Settings { rate: 750_000_000, ..base }, Error::Reference(Ch1, Hold::RateNotCovered)),
        (Settings { rate: 8 * G1, ..base }, Error::Reference(Ch1, Hold::LaneLayout)),
    ];
    for (request, why) in cases {
        assert_eq!(NormalPlan::new(request, PairPhase::First), Err(why));
    }
    let mut invalid = base;
    invalid.inputs.swap(0, 3);
    assert_eq!(NormalPlan::new(invalid, PairPhase::First), Err(Error::InputOrder(Ch1)));
    invalid = base;
    invalid.inputs[3].scale_nv = 0;
    assert_eq!(NormalPlan::new(invalid, PairPhase::First), Err(Error::InvalidScale(Ch4)));
    invalid = base;
    invalid.inputs[3].hardware_code = Some(4);
    assert_eq!(NormalPlan::new(invalid, PairPhase::First), Err(Error::InconsistentBoardCode));
    invalid.inputs = base.inputs.map(|i| InputSetting { hardware_code: None, scale_nv: 2_750_000_000, ..i });
    invalid.shape = AcquisitionShape::Single(Ch4);
    assert_eq!(NormalPlan::new(invalid, PairPhase::First), Err(Error::Reference(Ch1, Hold::UnknownHardware)));
}

#[test]
fn distinguishes_constructed_references_from_actual_design_support() {
    let mut request = settings(1, Ch1, G1, [Full, Limit20, Limit20, Limit20]);
    request.model = Model::Mho934;
    request.inputs[0].scale_nv = 2_750_000_000;
    let plan = NormalPlan::new(request, PairPhase::Unknown).unwrap();
    let profile = plan.input(Ch1).second_pass.unwrap();
    assert_eq!(profile.id(), 40);
    let candidate = profile.candidate().unwrap();
    assert_eq!(candidate.design, Design::Full350);
    assert!(candidate.ordinary_on_special_range);
    assert!(plan.input(Ch1).selection.ordinary_on_special_range);
    assert_eq!(plan.input(Ch1).first_pass.fine_fraction, 0.1);
    assert!(!plan.fits_own_fir_envelope());
    assert_ne!(plan.taps(Ch1, TapBasis::StockCompatible), plan.taps(Ch1, TapBasis::OosCandidate));
    let words = plan.taps(Ch1, TapBasis::OosCandidate).unwrap().unwrap();
    assert_eq!(Support::from_taps(&words).unwrap().interior(10_000), Some(16..9982));
    check_trace(&plan, TapBasis::StockCompatible);
    check_trace(&plan, TapBasis::OosCandidate);
}

// Break it catches: a readout for a unity, adjacent-mean, bypassed or unsampled input, or one lane's words on another.
// The caller passes each channel's own `Wpu`; the plan cannot check that it does.
#[test]
fn split_readouts_follow_each_sampled_inputs_candidate() {
    let words = CHANNELS.map(|ch| range::wpu(1.0 + 0.25 * ch.index() as f64));
    let expect = |plan: &NormalPlan, split: [Option<Design>; 4]| {
        for (ch, design) in CHANNELS.into_iter().zip(split) {
            let expected = design.map(|d| SplitReadout::new(d, &words[ch.index()]).unwrap());
            assert_eq!(plan.split_readout(ch, &words[ch.index()]), expected, "{ch:?} {:?}", plan.settings().shape);
        }
    };
    // Every mask and source, standalone inputs included: ordinary 350 MHz only where a sampled input asks for Full.
    for requests in [[Full, Limit250, Full, Limit20], [Limit20, Full, Limit250, Full]] {
        for mask in 1..16 {
            for source in CHANNELS.into_iter().filter(|ch| mask & ch.mask() != 0) {
                let mut request = settings(mask, source, G1, requests);
                request.model = Model::Mho934;
                let plan = NormalPlan::new(request, PairPhase::First).unwrap();
                expect(
                    &plan,
                    CHANNELS
                        .map(|ch| (mask & ch.mask() != 0 && requests[ch.index()] == Full).then_some(Design::Full350)),
                );
                for bypass in [Settings { rate: RATE_MAX, ..request }, Settings { calibration_bypass: true, ..request }]
                {
                    let plan = NormalPlan::new(bypass, PairPhase::First).unwrap();
                    assert_eq!(plan.final_control(), Control::Bypass);
                    expect(&plan, [None; 4]);
                }
                let limited = settings(mask, source, G1, [Limit20; 4]);
                expect(&NormalPlan::new(limited, PairPhase::First).unwrap(), [None; 4]);
            }
        }
    }
    assert_ne!(SplitReadout::new(Design::Full350, &words[0]), SplitReadout::new(Design::Full350, &words[3]));

    // CH1 special 500 MHz, inactive CH2 ordinary 500 MHz with an uploaded bank, CH3 adjacent mean, CH4 Full.
    let mut quad = settings(0b1101, Ch4, G1, [Full, Full, Limit20, Full]);
    quad.model = Model::Mho954;
    quad.inputs[0].scale_nv = 2_750_000_000;
    let plan = NormalPlan::new(quad, PairPhase::Unknown).unwrap();
    assert_eq!(ids(&plan), [Some(44), Some(43), Some(47), Some(43)]);
    expect(&plan, [Some(Design::Special500), None, None, None]);
    quad.model = Model::Mho934;
    let plan = NormalPlan::new(quad, PairPhase::Unknown).unwrap();
    assert_eq!(ids(&plan), [Some(40), Some(39), Some(47), Some(39)]);
    assert!(matches!(plan.actions()[1], Action::Upload { .. }));
    expect(&plan, [Some(Design::Full350), None, None, Some(Design::Full350)]);
    let single = Settings { shape: AcquisitionShape::Single(Ch1), model: Model::Mho954, ..quad };
    expect(&NormalPlan::new(single, PairPhase::Unknown).unwrap(), [Some(Design::Special500), None, None, None]);
}

#[test]
fn missing_reference_taps_refuse_the_whole_simulation() {
    let mut pair = settings(0b1001, Ch4, 2 * G1, [Full, Limit20, Limit20, Limit250]);
    pair.inputs[0].scale_nv = 3_000_000_000;
    let plan = NormalPlan::new(pair, PairPhase::First).unwrap();
    assert_eq!(ids(&plan), [Some(35), Some(47), Some(47), Some(16)]);
    assert!(matches!(plan.actions()[0], Action::Upload { .. }));
    assert!(plan.taps(Ch1, TapBasis::StockCompatible).unwrap().is_some());
    let missing = plan.input(Ch4).second_pass.unwrap();
    assert_eq!(plan.simulate(TapBasis::StockCompatible), Err(Error::MissingTaps(missing, TapBasis::StockCompatible)));
}

#[test]
fn shared_reference_ids_keep_bandwidth_specific_fine_fractions() {
    let mut request = settings(1, Ch1, G1, [Full, Limit20, Limit20, Limit20]);
    request.inputs[0].impedance = Impedance::FiftyOhm;
    for (rate, expected_id, fractions) in [(2 * G1, 42, [0.38, 0.36]), (G1, 46, [0.0, 0.055])] {
        request.rate = rate;
        for (model, expected) in [Model::Mho984, Model::Mho98].into_iter().zip(fractions) {
            request.model = model;
            let plan = NormalPlan::new(request, PairPhase::Unknown).unwrap();
            let band = plan.input(Ch1).first_pass;
            assert_eq!(band.profile.unwrap().id(), expected_id);
            assert_eq!(band.fine_fraction, expected);
        }
    }
}

#[test]
fn settled_reference_routes_each_impedance_and_rate() {
    for (model, band, impedance, scale, ids) in [
        (Model::Mho984, Limit250, Impedance::OneMegohm, 500_000_000, [9, 16, 31]),
        (Model::Mho984, Limit250, Impedance::FiftyOhm, 500_000_000, [8, 15, 30]),
        (Model::Mho934, Full, Impedance::OneMegohm, 500_000_000, [12, 24, 39]),
        (Model::Mho934, Full, Impedance::OneMegohm, 2_750_000_000, [13, 25, 40]),
        (Model::Mho934, Full, Impedance::FiftyOhm, 2_750_000_000, [11, 23, 38]),
        (Model::Mho954, Full, Impedance::OneMegohm, 500_000_000, [19, 34, 43]),
        (Model::Mho954, Full, Impedance::OneMegohm, 2_750_000_000, [20, 35, 44]),
        (Model::Mho954, Full, Impedance::FiftyOhm, 2_750_000_000, [18, 33, 45]),
        (Model::Mho984, Full, Impedance::FiftyOhm, 2_750_000_000, [27, 42, 46]),
        (Model::Mho98, Full, Impedance::FiftyOhm, 2_750_000_000, [29, 42, 46]),
    ] {
        for (rate, expected) in [4 * G1, 2 * G1, G1].into_iter().zip(ids) {
            let mut request = settings(1, Ch1, rate, [band, Limit20, Limit20, Limit20]);
            request.model = model;
            request.inputs[0].impedance = impedance;
            request.inputs[0].scale_nv = scale;
            let plan = NormalPlan::new(request, PairPhase::Unknown).unwrap();
            assert_eq!(plan.input(Ch1).first_pass.profile.unwrap().id(), expected);
            assert_eq!(plan.final_control(), Control::Enabled);
            assert!(!plan.fits_own_fir_envelope());
        }
    }
}
