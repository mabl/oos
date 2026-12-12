// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's calibration files under `/rigol/data`, read and checked (docs/protocols/mho-calibration.md): the
//! container of each file (a checked stream: a 28-byte prefix with a CRC32 of its header and one of its payload), the
//! payload size the stock system expects, the records each file holds, and the record of `cal_vertical.hex` that a
//! setting selects (bank, channel, record index). Read only: nothing here writes a file, and the stock files are the
//! unit's own, never in OOS (ADR 0013). `oos-fpgad calfiles` prints what this finds without the values.
//!
//! How it is known: the container, the sizes, the layouts and the selection rule are **assumed** from the stock
//! system's use of the files; the units' files pass these checks under the stock system, and an MHO984's
//! under OOS (**verified on the unit**, hardware code 3).

use crate::dho::afe::Rec;

/// Where the stock system keeps the unit's calibration, and the copies it falls back to.
pub const DATA_DIR: &str = "/rigol/data";
pub const DEFAULT_DIR: &str = "/rigol/data/default";

/// The 28-byte prefix of a checked stream: header CRC, header length (20), the 20-byte header (version, time,
/// payload length, payload CRC).
pub const PREFIX: usize = 28;

/// A checked stream of the unit: its name, the payload size the stock system requires, its records in the order of
/// the payload, each as (count, bytes per record, what they are), and whether every unit has it. Bytes after the
/// records have no known use. The stock system loads all of them, but only six are on the units seen so far: the
/// others are written by calibrations those units never ran (EXT, DDR, Stray, clock trim), and the stock system goes
/// on without them.
pub struct File {
    pub name: &'static str,
    pub payload: usize,
    pub records: &'static [(usize, usize, &'static str)],
    pub required: bool,
}

impl File {
    /// The bytes of the payload after its records (no known use).
    pub fn spare(&self) -> usize {
        self.payload - self.records.iter().map(|r| r.0 * r.1).sum::<usize>()
    }
}

/// The checked streams of `/rigol/data` (the generators' record streams have another container and are not here).
pub const FILES: [File; 13] = [
    File {
        name: "cal_vertical.hex",
        payload: 1_794_240,
        records: &[(BANKS * CHANNELS * SLOTS, RECORD, "vertical records (10 banks, 4 channels, 801 scales)")],
        required: true,
    },
    File {
        name: "cal_lsb.hex",
        payload: 192,
        records: &[(24, 8, "offset-DAC coefficients (binary64, V per count)")],
        required: true,
    },
    File {
        name: "cal_adc.hex",
        payload: 1936,
        records: &[(11, 0x70, "ADC correction banks"), (4, 0x40, "SPU fine-gain banks")],
        required: true,
    },
    File {
        name: "cal_afe_zero.hex",
        payload: 560,
        records: &[(4, 0x8c, "channel blocks of 35 zero words")],
        required: true,
    },
    File {
        name: "cal_afe_bandwidth.hex",
        payload: 320,
        records: &[(4, 0x50, "channel blocks of 20 bandwidth words")],
        required: true,
    },
    File { name: "cal_la.hex", payload: 8, records: &[(2, 4, "logic threshold codes")], required: true },
    File { name: "cal_clock.hex", payload: 8, records: &[(2, 4, "clock-PWM codes")], required: false },
    File { name: "cal_ext.hex", payload: 160, records: &[(2, 0x50, "EXT level rows")], required: false },
    File { name: "cal_ddr.hex", payload: 48, records: &[(1, 48, "block of six DDR codes")], required: false },
    File { name: "AdcStray0.hex", payload: 3648, records: STRAY, required: false },
    File { name: "AdcStray1.hex", payload: 3648, records: STRAY, required: false },
    File { name: "AdcStray2.hex", payload: 3648, records: STRAY, required: false },
    File { name: "AdcStray3.hex", payload: 3648, records: STRAY, required: false },
];

const STRAY: &[(usize, usize, &str)] = &[(19, 0xc0, "scale-class blocks")];

