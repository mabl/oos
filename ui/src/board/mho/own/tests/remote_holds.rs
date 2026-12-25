// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! A remote setting on the own path takes the screen's holds before the next command (G-ACQ-73): what a query in the
//! setting's line or the next answers before the screen's step, the order of the holds in one line, and that taking
//! them at the command moves no Single, receipt, counted claim, FORCE or generation otherwise than the step did.

use super::requests::{owner, screen, unstepped, Kind, Screen};
use super::*;
use crate::board::mho::Mho;
use crate::board::Board as _;
use crate::model::{mdepths, tscales, RunState, WaveId};

/// Every started layout with each of its inputs as the source.
fn layouts() -> impl Iterator<Item = (u32, usize)> {
    (1u32..=15).flat_map(|mask| (0..4).filter(move |c| mask & (1 << c) != 0).map(move |source| (mask, source)))
}

/// The screen running on the inputs of `mask`, triggered by `source`, at `tdiv` and `depth` points, its request
/// published by one step.
pub(super) fn running(out: &HwShared, mask: u32, source: usize, tdiv: f32, depth: u64) -> Screen {
    crate::board::mho::test_own_hold(mask, source);
    let mut s = unstepped(out, Kind::Edge);
    let m = &mut s.ui.m;
    let fixture = m.ch[FIXTURE_CHANNEL].clone();
    for (c, k) in m.ch.iter_mut().enumerate() {
        (k.probe, k.offset, k.vscale, k.on) = (fixture.probe, fixture.offset, fixture.vscale, mask & (1 << c) != 0);
    }
    m.set_trigger_wave(WaveId::Ch(source), false);
    m.tscale = tscales().iter().position(|&t| t == tdiv).unwrap();
    m.mdepth = mdepths().iter().position(|d| d.1 == depth).unwrap();
    s.ui.step(0.02);
    assert_eq!(s.ui.m.run, RunState::Run);
    s
}

fn q(s: &mut Screen, line: &str) -> String {
    String::from_utf8(s.scpi.exec_line(&mut s.ui, &s.cv, line)).unwrap().trim().to_owned()
}

#[test]
fn fine_tip_writes_choose_the_same_gain_from_either_previous_scale() {
    for c in 0..4 {
        let out = HwShared::default();
        let mut s = running(&out, 1 << c, c, 2e-6, 10_000);
        let ch = format!(":CHAN{}", c + 1);
        let mut apply = |start: &str| {
            s.edit(&format!("{ch}:VERN ON;{ch}:OFFS 0;{ch}:PROB 1;{ch}:SCAL {start};{ch}:PROB 7.63"));
            s.edit(&format!("{ch}:SCAL 0.50358003"));
            let scale = s.ui.m.ch[c].connector_scale();
            let gain = lock(&out).want.as_ref().unwrap().chans[0].scale;
            let reply = q(&mut s, &format!("{ch}:SCAL?"));
            assert_eq!(reply.parse::<f32>().unwrap(), s.ui.m.ch[c].volts_per_div());
            s.edit(&format!("{ch}:SCAL {reply}"));
            assert_eq!(s.ui.m.ch[c].connector_scale(), scale);
            (scale, gain, reply)
        };
        assert_eq!(apply("0.066"), apply("0.05"));
    }
}

#[test]
fn fine_tip_write_back_replaces_the_held_connector_request() {
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 2e-6, 10_000);
    s.edit(":CHAN1:VERN ON;:CHAN1:SCAL 10.000001;:CHAN1:PROB 0.81");
    assert!(s.ui.requested().ch[0].connector_scale() > 10.);
    let reply = q(&mut s, ":CHAN1:SCAL?");
    s.edit(&format!(":CHAN1:SCAL {reply}"));
    assert_eq!(s.ui.requested().ch[0].connector_scale(), 10.);
}

#[test]
fn fine_display_limits_apply_without_enabling_the_input() {
    for c in 0..4 {
        let source = (c + 1) % 4;
        let out = HwShared::default();
        let mut s = running(&out, 1 << source, source, 2e-6, 10_000);
        let ch = format!(":CHAN{}", c + 1);
        let before = lock(&out).want.clone();
        for (request, display) in [(100., 10.), (0.0005, 0.001)] {
            let line = format!("{ch}:VERN ON;{ch}:SCAL {request};{ch}:SCAL?");
            assert_eq!(q(&mut s, &line).parse::<f32>().unwrap(), display);
            s.ui.step(0.02);
            assert!(!s.ui.m.ch[c].on);
            assert_eq!(s.ui.m.ch[c].connector_scale(), display);
            assert_eq!(s.ui.requested().ch[c].connector_scale(), request);
            assert_eq!(lock(&out).want, before);
        }
    }
}

#[test]
fn fine_scales_use_the_covering_offset_and_level_limits_in_either_order() {
    for (mask, source) in layouts() {
        let ch = format!(":CHAN{}", source + 1);
        for reverse in [false, true] {
            let out = HwShared::default();
            let mut s = running(&out, mask, source, 2e-6, 10_000);
            let mut edits = [format!("{ch}:SCAL 0.0655"), format!("{ch}:OFFS 5;:TRIG:EDGE:LEV -4.704")];
            if reverse {
                edits.reverse();
            }
            let query = format!("{ch}:SCAL?;{ch}:OFFS?;:TRIG:EDGE:LEV?");
            let line = format!("{ch}:VERN ON;{};{query}", edits.join(";"));
            // 296 mV fits 4.5 divisions at 66 mV/div, but not at 65.5.
            let expected = "6.550000E-02;5.000000E+00;-4.704000E+00";
            assert_eq!(q(&mut s, &line), expected);
            for _ in 0..2 {
                s.ui.step(0.02);
                assert_eq!(q(&mut s, &query), expected);
                let want = lock(&out).want.clone().unwrap();
                let input = want.chans.iter().find(|k| k.ch == source + 1).unwrap();
                assert_eq!((input.scale, input.vertical.offset), (0.066, 5.));
                assert_eq!(want.trig.level, f64::from(-4.704_f32));
            }
            s.edit(&format!("{ch}:SCAL 0.065"));
            assert_eq!(s.ui.m.ch[source].offset, 1.);
            assert_eq!(s.ui.requested().ch[source].offset, 5.);
            s.edit(&format!("{ch}:SCAL 0.0655"));
            assert_eq!(q(&mut s, &query), expected);
        }
    }
}

#[test]
fn fine_scale_queries_survive_write_back_at_adjacent_keys_and_both_limits() {
    for c in 0..4 {
        let out = HwShared::default();
        let mut s = running(&out, 1 << c, c, 2e-6, 10_000);
        let ch = format!(":CHAN{}", c + 1);
        s.edit(&format!("{ch}:VERN ON;:TRIG:EDGE:LEV 0"));
        for key in [0.001_f32, 0.051, 0.065, 0.1, 0.275, 2.8, 10.] {
            for asked in [key.next_down(), key, key.next_up()] {
                let scale = asked.clamp(0.001, 10.);
                let reply = q(&mut s, &format!("{ch}:SCAL {asked};{ch}:SCAL?"));
                assert_eq!(reply.parse::<f32>().unwrap(), scale);
                s.edit(":SINGLE");
                assert_eq!(s.ui.requested().ch[c].connector_scale(), asked);
                let shot = s.ui.scpi_operations();
                let stamp = (s.ui.m.hw_stamp, s.ui.m.hw_avg_clear);
                let published = lock(&out).want.clone();
                s.edit(&format!("{ch}:SCAL {reply}"));
                assert_eq!(s.ui.requested().ch[c].connector_scale(), scale);
                assert_eq!(shot.state(&s.ui), crate::ui::OperationState::Pending);
                assert_eq!((s.ui.m.hw_stamp, s.ui.m.hw_avg_clear), stamp);
                assert_eq!(lock(&out).want, published);
            }
        }
    }
}

#[test]
fn level_and_position_recover_in_the_line_before_publication_and_after_it() {
    for (mask, source) in layouts() {
        let n = source + 1;
        for reverse in [false, true] {
            let mut steps = [
                ":TRIG:EDGE:LEV 3".to_owned(),
                format!(":CHAN{n}:SCAL 1"),
                ":TIM:OFFS 0.2".into(),
                ":TIM:SCAL 0.02".into(),
                ":ACQ:MDEP 100M".into(),
            ];
            if reverse {
                steps.reverse();
            }
            for split in [false, true] {
                let out = HwShared::default();
                let mut s = running(&out, mask, source, 2e-6, 10_000);
                let query = ":TRIG:EDGE:LEV?;:TIM:OFFS?";
                let expected = "3.000000E+00;9.9999994E-02";
                if split {
                    for step in &steps {
                        s.edit(step);
                    }
                } else {
                    let line = steps.join(";");
                    assert_eq!(q(&mut s, &format!("{line};{query}")), expected);
                }
                for _ in 0..2 {
                    assert_eq!(q(&mut s, query), expected);
                    let (held, _) = s.ui.projected_capture().unwrap();
                    let want = Mho.want(&held);
                    s.ui.step(0.02);
                    assert_eq!(lock(&out).want.as_ref(), Some(&want));
                }
                assert_eq!(q(&mut s, query), expected);
            }
        }
    }
}

#[test]
fn finite_extremes_fit_the_owner_and_stay_requested() {
    for (mask, source) in layouts() {
        let n = source + 1;
        let out = Default::default();
        let mut s = running(&out, mask, source, 2e-6, 10_000);
        let o = super::native_record::owner(mask);
        for v in [f32::MIN, f32::MAX] {
            s.edit(&format!(":CHAN{n}:OFFS {v:e};:TRIG:EDGE:LEV {v:e};:TIM:OFFS {v:e}"));
            assert_eq!(q(&mut s, ":SYST:ERR?"), "0,\"No error\"");
            let requested = s.ui.requested();
            assert_eq!((requested.ch[source].offset, requested.trig_level, requested.delay), (v, v, v));
            let want = Mho.want(&s.ui.m);
            let asked = effective(o.scope().shape, &want, 0, false).unwrap();
            o.check_request(&asked).unwrap();
            s.ui.step(0.02);
            assert_eq!(Mho.want(&s.ui.m), want);
            assert_eq!(s.ui.m.ch[source].offset, 1.0_f32.copysign(v));
            assert_eq!(s.ui.m.trig_level, -0.775_f32.copysign(v));
        }
    }
}

#[test]
fn time_priority_restores_the_selector_on_each_input_and_layout() {
    use crate::board::mho::{test_own_memory, test_stray_ready};
    for (mask, source) in layouts() {
        for ready in [false, true] {
            test_stray_ready(ready);
            for selector in ["1K", "AUTO"] {
                test_own_memory(None);
                let out = HwShared::default();
                let mut s = running(&out, mask, source, 200e-9, 10_000);
                let set = format!(":ACQ:MDEP {selector}");
                let time = ":TIM:SCAL 5e-8";
                let query = ":TIM:SCAL?;:ACQ:MDEP?;:ACQ:SRAT?";
                for (a, b) in [(time, &*set), (&*set, time)] {
                    s.edit(":TIM:SCAL 2e-7;:ACQ:MDEP 10K");
                    s.edit(a);
                    let reply = q(&mut s, &format!("{b};{query}"));
                    assert_eq!(reply, "5.000000E-08;1.000000E+04;5.000000E+08");
                    s.ui.step(0.02);
                    assert_eq!(q(&mut s, query), reply);
                    let w = lock(&out).want.clone().unwrap();
                    assert!(!w.high_rate);
                    assert_eq!(w.depth.unwrap().1, 10_000);
                    assert_eq!(w.trig.ch, source + 1);
                    test_own_memory(Some([1_000; 3]));
                    s.ui.step(0.02);
                    let high = ready && mask.count_ones() == 1;
                    assert_eq!(tscales()[s.ui.m.tscale], if high { 200e-9 } else { 100e-9 });
                    assert_eq!(s.ui.shown_rate_depth(), (500e6, 1_000));
                    test_own_memory(None);
                    s.ui.step(0.02);
                    assert_eq!(q(&mut s, query), reply);
                    s.edit(":TIM:SCAL 1e-7");
                    assert_eq!(s.ui.m.mdepth == 0, selector == "AUTO");
                    assert_eq!(s.ui.shown_rate_depth(), (if high { 1e9 } else { 500e6 }, 1_000));
                    assert_eq!(lock(&out).want.as_ref().unwrap().high_rate, high);
                }
            }
        }
    }
}

