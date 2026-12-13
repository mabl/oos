// SPDX-License-Identifier: GPL-2.0-or-later

//! Stock batch ring-fill waits against the simulated FPGA and its virtual clock (ADR 0053).

// the DHO800/DHO900's rates and record sizes
#![cfg(oos_board = "dho")]

use oos_hal::dho::boot::Clock;
use oos_hal::dho::bus::DmaBuf;
use oos_hal::dho::hz;
use oos_hal::dho::scu::PLAYINFO_DONE;
use oos_hal::dho::seq::{acquire_batch_on, acquire_batch_planned, frames, Fill, Settings, State};
use oos_hal::dho::sim::{unit, Event, Scene, Time, View};

const FIRST_TRIGGER_US: i128 = 50_000;
const WAIT_MS: u64 = 25;
const FS_PER_US: i128 = 1_000_000_000;

fn scene(p: &hz::Params, period_us: i128) -> Scene {
    Scene {
        volts: Box::new(|_, _| 0.0),
        la: None,
        first_fs: FIRST_TRIGGER_US * FS_PER_US,
        period_fs: Some(period_us * FS_PER_US),
        auto_fs: None,
        view: View { cal: [(1.0, 0.0); 4], dot_fs: p.dot_fs as i128, pre: p.pre, post: p.post },
    }
}

#[test]
fn idle_runs_while_the_ring_fills_and_never_after() {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 1_000));
    let mut work_clock = Time(u.clone());
    let mut dma = DmaBuf::new();
    let (mut calls, mut full_at) = (0, None);
    let r = acquire_batch_on(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        WAIT_MS,
        |_| {},
        || false,
        || {
            calls += 1;
            // One record arrives during each call's work.
            work_clock.sleep_us(1_000);
            if u.borrow().trigger_fs(s.frames - 1).is_some() && full_at.is_none() {
                full_at = Some(calls);
            }
            true
        },
    );
    assert_eq!(r, Ok(10));
    // One record is ready after the arm poll. Nine calls fill the ring, well before the fill budget expires.
    assert_eq!(calls, 9);
    assert_eq!(full_at, Some(calls));
    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    assert!(readout_us - ready_us < i128::from(WAIT_MS) * 1_000);
}

#[test]
fn the_fill_budget_starts_when_the_first_record_is_ready() {
    // The trigger wait alone exceeds the fill budget. A second trigger arrives within a fresh budget, and a
    // third would arrive after it.
    check_idle_fill(16_000, 2);
}

#[test]
fn without_work_the_wait_is_unchanged() {
    // The second trigger comes after the fill deadline, leaving nine of the ten armed slots empty.
    check_idle_fill(32_000, 1);
}

fn check_idle_fill(period_us: i128, expected_count: u32) {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    assert_eq!(frames(&s, &p), 10);
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, period_us));
    let mut dma = DmaBuf::new();
    let mut calls = 0;
    let r = acquire_batch_on(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        WAIT_MS,
        |_| {},
        || false,
        || {
            calls += 1;
            false
        },
    );
    assert_eq!(r, Ok(expected_count));
    assert!(calls > 0, "the hook was never called");

    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    let budget_us = i128::from(WAIT_MS) * 1_000;
    assert!(ready_us >= FIRST_TRIGGER_US && ready_us > budget_us, "first ready at {ready_us} us");
    // Readout starts within one 200 us fill poll plus the simulated register accesses.
    let fill_us = readout_us - ready_us;
    assert!((budget_us..=budget_us + 250).contains(&fill_us), "fill took {fill_us} us after first ready");
}

// Break it catches (#998): a planned fill asked before the wait for the first trigger (it would see the arm's time, not
// the first record's), or a held fill that ends when the ring is full instead of at its planned time.
#[test]
fn a_planned_fill_is_asked_at_the_first_record_and_a_held_one_reads_at_its_time() {
    let s = Settings { tdiv: 1e-6, frames: 3, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    // a trigger every millisecond: three frames are in the ring two milliseconds after the first
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 1_000));
    let mut dma = DmaBuf::new();
    let mut asked = None;
    let fill = |now_us| {
        asked = Some(now_us);
        Fill { wait_us: 12_000, hold: true, frame_ns: 0, least_us: 0, full_us: 0 }
    };
    let r = acquire_batch_planned(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        fill,
        |_| {},
        || false,
        |_, _| false,
    );
    assert_eq!(r, Ok(3), "the ring's three frames");
    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    let asked = i128::from(asked.expect("fill asked"));
    assert!(asked >= ready_us && asked - ready_us < 250, "asked at {asked} us, first ready at {ready_us} us");
    let fill_us = readout_us - ready_us;
    assert!((12_000..=12_250).contains(&fill_us), "held to its time: read {fill_us} us after the first");
}

