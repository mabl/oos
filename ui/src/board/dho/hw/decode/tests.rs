// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The board's decode of the stock read-out held to the portable reference (`oos_dsp::codes`, ADR 0083).

use super::*;
use oos_dsp::codes::{lane_volts_into, Lane};

// Break it catches: a code map that puts a channel at another word than the decode, a fused decode
// (`seq::decode_volts_into`) or a window decode of the codes path (`volts`, `volt`) whose volts differ in any bit from
// the reference's, at the code limits, with a negative scale, for a record whose last group is short or that ends in an
// odd byte
#[test]
fn the_decode_gives_the_volts_of_the_reference() {
    let cals =
        [[(1.0, 0.1), (0.5, -0.2), (2.0, 0.0), (0.2, 0.05)], [(-1.0, 0.3), (10.0, 5.0), (0.001, -0.001), (-0.05, 0.0)]];
    // the code limits and their neighbours, then pseudo-random codes
    let mut r = 7u32;
    let words: Vec<u16> = [0, u16::MAX, 32_768, 32_767, 1, 65_534]
        .into_iter()
        .chain((0..4 * 37).map(|_| {
            r = r.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (r >> 16) as u16
        }))
        .collect();
    let all: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    let mut cases = 0;
    for cal in cals {
        for mask in 1u32..16 {
            for cut in (0..9).chain([all.len() - 3, all.len() - 2, all.len() - 1, all.len()]) {
                let bytes = &all[..all.len() - cut];
                let d = oos_hal::dho::seq::decode_volts(bytes, mask, cal);
                let m = oos_hal::dho::seq::code_map(mask, cal);
                for c in 0..4 {
                    let what = format!("mask {} CH{} {} bytes", mask, c + 1, bytes.len());
                    let Some(word) = m.word[c] else {
                        assert!(d[c].is_empty(), "{}", what);
                        continue;
                    };
                    let lane = Lane { stride: m.ratio, word };
                    let n = lane.len(bytes);
                    let mut want = Vec::new();
                    lane_volts_into(bytes, lane, 0..n, scale(m.affine[c]), &mut want);
                    assert_eq!(bits(&d[c]), bits(&want), "{}: fused decode", what);
                    let mut got = vec![1.0; 5];
                    volts(bytes, m.ratio, word, 0, n, m.affine[c], &mut got);
                    assert_eq!(bits(&got), bits(&want), "{}: window decode", what);
                    let one: Vec<f32> = (0..n).map(|i| volt(lane.code(bytes, i), m.affine[c])).collect();
                    assert_eq!(bits(&one), bits(&want), "{}: one word", what);
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 2 * 13 * 32);
}

// Break it catches: a decimated read flagged as one at the full rate (its trigger refinement would no longer search
// up to half a screen), a full-rate read, raw or through the live compression, of one, two or four channels not
// flagged, or the codes path's frame (`codes_into`) flagged otherwise than the decode's.
#[test]
fn a_read_at_the_full_rate_says_so() {
    for (mask, rate, compress, full) in [
        (1, 1_250_000_000u64, 1, true),
        (1, 1_250_000_000, 4, true),
        (3, 625_000_000, 1, true),
        (0xf, 312_500_000, 8, true),
        (1, 625_000_000, 1, false),
        (1, 625_000_000, 4, false),
        (3, 312_500_000, 1, false),
        (0xf, 1_000_000, 1, false),
    ] {
        let r = hz::ratio(mask);
        let p = hz::Params {
            ratio: r,
            rate,
            memsel: 8000,
            dot_fs: (1e15 / rate as f64) as u64,
            seg: 0,
            max_frames: 1,
            pre: 4000,
            post: 4000,
        };
        let s = Settings { mask, window: None, compress, header: false, ..Settings::default() };
        let bytes = vec![0x5au8; oos_hal::dho::seq::frame_bytes(&s, &p)];
        let f = decode(&bytes, &s, &p, 1);
        assert_eq!((f.full_rate, f.envelope), (full, compress > 1), "mask {mask:#x} {rate} Sa/s k {compress}");
        let mut g = Frame::default();
        if codes_into(&bytes, &s, &p, 1, &mut g).is_some() {
            assert_eq!(g.full_rate, full, "codes path: mask {mask:#x} {rate} Sa/s");
        }
    }
}
fn stock_record(mask: u32) -> (Settings, hz::Params) {
    let ratio = hz::ratio(mask);
    let mut s = Settings { mask, window: Some((4, -2)), compress: 1, header: false, ..Settings::default() };
    for (i, ch) in s.ch.iter_mut().enumerate() {
        ch.scale = 0.5 * (i + 1) as f64;
        ch.offset = (i + 1) as f64 / 8.0;
    }
    let p = hz::Params {
        ratio,
        rate: 1_250_000_000 / u64::from(ratio),
        memsel: 32,
        dot_fs: 800_000 * u64::from(ratio),
        seg: 0,
        max_frames: 1,
        pre: 12,
        post: 20,
    };
    (s, p)
}

fn previous_frame() -> Frame {
    Frame {
        seq: 1,
        dt: 1.0,
        pre: 99,
        ch: std::array::from_fn(|_| vec![99.0; 8]),
        roll: true,
        envelope: true,
        hw_peak: Some(true),
        scan: true,
        partial: true,
        acq: (1.0, 99),
        stamp: 99,
        captured: Some(99),
        basic: [crate::board::BasicStats { valid: true, values: [99.0; 6] }; NCH],
        range: [Some((-99.0, 99.0)); NCH],
        la: Some(crate::logic::LaRec { words: Arc::new(vec![99]), t0: 1.0, dt: 1.0 }),
        fixed_ti: Some(99.0),
        nominal_ti: Some(-99.5),
        hw_avg: true,
        own_average: Some((16, 99, Some(16))),
        reread: true,
        origin: Some(99),
        drawn: true,
        // the stock reads below are at the full rate: a stale false must be replaced
        full_rate: false,
    }
}

fn assert_stock_metadata(f: &Frame, s: &Settings, p: &hz::Params, seq: u64) {
    use oos_hal::dho::seq::volt;
    // Keep this exhaustive so a new frame field must be accounted for here.
    let Frame {
        seq: got_seq,
        dt,
        pre,
        ch: _,
        roll,
        envelope,
        hw_peak,
        scan,
        partial,
        acq,
        stamp,
        captured,
        basic,
        range,
        la,
        fixed_ti,
        nominal_ti,
        hw_avg,
        own_average,
        reread,
        origin,
        drawn,
        full_rate,
    } = f;
    assert_eq!(*got_seq, seq);
    assert_eq!(*dt, 1.0 / p.rate as f64);
    assert_eq!(*pre, 2, "trigger position relative to the window start");
    assert_eq!(*acq, (p.rate as f64, 32));
    assert_eq!((*stamp, *captured), (0, None));
    assert_eq!([*roll, *envelope, *scan, *partial, *hw_avg, *reread, *drawn], [false; 7]);
    assert!(la.is_none());
    assert_eq!(*fixed_ti, None);
    assert_eq!(*nominal_ti, None);
    assert_eq!(*hw_peak, None);
    assert_eq!(*own_average, None);
    assert_eq!(*origin, None);
    assert!(*full_rate, "read at the full rate of its channel set");
    for c in 0..NCH {
        assert!(!basic[c].valid);
        assert_eq!(basic[c].values, [0.0; 6]);
        let ch = &s.ch[c];
        let expected =
            (s.mask & (1 << c) != 0).then(|| (volt(0, ch.scale, ch.offset), volt(u16::MAX, ch.scale, ch.offset)));
        assert_eq!(range[c], expected, "CH{} range", c + 1);
    }
}

#[test]
fn codes_and_decoded_stock_frames_replace_all_previous_fields() {
    for mask in [0b1000, 0b0101, 0b1111] {
        let (s, p) = stock_record(mask);
        // Four groups minus the final byte. With one lane this leaves a trailing half word.
        let mut bytes = 32_768u16.to_le_bytes().repeat(4 * p.ratio as usize);
        bytes.pop();
        let mut decoded = previous_frame();
        let mut codes = previous_frame();

        decode_into(&bytes, &s, &p, 42, &mut decoded);
        let layout = codes_into(&bytes, &s, &p, 42, &mut codes).expect("plain stock read-out");
        assert_stock_metadata(&decoded, &s, &p, 42);
        assert_stock_metadata(&codes, &s, &p, 42);
        assert!(codes.ch.iter().all(Vec::is_empty));
        assert_eq!(decoded.ch.iter().map(Vec::len).sum::<usize>(), bytes.len() / 2);
        for c in 0..NCH {
            if let Some(word) = layout.word[c] {
                assert_ne!(mask & (1 << c), 0);
                let lane = Lane { stride: layout.stride, word };
                assert_eq!(decoded.ch[c], vec![-s.ch[c].offset as f32; lane.len(&bytes)]);
            } else {
                assert_eq!(mask & (1 << c), 0);
                assert!(decoded.ch[c].is_empty());
            }
        }
    }
}

#[test]
fn compressed_and_header_readouts_require_decode() {
    let (s, p) = stock_record(1);
    let payload = 32_768u16.to_le_bytes().repeat(4);
    let mut with_header = vec![0; 16];
    with_header.extend_from_slice(&payload);
    // compressed, a crop of 16 points from the record's first point (`seq::crop_ok`: on the 8 x k grid); the window of
    // 4 points from 2 before the trigger is off that grid and would play the whole record
    for (s, bytes, factor, pre) in [
        (Settings { compress: 2, window: Some((16, -12)), ..s.clone() }, payload.as_slice(), 2, 6),
        (Settings { header: true, ..s }, with_header.as_slice(), 1, 2),
    ] {
        let mut f = previous_frame();
        assert!(codes_into(bytes, &s, &p, 42, &mut f).is_none());
        decode_into(bytes, &s, &p, 42, &mut f);
        assert_eq!(f.seq, 42);
        assert_eq!(f.pre, pre);
        assert_eq!(f.dt, factor as f64 / p.rate as f64);
        assert_eq!(f.envelope, factor > 1);
        assert_eq!(f.ch[0], vec![-0.125; 4]);
        assert!(f.ch[1..].iter().all(Vec::is_empty));
    }
}

// The draw pipeline must borrow the DMA record, including its aligned word view, rather than unpack a channel.
#[test]
fn batch_code_view_borrows_native_words() {
    use crate::board::pipe::RawBatch;
    use oos_hal::dho::{
        bus::{DmaBuf, Recorder},
        seq::{execute_bus, frame_bytes, Step},
        target::DEPTHS,
    };

    const RECORDS: usize = 3;
    for mask in 1u32..16 {
        let stride = match mask.count_ones() {
            1 => 1,
            2 => 2,
            _ => 4,
        };
        for (_, depth) in DEPTHS {
            let p = hz::prep(mask, 200_000_000_000, depth as i128, 0);
            let points = p.memsel.min(1251) as usize;
            let s = Settings {
                mask,
                depth: depth as i128,
                window: Some((points as u32, 0)),
                header: false,
                compress: 1,
                ..Settings::default()
            };
            let fb = frame_bytes(&s, &p);
            assert_eq!(fb, 2 * points * stride);
            let padded = fb.div_ceil(8) * 8;
            let code = |record: usize, point: usize, lane: usize| (record * 16_384 + point * 4 + lane) as u16;
            let mut wire = vec![0xff; RECORDS * padded];
            for (record, slot) in wire.chunks_exact_mut(padded).enumerate() {
                for (i, word) in slot[..fb].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    word.copy_from_slice(&code(record, i / stride, i % stride).to_le_bytes());
                }
            }
            let mut dma = DmaBuf::new();
            execute_bus(
                &[Step::Read { frames: RECORDS, frame: fb }],
                &mut Recorder::default(),
                &mut wire.as_slice(),
                &mut dma,
                |_| {},
            )
            .unwrap();
            let raw: &dyn RawBatch = &dma;
            let batch = raw.bytes();
            assert_eq!(batch.len(), RECORDS * fb);
            let bounds = batch.as_ptr_range();
            let mut meta = Frame::default();
            for (record, bytes) in batch.chunks_exact(fb).enumerate() {
                let layout = codes_into(bytes, &s, &p, record as u64, &mut meta).expect("native stock codes");
                assert!(meta.ch.iter().all(Vec::is_empty));
                for c in 0..NCH {
                    let view = layout.channel(bytes, c);
                    assert_eq!(view.bytes.as_ptr_range(), bytes.as_ptr_range(), "borrow the record");
                    let range = view.bytes.as_ptr_range();
                    assert!(range.start >= bounds.start && range.end <= bounds.end);
                    assert_eq!(view.stride, stride);
                    if cfg!(target_endian = "little") {
                        let words = view.words.expect("aligned native word view");
                        assert_eq!(words.as_ptr().cast::<u8>(), bytes.as_ptr());
                        assert_eq!(words.len(), fb / 2);
                    } else {
                        assert!(view.words.is_none());
                    }
                    if mask & (1 << c) == 0 {
                        assert_eq!(view.n, 0);
                        continue;
                    }
                    let lane = if stride == 4 { c } else { (mask & ((1 << c) - 1)).count_ones() as usize };
                    assert_eq!(view.word, lane, "mask {mask:#x}, depth {depth}, channel {c}");
                    assert_eq!(view.n, points);
                    for i in 0..view.n {
                        assert_eq!(view.code(i), code(record, i, lane));
                        if let Some(words) = view.words {
                            assert_eq!(words[i * stride + lane], code(record, i, lane));
                        }
                    }
                }
            }
        }
    }
}
