// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The acquisition settings: the mode, the averages, the ADC cores, the hardware switches and the record of Auto
//! depth of the Acquire menu.
//! Their commands are `:ACQuire:...` (the `:ACQuire` branches of scpi/dispatch.rs), their rows the Acquire menu
//! (ui/setting_items.rs). The slices are the places of `store::setup_text` that write them, so the keys of a setup
//! file keep their order.
//!
//! Still written out by hand: `segments` (the menu offers and shows what the source can record, `Ui::seg_options`,
//! and `:ACQuire:ULTRa:MAXFrame` sets it too, to the nearest menu step), `seg_interval` (the menu offers a list of
//! times, a setup and SCPI take any seconds within the range) and `mdepth` (its choices are the board's depths, and
//! `:ACQuire:MDEPth?` answers the depth of the record, not the setting). The record of Auto depth (`auto_depth`,
//! `:ACQuire:MDEPth:AUTO`) is a row.

use super::{Arg, Choice, CustomIo, Resets, Scpi, Setting, Ty, Unknown, Val};
use crate::model::{AcqMode, AutoDepth};

/// The slices, in the order of the docs table.
pub const SLICES: [&[Setting]; 3] = [&MODE, &SEG_HW, &AUTO_DEPTH];

/// What a change of a row of this table makes start over, unless the row says otherwise: the acquisition makes the
/// record that is measured.
const RESETS: Resets = Resets::Statistics;

/// Written after `hold`.
pub const MODE: [Setting; 4] = [
    Setting {
        key: "acq",
        scpi: Scpi::Cmd("TYPE"),
        ty: Ty::Choice(
            &[
                Choice { store: "Normal", scpi: "NORMal", label: "Normal" },
                Choice { store: "Peak", scpi: "PEAK", label: "Peak" },
                Choice { store: "Average", scpi: "AVERages", label: "Average" },
                Choice { store: "HiRes", scpi: "HRESolution", label: "High res" },
            ],
            Unknown::Value,
            Arg::Keyword,
        ),
        label: "Mode",
        #[cfg(test)]
        doc: "How a record is made: Normal, Peak, Average (over the count of `avg_count`) or High res (in software, \
              from more samples than screen points).",
        resets: RESETS,
        accept: None,
        step: None,
        get: |m, _| Val::Index(ACQ_MODES.iter().position(|&a| a == m.acq).unwrap_or(0)),
        put: |m, _, v| m.acq = ACQ_MODES[v.index()],
    },
    Setting {
        key: "cores",
        scpi: Scpi::Cmd("CORes"),
        ty: Ty::Custom(&CORES_IO),
        label: "ADC cores",
        #[cfg(test)]
        doc: "Matched takes the offsets of the interleaved ADC cores off in software (docs/protocols/adc-mode.md 6); \
              Raw leaves the words as they come.",
        resets: RESETS,
        accept: None,
        step: None,
        get: |m, _| Val::Bool(m.cores),
        put: |m, _, v| m.cores = v.index() != 0,
    },
    Setting {
        key: "avg_count",
        scpi: Scpi::Cmd("AVERages"),
        ty: Ty::Steps(&crate::model::AVERAGES),
        label: "Averages",
        #[cfg(test)]
        doc:
            "How many records the Average mode averages. A Clear, a new time base, delay, zoom, vertical scale, offset \
              or channel, or another mode (also one chosen in STOP) starts the average over, as a plain mean of the \
              records up to this count; a new trigger level does not. The measurements and `:WAVeform:DATA?` read the \
              average of the records' samples, which a new memory depth also starts over. After the count only the \
              records the screen takes one by one feed it, so after a change of the signal the measurements settle \
              in about the count divided by the screen's frame rate (estimated: tens of seconds at 1024), later than \
              the picture.",
        resets: RESETS,
        accept: None,
        step: None,
        get: |m, _| Val::U32(m.avg_count),
        put: |m, _, v| m.avg_count = v.index() as u32,
    },
    Setting {
        key: "avg_hw",
        scpi: Scpi::Cmd("AVERages:HARDware"),
        ty: Ty::Bool,
        label: "HW average",
        #[cfg(test)]
        doc: "Average mode: the FPGA averages where the board can, else the software does; experimental, not verified \
              on the unit (docs/fork/upstream-audit.md). The menu offers it in Average mode with a hardware source.",
        resets: RESETS,
        accept: None,
        step: None,
        get: |m, _| Val::Bool(m.avg_hw),
        put: |m, _, v| m.avg_hw = v.index() != 0,
    },
];

