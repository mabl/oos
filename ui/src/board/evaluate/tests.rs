// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::hostile::Rng;
use std::collections::BTreeMap;

pub(crate) const SEED: u64 = 0x9002_0003;

/// Check the result independently of the resolver's notice construction. Also compare untouched fields.
pub(crate) fn checked<C>(asked: Settings, context: &C) -> Evaluation<C::Plan>
where
    C: Context,
    C::Plan: std::fmt::Debug + PartialEq,
{
    let result = evaluate(&asked, context).unwrap();
    let e = result.effective;
    let mut before = asked;
    #[cfg(oos_board = "mho")]
    if before.holdoff == 0.0 && e.holdoff == 8e-9 {
        before.holdoff = 8e-9;
    }
    let mut changed = Vec::new();
    macro_rules! compare {
        ($field:expr, $old:expr, $new:expr) => {
            if $old != $new {
                changed.push($field);
                $old = $new;
            }
        };
    }
    for (i, k) in before.inputs.iter_mut().enumerate() {
        let u = e.inputs[i];
        compare!(Field::Enabled(i), k.on, u.on);
        compare!(Field::Coupling(i), k.coupling, u.coupling);
        compare!(Field::Scale(i), k.scale, u.scale);
        compare!(Field::Band(i), k.band, u.band);
        compare!(Field::Offset(i), k.offset, u.offset);
        assert_ne!(u.coupling, Coupling::Dc50);
    }
    compare!(Field::Source, before.source, e.source);
    compare!(Field::Trigger, before.trigger, e.trigger);
    compare!(Field::Condition, before.when, e.when);
    compare!(Field::Mode, before.mode, e.mode);
    compare!(Field::Depth, before.depth, e.depth);
    compare!(Field::Time, before.time, e.time);
    compare!(Field::Level, before.level, e.level);
    compare!(Field::Position, before.delay, e.delay);
    compare!(Field::Segments, before.segments, e.segments);
    compare!(Field::Average, before.avg_hw, e.avg_hw);
    compare!(Field::Logic, before.logic, e.logic);
    compare!(Field::Holdoff, before.holdoff, e.holdoff);
    assert_eq!(before, e);
    changed.sort_unstable();
    assert_eq!(changed, result.holds.iter().map(|h| h.0).collect::<Vec<_>>());
    assert!(result.holds.iter().all(|h| !h.1.is_empty()));
    let again = evaluate(&e, context).unwrap();
    assert_eq!(again.effective, e);
    assert_eq!(again.plan, result.plan);
    assert!(again.holds.is_empty());
    result
}

/// Try subsequences in increasing length. Keep the order and report a shortest failing input.
pub(crate) fn replay<T: Copy + std::fmt::Debug>(
    seed: u64,
    context: impl std::fmt::Debug,
    edits: &[T],
    check: impl Fn(&[T]),
) {
    let fails = |v: &[T]| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(v))).is_err();
    if !fails(edits) {
        return;
    }
    for len in 0..=edits.len() {
        for mask in (0usize..1 << edits.len()).filter(|n| n.count_ones() as usize == len) {
            let v: Vec<_> = edits.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, x)| *x).collect();
            if fails(&v) {
                panic!("seed {seed:#x}, context {context:?}, shortest failing commands {v:?}");
            }
        }
    }
    panic!("non-reproducible failure: {seed:#x} {context:?} {edits:?}");
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Edit {
    Scale(f32),
    Offset(f32),
    Probe(f32),
    Depth(u32),
    Time(usize),
    Level(f32),
    Delay(f32),
    Mode(AcqMode),
}