#[test]
fn fast_batches_keep_the_selector_on_each_input_and_layout() {
    use crate::board::mho::{test_fast_1k, test_own_memory, test_stray_ready};
    test_fast_1k(true);
    for (mask, source) in layouts() {
        for ready in [false, true] {
            test_stray_ready(ready);
            for (selector, held) in [("1K", ":ACQ:MDEP,1000,10000"), ("AUTO", ":ACQ:MDEP,AUTO,10000")] {
                test_own_memory(None);
                let out = HwShared::default();
                let mut s = running(&out, mask, source, 200e-9, 10_000);
                s.edit(":TRIG:EDGE:LEV 0");
                let set = format!(":ACQ:MDEP {selector}");
                let time = ":TIM:SCAL 5e-8";
                let query = ":TIM:SCAL?;:ACQ:MDEP?;:ACQ:SRAT?;:SYST:HELD?";
                let reply = "5.000000E-08;1.000000E+03;5.000000E+08;\"\"";
                for (a, b) in [(time, &*set), (&*set, time)] {
                    s.edit(":TIM:SCAL 2e-7;:ACQ:MDEP 10K");
                    s.edit(a);
                    assert_eq!(q(&mut s, &format!("{b};{query}")), reply);
                    for memory in [None, Some([1_000; 3])] {
                        test_own_memory(memory);
                        s.ui.step(0.02);
                        assert_eq!(q(&mut s, query), reply);
                        let w = lock(&out).want.clone().unwrap();
                        assert!(!w.high_rate);
                        assert_eq!(w.depth.map(|d| d.1), (selector == "1K").then_some(1_000));
                    }
                    test_own_memory(None);
                }
                test_fast_1k(false);
                let off = format!("5.000000E-08;1.000000E+04;5.000000E+08;\"{held}\"");
                assert_eq!(q(&mut s, &format!("{time};{query}")), off);
                test_fast_1k(true);
            }
        }
    }
}

// The 1k record spans 2 us: a position the 10k record holds is limited to it, and returns with a longer record.
#[test]
fn a_fast_batch_limits_the_position_to_its_record_and_gives_it_back() {
    crate::board::mho::test_stray_ready(false);
    for (mask, source) in layouts() {
        for sign in ["", "-"] {
            let (asked, limit) = (format!("{sign}5.000000E-06"), format!("{sign}9.980000E-07"));
            let query = ":TIM:OFFS?;:ACQ:MDEP?;:SYST:HELD?";
            for on in [false, true] {
                crate::board::mho::test_fast_1k(on);
                for selector in ["1K", "AUTO"] {
                    let depth = format!(":ACQ:MDEP {selector}");
                    let offset = format!(":TIM:OFFS {sign}5e-6");
                    for line in [format!("{depth};{offset}"), format!("{offset};{depth}")] {
                        let out = HwShared::default();
                        let mut s = running(&out, mask, source, 50e-9, 10_000);
                        s.edit(":TRIG:EDGE:LEV 0");
                        let reply = q(&mut s, &format!("{line};{query}"));
                        s.ui.step(0.02);
                        assert_eq!(q(&mut s, query), reply, "{mask:#06b} {line}");
                        let got: Vec<_> = reply.split(';').collect();
                        if on {
                            assert_eq!(got[..2], [&limit, "1.000000E+03"], "{mask:#06b} {line}");
                            assert_eq!(got[2], format!("\":TIM:OFFS,{sign}0.000005,{sign}0.000000998\""));
                            let delay = lock(&out).want.as_ref().unwrap().delay;
                            assert_eq!((delay * 1e9).round(), if sign.is_empty() { 998.0 } else { -998.0 });
                        } else {
                            assert_eq!(got[..2], [&asked, "1.000000E+04"], "{mask:#06b} {line}");
                            assert!(!reply.contains("TIM:OFFS"), "{reply}");
                        }
                        let ten = format!("{asked};1.000000E+04;\"\"");
                        assert_eq!(q(&mut s, &format!(":ACQ:MDEP 10K;{query}")), ten);
                        let slow = q(&mut s, &format!("{depth};:TIM:SCAL 2e-6;{query}"));
                        assert!(slow.starts_with(&asked) && slow.ends_with("\"\""), "{slow}");
                    }
                }
            }
        }
    }
}

#[test]
fn time_priority_checks_peak_auto_before_testing_the_rate() {
    use crate::board::mho::test_own_memory;
    test_own_memory(Some([10_000; 3]));
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 2e-6, 10_000);
    s.edit(":ACQ:MDEP AUTO;:ACQ:TYPE PEAK");
    assert_eq!(q(&mut s, ":ACQ:TYPE?;:ACQ:MDEP?;:ACQ:SRAT?"), "PEAK;1.000000E+04;5.000000E+08");
    assert_eq!(s.ui.requested().mdepth, 0);
    assert_eq!(lock(&out).want.as_ref().unwrap().depth.unwrap().1, 10_000);
    s.edit(":ACQ:TYPE NORM");
    // At 1 GSa/s Normal's 20k also exceeds the limit. Pulse uses the standard cells.
    assert_eq!(mdepths()[s.ui.m.mdepth].1, 10_000);
    s.edit(":TRIG:MODE PULS");
    assert_eq!(s.ui.m.mdepth, 0);
    assert!(lock(&out).want.as_ref().unwrap().depth.is_none());
    s.edit(":TRIG:MODE EDGE");
    assert_eq!(mdepths()[s.ui.m.mdepth].1, 10_000);
    crate::board::mho::test_stray_ready(false);
    s.ui.step(0.02);
    assert_eq!(s.ui.m.mdepth, 0);
    assert_eq!(s.ui.shown_rate_depth(), (500e6, 10_000));
}

#[test]
fn held_query_is_ordered_unique_and_reads_the_next_selector() {
    for (mask, source) in layouts() {
        let out = HwShared::default();
        let mut s = running(&out, mask, source, 200e-6, 10_000);
        let n = source + 1;
        let offset = format!(":CHAN{n}:OFFS 5");
        for commands in [[offset.as_str(), ":TRIG:HOLD 5"], [":TRIG:HOLD 5", offset.as_str()]] {
            s.edit(&format!(":CHAN{n}:OFFS 0;:TRIG:HOLD 0;:TRIG:COUP AC;:TRIG:EDGE:LEV 0"));
            assert_eq!(q(&mut s, ":SYST:HELD?"), "\"\"");
            let line = format!("{};:SYSTem:HELD?;:SYST:ERR?", commands.join(";"));
            let rows = format!("\":CHAN{n}:OFFS,5,1;:TRIG:HOLD,5,0.99\"");
            assert_eq!(q(&mut s, &line), format!("{rows};0,\"No error\""));
            s.ui.step(0.02);
            assert_eq!(q(&mut s, ":SYST:HELD?"), rows);
        }
        s.edit(&format!(":CHAN{n}:OFFS 0;:TRIG:HOLD 0;:ACQ:MDEP AUTO;:TIM:SCAL 5e-8"));
        assert_eq!(q(&mut s, ":SYST:HELD?"), "\":ACQ:MDEP,AUTO,10000\"");
        s.edit(":ACQ:MDEP 10K;:TIM:SCAL 2e-4;:ACQ:MDEP 10M;:ACQ:TYPE HRES");
        if mask.count_ones() > 2 {
            assert_eq!(
                q(&mut s, &format!("{offset};:SYST:HELD?")),
                format!("\":ACQ:TYPE,HRES,NORM;:CHAN{n}:OFFS,5,1\"")
            );
        }
    }
}

#[test]
fn setup_rechecks_the_requested_record_at_the_new_memory_limit() {
    use crate::board::mho::test_own_memory;
    for (mask, source) in layouts() {
        test_own_memory(None);
        let out = HwShared::default();
        let mut s = running(&out, mask, source, 200e-6, 10_000_000);
        s.edit(":ACQ:TYPE AVER;:ACQ:AVER 64;:ACQ:HRES:PROF 8;:ACQ:SEGM 10;:ACQ:AVER:HARD OFF");
        assert_eq!(q(&mut s, ":ACQ:TYPE?;:SYST:GET? acq"), "NORM;Average");
        let text = s.ui.setup_text();
        test_own_memory(Some([10_000; 3]));
        let (m, bad) = s.ui.live_setup(&text);
        assert!(bad.is_empty(), "{bad:?}");
        s.ui.m = m;
        s.ui.step(0.02);
        let r = s.ui.requested();
        assert_eq!((mdepths()[r.mdepth].1, r.avg_count, r.segments), (10_000_000, 64, 10));
        assert!(!r.avg_hw && !r.mho_hires_eight);
        assert_eq!(mdepths()[s.ui.m.mdepth].1, 10_000);
        let mode = if mask.count_ones() > 2 { "NORM" } else { "AVER" };
        assert_eq!(q(&mut s, ":ACQ:TYPE?"), mode);
    }
}

#[test]
fn mode_recovery_follows_the_ceiling_on_every_layout_and_source() {
    use crate::board::mho::{test_own_memory, test_stray_ready};
    use crate::model::AcqMode;
    for (mask, source) in layouts() {
        let mut o = super::native_record::owner(mask);
        let shape = o.scope().shape;
        let grouped = shape.lanes() == 4;
        for (name, mode, processing) in [
            ("AVER", AcqMode::Average, ff::Processing::Average(64)),
            ("HRES", AcqMode::HiRes, ff::Processing::HighRes(ff::HighRes::Eight)),
            ("PEAK", AcqMode::Peak, ff::Processing::Peak),
        ] {
            test_own_memory(None);
            test_stray_ready(false);
            let out = HwShared::default();
            let mut s = running(&out, mask, source, 200e-6, 10_000_000);
            let set = format!(":ACQ:TYPE {name}");
            s.edit(&format!(":ACQ:SEGM 10;:ACQ:AVER 64;:ACQ:HRES:PROF 8;:ACQ:AVER:HARD OFF;{set}"));
            assert_eq!(q(&mut s, ":ACQ:TYPE?;:SYST:ERR?"), "NORM;0,\"No error\"");
            for limit in [100_000_000, 10_000, 1_000, 100_000_000, 10_000] {
                test_own_memory(Some([limit; 3]));
                o.unit_limits.max_mem = [limit; 3];
                let admitted = !grouped && limit <= 10_000;
                let applied = if admitted { mode } else { AcqMode::Normal };
                let depth = limit.min(10_000_000);
                let case = format!("{mask:#06b} CH{} {name} limit {limit}", source + 1);
                s.ui.step(0.02);
                let before = lock(&out).mho_raw.revision;
                s.ui.step(0.02);
                assert_eq!(lock(&out).mho_raw.revision, before, "{case}");
                let r = s.ui.requested();
                assert_eq!((r.acq, mdepths()[r.mdepth].1, r.segments, r.avg_hw), (mode, 10_000_000, 10, false));
                let m = &s.ui.m;
                assert_eq!((m.acq, mdepths()[m.mdepth].1), (applied, depth), "{case}");
                let segmented = matches!(applied, AcqMode::Normal | AcqMode::Peak);
                assert_eq!(m.segments, if segmented { 10 } else { 0 }, "{case}");
                assert_eq!(m.avg_hw, applied == AcqMode::Average, "{case}");
                assert_eq!(q(&mut s, ":ACQ:TYPE?"), if admitted { name } else { "NORM" }, "{case}");
                let w = lock(&out).want.clone().unwrap();
                assert_eq!(w.trig.ch, source + 1);
                assert!(!w.high_rate && w.chans.iter().all(|c| !c.fifty));
                let v = preview(shape, &w, shape.depth_ceiling(&o.unit_limits), false).unwrap();
                assert_eq!(v.processing, if admitted { processing } else { ff::Processing::Normal }, "{case}");
                assert_eq!(s.ui.shown_rate_depth(), (v.rate as f64, depth));
                o.check_request(&effective(shape, &w, 0, false).unwrap()).unwrap();
            }
        }
    }
}