/// Written after `segments`.
pub const SEG_HW: [Setting; 1] = [Setting {
    key: "seg_hw",
    scpi: Scpi::Cmd("SEGMents:HARDware"),
    ty: Ty::Bool,
    label: "HW segments",
    #[cfg(test)]
    doc: "Segments recorded by the FPGA instead of the software history; experimental, not verified on the unit \
          (docs/fork/upstream-audit.md). The menu offers it while segments are on.",
    resets: RESETS,
    accept: None,
    step: None,
    get: |m, _| Val::Bool(m.seg_hw),
    put: |m, _, v| m.seg_hw = v.index() != 0,
}];

/// Written after `mdepth`.
pub const AUTO_DEPTH: [Setting; 1] = [Setting {
    key: "auto_depth",
    scpi: Scpi::Cmd("MDEPth:AUTO"),
    ty: Ty::Choice(
        &[
            Choice { store: "Extended", scpi: "EXTended", label: "Extended" },
            Choice { store: "Screen", scpi: "SCReen", label: "Screen" },
        ],
        Unknown::Value,
        Arg::Keyword,
    ),
    label: "Auto memory",
    #[cfg(test)]
    doc:
        "The record of Auto memory depth on the hardware (docs/adr/code/0104). Extended (the default): the record the \
          time base gives, up to 100 k points, more with a trigger delay. Screen: the screen and an eighth at the \
          sample rate Extended takes, where that is shorter and the dividers allow it, so more records a second at \
          slow time bases; not with the LA on, nor in roll and scan. A fixed depth keeps the setting. The menu \
          offers it with a hardware source while Memory is Auto, on a board whose Auto record takes it (the MHO900's \
          does not). Not yet verified on the unit.",
    resets: RESETS,
    accept: None,
    step: None,
    get: |m, _| Val::Index(AUTO_DEPTHS.iter().position(|&a| a == m.auto_depth).unwrap_or(0)),
    put: |m, _, v| m.auto_depth = AUTO_DEPTHS[v.index()],
}];

const AUTO_DEPTHS: [AutoDepth; 2] = [AutoDepth::Extended, AutoDepth::Screen];

const ACQ_MODES: [AcqMode; 4] = [AcqMode::Normal, AcqMode::Peak, AcqMode::Average, AcqMode::HiRes];

/// A switch in a setup; over SCPI any word that starts with `MATC` or `RAW`, or `ON`, `OFF`, `1`, `0`, in any case.
const CORES_IO: CustomIo = CustomIo {
    store: |v| (v.index() != 0).to_string(),
    load: |t| crate::words::p_bool(t).map(Val::Bool),
    query: |v| if v.index() != 0 { "MATC" } else { "RAW" }.to_string(),
    take: |a| {
        let a = a.trim().to_ascii_uppercase();
        if a.starts_with("MATC") || a == "ON" || a == "1" {
            Some(Val::Bool(true))
        } else if a.starts_with("RAW") || a == "OFF" || a == "0" {
            Some(Val::Bool(false))
        } else {
            None
        }
    },
    labels: &["Raw", "Matched"],
    #[cfg(test)]
    values: "any word that starts with `MATC` or `RAW`, or `ON`, `OFF`, `1`, `0`; the query answers `MATC` or `RAW`",
};