/// Why a file fails, in the order OOS checks: the size against the expected payload first, then the
/// header length, the header CRC, the declared payload length and the payload CRC.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// the file is shorter than the prefix and the expected payload
    Short { size: usize, need: usize },
    /// the header length is not 20
    Header,
    /// the CRC over the 20-byte header does not match
    HeaderCrc,
    /// the header declares another payload length
    Length { declared: usize },
    /// the CRC over the payload does not match
    PayloadCrc,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Short { size, need } => write!(f, "short: {} bytes, {} needed", size, need),
            Error::Header => write!(f, "not a checked stream (header length not 20)"),
            Error::HeaderCrc => write!(f, "header CRC bad"),
            Error::Length { declared } => write!(f, "declares a payload of {} bytes", declared),
            Error::PayloadCrc => write!(f, "payload CRC bad"),
        }
    }
}

/// A file that passed: its payload, and how many bytes follow it (the stock system accepts them, **assumed**).
pub struct Checked<'a> {
    pub payload: &'a [u8],
    pub trailing: usize,
}

/// One interleave correction, as sent to the FPGA's three 16-bit data ports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StrayCorrection {
    pub gain: u16,
    pub offset1: u16,
    pub offset2: u16,
}

/// Stock's nominal unity gain (Q14) and zero offsets when the input has no
/// calibration stream. These still go through the ordinary slot upload.
const NO_STRAY_CALIBRATION: StrayCorrection = StrayCorrection { gain: 0x4000, offset1: 0, offset2: 0 };

pub const STRAY_UNCORRECTED: &str = "interleave uncorrected: no Stray calibration on this unit";

/// Interleave coefficients for one physical input, either from a checked
/// stream or stock's no-calibration state. Only the 1 MΩ classes are used.
#[derive(Debug)]
pub struct StrayTable {
    input: super::first_frame::AnalogChannel,
    uncorrected: bool,
    high_impedance: [[StrayCorrection; 16]; 11],
}

impl StrayTable {
    pub fn file_name(input: super::first_frame::AnalogChannel) -> &'static str {
        ["AdcStray0.hex", "AdcStray1.hex", "AdcStray2.hex", "AdcStray3.hex"][input.index()]
    }

    pub fn from_stream(input: super::first_frame::AnalogChannel, bytes: &[u8]) -> Result<Self, Error> {
        let name = Self::file_name(input);
        let file = FILES.iter().find(|f| f.name == name).expect("known Stray stream");
        let payload = check(file, bytes)?.payload;
        let high_impedance = std::array::from_fn(|class| {
            std::array::from_fn(|label| {
                let at = class * 0xc0 + label * 4;
                // Stock sends the low halfword of each little-endian 32-bit field.
                let word = |field| u16::from_le_bytes(crate::bytes_at(payload, at + field));
                StrayCorrection { gain: word(0), offset1: word(0x40), offset2: word(0x80) }
            })
        });
        Ok(Self { input, uncorrected: false, high_impedance })
    }

    /// There is no default-directory lookup. An absent file selects stock's
    /// no-calibration values. Its cleared per-input flag does not gate the
    /// upload; whether it has another consumer is unknown.
    pub fn read(input: super::first_frame::AnalogChannel, dir: &std::path::Path) -> Result<Self, String> {
        use std::{
            fs,
            io::{ErrorKind, Read},
        };

        let path = dir.join(Self::file_name(input));
        let message = |error: &dyn std::fmt::Display| format!("{}: {error}", Self::file_name(input));
        let mut file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error)
                if error.kind() == ErrorKind::NotFound
                    && matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == ErrorKind::NotFound) =>
            {
                return Ok(Self { input, uncorrected: true, high_impedance: [[NO_STRAY_CALIBRATION; 16]; 11] });
            }
            Err(error) => return Err(message(&error)),
        };
        // Unlike stock, never apply a rejected stream: an interrupted read or
        // bad payload CRC can leave stock's destination partially overwritten.
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|error| message(&error))?;
        Self::from_stream(input, &bytes).map_err(|error| message(&error))
    }

    pub const fn input(&self) -> super::first_frame::AnalogChannel {
        self.input
    }

    pub const fn uncorrected(&self) -> bool {
        self.uncorrected
    }

    pub fn high_impedance(&self, scale_nv: i64) -> &[StrayCorrection; 16] {
        const SCALE_CEILINGS_MV: [i64; 11] = [5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000];
        let class =
            SCALE_CEILINGS_MV.iter().position(|&mv| scale_nv <= mv * 1_000_000).unwrap_or(SCALE_CEILINGS_MV.len() - 1);
        &self.high_impedance[class]
    }
}

