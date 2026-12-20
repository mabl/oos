// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The Rigol MHO900 (MHO934, MHO954, MHO984, MHO98): the same RK3399 main board family as the DHO800/DHO900 with
//! another acquisition board (a Kintex-7 the SoC loads at every start, two ADCs on 28 data lines each, no JESD204,
//! other front ends), docs/mho.md. The platform does not drive that board by itself (`target::MHO`, `acquisition:
//! false`); OOS's own start (`oos-fpgad mho-start --own`, started by `oos-mho-live`) brings it up from OOS's own
//! source (`bringup`, `lmk04826`, `afe_init`, `adc_start`) and hands it over to the screen (`handover`), whose own path
//! acquires with `first_frame`. `acq` describes the board (registers, read-out format,
//! protocols/mho-acquisition.md).

pub mod acq;
pub mod adc_start;
pub mod afe_init;
#[cfg(test)]
mod afg_off;
#[cfg(test)]
mod afg_sine;
/// The register window and the read-out stream: the same XDMA devices and access as on the DHO800/DHO900
/// (`acq::BAR_DEVICE`, `acq::C2H_DEVICE`), mapped to `acq::WINDOW_USED`.
pub mod bus {
    #[cfg(target_os = "linux")]
    pub use crate::dho::bus::Bar1;
    pub use crate::dho::bus::{read_dma, Bus, DmaBuf};
}
/// The front ends' bus: the bit-banged bus of the DHO800/DHO900 on the same pins, with the bus timing
/// (protocols/mho-acquisition.md section 7); the MHO900's channel n is on chip select 4 - n.
pub mod afe_bus {
    pub use crate::dho::afe::AfeBus;
    #[cfg(target_os = "linux")]
    pub use crate::dho::afe::GpioAfe;
    /// the select lines are GPIO lines of their own, set by name
    #[cfg(target_os = "linux")]
    pub use crate::dho::gpio::Line;
}
/// The record of several channels: the DHO800/DHO900's interleave (`hz::ratio`, `seq::deinterleave`), **assumed** the
/// same on the MHO900.
pub mod record {
    pub use crate::dho::hz::ratio;
    pub use crate::dho::scu::Window;
    pub use crate::dho::seq::deinterleave;
}
/// The trigger: the TPU of the DHO800/DHO900 at the same addresses (protocols/mho-acquisition.md section 2).
/// **Assumed**: the MHO900's 0x201c is the DHO's word for an edge on
/// CH1 (0x00aa4100) and its level words have the DHO's layout around 0x8000.
pub mod tpu {
    pub use crate::dho::tpu::{edge, noise_hysteresis, Shadows, Slope};
}
pub mod board;
pub mod bringup;
pub mod calfiles;
pub mod counter;
pub mod datalines;
pub mod fir;
pub mod first_frame;
pub mod handover;
pub mod horizontal;
pub mod identity;
#[cfg(test)]
mod la;
pub mod lmk04826;
pub mod lock;
pub mod pulse_width;
pub mod range;
pub mod start_inputs;
pub mod target;
pub mod vertical;