// Break it catches (#998, a read as long as its frames): a held fill whose end does not move earlier with the frames in
// the ring (its read then ends late by their read), or one that ends below its least.
#[test]
fn a_held_fill_ends_sooner_by_the_read_of_the_frames_in_the_ring() {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let read = |least_us: u64| {
        let mut st = State::handover(1, None);
        let p = st.configure(&s, None, None).unwrap().1;
        // a trigger every millisecond, a read of a millisecond a frame: due 12 ms after the first, the fill ends when
        // the frames it holds then are read by that time, at 6 ms with 7 frames
        let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 1_000));
        let mut dma = DmaBuf::new();
        let fill = |_| Fill { wait_us: 12_000, hold: true, frame_ns: 1_000_000, least_us, full_us: 0 };
        let r = acquire_batch_planned(
            &mut st,
            &s,
            &p,
            &mut bar,
            &mut c2h,
            &mut dma,
            &mut clock,
            false,
            fill,
            |_| {},
            || false,
            |_, _| false,
        );
        let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
        (r.expect("read"), readout_us - ready_us)
    };
    let (count, fill_us) = read(0);
    assert!((6..=7).contains(&count) && (5_500..=6_500).contains(&fill_us), "{} frames after {} us", count, fill_us);
    let (count, fill_us) = read(9_000);
    assert!(count == 10 && (9_000..=9_250).contains(&fill_us), "the least: {} frames after {} us", count, fill_us);
}

// Break it catches (#998, a fixed count a picture): a held fill of a fixed count that reads at its slot with fewer
// frames than armed (its picture short), or one that waits for them past `full_us` (the trigger stopped).
#[test]
fn a_fill_of_a_fixed_count_waits_past_its_slot_for_its_frames() {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let read = |full_us: u64| {
        let mut st = State::handover(1, None);
        let p = st.configure(&s, None, None).unwrap().1;
        // a trigger every millisecond: the slot 5 ms after the first holds six frames, all ten some 9 ms after it
        let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 1_000));
        let mut dma = DmaBuf::new();
        let fill = |_| Fill { wait_us: 5_000, hold: true, frame_ns: 0, least_us: 0, full_us };
        let r = acquire_batch_planned(
            &mut st,
            &s,
            &p,
            &mut bar,
            &mut c2h,
            &mut dma,
            &mut clock,
            false,
            fill,
            |_| {},
            || false,
            |_, _| false,
        );
        let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
        (r.expect("read"), readout_us - ready_us)
    };
    let (count, fill_us) = read(0);
    assert!(count < 10 && (5_000..=5_250).contains(&fill_us), "no fixed count: {} frames after {} us", count, fill_us);
    let (count, fill_us) = read(50_000);
    assert!(count == 10 && (8_500..=9_500).contains(&fill_us), "all ten: {} frames after {} us", count, fill_us);
    let (count, fill_us) = read(7_000);
    assert!(count < 10 && (7_000..=7_250).contains(&fill_us), "at most `full_us`: {} after {} us", count, fill_us);
}