/// Checks the bytes `d` of `f`'s file. The container is the DHO800/DHO900's (`dho::calfile::parse` checks it); the
/// stock system expects a size for each file, which OOS checks first.
pub fn check<'a>(f: &File, d: &'a [u8]) -> Result<Checked<'a>, Error> {
    use crate::dho::calfile::{parse, Error as E};
    let need = PREFIX + f.payload;
    if d.len() < need {
        return Err(Error::Short { size: d.len(), need });
    }
    let p = parse(d).map_err(|e| match e {
        E::Short => Error::Short { size: d.len(), need },
        E::HeaderSize => Error::Header,
        E::HeaderCrc => Error::HeaderCrc,
        E::Length | E::PayloadCrc => match crate::try_bytes_at(d, 20).map(|b| u32::from_le_bytes(b) as usize) {
            Some(n) if n != f.payload => Error::Length { declared: n },
            _ => Error::PayloadCrc,
        },
    })?;
    if p.len() != f.payload {
        return Err(Error::Length { declared: p.len() });
    }
    Ok(Checked { payload: p, trailing: d.len() - PREFIX - p.len() })
}

/// `cal_vertical.hex`: banks of four channel arrays of 801 records of 56 bytes.
pub const BANKS: usize = 10;
pub const CHANNELS: usize = 4;
pub const SLOTS: usize = 801;
pub const RECORD: usize = 0x38;
const CHANNEL_STRIDE: usize = SLOTS * RECORD;
const BANK_STRIDE: usize = CHANNELS * CHANNEL_STRIDE;

/// The payload offset of a record, or None outside the table.
pub fn vertical_offset(bank: usize, channel: usize, slot: usize) -> Option<usize> {
    (bank < BANKS && channel < CHANNELS && slot < SLOTS)
        .then_some(bank * BANK_STRIDE + channel * CHANNEL_STRIDE + slot * RECORD)
}

/// The stock bandwidth selector of a model's full bandwidth, from its rated bandwidth in MHz (the stock labels:
/// 12 is 350 MHz, 14 is 500, 17 is 800, 18 is 1000).
pub fn model_selector(rated_mhz: u32) -> Option<u32> {
    match rated_mhz {
        350 => Some(12),
        500 => Some(14),
        800 => Some(17),
        1000 => Some(18),
        _ => None,
    }
}

/// The selector the stock system uses for the vertical setting of a full-bandwidth request at `scale_nv` (input
/// referred): 2 up to 0.2 mV/div, 10 up to 0.5 mV/div, else the model's, where at 1 MOhm the 800 MHz and 1 GHz models
/// take 14.
pub fn effective_selector(model: u32, fifty_ohm: bool, scale_nv: i64) -> u32 {
    match scale_nv {
        ..=200_000 => 2,
        200_001..=500_000 => 10,
        _ if !fifty_ohm && matches!(model, 17 | 18) => 14,
        _ => model,
    }
}

/// The bank of `cal_vertical.hex` for a bandwidth selector: 0 to 4 at 1 MOhm, 5 to 9 at 50 Ohm; a selector outside
/// the table takes the last bank of its impedance, as the stock system does.
pub fn bank(selector: u32, fifty_ohm: bool) -> usize {
    let b = match selector {
        2 => 0,
        9 | 10 => 1,
        12 => 2,
        14 => 3,
        _ => 4,
    };
    b + if fifty_ohm { 5 } else { 0 }
}

