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

// Zero offset, high impedance, low-frequency sine. Range numbers increase as the amplitude falls.
fn range(nvpp: i64) -> Option<u8> {
    const LIMITS: [i64; 8] =
        [5_000_000, 16_500_000, 55_000_000, 180_000_000, 600_000_000, 2_000_000_000, 6_000_000_000, 20_000_000_000];
    if nvpp < 2_000_000 {
        return None;
    }
    LIMITS.iter().position(|&max| nvpp <= max).map(|i| 7 - i as u8)
}

fn category(range: u8) -> i32 {
    4_u8.saturating_sub(range).into()
}

// Positive assertions only: an unknown gate or drive cannot be counted as low.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Snapshot {
    gate_low: [bool; 2],
    relay_zero_low: [bool; 2],
    iq_disabled: bool,
    zone_range: [Option<(u8, u8)>; 2],
}

#[derive(Debug, PartialEq, Eq)]
struct Selection {
    channel: Channel,
    zone_range: (u8, u8),
    ths: bool,
    range_relays: [bool; 4], // Relays 1 to 4, excludes the output relay.
    level: Level,
}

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
    fn fixed_range(
        &self,
        nvpp: i64,
        offset_nv: i64,
        high_z: bool,
        before: Snapshot,
        after: Snapshot,
        [ac, lf, offset]: [Stream<'_>; 3],
    ) -> Option<Selection> {
        let channel = self.request.channel;
        let selected = match channel {
            Channel::G1 => 0,
            Channel::G2 => 1,
        };
        let range = range(nvpp)?;
        if nvpp != AMPLITUDE as i64 || offset_nv != 0 || !high_z || range != 3 {
            return None;
        }
        let zone_range = (0, range);
        if before != after
            || before.gate_low != [true; 2]
            || before.relay_zero_low != [true; 2]
            || !before.iq_disabled
            || before.zone_range[selected] != Some(zone_range)
            || !matches!(before.zone_range[1 - selected], Some((0, 0..=7) | (1, 0..=6)))
        {
            return None;
        }
        Some(Selection {
            channel,
            zone_range,
            ths: false,
            range_relays: [true, false, false, false],
            level: self.calibrated(ac, lf, offset)?,
        })
    }

    fn calibrated(&self, ac: Stream<'_>, lf: Stream<'_>, offset: Stream<'_>) -> Option<Level> {
        let channel = self.request.channel;
        let category = category(range(AMPLITUDE as i64)?);
        let ac = ac.records(channel, Kind::Ac)?;
        let lf = lf.records(channel, Kind::Flatness)?;
        let offset = offset.records(channel, Kind::Offset)?;

        let mut matching = ac.iter().filter(|r| field(r, 40) == 0 && covers(r, AMPLITUDE));
        let bounds = matching.clone().next()?;
        let measured = matching.find(|r| field(r, 4) == 1)?;
        if !interval(measured).iter().all(|v| v.is_finite()) {
            return None;
        }
        let zero = offset
            .iter()
            .find(|r| field(r, 4) == 1 && field(r, 40) == 0 && field(r, 44) == category && field(r, 48) == 0)?;
        // For high impedance both flatness lookups have exactly the same predicates.
        let current = lf.iter().find(|r| {
            field(r, 4) == 1 && field(r, 44) == category && field(r, 48) == 0 && covers(r, self.effective_uhz as f64)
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
mod transaction;