// Break it catches (#998, the acquisition thread helps the workers in a held fill): the time left of the fill not given
// to the idle work, or given without the read of the frames in the ring, so that work the caller takes only while it
// fits moves the read past its slot.
#[test]
fn idle_work_that_fits_the_time_left_keeps_a_held_fill_at_its_slot() {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    // a trigger every millisecond, a read of 0.5 ms a frame: due 12 ms after the first
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 1_000));
    let mut work_clock = Time(u.clone());
    let mut dma = DmaBuf::new();
    let fill = |_| Fill { wait_us: 12_000, hold: true, frame_ns: 500_000, least_us: 0, full_us: 0 };
    let (mut lefts, mut worked) = (Vec::new(), 0);
    let r = acquire_batch_planned(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        fill,
        |_| {},
        || false,
        |left, _| {
            lefts.push(left);
            // a frame drawn takes 0.7 ms: drawn only while it fits
            let fits = left >= 700;
            if fits {
                work_clock.sleep_us(700);
                worked += 1;
            }
            fits
        },
    );
    let count = r.expect("read");
    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    let end = 12_000 - i128::from(count) * 500;
    let fill_us = readout_us - ready_us;
    assert!(worked > 5 && lefts.windows(2).all(|w| w[1] < w[0]), "worked {} times, left {:?}", worked, lefts);
    assert!((end..=end + 250).contains(&fill_us), "{} frames, read {} us after the first, due {}", count, fill_us, end);
}

// Break it catches (PR #1022 review): a held fill that does not look at the stop request and runs out its whole step
// before the read after a STOP or new settings.
#[test]
fn a_stop_request_ends_a_held_fill_and_reads_the_ring() {
    let s = Settings { tdiv: 1e-6, frames: 10, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    // a trigger every 20 ms; the fill is held for 150 ms, the stop request comes 30 ms after the first trigger
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, 20_000));
    let mut dma = DmaBuf::new();
    let fill = |_| Fill { wait_us: 150_000, hold: true, frame_ns: 0, least_us: 0, full_us: 0 };
    let stop_at = FIRST_TRIGGER_US + 30_000;
    let r = acquire_batch_planned(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        false,
        fill,
        |_| {},
        || u.borrow().now_us() >= stop_at,
        |_, _| false,
    );
    let count = r.expect("the frames in the ring are read");
    assert!((1..10).contains(&count), "{} frames", count);
    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    let fill_us = readout_us - ready_us;
    let cut_us = stop_at - ready_us;
    assert!((cut_us..=cut_us + 10_500).contains(&fill_us), "read {} us after the first, stop at {}", fill_us, cut_us);
}

// Break it catches: a fill that waits out its 25 ms for a frame that cannot come (the same loop without `can_come`).
// 1 ms/div at 100 kpts is a record of 16 ms: the second frame is there 16 ms after the first, the third would be due
// at 32 ms, past the wait.
// The batch of 20 frames armed, records every `period_us`, its fill `hold`ing or not; `late_us`: armed ahead and read
// that long after the arm (the decode or the funding of the batch before took so long). Returns the frames read, the
// time from the first record to the read-out, and the record's length.
fn slow_record_batch(period_us: i128, hold: bool, late_us: Option<u64>) -> (u32, i128, i128) {
    let s = Settings { tdiv: 1e-3, depth: 100_000, frames: 20, window: None, ..Settings::default() };
    let mut st = State::handover(1, None);
    let p = st.configure(&s, None, None).unwrap().1;
    let record_us = i128::from(p.memsel) * 1_000_000 / i128::from(p.rate);
    assert!((15_000..=17_000).contains(&record_us), "a record of {record_us} us");
    assert_eq!(frames(&s, &p), 20);
    let (u, mut bar, mut c2h, mut clock) = unit(scene(&p, period_us));
    let mut dma = DmaBuf::new();
    if let Some(late_us) = late_us {
        oos_hal::dho::seq::prearm(&mut st, &s, &p, &mut bar, &mut c2h, &mut clock, |_| {}).unwrap();
        clock.sleep_us(late_us);
    }
    let fill = |_| Fill { wait_us: WAIT_MS * 1_000, hold, frame_ns: 0, least_us: 0, full_us: 0 };
    let r = acquire_batch_planned(
        &mut st,
        &s,
        &p,
        &mut bar,
        &mut c2h,
        &mut dma,
        &mut clock,
        late_us.is_some(),
        fill,
        |_| {},
        || false,
        |_, _| false,
    );
    let (ready_us, readout_us) = ready_and_readout_us(&u.borrow().trace);
    (r.expect("the batch is read"), readout_us - ready_us, record_us)
}

