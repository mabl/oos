// SPDX-License-Identifier: GPL-2.0-or-later

//! One analog Roll batch on the host. See docs/protocols/mho-acquisition.md section 9.3.
//! The grid assumes continuous RUN, no zoom and no fine scale adjustment.

use super::super::{decode_lanes, AcquisitionShape, AnalogChannel, HighRes, Processing};
use std::ops::Range;

mod owner;

const MS: i64 = 1_000_000_000_000;
const BODY_WORDS: u32 = 100;
const BLOCK_BYTES: usize = 16 + 2 * BODY_WORDS as usize;

struct Plan {
    shape: AcquisitionShape,
    blocks: usize,
    bytes: usize,
    points_per_block: u32,
    increment_fs: i64,
}

// Keep failed reads distinct from zero. The display snapshot never contributes to the byte count.
// The 12-bit limit checks the field width. It is not a fill level to expect.
fn plan(
    shape: AcquisitionShape,
    processing: Processing,
    depth: u32,
    division_fs: i64,
    output: Result<u32, &'static str>,
    display: Result<u32, &'static str>,
) -> Result<Option<Plan>, &'static str> {
    if processing != Processing::Normal || depth != 1_000_000 || ![50 * MS, 100 * MS, 200 * MS].contains(&division_fs) {
        return Err("unsupported Roll grid");
    }
    let (output, display) = (output?, display?);
    if output > 0xfff || display > 0xfff {
        return Err("invalid Roll snapshot");
    }
    let blocks = output as usize / (BLOCK_BYTES / 8);
    if blocks == 0 {
        return Ok(None);
    }
    let bytes = blocks.checked_mul(BLOCK_BYTES).ok_or("Roll batch too large")?;
    // The checked shape has 1, 2 or 4 wire lanes, each an exact divisor of the body.
    let points_per_block = BODY_WORDS / shape.lanes();
    let increment_fs = division_fs / 100 / i64::from(points_per_block);
    Ok(Some(Plan { shape, blocks, bytes, points_per_block, increment_fs }))
}

struct Batch {
    prefixes: Vec<[u8; 16]>,
    codes: [Vec<u16>; 4],
    // Coordinates in a ten-division view. Only the valid points are stored.
    valid: Range<usize>,
    origin_fs: i64,
    increment_fs: i64,
}

impl Plan {
    fn decode(self, data: &[u8]) -> Result<Batch, String> {
        if data.len() != self.bytes {
            return Err(format!("expected {} Roll bytes, got {}", self.bytes, data.len()));
        }
        let p = self.points_per_block as usize;
        let points = p.checked_mul(self.blocks).ok_or("Roll point count overflow")?;
        let end = p.checked_mul(1000).ok_or("Roll view too large")?;
        let start = end.checked_sub(points).ok_or("Roll batch exceeds view")?;
        let count = i64::try_from(points).map_err(|_| "Roll point count overflow")?;
        let origin_fs = self.increment_fs.checked_mul(-count).ok_or("Roll time overflow")?;
        let frames = decode_lanes(data, self.blocks, self.points_per_block, self.shape.lanes())?;
        let mut codes: [Vec<u16>; 4] = Default::default();
        let mut prefixes = Vec::with_capacity(self.blocks);
        for frame in frames {
            prefixes.push(frame.prefix);
            for (lane, input) in self.shape.active() {
                let words = frame.lane_codes(self.shape.lane_mode(), lane).ok_or("missing Roll lane")?;
                codes[input.index()].extend(words);
            }
        }
        Ok(Batch { prefixes, codes, valid: start..end, origin_fs, increment_fs: self.increment_fs })
    }
}

