// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Synthetic generator records (docs/protocols/mho-acquisition.md, section 9.5).

use super::{Carrier, Channel, Corrections, Level, AMPLITUDE};
use crate::{bytes_at, try_bytes_at};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ac,
    Flatness,
    Offset,
}

#[derive(Clone, Copy)]
struct Stream<'a> {
    channel: Channel,
    kind: Kind,
    bytes: &'a [u8],
}

type Record = [u8; 56];

impl<'a> Stream<'a> {
    fn records(self, channel: Channel, kind: Kind) -> Option<&'a [Record]> {
        let count = i32::from_le_bytes(try_bytes_at(self.bytes, 0)?);
        if self.channel != channel || self.kind != kind || !(1..=128).contains(&count) || self.bytes.get(4)? & 1 == 0 {
            return None;
        }
        let (records, tail) = self.bytes[5..].as_chunks();
        (tail.is_empty() && records.len() == count as usize).then_some(records)
    }
}

fn field(row: &Record, offset: usize) -> i32 {
    i32::from_le_bytes(bytes_at(row, offset))
}

fn number(row: &Record, offset: usize) -> f64 {
    f64::from_le_bytes(bytes_at(row, offset))
}

fn interval(row: &Record) -> [f64; 2] {
    [number(row, 8), number(row, 16)]
}

fn covers(row: &Record, key: f64) -> bool {
    let [start, end] = interval(row);
    start < key && key <= end
}

impl Carrier {
    fn calibrated(&self, ac: Stream<'_>, lf: Stream<'_>, offset: Stream<'_>) -> Option<Level> {
        let channel = self.request.channel;
        let ac = ac.records(channel, Kind::Ac)?;
        let lf = lf.records(channel, Kind::Flatness)?;
        let offset = offset.records(channel, Kind::Offset)?;

        let mut matching = ac.iter().filter(|r| field(r, 40) == 0 && covers(r, AMPLITUDE));
        let bounds = matching.clone().next()?;
        let measured = matching.find(|r| field(r, 4) == 1)?;
        if !interval(measured).iter().all(|v| v.is_finite()) {
            return None;
        }
        let zero =
            offset.iter().find(|r| field(r, 4) == 1 && field(r, 40) == 0 && field(r, 44) == 1 && field(r, 48) == 0)?;
        // For high impedance both flatness lookups have exactly the same predicates.
        let current = lf.iter().find(|r| {
            field(r, 4) == 1 && field(r, 44) == 1 && field(r, 48) == 0 && covers(r, self.effective_uhz as f64)
        })?;
        let id = field(current, 0);
        let predecessor = if id < 2 { 1.0 } else { number(lf.get((id - 2) as usize)?, 24) };
        self.high_z_200_mvpp(Corrections {
            channel,
            nominal_nvpp: interval(bounds),
            measured_nvpp: [number(measured, 24), number(measured, 32)],
            interval_uhz: interval(current),
            predecessor,
            factor: number(current, 24),
            offset_gain: number(zero, 24),
            bias_nv: number(zero, 32),
        })
    }
}

mod tests;
