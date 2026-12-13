// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The newest record the deposit workers draw inside its batch (draw-pipeline plan, step 2a) through the screen's
//! steps (`Ui::step`) with a pipe and counters of its own: the picture held until their merge, the merge, and STOP's
//! read again of that record.

use super::*;
use crate::stages::Picture;

// Break it catches (review of step 2a; unit 2026-12-08): the screen's copy of a record the workers draw renewing the
// picture before their merge brings it without drawing it (with minimum persistence a blank step, or an aged one); under
// minimum persistence and one channel the copy not standing in for its batch while the workers still draw it (a kept,
// late step), or counted, or its trigger statistics counted besides the batch's; with two channels the copy drawn as
// the stand-in (it costs records a second per channel, unit 2026-12-08); under a longer persistence the copy drawn
// besides its batch (twice in the picture); the merge one step later not shown or not counted, and STOP's read again of
// that record counted once more; the records of a picture (`:SYSTem:PIPeline:PICTures?`) counted for a kept step, under
// a longer persistence, twice for the stand-in and its batch, or for STOP's read again. One event order: the copy is taken one screen step before the batch is drawn and
// handed on.
#[test]
fn a_batch_merged_a_step_after_its_newest_keeps_the_picture_until_it_shows() {
    for (persist, two) in [(0, false), (0, true), (PERSIST.len() - 1, false)] {
        merged_a_step_after_its_newest(persist, two);
    }
}

fn merged_a_step_after_its_newest(persist: usize, two: bool) {
    use crate::wave::Source;
    let c = fresh();
    let pipe: &'static Pipe = Box::leak(Box::new(Pipe::start(0, false, c)));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 12_512, two);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, two, false);
    (ui.m.tscale, ui.m.ch, ui.m.dots, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), m.dots, 0.0, RunState::Run);
    ui.m.persist = persist;
    let minimum = PERSIST[persist].1 == 0.0;
    let stand_in = minimum && !two;
    let persist = (persist, two);
    let decode = dec(&s, &p);
    let frame = |k: usize, seq| {
        let mut f = Frame::default();
        decode(&bytes[k * fb..(k + 1) * fb], &mut f);
        Frame { seq, ..f }
    };
    let step = |ui: &mut crate::ui::Ui| ui.step(1.0 / 30.0);
    let queue = |f: Frame| shared.lock().unwrap().queue.push_back(f);
    // a record of the screen's own: the picture held
    step(&mut ui);
    queue(Frame { stamp: ui.m.hw_stamp, ..frame(0, 1) });
    step(&mut ui);
    let chs = if two { 2 } else { 1 };
    let held: Vec<Vec<u16>> = ui.ph.map[..chs].to_vec();
    assert!(held.iter().all(|h| h.iter().any(|&x| x > 0)) && ui.counts.used == 1, "a record of its own drawn");
    // a batch of ten, its newest admitted under the view's generation: its marked copy queued, the batch not drawn
    let stamp = ui.m.hw_stamp;
    let gen = pipe.admits_newest(&Frame { stamp, ..frame(9, 11) }).expect("the view admits the newest");
    pipe.declare_pool(TEST_POOL);
    Counters::add(&c.intake, 10);
    let raw = Box::new(Bytes(bytes.clone()));
    let b = pipe.feed_batch(raw, (fb, 0, 10, stamp, 2), Some((9, gen)), dec(&s, &p), None).expect("room");
    queue(Frame { stamp, drawn: true, ..frame(9, 11) });
    let (records, edges) = (ui.counts.records, ui.fast.edges);
    step(&mut ui);
    assert_eq!(ui.counts.records, records + 1, "the copy is the record for its readers");
    assert_eq!(ui.fast.edges, edges, "{:?}: counted with the batch", persist);
    if stand_in {
        let mut alone = crate::wave::Phosphor::new(ui.ph.w, ui.ph.h);
        draw_frame(&mut alone, &ui.m, &frame(9, 11), None);
        assert!(ui.ph.map[0] == alone.map[0], "the copy stands in for its batch, on a picture replaced");
        assert_eq!((ui.counts.used, ui.counts.picture), (1, Some(Picture::New)));
        assert_eq!(ui.counts.picture_records, Some(1), "the stand-in alone is the picture's record");
        assert!(ui.counts.picture_on_time, "a stand-in's merge took no batch late");
    } else {
        assert!(ui.ph.map[..chs] == held[..], "{:?}: the picture held stays until the merge", persist);
        assert_eq!((ui.counts.used, ui.counts.picture), (1, Some(Picture::Late)), "{:?}", persist);
        assert_eq!(ui.counts.picture_records, None, "{:?}: a kept picture adds no records", persist);
    }
    // one screen step later: the batch drawn and handed on, the merge shows it, its newest included
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    pipe.help_done(&mut hp);
    drop(b);
    step(&mut ui);
    let (mut want, ..) = reference(&bytes, fb, &s, &p, &ui.m, ui.ph.w, ui.ph.h);
    if !minimum {
        // the batch added to the picture held, its newest once
        for (w, h) in want.map.iter_mut().zip(&held) {
            for (x, &h) in w.iter_mut().zip(h) {
                *x = x.saturating_add(h);
            }
        }
    }
    assert!(ui.ph.map[..chs] == want.map[..chs], "{:?}: the picture is the batch's", persist);
    assert_eq!((ui.counts.used, ui.counts.picture), (11, Some(Picture::New)));
    // the records of the picture: the batch's ten, the stand-in replaced and not counted again; none under a longer
    // persistence
    assert_eq!(ui.counts.picture_records, minimum.then_some(10), "{:?}", persist);
    assert_eq!(ui.counts.picture_on_time, minimum, "{:?}: a batch without a target is on time", persist);
    // STOP's read again of the newest (its own number 12, the batch's 11): no use, a picture kept
    ui.m.run = RunState::Stop;
    step(&mut ui);
    {
        let mut g = shared.lock().unwrap();
        g.queue.push_back(Frame { stamp: ui.m.hw_stamp, reread: true, origin: Some(11), ..frame(9, 12) });
        g.final_ack = g.final_req;
    }
    let records = ui.counts.records;
    step(&mut ui);
    assert_eq!(ui.counts.records, records + 1, "the read again is the record");
    assert_eq!((ui.counts.used, ui.counts.picture, ui.counts.picture_records), (11, Some(Picture::NoBatch), None));
    // eleven acquired: used, or left out or held by the queue or the workers
    let g = shared.lock().unwrap();
    let workers = c.by_cause().1
        + c.intake.load(Ordering::Relaxed)
        + c.unclaimed.load(Ordering::Relaxed)
        + c.drawing.load(Ordering::Relaxed);
    assert_eq!((ui.counts.used, g.dropped + g.queued() + workers), (11, 0));
}

