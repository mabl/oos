// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the store asks of oos-ui, which stays above it (ADR 0049, ADR 0064): the registries of the measurement and
//! the decoder modules (`Registries`), and the screen's record (`Samples`). The readers of a setup and of OOS's
//! waveform files take them as arguments; the functions here pass oos-ui's in, so the callers say
//! `store::parse_setup_lenient(text)` and `store::parse_ff(bytes)` as before.

use crate::model::{Model, NCH};
use crate::wave::Record;
use oos_dsp::protocols::OPTS;
use oos_store::{Registries, Samples};

/// The registries of oos-ui: `measures::MODULES` and `protocols::MODULES`.
struct Modules;

impl Registries for Modules {
    fn catalog_id_valid(&self, id: u16) -> bool {
        crate::measures::catalog_id_valid(id)
    }

    fn legacy_opts(&self, i: u8, m: &Model) -> Option<[u8; OPTS]> {
        let old = crate::protocols::Legacy {
            baud: m.dec_baud,
            bits: m.dec_bits,
            parity: m.dec_parity,
            canrate: m.dec_canrate,
            canh: m.dec_canh,
            fdrate: m.dec_fdrate,
            arate: m.dec_arate,
            tick: m.dec_tick,
            nibbles: m.dec_nibbles,
        };
        let o = crate::protocols::get(i).legacy(&old)?;
        Some(crate::protocols::opt_fit(i, o.map(|x| x as u8)).map(|x| x as u8))
    }
}

impl Samples for Record {
    fn t0(&self) -> f64 {
        self.t0
    }
    fn dt(&self) -> f64 {
        self.dt
    }
    fn ch(&self) -> &[Vec<f32>; NCH] {
        &self.ch
    }
    fn from_file(t0: f64, dt: f64, ch: [Vec<f32>; NCH]) -> Record {
        Record {
            t0,
            dt,
            ch,
            triggered: true,
            partial: false,
            raw: None,
            la: None,
            pairs: false,
            peak: false,
            point_sampled: false,
            input: Default::default(),
        }
    }
}

/// Takes one `key = value` line of a setup into the model (`oos_store::set`).
pub fn set(m: &mut Model, k: &str, v: &str) -> Result<(), String> {
    oos_store::set(m, k, v, &Modules)
}

/// A setup file on top of the default set-up, with the lines it could not take (`oos_store::parse_setup_lenient`).
#[cfg(test)]
pub fn parse_setup_lenient(text: &str) -> (Model, Vec<String>) {
    #[cfg(oos_board = "mho")]
    return parse_setup_with(text, set);
    #[cfg(not(oos_board = "mho"))]
    oos_store::parse_setup_lenient(text, &Modules)
}

#[cfg(oos_board = "dho")]
pub fn setup_text(m: &Model) -> String {
    oos_store::setup_text(m, false, None)
}

/// No saved MHO setup can authorize low impedance, even for an input that is off.
#[cfg(oos_board = "mho")]
pub fn setup_text(m: &Model) -> String {
    setup_seconds(m, None)
}

#[cfg(oos_board = "mho")]
pub fn setup_seconds(m: &Model, seconds: Option<f64>) -> String {
    use crate::model::Coupling;
    if !m.ch.iter().any(|k| k.coupling == Coupling::Dc50) {
        return oos_store::setup_text(m, true, seconds);
    }
    let mut safe = m.clone();
    for k in &mut safe.ch {
        if k.coupling == Coupling::Dc50 {
            k.coupling = Coupling::Dc;
        }
    }
    oos_store::setup_text(&safe, true, seconds)
}

fn setup_lines(
    text: &str,
    mut take: impl FnMut(&mut Model, &str, &str) -> Result<(), String>,
) -> (Model, Vec<(String, String)>) {
    oos_store::parse_setup_with(text, &Modules, |m, k, v| {
        let dc50 = cfg!(oos_board = "mho")
            && k.starts_with("ch")
            && k.ends_with(".coupling")
            && v.eq_ignore_ascii_case("Dc50");
        take(m, k, if dc50 { "Dc" } else { v })
    })
}

pub fn parse_setup_with(
    text: &str,
    take: impl FnMut(&mut Model, &str, &str) -> Result<(), String>,
) -> (Model, Vec<String>) {
    let (m, bad) = setup_lines(text, take);
    (m, bad.into_iter().map(|(_, e)| e).collect())
}

/// A setup file on top of the default set-up, with the key and reason of each line it could not take
/// (`oos_store::parse_setup_keyed`).
#[cfg(oos_board = "mho")]
pub fn parse_setup_keyed(text: &str) -> (Model, Vec<(String, String)>) {
    setup_lines(text, set)
}

/// Parses a setup file on top of the default set-up (keys missing in the file keep their defaults). Errors name the
/// line and the key; unknown keys are ignored.
#[cfg(test)] // the strict form, for the tests
pub fn parse_setup(text: &str) -> Result<Model, String> {
    let (m, bad) = parse_setup_lenient(text);
    match bad.into_iter().next() {
        Some(e) => Err(e),
        None => Ok(m),
    }
}

/// One OOSW blob as a record of the screen, and the number of bytes consumed (`oos_store::parse_wave_bin`).
#[cfg(test)] // the frame files are read whole (`parse_ff`); the tests read one blob
pub fn parse_wave_bin(b: &[u8]) -> Result<(Record, usize), String> {
    oos_store::parse_wave_bin(b)
}

/// The records of a fast-frame file (`oos_store::parse_ff`).
pub fn parse_ff(b: &[u8]) -> Result<Vec<Record>, String> {
    oos_store::parse_ff(b)
}
