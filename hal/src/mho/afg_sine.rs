// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! One continuous sine, arithmetic only (docs/protocols/mho-acquisition.md, section 9.5).
//! No output state. The tier bounds are provisional and tell us nothing about the fitted board.

const SAMPLES: usize = 16384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    G1,
    G2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tier {
    Mhz50,
    Mhz100,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sine {
    channel: Channel,
    frequency_uhz: i64,
    phase_mdeg: i32,
}

#[derive(Debug, PartialEq, Eq)]
struct Carrier {
    request: Sine,
    tier: Tier,
    effective_uhz: i64,
    step_low: u32,
    step_high: u32,
    phase: u32,
    period: [u32; SAMPLES / 2],
}

impl Sine {
    fn carrier(self, tier: Option<Tier>) -> Option<Carrier> {
        let tier = tier?;
        if self.frequency_uhz <= 0 || !(0..360_000).contains(&self.phase_mdeg) {
            return None;
        }
        let (min, max) = match tier {
            Tier::Mhz50 => (20_000, 50_000_000_000_000),
            Tier::Mhz100 => (2_000, 100_000_000_000_000),
        };
        let effective_uhz = self.frequency_uhz.clamp(min, max);
        // Moving either division into the scale can change the last bit before truncation.
        let hz = effective_uhz as f64 / 1e6;
        let step = (hz / 250e6 * ((1_u64 << 51) - 1) as f64) as u64;
        let phase = (f64::from(self.phase_mdeg) / 360_000.0 * 16384.0) as u32;
        Some(Carrier {
            request: self,
            tier,
            effective_uhz,
            step_low: step as u32,
            step_high: (step >> 32) as u32,
            phase,
            period: std::array::from_fn(|i| pair(sample(2 * i), sample(2 * i + 1))),
        })
    }
}

fn sample(index: usize) -> i16 {
    let angle = (std::f32::consts::TAU / SAMPLES as f32) * index as f32;
    let sine = f64::from(angle).sin() as f32;
    (f64::from(sine) * 32767.0) as i16
}

fn pair(even: i16, odd: i16) -> u32 {
    u32::from(even as u16) | (u32::from(odd as u16) << 16)
}

mod level;
mod tests;
