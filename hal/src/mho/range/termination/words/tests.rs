// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use Event::*;

// Different high input selectors exercise every high gear. Keep all four synthetic
// channels on the same scale so that a scale match cannot hide a routing error.
fn records(vga: i32) -> Payloads {
    let mut p = synthetic(ff::SCALE_NV, i32::from(vga == 2), vga);
    for ch in 0..4 {
        let slot = calfiles::slot(ff::SCALE_NV).unwrap();
        let at = calfiles::vertical_offset(0, ch, slot).unwrap();
        let r = &mut p.vertical[at..at + calfiles::RECORD];
        r[..8].copy_from_slice(&ff::SCALE_NV.to_le_bytes());
        let mode = if ch == 0 { 0 } else { 2 };
        for (i, v) in [ch as i32, mode, 1, mode, 1, 3, 1].into_iter().enumerate() {
            r[8 + 4 * i..12 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        r[40..48].copy_from_slice(&(1.125 + ch as f64 / 8.0).to_le_bytes());
        r[48..52].copy_from_slice(&(31000 + ch as i32).to_le_bytes());
        for bank in [2, 3] {
            let dst = calfiles::vertical_offset(bank, ch, slot).unwrap();
            p.vertical.copy_within(at..at + calfiles::RECORD, dst);
        }
        let at = ch * 32 + ch * 8;
        p.lsb[at..at + 8].copy_from_slice(&0.01f64.to_le_bytes());
        for i in 15..35 {
            p.zero[ch * zero::BLOCK + 4 * i] = 1;
        }
    }
    p
}

fn settled(ch: AnalogChannel, cal: &Cal) -> Input {
    let mut s = [0x8080; 64];
    afe_input(&mut s, cal, OffsetDac::of(cal).code(0)).unwrap();
    Input { afe: AfeShadow::new(ch, s), gear: [0, 4, 0, 1][ch.index()], wave: wpu(cal.record.gain) }
}

const STATUS: [Option<u16>; 2] = [Some(0x800), Some(0)];

// Full words calculated from the fixture, independent of the shadow updates, selection
// and high range builder. Include repeated words, both control edges and each status read.
fn expected(ch: AnalogChannel, group: usize) -> Vec<(AnalogChannel, Event)> {
    let i = ch.index();
    let input = usize::from(group == 2);
    let mode = [0xe080, 0xe080, 0xa080][group];
    let high = if i == 0 { 0xc080 } else { 0x8080 };
    let n = (16 * i + 5 * group + 1) as u16;
    let v = 0x180 + n;
    let sga = (n + 1) * 128 + n + 2;
    let (trim, split, released) = match group {
        0 => (Write(0x32, 0xb080 + 0x200 * i as u16), 0x9080, 0xcc82),
        1 => (Write(0x2c, 0x84b2), 0x8000 + n * 32, 0xccb2),
        _ => {
            let word = 0x8801 + (v / 32) * 64;
            (Write(0x2c, word), 0x8080 + n % 32, word + 0x4400)
        }
    };
    let mut events = vec![
        Write(0x2e, 0x5805),
        Control(0x102),
        Write(0x23, if i == 0 { 0x8401 } else { 0x8080 }),
        Write(0x29, 0x8340),
        Write(0x2a, if i == 0 { 0xc080 } else { 0xe080 }),
        Write(7, mode),
        Write(0x2f, 0x8081),
        Write(7, mode),
        Write(0x2c, [0xc080, 0xc480, 0xc880][group]),
        Write(0x2c, [0x8080, 0x8480, 0x8880][group]),
        Write(7, mode),
        Write(0x2c, [0x8082, 0x8482, 0x8881][group]),
        Write(0x2d, 0x4080),
        Write(0x2e, 0x6805),
        Write(0x2e, 0xa805),
        Write(0x2b, 0xcc80),
        Gear(input as u8),
        trim,
        Write(0x36, split),
        Write(0x2d, 0x4000 + sga),
        Write(6, 0x8080 + (n + 4) * 256 + n + 3),
        Control(2),
        Control(0x102),
        Write(0x28, 30005 - (2048 >> (i + input))),
        Control(2),
        Write(0x2e, 0xa805),
        Control(0x102),
        Status(Some(0x800)),
        Write(0x2f, 0x8080),
        Write(0x2c, released),
        Write(0x2d, 0xc000 + sga),
        Status(Some(0)),
        Write(7, high),
    ];
    if i != 0 {
        events.push(Write(0x20, [0, 0xa080, 0x8084, 0x8086][i]));
    }
    events.extend([
        Write(0x23, if i == 0 { 0xac01 } else { 0x9080 }),
        Write(7, high),
        Write(0x29, if i == 0 { 0x8040 } else { 0x8240 }),
        Write(0x29, if i == 0 { 0x8040 } else { 0x8240 }),
        Write(7, high),
        Write(0x2a, if i == 0 { 0xc080 } else { 0xe080 }),
        Write(0x2a, if i == 0 { 0x4080 } else { 0x6080 }),
        Write(0x2e, 0x9805),
        Write(0x2e, 0x5805),
        Write(0x2b, 0xcc80),
        Gear([0, 4, 0, 1][i]),
    ]);
    if i == 0 {
        events.extend([Write(0x23, 0xac01), Write(0x35, 0x8001)]);
    } else {
        events.push(Write(0x26, 0x8401));
    }
    events.extend([Write(0x27, 0x8181), Write(6, 0x8181)]);
    if i == 0 {
        events.extend([Write(0x24, 0x8000), Write(0x25, 0x8000)]);
    } else {
        events.extend([
            Write(0x22, 0x0080),
            Write(0x20, [0, 0xa080, 0x8084, 0x8086][i]),
            Write(0x21, 0x73),
            Write(0x21, 0x73),
            Write(0x21, 0x73),
        ]);
    }
    events.extend([Control(2), Control(0x102), Write(0x28, 31000 + i as u16), Control(2)]);
    events.into_iter().map(|e| (ch, e)).collect()
}

#[test]
fn each_physical_input_in_every_layout_matches_every_word_and_preserves_neighbors() {
    let adc = [0; 0x790];
    let bw = [0; 4 * BANDWIDTH_BLOCK];
    for group in 0..3 {
        let p = records(group);
        for mask in 1..16 {
            for source in 0..4 {
                if mask & (1 << source) == 0 {
                    continue;
                }
                let shape = ff::AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).unwrap()).unwrap();
                let books = layout_books([&p.vertical, &p.lsb, &p.zero, &bw, &adc], 17, shape).unwrap();
                let mut initial = [None; 4];
                let mut cals = [None, None, None, None];
                for (lane, ch) in shape.active() {
                    let high = books[lane].as_ref().unwrap().cal(&Vertical { band: Band::Limit20, ..FIRST }).unwrap();
                    initial[ch.index()] = Some(settled(ch, &high));
                    cals[ch.index()] = Some(high);
                }
                for (_, ch) in shape.active() {
                    let i = ch.index();
                    let high = cals[i].as_ref().unwrap();
                    let low = p.low(i, 17, Band::Limit20, ff::SCALE_NV, MAX_NV).unwrap();
                    let mut inputs = initial;
                    let mut trace = Trace::default();
                    compare(&mut inputs, ch, high, &low, STATUS, &mut trace).unwrap();
                    let want = expected(ch, group as usize);
                    assert_eq!(trace.events.len(), want.len());
                    for (step, (actual, expected)) in trace.events.iter().zip(&want).enumerate() {
                        assert_eq!(actual, expected, "group {group}, step {step}");
                    }
                    let mut restored = initial;
                    for (_, event) in want {
                        if let Write(r, word) = event {
                            restored[i].as_mut().unwrap().afe.words[r as usize] = word;
                        }
                    }
                    assert_eq!(inputs, restored);
                }
            }
        }
    }
}