/// The record index of a scale: the first key of the 801-key grid at or above it (the stock lookup does not read the
/// keys in the file); None above 10 V/div.
pub fn slot(scale_nv: i64) -> Option<usize> {
    crate::dho::afe::scale_ladder().iter().position(|&k| k >= scale_nv)
}

/// The record a setting selects, and the key the grid gives it (the loaded record's key has to be this one).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Selection {
    pub selector: u32,
    pub bank: usize,
    pub channel: usize,
    pub slot: usize,
    pub key_nv: i64,
}

/// The record of channel `channel` (0 = CH1) at `scale_nv` for a full-bandwidth request on a model of selector
/// `model`, at 1 MOhm or 50 Ohm.
pub fn select(model: u32, fifty_ohm: bool, channel: usize, scale_nv: i64) -> Option<Selection> {
    let selector = effective_selector(model, fifty_ohm, scale_nv);
    let slot = slot(scale_nv)?;
    (channel < CHANNELS).then(|| Selection {
        selector,
        bank: bank(selector, fifty_ohm),
        channel,
        slot,
        key_nv: crate::dho::afe::scale_ladder()[slot],
    })
}

/// The selected record of a checked `cal_vertical.hex` payload.
pub fn record(payload: &[u8], s: &Selection) -> Option<Rec> {
    let o = vertical_offset(s.bank, s.channel, s.slot)?;
    payload.get(o..o + RECORD).map(Rec::from_bytes)
}

