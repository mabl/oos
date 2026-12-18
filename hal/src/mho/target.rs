// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900 described for the neutral code (`crate::target`): its card layout, models and limits (docs/mho.md).
//!
//! The MHO954 and MHO98 (hardware 3) share a board and device tree. Their partition layout matches the
//! DHO800/DHO900. For models, channels and bandwidths see Rigol's data sheet. Sample rates and memory
//! depths are **assumed** from the data sheet; OOS does not
//! acquire on this board, they only shape the demo signal and the menus.

use super::identity;
use crate::model::{AfgMax, Caps, Limits};
use crate::target::{Layout, Target, Variant};

const MHO900: &str = "MHO900";

/// Not a model: the family name alone (vendor.bin unreadable but the user forces the series) shapes the demo as an
/// MHO954 would. No start takes it (`identity::resolve`).
const FAMILY_ONLY: identity::Profile =
    identity::Profile { name: MHO900, rated_mhz: 500, channels: 4, standing: identity::Standing::Label };

/// One variant: the models differ in bandwidth licence (data sheet). OOS has not run on any.
const VARIANTS: [Variant; 1] =
    [Variant { name: "MHO900, 4 channels", models: &["MHO934", "MHO954", "MHO984", "MHO98"], ran_on: &[] }];

/// Capabilities of a model name (case-insensitive), from its profile (`identity::PROFILES`), as the data sheet gives
/// them: the logic analyser port (PLA2216) and two generators (G1, G2). OOS drives neither on the MHO900 until they are
/// rebuilt on its own source, so `identity::settle` takes both off the unit's platform. An unconfirmed model
/// label gets neither port nor generator: nothing is inferred for it.
fn caps(name: &str) -> Option<Caps> {
    let p = identity::profile(name).or((name.trim().eq_ignore_ascii_case(MHO900)).then_some(&FAMILY_ONLY))?;
    let known = p.standing == identity::Standing::Known || p.name == MHO900;
    Some(Caps {
        name: p.name.to_string(),
        series: MHO900,
        channels: p.channels,
        rated_bw_mhz: p.rated_mhz,
        // no bandwidth code is known for the MHO900
        bw_code: 0,
        la: known,
        // generators 1 and 2: the two outputs G1 and G2 of every MHO900 (data sheet)
        generators: if known { 2 } else { 0 },
        ext_trig: false,
        edu: false,
    })
}

/// A name the first install takes with `--any-model`: the known models and the family's name, as before the labels
/// were identified; a label is refused as an unknown model.
pub fn installable(name: &str) -> bool {
    identity::profile(name).is_some_and(|p| p.standing == identity::Standing::Known)
        || name.trim().eq_ignore_ascii_case(MHO900)
}

/// A model name of the MHO900 family (MHO9xx), also one missing from the table.
pub fn family(name: &str) -> bool {
    let n = name.trim().to_ascii_uppercase();
    let b = n.as_bytes();
    n.starts_with("MHO9") && b.len() >= 5 && b[4].is_ascii_digit()
}

/// The standard limits, **assumed** from the data sheet: 4 GSa/s with one channel, 100 Mpts standard memory.
fn limits() -> Limits {
    Limits {
        max_srate: [4e9, 2e9, 1e9],
        max_mem: [100_000_000, 50_000_000, 25_000_000],
        max_mem_la: [25_000_000, 12_500_000, 10_000_000],
        // the generators' highest frequency per shape: no generator is offered on the MHO900 until it is rebuilt
        // (`identity::settle`); the values only describe the model. DC keeps a frequency too: the generator page clamps
        // its frequency to this (0 crashed oos-ui on an MHO98, mho-dev-35, issue #4)
        afg_max_hz: AfgMax { sine: 100e6, square: 25e6, ramp: 25e6, pulse: 25e6, noise: 10e6, dc: 10e6, arb: 10e6 },
        adc_clock_hz: 2e9,
        // the generators' frequency word's clock (protocols/mho-acquisition.md
        // section 9); unused while no generator is offered
        afg_clock_hz: 250e6,
    }
}