#[test]
fn a_hand_over_retries_average_only_on_a_covered_layout() {
    use crate::board::mho::test_own_hold;
    for source in 0..4 {
        let out = HwShared::default();
        let mut s = running(&out, 15, source, 200e-6, 10_000);
        s.edit(":TIM:SCAL 2e-4;:ACQ:MDEP 10K;:ACQ:TYPE AVER;:ACQ:AVER 64;:ACQ:SEGM 10;:ACQ:AVER:HARD OFF");
        for mask in [1 << source, 15, (1 << source) | (1 << (source ^ 1))] {
            let o = super::native_record::owner(mask);
            let shape = o.scope().shape;
            let start = Mutex::new(Some(Start {
                channel: shape.trigger(),
                mask,
                scale_nv: ff::SCALE_NV,
                offset_nv: 0,
                level_nv: 0,
                horizontal: ff::FIRST_HORIZONTAL,
            }));
            test_own_hold(mask, shape.trigger().index());
            assert!(seed(&start, &mut s.ui.m));
            s.ui.requests.seed(&mut s.ui.m);
            s.ui.step(0.02);
            let w = lock(&out).want.clone().unwrap();
            let v = preview(shape, &w, shape.depth_ceiling(&o.unit_limits), true).unwrap();
            let average = mask != 15;
            assert_eq!(v.processing, if average { ff::Processing::Average(64) } else { ff::Processing::Normal });
            assert_eq!((s.ui.m.segments, s.ui.m.avg_hw), if average { (0, true) } else { (10, false) });
            assert!(!w.high_rate && w.chans.iter().all(|c| !c.fifty));
            o.check_request(&effective(shape, &w, 0, false).unwrap()).unwrap();
        }
    }
}

#[test]
fn mode_recovery_never_promotes_a_substitute_on_a_later_pass() {
    use crate::board::mho::test_stray_ready;
    for source in 0..4 {
        let mask = 1 << source;
        let mut o = super::native_record::owner(mask);
        valid_stray(&mut o);
        let shape = o.scope().shape;
        for name in ["AVER", "HRES", "PEAK"] {
            for reverse in [false, true] {
                test_stray_ready(false);
                let out = HwShared::default();
                let mut s = running(&out, mask, source, 2e-6, 10_000);
                let mode = format!(":ACQ:TYPE {name}");
                let time = ":TIM:SCAL 1e-6";
                let (a, b) = if reverse { (time, mode.as_str()) } else { (mode.as_str(), time) };
                s.edit(a);
                s.edit(b);
                for ready in [false, true, false, true] {
                    test_stray_ready(ready);
                    s.ui.step(0.02);
                    s.edit(&mode);
                    let w = lock(&out).want.clone().unwrap();
                    assert!(!w.high_rate);
                    assert_eq!(w.processing, ff::Processing::Normal);
                    let v = preview(shape, &w, shape.depth_ceiling(&o.unit_limits), true).unwrap();
                    let expected = if ready { (1_000, 50_000_000) } else { (10_000, ff::RATE_MAX) };
                    assert_eq!((v.depth, v.rate), expected, "{name} {reverse} {ready}");
                    o.check_request(&effective(shape, &w, 0, false).unwrap()).unwrap();
                }
                s.edit(":TIM:SCAL 2e-6");
                assert_eq!(q(&mut s, ":ACQ:TYPE?"), name);
                assert_eq!(s.ui.shown_rate_depth(), (500e6, 10_000));
                s.edit(":TIM:SCAL 1e-6;:ACQ:TYPE NORM");
                assert!(lock(&out).want.as_ref().unwrap().high_rate);
                assert_eq!(s.ui.shown_rate_depth(), (1e9, 10_000));
            }
        }
    }
}

#[test]
fn a_pair_at_ten_million_points_recovers_average_until_normal_is_selected() {
    for (mask, source) in layouts().filter(|(mask, _)| mask.count_ones() == 2) {
        let out = HwShared::default();
        let mut s = running(&out, mask, source, 200e-6, 10_000_000);
        let o = super::native_record::owner(mask);
        let shape = o.scope().shape;
        s.edit(":ACQ:AVER 16;:ACQ:AVER:HARD OFF;:ACQ:SEGM 10");
        for (command, mode, rate) in [
            (":ACQ:TYPE AVER", "NORM", 500_000_000),
            (":TIM:SCAL 5e-3", "AVER", 125_000_000),
            (":TIM:SCAL 2e-4", "NORM", 500_000_000),
            (":ACQ:TYPE NORM", "NORM", 500_000_000),
            (":TIM:SCAL 5e-3", "NORM", 125_000_000),
        ] {
            let query = ":ACQ:TYPE?;:ACQ:MDEP?;:ACQ:SRAT?";
            let reply = q(&mut s, &format!("{command};{query}"));
            assert_eq!(type_depth_rate(&reply), (mode.into(), 10_000_000, rate as f64), "{command}");
            for _ in 0..2 {
                s.ui.step(0.02);
                assert_eq!(q(&mut s, query), reply);
                let w = lock(&out).want.clone().unwrap();
                let v = preview(shape, &w, shape.depth_ceiling(&o.unit_limits), true).unwrap();
                assert_eq!((v.depth, v.rate), (10_000_000, rate));
                let average = mode == "AVER";
                assert_eq!(v.processing, if average { ff::Processing::Average(16) } else { ff::Processing::Normal });
                assert_eq!((s.ui.m.segments, s.ui.m.avg_hw), if average { (0, true) } else { (10, false) });
                assert!(!w.high_rate);
                o.check_request(&effective(shape, &w, 0, false).unwrap()).unwrap();
            }
        }
    }
}

#[test]
fn average_releases_its_bound_and_controls_together() {
    for (mask, source) in layouts().filter(|(mask, _)| mask.count_ones() <= 2) {
        let mut s = running(&Default::default(), mask, source, 20e-3, 10_000);
        let lanes = u64::from(mask.count_ones());
        for line in [
            ":ACQ:MDEP 100M;:ACQ:SEGM 10;:ACQ:TYPE AVER;:ACQ:AVER:HARD OFF",
            ":ACQ:AVER:HARD OFF;:ACQ:TYPE AVER;:ACQ:SEGM 10;:ACQ:MDEP 100M",
        ] {
            s.edit(line);
            let query = ":ACQ:TYPE?;:ACQ:SEGM?;:ACQ:AVER:HARD?;:SYST:ERR?";
            assert_eq!(q(&mut s, query), "AVER;0;1;0,\"No error\"");
            assert_eq!(mdepths()[s.ui.m.mdepth].1, 50_000_000 / lanes);
            for count in crate::board::mho::OWN_AVERAGES {
                s.scpi_line(&format!(":ACQ:AVER {count}"));
                assert_eq!(crate::board::mho::own_processing(&s.ui.m), ff::Processing::Average(count));
            }
            s.scpi_line(":ACQ:AVER 3");
            assert!(q(&mut s, ":SYST:ERR?").starts_with("-224,"));
            assert_eq!(s.ui.requested().avg_count, 65_536);
            s.edit(":TIM:SCAL 2e-4");
            assert_eq!(q(&mut s, query), "NORM;10;0;0,\"No error\"");
            assert_eq!(mdepths()[s.ui.m.mdepth].1, 100_000_000 / lanes);
            s.edit(":TIM:SCAL 2e-2");
            assert_eq!(q(&mut s, query), "AVER;0;1;0,\"No error\"");
            s.edit(":ACQ:TYPE NORM");
            assert_eq!(q(&mut s, query), "NORM;10;0;0,\"No error\"");
            assert_eq!(mdepths()[s.ui.m.mdepth].1, 100_000_000 / lanes);
            s.edit(":ACQ:MDEP 10K;:ACQ:SEGM OFF;:ACQ:AVER:HARD ON");
        }
    }
}

#[test]
fn a_substituted_source_uses_the_active_inputs_level_and_keeps_its_own() {
    for (mask, source) in layouts().filter(|(mask, _)| matches!(mask.count_ones(), 2 | 3)) {
        for other in (0..4).filter(|c| mask & (1 << c) == 0) {
            let out = HwShared::default();
            let mut s = running(&out, mask, source, 2e-6, 10_000);
            let n = source + 1;
            let select = format!(":TRIG:EDGE:SOUR CHAN{}", other + 1);
            let setup =
                format!(":CHAN{n}:SCAL 1;{select};:TRIG:EDGE:LEV 0.15;:TRIG:EDGE:SOUR CHAN{n};:TRIG:EDGE:LEV 0.05");
            let query = ":TRIG:EDGE:SOUR?;:TRIG:EDGE:LEV?";
            let expected = format!("CHAN{n};5.000000E-02");
            assert_eq!(q(&mut s, &format!("{setup};{select};{query}")), expected);
            let get = ":SYST:GET? trig_src;:SYST:GET? trig_level";
            assert_eq!(q(&mut s, get), format!("{other};0.15"));
            let saved = crate::store::parse_setup(&s.ui.setup_text()).unwrap();
            assert_eq!((saved.trig_src, saved.trig_level), (other, 0.15));
            assert_eq!(saved.kept_trigger_level(source), None);
            s.edit(&format!(":TRIG:EDGE:SOUR CHAN{n};:SINGLE"));
            let shot = s.ui.scpi_operations();
            let stamp = s.ui.m.hw_stamp;
            s.scpi_line(&select);
            for _ in 0..2 {
                s.ui.step(0.02);
                assert_eq!(q(&mut s, query), expected);
                assert_eq!(shot.state(&s.ui), crate::ui::OperationState::Pending);
                assert_eq!(s.ui.m.hw_stamp, stamp);
                let asked = s.ui.requested();
                assert_eq!((asked.trig_src, asked.trig_level), (other, 0.15));
                let want = lock(&out).want.clone().unwrap();
                assert_eq!((want.trig.ch, want.trig.level), (n, f64::from(0.05_f32)));
            }
            crate::board::mho::test_own_hold(mask | (1 << other), source);
            s.ui.step(0.02);
            assert_eq!((s.ui.m.trig_src, s.ui.m.trig_level), (other, 0.15));
        }
    }
}

