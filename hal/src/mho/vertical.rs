// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! A channel's vertical settings beside its scale, as the screen asks them of the own path: the offset, AC coupling
//! and the bandwidth limit (`first_frame` turns them into the front end's words, protocols/mho-acquisition.md).

/// What the screen asks of a channel beside its scale.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertical {
    /// at the BNC, in V
    pub offset: f64,
    pub ac: bool,
    /// the bandwidth limit in MHz, 0 = none
    pub bw_mhz: u32,
}