fn high(p: &Payloads, ch: usize, model: u32, band: Band) -> Cal {
    let book = channel_book(&p.vertical, &p.lsb, &p.zero, &[0; 4 * BANDWIDTH_BLOCK], &[0; 0x790], model, ch).unwrap();
    book.cal(&Vertical { band, ..FIRST }).unwrap()
}

#[test]
fn every_interruption_preserves_only_the_observed_prefix_and_invalidates_the_target() {
    for group in 0..3 {
        let p = records(group);
        let initial = std::array::from_fn(|i| {
            Some(settled(AnalogChannel::from_index(i).unwrap(), &high(&p, i, 17, Band::Limit20)))
        });
        for i in 0..4 {
            let ch = AnalogChannel::from_index(i).unwrap();
            let cal = high(&p, i, 17, Band::Limit20);
            let low = p.low(i, 17, Band::Limit20, ff::SCALE_NV, MAX_NV).unwrap();
            let want = expected(ch, group as usize);
            let mut unknown = initial;
            unknown[i] = None;
            for stop in 0..want.len() {
                let mut trace = Trace { interrupt_before: Some(stop), ..Trace::default() };
                let mut inputs = initial;
                assert!(compare(&mut inputs, ch, &cal, &low, STATUS, &mut trace).is_none());
                assert_eq!(inputs, unknown);
                assert_eq!(trace.events, want[..stop]);
            }
            for (read, index) in [(0, 27), (1, 31)] {
                for value in [None, Some(0x10)] {
                    let mut status = STATUS;
                    status[read] = value;
                    let mut trace = Trace::default();
                    let mut inputs = initial;
                    assert!(compare(&mut inputs, ch, &cal, &low, status, &mut trace).is_none());
                    assert_eq!(inputs, unknown);
                    assert_eq!(trace.events.pop(), Some((ch, Status(value))));
                    assert_eq!(trace.events, want[..index]);
                }
            }
        }
    }
}

