// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The ADC calibration fields used at startup and when applying the acquisition channel mode.

use super::Mode0;
use crate::mho::calfiles;

/// Fields of a checked `cal_adc.hex` payload (`calfiles::check`). Each field must fit
/// its range. Errors name the field and index, never a value.
pub fn mode0(payload: &[u8]) -> Result<Mode0, String> {
    mode_fields(payload, 0)
}

/// Single-channel calibration banks follow the channel; references are shared.
pub fn mode_fields(payload: &[u8], mode: u8) -> Result<Mode0, String> {
    if mode > 3 {
        return Err(format!("cal_adc.hex: no fields of channel mode {} known", mode));
    }
    read_mode(payload, mode as usize, [mode as usize; 2], mode as usize)
}

/// The stock two-input mode 6 takes offsets from bank 6, gains from CH1's even and CH4's
/// odd quarters, fine gains from their respective halves, and clocks and delays from bank 0.
pub fn ch1_ch4_fields(payload: &[u8]) -> Result<Mode0, String> {
    read_mode(payload, 6, [0, 3], 0)
}

fn read_mode(payload: &[u8], offset: usize, channels: [usize; 2], clock: usize) -> Result<Mode0, String> {
    let file = calfiles::FILES.iter().find(|x| x.name == "cal_adc.hex").map_or(0, |x| x.payload);
    if payload.len() != file {
        return Err(format!("cal_adc.hex: a payload of {} bytes, not {}", payload.len(), file));
    }
    let c = 0x70 * clock;
    let s16 = |o: usize, i: usize| i16::from_le_bytes([payload[o + 2 * i], payload[o + 2 * i + 1]]);
    let u32_at = |o: usize, i: usize| {
        u32::from_le_bytes([payload[o + 4 * i], payload[o + 4 * i + 1], payload[o + 4 * i + 2], payload[o + 4 * i + 3]])
    };
    let m = Mode0 {
        offsets: std::array::from_fn(|i| s16(0x70 * offset, i)),
        gains: std::array::from_fn(|i| s16(0x20 + 0x70 * channels[i % 2], i)),
        clocks: std::array::from_fn(|i| s16(c + 0x40, i)),
        refs: std::array::from_fn(|i| s16(0x50, i)),
        delay: std::array::from_fn(|i| s16(c + 0x200, i)),
        fine_gain: std::array::from_fn(|i| u32_at(0x4d0 + 0x40 * channels[i / 8], i)),
    };
    let check = |name: &str, v: &[i64], lo: i64, hi: i64| -> Result<(), String> {
        match v.iter().position(|x| !(lo..=hi).contains(x)) {
            Some(i) => Err(format!("cal_adc.hex: {} {} outside {} to {}", name, i, lo, hi)),
            None => Ok(()),
        }
    };
    let wide = |v: &[i16]| v.iter().map(|&x| x as i64).collect::<Vec<i64>>();
    check("core offset", &wide(&m.offsets), -1024, 1023)?;
    check("core gain", &wide(&m.gains), -64, 63)?;
    check("sample-clock code", &wide(&m.clocks), 0, 255)?;
    check("reference code", &wide(&m.refs), 0, 63)?;
    check("fine clock delay", &[m.delay[0] as i64, m.delay[2] as i64], 0, 1023)?;
    check("coarse clock delay", &[m.delay[1] as i64, m.delay[3] as i64], 0, 7)?;
    check("fine-gain code", &m.fine_gain.iter().map(|&x| x as i64).collect::<Vec<i64>>(), 0, 3)?;
    Ok(m)
}
