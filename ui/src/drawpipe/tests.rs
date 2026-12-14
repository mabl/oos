// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The tests of the deposit pipeline (`drawpipe`): the workers, the claims, the mailbox and the merge, the
//! counters, the codes path and `keep_out`, run on the host. A test of a new part of the pipeline goes here.

use super::*;
use oos_hal::dho::hz;
use oos_hal::dho::seq::Settings;

/// A read-out buffer for the tests.
struct Bytes(Vec<u8>);

impl RawBatch for Bytes {
    fn bytes(&self) -> &[u8] {
        &self.0
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

fn fresh() -> &'static Counters {
    Box::leak(Box::default())
}

#[cfg(oos_board = "dho")]
fn dec(s: &Settings, p: &hz::Params) -> DecodeInto {
    let (s, p) = (s.clone(), *p);
    Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::decode_into(c, &s, &p, 0, f))
}

/// A raw batch of `frames` frames, CH1 (and CH2 with `two`): a sine with a rising zero crossing near the hardware
/// trigger point, a per-frame jitter, every fifth frame shifted up, every seventh without the crossing.
fn batch(frames: usize, memsel: u32, two: bool) -> (Vec<u8>, usize, Settings, hz::Params) {
    let r = if two { 2 } else { 1 };
    let p = hz::Params {
        ratio: r,
        rate: 1_250_000_000 / r as u64,
        memsel,
        dot_fs: 800_000,
        seg: 0,
        max_frames: 1000,
        pre: memsel / 2,
        post: memsel / 2,
    };
    let s = Settings { mask: if two { 3 } else { 1 }, window: None, compress: 1, header: false, ..Settings::default() };
    let fb = oos_hal::dho::seq::frame_bytes(&s, &p);
    let mut bytes = Vec::new();
    for k in 0..frames {
        let jit = (k % 7) as f64 * 0.13 - 0.4;
        for i in 0..memsel as usize {
            let ph = (i as f64 - memsel as f64 / 2.0 + jit) / 400.0 * std::f64::consts::TAU;
            for c in 0..r as usize {
                let v = if k % 7 == 6 {
                    0.7
                } else {
                    0.9 * (ph * (1.0 + c as f64 * 0.5)).sin() + if k % 5 == 0 { 0.05 } else { 0.0 }
                };
                bytes.extend(((32768.0 + v * 7500.0) as u16).to_le_bytes());
            }
        }
    }
    assert_eq!(bytes.len(), frames * fb, "frame layout");
    (bytes, fb, s, p)
}

pub(super) fn model(tdiv: f64, two: bool, dots: bool) -> Model {
    let mut m = Model {
        tscale: tscales().iter().position(|&t| (t as f64 - tdiv).abs() < tdiv * 1e-3).unwrap(),
        ..Default::default()
    };
    (m.trig_level, m.dots) = (0.0, dots.into());
    for c in 0..NCH {
        (m.ch[c].on, m.ch[c].offset) = (c == 0 || c == 1 && two, 0.0);
    }
    m
}

/// Frames of channels `mask` (ratio from the mask), `n` points each: per channel a signal from `sig(frame, channel,
/// point)` in volts at 1 V/div (7500 codes per volt).
pub(super) fn frames_of(
    mask: u32,
    n: u32,
    frames: usize,
    sig: &dyn Fn(usize, usize, usize) -> f64,
) -> (Vec<u8>, usize, Settings, hz::Params) {
    let r = hz::ratio(mask);
    let p = hz::Params {
        ratio: r,
        rate: 1_250_000_000 / r as u64,
        memsel: n,
        dot_fs: 800_000 * r as u64,
        seg: 0,
        max_frames: 1000,
        pre: n / 2,
        post: n / 2,
    };
    let s = Settings { mask, window: None, compress: 1, header: false, ..Settings::default() };
    let fb = oos_hal::dho::seq::frame_bytes(&s, &p);
    let map = oos_hal::dho::seq::code_map(mask, s.ch.map(|k| (k.scale, k.offset)));
    let mut bytes = vec![0u8; frames * fb];
    for k in 0..frames {
        for i in 0..n as usize {
            for c in 0..NCH {
                if let Some(wd) = map.word[c] {
                    let x = (32768.0 + sig(k, c, i) * 7500.0).round().clamp(0.0, 65535.0) as u16;
                    let j = k * fb + 2 * (i * r as usize + wd);
                    bytes[j..j + 2].copy_from_slice(&x.to_le_bytes());
                }
            }
        }
    }
    (bytes, fb, s, p)
}

// Break it catches: the workers' codes path (large frames, no per-frame measurements) drawing another picture or
// other trigger statistics than `draw_frame` on every frame, or frames lost on it
#[cfg(oos_board = "dho")]
#[test]
fn batch_picture_from_the_codes_equals_each_frame_drawn() {
    let (w, h) = (970, 448);
    let sig = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 + (k % 7) as f64 * 0.13 - 35_000.0) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU)
            .sin()
            + if k.is_multiple_of(5) { 0.05 } else { 0.0 }
    };
    for (mask, n) in [(1u32, 100_000u32), (3, 70_312), (15, 30_000)] {
        let mut m = model(1e-5, false, false);
        for c in 0..NCH {
            m.ch[c].on = mask & (1 << c) != 0;
        }
        m.meas = Vec::new();
        let (bytes, fb, s, p) = frames_of(mask, n, 9, &sig);
        assert!(fb >= CODES_MIN_BYTES);
        let pipe = Pipe::start(2, false, fresh());
        pipe.set_view(Some(&m), w, h);
        let (cs, cp) = (s.clone(), p);
        let codes: CodesInto =
            Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
        pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 9, 0, dec(&s, &p), Some(codes));
        settle(&pipe);
        let mut got = Phosphor::new(w, h);
        let (mut clear, mut edges, mut off) = (Renew::Keep, [0u64; 4], (0.0, 0.0));
        let n_got = pipe.merge(&mut got, None, &mut clear, &mut edges, &mut off);
        let (want, trig, wedges, woff, _) = reference(&bytes, fb, &s, &p, &m, w, h);
        assert_eq!((n_got.frames, n_got.triggered, edges), (9, trig, wedges), "mask {}", mask);
        assert!((off.0 - woff.0).abs() <= 1e-9 * woff.0.abs().max(1.0) && off.1 == woff.1);
        for c in 0..NCH {
            assert!(got.map[c] == want.map[c], "mask {}: CH{} differs", mask, c + 1);
        }
    }
}

// Break it catches (`draw_frame_codes`): a picture or trigger statistics from the read-out words that differ from
// decoding the frame first (column extremes, join, interleaved channels, the near window, the wide fallback, the
// level of AC and LF-reject trigger coupling from the words), or the codes path taken where it must not be.
#[cfg(oos_board = "dho")]
#[test]
fn drawing_from_the_codes_equals_drawing_the_decoded_frame() {
    let (w, h) = (970, 448);
    let sine = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 - 50_000.0 + (k % 7) as f64 * 0.13) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU)
            .sin()
    };
    let square = |k: usize, c: usize, i: usize| {
        let x = i as f64 + 37.0 * k as f64 + 101.0 * c as f64;
        (if (x / 9_000.0).fract() < 0.5 { 1.2 } else { -1.2 }) + 0.03 * ((i * 7919 + k * 31) % 101) as f64 / 101.0
    };
    let flat = |_k: usize, c: usize, i: usize| 0.2 + 0.001 * (i % 3) as f64 + c as f64 * 0.1;
    let mut taken = 0;
    let mut cases = 0;
    for (mask, n, tdiv) in [
        (1u32, 100_000u32, 1e-5),
        (1, 12_512, 1e-6),
        (3, 70_312, 1e-5),
        (3, 12_512, 1e-6),
        (15, 30_000, 1e-5),
        (5, 25_000, 1e-5),
        (1, 1408, 1e-7),
    ] {
        for (name, sig) in
            [("sine", &sine as &dyn Fn(usize, usize, usize) -> f64), ("square", &square), ("flat", &flat)]
        {
            for (src, dots, coup, limited) in [
                (0usize, false, TrigCoup::Dc, false),
                (1, false, TrigCoup::Dc, false),
                (0, true, TrigCoup::Dc, false),
                (0, false, TrigCoup::Ac, false),
                (0, false, TrigCoup::LfReject, false),
                (0, false, TrigCoup::Dc, true),
            ] {
                let mut m = model(tdiv, false, dots);
                for c in 0..NCH {
                    m.ch[c].on = mask & (1 << c) != 0;
                }
                if limited {
                    // Samples and codes have already passed through these hardware settings. Neither draw path
                    // may condition them again, including subtracting the mean of an AC-coupled channel.
                    m.ch[0].coupling = Coupling::Ac;
                    m.ch[1].bw = BW_20M;
                    m.ch[2].coupling = Coupling::Gnd;
                    m.ch[3].coupling = Coupling::Dc50;
                }
                m.trig_src = src;
                m.trig_coup = coup;
                let (bytes, fb, s, p) = frames_of(mask, n, 6, sig);
                let (mut a, mut b) = (Phosphor::new(w, h), Phosphor::new(w, h));
                let (mut sa, mut sb) = (([0u64; 4], (0.0, 0.0)), ([0u64; 4], (0.0, 0.0)));
                let (mut ta, mut tb) = (0, 0);
                for chunk in bytes.chunks_exact(fb) {
                    let f = crate::board::dho::hw::decode(chunk, &s, &p, 0);
                    ta += draw_frame(&mut a, &m, &f, Some(Stats { edges: &mut sa.0, off: &mut sa.1 })) as u32;
                    let mut g = Frame::default();
                    let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut g).expect("raw frame");
                    assert!(g.ch.iter().all(|v| v.is_empty()) && (g.dt, g.pre, g.acq) == (f.dt, f.pre, f.acq));
                    match draw_frame_codes(
                        &mut b,
                        &m,
                        &g,
                        chunk,
                        &lay,
                        Some(Stats { edges: &mut sb.0, off: &mut sb.1 }),
                    ) {
                        Some(t) => {
                            tb += t as u32;
                            taken += 1;
                        }
                        None => {
                            assert!(
                                dots || f.dt / m.time_per_div() as f64 * w as f64 / HDIV as f64 > 0.5,
                                "{} {} codes path refused",
                                name,
                                mask
                            );
                            tb += draw_frame(&mut b, &m, &f, Some(Stats { edges: &mut sb.0, off: &mut sb.1 })) as u32;
                        }
                    }
                }
                let what =
                    format!("{} mask {} n {} src {} dots {} {:?} limited {}", name, mask, n, src, dots, coup, limited);
                assert_eq!((ta, sa.0), (tb, sb.0), "{}", what);
                assert!(sa.1 == sb.1, "{}: {:?} vs {:?}", what, sa.1, sb.1);
                for c in 0..NCH {
                    assert!(a.map[c] == b.map[c], "{}: CH{} differs", what, c + 1);
                }
                cases += 1;
            }
        }
    }
    assert!(taken > 150, "codes path taken {} times in {} cases", taken, cases);
    // the wide fallback was compared too
    assert!(WIDE.with(|n| n.get()) > 5, "{} wide searches", WIDE.with(|n| n.get()));
}

// Timing guard (tools/perf-guard.sh): a worker frame drawn from the read-out words against decode + draw, lines,
// no per-frame measurements, up to four channels (one walk over the groups for all of them, step 4). The A53 gains
// more than the host (the f32 copy is 2x the read-out per channel).
#[cfg(oos_board = "dho")]
#[test]
#[ignore]
fn perf_guard_codes_per_frame() {
    let (w, h) = (970, 448);
    let sig = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 + (k % 7) as f64 * 0.13) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU).sin()
    };
    let mut worst: f64 = 0.0;
    for (mask, n, tdiv) in [
        (1u32, 100_000u32, 1e-5),
        (3, 70_312, 1e-5),
        (5, 50_000, 1e-5),
        (1, 40_000, 2e-6),
        (15, 30_000, 1e-5),
        (7, 30_000, 1e-5),
    ] {
        let mut m = model(tdiv, false, false);
        for c in 0..NCH {
            m.ch[c].on = mask & (1 << c) != 0;
        }
        let frames = (2_000_000 / (n as usize * 2 * hz::ratio(mask) as usize)).clamp(4, 100);
        let (bytes, fb, s, p) = frames_of(mask, n, frames, &sig);
        let (mut pa, mut pb) = (Phosphor::new(w, h), Phosphor::new(w, h));
        let (mut fa, mut fbm) = (Frame::default(), Frame::default());
        // one round: every frame once (each round's time divided by the frames below)
        let (old, new) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            1,
            || {
                for chunk in bytes.chunks_exact(fb) {
                    crate::board::dho::hw::decode_into(chunk, &s, &p, 0, &mut fa);
                    std::hint::black_box(draw_frame(&mut pa, &m, &fa, None));
                }
            },
            || {
                for chunk in bytes.chunks_exact(fb) {
                    let lay = crate::board::dho::hw::codes_into(chunk, &s, &p, 0, &mut fbm).unwrap();
                    std::hint::black_box(draw_frame_codes(&mut pb, &m, &fbm, chunk, &lay, None).unwrap());
                }
            },
        );
        let (old, new) = (old / frames as u32, new / frames as u32);
        let r = new.as_secs_f64() / old.as_secs_f64();
        worst = worst.max(r);
        assert!(fb >= CODES_MIN_BYTES);
        println!(
            "codes mask {:#x} {} pt: decode + draw {:?}/frame, from the codes {:?}/frame (ratio {:.2})",
            mask, n, old, new, r
        );
    }
    assert!(worst <= 0.9, "drawing from the codes must be cheaper: worst ratio {:.2}", worst);
}