#[test]
fn a_stale_or_misrouted_start_is_refused_before_the_filter() {
    let p = records(1);
    for i in 0..4 {
        let ch = AnalogChannel::from_index(i).unwrap();
        let j = (i + 1) % 4;
        let cal = high(&p, i, 17, Band::Limit20);
        let low = p.low(i, 17, Band::Limit20, ff::SCALE_NV, 0).unwrap();
        let before = settled(ch, &cal);
        let refuse = |input, high: &Cal, low: &Low| {
            let mut inputs = [None; 4];
            inputs[i] = Some(input);
            let mut trace = Trace::default();
            assert!(compare(&mut inputs, ch, high, low, STATUS, &mut trace).is_none());
            assert!(trace.events.is_empty());
            assert_eq!(inputs[i], Some(input));
        };
        refuse(before, &high(&p, j, 17, Band::Limit20), &low);
        refuse(before, &cal, &p.low(j, 17, Band::Limit20, ff::SCALE_NV, 0).unwrap());
        let mut bad = before;
        bad.afe.channel = AnalogChannel::from_index(j).unwrap();
        refuse(bad, &cal, &low);
        refuse(Input { wave: wpu(1.0), ..before }, &cal, &low);
        refuse(Input { gear: before.gear ^ 1, ..before }, &cal, &low);
        for (r, bit) in [
            (7, 15),
            (7, 14),
            (7, 13),
            (0x2f, 0),
            (0x2a, 9),
            (0x2b, 12),
            (0x2b, 8),
            (0x2b, 9),
            (0x2e, 1),
            (0x28, 0),
            (0x23, 12),
            (0x29, 8),
            (0x2a, 13),
        ] {
            let mut bad = before;
            bad.afe.words[r] ^= 1 << bit;
            refuse(bad, &cal, &low);
        }
    }
}

#[test]
fn each_direction_uses_the_destination_filter_even_when_full_bandwidth_stays_selected() {
    let p = records(0);
    for (model, high_bits, low_bits) in [(12, 0x4c9, 0x4ca), (14, 0x6cb, 0x6cc), (17, 0x6cb, 0x6db)] {
        let cal = high(&p, 0, model, Band::Full);
        let ch = AnalogChannel::from_index(0).unwrap();
        let mut inputs = [Some(settled(ch, &cal)), None, None, None];
        let low = p.low(0, model, Band::Full, ff::SCALE_NV, 0).unwrap();
        let mut trace = Trace::default();
        compare(&mut inputs, ch, &cal, &low, STATUS, &mut trace).unwrap();
        assert_eq!(trace.events[0], (ch, Write(0x2e, 0x5800 | low_bits)));
        assert_eq!(trace.events[25], (ch, Write(0x2e, 0xa800 | high_bits)));
        assert_eq!(inputs[0].unwrap().afe.words[0x2e], 0x5800 | high_bits);
    }
}