/// The offset-DAC coefficient (V per count) of `cal_lsb.hex` for a channel and input-gain selector: at 1 MOhm
/// `c*32 + g*8` (g 0 to 3), at 50 Ohm `0x80 + c*16 + g*8` (g 0 and 1).
pub fn lsb(payload: &[u8], fifty_ohm: bool, channel: usize, input_gain: usize) -> Option<f64> {
    let o = match fifty_ohm {
        _ if channel >= CHANNELS => return None,
        false if input_gain < 4 => channel * 32 + input_gain * 8,
        true if input_gain < 2 => 0x80 + channel * 16 + input_gain * 8,
        _ => return None,
    };
    crate::try_bytes_at(payload, o).map(f64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dho::calfile::build;

    fn file(name: &str) -> &'static File {
        FILES.iter().find(|f| f.name == name).unwrap()
    }

    /// A synthetic file: the payload is a counter, nothing of a unit's.
    fn synthetic(f: &File) -> Vec<u8> {
        let p: Vec<u8> = (0..f.payload).map(|i| (i * 7 % 251) as u8).collect();
        build(&p, (2026, 12, 6, 12, 0, 0))
    }

    #[test]
    fn only_a_missing_stray_stream_uses_the_no_calibration_values() {
        use std::{fs, os::unix::fs::symlink};

        let dir = std::env::temp_dir().join(format!("oos-mho-stray-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for ch in 0..4 {
            let input = super::super::first_frame::AnalogChannel::from_index(ch).unwrap();
            let name = StrayTable::file_name(input);
            let path = dir.join(name);
            let absent = StrayTable::read(input, &dir).unwrap();
            assert_eq!(absent.input(), input);
            assert!(absent.uncorrected());
            for mv in [5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000] {
                assert_eq!(
                    absent.high_impedance(mv * 1_000_000),
                    &[StrayCorrection { gain: 0x4000, offset1: 0, offset2: 0 }; 16]
                );
            }
            symlink("does-not-exist", &path).unwrap();
            assert!(StrayTable::read(input, &dir).is_err(), "a broken symlink is present, not absent");
            fs::remove_file(&path).unwrap();
            fs::write(&path, []).unwrap();
            assert!(StrayTable::read(input, &dir).unwrap_err().starts_with(name));
            let mut stream = synthetic(file(name));
            fs::write(&path, &stream).unwrap();
            let valid = StrayTable::read(input, &dir).unwrap();
            assert!(!valid.uncorrected());
            assert_ne!(valid.high_impedance(5_000_000), absent.high_impedance(5_000_000));
            stream[PREFIX] ^= 1;
            fs::write(&path, &stream).unwrap();
            assert!(StrayTable::read(input, &dir).unwrap_err().contains("payload CRC"));
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn stray_checks_the_stream_and_decodes_each_input_class_and_field() {
        use super::super::first_frame::AnalogChannel;
        for ch in 0..4 {
            let input = AnalogChannel::from_index(ch).unwrap();
            let p: Vec<u8> =
                (0..19 * 48).flat_map(|i| (0xa5a5_0000u32 | (ch as u32) << 12 | i).to_le_bytes()).collect();
            let mut stream = build(&p, (2026, 12, 6, 12, 0, 0));
            let table = StrayTable::from_stream(input, &stream).unwrap();
            assert_eq!(table.input(), input);
            assert_eq!(
                StrayTable::file_name(input),
                ["AdcStray0.hex", "AdcStray1.hex", "AdcStray2.hex", "AdcStray3.hex"][ch]
            );
            for (class, mv) in [5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000].into_iter().enumerate() {
                for (label, slot) in table.high_impedance(mv * 1_000_000).iter().enumerate() {
                    let gain = (ch * 4096 + class * 48 + label) as u16;
                    assert_eq!(*slot, StrayCorrection { gain, offset1: gain + 16, offset2: gain + 32 });
                }
            }
            assert_eq!(table.high_impedance(5_000_001), table.high_impedance(10_000_000));
            assert!(StrayTable::from_stream(input, &stream[..stream.len() - 1]).is_err());
            stream[PREFIX] ^= 1;
            assert!(matches!(StrayTable::from_stream(input, &stream), Err(Error::PayloadCrc)));
        }
    }

    #[test]
    fn the_layouts_fit_their_payloads() {
        for f in &FILES {
            assert!(f.records.iter().map(|r| r.0 * r.1).sum::<usize>() <= f.payload, "{}", f.name);
        }
        assert_eq!(file("cal_vertical.hex").spare(), 0);
        assert_eq!(file("cal_adc.hex").spare(), 1936 - 0x5d0, "fine-gain banks end at 0x5d0");
        assert_eq!(FILES.iter().filter(|f| f.spare() != 0).count(), 1);
        assert_eq!(FILES.iter().filter(|f| f.required).count(), 6);
    }

    // Break it catches: a good file refused, a file of another size taken, trailing bytes refused (the stock system
    // takes them).
    #[test]
    fn a_good_file_passes_with_its_trailing_bytes_counted() {
        for f in &FILES {
            let d = synthetic(f);
            let c = check(f, &d).unwrap_or_else(|e| panic!("{}: {}", f.name, e));
            assert_eq!((c.payload.len(), c.trailing), (f.payload, 0));
        }
        let mut d = synthetic(file("cal_la.hex"));
        d.extend([0; 3]);
        assert_eq!(check(file("cal_la.hex"), &d).map(|c| c.trailing), Ok(3));
        assert_eq!(
            check(file("cal_lsb.hex"), &synthetic(file("cal_la.hex"))).err(),
            Some(Error::Short { size: 36, need: 220 })
        );
    }

    // Break it catches: a CRC not checked, the header CRC taken for the payload's, a short file read past its end.
    #[test]
    fn a_bad_crc_a_short_file_and_a_wrong_header_are_refused() {
        let f = file("cal_afe_zero.hex");
        let good = synthetic(f);
        let mut bad = good.clone();
        bad[PREFIX + 100] ^= 1;
        assert_eq!(check(f, &bad).err(), Some(Error::PayloadCrc));
        let mut bad = good.clone();
        bad[12] ^= 1; // the time in the header
        assert_eq!(check(f, &bad).err(), Some(Error::HeaderCrc));
        assert_eq!(check(f, &good[..good.len() - 1]).err(), Some(Error::Short { size: 587, need: 588 }));
        assert_eq!(check(f, &good[..10]).err(), Some(Error::Short { size: 10, need: 588 }));
        let mut bad = good.clone();
        bad[4] = 0x18; // header length 24
        assert_eq!(check(f, &bad).err(), Some(Error::Header));
        // a good stream of 600 bytes where 560 are expected: the declared length is wrong for this file
        let longer = build(&[0u8; 600], (2026, 12, 6, 12, 0, 0));
        assert_eq!(check(f, &longer).err(), Some(Error::Length { declared: 600 }));
    }

    // Break it catches: the 800 MHz model's 1 MOhm demotion to 14 lost (bank 4 instead of 3), the grid's first key at
    // or above the request missed by one, a 50 Ohm setting in a 1 MOhm bank, the small-scale selectors.
    #[test]
    fn the_ch4_record_at_50_mv_is_bank_3_index_430() {
        let s = select(17, false, 3, 50_000_000).unwrap();
        assert_eq!(s, Selection { selector: 14, bank: 3, channel: 3, slot: 430, key_nv: 50_000_000 });
        assert_eq!(select(17, false, 3, 100_000_000).map(|s| (s.bank, s.slot)), Some((3, 480)));
        assert_eq!(select(17, true, 3, 50_000_000).map(|s| (s.selector, s.bank)), Some((17, 9)));
        assert_eq!(select(12, false, 0, 50_000_000).map(|s| s.bank), Some(2));
        assert_eq!(select(14, false, 0, 49_990_000).map(|s| (s.slot, s.key_nv)), Some((430, 50_000_000)));
        assert_eq!(select(17, false, 0, 200_000).map(|s| (s.selector, s.bank)), Some((2, 0)));
        assert_eq!(select(17, true, 0, 500_000).map(|s| (s.selector, s.bank)), Some((10, 6)));
        assert_eq!(select(17, false, 0, 10_000_000_001), None);
        assert_eq!(select(17, false, 4, 50_000_000), None);
        assert_eq!(model_selector(800), Some(17));
        assert_eq!(model_selector(100), None);
        assert_eq!(vertical_offset(3, 3, 430), Some(3 * 0x2bce0 + 3 * 0xaf38 + 430 * 0x38));
        assert_eq!(vertical_offset(9, 3, 800).map(|o| o + RECORD), Some(file("cal_vertical.hex").payload));
        assert_eq!(vertical_offset(10, 0, 0), None);
    }

    #[test]
    fn the_selected_record_and_coefficient_are_read_where_the_layout_puts_them() {
        let mut v = vec![0u8; file("cal_vertical.hex").payload];
        let s = select(17, false, 3, 50_000_000).unwrap();
        let o = vertical_offset(s.bank, s.channel, s.slot).unwrap();
        v[o..o + 8].copy_from_slice(&50_000_000i64.to_le_bytes());
        v[o + 8..o + 12].copy_from_slice(&1i32.to_le_bytes());
        v[o + 0x30..o + 0x34].copy_from_slice(&(-5i32).to_le_bytes());
        let r = record(&v, &s).unwrap();
        assert_eq!((r.key, r.g[0], r.zero), (50_000_000, 1, -5));
        let mut l = vec![0u8; 192];
        l[3 * 32 + 8..3 * 32 + 16].copy_from_slice(&0.5f64.to_le_bytes());
        l[0x80 + 3 * 16..0x80 + 3 * 16 + 8].copy_from_slice(&0.25f64.to_le_bytes());
        assert_eq!(lsb(&l, false, 3, 1), Some(0.5));
        assert_eq!(lsb(&l, true, 3, 0), Some(0.25));
        assert_eq!(lsb(&l, true, 3, 2), None);
        assert_eq!(lsb(&l, false, 4, 0), None);
    }
}