fn set_adc_clock(_: &mut Limits, _: f64) -> Result<(), String> {
    Err("the MHO900's clocks are not driven by OOS".into())
}

const CLOCK_STEPS: [f64; 1] = [2e9];

/// The stock card (MHO954): the partitions of the DHO800/DHO900, PARM offsets from sector 0x2000.
const BACKUP_LBA: u64 = 319488;

pub const MHO: Target = Target {
    name: "mho",
    family_name: "MHO900",
    update_target: "mho900-recovery",
    layout: Layout {
        parm_lba: 8192,
        bcb_lba: 32800,
        boot_lba: 122880,
        recovery_lba: 188416,
        backup_lba: BACKUP_LBA,
        slot_lba: BACKUP_LBA + 0x10000,
        image_sectors: 0x20000,
        oosdata_lba: 516096,
        oosdata_sectors: 0x8000,
        head_sectors: 73728,
        boot_bytes: 32 << 20,
    },
    parm_marks: &[
        "parm",
        "0x00002000@0x00006000(misc)",
        "0x00010000@0x0001c000(boot)",
        "0x00020000@0x0002c000(recovery)",
        "0x00038000@0x0004c000(backup)",
    ],
    card_controller: "fe320000",
    variants: &VARIANTS,
    assumed_model: "MHO954",
    caps,
    family,
    limits,
    set_adc_clock,
    clock_steps: &CLOCK_STEPS,
    acquisition: false,
};

/// The depths of the Acquire menu (data sheet, **assumed**; they only shape the demo). New entries go to the end:
/// setups store the position.
pub const DEPTHS: [(&str, u64); 9] = [
    ("Auto", 0),
    ("1k", 1_000),
    ("10k", 10_000),
    ("100k", 100_000),
    ("1M", 1_000_000),
    ("10M", 10_000_000),
    ("25M", 25_000_000),
    ("50M", 50_000_000),
    ("100M", 100_000_000),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_belong_to_the_family_and_no_dho_does() {
        for m in identity::PROFILES.map(|p| p.name).into_iter().chain([MHO900]) {
            assert!(family(m), "{}", m);
            assert!(caps(m).is_some(), "{}", m);
        }
        // the labels: identified with their inputs and bandwidth, nothing inferred
        let c = caps("mho982").unwrap();
        assert_eq!((c.channels, c.rated_bw_mhz, c.la, c.generators, c.ext_trig), (2, 800, false, 0, false));
        for m in ["MHO994", "MHO984D"] {
            let c = caps(m).unwrap();
            assert_eq!((c.channels, c.rated_bw_mhz, c.la, c.generators), (4, 1000, false, 0), "{}", m);
        }
        assert_eq!(caps("MHO984").map(|c| (c.la, c.generators)), Some((true, 2)), "the data sheet's");
        for m in ["DHO924S", "DHO804", "MHO", "HDO1074", "MHOx"] {
            assert!(!family(m), "{}", m);
        }
        assert!(family("mho964"), "a name missing from the table still is one of the family");
        assert_eq!(caps("mho954").map(|c| c.rated_bw_mhz), Some(500));
        assert_eq!(caps("MHO98").map(|c| (c.name, c.rated_bw_mhz)), Some(("MHO98".to_string(), 1000)));
    }

    /// The card layout of the MHO900 is that of the DHO800/DHO900; so is the
    /// check of the partition table before anything is written.
    #[test]
    fn the_card_is_laid_out_as_on_the_dho() {
        let d = crate::dho::target::DHO;
        assert_eq!(MHO.layout, d.layout);
        assert_eq!(MHO.parm_marks, d.parm_marks);
        assert_eq!(MHO.card_controller, d.card_controller);
        assert!(!MHO.acquisition && d.acquisition);
        assert!(MHO.verified_models().is_empty(), "OOS has run on no MHO900");
        assert_ne!(MHO.update_target, d.update_target, "a DHO package must not install on an MHO");
    }
}
