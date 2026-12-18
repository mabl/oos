// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The acquisition identity has one writer: `publish_hw` sets `Shared::want` and `Shared::stamp`, the rest of
//! `ui/src` only reads them. A scan of the sources, as `board::boundary` does for the board: a second writer could
//! hand the acquisition thread settings whose stamp did not move with them, which no test on the host would see.

use std::path::{Path, PathBuf};

/// The production code of a file: up to its first inline test module, without comment lines (`board::boundary`).
fn production(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let end = lines
        .windows(2)
        .position(|w| w[0].trim() == "#[cfg(test)]" && w[1].trim_start().starts_with("mod ") && w[1].ends_with('{'))
        .unwrap_or(lines.len());
    lines[..end].iter().map(|l| if l.trim_start().starts_with("//") { "" } else { l }).collect()
}

/// `text` ends in a lock of the shared state: `hw(..)` or `lock(..)` of what the tree calls it (`out` on the board's
/// side, `shared` or `sh` on the screen's).
fn locks_shared(text: &str) -> bool {
    let Some(k) = ["hw(", "lock("].iter().filter_map(|c| text.rfind(c).map(|k| k + c.len())).max() else {
        return false;
    };
    let arg = text[k..].split(')').next().unwrap_or("").trim_start_matches('&');
    ["out", "shared", "sh"].contains(&arg.rsplit('.').next().unwrap_or(""))
}

/// The lines (1-based) of `code` that write `want` or `stamp` of the shared state: through a guard bound from its
/// lock, a parameter `&mut Shared`, or the lock itself; by assignment, in a tuple assignment, as `&mut`, or by a
/// mutating call of the `Option`.
fn writes(code: &[&str]) -> Vec<usize> {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut guards: Vec<&str> = Vec::new();
    for l in code {
        if let Some((name, rhs)) = l.trim_start().strip_prefix("let mut ").and_then(|r| r.split_once(" = ")) {
            if locks_shared(rhs) {
                guards.push(name.trim());
            }
        }
        for (k, _) in l.match_indices(": &mut ") {
            let ty = l[k + 7..].trim_start_matches("crate::").trim_start_matches("board::");
            if ty.starts_with("Shared") && !ty[6..].starts_with(ident) {
                guards.push(&l[l[..k].rfind(|c: char| !ident(c)).map_or(0, |s| s + 1)..k]);
            }
        }
    }
    let mut found = Vec::new();
    for (n, l) in code.iter().enumerate() {
        for field in [".want", ".stamp"] {
            for (k, _) in l.match_indices(field) {
                let rest = &l[k + field.len()..];
                let start = l[..k].rfind(|c: char| !ident(c)).map_or(0, |s| s + 1);
                let shared = if l[..k].ends_with(')') {
                    locks_shared(&l[..k])
                } else {
                    !l[..start].ends_with('.') && guards.contains(&&l[start..k])
                };
                let tuple = l.trim_start().starts_with('(') && l.find(") = ").is_some_and(|e| e > k);
                let write = (rest.trim_start().starts_with('=') && !rest.trim_start().starts_with("=="))
                    || ["+=", "-=", ".take(", ".replace(", ".insert(", ".get_or_insert", ".as_mut("]
                        .iter()
                        .any(|w| rest.trim_start().starts_with(w))
                    || l[..start].ends_with("&mut ")
                    || tuple;
                if shared && write && !rest.starts_with(ident) {
                    found.push(n + 1);
                }
            }
        }
    }
    found
}

