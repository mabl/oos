// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The single-input 1 GSa/s interleave correction upload.

use super::{Io, ADJUST, BYPASS_WAIT_US, OFFSET_BYPASS};
use crate::mho::calfiles::{StrayCorrection, StrayTable};

/// Request the correction-store reset. Its effect on the selected FPGA is not
/// verified. The single-input upload writes every slot, so it does not depend
/// on the state of omitted slots. Grouped 1 GSa/s omits six slots and stays held.
const RESET_REQUEST: u32 = 1 << 8;
const HIGH_RATE_MODE: u32 = 1 << 4;

pub(crate) fn high_control(control: u32) -> bool {
    control & (RESET_REQUEST | HIGH_RATE_MODE | OFFSET_BYPASS) == HIGH_RATE_MODE
}

pub(crate) fn configure(io: &mut impl Io, control: &mut u32, grouped: bool, plan: Option<&SingleStray<'_>>) -> usize {
    if let Some(plan) = plan {
        plan.apply(io, control)
    } else {
        super::stray_low_rate(io, control, grouped);
        1
    }
}

pub(crate) struct SingleStray<'a> {
    corrections: &'a [StrayCorrection; 16],
    phase: usize,
}

impl<'a> SingleStray<'a> {
    pub(crate) fn new(table: &'a StrayTable, scale_nv: i64, coarse_fs: u64) -> Self {
        // This is the 250 ps interleave phase, not the output's 1 ns period.
        let phase = (((coarse_fs / 1000 + 120_000) / 250) & 15) as usize;
        Self { corrections: table.high_impedance(scale_nv), phase }
    }

    fn slots(&self) -> impl Iterator<Item = (usize, StrayCorrection)> + '_ {
        (0..4).flat_map(|i| {
            let phase = (self.phase + 4 * i) & 15;
            let label = phase.reverse_bits() >> (usize::BITS - 4);
            let correction = self.corrections[label];
            // The phase rotates the source only. The destination numbers
            // describe selector bits, not an established sample-to-slot map.
            (0..4).map(move |j| ((i + 4 * j) ^ 3, correction))
        })
    }

    pub(crate) fn apply(&self, io: &mut impl Io, control: &mut u32) -> usize {
        io.wr(ADJUST, *control | RESET_REQUEST);
        *control &= !RESET_REQUEST;
        io.wr(ADJUST, *control);
        io.sleep_us(BYPASS_WAIT_US);
        *control |= HIGH_RATE_MODE;
        io.wr(ADJUST, *control);
        *control &= !OFFSET_BYPASS;
        io.wr(ADJUST, *control);
        io.sleep_us(BYPASS_WAIT_US);

        // The own start seeds these CPU shadows at zero. No own writer
        // changes their upper halves, including across hand-over.
        let mut gain = Port::new(0x155c, 0x1568);
        let mut offset1 = Port::new(0x1560, 0x156c);
        let mut offset2 = Port::new(0x1564, 0x1570);
        let mut writes = 4;
        for (slot, word) in self.slots() {
            gain.write(io, slot, word.gain);
            offset1.write(io, slot, word.offset1);
            offset2.write(io, slot, word.offset2);
            writes += 9;
        }
        writes
    }
}

struct Port {
    data: u32,
    selector: u32,
    data_shadow: u32,
    select_shadow: u32,
}

impl Port {
    const fn new(data: u32, selector: u32) -> Self {
        Self { data, selector, data_shadow: 0, select_shadow: 0 }
    }

    fn write(&mut self, io: &mut impl Io, slot: usize, code: u16) {
        self.data_shadow = (self.data_shadow & 0xffff_0000) | u32::from(code);
        self.select_shadow &= 0xffff_0000;
        io.wr(self.data, self.data_shadow);
        io.wr(self.selector, self.select_shadow | (1 << slot));
        io.wr(self.selector, self.select_shadow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::first_frame::AnalogChannel;

    #[test]
    fn rotation_uses_the_source_label_only_at_all_sixteen_phases() {
        let payload: Vec<u8> = (0..19 * 48u32).flat_map(u32::to_le_bytes).collect();
        let stream = crate::dho::calfile::build(&payload, (2026, 12, 6, 12, 0, 0));
        for ch in 0..4 {
            let table = StrayTable::from_stream(AnalogChannel::from_index(ch).unwrap(), &stream).unwrap();
            for phase in 0..16 {
                let plan = SingleStray::new(&table, 5_000_000, phase as u64 * 250_000);
                let codes = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];
                let slots = [3, 7, 11, 15, 2, 6, 10, 14, 1, 5, 9, 13, 0, 4, 8, 12];
                for (i, (slot, word)) in plan.slots().enumerate() {
                    let gain = codes[(phase + 4 * (i / 4)) % 16];
                    assert_eq!(
                        (slot, word),
                        (slots[i], StrayCorrection { gain, offset1: gain + 16, offset2: gain + 32 })
                    );
                }
            }
        }
    }
}