#[test]
fn an_inward_level_reply_survives_write_back_and_a_wider_gain() {
    for mode in ["EDGE", "PULS"] {
        for sign in [1., -1.] {
            let out = HwShared::default();
            let mut s = running(&out, 1, 0, 2e-6, 10_000);
            s.ui.m.fine_v = true;
            let level = format!(":TRIG:{mode}:LEV");
            let offset = -100. * sign;
            s.edit(&format!(":TRIG:MODE {mode};:CHAN1:PROB 1;:CHAN1:SCAL 2.9;:CHAN1:OFFS {offset};{level} 0"));
            let expected = sign * 86.95_f32.next_up();
            assert_eq!(s.ui.m.trig_level, expected);
            let reply = q(&mut s, &format!("{level}?"));
            assert_eq!(reply.trim_start_matches('-'), "8.6950005E+01");
            s.edit(&format!("{level} {reply};:CHAN1:SCAL 3"));
            assert_eq!(s.ui.m.trig_level, expected, "{mode}: {reply}");
            assert_eq!(s.ui.requested().trig_level, expected);
            assert_eq!(reply.parse::<f32>().unwrap(), expected);
            assert_eq!(q(&mut s, ":SYST:ERR?"), "0,\"No error\"");
        }
    }
}

#[test]
fn every_layout_keeps_a_refused_input_and_source_until_an_explicit_write_back() {
    for (mask, source) in layouts() {
        for split in [false, true] {
            let out = HwShared::default();
            let mut s = running(&out, mask, source, 200e-6, 10_000);
            let n = source + 1;
            let off = format!(":CHAN{n}:DISP OFF");
            let level = ":TRIG:EDGE:LEV 999";
            if split {
                q(&mut s, &off);
                s.ui.step(0.02);
                q(&mut s, level);
            } else {
                q(&mut s, &format!("{level};{off}"));
            }
            let requested = s.ui.requested();
            assert!(!requested.ch[source].on);
            assert_eq!(requested.trig_level, 999.0);
            assert!(s.ui.m.ch[source].on);
            assert_ne!(s.ui.m.trig_level, 999.0);
            q(&mut s, &format!(":CHAN{n}:DISP ON"));
            assert!(s.ui.requested().ch[source].on);
            assert_eq!(s.ui.requested().trig_level, 999.0);
            if let Some(other) = (0..4).find(|c| mask & (1 << c) == 0) {
                q(&mut s, &format!(":TRIG:EDGE:SOUR CHAN{}", other + 1));
                assert_eq!(s.ui.requested().trig_src, other);
                assert_eq!(s.ui.m.trig_src, source);
            }
        }
    }
}

#[test]
fn each_source_and_pulse_selection_reaches_the_owner_in_either_order() {
    use crate::model::{Coupling, TrigType, WhenKind, BWS, BW_AUTO};
    for (mask, start) in layouts() {
        let o = super::native_record::owner(mask);
        let shape = o.scope().shape;
        for source in 0..4 {
            let n = source + 1;
            let acquired = mask & (1 << source) != 0;
            let actual = if acquired { source } else { start };
            for reverse in [false, true] {
                let out = HwShared::default();
                let mut s = running(&out, mask, start, 200e-6, 10_000);
                let choose = format!(":TRIG:EDGE:SOUR CHAN{n};:CHAN{n}:DISP ON");
                let pulse = ":SYST:SET trig_type=Pulse;:SYST:SET trig_when=Out";
                let setup = format!(":CHAN{n}:COUP AC;:CHAN{n}:BWL 250M");
                let line = if reverse {
                    format!("{setup};{pulse};{choose}")
                } else {
                    format!("{choose};:SYST:SET trig_when=Out;:SYST:SET trig_type=Pulse;{setup}")
                };
                let reply = q(&mut s, &format!("{line};:TRIG:SOUR?;:TRIG:PULS:WHEN?;:SYST:ERR?"));
                assert_eq!(reply, format!("CHAN{};GRE;0,\"No error\"", actual + 1), "{mask} {start} {line}");
                s.ui.step(0.02);
                let r = s.ui.requested();
                assert_eq!((r.trig_src, r.trig_type, r.trig_when), (source, TrigType::Pulse, WhenKind::Out));
                assert!(r.ch[source].on);
                assert_eq!(r.ch[source].coupling, Coupling::Ac);
                assert_eq!(BWS[r.ch[source].bw].1, 250);
                let m = &s.ui.m;
                assert_eq!((m.trig_src, m.trig_when), (actual, WhenKind::Gt));
                assert_eq!(m.ch[source].bw, if acquired { BW_AUTO } else { r.ch[source].bw });
                assert_eq!(m.ch.each_ref().map(|k| k.on), std::array::from_fn(|i| mask & (1 << i) != 0));
                let want = lock(&out).want.clone().unwrap();
                assert_eq!(want.trig.ch, actual + 1);
                assert!(matches!(want.trig.pulse, Some(Ok(_))));
                assert!(want.chans.iter().all(|k| !k.fifty && k.vertical.bw_mhz == 0));
                assert_eq!(want.chans.iter().any(|k| k.ch == n && k.vertical.ac), acquired);
                let asked = effective(shape, &want, 0, false).unwrap();
                o.check_request(&asked).unwrap();
                assert_eq!(asked.shape.trigger().index(), actual);
                assert!(preview(shape, &want, shape.depth_ceiling(&o.unit_limits), true).is_some());
                q(&mut s, ":SYST:SET trig_type=Edge");
                assert_eq!(s.ui.m.trig_when, WhenKind::Out);
                q(&mut s, ":SYST:SET trig_type=Pulse;:TRIG:PULS:WHEN GRE;:SYST:SET trig_type=Edge");
                assert_eq!(s.ui.requested().trig_when, WhenKind::Gt);
                assert_eq!(s.ui.m.trig_when, WhenKind::Gt);
            }
        }
    }
}

#[test]
fn pulse_conditions_are_dormant_on_edge_and_held_only_on_pulse() {
    use crate::model::{TrigCoup, WhenKind};
    for (mask, source) in layouts() {
        let out = HwShared::default();
        let mut s = running(&out, mask, source, 200e-6, 10_000);
        for condition in [WhenKind::Off, WhenKind::Out] {
            for first in [true, false] {
                let when = format!(":SYST:SET trig_when={condition:?}");
                let mut commands = [when.as_str(), ":TRIG:MODE PULS"];
                if !first {
                    commands.reverse();
                }
                q(&mut s, ":TRIG:COUP AC");
                for cmd in commands {
                    q(&mut s, cmd);
                }
                assert_eq!(q(&mut s, ":TRIG:PULS:WHEN?;:SYST:ERR?"), "GRE;0,\"No error\"");
                assert_eq!(s.ui.requested().trig_when, condition);
                assert_eq!(s.ui.m.trig_coupling(), TrigCoup::Dc);
                assert_eq!(q(&mut s, ":SYST:GET? trig_coup;:TRIG:COUP?"), "Ac;DC");
                s.ui.step(0.02);
                let want = lock(&out).want.clone().unwrap();
                assert_eq!(want.trig.filter.coupling, ff::EdgeCoupling::Dc);
                assert_eq!(want.trig.pulse.unwrap().unwrap().parts().1, 0);
                q(&mut s, ":TRIG:MODE EDGE");
                assert_eq!(s.ui.m.trig_when, condition);
                assert_eq!(s.ui.m.trig_coupling(), TrigCoup::Ac);
                assert_eq!(q(&mut s, ":SYST:GET? trig_coup;:TRIG:COUP?"), "Ac;AC");
                q(&mut s, ":SYST:SET trig_when=Lt");
            }
        }
    }
}

#[test]
fn rate_permission_after_repeating_a_depth_with_average_held() {
    held_average(true);
}

#[test]
fn rate_permission_when_stray_arrives_with_average_held() {
    held_average(false);
}

fn held_average(ready: bool) {
    use crate::board::mho::test_stray_ready;
    use crate::model::AcqMode;
    test_stray_ready(ready);
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 2e-3, 25_000_000);
    s.edit(":ACQ:TYPE AVER");
    assert_eq!(s.ui.m.acq, AcqMode::Normal);
    assert_eq!(mdepths()[s.ui.m.mdepth].1, if ready { 10_000_000 } else { 25_000_000 });
    if ready {
        s.edit(":ACQ:MDEP 25M");
    } else {
        test_stray_ready(true);
        s.ui.step(0.02);
    }
    assert_eq!(s.ui.requested().acq, AcqMode::Average);
    assert_eq!(mdepths()[s.ui.m.mdepth].1, 10_000_000);
    assert!(!s.ui.m.bw_held);
    s.edit(":ACQ:TYPE NORM;:ACQ:MDEP 25M");
    assert!(s.ui.m.bw_held);
}

#[test]
fn rate_permission_after_a_time_edit_with_depth_held() {
    held_depth(true);
}

#[test]
fn rate_permission_when_stray_arrives_with_depth_held() {
    held_depth(false);
}

fn held_depth(ready: bool) {
    use crate::board::mho::{test_own_memory, test_stray_ready};
    test_own_memory(Some([10_000; 3]));
    test_stray_ready(ready);
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 2e-6, 10_000);
    s.edit(":ACQ:MDEP 100000");
    assert_eq!(mdepths()[s.ui.m.mdepth].1, 10_000);
    s.edit(":TIM:SCAL 1e-6");
    test_stray_ready(true);
    s.ui.step(0.02);
    assert_eq!(mdepths()[s.ui.requested().mdepth].1, 100_000);
    assert_eq!(mdepths()[s.ui.m.mdepth].1, 1_000);
    assert!(!s.ui.m.bw_held);
    for ready in [true, false, true] {
        test_stray_ready(ready);
        s.ui.step(0.02);
        assert_eq!(mdepths()[s.ui.m.mdepth].1, if ready { 1_000 } else { 10_000 });
        assert_eq!(mdepths()[s.ui.requested().mdepth].1, 100_000);
    }
    s.edit(":ACQ:MDEP 10K");
    assert!(s.ui.m.bw_held);
}

#[test]
fn rate_permission_when_stray_arrives_with_time_held() {
    for memory in [None, Some([1_000; 3])] {
        crate::board::mho::test_own_memory(memory);
        for fast_1k in [false, true] {
            crate::board::mho::test_fast_1k(fast_1k);
            held_time(memory.is_some(), fast_1k);
        }
    }
}

fn held_time(limited: bool, fast_1k: bool) {
    use crate::board::mho::test_stray_ready;
    test_stray_ready(false);
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 200e-9, 1_000);
    s.edit(":TIM:SCAL 5e-8");
    assert_eq!(tscales()[s.ui.m.tscale], if limited && !fast_1k { 100e-9 } else { 50e-9 });
    test_stray_ready(true);
    assert!(s.ui.own_preview().unwrap().rate <= ff::RATE_MAX as f64);
    s.ui.step(0.02);
    assert_eq!(tscales()[s.ui.requested().tscale], 50e-9);
    let record = (tscales()[s.ui.m.tscale], mdepths()[s.ui.m.mdepth].1);
    let expected = match (fast_1k, limited) {
        (true, _) => (50e-9, 1_000),
        (false, true) => (200e-9, 1_000),
        (false, false) => (50e-9, 10_000),
    };
    assert_eq!(record, expected);
    assert!(!s.ui.m.bw_held);
    s.edit(":TIM:SCAL 1e-7;:ACQ:MDEP 1K");
    assert!(s.ui.m.bw_held);
}

fn published_substitute() -> (Screen, crate::board::Want, Own) {
    use crate::board::mho::test_stray_ready;
    test_stray_ready(false);
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 1e-6, 10_000);
    s.edit(":CHAN1:BWL 20M;:TRIG:EDGE:SOUR CHAN2;:SINGLE");
    let w = lock(&out).want.clone().unwrap();
    assert_eq!((w.trig.ch, w.chans[0].vertical.bw_mhz, w.single), (1, 20, true));
    let mut o = super::native_record::owner(1);
    super::valid_stray(&mut o);
    test_stray_ready(true);
    (s, w, o)
}