/// Until every batch fed is done (drawn and handed on, or dropped); a batch that is never done hangs the test
/// instead of a deadline a busy computer could miss (ADR 0020).
fn settle(p: &Pipe) {
    while p.live.load(Ordering::Acquire) > 0 {
        std::thread::yield_now();
    }
}

/// Sets wait in the mailbox: the one for the screen, or the staged maps of a batch not whole yet.
fn pending(p: &Pipe) -> bool {
    let mb = p.mail.lock().unwrap();
    mb.full.is_some() || mb.staged.iter().any(|s| s.1.is_some())
}

/// Merges until the mailbox is empty, as the screens after a run do, one set a merge. Returns the sums and the pixels
/// each merge added.
fn merge_all(
    p: &Pipe,
    ph: &mut Phosphor,
    clear: &mut Renew,
    edges: &mut [u64; 4],
    off: &mut (f64, f64),
) -> (Merged, Vec<u64>) {
    let (mut sum, mut px) = (Merged::default(), Vec::new());
    while pending(p) {
        let d = p.merge(ph, None, clear, edges, off);
        (sum.frames, sum.triggered) = (sum.frames + d.frames, sum.triggered + d.triggered);
        crate::framestats::add_folds(&mut sum.folds, &d.folds);
        px.push(d.px);
    }
    sum.px = px.iter().sum();
    (sum, px)
}

/// The same frames one by one: `draw_frame` and the per-frame statistics on every frame.
#[cfg(oos_board = "dho")]
fn reference(
    bytes: &[u8],
    fb: usize,
    s: &Settings,
    p: &hz::Params,
    m: &Model,
    w: usize,
    h: usize,
) -> (Phosphor, u64, [u64; 4], (f64, f64), crate::framestats::Folds) {
    let mut want = Phosphor::new(w, h);
    let (mut trig, mut edges, mut off) = (0, [0u64; 4], (0.0, 0.0));
    let mut folds = crate::framestats::folds_for(m);
    for chunk in bytes.chunks_exact(fb) {
        let f = crate::board::dho::hw::decode(chunk, s, p, 0);
        trig += draw_frame(&mut want, m, &f, Some(Stats { edges: &mut edges, off: &mut off })) as u64;
        crate::framestats::fold_frame(&f, m, &mut folds);
    }
    (want, trig, edges, off, folds)
}

// Break it catches: a batch picture that differs from `draw_frame` on every frame (decode into kept
// vectors, frames claimed by several workers and the helper, dense and sparse frames, dots, two channels),
// trigger or measurement statistics that leave frames out, frames lost or counted twice, a merge that does not
// clear for minimum persistence, a buffer that does not come back.
#[cfg(oos_board = "dho")]
#[test]
fn batch_picture_equals_each_frame_drawn() {
    let (w, h) = (970, 448);
    for (tdiv, memsel, two, dots, workers, helper) in [
        (1e-6, 12_512u32, false, false, 2, false),
        (1e-6, 12_512, true, true, 4, true),
        (1e-7, 1408, false, false, 1, true),
        (2e-8, 400, true, false, 1, true),
    ] {
        let mut m = model(tdiv, two, dots);
        m.meas = vec![
            (Meas::Vpp, crate::model::WaveId::Ch(0)),
            (Meas::Vavg, crate::model::WaveId::Ch(0)),
            (Meas::Vrms, crate::model::WaveId::Ch(1)),
        ];
        let (bytes, fb, s, p) = batch(41, memsel, two);
        let c = fresh();
        let pipe = Pipe::start(workers, false, c);
        pipe.set_view(Some(&m), w, h);
        assert!(pipe.accepting());
        pipe.feed(Box::new(Bytes(bytes[..17 * fb].to_vec())), fb, 17, 0, dec(&s, &p));
        pipe.feed(Box::new(Bytes(bytes[17 * fb..].to_vec())), fb, 24, 0, dec(&s, &p));
        // the acquisition thread's share, as while it waits for the next batch
        let mut hp = Helper::default();
        if helper {
            while pipe.help(&mut hp) {}
        }
        settle(&pipe);
        pipe.help_done(&mut hp);
        let mut got = Phosphor::new(w, h);
        got.map[0][0] = 7;
        let (mut clear, mut edges, mut off) = (Renew::Clear, [0u64; 4], (0.0, 0.0));
        let (n, px) = merge_all(&pipe, &mut got, &mut clear, &mut edges, &mut off);
        let (want, trig, wedges, woff, folds) = reference(&bytes, fb, &s, &p, &m, w, h);
        let what = format!("{} s/div, {} workers, helper {}", tdiv, workers, helper);
        assert_eq!((n.frames, n.triggered), (41, trig), "{}", what);
        assert!(clear == Renew::Keep && trig > 30 && trig < 41, "{}: {} triggered", what, trig);
        // minimum persistence: both batches whole, published together and swapped in, nothing added on the UI's thread
        assert_eq!(px, [0], "{}", what);
        assert_eq!(edges, wedges, "{}", what);
        assert!((off.0 - woff.0).abs() <= 1e-9 * woff.0.abs().max(1.0) && off.1 == woff.1);
        for c in 0..NCH {
            assert!(got.map[c] == want.map[c], "{}: CH{} differs", what, c + 1);
        }
        // per-frame statistics: the same frames counted, sums in another order
        assert_eq!(n.folds.len(), folds.len());
        for ((k, a), (k2, b)) in n.folds.iter().zip(&folds) {
            assert_eq!((k, a.n, a.min, a.max), (k2, b.n, b.min, b.max), "{}", what);
            assert!(
                (a.sum - b.sum).abs() <= 1e-12 * b.sum.abs().max(1.0)
                    && (a.sumsq - b.sumsq).abs() <= 1e-12 * b.sumsq.abs().max(1.0)
            );
        }
        assert!(tdiv < 1e-6 || folds.iter().all(|x| x.1.n > 30), "{}: {:?}", what, folds);
        assert_eq!(c.read(), (0, 0, 0), "{}: nothing dropped", what);
        assert_eq!(c.measured.load(Ordering::Relaxed), folds.first().map_or(0, |x| x.1.n));
        // merged once; both buffers back in the pool
        assert_eq!(pipe.merge(&mut got, None, &mut clear, &mut edges, &mut off), Merged::default());
        let back: Vec<_> = std::iter::from_fn(|| pipe.take_buffer()).collect();
        assert_eq!(back.len(), 2);
        assert!(back.into_iter().all(|b| b.downcast::<Bytes>().is_ok()));
    }
}

// Break it catches (issue #186): frames lost or merged twice while the workers and the helper fold their maps into
// one set and the UI takes it meanwhile, a merge that adds more than one set of maps on the UI's thread, or maps of
// channels that are off.
#[cfg(oos_board = "dho")]
#[test]
fn every_frame_is_merged_once_while_the_workers_fold() {
    let (w, h) = (970, 448);
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(40, 12_512, false);
    let (want, ..) = reference(&bytes, fb, &s, &p, &m, w, h);
    let c = fresh();
    let pipe = Pipe::start(4, false, c);
    pipe.set_view(Some(&m), w, h);
    let rounds = 12u64;
    let mut ph = Phosphor::new(w, h);
    // a channel that is off keeps what it has (persistence)
    ph.map[1][5] = 3;
    let (mut frames, mut merges) = (0, 0);
    let done = std::sync::atomic::AtomicBool::new(false);
    let mut take = |ph: &mut Phosphor| {
        let got = pipe.merge(ph, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
        assert!(got.px <= (w * h) as u64, "{} pixels added", got.px);
        frames += got.frames;
        merges += (got.frames > 0) as u64;
    };
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let mut hp = Helper::default();
            for _ in 0..rounds {
                pipe.feed(Box::new(Bytes(bytes.clone())), fb, 40, 0, dec(&s, &p));
                while pipe.help(&mut hp) {}
                pipe.help_done(&mut hp);
            }
            done.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            take(&mut ph);
        }
    });
    settle(&pipe);
    while pending(&pipe) {
        take(&mut ph);
    }
    assert_eq!((frames, c.read()), (40 * rounds, (0, 0, 0)), "{} merges", merges);
    assert!(ph.map[0].iter().zip(&want.map[0]).all(|(&x, &y)| x as u64 == y as u64 * rounds));
    assert!(ph.map[1].iter().enumerate().all(|(i, &x)| x == if i == 5 { 3 } else { 0 }));
    assert!(ph.map[2..].iter().all(|m| m.iter().all(|&x| x == 0)));
}

// Break it catches: the acquisition thread's share drawn differently from the workers', or not handed to the UI.
#[cfg(oos_board = "dho")]
#[test]
fn the_helper_alone_draws_the_same_picture() {
    let (w, h) = (970, 448);
    for (tdiv, memsel) in [(1e-6, 12_512u32), (1e-7, 1408)] {
        let mut m = model(tdiv, false, false);
        m.meas = vec![(Meas::Vpp, crate::model::WaveId::Ch(0))];
        let (bytes, fb, s, p) = batch(20, memsel, false);
        let pipe = Pipe::start(0, false, fresh());
        pipe.set_view(Some(&m), w, h);
        let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 20, 0, dec(&s, &p), None);
        let mut hp = Helper::default();
        let mut k = 0;
        while pipe.help(&mut hp) {
            k += 1;
            assert!(k < 100);
        }
        drop(b);
        let mut got = Phosphor::new(w, h);
        let n = pipe.merge(&mut got, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
        let (want, trig, ..) = reference(&bytes, fb, &s, &p, &m, w, h);
        assert_eq!((k, n.frames, n.triggered), (20, 20, trig), "{} s/div", tdiv);
        assert!((0..NCH).all(|c| got.map[c] == want.map[c]), "{} s/div", tdiv);
    }
}

// Break it catches: frame 0 of a batch (the frame the FPGA held across the arm, issue #5) drawn in batch mode,
// where the path without batches leaves it out.
#[cfg(oos_board = "dho")]
#[test]
fn frames_before_first_are_left_out() {
    let (w, h) = (970, 448);
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(20, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&m), w, h);
    let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 1, 20, 0, dec(&s, &p), None);
    let mut hp = Helper::default();
    let mut k = 0;
    while pipe.help(&mut hp) {
        k += 1;
        assert!(k < 100);
    }
    drop(b);
    let mut got = Phosphor::new(w, h);
    let n = pipe.merge(&mut got, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
    let (want, trig, ..) = reference(&bytes[fb..], fb, &s, &p, &m, w, h);
    assert_eq!((k, n.frames, n.triggered), (19, 19, trig));
    assert!((0..NCH).all(|c| got.map[c] == want.map[c]));
}