/// The request copy is test-local. The oracle collects last writes by key, without applying
/// intermediate limits. Reverse the order of whole fields, preserving repeated writes to one key.
pub(crate) fn orders<C>(base: Settings, c: usize, ctx: &C, edits: &[Edit]) -> Evaluation<C::Plan>
where
    C: Context,
    C::Plan: std::fmt::Debug + PartialEq,
{
    use Edit::*;
    let mut by_key = BTreeMap::<_, Vec<_>>::new();
    for &edit in edits {
        let key = match edit {
            Scale(_) => "scale",
            Offset(_) => "offset",
            Probe(_) => "probe",
            Depth(_) => "depth",
            Time(_) => "time",
            Level(_) => "level",
            Delay(_) => "delay",
            Mode(_) => "mode",
        };
        by_key.entry(key).or_default().push(edit);
    }
    let mut oracle = base;
    let last = |key: &str| by_key.get(key).and_then(|v| v.last()).copied();
    if let Some(Scale(x)) = last("scale") {
        oracle.inputs[c].scale = x;
    }
    if let Some(Offset(x)) = last("offset") {
        oracle.inputs[c].offset = x;
    }
    if let Some(Probe(x)) = last("probe") {
        oracle.inputs[c].probe = x;
    }
    if let Some(Depth(x)) = last("depth") {
        oracle.depth = x;
    }
    if let Some(Time(x)) = last("time") {
        oracle.time = x;
    }
    if let Some(Level(x)) = last("level") {
        oracle.level = x;
    }
    if let Some(Delay(x)) = last("delay") {
        oracle.delay = x;
    }
    if let Some(Mode(x)) = last("mode") {
        oracle.mode = x;
    }
    let expected = checked(oracle, ctx);
    let reversed: Vec<_> = by_key.values().rev().flatten().copied().collect();
    for sequence in [edits, &reversed] {
        let mut request = base;
        for &edit in sequence {
            match edit {
                Scale(v) => request.inputs[c].scale = v,
                Offset(v) => request.inputs[c].offset = v,
                Probe(v) => request.inputs[c].probe = v,
                Depth(v) => request.depth = v,
                Time(v) => request.time = v,
                Level(v) => request.level = v,
                Delay(v) => request.delay = v,
                Mode(v) => request.mode = v,
            }
            // A step between commands may observe a refusal. It cannot change the next request.
            let _ = evaluate(&request, ctx);
        }
        assert_eq!(request, oracle);
        assert_eq!(evaluate(&request, ctx).unwrap(), expected);
    }
    expected
}

#[test]
fn finite_factors_cannot_publish_an_infinite_dho_scale() {
    let mut r = Settings::read(&Model::default(), 0.);
    r.inputs[0].scale = 10.;
    r.inputs[0].probe = 1e38;
    let got = evaluate(&r, &Dho { channels: 4 });
    assert!(got.is_err(), "{got:?}");
}

#[test]
fn invalid_front_end_data_cannot_produce_a_plan() {
    let base = Settings::read(&Model::default(), 0.);
    for channels in [0, 1, 3, 5] {
        assert!(evaluate(&base, &Dho { channels }).is_err());
    }
    let ctx = Dho { channels: 4 };
    for c in 0..4 {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0., -1.] {
            let mut r = base;
            r.inputs[c].probe = value;
            assert!(evaluate(&r, &ctx).is_err());
            r = base;
            r.inputs[c].scale = value;
            assert!(evaluate(&r, &ctx).is_err());
            if !value.is_finite() {
                r = base;
                r.inputs[c].offset = value;
                assert!(evaluate(&r, &ctx).is_err());
            }
        }
        let mut r = base;
        r.inputs[c].on = false;
        r.inputs[c].coupling = Coupling::Dc50;
        assert_eq!(checked(r, &ctx).effective.inputs[c].coupling, Coupling::Dc);
    }
}

