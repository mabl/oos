// SPDX-License-Identifier: GPL-2.0-or-later

//! Separate copies of one Normal raw read and one display read, without zoom.

use crate::mho::horizontal::{tx8, AggregateWords, FrameBytes};

const PREFIX: usize = 16;

pub(super) struct Raw {
    pub(super) prefix: [u8; PREFIX],
    pub(super) words: Vec<u16>,
}

pub(super) struct Display {
    pub(super) words: Vec<u16>,
}

impl Raw {
    pub(super) fn size(points: u32) -> Option<usize> {
        if points == 0 || tx8(points) != points {
            return None;
        }
        // One packed word per point regardless of the analog mask.
        AggregateWords(u64::from(points)).framed_bytes().read_len(1)
    }

    pub(super) fn decode(points: u32, bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::size(points)? {
            return None;
        }
        let (prefix, payload) = bytes.split_first_chunk::<PREFIX>()?;
        Some(Self { prefix: *prefix, words: crate::dho::la::words(payload, points as usize) })
    }
}

impl Display {
    pub(super) fn size(points: u32) -> Option<usize> {
        if points == 0 {
            return None;
        }
        FrameBytes(2 * u64::from(points)).read_len(1)
    }

    pub(super) fn decode(points: u32, bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::size(points)? {
            return None;
        }
        Some(Self { words: crate::dho::la::words(bytes, points as usize) })
    }
}

#[test]
fn each_line_keeps_its_bit_and_position_across_buffer_reuse() {
    // Walk both wire bytes once, then encode each position so whole blocks cannot repeat.
    let mut buffer: Vec<u8> = (0xa0..=0xaf).collect();
    for bit in 0..16 {
        let mut pair = [0; 2];
        pair[bit / 8] = 1 << (bit % 8);
        buffer.extend_from_slice(&pair);
    }
    for i in 16..10_000 {
        buffer.extend_from_slice(&[i as u8, 0x20 + (i >> 8) as u8]);
    }
    let raw = Raw::decode(10_000, &buffer).unwrap();
    buffer.truncate(2000);
    for (i, pair) in buffer.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        if i < 16 {
            let bit = 15 - i;
            pair.fill(0);
            pair[bit / 8] = 1 << (bit % 8);
        } else {
            *pair = [!(i as u8), !((i >> 8) as u8)];
        }
    }
    let display = Display::decode(1000, &buffer).unwrap();
    buffer.fill(0);
    assert_eq!(raw.prefix, std::array::from_fn(|i| 0xa0 + i as u8));
    fn check_order(mut words: Vec<u16>, expected: impl Iterator<Item = u16>) {
        let expected: Vec<_> = expected.collect();
        assert_eq!(words, expected);
        words[320..352].rotate_left(16);
        assert_ne!(words, expected, "the oracle must detect two swapped interior blocks");
    }
    check_order(raw.words, (0..16).map(|i| 1 << i).chain((16..10_000).map(|i| 0x2000 + i)));
    check_order(display.words, (0..16).map(|i| 0x8000 >> i).chain((16..1000).map(|i| u16::MAX - i)));
}

#[test]
fn no_padding_truncation_or_prefix_guessing() {
    for size in [0, 16, 2000, 20_000, 20_014, 20_015, 20_017, 20_018] {
        assert!(Raw::decode(10_000, &vec![0; size]).is_none());
    }
    for size in [0, 1998, 1999, 2001, 2002, 2016, 20_016] {
        assert!(Display::decode(1000, &vec![0; size]).is_none());
    }
    assert!(Raw::decode(7, &[0; 30]).is_none());
    assert!(Raw::decode(0, &[0; 16]).is_none());
    assert!(Display::decode(0, &[]).is_none());
}

#[test]
fn sizes_include_only_the_raw_prefix_and_fit_one_read() {
    assert_eq!(Raw::size(10_000), Some(20_016));
    assert_eq!(Display::size(1000), Some(2000));
    const LIMIT: u32 = 4 * 1024 * 1024;
    assert_eq!(Raw::size(LIMIT / 2 - 8), Some(LIMIT as usize));
    assert_eq!(Display::size(LIMIT / 2), Some(LIMIT as usize));
    assert_eq!(Raw::size(LIMIT / 2), None);
    assert_eq!(Display::size(LIMIT / 2 + 1), None);
    for points in [0, 1 << 31, u32::MAX - 7, u32::MAX] {
        assert_eq!(Raw::size(points), None);
        assert_eq!(Display::size(points), None);
    }
}