// Break it catches (#441): timed persistence through the batch merge. The picture ages once, before the first maps of
// the screen step are added, and not at all when nothing is merged (no record: the newest trace is held).
#[cfg(oos_board = "dho")]
#[test]
fn a_merge_ages_the_picture_once_before_adding() {
    let (w, h) = (970, 448);
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(20, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&m), w, h);
    // the picture so far: counts on every channel
    let mut got = Phosphor::new(w, h);
    for map in got.map.iter_mut() {
        map.iter_mut().enumerate().for_each(|(i, x)| *x = (i * 37 % 4000) as u16);
    }
    let seed = got.map.clone();
    // nothing to merge: the picture is held, the decay still waits
    let mut renew = Renew::Decay(0.5);
    assert_eq!(pipe.merge(&mut got, None, &mut renew, &mut [0; 4], &mut (0.0, 0.0)), Merged::default());
    assert_eq!(renew, Renew::Decay(0.5));
    assert!(got.map == seed, "aged without a record");
    // a batch: aged by the factor, then its maps added
    let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 20, 0, dec(&s, &p), None);
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    drop(b);
    let n = pipe.merge(&mut got, None, &mut renew, &mut [0; 4], &mut (0.0, 0.0));
    assert_eq!((n.frames, renew), (20, Renew::Keep));
    let (frames, ..) = reference(&bytes, fb, &s, &p, &m, w, h);
    let mut want = Phosphor::new(w, h);
    want.map = seed;
    want.decay(0.5);
    for (c, map) in want.map.iter_mut().enumerate() {
        map.iter_mut().zip(&frames.map[c]).for_each(|(x, y)| *x = x.saturating_add(*y));
    }
    assert!((0..NCH).all(|c| got.map[c] == want.map[c]), "not the picture aged once and the batch added");
}

// Break it catches: frames of older settings drawn, maps of an older mapping merged, frames nobody drew not
// counted, batches taken while the fast path does not apply.
#[cfg(oos_board = "dho")]
#[test]
fn stale_work_is_dropped_and_counted() {
    let (w, h) = (970, 448);
    let mut m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let c = fresh();
    let pipe = Pipe::start(2, false, c);
    let mut ph = Phosphor::new(w, h);
    let merge = |ph: &mut Phosphor| pipe.merge(ph, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
    assert!(!pipe.accepting());
    // settings stamp older than the view's: dropped
    m.hw_stamp = 3;
    pipe.set_view(Some(&m), w, h);
    pipe.feed(Box::new(Bytes(bytes.clone())), fb, 10, 2, dec(&s, &p));
    settle(&pipe);
    assert_eq!(merge(&mut ph), Merged::default());
    assert_eq!(c.read(), (0, 0, 10));
    // every dropped frame is under its cause (ADR 0088 decision 7), and the causes add up to it: an obsolete view
    let cause = |k: Cause| c.by_cause().0[k as usize];
    assert_eq!((cause(Cause::ObsoleteView), c.by_cause().1), (10, 10));
    // drawn, then the mapping changes before the merge: dropped at the merge
    pipe.feed(Box::new(Bytes(bytes.clone())), fb, 10, 3, dec(&s, &p));
    settle(&pipe);
    m.ch[0].offset = 0.5;
    pipe.set_view(Some(&m), w, h);
    assert_eq!(merge(&mut ph), Merged::default());
    assert!(ph.map.iter().all(|x| x.iter().all(|&y| y == 0)));
    assert_eq!(c.read(), (0, 0, 20));
    assert_eq!(cause(Cause::ObsoleteView), 20);
    // a change the drawing does not depend on keeps the maps
    pipe.feed(Box::new(Bytes(bytes.clone())), fb, 10, 3, dec(&s, &p));
    settle(&pipe);
    m.status = TrigStatus::Wait;
    pipe.set_view(Some(&m), w, h);
    assert_eq!(merge(&mut ph).frames, 10);
    // many batches at once: all drawn, nothing more dropped
    let (big, fb2, s2, p2) = batch(200, 12_512, false);
    for _ in 0..6 {
        pipe.feed(Box::new(Bytes(big.clone())), fb2, 200, 3, dec(&s2, &p2));
    }
    settle(&pipe);
    assert_eq!(merge_all(&pipe, &mut ph, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0)).0.frames, 1200);
    assert_eq!(c.read().2, 20);
    // a batch dropped before anybody claimed a frame counts all of them
    let pipe0 = Pipe::start(0, false, c);
    pipe0.set_view(Some(&m), w, h);
    pipe0.feed(Box::new(Bytes(bytes.clone())), fb, 10, 3, dec(&s, &p));
    assert_eq!(c.read().2, 30);
    // the total of the causes is the dropped count
    assert_eq!((cause(Cause::Unclaimed), cause(Cause::ObsoleteView), c.by_cause().1), (10, 20, 30));
    // no view: the acquisition thread queues the frames itself
    pipe.set_view(None, 0, 0);
    assert!(!pipe.accepting());
}

/// Host cost per frame of a worker (decode into kept vectors, trigger refinement, deposit) against the frames
/// mode's per-frame work on the UI thread (`decode` + `draw_frame`), and the rate of 1, 2 and 4 workers (the
/// helper runs the same code per frame). Run by tools/perf-guard.sh.
#[cfg(oos_board = "dho")]
#[test]
#[ignore]
fn perf_guard_deposit_worker_per_frame() {
    let (w, h) = (970, 448);
    for (tdiv, memsel, meas) in [
        (5e-9, 128u32, false),
        (5e-8, 704, false),
        (1e-7, 1408u32, false),
        (1e-6, 12_512, false),
        (1e-6, 12_512, true),
        (1e-5, 125_000, false),
        (1e-5, 125_000, true),
    ] {
        let mut m = model(tdiv, false, false);
        // the measurements made on every frame cost on top (reported, not guarded): the worst case, all of them on
        m.meas = if meas {
            crate::framestats::CHEAP.iter().map(|&k| (k, crate::model::WaveId::Ch(0))).collect()
        } else {
            Vec::new()
        };
        let frames = (2_000_000 / (memsel as usize * 2)).clamp(8, 500);
        let (bytes, fb, s, p) = batch(frames, memsel, false);
        // decode + draw_frame on one thread (the frame's work without the pipeline; its measurements: a few
        // records a second), against one worker of the pipeline, alternating (perfguard.rs); 2 and 4 workers are
        // reported only
        let mut ph = Phosphor::new(w, h);
        let one = Pipe::start(1, false, fresh());
        one.set_view(Some(&m), w, h);
        // the buffers fed are copied before, outside the timing (the copy is not the pipeline's work)
        let mut copies: Vec<Bytes> = (0..crate::perfguard::ROUNDS).map(|_| Bytes(bytes.clone())).collect();
        let (old, one_t) = crate::perfguard::best_pair(
            crate::perfguard::ROUNDS,
            1,
            || {
                for chunk in bytes.chunks_exact(fb) {
                    std::hint::black_box(draw_frame(
                        &mut ph,
                        &m,
                        &crate::board::dho::hw::decode(chunk, &s, &p, 0),
                        None,
                    ));
                }
            },
            || {
                one.feed(Box::new(copies.pop().expect("a copy per round")), fb, frames, 0, dec(&s, &p));
                settle(&one);
            },
        );
        let (old, mut per) = (old / frames as u32, vec![one_t / frames as u32]);
        for n in [2usize, 4] {
            let pipe = Pipe::start(n, false, fresh());
            pipe.set_view(Some(&m), w, h);
            let t0 = std::time::Instant::now();
            for _ in 0..3 {
                pipe.feed(Box::new(Bytes(bytes.clone())), fb, frames, 0, dec(&s, &p));
                settle(&pipe);
            }
            per.push(t0.elapsed() / (3 * frames) as u32);
        }
        let r = per[0].as_secs_f64() / old.as_secs_f64();
        println!("{} s/div {} pt, frame statistics {}: one by one {:?}/frame; one core in the pipeline {:?}/frame (ratio {:.2}); 1/2/4 workers {:.0}/{:.0}/{:.0} frames/s", tdiv, memsel, meas, old, per[0], r, 1.0 / per[0].as_secs_f64(), 1.0 / per[1].as_secs_f64(), 1.0 / per[2].as_secs_f64());
        assert!(meas || r <= 1.5, "a frame in the pipeline must not cost more than one by one: {:.2}", r);
    }
}

/// One batch of 16 frames of `bytes` as the acquisition thread hands it on in batch mode: frame 0 left out, the
/// others to the workers and its own share (`help`), until all are drawn and in the mailbox.
#[cfg(oos_board = "dho")]
fn feed_batch(pipe: &Pipe, bytes: &[u8], fb: usize, s: &Settings, p: &hz::Params, stamp: u64, hp: &mut Helper) {
    let (cs, cp) = (s.clone(), *p);
    let codes: CodesInto =
        Arc::new(move |c: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(c, &cs, &cp, 0, f));
    let frames = bytes.len() / fb;
    let b = pipe.feed_codes(Box::new(Bytes(bytes.to_vec())), fb, 1, frames - 1, stamp, dec(s, p), Some(codes));
    while pipe.help(hp) {}
    drop(b);
    settle(pipe);
    pipe.help_done(hp);
    while pipe.take_buffer().is_some() {}
}

/// The frame loop's time per step at 10 us/div, 1, 2 and 4 channels (250 kB frames, 16 a batch, as the unit reads
/// them), the workers against the queue for the same frames, one batch a step (issue #186). With the workers (4,
/// as on the unit) they and the acquisition thread's share have drawn the batch before the step, so what is timed
/// is the frame loop's own work; through the queue the frame loop draws the frames itself (with its helpers), as
/// it does with the frames of a batch the workers do not take. Also the merge alone, with minimum persistence (the
/// maps swapped in) and with persistence (added): its time and the pixels it adds. Guarded: the workers must not
/// cost the frame loop more than the queue. Run by tools/perf-guard.sh.
#[cfg(oos_board = "dho")]
#[test]
#[ignore]
fn perf_guard_batch_step_at_10_us_per_div() {
    use crate::wave::Source;
    let sig = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 + (k % 7) as f64 * 0.13) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU).sin()
    };
    let pipe = start_for_tests(4);
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let mut worst: f64 = 0.0;
    for (mask, n) in [(1u32, 125_000u32), (3, 62_500), (15, 31_250)] {
        let frames = 16;
        let (bytes, fb, s, p) = frames_of(mask, n, frames, &sig);
        let mut per = [0.0f64; 2];
        let mut hp = Helper::default();
        for (k, batch) in [false, true].into_iter().enumerate() {
            let shared: crate::board::HwShared = Default::default();
            let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
            ui.measure_in_background();
            ui.m.run = RunState::Run;
            ui.m.tscale = tscales().iter().position(|&t| (t as f64 - 1e-5).abs() < 1e-8).unwrap();
            ui.m.trig_level = 0.0;
            for c in 0..NCH {
                (ui.m.ch[c].on, ui.m.ch[c].offset) = (mask & (1 << c) != 0, 0.0);
            }
            // the first step publishes the mapping to the workers
            ui.step(1.0 / 30.0);
            let mut times = Vec::new();
            for step in 0..40 {
                let stamp = ui.m.hw_stamp;
                let mut newest =
                    Frame { stamp, ..crate::board::dho::hw::decode(&bytes[(frames - 1) * fb..], &s, &p, 0) };
                // the record's readings, made by the acquisition thread
                newest.basic = std::array::from_fn(|c| crate::board::BasicStats::of(&newest.ch[c]));
                if batch {
                    feed_batch(pipe, &bytes, fb, &s, &p, stamp, &mut hp);
                } else {
                    let mut q = shared.lock().unwrap();
                    for chunk in bytes.chunks_exact(fb).skip(1).take(frames - 2) {
                        q.queue.push_back(Frame { stamp, ..crate::board::dho::hw::decode(chunk, &s, &p, 0) });
                    }
                }
                shared.lock().unwrap().queue.push_back(newest);
                let t0 = std::time::Instant::now();
                ui.step(1.0 / 30.0);
                if step >= 8 {
                    times.push(t0.elapsed().as_secs_f64() * 1e3);
                }
            }
            // every frame drawn (fast path or pipeline), 15 a step
            assert_eq!(ui.counts.wfm_total, 15 * 40, "{} frames drawn", ui.counts.wfm_total);
            per[k] = median(times);
            let mode = if batch { "workers" } else { "queue" };
            println!("10 us/div mask {:#x} {} pt, {}: frame loop {:.2} ms a step (median)", mask, n, mode, per[k]);
        }
        // the merge alone, with the mapping of the last step's view
        let mut m = model(1e-5, false, false);
        for c in 0..NCH {
            m.ch[c].on = mask & (1 << c) != 0;
        }
        let (w, h) = (970, 448);
        pipe.set_view(Some(&m), w, h);
        let mut ph = Phosphor::new(w, h);
        for clear in [Renew::Clear, Renew::Keep] {
            let (mut times, mut px) = (Vec::new(), 0);
            for _ in 0..20 {
                feed_batch(pipe, &bytes, fb, &s, &p, m.hw_stamp, &mut hp);
                let t0 = std::time::Instant::now();
                let mut renew = clear;
                let got = pipe.merge(&mut ph, None, &mut renew, &mut [0; 4], &mut (0.0, 0.0));
                times.push(t0.elapsed().as_secs_f64() * 1e3);
                assert_eq!(got.frames, frames as u64 - 2);
                px = got.px;
            }
            println!("  merge, {:?}: {:.3} ms (median), {} pixels added", clear, median(times), px);
        }
        worst = worst.max(per[1] / per[0]);
    }
    assert!(worst <= 1.0, "the workers must not cost the frame loop more than the queue: ratio {:.2}", worst);
}

