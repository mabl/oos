// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Prepare the front-end operations on a copy of the input's register words before touching the board.

use super::*;

pub(super) fn prepare(
    fpga: &Fpga,
    words: &mut [u16; 0x40],
    from: Option<&Settings>,
    to: &Settings,
    cal: &Cal,
    filter: EdgeFilter,
) -> Result<Vec<AfeOp>, String> {
    let v = to.vertical;
    if cal.selection.key_nv != v.scale_nv || (cal.selection.selector == 2) != (v.band == Band::Limit20) {
        return Err("the calibration inputs are not of the setting's scale and bandwidth".into());
    }
    filter.coupling.check(to, cal.offset_limit_nv())?;
    cal.check_gain(v.coupling)?;
    let dac = OffsetDac::of(cal).code(to.offset_nv);
    let mut ops = match from {
        None => afe_input(words, cal, dac)?,
        Some(s) if s.vertical.scale_nv != v.scale_nv || s.vertical.band != v.band => {
            afe_range(words, cal, dac, s.vertical.band != v.band)?
        }
        Some(s) if s.offset_nv != to.offset_nv => {
            words[OFFSET_DAC as usize] = dac;
            vec![AfeOp::Bracket(true), AfeOp::Write(OFFSET_DAC, dac), AfeOp::Bracket(false)]
        }
        Some(_) => Vec::new(),
    };
    let coupling = from
        .map_or_else(|| if words[7] & DC_COUPLING != 0 { Coupling::Dc } else { Coupling::Ac }, |s| s.vertical.coupling);
    if coupling != v.coupling {
        ops.extend(coupling_op(words, v.coupling));
    }
    check_before(fpga, &ops)?;
    Ok(ops)
}