// Break it catches (unit 2026-12-08: 13.6 % late steps at 4 ch 1 us, two to four channels have no stand-in): the step
// in which a batch due becomes whole after the step began keeping its picture (Late, the batch shown a step later)
// instead of its merge waiting for it; or the batch drawn into the picture by the frame loop instead of swapped in.
#[test]
fn a_batch_whole_after_its_step_began_shows_in_that_step() {
    use crate::pacing::{Snapshot, Steps};
    use crate::wave::Source;
    const MS: u64 = 1_000_000;
    let c = fresh();
    // the step clock: step 11 began at 100 ms, steps of 3 s (flips of 1 s: room for the wait however loaded)
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    steps.set_now(100 * MS);
    steps.publish(Snapshot { step: 11, next_ns: 3_100 * MS, period_ns: 3_000 * MS });
    let mut pipe = Pipe::start(0, false, c);
    pipe.steps = steps;
    let pipe: &'static Pipe = Box::leak(Box::new(pipe));
    let _own = own(pipe);
    let (bytes, fb, s, p) = batch(10, 12_512, true);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, true, false);
    (ui.m.tscale, ui.m.ch, ui.m.dots, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), m.dots, 0.0, RunState::Run);
    ui.m.persist = 0;
    let decode = dec(&s, &p);
    let frame = |k: usize, seq| {
        let mut f = Frame::default();
        decode(&bytes[k * fb..(k + 1) * fb], &mut f);
        Frame { seq, ..f }
    };
    let queue = |f: Frame| shared.lock().unwrap().queue.push_back(f);
    // a record of the screen's own, then a batch of ten with its newest, drawn and staged but held by its last holder
    ui.step(1.0 / 30.0);
    queue(Frame { stamp: ui.m.hw_stamp, ..frame(0, 1) });
    ui.step(1.0 / 30.0);
    let stamp = ui.m.hw_stamp;
    let gen = pipe.admits_newest(&Frame { stamp, ..frame(9, 11) }).expect("the view admits the newest");
    pipe.declare_pool(TEST_POOL);
    Counters::add(&c.intake, 10);
    let raw = Box::new(Bytes(bytes.clone()));
    let b = pipe.feed_batch(raw, (fb, 0, 10, stamp, 2), Some((9, gen)), dec(&s, &p), None).expect("room");
    queue(Frame { stamp, drawn: true, ..frame(9, 11) });
    let mut hp = Helper::default();
    while pipe.help(&mut hp) {}
    pipe.help_done(&mut hp);
    // the step: its holder lets the batch go once the merge waits for it (bounded, should the merge not wait)
    std::thread::scope(|sc| {
        sc.spawn(move || {
            let t = std::time::Instant::now();
            while pipe.waits.load(Ordering::Relaxed) == 0 && t.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::yield_now();
            }
            drop(b);
        });
        ui.step(1.0 / 30.0);
    });
    let (want, ..) = reference(&bytes, fb, &s, &p, &ui.m, ui.ph.w, ui.ph.h);
    assert!(ui.ph.map[..2] == want.map[..2], "the picture is the batch's, in the step it became whole");
    assert_eq!((ui.counts.used, ui.counts.picture, ui.counts.picture_records), (11, Some(Picture::New), Some(10)));
    assert_eq!(pipe.pool.ledger().merge_waits(), (1, 1));
}