// Break it catches (unit 2026-11-18, more batches dropped for want of a buffer): a batch's buffer kept until every
// holder of the batch lets it go (a worker folding its maps into the mailbox, a worker with the batch in its
// queue) instead of coming back with its last frame drawn.
#[cfg(oos_board = "dho")]
#[test]
fn the_buffer_comes_back_with_the_last_frame_drawn() {
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&m), 970, 448);
    // held as by a worker that still hands its maps on
    let b = pipe.feed_codes(Box::new(Bytes(bytes)), fb, 0, 10, 0, dec(&s, &p), None);
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    assert!(pipe.take_buffer().is_some(), "every frame drawn: the buffer is back while the batch is held");
    drop(b);
}

// Break it catches (unit 2026-11-18, more frames dropped at 4 channels; draw-pipeline plan, step 3c): a drawer folding
// its maps into the mailbox after every claim instead of once a batch (worker time and memory traffic on the small
// cores taken from drawing), a batch folded into the screen's set more than once, or frames lost while the batches are
// staged. Each batch: at most one fold a drawer that drew it (into what the others staged, then into the screen's set).
#[cfg(oos_board = "dho")]
#[test]
fn the_drawers_fold_a_batch_once_each() {
    let (w, h) = (970, 448);
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(40, 12_512, false);
    let c = fresh();
    let pipe = Pipe::start(4, false, c);
    pipe.set_view(Some(&m), w, h);
    let (screens, per) = (5u64, 8u64);
    let mut hp = Helper::default();
    let mut ph = Phosphor::new(w, h);
    let mut frames = 0;
    for _ in 0..screens {
        for _ in 0..per {
            let b = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 40, 0, dec(&s, &p), None);
            while pipe.help(&mut hp) {}
            drop(b);
            settle(&pipe);
            pipe.help_done(&mut hp);
        }
        frames += pipe.merge(&mut ph, None, &mut Renew::Clear, &mut [0; 4], &mut (0.0, 0.0)).frames;
    }
    let folds = pipe.mail.lock().unwrap().folds;
    frames += merge_all(&pipe, &mut ph, &mut Renew::Clear, &mut [0; 4], &mut (0.0, 0.0)).0.frames;
    assert_eq!((frames, c.read()), (40 * per * screens, (0, 0, 0)));
    // 40 frames are ten claims: the 5 drawers fold once each at most, the first into an empty slot
    assert!(folds <= 4 * per * screens + per * screens, "{} folds of {} batches", folds, per * screens);
}

// Break it catches (unit 2026-11-18, 9-14 % fewer frames at 4 channels): a fold or a clear that goes over the whole
// map where the traces hold counts in a small part of it (where the batches are fewer than the screens every
// drawer of a batch folds its maps, at 4 channels four 970 x 448 maps each on a small core), counts left out, or
// pixels outside the blocks with counts touched wrongly (saturation, the last partial block).
#[cfg(oos_board = "dho")]
#[test]
fn folding_and_clearing_touch_the_blocks_with_counts() {
    let (w, h) = (970, 448);
    let n = w * h;
    // a batch's maps, as a drawer folds them: the traces of 40 frames, a sine with jitter and shifted frames
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(40, 12_512, false);
    let (drawn, ..) = reference(&bytes, fb, &s, &p, &m, w, h);
    let mut set = Phosphor::new(w, h);
    let px = add_map(&mut set.map[0], &drawn.map[0]);
    assert!(set.map[0] == drawn.map[0]);
    assert!(px > 0 && px * 2 <= n as u64, "{} of {} pixels touched", px, n);
    // the sums, saturated, and a last block of 59 pixels
    let n = n - 5;
    let mut src = vec![0u16; n];
    for &(i, v) in &[(0usize, 3u16), (63, 1), (64, 7), (5000, u16::MAX), (n - 1, 2)] {
        src[i] = v;
    }
    let mut dst = vec![1u16; n];
    dst[5000] = 9;
    assert_eq!(add_map(&mut dst, &src), 3 * BLOCK as u64 + 59);
    let want: Vec<u16> = (0..n).map(|i| if i == 5000 { u16::MAX } else { 1 + src[i] }).collect();
    assert!(dst == want);
    clear_map(&mut src);
    assert!(src.iter().all(|&x| x == 0));
}

/// The unit's loop at 10 us/div at a fixed rate (issue #186, unit 2026-11-18): a batch of 16 frames of 250 kB
/// every 600, 400 and 250 us, read into one of 3 buffers (`hw::POOL`) and dropped when none is back, 4 workers,
/// the acquisition thread's share while the next one "fills", the frame loop merging 29 times a second with
/// minimum persistence. Prints the frames dropped for want of a buffer and the frames each screen got. Guarded:
/// every frame merged or counted, and the median screen gets at least half of its share (a set out of the mailbox
/// while the drawers fold it leaves screens empty). The drops depend on the computer; host (M3), 4 channels, a
/// batch every 400 us: 31-37 % with a mailbox per drawer, 40 % with the shared one folded after every batch,
/// 1-13 % with the maps parked between screens. Run by tools/perf-guard.sh.
#[cfg(oos_board = "dho")]
#[test]
#[ignore]
fn perf_guard_batch_at_a_fixed_rate() {
    use std::time::{Duration, Instant};
    let sig = |k: usize, c: usize, i: usize| {
        0.9 * (((i as f64 + (k % 7) as f64 * 0.13) / 400.0) * (1.0 + c as f64 * 0.5) * std::f64::consts::TAU).sin()
    };
    let frames = 16;
    for mask in [1u32, 15] {
        let (bytes, fb, s, p) = frames_of(mask, 125_000 / hz::ratio(mask), frames, &sig);
        let (cs, cp) = (s.clone(), p);
        let codes: CodesInto =
            Arc::new(move |x: &[u8], f: &mut Frame| crate::board::dho::hw::codes_into(x, &cs, &cp, 0, f));
        let mut m = model(1e-5, false, false);
        for k in 0..NCH {
            m.ch[k].on = mask & (1 << k) != 0;
        }
        for us in [600u64, 400, 250] {
            let c = fresh();
            let pipe = Pipe::start(4, false, c);
            let (w, h) = (970, 448);
            pipe.set_view(Some(&m), w, h);
            let done = std::sync::atomic::AtomicBool::new(false);
            let (mut fed, mut nobuf, mut merged, mut per) = (0u64, 0u64, 0u64, Vec::new());
            std::thread::scope(|sc| {
                // the acquisition thread
                sc.spawn(|| {
                    let mut hp = Helper::default();
                    let (mut made, mut cur) = (1, Box::new(Bytes(bytes.clone())));
                    let t0 = Instant::now();
                    let mut due = t0;
                    while t0.elapsed() < Duration::from_secs(2) {
                        due += Duration::from_micros(us);
                        while Instant::now() < due {
                            if !pipe.help(&mut hp) {
                                std::thread::yield_now();
                            }
                        }
                        let back = pipe.take_buffer().map(|x| x.downcast::<Bytes>().expect("test buffer"));
                        let next = back.or_else(|| {
                            (made < 3).then(|| {
                                made += 1;
                                Box::new(Bytes(bytes.clone()))
                            })
                        });
                        match next {
                            Some(nx) => {
                                let full = std::mem::replace(&mut cur, nx);
                                pipe.feed_codes(full, fb, 0, frames - 1, 0, dec(&s, &p), Some(codes.clone()));
                                fed += frames as u64 - 1;
                            }
                            None => nobuf += frames as u64 - 1,
                        }
                    }
                    while pipe.help(&mut hp) {}
                    pipe.help_done(&mut hp);
                    done.store(true, Ordering::Release);
                });
                let mut ph = Phosphor::new(w, h);
                while !done.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_micros(34_000));
                    let got = pipe.merge(&mut ph, None, &mut Renew::Clear, &mut [0; 4], &mut (0.0, 0.0)).frames;
                    merged += got;
                    per.push(got);
                }
            });
            settle(&pipe);
            let screens = per.len() as u64;
            merged +=
                merge_all(&pipe, &mut Phosphor::new(w, h), &mut Renew::Clear, &mut [0; 4], &mut (0.0, 0.0)).0.frames;
            per.sort();
            let p50 = per[per.len() / 2];
            println!(
                "mask {:#x}, a batch every {} us: {} frames, {:.0} % dropped for want of a buffer; {} screens, \
                 frames a screen p10 {} p50 {} p90 {}",
                mask,
                us,
                fed + nobuf,
                100.0 * nobuf as f64 / (fed + nobuf) as f64,
                screens,
                per[per.len() / 10],
                p50,
                per[per.len() * 9 / 10],
            );
            // every frame fed merged or counted: dropped only when every worker is 16 batches behind (a busy computer)
            let (_, _, dropped) = c.read();
            assert_eq!(merged + dropped, fed, "mask {:#x} {} us: frames lost", mask, us);
            assert!(p50 * 2 >= fed / screens, "mask {:#x} {} us: median screen {} of {}", mask, us, p50, fed / screens);
        }
    }
}

// Break it catches: a thread kept out of the workers for good after the live run, so a later test on the same
// thread never reaches them, or a guard that a panic leaves set
#[test]
fn keep_out_holds_while_its_guard_lives() {
    let out = || OUT.with(|o| o.get());
    assert!(!out());
    {
        let _g = keep_out();
        assert!(out() && pipe().is_none());
        let _inner = keep_out();
        assert!(out());
    }
    assert!(!out(), "back after the guards");
    let r = std::panic::catch_unwind(|| {
        let _g = keep_out();
        panic!("a failing case");
    });
    assert!(r.is_err() && !out(), "back after a panic");
}

// Break it catches: the workers drawing the zoom picture other than `draw_frame` with the zoom's model on every frame,
// or the merge leaving its maps out (#582)
#[cfg(oos_board = "dho")]
#[test]
fn the_workers_draw_the_zoom_picture_of_every_frame() {
    let ((w, h), (zw, zh)) = ((970, 448), (970, 200));
    let m = model(1e-7, false, false);
    let mut zm = m.clone();
    zm.tscale = tscales().iter().position(|&t| (t as f64 - 2e-8).abs() < 2e-11).unwrap();
    let (bytes, fb, s, p) = batch(9, 5000, false);
    let pipe = Pipe::start(2, false, fresh());
    pipe.set_view_zoom(Some(&m), w, h, Some((&zm, zw, zh)));
    pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 9, 0, dec(&s, &p), None);
    settle(&pipe);
    let (mut got, mut gotz) = (Phosphor::new(w, h), Phosphor::new(zw, zh));
    let (mut frames, mut renew) = (0, Renew::Keep);
    while pending(&pipe) {
        frames += pipe.merge(&mut got, Some(&mut gotz), &mut renew, &mut [0; 4], &mut (0.0, 0.0)).frames;
    }
    assert_eq!(frames, 9);
    let want = reference(&bytes, fb, &s, &p, &m, w, h).0;
    let wantz = reference(&bytes, fb, &s, &p, &zm, zw, zh).0;
    assert!(wantz.map[0].iter().any(|&x| x > 0), "nothing in the zoom window");
    assert!(got.map[0] == want.map[0], "the main picture differs");
    assert!(gotz.map[0] == wantz.map[0], "the zoom picture differs");
    // the zoom off: its maps are not drawn and not merged
    pipe.set_view(Some(&m), w, h);
    pipe.feed_codes(Box::new(Bytes(bytes)), fb, 0, 9, 0, dec(&s, &p), None);
    settle(&pipe);
    let (mut z2, mut frames) = (Phosphor::new(zw, zh), 0);
    while pending(&pipe) {
        frames += pipe.merge(&mut got, Some(&mut z2), &mut renew, &mut [0; 4], &mut (0.0, 0.0)).frames;
    }
    assert_eq!(frames, 9, "the main picture is merged");
    assert!(z2.map[0].iter().all(|&x| x == 0), "zoom maps merged with the zoom off");
}

