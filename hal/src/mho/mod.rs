// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The Rigol MHO900 (MHO934, MHO954, MHO984, MHO98): the same RK3399 main board family as the DHO800/DHO900 with
//! another acquisition board (a Kintex-7 the SoC loads at every start, two ADCs on 28 data lines each, no JESD204,
//! other front ends), docs/mho.md. The platform does not drive that board (`target::MHO`, `acquisition: false`).

pub mod board;
pub mod target;