#[test]
fn rate_permission_in_preview_before_the_next_step() {
    let (s, w, o) = published_substitute();
    let shape = o.scope().shape;
    let v = preview(shape, &w, shape.depth_ceiling(&o.unit_limits), true).unwrap();
    assert_eq!(v.rate, ff::RATE_MAX);
    assert!(s.ui.own_preview().unwrap().rate <= ff::RATE_MAX as f64);
}

#[test]
fn rate_permission_at_the_ready_owner_before_the_next_step() {
    let (_, mut w, mut o) = published_substitute();
    let shape = o.scope().shape;
    let a = effective(shape, &w, 0, false).unwrap();
    o.check_request(&a).unwrap();
    let k = a.vertical.unwrap();
    let h = o.requested_horizontal(&k).unwrap();
    assert_eq!(shape.view(&h, k.processing, o.cells(&k)).unwrap().rate, ff::RATE_MAX);
    let mut board = Board { mask: Some(shape.mask()), ..Default::default() };
    o.follow(&mut board, &HwShared::default(), k).unwrap();
    assert_eq!(o.view.rate, ff::RATE_MAX);
    w.chans[0].fifty = true;
    assert!(o.check_request(&effective(shape, &w, 0, false).unwrap()).is_err());
    w.own_seeded = false;
    assert!(effective(shape, &w, 0, false).is_none());
}

#[test]
fn rate_permission_follows_the_requested_source_at_each_hand_over() {
    use crate::board::mho::test_own_hold;
    let out = HwShared::default();
    let mut s = running(&out, 1, 0, 1e-6, 10_000);
    s.edit(":ACQ:MDEP 10K;:TIM:SCAL 1e-6;:TRIG:EDGE:SOUR CHAN2");
    for source in [0, 1, 0] {
        let mask = 1 << source;
        let mut o = super::native_record::owner(mask);
        valid_stray(&mut o);
        let shape = o.scope().shape;
        let start = Mutex::new(Some(Start {
            channel: shape.trigger(),
            mask,
            scale_nv: ff::SCALE_NV,
            offset_nv: 0,
            level_nv: 0,
            horizontal: ff::FIRST_HORIZONTAL,
        }));
        test_own_hold(mask, source);
        assert!(seed(&start, &mut s.ui.m));
        s.ui.requests.seed(&mut s.ui.m);
        s.ui.step(0.02);
        let w = lock(&out).want.clone().unwrap();
        assert_eq!(s.ui.requested().trig_src, 1);
        assert_eq!((w.trig.ch, w.high_rate), (source + 1, source == 1));
        let v = preview(shape, &w, shape.depth_ceiling(&o.unit_limits), true).unwrap();
        assert_eq!(v.rate, if source == 1 { ff::SINGLE_HIGH_RATE } else { 50_000_000 });
        o.check_request(&effective(shape, &w, 0, false).unwrap()).unwrap();
    }
}

#[test]
fn a_held_source_borrows_only_the_time_at_a_1k_ceiling() {
    use crate::board::mho::{test_fast_1k, test_own_memory, test_stray_ready};
    test_own_memory(Some([1_000; 3]));
    for (source, fast_1k) in (0..4).flat_map(|c| [(c, false), (c, true)]) {
        test_fast_1k(fast_1k);
        let out = HwShared::default();
        let mut s = running(&out, 1 << source, source, 100e-9, 1_000);
        s.edit(&format!(":TRIG:EDGE:SOUR CHAN{}", (source + 1) % 4 + 1));
        for ready in [true, false, true] {
            test_stray_ready(ready);
            s.ui.step(0.02);
            assert_eq!(tscales()[s.ui.requested().tscale], 100e-9);
            let near = if fast_1k { 50e-9 } else { 200e-9 };
            assert_eq!(tscales()[s.ui.m.tscale], if ready { near } else { 100e-9 });
            let row = if fast_1k { ":TIM:SCAL,0.0000001,0.00000005" } else { ":TIM:SCAL,0.0000001,0.0000002" };
            let rows = q(&mut s, ":SYST:HELD?");
            assert_eq!(rows.contains(row), ready, "{rows}");
            assert_eq!(rows.contains(":TIM:SCAL"), ready, "{rows}");
            assert!(!s.ui.m.bw_held);
        }
        s.edit(&format!(":TRIG:EDGE:SOUR CHAN{}", source + 1));
        assert_eq!(tscales()[s.ui.m.tscale], 100e-9);
        assert!(s.ui.m.bw_held);
    }
}

#[test]
fn a_substituted_edge_never_promotes_the_record_at_the_owner() {
    for source in 0..4 {
        let mask = 1 << source;
        let mut o = super::native_record::owner(mask);
        super::valid_stray(&mut o);
        let shape = o.scope().shape;
        let other = (source + 1) % 4;
        for substitute in [format!(":TRIG:EDGE:SOUR CHAN{}", other + 1), ":TRIG:MODE WIND".into()] {
            for reverse in [false, true] {
                let out = HwShared::default();
                let mut s = running(&out, mask, source, 2e-6, 10_000);
                let mut commands = [substitute.as_str(), ":TIM:SCAL 1e-6"];
                if reverse {
                    commands.reverse();
                }
                for cmd in commands {
                    q(&mut s, cmd);
                    s.ui.step(0.02);
                }
                for ready in [true, false, true] {
                    crate::board::mho::test_stray_ready(ready);
                    s.ui.step(0.02);
                    let want = lock(&out).want.clone().unwrap();
                    let view = preview(shape, &want, shape.depth_ceiling(&o.unit_limits), ready).unwrap();
                    assert_eq!(view.rate, if ready { 50_000_000 } else { 500_000_000 });
                    assert_eq!(view.h.depth, if ready { 1_000 } else { 10_000 });
                    assert!(!s.ui.m.bw_held);
                    if ready {
                        o.check_request(&effective(shape, &want, 0, false).unwrap()).unwrap();
                    }
                }
                q(&mut s, &format!(":TRIG:MODE EDGE;:TRIG:EDGE:SOUR CHAN{}", source + 1));
                s.ui.step(0.02);
                let want = lock(&out).want.clone().unwrap();
                let view = preview(shape, &want, shape.depth_ceiling(&o.unit_limits), true).unwrap();
                assert_eq!((view.h.depth, view.rate), (10_000, ff::SINGLE_HIGH_RATE));
                o.check_request(&effective(shape, &want, 0, false).unwrap()).unwrap();
            }
        }
    }
}

#[test]
fn dc50_is_refused_before_the_first_step_and_on_inactive_inputs() {
    let out = HwShared::default();
    let check = |s: &mut Screen| {
        for n in 1..=4 {
            let alias = format!(":CHAN{n}:COUP AC;:SYST:SET ch0{n}.coupling=Dc50;:CHAN{n}:COUP?;:SYST:ERR?");
            assert!(q(s, &alias).starts_with("AC;-224,"));
            assert_eq!(s.ui.requested().ch[n - 1].coupling, crate::model::Coupling::Ac);
            for command in [format!(":CHAN{n}:COUP DC50"), format!(":SYST:SET ch{n}.coupling=Dc50")] {
                let line = format!(":CHAN{n}:COUP AC;{command};:CHAN{n}:COUP?;:SYST:ERR?");
                assert_eq!(q(s, &line), "DC;0,\"No error\"");
                assert_eq!(s.ui.requested().ch[n - 1].coupling, crate::model::Coupling::Dc);
                assert!(crate::ui::testkit::toast_text(&s.ui).unwrap().contains("50 Ohm"));
            }
        }
    };
    let mut first = requests::unseeded(&out, Kind::Edge);
    check(&mut first);
    for header in [":CHAN:IMP", ":CHAN1:IMP"] {
        assert!(q(&mut first, &format!("{header} FIFT;:SYST:ERR?")).starts_with("-113,"));
    }
    for (mask, source) in layouts() {
        let out = HwShared::default();
        let mut s = running(&out, mask, source, 200e-6, 10_000);
        check(&mut s);
        s.ui.step(0.02);
        assert!(lock(&out).want.as_ref().unwrap().chans.iter().all(|ch| !ch.fifty && !ch.vertical.ac));
    }
}

// Break it catches: a holdoff beyond the wait budget restoring the last accepted time, varying by sweep or
// layout, or reaching the owner before the cap. A zero write is the minimum, including after a held request.
#[test]
fn holdoff_answers_the_wait_budget_on_every_input() {
    for (mask, source) in layouts() {
        let out = HwShared::default();
        let mut s = running(&out, mask, source, 200e-6, 10_000);
        for sweep in ["NORM", "AUTO"] {
            s.scpi_line(&format!(":TRIG:SWE {sweep}"));
            for (arg, expected) in [
                ("0.0015", 0.0015f32),
                ("1", 0.99),
                ("8e-9", 8e-9),
                ("0.99", 0.99),
                ("0.990001", 0.99),
                ("10", 0.99),
                ("0", 8e-9),
            ] {
                let case = format!("{mask:#06b} CH{} {sweep} {arg}", source + 1);
                let line = format!(":TRIG:HOLD {arg};:TRIG:HOLD?");
                assert_eq!(q(&mut s, &line).parse::<f32>().unwrap(), expected, "{case}");
                assert_eq!(q(&mut s, ":SYST:ERR?"), "0,\"No error\"", "{case}");
                let before = Mho.want(&s.ui.m);
                s.ui.step(0.02);
                assert_eq!(q(&mut s, ":TRIGger:HOLDoff?").parse::<f32>().unwrap(), expected, "{case}");
                assert_eq!(before.holdoff, f64::from(expected), "{case}");
                assert_eq!(lock(&out).want.as_ref(), Some(&before), "{case}");
            }
        }
    }
}

/// `set` and then `query`, in one line or two, before the screen's step: the answer then and after the step. The
/// step holds nothing more: it publishes the request the command left.
fn answered(s: &mut Screen, set: &str, query: &str, same_line: bool) -> (String, String) {
    let first = if same_line {
        q(s, &format!("{set};{query}"))
    } else {
        s.scpi_line(set);
        q(s, query)
    };
    let held = Mho.want(&s.ui.m);
    s.ui.step(0.02);
    assert_eq!(Mho.want(&s.ui.m), held, "{set}: held at the command");
    (first, q(s, query))
}

/// For every layout `cases` gives (mask, source, the setting, the query, the answer that states the setting as
/// written): the answer before the step is the one after it, in one line and in two. How many answers differ from
/// the setting as written.
fn held_answers(tdiv: f32, depth: u64, cases: impl Fn(u32, usize) -> Vec<(String, String, String)>) -> usize {
    let mut held = 0;
    for (mask, source) in layouts() {
        for (set, query, written) in cases(mask, source) {
            for same_line in [true, false] {
                let case = format!("{mask:#06b} CH{} {set} {query} same_line={same_line}", source + 1);
                let mut s = running(&Default::default(), mask, source, tdiv, depth);
                let (before, after) = answered(&mut s, &set, &query, same_line);
                assert_eq!(before, after, "{case}: before the step as after it");
                held += usize::from(before != written);
            }
        }
    }
    held
}

// Break it catches (G-ACQ-73): a time base the own path does not cover (50 ms/div: the record and AUTO's timeout
// beyond the capture's limit) answered by `:TIMebase:SCALe?` as written until the screen's next step instead of the
// 20 ms/div it holds; a time base answered otherwise than the step then holds it; one layout or source only.
#[test]
fn a_held_time_base_is_answered_as_held() {
    let held =
        held_answers(20e-3, 10_000, |_, _| vec![(":TIM:SCAL 5e-2".into(), ":TIM:SCAL?".into(), "5.000000E-02".into())]);
    assert!(held > 0);
    let mut s = running(&Default::default(), 1, 0, 20e-3, 10_000);
    assert_eq!(answered(&mut s, ":TIM:SCAL 5e-2", ":TIM:SCAL?", true).0, "2.000000E-02", "one input alone");
}