#[test]
fn a_fill_ends_when_no_further_record_can_complete_in_its_wait() {
    // records 16 ms apart: the second is in the ring 16 ms after the first; a third is due at 32 ms, after the wait
    let (count, fill_us, record_us) = slow_record_batch(16_000, false, None);
    assert_eq!(count, 2);
    assert!(fill_us <= record_us + 1_000, "the fill took {fill_us} us for two records of {record_us} us");
}

#[test]
fn a_held_fill_runs_to_its_time_whatever_the_ring_holds() {
    let (count, fill_us, _) = slow_record_batch(16_000, true, None);
    assert_eq!(count, 2);
    assert!((25_000..=25_300).contains(&fill_us), "the held fill took {fill_us} us");
}

#[test]
fn a_slow_trigger_still_waits_the_whole_fill_for_the_second_record() {
    // the second record is due at 24 ms, within the wait: it is waited for, and then nothing more can come
    let (count, fill_us, _) = slow_record_batch(24_000, false, None);
    assert_eq!(count, 2);
    assert!((23_000..=25_000).contains(&fill_us), "the fill took {fill_us} us");
    // due at 30 ms, past the wait: one record, the wait runs out as before
    let (count, fill_us, _) = slow_record_batch(30_000, false, None);
    assert_eq!(count, 1);
    assert!((25_000..=25_300).contains(&fill_us), "the fill took {fill_us} us");
}

#[test]
fn a_batch_armed_ahead_and_read_late_keeps_the_records_that_come_in_its_wait() {
    // armed ahead, read 60 or 90 ms after the arm: records came every 16 ms meanwhile, and the next is due within the
    // wait (the bound counts from the arm, not from the late read)
    for late_us in [60_000, 90_000] {
        let (count, _, record_us) = slow_record_batch(16_000, false, Some(late_us));
        // the first record is there after the first trigger at 50 ms and a record's play; then one every 16 ms,
        // and the read waits out its 25 ms for those still to come
        let first_us = FIRST_TRIGGER_US + record_us / 2;
        let by_the_read = ((late_us as i128 + 25_000 - first_us).max(0) / 16_000 + 1) as u32;
        assert!(count + 1 >= by_the_read && count >= 3, "{count} records at {late_us} us, {by_the_read} possible");
    }
}

#[test]
fn can_come_follows_the_record_and_the_end_of_the_fill() {
    let rule = Fill { wait_us: 25_000, hold: false, frame_ns: 0, least_us: 0, full_us: 0 };
    // 16 ms records: a second can come after the first, a third not
    assert!(rule.can_come(1, 16_000, 0));
    assert!(!rule.can_come(2, 16_000, 0));
    // the wait is 25 ms and the lateness 1 ms: the third of 12.5 ms records is due at its end and a record due
    // within 26 ms counts as coming, one due at 26.2 ms does not
    assert!(rule.can_come(2, 12_500, 0));
    assert!(rule.can_come(2, 12_900, 0));
    assert!(!rule.can_come(2, 13_100, 0));
    assert!(!rule.can_come(3, 12_500, 0));
    // a first record that was there before the fill's start leaves that time to the records after it
    assert!(rule.can_come(2, 16_000, 6_100));
    assert!(!rule.can_come(2, 16_000, 5_900));
    // a fill that goes on past its end for its frames (`full_us`) waits for those as well
    assert!(Fill { full_us: 40_000, ..rule }.can_come(2, 16_000, 0));
    assert!(!Fill { full_us: 40_000, ..rule }.can_come(3, 16_000, 0));
    // a held fill reads at its planned time whatever the ring holds
    assert!(Fill { hold: true, ..rule }.can_come(2, 16_000, 0));
}

fn ready_and_readout_us(events: &[Event]) -> (i128, i128) {
    let mut trace = events.iter();
    let ready_us = trace
        .find_map(|event| match event {
            Event::Read { us, off: 0x4080, v, .. } if v & PLAYINFO_DONE != 0 => Some(*us),
            _ => None,
        })
        .expect("the first ready poll");
    let readout_us = trace
        .find_map(|event| match event {
            Event::Write { us, .. } => Some(*us),
            _ => None,
        })
        .expect("the first readout write after the ready poll");
    (ready_us, readout_us)
}