/// Every write of `Shared::want` and `Shared::stamp` in the production code of `ui/src` is in `board::request::publish_hw`.
/// Tests may set them up as the acquisition thread's counterpart.
#[test]
fn only_publish_hw_writes_the_acquisition_identity() {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    // The folders of test modules, including the children in `name/` of an inline `#[cfg(test)] mod name {`.
    let mut test_only = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        let dir = match f.file_stem().and_then(|s| s.to_str()) {
            Some("main" | "mod") => f.parent().unwrap().to_path_buf(),
            _ => f.with_extension(""),
        };
        for w in text.lines().collect::<Vec<_>>().windows(2) {
            if let Some(n) =
                w[1].trim().strip_prefix("mod ").and_then(|r| r.strip_suffix(';').or_else(|| r.strip_suffix(" {")))
            {
                if w[0].trim() == "#[cfg(test)]" {
                    test_only.push(dir.join(n));
                }
            }
        }
    }
    let (mut bad, mut owner) = (Vec::new(), Vec::new());
    for f in files.iter().filter(|f| !test_only.iter().any(|t| f.with_extension("").starts_with(t))) {
        let text = std::fs::read_to_string(f).unwrap();
        let code = production(&text);
        let rel = f.strip_prefix(&src).unwrap().display().to_string();
        let body =
            code.iter().position(|l| l.starts_with("pub(crate) fn publish_hw(")).filter(|_| rel == "board/request.rs");
        let end = body.and_then(|b| code[b..].iter().position(|l| *l == "}").map(|e| b + e));
        for n in writes(&code) {
            match (body, end) {
                (Some(b), Some(e)) if n - 1 > b && n - 1 < e => owner.push(code[n - 1].trim().to_string()),
                _ => bad.push(format!("{rel}:{n}: {}", code[n - 1].trim())),
            }
        }
    }
    assert!(bad.is_empty(), "the acquisition identity written outside board::request::publish_hw:\n{}", bad.join("\n"));
    // the scan sees what it is meant to see: all three writes of the owner, and every form of a write
    assert_eq!(owner, ["g.want = None;", "g.stamp = m.hw_stamp;", "g.want = Some(board().want(m));"]);
    assert!(test_only.iter().any(|t| t.ends_with("wave/identity_tests")), "{test_only:?}");
    let sample = "let mut g = hw(shared);\ng.want = None;\n(g.hold, g.stamp) = (true, 1);\ng.want.take();\n\
                  lock(&out).stamp = 2;\nstd::mem::swap(&mut g.want, &mut w);\nfn f(s: &mut crate::board::Shared) {\n\
                  s.stamp += 1;\ng.seg.want = None;\nlet a = g.stamp == s.stamp;\nr.stamp = 3;\ng.wanted = 1;\n}\n\
                  let mut v = lock(&self.view);\nv.stamp = 4;";
    assert_eq!(writes(&production(sample)), [2, 3, 4, 5, 6, 8]);
}

fn frame(stamp: u64, seq: u64) -> crate::board::Frame {
    let (n, dt) = (12_500, 0.8e-9);
    crate::board::Frame {
        stamp,
        seq,
        dt,
        pre: n / 2,
        ch: [vec![0.5; n], Vec::new(), Vec::new(), Vec::new()],
        acq: (1.0 / dt, n),
        ..Default::default()
    }
}

#[test]
fn earlier_settings_cannot_refill_the_view_published_on_run_release() {
    use super::{Model, Rng, Source};

    let shared: crate::board::HwShared = Default::default();
    let mut source = Source::Hw { shared: shared.clone(), seen: 0 };
    let counters = Box::leak(Box::new(crate::board::pipe::Counters::default()));
    let pipe = crate::drawpipe::Pipe::start(0, false, counters);
    let mut m = Model::default();
    for (i, ch) in m.ch.iter_mut().enumerate() {
        ch.on = i == 0;
    }
    m.dots = false.into();
    source.hw_hold(&mut m, false, 1, false, false, |m| pipe.set_view(Some(m), 970, 448));
    let old = frame(m.hw_stamp, 1);
    let previous_view = pipe.admits_newest(&old).expect("the old view accepts its own record");

    source.hw_hold(&mut m, true, 1, false, false, |_| panic!("STOP must keep the previous view"));
    m.trig_level += 1.0;
    source.hw_hold(&mut m, false, 1, false, false, |m| pipe.set_view(Some(m), 970, 448));
    let current = frame(m.hw_stamp, 2);
    let released_view = pipe.admits_newest(&current).expect("the released view accepts its own record");
    assert_ne!(released_view, previous_view);
    assert_eq!(pipe.admits_newest(&old), None, "a late old record can refill the released view");

    shared.lock().unwrap().queue.push_back(old);
    let mut rng = Rng::new(1);
    assert!(source.acquire(&m, 0.01, &mut rng).is_none(), "the screen accepted the late old record");
    shared.lock().unwrap().queue.push_back(current);
    assert!(source.acquire(&m, 0.01, &mut rng).is_some(), "the screen rejected the current record");
}

#[test]
fn an_old_single_completion_cannot_stop_a_newer_request() {
    use super::{RunState, Source};
    use crate::ui::{key, Ui};

    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.key(key::SINGLE);
    ui.step(0.05);
    let old = ui.m.hw_stamp;
    ui.key(key::SINGLE);
    ui.step(0.05);
    let current = ui.m.hw_stamp;
    assert_ne!(current, old, "SINGLE must publish a new identity on rearm");
    assert_eq!(ui.m.run, RunState::Run);

    shared.lock().unwrap().queue.push_back(frame(old, 1));
    ui.step(0.05);
    assert_eq!(ui.m.run, RunState::Run, "the older completion stopped the current SINGLE");

    shared.lock().unwrap().queue.push_back(frame(current, 2));
    ui.step(0.05);
    assert_eq!(ui.m.run, RunState::Stop, "the current completion must stop its SINGLE");
}