// Break it catches (#581): a frame the hardware triggered on the other slope of a slow, noisy sine (no edge of the set
// direction within half a screen) drawn at its trigger point, mirrored; or a frame of the set slope, or one without
// any edge (Auto, no signal), left out.
#[test]
fn a_frame_triggered_on_the_other_slope_is_not_drawn() {
    let (w, h) = (970, 448);
    let m = model(5e-4, false, false);
    // a 50 Hz sine at 1 MSa/s: 20,000 samples a period, half a screen is 2,500; the trigger point at sample 10,000
    let frame = |s: f64| Frame {
        pre: 10_000,
        dt: 1e-6,
        ch: [
            (0..20_000)
                .map(|i| (s * 0.9 * ((i as f64 - 10_000.0) / 20_000.0 * std::f64::consts::TAU).sin()) as f32)
                .collect(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
        ..Frame::default()
    };
    let lit = |f: &Frame| {
        let mut ph = Phosphor::new(w, h);
        let t = draw_frame(&mut ph, &m, f, None);
        (t, ph.map[0].iter().filter(|&&x| x > 0).count())
    };
    let (t, n) = lit(&frame(-1.0));
    assert!(!t && n == 0, "the falling slope at the trigger point was drawn ({n} pixels)");
    let (t, n) = lit(&frame(1.0));
    assert!(t && n > 0, "the rising slope at the trigger point was left out");
    let (_, n) = lit(&frame(0.0));
    assert!(n > 0, "a frame without an edge (Auto) was left out");
    // on a slow slope the comparator fires hundreds of samples from the crossing (#580): the falling crossing 500
    // samples after the trigger point. Normal: every frame was triggered, so it fired on that slope; Auto: a frame of
    // the timeout may look the same and stays
    let late = Frame { pre: 9_500, ..frame(-1.0) };
    let mut normal = m.clone();
    normal.trig_mode = TrigMode::Normal;
    let mut ph = Phosphor::new(w, h);
    assert!(!draw_frame(&mut ph, &normal, &late, None) && ph.map[0].iter().all(|&x| x == 0), "Normal: drawn");
    let mut ph = Phosphor::new(w, h);
    draw_frame(&mut ph, &m, &late, None);
    assert!(m.trig_mode == TrigMode::Auto && ph.map[0].iter().any(|&x| x > 0), "Auto: left out");
}

// Break it catches: an Average run folded on the workers whose average differs in any bit from folding each frame's
// screen record (`wave::to_record`): another trigger point, other places or another interpolation of the points,
// a channel left out, the sparse or the min/max branch of the record not taken.
#[cfg(oos_board = "dho")]
#[test]
fn a_frame_folded_into_an_average_run_is_its_screen_record_folded() {
    for (mask, n, tdiv) in [(0xf, 3520u32, 1e-6), (0x1, 12_512, 1e-6), (0x1, 128, 5e-9), (0x3, 62_500, 1e-5)] {
        let (bytes, fb, s, p) = frames_of(mask, n, 6, &|k, c, i| {
            let ph = (i as f64 - n as f64 / 2.0 + (k % 7) as f64 * 0.3) / 3125.0;
            if c == 0 {
                if ph.rem_euclid(1.0) < 0.5 {
                    1.6
                } else {
                    -1.6
                }
            } else {
                0.2 * (i as f64 * 0.01).sin()
            }
        });
        let mut m = model(tdiv, false, true);
        for c in 0..NCH {
            m.ch[c].on = true;
        }
        (m.trig_level, m.acq, m.avg_count) = (0.0, AcqMode::Average, 16);
        let window = m.time_per_div() as f64 * HDIV as f64;
        let (mut fused, mut recs) = (super::average::Run::new(0, 16, 0), super::average::Run::new(0, 16, 0));
        let mut f = Frame::default();
        for chunk in bytes.chunks_exact(fb) {
            crate::board::dho::hw::decode_into(chunk, &s, &p, 0, &mut f);
            let rec = crate::wave::to_record(&Arc::new(f.clone()), &m, 3600, window, m.delay as f64 - window / 2.0);
            recs.push(&rec.ch, rec.triggered);
            super::average_frame(&mut fused, &mut f, &m);
            assert!(f.ch.iter().any(|c| !c.is_empty()), "the frame comes back");
        }
        assert_eq!((fused.frames, fused.triggered), (recs.frames, recs.triggered));
        let start: [Vec<f32>; NCH] = std::array::from_fn(|c| vec![0.1 * c as f32; 3600]);
        let (mut a, mut b) = (start.clone(), start);
        fused.apply(&mut a);
        recs.apply(&mut b);
        for c in 0..NCH {
            assert!(
                a[c].iter().zip(&b[c]).all(|(x, y)| x.to_bits() == y.to_bits()),
                "mask {mask:#x} {tdiv} CH{}",
                c + 1
            );
        }
    }
}

// A new acquisition can have the same drawing geometry. Its predecessor's deposits must still be rejected.
#[test]
fn an_identity_change_discards_deposits_with_the_same_geometry() {
    let (w, h) = (970, 448);
    let mut m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&m), w, h);
    let b = pipe.feed_codes(Box::new(Bytes(bytes)), fb, 0, 10, 0, dec(&s, &p), None);
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    drop(b);
    m.hw_stamp += 1;
    pipe.set_view(Some(&m), w, h);
    let mut ph = Phosphor::new(w, h);
    assert_eq!(pipe.merge(&mut ph, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0)), Merged::default());
    assert!(ph.map.iter().flatten().all(|&v| v == 0));
}

// Break it catches: `Pipe::busy` false while a fed batch is not yet drawn and handed on, or a merge of two batches
// carrying a later feed time than its oldest batch's. How a step turns these into late or no batch is
// `StepTake::picture`'s test (ui/src/ui/acquire.rs).
#[test]
fn a_merge_carries_when_its_oldest_batch_was_fed() {
    let (w, h) = (970, 448);
    let m = model(1e-6, false, false);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let pipe = Pipe::start(0, false, fresh());
    pipe.set_view(Some(&m), w, h);
    let mut ph = Phosphor::new(w, h);
    let merge = |ph: &mut Phosphor| pipe.merge(ph, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
    assert!(!pipe.busy());
    let b1 = pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 10, 0, dec(&s, &p), None);
    let b2 = pipe.feed_codes(Box::new(Bytes(bytes)), fb, 0, 10, 0, dec(&s, &p), None);
    assert!(b1.fed <= b2.fed);
    // fed and not drawn: the step finds the workers busy and merges nothing (a late step)
    assert!(pipe.busy());
    assert_eq!(merge(&mut ph), Merged::default());
    let mut helper = Helper::default();
    while pipe.help(&mut helper) {}
    let first = b1.fed;
    drop(b1);
    drop(b2);
    assert!(!pipe.busy());
    let got = merge(&mut ph);
    assert_eq!((got.frames, got.oldest), (20, Some(first)));
    // nothing more: no batch, no latency
    assert_eq!(merge(&mut ph), Merged::default());
}

/// The counters at a cut, with the frames in flight read from their places (ADR 0088 decision 7).
#[derive(Clone, Copy, Debug)]
struct Cut {
    acquired: u64,
    used: u64,
    causes: [u64; Cause::ALL.len()],
    in_flight: crate::board::pipe::InFlight,
    unknown: u64,
}

impl Cut {
    fn of(c: &Counters, g: &crate::board::Shared) -> Cut {
        let acquired = c.acquired.load(Ordering::Relaxed);
        let in_flight = c.in_flight(|| g.queued(), 0);
        let (used, unknown) = (c.used.load(Ordering::Relaxed), c.unknown.load(Ordering::Relaxed));
        Cut { acquired, used, causes: c.by_cause().0, in_flight, unknown }
    }

    /// The interval since `open`: acquired + opening in flight = used + named exclusions + closing in flight.
    fn balances_since(&self, open: &Cut) -> bool {
        let dropped = |k: &Cut| k.causes.iter().sum::<u64>();
        self.acquired - open.acquired + open.in_flight.total()
            == self.used - open.used + dropped(self) - dropped(open) + self.in_flight.total()
    }
}

// Break it catches: a frame of the queue or the deposit pipe that leaves its place neither used nor counted left out
// under a cause, or one that sits in a place that does not count it: the balance fails at a cut, or frames stay in
// flight once the pipe is quiet. The acquisition thread's part is played as hw/batch.rs does it (its `queue` keeps
// its own test); the screen's step as `Ui::step_fast_frames` and `Ui::step_rates` count it.
#[test]
fn acquired_frames_are_used_left_out_or_in_flight_at_every_cut() {
    use crate::board::pipe::InFlight;
    let (w, h) = (970, 448);
    let mut m = model(1e-7, false, false);
    let (bytes, fb, s, p) = batch(10, 1408, false);
    let (c, mut g, mut ph) = (fresh(), crate::board::Shared::default(), Phosphor::new(w, h));
    let pipe = Pipe::start(0, false, c);
    pipe.declare_pool(super::TEST_POOL);
    let worker = |b: &Arc<Batch>| {
        let (tx, rx) = sync_channel(1);
        tx.send(b.clone()).unwrap();
        drop(tx);
        work(rx, &pipe.view, &pipe.mail, &pipe.cost, 0);
    };
    let mut hp = Helper::default();
    // the acquisition thread's batch of `n` frames: all but the newest fed, the newest queued
    let acquire = |g: &mut crate::board::Shared, n: usize| {
        c.acquire(n as u64);
        let raw = Box::new(Bytes(bytes[..n * fb].to_vec()));
        let b = pipe.feed_batch(raw, (fb, 0, n - 1, g.stamp, 0), None, dec(&s, &p), None).expect("room");
        g.queue.push_back(Frame { stamp: g.stamp, ..Default::default() });
        Counters::leave(&c.intake, 1);
        b
    };
    // the screen's step on the fast path (`Ui::step_fast_frames`): the oldest current frame of the queue and the
    // merge, both counted used; Average runs of before left out
    let step = |g: &mut crate::board::Shared, ph: &mut Phosphor| {
        let queued = g.pop_current(g.stamp, c).is_some() as u64;
        let merged = pipe.merge(ph, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0)).frames;
        pipe.discard(false, true);
        Counters::add(&c.used, queued + merged);
    };
    // a step off the fast path (`Ui::step`): the record path takes the frame, the drawers' deposits are left out
    let record_step = |g: &mut crate::board::Shared| {
        pipe.set_view(None, 0, 0);
        pipe.discard(true, true);
        Counters::add(&c.used, g.pop_current(g.stamp, c).is_some() as u64);
    };
    let start = Cut::of(c, &g);
    let mut last = start;
    let mut cut = |g: &crate::board::Shared, what: &str| {
        let now = Cut::of(c, g);
        assert!(now.balances_since(&last) && now.balances_since(&start), "{}: {:?} after {:?}", what, now, last);
        last = now;
        now.in_flight
    };
    let quiet = |f: InFlight| assert!(f == InFlight::default() && !pipe.busy(), "not quiet: {:?}", f);
    let at = |intake, queue, unclaimed, drawing| InFlight { intake, queue, unclaimed, drawing, held: 0 };
    pipe.set_view(Some(&m), w, h);

    // acquiring: ten frames in the thread's intake, eight fed, frame 0 left out, the newest queued
    c.acquire(10);
    assert_eq!(cut(&g, "acquired"), at(10, 0, 0, 0));
    let b = pipe.feed_batch(Box::new(Bytes(bytes.clone())), (fb, 1, 9, 0, 0), None, dec(&s, &p), None).expect("room");
    assert_eq!(cut(&g, "fed"), at(2, 0, 8, 0));
    c.exclude_intake(Cause::Filtered, 1);
    g.queue.push_back(Frame::default());
    Counters::leave(&c.intake, 1);
    assert_eq!(cut(&g, "queued"), at(0, 1, 8, 0));
    // drawing: the helper takes three, the worker the rest, both hand their maps on; the step merges them
    for _ in 0..3 {
        assert!(pipe.help(&mut hp));
    }
    assert_eq!(cut(&g, "the helper draws"), at(0, 1, 5, 3));
    worker(&b);
    pipe.help_done(&mut hp);
    drop(b);
    assert_eq!(cut(&g, "drawn and handed on"), at(0, 1, 0, 8));
    step(&mut g, &mut ph);
    quiet(cut(&g, "merged"));

    // CLEAR (`Source::hw_clear`) while a batch is half drawn: the queue, the drawn set and the frames nobody drew
    // yet are of a view the screen has left
    let b = acquire(&mut g, 6);
    for _ in 0..2 {
        assert!(pipe.help(&mut hp));
    }
    pipe.help_done(&mut hp);
    assert_eq!(cut(&g, "half drawn"), at(0, 1, 3, 2));
    (g.stamp, m.hw_stamp) = (1, 1);
    g.discard_queue(Cause::ObsoleteView, c);
    pipe.set_view(Some(&m), w, h);
    assert_eq!(cut(&g, "CLEAR"), at(0, 0, 3, 2));
    worker(&b);
    drop(b);
    assert_eq!(cut(&g, "the old view's frames dropped by the worker"), at(0, 0, 0, 2));
    step(&mut g, &mut ph);
    quiet(cut(&g, "the old view's set dropped by the merge"));

    // STOP keeps what is in flight; RUN after it leaves the queued frame out (`batch_pass`), the fed ones are drawn
    let b = acquire(&mut g, 4);
    g.hold = true;
    assert_eq!(cut(&g, "STOP"), at(0, 1, 3, 0));
    assert!(pipe.teardown().is_err(), "the batch's buffer is still with its readers: no START yet");
    while pipe.help(&mut hp) {}
    drop(b);
    assert_eq!(pipe.teardown(), Ok(()), "every buffer is back: the START gate passes");
    g.hold = false;
    g.discard_queue(Cause::ObsoleteView, c);
    assert_eq!(cut(&g, "RUN after STOP"), at(0, 0, 0, 3));
    step(&mut g, &mut ph);
    quiet(cut(&g, "drawn after STOP"));

    // a batch nobody claims before it ends, and a queued frame the screen does not take
    drop(acquire(&mut g, 3));
    g.discard_queue(Cause::NotTaken, c);
    quiet(cut(&g, "unclaimed and not taken"));

    // fast -> not fast: the steps merge nothing; each leaves out the deposits, a set handed on after the switch too
    let b = acquire(&mut g, 6);
    for _ in 0..3 {
        assert!(pipe.help(&mut hp));
    }
    record_step(&mut g);
    assert_eq!(cut(&g, "off the fast path"), at(0, 0, 2, 3));
    while pipe.help(&mut hp) {}
    drop(b);
    assert_eq!(cut(&g, "the helper's set handed on late"), at(0, 0, 0, 3));
    record_step(&mut g);
    quiet(cut(&g, "left out off the fast path"));

    // Normal -> Average (`Ui::average_runs`): the Average merges no maps, the sets drawn before are left out
    pipe.set_view(Some(&m), w, h);
    let b = acquire(&mut g, 4);
    while pipe.help(&mut hp) {}
    drop(b);
    assert_eq!(cut(&g, "drawn in Normal"), at(0, 1, 0, 3));
    m.acq = AcqMode::Average;
    pipe.set_view(Some(&m), w, h);
    pipe.discard(true, false);
    let runs: u64 = pipe.take_average().iter().map(|r| r.frames as u64).sum();
    Counters::add(&c.used, runs + g.pop_current(g.stamp, c).is_some() as u64);
    quiet(cut(&g, "Average after Normal"));

    // Average -> Normal: the worker folds runs, no step of Normal takes them
    let b = acquire(&mut g, 5);
    worker(&b);
    drop(b);
    assert_eq!(cut(&g, "folded in runs"), at(0, 1, 0, 4));
    m.acq = AcqMode::Normal;
    pipe.set_view(Some(&m), w, h);
    step(&mut g, &mut ph);
    quiet(cut(&g, "Normal after Average"));

    // a capture whose read failed (`hw::capture_failed`): never acquired, its extent unknown, and it stays reported
    Counters::add(&c.unknown, 1);
    assert_eq!(cut(&g, "a failed read"), InFlight::default());
    assert_eq!(last.unknown, 1);
    // every frame under one cause: frame 0; obsolete views: CLEAR's queued frame, three undrawn, two drawn, RUN's
    // queued frame, five off the fast path, three Normal sets, four Average runs; the unclaimed two; the frame not
    // taken
    assert_eq!((last.acquired, last.used), (38, 15));
    assert_eq!(last.causes, [0, 1, 1, 0, 19, 2]);
}

