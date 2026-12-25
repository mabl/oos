// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

#[test]
fn legacy_setup_indices_keep_their_depths() {
    use crate::model::mdepths;
    use crate::store::{parse_setup, setup_text};

    for (index, points) in
        [0, 1000, 10_000, 100_000, 1_000_000, 10_000_000, 25_000_000, 50_000_000, 100_000_000].into_iter().enumerate()
    {
        let m = parse_setup(&format!("mdepth = {index}\n")).unwrap();
        assert_eq!(mdepths()[m.mdepth].1, points);
        assert_eq!(parse_setup(&setup_text(&m)).unwrap().mdepth, index);
    }
    assert!(!mdepths().iter().any(|d| d.1 == 5_000_000));
}

#[test]
fn remote_five_million_writes_leave_the_requested_depth_alone() {
    let out = Default::default();
    let mut s = super::super::remote_holds::running(&out, 1, 0, 500e-6, 10_000_000);
    for arg in ["5M", "5000000"] {
        let line = format!(":ACQ:MDEP {arg};:SYST:ERR?");
        let reply = s.scpi.exec_line(&mut s.ui, &s.cv, &line);
        assert!(reply.starts_with(b"-224,"), "{reply:?}");
        assert_eq!(Settings::read(&s.ui.requested(), 0.).depth, 10_000_000);
    }
}

#[test]
fn a_five_million_limit_does_not_add_a_selector_or_change_calibration() {
    for (mask, source, start) in window::layouts() {
        let mut o = native_record::owner(mask);
        varied_book(&mut o, source);
        let books = tables(&o);
        for memory in [4_999_999, 5_000_000, 5_000_001] {
            o.unit_limits.max_mem = [100_000; 3];
            o.unit_limits.max_mem[match mask.count_ones() {
                1 => 0,
                2 => 1,
                _ => 2,
            }] = memory;
            let ceiling = start.depth_ceiling(&o.unit_limits);
            assert_eq!(ceiling.check(5_000_000).is_ok(), memory >= 5_000_000);
            assert_eq!(ceiling.selector(), 1_000_000);
            for stray in [false, true] {
                let ctx = Snapshot {
                    start,
                    memory: ceiling.points().into(),
                    seeded: true,
                    stray,
                    fast_1k: false,
                    limits: books.each_ref().map(Option::as_ref),
                };
                let mut r = initial(source);
                r.inputs[source].scale = 0.1;
                r.inputs[source].offset = 5.;
                for (time, rate, auto) in
                    [(500e-6, 125_000_000, 625_000), (1e-3, 50_000_000, 500_000), (5e-3, 10_000_000, 500_000)]
                {
                    r.time = step(time);
                    // The evaluator accepts numeric requests. The menu cannot request 5M.
                    for (depth, selector, prepared) in
                        [(0, 0, auto), (5_000_000, 1_000_000, 1_000_000), (10_000_000, 1_000_000, 1_000_000)]
                    {
                        let got = checked(Settings { depth, ..r }, &ctx);
                        assert_eq!((got.effective.time, got.effective.depth), (r.time, selector));
                        assert_eq!((got.plan.view.depth, got.plan.view.rate), (prepared, rate));
                        assert_eq!(got.effective.inputs[source].offset, 5.);
                    }
                }
                r.time = step(500e-6);
                r.depth = 10_000_000;
                for mode in [AcqMode::Peak, AcqMode::Average, AcqMode::HiRes] {
                    let got = checked(Settings { mode, time: step(5e-3), ..r }, &ctx);
                    assert_eq!((got.plan.view.depth, got.plan.view.rate), (1_000_000, 10_000_000));
                    assert_eq!(got.effective.mode, if start.lanes() == 4 { AcqMode::Normal } else { mode });
                }
                r.inputs[source].band = BW_20M;
                assert_eq!(checked(r, &ctx).effective.inputs[source].offset, 1.);
                r.inputs[source].scale = 0.2;
                assert_eq!(evaluate(&r, &ctx), Err("refused gain or bandwidth calibration"));
            }
        }
    }
}

#[test]
fn a_ready_single_input_skips_a_high_rate_substitute() {
    for (mask, source, start) in window::layouts().filter(|(_, _, shape)| shape.lanes() == 1) {
        let books = tables(&native_record::owner(mask));
        let ctx = Snapshot {
            start,
            memory: 10_000_000,
            seeded: true,
            stray: true,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        let r = Settings { time: step(1e-3), depth: 10_000_000, ..initial(source) };
        assert_eq!(checked(r, &ctx).plan.view.rate, 1_000_000_000);
        let larger = Settings { depth: 25_000_000, ..r };
        let held = checked(larger, &ctx).plan.view;
        assert_eq!((held.depth, held.rate), (1_000_000, 50_000_000));
        let standard = checked(larger, &Snapshot { stray: false, ..ctx }).plan.view;
        assert_eq!((standard.depth, standard.rate), (10_000_000, 500_000_000));
    }
}

// The next selector between 1M and 10M changes the nearest depth under reduced ceilings, and under full
// ceilings where 1 GSa/s is barred from substitution. Pin the second case at the standard 100M.
#[test]
fn held_peak_skips_the_high_rate_record_at_the_full_ceiling() {
    for (mask, source, start) in window::layouts().filter(|(_, _, shape)| shape.lanes() == 1) {
        let books = tables(&native_record::owner(mask));
        let ctx = Snapshot {
            start,
            memory: 100_000_000,
            seeded: true,
            stray: true,
            fast_1k: false,
            limits: books.each_ref().map(Option::as_ref),
        };
        let r = Settings { mode: AcqMode::Peak, time: step(1e-3), depth: 10_000_000, ..initial(source) };
        for (stray, depth, rate) in [(true, 1_000_000, 50_000_000), (false, 10_000_000, 500_000_000)] {
            let got = checked(r, &Snapshot { stray, ..ctx });
            assert_eq!((got.effective.mode, got.effective.time), (AcqMode::Normal, r.time));
            assert_eq!((got.plan.view.depth, got.plan.view.rate), (depth, rate), "CH{} {stray}", source + 1);
        }
    }
}