#[test]
fn dho_limits_use_the_connector_gain_and_restore_tip_volts() {
    use Edit::*;
    let mut rng = Rng::new(SEED);
    let mut base = Settings::read(&Model::default(), 0.0);
    for channels in [2, 4] {
        let ctx = Dho { channels };
        for c in 0..channels {
            base.source = Some(c);
            for (edge, below, above) in [(0.06f32, 2., 12.), (0.26, 12., 56.), (2.65, 56., 550.)] {
                for scale in [edge.next_down(), edge, edge.next_up()] {
                    for probe in [0.1, 1., 10., 100.] {
                        let limit: f32 = probe * if scale < edge { below } else { above };
                        for offset in [limit.next_down(), limit, limit.next_up(), -limit.next_up()] {
                            let mut edits = [Scale(scale), Probe(probe), Offset(offset)];
                            edits.swap(0, rng.below(3));
                            replay(SEED, (channels, c), &edits, |v| {
                                let got = orders(base, c, &ctx, v);
                                // A shorter replay may lose the scale or probe that set the limit.
                                let mut asked = base.inputs[c];
                                for &edit in v {
                                    match edit {
                                        Scale(s) => asked.scale = s,
                                        Offset(x) => asked.offset = x,
                                        Probe(p) => asked.probe = p,
                                        _ => unreachable!(),
                                    }
                                }
                                let band = [0.06, 0.26, 2.65].partition_point(|&s| s <= asked.scale);
                                let bound = [2., 12., 56., 550.][band] * asked.probe;
                                let volts = asked.offset.clamp(-bound, bound);
                                assert_eq!(got.effective.inputs[c].offset, volts);
                                let input = got.plan[c].unwrap();
                                assert_eq!(input.scale, f64::from(asked.scale * asked.probe));
                                assert_eq!(input.offset, f64::from(volts));
                                assert_eq!(input.probe, f64::from(asked.probe));
                                assert!(got.plan[channels..].iter().all(Option::is_none));
                            });
                        }
                    }
                }
            }
            let mut r = base;
            r.inputs[c].probe = 1.;
            r.inputs[c].offset = 3.;
            for (scale, volts) in [(0.1, 3.), (0.05, 2.), (0.1, 3.)] {
                r.inputs[c].scale = scale;
                assert_eq!(checked(r, &ctx).effective.inputs[c].offset, volts);
            }
            let edits =
                [Offset(3.), Scale(0.1), Offset(2.), Time(1), Delay(0.), Level(0.), Mode(AcqMode::Normal), Depth(0)];
            assert_eq!(orders(r, c, &ctx, &edits).effective.inputs[c].offset, 2.);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Group {
    Line,
    Split,
    Stepped,
    Script,
}

pub(crate) const GROUPS: [Group; 4] = [Group::Line, Group::Split, Group::Stepped, Group::Script];

pub(crate) fn send(
    ui: &mut crate::ui::Ui,
    scpi: &mut crate::scpi::Scpi,
    cv: &crate::gfx::Canvas,
    group: Group,
    commands: &[String],
) {
    let line = commands.join(";");
    let lines = if matches!(group, Group::Line) { std::slice::from_ref(&line) } else { commands };
    for command in lines {
        let mut text = command.clone();
        if matches!(group, Group::Script) {
            let crate::cmd::Out::Scpi(_, message) = crate::cmd::run(ui, &format!("scpi answers {command}")) else {
                panic!("no SCPI message for {command}");
            };
            text = message;
        }
        assert!(scpi.exec_line(ui, cv, &text).is_empty());
        if matches!(group, Group::Stepped) {
            ui.step(0.02);
        }
    }
    assert_eq!(scpi.exec_line(ui, cv, ":SYST:ERR?"), b"0,\"No error\"");
}

/// Programs whose intermediate settings all fit. There are no permitted differences here.
/// Use small offsets at either gain, including a repeated write to the same field.
pub(crate) fn programs(seed: u64, channel: usize, mut run: impl FnMut(Group, &[Edit], &[String])) {
    let mut rng = Rng::new(seed);
    let scale = *rng.pick(&[0.1, 0.2, 0.5, 1.]);
    let offset = *rng.pick(&[-0.1, -0.05, 0.05, 0.1]);
    for group in GROUPS {
        for i in 0..3 {
            let mut edits = [Edit::Offset(-offset), Edit::Offset(offset), Edit::Scale(scale)];
            edits[i..].rotate_right(1);
            let commands = edits.map(|e| match e {
                Edit::Scale(s) => format!(":CHAN{}:SCAL {s}", channel + 1),
                Edit::Offset(x) => format!(":CHAN{}:OFFS {x}", channel + 1),
                _ => unreachable!(),
            });
            run(group, &edits, &commands);
        }
    }
}

#[cfg(oos_board = "dho")]
#[test]
fn dho_grouped_commands_agree_with_the_last_writes() {
    let ctx = Dho { channels: crate::model::n_ch() };
    for c in 0..ctx.channels {
        let seed = SEED ^ c as u64;
        programs(seed, c, |group, edits, commands| {
            replay(seed, (ctx, c, group, commands), &[0usize, 1, 2], |indices| {
                let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
                ui.m.ch[c].on = true;
                ui.m.ch[c].probe = 1.;
                ui.m.ch[c].vscale = VSCALES.iter().position(|&s| s == 0.05).unwrap();
                ui.m.ch[c].vfine = 1.;
                ui.m.ch[c].offset = 0.;
                ui.m.trig_src = c;
                let base = Settings::read(&ui.m, 0.);
                let seq: Vec<_> = indices.iter().map(|&i| edits[i]).collect();
                let lines: Vec<_> = indices.iter().map(|&i| commands[i].clone()).collect();
                let expected = orders(base, c, &ctx, &seq);
                send(&mut ui, &mut scpi, &cv, group, &lines);
                let actual = Settings::read(&ui.m, 0.);
                assert_eq!(actual.inputs[c], expected.effective.inputs[c]);
                assert_eq!(checked(actual, &ctx).plan, expected.plan);
                use crate::board::Board;
                let owner = crate::board::board().want(&ui.m);
                let ch = &owner.ch[c];
                assert_eq!(expected.plan[c], Some(DhoInput { scale: ch.scale, offset: ch.offset, probe: ch.probe }));
            });
        });
    }
}

#[cfg(oos_board = "dho")]
#[test]
fn legacy_dho_loses_only_the_listed_offset() {
    // At 50 mV/div the first write is irreversibly clamped before the gain changes.
    const KNOWN: &[(&str, f32, f32)] = &[("offset first", 2., 3.)];
    let mut seen = Vec::new();
    for (name, commands) in
        [("offset first", [":CHAN1:OFFS 3", ":CHAN1:SCAL 0.1"]), ("gain first", [":CHAN1:SCAL 0.1", ":CHAN1:OFFS 3"])]
    {
        for group in GROUPS {
            let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
            ui.m.ch[0].probe = 1.;
            ui.m.ch[0].vscale = VSCALES.iter().position(|&s| s == 0.05).unwrap();
            ui.m.ch[0].vfine = 1.;
            let mut request = Settings::read(&ui.m, 0.);
            request.inputs[0].scale = 0.1;
            request.inputs[0].offset = 3.;
            let expected = checked(request, &Dho { channels: crate::model::n_ch() });
            send(&mut ui, &mut scpi, &cv, group, &commands.map(String::from));
            let actual = ui.m.ch[0].offset;
            let wanted = expected.effective.inputs[0].offset;
            let mut observed = Settings::read(&ui.m, ui.m.holdoff.into());
            observed.inputs[0].offset = wanted;
            assert_eq!(observed, expected.effective, "{group:?} {name}");
            assert_eq!(wanted, 3.);
            let diff = (name, actual, wanted);
            assert_eq!(actual != wanted, KNOWN.iter().any(|k| k.0 == name), "{group:?}");
            if actual != wanted && !seen.contains(&diff) {
                seen.push(diff);
            }
        }
    }
    assert_eq!(seen, KNOWN);
}

#[test]
fn relative_time_steps_are_sequential() {
    let mut ui = crate::ui::testkit::demo_ui();
    ui.m.zoom = false;
    ui.m.tscale = 12;
    let mut requested = 12;
    for n in [1, -2, 3, -1] {
        crate::cmd::run(&mut ui, &format!("knob hscale {n}"));
        requested -= n;
        assert_eq!(ui.m.tscale, requested as usize);
    }
}