// Break it catches: a mode switch of the screen that leaves the drawers' deposits in flight because its step no
// longer drops them: off the fast path, Normal to Average, Average to Normal, each through `Ui::step` (and so
// `Ui::average_runs`) with a pipe and counters of its own.
#[test]
fn the_screens_mode_switches_leave_no_deposit_in_flight() {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 1408, false);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-7, false, false);
    (ui.m.tscale, ui.m.ch, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), 0.0, RunState::Run);
    (ui.m.avg_count, ui.m.avg_hw) = (2, false);
    let held = || c.unclaimed.load(Ordering::Relaxed) + c.drawing.load(Ordering::Relaxed);
    let obsolete = || c.by_cause().0[Cause::ObsoleteView as usize];
    // a screen step with the newest frame of a batch queued for its record
    let step = |ui: &mut crate::ui::Ui| {
        let stamp = ui.m.hw_stamp;
        let newest = crate::board::dho::hw::decode(&bytes[9 * fb..], &s, &p, 0);
        shared.lock().unwrap().queue.push_back(Frame { stamp, ..newest });
        ui.step(1.0 / 30.0);
    };
    // the other nine frames of the batch for the drawers: drawn by the helper, or folded by the worker in Average
    let deposit = |ui: &crate::ui::Ui, hp: &mut Helper| {
        let b = pipe.feed_codes(Box::new(Bytes(bytes[..9 * fb].to_vec())), fb, 0, 9, ui.m.hw_stamp, dec(&s, &p), None);
        let (tx, rx) = sync_channel(1);
        tx.send(b.clone()).unwrap();
        drop(tx);
        while pipe.help(hp) {}
        work(rx, &pipe.view, &pipe.mail, &pipe.cost, 0);
    };
    let mut hp = Helper::default();
    step(&mut ui);
    assert!(pipe.accepting(), "the fast path publishes its view");
    deposit(&ui, &mut hp);
    assert_eq!(held(), 9);
    // off the fast path: a trigger type it does not draw
    ui.m.trig_type = TrigType::Pulse;
    step(&mut ui);
    assert_eq!((held(), obsolete()), (0, 9), "off the fast path");
    // Normal -> Average: the Average merges no maps
    ui.m.trig_type = TrigType::Edge;
    step(&mut ui);
    deposit(&ui, &mut hp);
    assert_eq!(held(), 9);
    ui.m.acq = AcqMode::Average;
    step(&mut ui);
    assert_eq!((held(), obsolete()), (0, 18), "Normal -> Average");
    // Average -> Normal: once the average is full the worker folds runs, which no step of Normal takes
    for _ in 0..4 {
        step(&mut ui);
    }
    assert!(pipe.accepting(), "the workers take batches once the average is full");
    deposit(&ui, &mut hp);
    assert_eq!(held(), 9);
    ui.m.acq = AcqMode::Normal;
    step(&mut ui);
    assert_eq!((held(), obsolete()), (0, 27), "Average -> Normal");
}

// Break it catches (unit 2026-12-02: one frame in flight 3 s after :STOP): the newest frame of the batch that ends
// after a STOP, queued by the thread, and the drawers' set of it staying in flight at rest. Through `Ui::step` in
// STOP; the queue counts into the process's counters, the pipe into its own.
#[test]
fn nothing_stays_in_flight_at_rest_after_stop() {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 1408, false);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-7, false, false);
    (ui.m.tscale, ui.m.ch, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), 0.0, RunState::Run);
    let queue = |stamp| {
        let newest = crate::board::dho::hw::decode(&bytes[9 * fb..], &s, &p, 0);
        shared.lock().unwrap().queue.push_back(Frame { stamp, ..newest });
    };
    for _ in 0..2 {
        queue(ui.m.hw_stamp);
        ui.step(1.0 / 30.0);
    }
    assert!(ui.counts.wfm_total > 0 && pipe.accepting(), "records shown before the STOP");
    ui.m.run = RunState::Stop;
    ui.step(1.0 / 30.0);
    // the thread holds and answers the STOP's request for its final frame (`Shared::final_ack`): the step stops
    {
        let mut g = shared.lock().unwrap();
        (g.hold, g.final_ack) = (true, g.final_req);
    }
    ui.step(1.0 / 30.0);
    // the first stopped step: nothing whole to commit (`Ui::commit_stopped`, the batches tested in `barrier`)
    ui.step(1.0 / 30.0);
    // then the batch armed before the STOP ends: its frames drawn and handed on, its newest queued
    let b = pipe.feed_codes(Box::new(Bytes(bytes[..9 * fb].to_vec())), fb, 0, 9, ui.m.hw_stamp, dec(&s, &p), None);
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    drop(b);
    queue(ui.m.hw_stamp);
    ui.step(1.0 / 30.0);
    let held = c.unclaimed.load(Ordering::Relaxed) + c.drawing.load(Ordering::Relaxed);
    assert_eq!((shared.lock().unwrap().queued(), held), (0, 0), "in flight at rest after STOP");
    assert_eq!(c.by_cause().0[Cause::ObsoleteView as usize], 9);
}

/// The ledger with the board's pool of three: two buffers for the readers, two back for the next read.
fn pool_of_three() -> Arc<Home<u32>> {
    let l = Ledger::new();
    l.declare(Owner::Samples, 2);
    l.declare(Owner::Transport, 2);
    Home::new(l)
}

#[test]
fn a_full_pool_refuses_a_further_charge() {
    let home = pool_of_three();
    let l = home.ledger();
    let (a, b) = (home.lend(1).expect("room"), home.lend(2).expect("room"));
    assert_eq!(home.lend(3).err(), Some(3), "a third buffer for the readers");
    assert_eq!((l.charged(Owner::Samples), l.refused(Owner::Samples)), (2, 1));
    // owners this ledger declared no bound for admit nothing
    assert!(l.charge(Owner::Retained).is_none() && l.charge(Owner::Presentation).is_none());
    drop(a);
    assert_eq!(home.take(), Some(1));
    let c = home.lend(1).expect("a buffer back makes room");
    drop((b, c));
    assert_eq!((home.take(), home.take(), home.take()), (Some(2), Some(1), None));
    assert_eq!((l.charged(Owner::Samples), l.charged(Owner::Transport), l.teardown()), (0, 0, Ok(())));
}

#[test]
fn a_delayed_reader_keeps_its_buffer_charged_until_the_last_one_is_done() {
    let home = pool_of_three();
    let l = home.ledger();
    let lent = Arc::new(home.lend(7).expect("room"));
    let (fast, slow) = (lent.clone(), lent);
    drop(fast);
    // the slow reader still reads it: not back, still charged to the readers, and START waits
    assert_eq!(home.take(), None, "reused while a reader still has it");
    assert_eq!((l.charged(Owner::Samples), l.teardown()), (1, Err((Owner::Samples, 1))));
    assert_eq!(*slow.get(), 7);
    drop(slow);
    // back for the next read, charged there until the board takes it
    assert_eq!((l.charged(Owner::Samples), l.charged(Owner::Transport), l.teardown()), (0, 1, Ok(())));
    assert_eq!(home.take(), Some(7));
    assert_eq!((l.charged(Owner::Transport), l.failed()), (0, 0));
}

// Break it catches (review of the first version): the buffer could be taken from the pool while its readers' charge
// was still counted, so a batch fed right then found the readers' bound full and was dropped as NoBuffer. A step
// injected where the returned buffer has just become takeable (`Home::on_back`) finds its readers' charge gone; it fails
// when the release follows the buffer into the pool.
#[test]
fn a_returned_buffer_is_takeable_only_after_its_readers_charge_is_released() {
    let home = pool_of_three();
    let seen: Arc<Mutex<Vec<(usize, usize)>>> = Arc::default();
    let s = seen.clone();
    let step = move |l: &Ledger| lock(&s).push((l.charged(Owner::Samples), l.charged(Owner::Transport)));
    assert!(home.on_back.set(Box::new(step)).is_ok());
    // copied out before an assertion: a failing one must not leave the lock poisoned for the step
    let seen = move || lock(&seen).clone();
    let (a, b) = (home.lend(1).expect("room"), home.lend(2).expect("room"));
    drop(a);
    // takeable: only `b` is still charged to the readers, the returned one to the pool
    assert_eq!(seen(), [(1, 1)]);
    assert_eq!(home.take(), Some(1));
    let next = home.lend(1).expect("the pool has room for the next batch while `b` is still read");
    drop((b, next));
    assert_eq!(seen(), [(1, 1), (1, 1), (0, 2)]);
    assert_eq!(home.ledger().teardown(), Ok(()));
}