// Break it catches (G-ACQ-73): Peak where the layout covers Normal only (three or four inputs) answered by
// `:ACQuire:TYPE?` as PEAK until the screen's next step instead of NORM; Peak put back where it is covered; one layout
// or source only.
#[test]
fn a_held_acquisition_mode_is_answered_as_held() {
    let held = held_answers(200e-6, 10_000, |_, _| vec![(":ACQ:TYPE PEAK".into(), ":ACQ:TYPE?".into(), "PEAK".into())]);
    for (mask, source) in layouts() {
        let peak = own_shape_of(mask, source).supports_processing(ff::Processing::Peak);
        let mut s = running(&Default::default(), mask, source, 200e-6, 10_000);
        let answer = answered(&mut s, ":ACQ:TYPE PEAK", ":ACQ:TYPE?", true).0;
        assert_eq!(answer, if peak { "PEAK" } else { "NORM" }, "{mask:#06b} CH{}", source + 1);
    }
    assert!(held > 0);
}

fn own_shape_of(mask: u32, source: usize) -> ff::AcquisitionShape {
    crate::board::mho::own_shape(mask, source)
}

// Break it catches (G-ACQ-73): an offset beyond the input's limit or a trigger level beyond the source's answered by
// `:CHANnel<n>:OFFSet?` or `:TRIGger:EDGE:LEVel?` as written until the screen's next step instead of the limit the
// step holds them to; an input or a layout left out.
#[test]
fn a_held_offset_and_level_are_answered_as_held() {
    let held = held_answers(200e-6, 10_000, |mask, _| {
        let mut cases: Vec<_> = (0..4)
            .filter(|c| mask & (1 << c) != 0)
            .map(|c| (format!(":CHAN{}:OFFS 100", c + 1), format!(":CHAN{}:OFFS?", c + 1), "1.000000E+02".into()))
            .collect();
        cases.push((":TRIG:EDGE:LEV 100".into(), ":TRIG:EDGE:LEV?".into(), "1.000000E+02".into()));
        cases
    });
    let cases = layouts().map(|(mask, _)| mask.count_ones() as usize + 1).sum::<usize>() * 2;
    assert_eq!(held, cases, "every offset and level held");
}

// Break it catches (G-ACQ-73): an input switched on outside the started layout or a trigger source outside it
// answered by `:CHANnel<n>:DISPlay?` or `:TRIGger:EDGE:SOURce?` as written until the screen's next step instead of
// the input off and the source the step puts back; a layout or an input left out.
#[test]
fn a_held_input_and_trigger_source_are_answered_as_held() {
    let held = held_answers(200e-6, 10_000, |mask, _| {
        let mut cases = Vec::new();
        for c in (0..4).filter(|c| mask & (1 << c) == 0) {
            cases.push((format!(":CHAN{}:DISP ON", c + 1), format!(":CHAN{}:DISP?", c + 1), "1".into()));
            cases.push((format!(":TRIG:EDGE:SOUR CHAN{}", c + 1), ":TRIG:EDGE:SOUR?".into(), format!("CHAN{}", c + 1)));
        }
        cases
    });
    let cases = layouts().map(|(mask, _)| 4 - mask.count_ones() as usize).sum::<usize>() * 2 * 2;
    assert_eq!(held, cases, "every input and source held");
}

// Break it catches (G-ACQ-73): the time base that takes 1 GSa/s (1 us/div at 10k, one input) answered by
// `:CHANnel<n>:BWLimit?` at the band asked until the screen's next step, instead of the 20 MHz the step holds every
// input to there; an input left out.
#[test]
fn the_1_gsas_band_hold_is_answered_at_once() {
    for source in 0..4 {
        for same_line in [true, false] {
            let case = format!("CH{} same_line={same_line}", source + 1);
            let mut s = running(&Default::default(), 1 << source, source, 2e-6, 10_000);
            let query = format!(":CHAN{}:BWL?", source + 1);
            assert_ne!(q(&mut s, &query), "20M", "{case}: 500 MSa/s");
            let (before, after) = answered(&mut s, ":TIM:SCAL 1e-6", &query, same_line);
            assert_eq!((before.as_str(), after.as_str()), ("20M", "20M"), "{case}");
        }
    }
}

// Break it catches: a line of two settings held as one (the step's view of both at once) instead of one command after
// the other as separate lines are: from 2 us/div and 1k on one input, `:TIMebase:SCALe 2e-8;:ACQuire:MDEPth 10K`
// holds 1k to 10k at 20 ns/div, then replaces the held request with an explicit 10k.
// `:ACQuire:TYPE HRES;:ACQuire:MDEPth AUTO` keeps High res and Auto whether it is one
// line or two. Also the outcome depending on the line's split.
#[test]
fn a_line_of_settings_is_held_one_command_at_a_time() {
    for source in 0..4 {
        let mut outcomes = Vec::new();
        for lines in [&[":TIM:MAIN:SCAL 2e-8;:ACQ:MDEP 10K"][..], &[":TIM:MAIN:SCAL 2e-8", ":ACQ:MDEP 10K"][..]] {
            let mut s = running(&Default::default(), 1 << source, source, 2e-6, 1000);
            for line in lines {
                s.scpi_line(line);
            }
            s.ui.step(0.02);
            outcomes.push(q(&mut s, ":TIM:SCAL?;:ACQ:MDEP?"));
        }
        assert_eq!(outcomes[0], outcomes[1], "CH{}: one line as two", source + 1);
        assert_eq!(outcomes[0], "2.000000E-08;1.000000E+04", "CH{}", source + 1);
        // High res, then Auto: High res and Auto kept in either split
        let mut depths = Vec::new();
        for lines in [&[":ACQ:TYPE HRES;:ACQ:MDEP AUTO"][..], &[":ACQ:TYPE HRES", ":ACQ:MDEP AUTO"][..]] {
            let mut s = running(&Default::default(), 1 << source, source, 200e-6, 10_000);
            for line in lines {
                s.scpi_line(line);
            }
            s.ui.step(0.02);
            depths.push((s.ui.m.acq, s.ui.m.mdepth));
        }
        assert_eq!(depths, [(crate::model::AcqMode::HiRes, 0); 2], "CH{}: Auto kept", source + 1);
    }
}

/// What the screen and the owner's shared state show of a Single, a receipt, a claim, a FORCE and a generation.
#[derive(Debug, PartialEq)]
struct Seen {
    stamp: u64,
    revision: u64,
    published: String,
    hold: bool,
    force: bool,
    average: String,
    run: RunState,
    records: u64,
    receipts: Vec<crate::ui::OperationState>,
    /// the owner's pass, where one ran just before
    pass: String,
    /// the screen's settings, after a step
    settings: Option<crate::model::Model>,
}

fn seen(s: &Screen, out: &HwShared, receipts: &[crate::ui::Operations]) -> Seen {
    let g = lock(out);
    let r = &g.mho_raw;
    Seen {
        stamp: s.ui.m.hw_stamp,
        revision: r.revision,
        published: format!("{:?} {}", g.want, g.stamp),
        hold: g.hold,
        force: g.force,
        average: format!("{:?} {:?} {:?} {}", r.average_generation, r.average_stop, r.average_abort, g.avg_clear),
        run: s.ui.m.run,
        records: s.ui.counts.records,
        receipts: receipts.iter().map(|o| o.state(&s.ui)).collect(),
        pass: String::new(),
        settings: None,
    }
}

/// `seen` after a step: the screen's settings too.
fn stepped(s: &Screen, out: &HwShared, receipts: &[crate::ui::Operations]) -> Seen {
    Seen { settings: Some(s.ui.m.clone()), ..seen(s, out, receipts) }
}

#[derive(Clone, Copy, Debug)]
enum Before {
    /// running, a record of the request taken
    Running,
    /// a Single the owner has looked at, waiting for its trigger (2 us/div, 1k, -4 us)
    Single,
    /// a counted Average Single claimed by the owner, the line given after its first read
    Counted,
    /// stopped, holding the record taken while running
    Stopped,
}

/// `line` given from `start`, the screen's step after it, the owner's pass and the step after that: what is seen at
/// each, with the holds of a remote setting at the command or (`at_command` false) at the step, as before.
fn outcome(start: Before, line: &'static str, at_command: bool) -> Vec<Seen> {
    crate::board::mho::test_own_hold(FIXTURE_MASK, FIXTURE_CHANNEL);
    crate::board::mho::test_remote_holds_off(!at_command);
    let out: HwShared = Default::default();
    let mut views = Vec::new();
    let (s, mut o, mut b) = match start {
        Before::Running => {
            let s = screen(&out, Kind::Edge, false);
            let (mut o, mut b) = (owner(Kind::Edge), Board { ready: 1, ..Default::default() });
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            s.borrow_mut().ui.step(0.02);
            (s, o, b)
        }
        Before::Stopped => {
            let s = screen(&out, Kind::Edge, false);
            let (mut o, mut b) = (owner(Kind::Edge), Board { ready: 1, ..Default::default() });
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Published(1));
            s.borrow_mut().ui.step(0.02);
            s.borrow_mut().edit(":STOP");
            assert_eq!(o.pass(&mut b, &out, &mut ok).unwrap(), Pass::Held);
            for _ in 0..3 {
                s.borrow_mut().ui.step(0.02);
            }
            let screen = s.borrow();
            assert!(screen.ui.m.run == RunState::Stop && screen.ui.counts.records == 1, "the record held");
            drop(screen);
            (s, o, b)
        }
        Before::Single => {
            let s = super::effective::single_at(&out, 2e-6, 1000, -4e-6);
            let o = owner(Kind::Edge);
            assert!(asked(&out, o.scope(), o.primary).is_some_and(|a| a.single));
            (s, o, Board { ready: 1, ..Default::default() })
        }
        Before::Counted => {
            let s = screen(&out, Kind::Counted, true);
            let edit = s.clone();
            let mut b = Board {
                ready: 1,
                counted_gate: true,
                after_read: Some(Box::new(move || edit.borrow_mut().scpi_line(line))),
                ..Default::default()
            };
            let mut o = owner(Kind::Counted);
            let receipt = s.borrow().ui.scpi_operations();
            let pass = format!("{:?}", o.pass(&mut b, &out, &mut ok));
            views.push(Seen { pass, ..seen(&s.borrow(), &out, std::slice::from_ref(&receipt)) });
            s.borrow_mut().ui.step(0.02);
            views.push(stepped(&s.borrow(), &out, &[receipt]));
            crate::board::mho::test_remote_holds_off(false);
            return views;
        }
    };
    let before = s.borrow().ui.scpi_operations();
    s.borrow_mut().scpi_line(line);
    let after = s.borrow().ui.scpi_operations();
    let receipts = [before, after];
    views.push(seen(&s.borrow(), &out, &receipts));
    s.borrow_mut().ui.step(0.02);
    views.push(stepped(&s.borrow(), &out, &receipts));
    b.ready = 1;
    let pass = format!("{:?}", o.pass(&mut b, &out, &mut ok));
    views.push(Seen { pass, ..stepped(&s.borrow(), &out, &receipts) });
    s.borrow_mut().ui.step(0.02);
    views.push(stepped(&s.borrow(), &out, &receipts));
    crate::board::mho::test_remote_holds_off(false);
    views
}

