// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! The Normal plan's logical main fine-delay codes on the native sample grid.

use super::{Control, Error, NormalPlan, Settings};
use crate::mho::{
    first_frame::{fine_numerator, lane_residuals, nearest_away, spu, AnalogChannel},
    horizontal::{dt_fs, LaneMode, RATE_MAX},
};

/// The main fine-delay codes a plan implies for one prepared post-fine offset. They are the CPU's logical
/// codes, derived from the plan's checked final control; they establish no sample timing, filter delay or
/// lane alignment on the hardware.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FineCodes {
    /// One code per wire lane, in lane order; `None` beyond the layout's lanes.
    pub lanes: [Option<u32>; 4],
    /// A single input below 1 GSa/s: the own path's writer truncates the same bypass numerator instead of
    /// rounding it, and this is its code. It is the legacy write, not the plan's result.
    pub legacy_truncated: Option<u32>,
}

impl NormalPlan {
    /// Round `(7 dt + post_fine + residual + term) / dt` to the nearest code, ties away from zero, for every
    /// wire lane. `residual` is the lane's board residual against the shape's trigger source. With the final
    /// control enabled, `term` is `fraction * dt - dt / 2` with the first-pass fraction of the lane's physical
    /// input (zero for a 20 MHz input, also when it takes the adjacent mean). In bypass, also calibration
    /// bypass and whatever profiles or filter flags the inputs have, `term` is zero. No FIR sample shift or
    /// export adjustment is applied. `post_fine` is the prepared view's offset, in `(-dt, 0]`.
    ///
    /// The fraction keeps its binary32 value; the numerator is evaluated exactly and rounded once.
    pub fn fine_codes(&self, post_fine: i64) -> Result<FineCodes, Error> {
        let Settings { shape, rate, .. } = self.settings;
        let dt = dt_fs(rate);
        if dt <= 0 || u128::from(rate) * dt as u128 != 1_000_000_000_000_000 {
            return Err(Error::SamplePeriod);
        }
        if post_fine <= -dt || post_fine > 0 {
            return Err(Error::PostFine(post_fine));
        }
        let filtered = self.final_control == Control::Enabled;
        let residuals = lane_residuals(shape);
        let mut lanes = [None; 4];
        for (lane, slot) in lanes.iter_mut().enumerate().take(shape.lanes() as usize) {
            let input = match shape.lane_mode() {
                LaneMode::Quad => AnalogChannel::from_index(lane).ok(),
                _ => shape.physical_input(lane),
            }
            .expect("a wire lane carries a physical input");
            let base = fine_numerator(dt, post_fine, residuals[lane]);
            let code = if filtered {
                filtered_code(base, dt, self.inputs[input.index()].first_pass.fine_fraction)
            } else {
                Some(nearest_away(base.into(), dt.into()))
            };
            *slot = Some(field(code).ok_or(Error::FineCode(input))?);
        }
        // Below 1 GSa/s no input has a first-pass profile, so the plan is in bypass.
        let legacy_truncated = if shape.lane_mode() == LaneMode::Single && rate <= RATE_MAX {
            let code = fine_numerator(dt, post_fine, residuals[0]) / dt;
            Some(field(Some(code.into())).ok_or(Error::FineCode(shape.trigger()))?)
        } else {
            None
        };
        Ok(FineCodes { lanes, legacy_truncated })
    }
}

fn field(code: Option<i128>) -> Option<u32> {
    code.and_then(|code| u32::try_from(code).ok()).filter(|&code| code <= spu::DELAY_CODE)
}

/// `(base - dt / 2 + fraction * dt) / dt`, rounded once: scaled by `2^(s + 1)` for `fraction = m / 2^s`.
fn filtered_code(base: i64, dt: i64, fraction: f32) -> Option<i128> {
    let (m, s) = dyadic(fraction)?;
    let scale = 1_i128.checked_shl(s).filter(|_| s <= 64)?;
    let (base, dt) = (i128::from(base), i128::from(dt));
    let numerator = (2 * base - dt).checked_mul(scale)?.checked_add(m.checked_mul(2 * dt)?)?;
    Some(nearest_away(numerator, (2 * dt).checked_mul(scale)?))
}

/// A finite binary32 value as `m / 2^s` exactly, `m` odd where `s > 0`.
fn dyadic(x: f32) -> Option<(i128, u32)> {
    if !x.is_finite() {
        return None;
    }
    let bits = x.to_bits();
    let (biased, fraction) = ((bits >> 23) & 0xff, i128::from(bits & 0x7f_ffff));
    let (mut m, mut e) = if biased == 0 { (fraction, -149) } else { (fraction | 1 << 23, biased as i32 - 150) };
    if m == 0 {
        return Some((0, 0));
    }
    while e < 0 && m % 2 == 0 {
        m /= 2;
        e += 1;
    }
    if bits >> 31 == 1 {
        m = -m;
    }
    Some((m.checked_mul(1 << e.max(0))?, (-e).max(0) as u32))
}

#[cfg(test)]
mod tests;