#[test]
fn a_buffer_back_while_the_pool_is_full_keeps_its_readers_charge_until_taken() {
    let home = pool_of_three();
    let l = home.ledger();
    l.declare(Owner::Transport, 0);
    drop(home.lend(7).expect("room"));
    assert_eq!((l.charged(Owner::Samples), l.charged(Owner::Transport)), (1, 0), "never uncharged");
    assert_eq!(home.take(), Some(7));
    assert_eq!((l.charged(Owner::Samples), l.teardown()), (0, Ok(())));
    // a buffer no reader had is dropped rather than kept uncharged
    assert!(!home.put(8));
    assert_eq!(home.take(), None);
}

#[test]
fn a_failed_release_stays_charged_and_keeps_start_refused() {
    let home = pool_of_three();
    let l = home.ledger().clone();
    let lent = home.lend(7).expect("room");
    // the pool is gone: the buffer cannot go back
    drop(home);
    drop(lent);
    assert_eq!((l.charged(Owner::Samples), l.charged(Owner::Transport), l.failed()), (1, 0, 1));
    assert_eq!(l.teardown(), Err((Owner::Samples, 1)), "a release that failed is never proven torn down");
    // a charge dropped without its release is a failed release too
    drop(l.charge(Owner::Samples).expect("room"));
    assert_eq!((l.charged(Owner::Samples), l.failed()), (2, 2));
    assert!(l.charge(Owner::Samples).is_none(), "the failed ones still take the pool's room");
}

#[test]
fn the_pipe_charges_its_buffers_against_the_boards_pool() {
    let (bytes, fb, s, p) = batch(4, 1408, false);
    let c = fresh();
    let pipe = Pipe::start(0, false, c);
    pipe.set_view(Some(&model(1e-7, false, false)), 970, 448);
    let workers: &dyn crate::board::pipe::Workers = &pipe;
    // the board declares its pool of three with its batch; a batch no worker holds goes back at once
    let feed = || crate::board::pipe::Feed {
        raw: Box::new(Bytes(bytes.clone())),
        fb,
        first: 0,
        frames: 3,
        stamp: 0,
        seq0: 0,
        newest: None,
        decode: dec(&s, &p),
        codes: None,
        pool: 3,
        reservation: Default::default(),
    };
    c.acquire(3);
    workers.feed(feed());
    assert_eq!((pipe.pool.ledger().bound(Owner::Samples), workers.lent(), c.by_cause().1), (2, 0, 3));
    assert!(workers.take_buffer().is_some());
    // two batches with their readers (held here as the workers hold them)
    let fed: Vec<_> = (0..3)
        .map(|_| {
            c.acquire(3);
            let f = feed();
            pipe.feed_batch(f.raw, (fb, 0, 3, 0, 0), None, f.decode, None)
        })
        .collect();
    assert_eq!((workers.lent(), workers.teardown()), (2, Err(2)));
    // the third while the readers hold the other two buffers: refused, its frames left out for want of a buffer, its
    // buffer straight back for the next read
    assert!(fed[0].is_some() && fed[1].is_some() && fed[2].is_none());
    assert_eq!(c.by_cause().0[Cause::NoBuffer as usize], 3);
    assert!(workers.take_buffer().is_some() && workers.take_buffer().is_none());
    // drawn to the end: every buffer back, the stopped run torn down
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    pipe.help_done(&mut hp);
    drop(fed);
    assert_eq!((workers.lent(), workers.teardown()), (0, Ok(())));
    assert!(workers.take_buffer().is_some() && workers.take_buffer().is_some() && workers.take_buffer().is_none());
    assert_eq!(pipe.pool.ledger().charged(Owner::Transport), 0);
}

/// A pipe of its own, no worker thread (the helper, or `work` on the test's thread, draws), whose ledger charges what
/// this thread keeps for the screen while the guard lives (`board::pipe::stand_in`).
fn retaining(c: &'static Counters) -> (&'static Pipe, crate::board::pipe::StandIn) {
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    (pipe, crate::board::pipe::stand_in(pipe))
}

// Break it catches: a frame queued for the screen or a STOP's record without a charge, or its charge given back before
// it leaves: across a settings change, until the screen takes it, leaves it out or the state goes.
#[test]
fn retained_frames_stay_charged_across_a_settings_change_until_taken_or_left_out() {
    let c = fresh();
    let (pipe, _w) = retaining(c);
    let l = pipe.pool.ledger();
    let frame = |seq, stamp| Frame { seq, stamp, ..Default::default() };
    let mut g = crate::board::Shared { stamp: 1, ..Default::default() };
    g.queue.extend((1..=4).map(|k| frame(k, 1)));
    // a settings change (`Source::hw_hold`): the frames queued before it are stale, still held and still charged
    g.stamp = 2;
    g.queue.push_back(frame(5, 2));
    assert!(g.keep_replay(frame(6, 2)));
    assert_eq!(l.charged(Owner::Retained), 6);
    // the screen takes the current frame, the stale ones before it left out: each charge back as its frame leaves
    let f = g.pop_current(2, c).expect("the current frame");
    assert_eq!((f.seq, l.charged(Owner::Retained), c.by_cause().0[Cause::ObsoleteView as usize]), (5, 1, 4));
    assert_eq!(g.replay.take().map(|k| k.into_frame().seq), Some(6), "the STOP's record taken (`hw_stop`)");
    assert_eq!(l.charged(Owner::Retained), 0);
    // taken by the screen's step (`drain_queue`), left out at RUN (`discard_queue`), dropped with the state
    g.queue.extend((7..=10).map(|k| frame(k, 2)));
    assert!(g.keep_replay(frame(11, 2)));
    assert_eq!((g.queue.drain(..2).count(), l.charged(Owner::Retained)), (2, 3));
    g.queue.retain(|f| f.seq != 9);
    assert_eq!(l.charged(Owner::Retained), 2);
    g.discard_queue(Cause::ObsoleteView, c);
    assert_eq!(l.charged(Owner::Retained), 1);
    // retained records hold no START: the screen keeps them on purpose, and the next run cannot overwrite them
    assert_eq!(pipe.teardown(), Ok(()));
    drop(g);
    assert_eq!((l.charged(Owner::Retained), l.failed(), l.refused(Owner::Retained)), (0, 0, 0));
}

// Break it catches: a record kept beyond the bound of the retained records, or one left out without a count: the
// oldest make room as in a full queue, under `QueueFull`, a re-read one uncounted (ADR 0088 decision 7).
#[test]
fn a_full_retained_bound_refuses_and_counts_queue_full() {
    let c = fresh();
    let (pipe, _w) = retaining(c);
    let l = pipe.pool.ledger();
    assert_eq!(l.bound(Owner::Retained), 2 * crate::board::QUEUE_MAX + 2, "the queue's bound, a batch and a STOP");
    l.declare(Owner::Retained, 3);
    let frame = |seq, reread| Frame { seq, reread, ..Default::default() };
    let full = || c.by_cause().0[Cause::QueueFull as usize];
    let mut g = crate::board::Shared::default();
    g.queue.extend([frame(1, true), frame(2, false), frame(3, false), frame(4, false), frame(5, false)]);
    assert_eq!(g.queue.iter().map(|f| f.seq).collect::<Vec<_>>(), [3, 4, 5]);
    assert_eq!((full(), g.queue.full, l.charged(Owner::Retained), l.refused(Owner::Retained)), (1, 1, 3, 2));
    // a STOP's record finds no room: not kept, and not counted (no acquisition of its own)
    assert!(crate::board::Kept::new(frame(6, true)).is_none());
    // a queue with none of its own to give: the frame itself is left out
    let mut other = crate::board::Queue::default();
    other.push_back(frame(7, false));
    assert!(other.is_empty());
    assert_eq!((full(), other.full, l.refused(Owner::Retained)), (2, 1, 4));
    assert_eq!(c.by_cause().1, 2, "no other cause");
    drop(g);
    assert_eq!(l.charged(Owner::Retained), 0);
}

// Break it catches (review of #812): a STOP's record refused at the bound of the retained records replacing the one
// before it, so the screen lost the record it shows; or the refused one counted as a frame left out.
#[test]
fn a_refused_stop_record_keeps_the_one_before_it() {
    let c = fresh();
    let (pipe, _w) = retaining(c);
    let l = pipe.pool.ledger();
    l.declare(Owner::Retained, 2);
    let frame = |seq| Frame { seq, ..Default::default() };
    let mut g = crate::board::Shared::default();
    assert!(g.keep_replay(frame(1)));
    g.queue.push_back(frame(2));
    // the bound is full: the next view's record is refused, the one shown stays, charged
    assert!(!g.keep_replay(frame(3)));
    assert_eq!(g.replay.as_ref().map(|k| k.frame().seq), Some(1));
    assert_eq!((l.charged(Owner::Retained), l.refused(Owner::Retained), c.by_cause().1), (2, 1, 0));
    // room again (the screen took the queued frame): the next view's record replaces it, the old charge back
    assert!(g.queue.pop_front().is_some());
    assert!(g.keep_replay(frame(4)));
    assert_eq!((g.replay.as_ref().map(|k| k.frame().seq), l.charged(Owner::Retained)), (Some(4), 1));
    drop(g);
    assert_eq!((l.charged(Owner::Retained), l.failed()), (0, 0));
}

// Break it catches: a drawn set or the Average's runs uncharged while the screen has not taken them, or still charged
// once merged, taken, or left out at a switch of the screen's mode; a set the ledger refuses drawn anyway.
#[test]
fn contributions_are_charged_until_merged_taken_or_left_out() {
    let (bytes, fb, s, p) = batch(6, 1408, false);
    let c = fresh();
    let pipe = Pipe::start(0, false, c);
    let l = pipe.pool.ledger().clone();
    assert_eq!(l.bound(Owner::Contribution), 3 + 2 + Mail::RUNS, "the helper alone");
    let charged = || l.charged(Owner::Contribution);
    let mut m = model(1e-7, false, false);
    let feed = || pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, 6, 0, dec(&s, &p), None);
    // the helper draws a batch: its set charged while it draws, then in the mailbox for the screen
    let help = |hp: &mut Helper| {
        let b = feed();
        while pipe.help(hp) {}
        drop(b);
    };
    let mut hp = Helper::default();
    pipe.set_view(Some(&m), 970, 448);
    help(&mut hp);
    assert_eq!(charged(), 1);
    // contributions hold no START: they are the drawers' maps, not the source's storage
    assert_eq!(pipe.teardown(), Ok(()));
    let mut ph = Phosphor::new(970, 448);
    assert_eq!(pipe.merge(&mut ph, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0)).frames, 6);
    assert_eq!(charged(), 0, "released at the merge");
    help(&mut hp);
    assert_eq!(charged(), 1);
    // the screen leaves the fast path (`Ui::step_live`): the set left out, its charge back
    pipe.discard(true, true);
    assert_eq!((charged(), c.by_cause().0[Cause::ObsoleteView as usize]), (0, 6));
    // the Average: a worker (`work`, on this thread) folds runs, one charge each
    m.acq = AcqMode::Average;
    pipe.set_view(Some(&m), 970, 448);
    let work_on = || {
        let (tx, rx) = sync_channel(1);
        tx.send(feed()).unwrap();
        drop(tx);
        work(rx, &pipe.view, &pipe.mail, &pipe.cost, 0);
    };
    work_on();
    work_on();
    assert_eq!((Mail::lock(&pipe.mail).avg.len(), charged()), (2, 2));
    assert_eq!(pipe.take_average().iter().map(|r| r.frames).sum::<usize>(), 12);
    assert_eq!(charged(), 0, "released as the screen takes them");
    work_on();
    // Average -> Normal: the runs left out
    pipe.discard(false, true);
    assert_eq!((charged(), c.by_cause().0[Cause::ObsoleteView as usize]), (0, 12));
    // no contribution admitted: the frames left out for want of a set, nothing drawn or kept
    l.declare(Owner::Contribution, 0);
    work_on();
    m.acq = AcqMode::Normal;
    pipe.set_view(Some(&m), 970, 448);
    help(&mut hp);
    assert_eq!((charged(), c.by_cause().0[Cause::NoBuffer as usize], pending(&pipe)), (0, 12, false));
    assert!(Mail::lock(&pipe.mail).avg.is_empty());
    assert_eq!(l.failed(), 0);
}