// Break it catches: the holds taken at the command cancelling, keeping, re-arming or advancing anything otherwise than
// the step's holds did: a Single's stamp, its receipt or the one of a Single given in the line, the published request
// and its generation, the hold of STOP, a FORCE, the counted Average claim and its stop or abort, the Average clear,
// the records taken, the screen's settings after the step; for an edit the holds put back (G-ACQ-67), one within the
// same sample (G-ACQ-62), a real change, a position beyond the record, a Single before or after a setting in one line,
// RUN, STOP, FORCE and CLEAR, from a running acquisition, a waiting Single, a claimed counted Average Single and STOP
// with the record held.
#[test]
fn holds_at_the_command_move_nothing_the_step_did_not() {
    use Before::*;
    let edits = [
        ":CHAN4:DISP OFF",
        ":CHAN4:COUP DC50",
        ":CHAN4:BWL 250M",
        ":TIM:OFFS -4.009e-6",
        ":TIM:OFFS -4.02e-6",
        ":TIM:OFFS 1",
        ":TRIG:EDGE:SOUR CHAN1",
        ":TRIG:EDGE:LEV 100",
    ];
    let lines = [
        ":SING;:CHAN4:DISP OFF",
        ":CHAN4:DISP OFF;:SING",
        ":SING;:TIM:OFFS 1",
        ":TIM:OFFS 1;:SING",
        ":SING;:TIM:OFFS -4.009e-6",
        ":RUN",
        ":STOP",
        ":STOP;:RUN",
        ":RUN;:STOP",
        ":TFOR",
        ":CLE",
        ":STOP;:TIM:OFFS 1;:RUN",
    ];
    for start in [Running, Single, Stopped] {
        for line in edits.iter().chain(&lines) {
            assert_eq!(outcome(start, line, true), outcome(start, line, false), "{start:?} {line}");
        }
    }
    for line in [
        ":TIM:OFFS 5e-8",
        ":TIM:OFFS 1e-6",
        ":TIM:OFFS 1",
        ":CHAN4:DISP OFF",
        ":CHAN4:BWL 250M",
        ":ACQ:AVER:HARD OFF",
        ":ACQ:SEGM 10",
        ":ACQ:HRES:PROF 8",
        ":ACQ:AVER 64",
        ":STOP",
    ] {
        assert_eq!(outcome(Counted, line, true), outcome(Counted, line, false), "Counted {line}");
    }
}

/// `line`'s answers to `query` after the screen's step, from the inputs of `mask` triggered by `source` at `tdiv` and
/// `depth` points: with the holds at the command, and (`at_command` false) at the step only, as before.
fn after_line(
    mask: u32,
    source: usize,
    (tdiv, depth): (f32, u64),
    line: &str,
    query: &str,
    at_command: bool,
) -> String {
    crate::board::mho::test_remote_holds_off(!at_command);
    let mut s = running(&Default::default(), mask, source, tdiv, depth);
    s.scpi_line(line);
    s.ui.step(0.02);
    crate::board::mho::test_remote_holds_off(false);
    q(&mut s, query)
}

/// A setting limited by another, in both orders: `line` gives the limited setting first, `limiting_first` the same
/// commands with the limiting one first. Compare command and step resolution in both orders.
fn both_orders(
    (mask, source): (u32, usize),
    horizontal: (f32, u64),
    (line, limiting_first): (&str, &str),
    query: &str,
) -> [String; 3] {
    let case = format!("{mask:#06b} CH{} {line} | {limiting_first}", source + 1);
    let held = after_line(mask, source, horizontal, line, query, true);
    let before = after_line(mask, source, horizontal, line, query, false);
    let first = after_line(mask, source, horizontal, limiting_first, query, true);
    let first_before = after_line(mask, source, horizontal, limiting_first, query, false);
    assert_eq!(first, first_before, "{case}: the limiting setting first gives what the step gave");
    assert_eq!(held, before, "{case}: the final view applies to either grouping");
    [held, before, first]
}

fn answers(a: [&str; 3]) -> [String; 3] {
    a.map(String::from)
}

// Each command answers within the current limits. A wider range releases the original request.
#[test]
fn a_setting_limited_by_another_is_held_against_the_limit_in_force() {
    for (mask, source) in layouts() {
        for c in (0..4).filter(|c| mask & (1 << c) != 0) {
            let n = c + 1;
            for limiting in [format!(":CHAN{n}:SCAL 1"), format!(":CHAN{n}:PROB 10")] {
                let (line, first) = (format!(":CHAN{n}:OFFS 5;{limiting}"), format!("{limiting};:CHAN{n}:OFFS 5"));
                for cmd in [&line, &first] {
                    for remote in [false, true] {
                        let got = after_line(mask, source, (200e-6, 10_000), cmd, &format!(":CHAN{n}:OFFS?"), remote);
                        assert_eq!(got, "5.000000E+00", "{mask} {source} {cmd} {remote}");
                    }
                }
            }
        }
    }
    for (mask, source) in layouts() {
        let n = source + 1;
        let line = format!(":TRIG:EDGE:LEV 3;:CHAN{n}:SCAL 1");
        let first = format!(":CHAN{n}:SCAL 1;:TRIG:EDGE:LEV 3");
        let level = both_orders((mask, source), (200e-6, 10_000), (&line, &first), ":TRIG:EDGE:LEV?");
        let line = ":TIM:OFFS 0.2;:TIM:SCAL 0.02;:ACQ:MDEP 100M";
        let first = ":TIM:SCAL 0.02;:ACQ:MDEP 100M;:TIM:OFFS 0.2";
        let position = both_orders((mask, source), (2e-6, 10_000), (line, first), ":TIM:OFFS?");
        assert_eq!(level, answers(["3.000000E+00"; 3]), "{mask} CH{n}");
        assert_eq!(position, answers(["9.9999994E-02"; 3]), "{mask} CH{n}");
    }
}

// Break it catches: a time base and a depth in one line ending at another time base, depth or rate in one order than
// in the other, or at another time base than stock's; the line's answer other than the settled one; a layout or an
// input left out. On an MHO984 on 2026-12-18 with CH1 alone, from 2 us/div at 10k,
// `:TIMebase:MAIN:SCALe 1e-6;:ACQuire:MDEPth 1K` gave 2 us/div (half a sample per pixel at 50 MSa/s was held) where
// the stock system keeps 1 us/div at 50 MSa/s; with CH1+CH4 at 10M, `:TIMebase:MAIN:SCALe 0.0002` gave 2 ms/div where
// the stock system keeps 200 us/div at 2 GSa/s, which the own path takes at 500 MSa/s. As the remote holds take the
// line one command at a time, and the step after it.
#[test]
fn a_time_base_and_a_depth_give_stocks_time_base_in_either_order() {
    let at = |mask: u32, source: usize, (tdiv, depth): (f32, u64), line: &str| {
        let mut s = running(&Default::default(), mask, source, tdiv, depth);
        let answer = q(&mut s, &format!("{line};:TIM:SCAL?;:ACQ:MDEP?;:ACQ:SRAT?"));
        s.ui.step(0.02);
        let settled = q(&mut s, ":TIM:SCAL?;:ACQ:MDEP?;:ACQ:SRAT?");
        assert_eq!(answer, settled, "{mask:#06b} CH{} {line}: the line's answer", source + 1);
        settled
    };
    for (mask, source) in layouts() {
        let case = format!("{mask:#06b} CH{}", source + 1);
        // stock's rates where they are covered: 50 MSa/s at 1k and 1 us/div, 5 MSa/s at 10k and 200 us/div
        for line in [":TIM:MAIN:SCAL 1e-6;:ACQ:MDEP 1K", ":ACQ:MDEP 1K;:TIM:MAIN:SCAL 1e-6"] {
            assert_eq!(
                at(mask, source, (2e-6, 10_000), line),
                "1.000000E-06;1.000000E+03;5.000000E+07",
                "{case} {line}"
            );
        }
        for line in [":ACQ:MDEP 10K;:TIM:OFFS 0;:TIM:MAIN:SCAL 2e-4", ":TIM:MAIN:SCAL 2e-4;:TIM:OFFS 0;:ACQ:MDEP 10K"] {
            assert_eq!(
                at(mask, source, (2e-3, 10_000_000), line),
                "2.000000E-04;1.000000E+04;5.000000E+06",
                "{case} {line}"
            );
        }
        // stock's 2 GSa/s (and 4 or 1 GSa/s): 500 MSa/s and the time base kept
        assert_eq!(
            at(mask, source, (5e-3, 10_000_000), ":TIM:MAIN:SCAL 2e-4"),
            "2.000000E-04;1.000000E+07;5.000000E+08",
            "{case}"
        );
        for line in [":TIM:MAIN:SCAL 2e-4;:ACQ:MDEP 10M", ":ACQ:MDEP 10M;:TIM:MAIN:SCAL 2e-4"] {
            assert_eq!(
                at(mask, source, (5e-3, 10_000), line),
                "2.000000E-04;1.000000E+07;5.000000E+08",
                "{case} {line}"
            );
        }
    }
}

// Break it catches: the 1 GSa/s setting of one input with its Stray file refused moving the time base or holding the
// band (it is taken at 500 MSa/s with the full bandwidth); with the table, other than 1 GSa/s and 20 MHz; a layout
// of two or more inputs taking 1 GSa/s.
#[test]
fn the_one_gigasample_setting_without_its_stray_table_keeps_the_time_base_at_500_msas() {
    for (mask, source) in layouts() {
        for ready in [false, true] {
            crate::board::mho::test_stray_ready(ready);
            let mut s = running(&Default::default(), mask, source, 2e-6, 10_000);
            let answer = q(&mut s, &format!(":TIM:MAIN:SCAL 1e-6;:TIM:SCAL?;:ACQ:SRAT?;:CHAN{}:BWL?", source + 1));
            let one = mask.count_ones() == 1;
            let want = if ready && one { "1.000000E-06;1.000000E+09;20M" } else { "1.000000E-06;5.000000E+08;AUTO" };
            assert_eq!(answer, want, "{mask:#06b} CH{} Stray ready {ready}", source + 1);
        }
        crate::board::mho::test_stray_ready(true);
    }
}

/// The holds a toast names among those a depth and Average can give (a hold's own text can hold a comma).
fn named_holds(toast: Option<String>) -> Vec<&'static str> {
    let toast = toast.unwrap_or_default();
    let named = toast.split_once("not applied: ").map_or("", |(_, holds)| holds);
    hold_reasons(named)
}

fn hold_reasons(named: &str) -> Vec<&'static str> {
    [
        AVERAGE_BOUND,
        LANES,
        MODE,
        "the memory depth above the unit's memory limit",
        "Auto's memory depth",
        "the time base",
    ]
    .into_iter()
    .filter(|hold| named.contains(hold))
    .collect()
}

const AVERAGE_BOUND: &str = "the Average depth (provisional bound)";
const LANES: &str = "the memory depth for the active channels";
const MODE: &str = "the acquisition mode";

/// From `start` points at `tdiv`, `lines` sent one at a time (the screen's holds at each), then the step: the type,
/// depth and rate answered, and the holds named at each line, at the step and in the final depth detail.
fn sent(mask: u32, source: usize, (tdiv, start): (f32, u64), lines: &[&str]) -> (String, Vec<Vec<&'static str>>) {
    let mut s = running(&Default::default(), mask, source, tdiv, start);
    s.ui.take_toast();
    let mut named = Vec::new();
    for line in lines {
        s.scpi_line(line);
        named.push(named_holds(s.ui.take_toast()));
    }
    s.ui.step(0.02);
    named.push(named_holds(s.ui.take_toast()));
    // A second limit on an already held depth changes the detail only.
    // Check that no depth transition repeats, then include the final
    // detail in the comparison of all causes across command orders.
    if let Some(reason) = s.ui.held_depth_reason() {
        let notices = named.iter().filter(|line| line.contains(&LANES) || line.contains(&AVERAGE_BOUND)).count();
        let detail = hold_reasons(reason);
        assert_eq!(notices, usize::from(!detail.is_empty()), "{lines:?}: {named:?}");
        named.push(detail);
    }
    (q(&mut s, ":ACQ:TYPE?;:ACQ:MDEP?;:ACQ:SRAT?"), named)
}