// Break it catches (the owner's flicker gate of 2026-12-09: the spread over the pictures on time, from `:SYSTem:
// PIPeline:PICTures?` fields 16-18): through the screen's steps (`Ui::step`), a picture whose merge took a batch after
// the step it was meant for counted on time, or one merged in its step not; a record of the screen's own (no target)
// counted late; the records of a late picture left out of fields 9-15 (they count every new picture).
#[test]
fn a_picture_merged_after_its_batch_step_counts_its_records_but_not_on_time() {
    use crate::pacing::{Snapshot, Steps};
    use crate::wave::Source;
    let c = fresh();
    // the step clock of the pipe and of `stages::on_time` on this thread: step 11
    let steps: &'static Steps = Box::leak(Box::new(Steps::new()));
    steps.publish(Snapshot { step: 11, next_ns: 0, period_ns: 33_333_333 });
    let _clock = crate::stages::own_clock(steps);
    let mut pipe = Pipe::start(0, false, c);
    pipe.steps = steps;
    let pipe: &'static Pipe = Box::leak(Box::new(pipe));
    let _own = own(pipe);
    pipe.declare_pool(TEST_POOL);
    let (bytes, fb, s, p) = batch(10, 12_512, false);
    let shared: crate::board::HwShared = Default::default();
    let mut ui = crate::ui::Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let m = model(1e-6, false, false);
    (ui.m.tscale, ui.m.ch, ui.m.dots, ui.m.trig_level, ui.m.run) = (m.tscale, m.ch.clone(), m.dots, 0.0, RunState::Run);
    ui.m.persist = 0;
    let decode = dec(&s, &p);
    let frame = |k: usize, seq| {
        let mut f = Frame::default();
        decode(&bytes[k * fb..(k + 1) * fb], &mut f);
        Frame { seq, ..f }
    };
    // a record of the screen's own: a new picture of one record, on time (its step merged nothing)
    ui.step(1.0 / 30.0);
    shared.lock().unwrap().queue.push_back(Frame { stamp: ui.m.hw_stamp, ..frame(0, 1) });
    ui.step(1.0 / 30.0);
    assert_eq!(
        (ui.counts.picture, ui.counts.picture_records, ui.counts.picture_on_time),
        (Some(Picture::New), Some(1), true)
    );
    // a batch of ten meant for step 11 merged in step 11, then one meant for step 11 merged in step 12
    for (k, (target, now, on_time)) in [(11, 11, true), (11, 12, false)].into_iter().enumerate() {
        steps.publish(Snapshot { step: now, next_ns: 0, period_ns: 33_333_333 });
        let id = k as u64 + 1;
        let aimed = pipe.pool.ledger().reserve(10).expect("funded").aim(record::Record::new(
            (id, 10, 0),
            Some(target),
            [0; 5],
            steps,
        ));
        Counters::add(&c.intake, 10);
        let raw = Box::new(Bytes(bytes.clone()));
        let seq0 = 2 + 10 * k as u64;
        let b = pipe.feed_reserved(raw, (fb, 0, 10, ui.m.hw_stamp, seq0), None, dec(&s, &p), None, Some(aimed));
        let mut hp = Helper::default();
        while pipe.help(&mut hp) {}
        pipe.help_done(&mut hp);
        drop(b.expect("room"));
        ui.step(1.0 / 30.0);
        let got = (ui.counts.picture, ui.counts.picture_records, ui.counts.picture_on_time);
        assert_eq!(got, (Some(Picture::New), Some(10), on_time), "meant for step {}, merged in step {}", target, now);
    }
    assert_eq!(pipe.pool.ledger().lateness(), (1, 1), "the merge in step 12 is the ledger's late one too");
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