// Break it catches (review of #812): the software Average's runs piling up without a limit over batches while the
// screen takes none (the buffers back with the source meanwhile), a run folded without a charge, or its frames left out
// uncounted.
#[test]
fn the_average_runs_stay_bounded_over_batches_the_screen_does_not_take() {
    let (bytes, fb, s, p) = batch(AVG_CLAIM, 1408, false);
    let c = fresh();
    let pipe = Pipe::start(0, false, c);
    let l = pipe.pool.ledger().clone();
    let bound = Mail::bound(1);
    assert_eq!(l.bound(Owner::Contribution), bound);
    let mut m = model(1e-7, false, false);
    m.acq = AcqMode::Average;
    pipe.set_view(Some(&m), 970, 448);
    // one batch, one run, folded by a worker (`work`, on this thread)
    let work_on = || {
        let (tx, rx) = sync_channel(1);
        tx.send(pipe.feed_codes(Box::new(Bytes(bytes.clone())), fb, 0, AVG_CLAIM, 0, dec(&s, &p), None)).unwrap();
        drop(tx);
        work(rx, &pipe.view, &pipe.mail, &pipe.cost, 0);
    };
    let no_buffer = || c.by_cause().0[Cause::NoBuffer as usize];
    let over = 3;
    for _ in 0..bound + over {
        work_on();
        assert!(Mail::lock(&pipe.mail).avg.len() <= bound && l.charged(Owner::Contribution) <= bound);
        // each batch's buffer is back with the source, which reads into it again, while the runs wait
        assert!(pipe.take_buffer().is_some());
        assert_eq!((pipe.lent(), pipe.teardown()), (0, Ok(())));
    }
    assert_eq!((Mail::lock(&pipe.mail).avg.len(), l.charged(Owner::Contribution)), (bound, bound));
    let left = (over * AVG_CLAIM) as u64;
    assert_eq!((no_buffer(), l.refused(Owner::Contribution), c.by_cause().1), (left, over as u64, left));
    // the screen takes them: every charge back, and the next batch is folded again
    assert_eq!(pipe.take_average().len(), bound);
    assert_eq!(l.charged(Owner::Contribution), 0);
    work_on();
    assert_eq!((Mail::lock(&pipe.mail).avg.len(), l.charged(Owner::Contribution), no_buffer()), (1, 1, left));
    assert_eq!(l.failed(), 0);
}

// Break it catches: a START held by records the screen keeps or maps not merged yet, or let through while a buffer of
// the stopped run is still with a reader; a failed release of either kind stays charged and visible.
#[test]
fn teardown_waits_for_the_readers_and_reports_every_charge() {
    let l = Ledger::new();
    for o in Owner::ALL {
        l.declare(o, 2);
    }
    let (kept, drawn) = (l.charge(Owner::Retained).expect("room"), l.charge(Owner::Contribution).expect("room"));
    assert_eq!(l.teardown(), Ok(()));
    let read = l.charge(Owner::Samples).expect("room");
    assert_eq!(l.teardown(), Err((Owner::Samples, 1)));
    read.release();
    assert_eq!(l.teardown(), Ok(()));
    // a set dropped by a drawer that never gave it back: charged and counted failed, the bound one smaller
    drop(drawn);
    assert_eq!((l.charged(Owner::Contribution), l.failed(), l.teardown()), (1, 1, Ok(())));
    kept.release();
    assert_eq!(Owner::ALL.map(|o| l.charged(o)), [0, 0, 0, 1, 0]);
    assert!(Owner::ALL.iter().all(|o| o.blocks_start() == (*o == Owner::Samples)));
}

// Break it catches (draw-pipeline plan, steps 2a and 3c): a newest record admitted to be drawn inside its batch without
// a view, under a view newer than its settings or in the software Average; or one left to the screen's early route in
// a view the workers draw maps in: a second channel in the view or in the record, a sparse view, Dots.
#[test]
fn the_newest_is_admitted_in_every_view_the_workers_draw() {
    let (w, h) = (970, 448);
    let record = |two: bool, stamp: u64| {
        let (bytes, fb, s, p) = batch(1, 100_000, two);
        let mut f = Frame::default();
        crate::board::dho::hw::decode_into(&bytes[..fb], &s, &p, 0, &mut f);
        Frame { stamp, ..f }
    };
    let pipe = Pipe::start(0, false, fresh());
    assert_eq!(pipe.admits_newest(&record(false, 0)), None, "no view");
    let mut m = model(1e-5, false, false);
    m.hw_stamp = 2;
    pipe.set_view(Some(&m), w, h);
    let gen = lock(&pipe.view).gen;
    assert_eq!(pipe.admits_newest(&record(false, 2)), Some(gen), "under the generation of the view");
    assert_eq!(
        pipe.admits_newest(&record(false, 3)),
        Some(gen),
        "settings newer than the view, as the workers take one"
    );
    assert_eq!(pipe.admits_newest(&record(false, 1)), None, "settings the view has left");
    assert_eq!(pipe.admits_newest(&record(true, 2)), Some(gen), "two channels in the record");
    // two channels, Dots, a sparse view: each admits it under its own generation
    let views =
        [model(1e-5, true, false), model(1e-5, false, true), model(1e-8, false, false), model(1e-8, true, true)];
    for (k, v) in views.iter().enumerate() {
        pipe.set_view(Some(&Model { hw_stamp: 2, ..v.clone() }), w, h);
        let gen = lock(&pipe.view).gen;
        assert_eq!(pipe.admits_newest(&record(k % 2 == 1, 2)), Some(gen), "view {}", k);
    }
    pipe.set_view(Some(&Model { acq: AcqMode::Average, ..m.clone() }), w, h);
    assert_eq!(pipe.admits_newest(&record(false, 2)), None, "the software Average");
    pipe.set_view(None, 0, 0);
    assert_eq!(pipe.admits_newest(&record(false, 2)), None, "the fast path off");
}

// Break it catches (draw-pipeline plan, step 2a; review of #854): the newest record of a batch drawn under a view
// other than the one that admitted it (the screen does not draw it, so that view's picture would hold a contribution
// the admission never named), left uncounted or counted twice when it leaves, or the other frames of the batch held
// back with it. The view moves between the admission and the drawing without a new settings stamp (a new picture size).
// Step 3c: the same in views beyond a dense channel 1 (two channels with Dots, a sparse view), the batch's picture with
// its newest that of each frame drawn.
#[test]
fn the_newest_record_is_drawn_only_under_the_view_that_admitted_it() {
    let (w, h) = (970, 448);
    let views = [(1e-6, 12_512, false, false), (1e-6, 12_512, true, true), (2e-8, 400, true, false)];
    for ((tdiv, memsel, two, dots), moved) in views.into_iter().flat_map(|v| [(v, false), (v, true)]) {
        let m = model(tdiv, two, dots);
        let (bytes, fb, s, p) = batch(6, memsel, two);
        let c = fresh();
        let pipe = Pipe::start(0, false, c);
        pipe.set_view(Some(&m), w, h);
        let gen = lock(&pipe.view).gen;
        // the newest frame of the six admitted under the view's generation (`Pipe::admits_newest`)
        pipe.declare_pool(TEST_POOL);
        Counters::add(&c.intake, 6);
        let raw = Box::new(Bytes(bytes.clone()));
        let b = pipe.feed_batch(raw, (fb, 0, 6, 0, 0), Some((5, gen)), dec(&s, &p), None).expect("room");
        if moved {
            pipe.set_view(Some(&m), w, h + 2);
        }
        let mut hp = Helper::default();
        while pipe.help(&mut hp) {}
        pipe.help_done(&mut hp);
        drop(b);
        let mut got = Phosphor::new(w, if moved { h + 2 } else { h });
        let n = pipe.merge(&mut got, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
        // the newest (frame 5) drawn under its own view, else left out once as an obsolete view, the others drawn
        let left = c.by_cause().0[Cause::ObsoleteView as usize];
        let at = format!("{} s/div, two {}, dots {}, moved {}", tdiv, two, dots, moved);
        assert_eq!((n.frames, left, c.by_cause().1), if moved { (5, 1, 1) } else { (6, 0, 0) }, "{}", at);
        let (want, ..) = reference(&bytes[..if moved { 5 * fb } else { 6 * fb }], fb, &s, &p, &m, w, got.h);
        assert!((0..NCH).all(|c| got.map[c] == want.map[c]), "{}", at);
    }
}

// A claimed frame lost by a drawer must not contribute either of its Peak detect bounds.
#[test]
fn peak_pairs_with_a_dropped_frame_equal_the_surviving_records() {
    let (w, h) = (970, 448);
    let mut m = model(1e-6, false, false);
    m.acq = AcqMode::Peak;
    let (bytes, fb, mut s, mut p) = frames_of(1, 8000, 6, &|k, _, i| {
        let centre = (i as f64 / 900.0).sin() * 0.25 + k as f64 * 0.18;
        centre + if i % 2 == 0 { -0.15 } else { 0.15 }
    });
    p.rate = 625_000_000;
    s.mode = oos_hal::dho::acq::Mode::Peak;
    let f = Arc::new(crate::board::dho::hw::decode(&bytes[..fb], &s, &p, 0));
    let window = m.time_per_div() as f64 * HDIV as f64;
    let record = crate::wave::to_record(&f, &m, 3600, window, -window / 2.0);
    assert!(record.peak && record.pairs);
    let (all, ..) = reference(&bytes, fb, &s, &p, &m, w, h);
    for gap in [0, 3, 5] {
        let c = fresh();
        let pipe = Pipe::start(0, false, c);
        pipe.set_view(Some(&m), w, h);
        pipe.declare_pool(TEST_POOL);
        c.acquire(6);
        let b = pipe.feed_batch(Box::new(Bytes(bytes.clone())), (fb, 0, 6, 0, 0), None, dec(&s, &p), None).unwrap();
        let mut hp = Helper::default();
        for i in 0..6 {
            if i == gap {
                // A second drawer claims this record but is refused a contribution buffer.
                let (r, lease) = b.claim(1).unwrap();
                assert_eq!(r, i..i + 1);
                let v = pipe.view_now().0.unwrap();
                let drawn = draw_range(&b, &lease, r, &v, (&mut None, &mut || None), &mut Frame::default(), 0);
                assert_eq!(drawn, 0);
            } else {
                assert!(pipe.help(&mut hp));
            }
        }
        assert!(!pipe.help(&mut hp));
        pipe.help_done(&mut hp);
        drop(b);
        let mut got = Phosphor::new(w, h);
        let n = pipe.merge(&mut got, None, &mut Renew::Keep, &mut [0; 4], &mut (0.0, 0.0));
        Counters::add(&c.used, n.frames);
        let survivors = [&bytes[..gap * fb], &bytes[(gap + 1) * fb..]].concat();
        let (want, ..) = reference(&survivors, fb, &s, &p, &m, w, h);
        assert!(want.map != all.map, "gap {gap} must affect the reference");
        assert!(got.map == want.map, "gap {gap}");
        assert_eq!(c.read(), (6, 5, 1));
        assert_eq!((c.by_cause().0[Cause::NoBuffer as usize], c.by_cause().1), (1, 1));
        assert_eq!(c.in_flight(|| 0, 0).total(), 0);
    }
}

// The frame-loop tests of the newest record inside its batch (step 2a) and of the whole-batch barrier (step 3c).
mod barrier;
mod newest;

// The workers' trigger and the record path's on one frame (step 4: one refinement provenance). Test-only for
// `board::boundary`: it reads frames through the board's decode, as the tests of this file do.
#[cfg(test)]
mod near;

// On the workers' codes route: a batch's picture in bands (step 6), Dots (step 7) and the zoom (step 9) from the codes;
// marked for the board boundary check, which reads the codes view they take (and the board's decode).
#[cfg(test)]
mod bands;
#[cfg(test)]
mod dots;
#[cfg(test)]
mod zoom;

// The dirty fold (step 5): the rows the drawing reports, and sets reused without counts of the batches before.
#[cfg(test)]
mod dirty;

// The software Average folded from the read-out words (step 10); test-only for the board boundary check.
#[cfg(test)]
mod average_codes;

// The statistics epoch of the drawers' statistics (step 8b).
mod epoch;

// The per-frame measurements of frames drawn from their codes (step 8); it reads frames as the board does.
#[cfg(test)]
mod codes_measure;