/// The type, depth and rate of an answer of `sent`.
fn type_depth_rate(answer: &str) -> (String, u64, f64) {
    let f: Vec<&str> = answer.split(';').collect();
    (f[0].to_owned(), f[1].parse::<f64>().unwrap() as u64, f[2].parse().unwrap())
}

// Break it catches: an explicit depth taken one way when it is set before Average is entered and another when it is
// set in Average (the stock application's entry cap of 10M on one input and 1M on a pair; on unit 2, 2026-12-19, with
// CH1+CH4 at 200 us/div, `:ACQ:MDEP 10M` then `:ACQ:TYPE AVER` gave 1M), a depth above Average's provisional bound
// kept or taken elsewhere than at the bound (50M on one input, 25M on a pair) while Average stays, the bound kept or
// named where Average is then not covered and Normal takes the depth asked (CH1 at 200 us/div: 100M, not 50M; a pair:
// 50M, not 25M), a depth the pair's lanes do not cover (100M) ending at the bound in one order and at 10k in the other,
// Auto replaced on entering Average (the stock application's 10k) or Average not applied with Auto where its record at
// 500 MSa/s is covered, another hold named in one order than in the other, a time base (20 us, 200 us, 2 ms and
// 20 ms/div), a starting depth (10k, 10M), a layout or a layout of three or four inputs left in Average. Held one
// command at a time, Average at 10M and 200 us/div must return as soon as the depth allows it.
#[test]
fn an_explicit_depth_and_average_end_alike_in_either_order() {
    let bound = |shape: ff::AcquisitionShape| Some(u64::from(ff::average_depth_bound(shape.is_pair())));
    a_depth_and_a_mode_end_alike_in_either_order("AVER", ff::Processing::Average(16), bound, false);
}

// Break it catches: High res entered from Auto taking 1k (the stock application's entry default: at 200 us/div 1k at
// 500 kSa/s where Auto set in High res takes 1M at 500 MSa/s), an explicit depth taken otherwise in High res than when
// it is set before High res, High res with Auto held to Normal where its record at 500 MSa/s is covered, a depth the
// lanes do not cover ending otherwise in one order, another hold named in one order than in the other, a time base
// (20 us, 200 us, 2 ms and 20 ms/div), a starting depth (10k, 10M) or a layout left out, a source left out at Auto or
// 1M at 200 us/div, a layout of three or four inputs left in High res.
#[test]
fn a_depth_and_high_res_end_alike_in_either_order() {
    a_depth_and_a_mode_end_alike_in_either_order("HRES", ff::Processing::HighRes(ff::HighRes::Six), |_| None, true);
}

/// From 10k and 10M at 20 us to 20 ms/div, every depth and Auto set before `:ACQ:TYPE {mode}` and after it end alike
/// on every layout with its first input as the source (with `every_source` also each other input, for Auto and 1M at
/// 200 us/div: the source sets trigger and delay words, not the depth rules): the mode applied where the own path
/// covers it, at the depth asked within the lanes and the mode's `bound`, else Normal below 1 GSa/s; the same
/// final holds. A mode sent first can also give a temporary notice at the starting depth.
fn a_depth_and_a_mode_end_alike_in_either_order(
    mode: &str,
    processing: ff::Processing,
    bound: impl Fn(ff::AcquisitionShape) -> Option<u64>,
    every_source: bool,
) {
    let depth = |text: &str| match text {
        "AUTO" => 0,
        t => t.trim_end_matches(['K', 'M']).parse::<u64>().unwrap() * if t.ends_with('M') { 1_000_000 } else { 1000 },
    };
    let distinct = |named: &[Vec<&'static str>]| {
        let mut all: Vec<&str> = named.concat();
        all.sort_unstable();
        all.dedup();
        all
    };
    let set_mode = format!(":ACQ:TYPE {mode}");
    for (mask, source) in layouts().filter(|&(mask, source)| every_source || source == mask.trailing_zeros() as usize) {
        let first = source == mask.trailing_zeros() as usize;
        let shape = own_shape_of(mask, source);
        let takes = shape.supports_processing(processing);
        let bound = bound(shape).unwrap_or(u64::MAX);
        for start in [10_000, 10_000_000] {
            for tdiv in [20e-6f32, 200e-6, 2e-3, 20e-3] {
                for asked in ["1K", "10K", "1M", "10M", "25M", "50M", "100M", "AUTO"] {
                    if !first && (tdiv != 200e-6 || !matches!(asked, "AUTO" | "1M")) {
                        continue;
                    }
                    let case = format!("{mask:#06b} CH{} from {start} at {tdiv} s/div, {asked} {mode}", source + 1);
                    let set = format!(":ACQ:MDEP {asked}");
                    let at = (tdiv, start);
                    let (depth_first, depth_named) = sent(mask, source, at, &[&set, &set_mode]);
                    let (mode_first, mode_named) = sent(mask, source, at, &[&set_mode, &set]);
                    assert_eq!(depth_first, mode_first, "{case}: both orders");
                    let mut expected = distinct(&depth_named);
                    if takes && mode_named[0].contains(&MODE) {
                        assert_eq!(start, 10_000_000, "{case}: the mode held at its arrival from 10k");
                        if !expected.contains(&MODE) {
                            expected.push(MODE);
                            expected.sort_unstable();
                        }
                    }
                    assert_eq!(expected, distinct(&mode_named), "{case}: the holds named");
                    if start == 10_000 {
                        let line = format!("{set};{set_mode}");
                        let stepped = after_line(mask, source, at, &line, ":ACQ:TYPE?;:ACQ:MDEP?;:ACQ:SRAT?", false);
                        assert_eq!(stepped, depth_first, "{case}: the holds at the step only end alike");
                    }
                    let (kind, got, rate) = type_depth_rate(&depth_first);
                    let named = distinct(&depth_named);
                    let d = depth(asked);
                    let lanes = d.min(100_000_000 / u64::from(shape.lanes()));
                    assert_eq!(named.contains(&LANES), lanes != d, "{case}: {named:?}");
                    match kind.as_str() {
                        k if takes && k == mode => {
                            assert!(rate <= 500e6, "{case}: above 500 MSa/s: {depth_first}");
                            if d != 0 {
                                assert_eq!(got, lanes.min(bound), "{case}: {depth_first}");
                            }
                            assert_eq!(named.contains(&AVERAGE_BOUND), lanes > bound, "{case}: {named:?}");
                            assert!(!named.contains(&MODE), "{case}: {named:?}");
                        }
                        "NORM" => {
                            assert!(named.contains(&MODE) && !named.contains(&AVERAGE_BOUND), "{case}: {named:?}");
                            assert!(d != 0 || !takes, "{case}: the mode with Auto not applied");
                            if shape.lanes() == 1 && tdiv == 2e-3 && lanes == 25_000_000 {
                                assert_eq!((got, rate), (10_000_000, 500e6), "{case}: Normal by fallback");
                            } else if d != 0 {
                                assert_eq!(got, lanes, "{case}: the depth asked, in Normal: {depth_first}");
                            }
                        }
                        _ => panic!("{case}: {depth_first}"),
                    }
                }
            }
        }
    }
}

// Break it catches: Average or High res with Auto depth held to Normal where stock's Auto rate is above the rates the
// own path takes (CH1 at 10 to 100 us/div gave Normal at 1 GSa/s, CH1+CH4 Normal at 500 MSa/s, where Average ran 10k
// before; High res entered from Auto took 1k, at 200 us/div at 500 kSa/s), Auto's record in either taken at another
// rate than stock's where it is admitted or than 500 MSa/s where it is not (never 1 GSa/s), the time base moved, a
// single input, a pair or a source left out.
#[test]
fn average_and_high_res_with_auto_take_autos_record_at_the_rates_admitted_and_keep_the_time_base() {
    let records = [(2e-6f32, 10_000, 5e8), (20e-6, 100_000, 5e8), (200e-6, 1_000_000, 5e8), (2e-3, 1_000_000, 5e7)];
    for (mask, source) in layouts().filter(|&(mask, _)| mask.count_ones() <= 2) {
        for (tdiv, depth, rate) in records.into_iter().chain([(20e-3, 1_000_000, 5e6)]) {
            for mode in ["AVER", "HRES"] {
                let case = format!("{mask:#06b} CH{} at {tdiv} s/div", source + 1);
                for line in [format!(":ACQ:MDEP AUTO;:ACQ:TYPE {mode}"), format!(":ACQ:TYPE {mode};:ACQ:MDEP AUTO")] {
                    let q = ":ACQ:TYPE?;:ACQ:MDEP?;:ACQ:SRAT?";
                    let answer = after_line(mask, source, (tdiv, 10_000), &line, q, true);
                    assert_eq!(type_depth_rate(&answer), (mode.to_owned(), depth, rate), "{case} {line}");
                    let kept = after_line(mask, source, (tdiv, 10_000), &line, ":TIM:SCAL?", true);
                    assert_eq!(kept.parse::<f32>().unwrap(), tdiv, "{case} {line}: the time base");
                }
            }
        }
    }
}

// Break it catches: the High res profile refused outside High res (the stock application's settings conflict, so that
// a profile sent before `:ACQ:TYPE HRES` was refused and one sent after it taken), a profile stored outside High res
// lost or not applied when High res comes, a profile that changes the request in another mode, an error queued, a
// layout (three or four inputs keep Normal and store the profile) or a source left out.
#[test]
fn the_high_res_profile_is_taken_in_any_mode_and_applies_in_high_res() {
    for (mask, source) in layouts() {
        let takes = own_shape_of(mask, source).supports_processing(ff::Processing::HighRes(ff::HighRes::Six));
        for (profile, eight) in [("8", true), ("6", false)] {
            let case = format!("{mask:#06b} CH{} profile {profile}", source + 1);
            let lines = [
                format!(":ACQ:HRES:PROF {profile};:ACQ:TYPE HRES"),
                format!(":ACQ:TYPE HRES;:ACQ:HRES:PROF {profile}"),
            ];
            let answers = lines.map(|line| {
                let mut s = running(&Default::default(), mask, source, 200e-6, 10_000);
                s.ui.m.mho_hires_eight = !eight;
                s.scpi_line(&line);
                s.ui.step(0.02);
                assert_eq!(q(&mut s, ":SYST:ERR?"), "0,\"No error\"", "{case} {line}");
                let applied = crate::board::mho::own_processing(&s.ui.m);
                let profile = if eight { ff::HighRes::Eight } else { ff::HighRes::Six };
                let want = if takes { ff::Processing::HighRes(profile) } else { ff::Processing::Normal };
                assert_eq!(applied, want, "{case} {line}");
                q(&mut s, ":ACQ:TYPE?;:ACQ:HRES:PROF?")
            });
            let mode = if takes { "HRES" } else { "NORM" };
            assert_eq!(answers, [format!("{mode};{profile}"), format!("{mode};{profile}")], "{case}: both orders");
            // in Normal the profile is stored and changes nothing published
            let mut s = running(&Default::default(), mask, source, 200e-6, 10_000);
            s.ui.m.mho_hires_eight = !eight;
            let before = Mho.want(&s.ui.m);
            s.scpi_line(&format!(":ACQ:HRES:PROF {profile}"));
            s.ui.step(0.02);
            assert_eq!(
                q(&mut s, ":ACQ:TYPE?;:ACQ:HRES:PROF?;:SYST:ERR?"),
                format!("NORM;{profile};0,\"No error\""),
                "{case}"
            );
            assert_eq!(Mho.want(&s.ui.m), before, "{case}: nothing published changes in Normal");
        }
    }
}