// Break it catches: RUN after a STOP with the settings unchanged kept the identity of the run before, so a record of
// that run reaching the queue after the release (the STOP's final read, a batch still in flight) passed for the first
// record of the new run, and the measurements took it as a capture of it.
#[test]
fn a_run_with_unchanged_settings_takes_no_record_of_the_run_before() {
    use super::{RunState, Source};
    use crate::ui::{key, Ui};

    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.step(0.05);
    shared.lock().unwrap().queue.push_back(frame(ui.m.hw_stamp, 1));
    ui.step(0.05);
    let shown = |ui: &Ui| ui.meas_shown_frame().map(|(seq, _)| seq);
    assert_eq!(shown(&ui), Some(1), "the record of the first run is shown");
    let before = ui.m.hw_stamp;

    ui.key(key::RUNSTOP);
    ui.step(0.05);
    assert_eq!(ui.m.run, RunState::Stop);
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    ui.step(0.05);
    assert_eq!(ui.m.hw_stamp, before, "STOP with nothing changed keeps the identity of its run");

    ui.key(key::RUNSTOP);
    ui.step(0.05);
    assert_eq!(ui.m.run, RunState::Run);
    assert_ne!(ui.m.hw_stamp, before, "RUN with the same settings must publish an identity of its own");
    {
        let g = shared.lock().unwrap();
        assert!(!g.hold);
        assert_eq!(g.stamp, ui.m.hw_stamp, "the identity is published with the release");
    }

    shared.lock().unwrap().queue.push_back(frame(before, 2));
    ui.step(0.05);
    assert_eq!(shown(&ui), Some(1), "a record of the run before was taken as one of the new run");

    shared.lock().unwrap().queue.push_back(frame(ui.m.hw_stamp, 3));
    ui.step(0.05);
    assert_eq!(shown(&ui), Some(3), "the record of the new run must be taken");
}

// Break it catches: `:RUN` then `:MEASure:ITEM?` in one message after a STOP with the settings unchanged answered at
// once from the stopped capture: the step had not taken the RUN yet, and nothing told the query that the next step
// releases the hold under a new identity (`Source::hw_request_moved`). It waits for a capture of the new run.
#[test]
fn a_query_after_a_run_with_unchanged_settings_waits_for_a_capture_of_the_run() {
    use super::{RunState, Source};
    use crate::scpi::{Program, Scpi};
    use crate::ui::{key, Ui};

    crate::deepmeas::force(Some(false));
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    ui.m.tscale = crate::model::tscales().iter().position(|&x| (x - 1e-6).abs() < 1e-9).unwrap();
    ui.m.ch.iter_mut().enumerate().for_each(|(c, ch)| ch.on = c == 0);
    ui.m.meas.clear();
    ui.m.meas2.clear();
    let (mut s, cv) = (Scpi::open(0), crate::gfx::Canvas::new(crate::ui::W, crate::ui::H));
    let level =
        |stamp, seq, v: f32| crate::board::Frame { ch: [vec![v; 12_500], vec![], vec![], vec![]], ..frame(stamp, seq) };
    let answer = |a: Option<Vec<u8>>| String::from_utf8(a.expect("an answer")).unwrap().trim().parse::<f64>().unwrap();
    ui.step(0.05);
    shared.lock().unwrap().queue.push_back(level(ui.m.hw_stamp, 1, 0.5));
    ui.step(0.05);
    ui.key(key::RUNSTOP);
    ui.step(0.05);
    {
        let mut g = shared.lock().unwrap();
        g.final_ack = g.final_req;
    }
    ui.step(0.05);
    assert_eq!(ui.m.run, RunState::Stop);
    let mut query = Program::new(":RUN;:MEASure:ITEM? VMAX,CHANnel1");
    let early = s.poll_program(&mut ui, &cv, &mut query).map(|a| String::from_utf8(a).unwrap());
    assert!(early.is_none(), "answered on RUN from the capture of the run before: {early:?}");
    ui.step(0.05);
    assert!(s.poll_program(&mut ui, &cv, &mut query).is_none(), "no capture of the new run yet");
    shared.lock().unwrap().queue.push_back(level(ui.m.hw_stamp, 2, 0.8));
    ui.step(0.05);
    assert!((answer(s.poll_program(&mut ui, &cv, &mut query)) - 0.8).abs() < 1e-3);
    crate::deepmeas::force(None);
}
