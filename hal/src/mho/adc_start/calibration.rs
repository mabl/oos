// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The ADC calibration fields used at startup and when applying the acquisition channel mode.

use super::Mode0;
use crate::mho::{
    calfiles,
    first_frame::{AnalogChannel, PairInputs},
};

/// Checked single-input fields tied to their physical channel's mux.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SingleMode {
    pub(super) channel: AnalogChannel,
    pub(super) fields: Mode0,
}

impl SingleMode {
    pub fn channel(&self) -> AnalogChannel {
        self.channel
    }

    #[cfg(test)]
    pub(in crate::mho) fn fixture(channel: AnalogChannel, fields: Mode0) -> Self {
        Self { channel, fields }
    }
}

/// Checked offsets and coefficients for one pair's input mode.
///
/// The application accepts the checked pair payload:
///
/// ```
/// use oos_hal::mho::adc_start::{apply_pair, Fpga, Io, PairMode, Shadows};
/// fn apply(io: &mut impl Io, s: &mut Shadows, f: &mut Fpga, m: &PairMode) {
///     apply_pair(io, s, f, m).unwrap();
/// }
/// ```
///
/// A checked single-channel payload is not interchangeable:
///
/// ```compile_fail
/// use oos_hal::mho::adc_start::{apply_pair, Fpga, Io, Shadows, SingleMode};
/// fn apply(io: &mut impl Io, s: &mut Shadows, f: &mut Fpga, m: &SingleMode) {
///     apply_pair(io, s, f, m).unwrap();
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairMode {
    pub(super) inputs: PairInputs,
    pub(super) fields: Mode0,
}

impl PairMode {
    pub fn inputs(&self) -> PairInputs {
        self.inputs
    }

    #[cfg(test)]
    pub(in crate::mho) fn fixture(inputs: PairInputs, fields: Mode0) -> Self {
        Self { inputs, fields }
    }
}

/// Fields of a checked `cal_adc.hex` payload (`calfiles::check`). Each field must fit
/// its range. Errors name the field and index, never a value.
pub fn mode0(payload: &[u8]) -> Result<Mode0, String> {
    read_mode(payload, 0, [0; 2], 0)
}

/// Single-channel calibration banks follow the channel; references are shared.
pub fn mode_fields(payload: &[u8], channel: AnalogChannel) -> Result<SingleMode, String> {
    let c = channel.index();
    read_mode(payload, c, [c; 2], c).map(|fields| SingleMode { channel, fields })
}

/// Checked two-input coefficients, separate from the single-input banks.
pub fn pair_fields(payload: &[u8], inputs: PairInputs) -> Result<PairMode, String> {
    let [a, b] = inputs.channels().map(AnalogChannel::index);
    read_mode(payload, inputs.selector(), [a, b], 0).map(|fields| PairMode { inputs, fields })
}
/// A signed logical core-offset field, before register-specific inversion on the wire.
pub(super) struct CoreOffset(pub(super) i16);

impl CoreOffset {
    fn new(value: i16) -> Option<Self> {
        (-1024..=1023).contains(&value).then_some(Self(value))
    }

    // The bootstrap and channel mode use the same two's-complement field encoding.
    pub(super) fn logical_bits(self) -> u16 {
        self.0 as u16 & 0x7ff
    }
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
    if let Some(i) = m.offsets.iter().position(|&x| CoreOffset::new(x).is_none()) {
        return Err(format!("cal_adc.hex: core offset {} outside -1024 to 1023", i));
    }
    check("core gain", &wide(&m.gains), -64, 63)?;
    check("sample-clock code", &wide(&m.clocks), 0, 255)?;
    check("reference code", &wide(&m.refs), 0, 63)?;
    check("fine clock delay", &[m.delay[0] as i64, m.delay[2] as i64], 0, 1023)?;
    check("coarse clock delay", &[m.delay[1] as i64, m.delay[3] as i64], 0, 7)?;
    check("fine-gain code", &m.fine_gain.iter().map(|&x| x as i64).collect::<Vec<i64>>(), 0, 3)?;
    Ok(m)
}