#[test]
fn both_snapshots_must_succeed_even_when_there_is_no_complete_block() {
    let shape = AcquisitionShape::Single(AnalogChannel::Ch3);
    let snapshot = |a, b| plan(shape, Processing::Normal, 1_000_000, 50 * MS, a, b);
    for bad in [Err("read failed"), Ok(4096), Ok(1 << 31), Ok(u32::MAX)] {
        assert!(snapshot(bad, Ok(0)).is_err());
        assert!(snapshot(Ok(0), bad).is_err());
        assert!(snapshot(Ok(27), bad).is_err());
    }
    // 4095 checks the decode of the full 12-bit field in either count. The output FIFO is expected
    // to hold at most 2049 units, which is unverified on hardware.
    for t in 0..27 {
        assert!(snapshot(Ok(t), Ok(4095)).unwrap().is_none());
    }
    for (t, bytes) in [(27, 216), (53, 216), (54, 432), (55, 432), (4095, 32616)] {
        let request = || snapshot(Ok(t), Ok(0)).unwrap().unwrap();
        assert_eq!(request().bytes, bytes);
        for wrong in [0, bytes - 216, bytes - 1, bytes + 1, bytes + 8, bytes + 216] {
            assert!(request().decode(&vec![0; wrong]).is_err());
        }
        // Even entirely repeated data can pass a structural check.
        let batch = request().decode(&vec![0; bytes]).unwrap();
        assert_eq!(batch.prefixes.len(), bytes / 216);
        assert_eq!(batch.codes[2].len(), 100 * (bytes / 216));
        assert_eq!(batch.valid, 100_000 - batch.codes[2].len()..100_000);
        assert_eq!(batch.origin_fs, -(bytes as i64 / 216) * (MS / 2));
    }
}

#[test]
fn only_the_three_normal_grids_at_one_million_points_fit() {
    let shape = AcquisitionShape::Single(AnalogChannel::Ch2);
    let grid = |mode, depth, scale| plan(shape, mode, depth, scale, Ok(27), Ok(27));
    for scale in [i64::MIN, 0, 20 * MS, 50 * MS - 1, 75 * MS, 200 * MS + 1, i64::MAX] {
        assert!(grid(Processing::Normal, 1_000_000, scale).is_err());
    }
    for depth in [0, 100_000, 999_999, 1_000_001, 10_000_000] {
        assert!(grid(Processing::Normal, depth, 100 * MS).is_err());
    }
    for mode in [Processing::Average(2), Processing::Peak, Processing::HighRes(HighRes::Six)] {
        assert!(grid(mode, 1_000_000, 100 * MS).is_err());
    }
}

#[test]
fn each_prefix_and_point_keeps_its_place_across_the_block_boundary() {
    let mut bytes = Vec::new();
    for block in 0..2u16 {
        let start = b'A' + 32 * block as u8;
        bytes.extend(start..start + 16);
        for word in 0..100 {
            bytes.extend((0x1200 + block * 256 + word).to_le_bytes());
        }
    }
    for mask in 1u32..=15 {
        let lanes = match mask.count_ones() {
            1 => 1,
            2 => 2,
            _ => 4,
        };
        let p = 100 / lanes;
        for source in 0..4 {
            let shape = AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).unwrap());
            if mask & (1 << source) == 0 {
                assert!(shape.is_err());
                continue;
            }
            let shape = shape.unwrap();
            for (ms, single_us) in [(50, 5), (100, 10), (200, 20)] {
                let request = plan(shape, Processing::Normal, 1_000_000, ms * MS, Ok(55), Ok(1)).unwrap().unwrap();
                let batch = request.decode(&bytes).unwrap();
                assert_eq!(batch.prefixes, [*b"ABCDEFGHIJKLMNOP", *b"abcdefghijklmnop"]);
                assert_eq!(batch.valid, 998 * p..1000 * p);
                let dt = single_us * lanes as i64 * 1_000_000_000;
                assert_eq!(batch.increment_fs, dt);
                assert_eq!(batch.origin_fs, -ms * MS / 50);
                assert_eq!(batch.origin_fs + (batch.valid.len() as i64 - 1) * dt, -dt);
                for (input, codes) in batch.codes.iter().enumerate() {
                    if mask & (1 << input) == 0 {
                        assert!(codes.is_empty());
                        continue;
                    }
                    let rank = (mask & ((1 << input) - 1)).count_ones() as usize;
                    let lane = if lanes == 4 { input } else { rank };
                    assert_eq!(codes.len(), 2 * p);
                    for (i, &code) in codes.iter().enumerate() {
                        assert_eq!(code, (0x1200 + (i / p) * 256 + (i % p) * lanes + lane) as u16);
                    }
                }
            }
        }
    }
}
