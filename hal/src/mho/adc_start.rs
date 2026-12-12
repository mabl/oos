// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The ADCs' start (protocols/mho-acquisition.md, section 1.3): OOS's own bootstrap of both ADCs, its tail, the
//! processing bootstrap and the DDR readiness test, the mode-0 corrections from the unit's `cal_adc.hex`, the
//! SYNC-delay scan, the data-line training and its taps, the core alignment, the QADC handshake, data mode 4 and the
//! second core alignment, in the order the stock start makes them. The pure parts and the sequence over an `Io`; `oos-fpgad bringup --until adc-start` runs it, only when an
//! owner starts it by hand. Nothing here arms an acquisition.
//!
//! **The bootstrap is OOS's own source.** Its 110 words go to the ADCs in the stock start's order, raw (on the wire
//! exactly as the stock start writes them, without the `invert` mask), each composed of fields (`BOOTSTRAP`) with the
//! meaning known for them, or none: a word or field the start needs and nothing explains is written at the stock
//! value, as the owner decided (gap G-ACQ-1; `Class::Stock`), and the OTP control group 0x5f to 0x65 exactly as the
//! stock start writes it, with the **assumed** bit roles of the ADCs' OTP and fuse registers as its meaning (the
//! owner's rule, G-ACQ-11; `Class::Otp`). The safety rules of that group hold for every bridge transfer of this module:
//! no write to 0x5f to 0x65 other than the bootstrap's ten, never 0x64 bits 13 or 14, 0x5f bit 12 or 0x60 bits 4 or 12
//! set, never a read of 0x5f to 0x65 (`check_write`, `check_read`, tested; `acq::adc_write` and `acq::adc_read` refuse
//! the group for every other caller).
//!
//! **What OOS adds** (stop where the stock start carries on): a cal_adc.hex that fails its checks or holds
//! a field outside its range stops the step before the first ADC write; DDR that does not read ready (0x1008
//! bit 29) within the stock test's 201 reads stops it, where stock selects block RAM; a bridge read without its valid
//! bit stops at once; a SYNC scan without an edge, a data-line training without a reference or with a group that fails, and
//! a QADC that is not done in 2 s stop the step, where the stock start ignores each. After the taps OOS checks every
//! line at its applied tap with the scan's own test (`line_check`, which stock does not make: only writes the scan makes,
//! then data mode 4 again), and a line that fails stops the step before the core alignment; on request it repeats that
//! check for a time and counts the failed judgements per line (`run_with`, `LineCheckCount`). No step writes anything
//! to clean up after a failure: the owner powers the unit off.
//!
//! **Verified on the unit** (an MHO984, hardware code 3, warm starts; the repeated line check has not run). The
//! sequence is the one the stock start makes.

use super::acq;
use super::bringup as b;
use super::bus::Bus;
use super::datalines::{self as dl, GROUP, LINES, TAPS};
pub use super::datalines::{line_check_count_lines, LineCheckCount, LINE_CHECK_LIMIT_US};

/// The ADCs, unit 0 first; the stock start writes every word to unit 0, then unit 1.
pub const UNITS: usize = 2;
/// Cores per ADC; core k has the registers 0x10 + 8k to 0x17 + 8k.
pub const CORES: usize = 8;

/// How OOS's source comes by a field's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A value with a known meaning (a data mode, an enable off, a mux code, a code kept 0).
    Named,
    /// A named field at the stock bootstrap's value, which a later step of this start writes again (core offsets and
    /// gains, sample clocks, clock delay and reference by the mode-0 corrections, the SYNC delay by its scan, the
    /// selector by the tail); until then the field holds that value, a stock value without a meaning of its own
    /// (G-ACQ-1).
    Replaced,
    /// The stock value of a word or field nothing explains: the owner's rule, gap G-ACQ-1.
    Stock,
    /// The OTP control group 0x5f to 0x65, exactly as the stock start writes it, the **assumed** bit roles of the OTP
    /// and fuse registers as the meaning: the owner's rule, gap G-ACQ-11.
    Otp,
    /// A value the stock start writes differently per ADC, meaning unknown (register 0 bit 3, register 9 bits 14:12),
    /// or bits it clears (register 8 bits 3:0): G-ACQ-1.
    Code,
}

impl Class {
    /// The gap entry of the build (docs/mainline-gaps.md) that records the class, None when nothing is given up.
    pub fn gap(self) -> Option<&'static str> {
        match self {
            Class::Named => None,
            Class::Replaced | Class::Stock | Class::Code => Some("G-ACQ-1"),
            Class::Otp => Some("G-ACQ-11"),
        }
    }
}

/// A field of an ADC register: bits `hi` to `lo`, the value OOS writes there, its class and what it is. The value is
/// in the register's logical frame: the wire word with `invert`'s bits inverted.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub hi: u8,
    pub lo: u8,
    pub value: u16,
    pub class: Class,
    pub meaning: &'static str,
}

impl Field {
    /// The field's bits in its register.
    pub fn mask(&self) -> u16 {
        (((1u32 << (self.hi - self.lo + 1)) - 1) << self.lo) as u16
    }
    /// The field's value in place.
    pub fn bits(&self) -> u16 {
        self.value << self.lo & self.mask()
    }
}

const fn f(hi: u8, lo: u8, value: u16, class: Class, meaning: &'static str) -> Field {
    Field { hi, lo, value, class, meaning }
}

/// The bits that are inverted between a register's logical word and its wire word (an XOR mask), for the registers
/// whose named fields the mask touches: the sample-clock codes (0x04, 0x05), the reference and selector of 0x09, the
/// data mode's 0x0d, the input mux (0x54, 0x55) and the OTP controls 0x60 and 0x63. Every other register OOS describes
/// in the wire frame (0 here): it uses no logical word there.
pub fn invert(reg: u8) -> u16 {
    match reg {
        0x04 | 0x05 => 0x8080,
        0x09 => 0x2720,
        0x0d => 0x3000,
        0x54 => 0x1041,
        0x55 => 0x0004,
        0x60 => 0x0805,
        0x63 => 0x0c00,
        _ => 0,
    }
}

/// One write of the bootstrap: the register and the fields its word is composed of (every bit in one field).
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub reg: u8,
    pub fields: &'static [Field],
}

impl Entry {
    /// The word in the register's logical frame.
    pub fn logical(&self) -> u16 {
        self.fields.iter().fold(0, |w, x| w | x.bits())
    }
    /// The word on the wire: the logical word with `invert`'s bits inverted.
    pub fn wire(&self) -> u16 {
        self.logical() ^ invert(self.reg)
    }
}

use Class::{Code, Named, Otp, Replaced, Stock};

/// The registers of the OTP control group (`acq::OTP_REGS`, the ADCs' OTP and fuse registers). The bootstrap
/// writes each as stock does (`OTP_WIRE`); nothing else in OOS writes or reads them.
pub const OTP_REGS: std::ops::RangeInclusive<u8> = (*acq::OTP_REGS.start() as u8)..=(*acq::OTP_REGS.end() as u8);

/// The bootstrap's ten words to the OTP control group as stock writes them on the wire, by their index in
/// `BOOTSTRAP`: (index, register, wire word). Written down apart from the fields that compose them, so that a field
/// changed by mistake does not change what goes to the group: `check_write` lets a word into the group only when it is
/// this one at this index, and the composed words are tested against these.
pub const OTP_WIRE: [(usize, u8, u16); 10] = [
    (0, 0x63, 0x0000),
    (1, 0x60, 0x0c08),
    (2, 0x5f, 0x0800),
    (100, 0x5f, 0x0800),
    (101, 0x60, 0x0008),
    (102, 0x61, 0x0000),
    (103, 0x62, 0x0000),
    (104, 0x63, 0x0000),
    (105, 0x64, 0x0000),
    (106, 0x65, 0x0000),
];

const NO_FIELD: &str = "no field known; stock value";
const fn zero(meaning: &'static str) -> [Field; 1] {
    [f(15, 0, 0, Stock, meaning)]
}
const W0: [Field; 1] = zero(NO_FIELD);
const FUSE_IMAGE: &str = "no field known; stock value (assumed part of the fuse image)";

const OTP63: [Field; 4] = [
    f(9, 0, 0, Otp, "the OTP address field (assumed; whole word); 0, no OTP access follows"),
    f(11, 10, 0b11, Otp, "set, as the stock start writes them; carried, meaning unknown"),
    f(12, 12, 0, Otp, "clear, as the stock start writes it"),
    f(15, 13, 0, Otp, "no role known; clear"),
];
const fn otp60(code: u16, code_meaning: &'static str) -> [Field; 8] {
    [
        f(1, 0, 1, Otp, "access mode 1 (assumed: the mode of both an OTP read and a program)"),
        f(
            2,
            2,
            1,
            Otp,
            "start-strobe candidate, set as the stock start writes it; written first at power-up a candidate start \
             edge, effect unknown",
        ),
        f(3, 3, 1, Otp, "set, as the stock start writes it"),
        f(4, 4, 0, Otp, "read-select candidate: never set (G-ACQ-11)"),
        f(5, 5, 0, Otp, "read set-up bit: clear"),
        f(7, 6, 0, Otp, "no role known; clear"),
        f(11, 8, code, Otp, code_meaning),
        f(15, 12, 0, Otp, "bit 12 a read-select candidate, never set (G-ACQ-11); bits 15:13 no role known"),
    ]
}
const OTP60_FIRST: [Field; 8] = otp60(0b0100, "an operating code with no known role: carried, meaning unknown");
const OTP60_SECOND: [Field; 8] =
    otp60(0b1000, "the operating code of the stock start's second write: carried, meaning unknown");
const OTP5F: [Field; 5] = [
    f(8, 0, 0, Otp, "no role known; clear"),
    f(10, 9, 0, Otp, "clear, as the stock start writes them"),
    f(11, 11, 1, Otp, "the fuse register type (assumed); set"),
    f(12, 12, 0, Otp, "fuse-commit strobe candidate: never set (G-ACQ-11)"),
    f(15, 13, 0, Otp, "no role known; clear"),
];
const OTP61: [Field; 1] = [f(
    15,
    0,
    0,
    Otp,
    "the OTP result register (assumed read only): written 0 as stock writes it at every start, never read \
     (G-ACQ-11)",
)];
const OTP62: [Field; 1] = [f(15, 0, 0, Otp, "no role known: carried, meaning unknown")];
const OTP64: [Field; 4] = [
    f(8, 0, 0, Otp, "the OTP program data field (assumed): 0"),
    f(12, 9, 0, Otp, "no role known; clear"),
    f(14, 13, 0, Otp, "bit 13 the program-enable candidate, bit 14 the data-load candidate: never set (G-ACQ-11)"),
    f(15, 15, 0, Otp, "no role known; clear"),
];
const OTP65: [Field; 3] = [
    f(0, 0, 0, Otp, "post-program state bit (assumed): clear, as the stock start writes it"),
    f(2, 1, 0, Otp, "set-up bits: clear"),
    f(15, 3, 0, Otp, "no role known; clear"),
];

const REG0_FIRST: [Field; 1] =
    zero("no field known; stock value (assumed: stock changes bits 7:6 only outside its start)");
const REG0_SECOND: [Field; 2] = [
    f(3, 0, 0b0101, Stock, "no field known; stock value (the tail writes the per-ADC word)"),
    f(15, 4, 0, Stock, NO_FIELD),
];
const REG1: [Field; 3] = [
    f(9, 0, 0, Replaced, "clock delay, fine code; the mode-0 corrections write cal_adc.hex's"),
    f(12, 10, 0, Replaced, "clock delay, coarse code; the mode-0 corrections write cal_adc.hex's"),
    f(15, 13, 0, Stock, "kept by the stock system's clock-delay writes; stock value"),
];
const fn sample_clock(low: &'static str, high: &'static str) -> [Field; 2] {
    [f(7, 0, 128, Replaced, low), f(15, 8, 128, Replaced, high)]
}
const REG4: [Field; 2] = sample_clock(
    "sample-clock code A: 128, the code the stock delay calibration starts each code from; the mode-0 corrections \
     write cal_adc.hex's",
    "sample-clock code B: 128, as code A",
);
const REG5: [Field; 2] = sample_clock("sample-clock code C: 128, as code A", "sample-clock code D: 128, as code A");
const REG6: [Field; 3] = [
    f(7, 0, 0xc3, Stock, "no field known; stock value (the SYNC-delay scan keeps these bits)"),
    f(10, 8, 6, Replaced, "SYNC delay code; the SYNC-delay scan writes its own"),
    f(15, 11, 0, Stock, NO_FIELD),
];
const REG7: [Field; 1] = zero("no field known; stock value (bit 1 is the SYNC-delay scan's feedback, read)");
const REG8: [Field; 1] = [f(15, 0, 0x000b, Stock, "no field known; stock value (the tail clears bits 3:0)")];
const REG9: [Field; 6] = [
    f(5, 0, 33, Replaced, "reference code; the mode-0 corrections write cal_adc.hex's"),
    f(7, 6, 0, Stock, NO_FIELD),
    f(10, 8, 7, Stock, "no field known; stock value (reads back otherwise on a running unit)"),
    f(11, 11, 0, Stock, NO_FIELD),
    f(14, 12, 6, Replaced, "the selector field the tail writes per ADC (5 and 4, meaning unknown)"),
    f(15, 15, 0, Stock, NO_FIELD),
];
const REG0A: [Field; 1] = [f(15, 0, 0x00f8, Stock, FUSE_IMAGE)];
const REG0C: [Field; 1] = [f(15, 0, 0x3fff, Stock, NO_FIELD)];
const fn data_mode(code: u16, meaning: &'static str) -> [Field; 6] {
    [
        f(4, 0, 0x0f, Stock, "set by every stock data-mode write; purpose unknown, stock value"),
        f(7, 5, 0, Stock, "kept by the stock data-mode writes; stock value"),
        f(11, 8, code, Named, meaning),
        f(12, 12, 0, Stock, "carried by the stock data-mode writes (it goes out inverted); stock value"),
        f(14, 13, 0b11, Stock, "set by every stock data-mode write; purpose unknown, stock value"),
        f(15, 15, 0, Stock, "kept by the stock data-mode writes; stock value"),
    ]
}
const MODE1: [Field; 6] =
    data_mode(0b0001, "data mode 1 (bits 9:8 = 1, 11:10 = 0, as the stock system writes it); no other stock use known");
const MODE4: [Field; 6] =
    data_mode(0b0010, "data mode 4, the mode of normal data (bits 9:8 = 2, 11:10 = 0, as the stock system writes it)");
const REG0E: [Field; 1] = [f(15, 0, 0x00f8, Stock, FUSE_IMAGE)];
const REG0F_FIRST: [Field; 1] = [f(
    15,
    0,
    0x0800,
    Stock,
    "no field known; stock value (assumed to hold a power code, an output level and an LVDS code, which the \
     stock system never changes)",
)];
const REG0F_SECOND: [Field; 1] = zero("no field known; stock value (written a second time, as stock does)");
const CORE10: [Field; 1] = [f(15, 0, 0x0204, Stock, "per-core register without a known field; stock value")];
const CORE11: [Field; 1] = [f(15, 0, 0x0403, Stock, "per-core register without a known field; stock value")];
const CORE12: [Field; 1] = zero("per-core register without a known field; stock value");
const CORE13: [Field; 3] = [
    f(13, 0, 0, Stock, "the rest of the stock QITRIM word goes out 0; stock value"),
    f(14, 14, 0, Named, "QADC enable (QITRIM) off; the QADC handshake sets and clears it"),
    f(15, 15, 0, Stock, "the rest of the stock QITRIM word goes out 0; stock value"),
];
const fn core14(offset: u16) -> [Field; 2] {
    [
        f(10, 0, offset, Replaced, "core offset; the mode-0 corrections write cal_adc.hex's"),
        f(15, 11, 0, Stock, "kept by the stock core-offset writes; stock value"),
    ]
}
const fn core15(gain: u16) -> [Field; 3] {
    [
        f(6, 0, gain, Replaced, "core gain; the mode-0 corrections write cal_adc.hex's"),
        f(7, 7, 0, Stock, "kept by the stock core-gain writes; stock value"),
        f(15, 8, 0, Named, "core delay 0, as the stock core-gain writes keep it"),
    ]
}
const CORE16: [Field; 5] = [
    f(1, 0, 0, Stock, NO_FIELD),
    f(5, 2, 0b0001, Stock, NO_FIELD),
    f(6, 6, 0, Stock, "the bit QADC polls as done (a status); written 0, stock value"),
    f(14, 7, 0, Stock, NO_FIELD),
    f(15, 15, 0, Named, "output code 0 (the output-code field), as the data-line training sets it"),
];
const CORE17: [Field; 1] =
    zero("per-core register without a known field; stock value (0x37 settles on ADC 0 at power-up, G-ACQ-13)");
const REG50: [Field; 1] = [f(15, 0, 0x0010, Stock, FUSE_IMAGE)];
const REG51: [Field; 1] = [f(15, 0, 0x0010, Stock, NO_FIELD)];
const MUX54: [Field; 1] = [f(
    15,
    0,
    0x1084,
    Named,
    "input mux code of ADC channel mode 3 (CH4 on both ADCs), as the stock system writes it for one input",
)];
const MUX55: [Field; 1] = [f(15, 0, 0x0002, Named, "input mux code of ADC channel mode 3 (CH4), as 0x54")];
const REG56: [Field; 1] = [f(15, 0, 0x0007, Stock, FUSE_IMAGE)];
const REG57: [Field; 1] = [f(15, 0, 0x0080, Stock, NO_FIELD)];
const REG5B: [Field; 1] = [f(15, 0, 0x07de, Stock, NO_FIELD)];
const REG6E: [Field; 1] = zero("no field known; stock value (reads live afterwards, G-ACQ-13)");

const fn e(reg: u8, fields: &'static [Field]) -> Entry {
    Entry { reg, fields }
}

/// The core offsets the stock bootstrap writes before the mode-0 corrections replace them, core 0 first.
const OFFSETS: [u16; CORES] = [0x061, 0x0aa, 0x094, 0x0aa, 0x062, 0x0ac, 0x0bd, 0x0ca];
/// The core gains likewise.
const GAINS: [u16; CORES] = [0x00, 0x58, 0x69, 0x6e, 0x7e, 0x4d, 0x5c, 0x4b];
const C14: [[Field; 2]; CORES] = [
    core14(OFFSETS[0]),
    core14(OFFSETS[1]),
    core14(OFFSETS[2]),
    core14(OFFSETS[3]),
    core14(OFFSETS[4]),
    core14(OFFSETS[5]),
    core14(OFFSETS[6]),
    core14(OFFSETS[7]),
];
const C15: [[Field; 3]; CORES] = [
    core15(GAINS[0]),
    core15(GAINS[1]),
    core15(GAINS[2]),
    core15(GAINS[3]),
    core15(GAINS[4]),
    core15(GAINS[5]),
    core15(GAINS[6]),
    core15(GAINS[7]),
];

macro_rules! core {
    ($k:expr) => {
        [
            e(0x10 + 8 * $k, &CORE10),
            e(0x11 + 8 * $k, &CORE11),
            e(0x12 + 8 * $k, &CORE12),
            e(0x13 + 8 * $k, &CORE13),
            e(0x14 + 8 * $k, &C14[$k as usize]),
            e(0x15 + 8 * $k, &C15[$k as usize]),
            e(0x16 + 8 * $k, &CORE16),
            e(0x17 + 8 * $k, &CORE17),
        ]
    };
}

const fn cat<const N: usize>(head: [Entry; 24], cores: [[Entry; 8]; CORES], tail: [Entry; 22]) -> [Entry; N] {
    let mut out = [e(0, &W0); N];
    let mut i = 0;
    while i < 24 {
        out[i] = head[i];
        i += 1;
    }
    let mut k = 0;
    while k < CORES {
        let mut j = 0;
        while j < 8 {
            out[24 + 8 * k + j] = cores[k][j];
            j += 1;
        }
        k += 1;
    }
    let mut t = 0;
    while t < 22 {
        out[88 + t] = tail[t];
        t += 1;
    }
    out
}

/// OOS's bootstrap of both ADCs, in the stock start's order: an eight-write prologue (0x63, 0x60, 0x5f, 0x00, 0x0a,
/// 0x0e, 0x0f, 0x0d), then a sweep up from register 0 to 0x6e that skips 0x5a, 0x5c, 0x5d and 0x68 to 0x6d: 110 writes
/// to 102 registers, each written raw to unit 0, then unit 1, before the next. Every word is composed of its fields
/// here; the 110 words are the ones the stock start writes.
pub const BOOTSTRAP: [Entry; 110] = cat(
    [
        e(0x63, &OTP63),
        e(0x60, &OTP60_FIRST),
        e(0x5f, &OTP5F),
        e(0x00, &REG0_FIRST),
        e(0x0a, &REG0A),
        e(0x0e, &REG0E),
        e(0x0f, &REG0F_FIRST),
        e(0x0d, &MODE1),
        e(0x00, &REG0_SECOND),
        e(0x01, &REG1),
        e(0x02, &W0),
        e(0x03, &W0),
        e(0x04, &REG4),
        e(0x05, &REG5),
        e(0x06, &REG6),
        e(0x07, &REG7),
        e(0x08, &REG8),
        e(0x09, &REG9),
        e(0x0a, &REG0A),
        e(0x0b, &W0),
        e(0x0c, &REG0C),
        e(0x0d, &MODE4),
        e(0x0e, &REG0E),
        e(0x0f, &REG0F_SECOND),
    ],
    [core!(0), core!(1), core!(2), core!(3), core!(4), core!(5), core!(6), core!(7)],
    [
        e(0x50, &REG50),
        e(0x51, &REG51),
        e(0x52, &REG51),
        e(0x53, &REG51),
        e(0x54, &MUX54),
        e(0x55, &MUX55),
        e(0x56, &REG56),
        e(0x57, &REG57),
        e(0x58, &W0),
        e(0x59, &W0),
        e(0x5b, &REG5B),
        e(0x5e, &W0),
        e(0x5f, &OTP5F),
        e(0x60, &OTP60_SECOND),
        e(0x61, &OTP61),
        e(0x62, &OTP62),
        e(0x63, &OTP63),
        e(0x64, &OTP64),
        e(0x65, &OTP65),
        e(0x66, &W0),
        e(0x67, &W0),
        e(0x6e, &REG6E),
    ],
);

/// The bootstrap's tail, after the 110 words, per ADC: register 0 raw, then register 9, then register 8 (each to unit
/// 0, then unit 1). Register 9 is the stock logical word with its selector field set per ADC; register 8 is the
/// bootstrap's word with bits 3:0 cleared, as the stock start makes them.
pub const TAIL: [[Entry; 3]; UNITS] = [
    [e(0x00, &TAIL0[0]), e(0x09, &TAIL9[0]), e(0x08, &TAIL8)],
    [e(0x00, &TAIL0[1]), e(0x09, &TAIL9[1]), e(0x08, &TAIL8)],
];
const TAIL0: [[Field; 3]; UNITS] = [tail0(1), tail0(0)];
const fn tail0(bit3: u16) -> [Field; 3] {
    [
        f(2, 0, 0b101, Stock, "no field known; stock value, the same in both ADCs' word"),
        f(3, 3, bit3, Code, "set for ADC 0 and clear for ADC 1 by the stock start; meaning unknown"),
        f(15, 4, 0, Stock, NO_FIELD),
    ]
}
const TAIL9: [[Field; 6]; UNITS] = [tail9(5), tail9(4)];
const fn tail9(selector: u16) -> [Field; 6] {
    [
        f(5, 0, 33, Replaced, "reference code; the mode-0 corrections write cal_adc.hex's"),
        f(7, 6, 0, Stock, NO_FIELD),
        f(10, 8, 7, Stock, "no field known; stock value (reads back otherwise on a running unit)"),
        f(11, 11, 0, Stock, NO_FIELD),
        f(
            14,
            12,
            selector,
            Code,
            "selector code, 5 for ADC 0 and 4 for ADC 1, as the stock start writes it; meaning unknown",
        ),
        f(15, 15, 0, Stock, NO_FIELD),
    ]
}
const TAIL8: [Field; 2] = [
    f(3, 0, 0, Code, "cleared by the stock start"),
    f(15, 4, 0, Stock, "no field known; stock value (the bootstrap's word without bits 3:0)"),
];

/// The starting words (logical) of the two sample-clock registers from which the stock mode-0 corrections' first
/// writes keep a byte: they are not the bootstrap's words (128 in every code). Register 4: codes A 0
/// and B 128; register 5: codes C and D 0. Only the code D byte of the first register-5 write reaches the wire before it
/// is replaced; stock value (G-ACQ-1).
pub const SAMPLE_CLOCK_SEEDS: [(u8, u16); 2] = [(0x04, 0x8000), (0x05, 0x0000)];

/// The bucket a bootstrap entry counts in for the report: OTP control (`Class::Otp`), stock value (a field of
/// `Class::Stock` or `Class::Code` with bits set), stock value 0 (only fields of those classes, all 0), or named
/// fields (every bit set lies in a field of `Class::Named` or `Class::Replaced`, the rest 0). A count of buckets, not
/// of explained values: a replaced field's value is stock's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    Named,
    StockValue,
    StockZero,
    Otp,
}

/// How `entry` counts (`Count`).
pub fn count(entry: &Entry) -> Count {
    let unexplained = |c: Class| matches!(c, Stock | Code);
    if entry.fields.iter().any(|x| x.class == Otp) {
        Count::Otp
    } else if entry.fields.iter().any(|x| unexplained(x.class) && x.bits() != 0) {
        Count::StockValue
    } else if entry.fields.iter().all(|x| unexplained(x.class)) {
        Count::StockZero
    } else {
        Count::Named
    }
}

/// The bootstrap's counts for the log: named, stock value, stock value 0, OTP control.
pub fn counts() -> [usize; 4] {
    let n = |c: Count| BOOTSTRAP.iter().filter(|x| count(x) == c).count();
    [n(Count::Named), n(Count::StockValue), n(Count::StockZero), n(Count::Otp)]
}

/// Whether a write of `wire` to register `reg` keeps the OTP group's rules: a register of `OTP_REGS` only as the
/// bootstrap's word `at` (its index in `BOOTSTRAP`) and only with stock's word there (`OTP_WIRE`), and never with 0x64
/// bit 13 or 14, 0x5f bit 12 or 0x60 bit 4 or 12 set (wire bits; `invert` does not invert those).
pub fn check_write(reg: u8, wire: u16, at: Option<usize>) -> Result<(), String> {
    if OTP_REGS.contains(&reg) && !at.is_some_and(|i| OTP_WIRE.contains(&(i, reg, wire))) {
        return Err(format!(
            "register {:#04x} is in the OTP control group: written only by the bootstrap, with stock's word at its place",
            reg
        ));
    }
    let forbidden = match reg {
        0x64 => 1 << 13 | 1 << 14,
        0x5f => 1 << 12,
        0x60 => 1 << 4 | 1 << 12,
        _ => 0,
    };
    if wire & forbidden != 0 {
        return Err(format!("a write to register {:#04x} would set a bit the OTP rules forbid", reg));
    }
    Ok(())
}

/// Whether register `reg` may be read: never one of `OTP_REGS`.
pub fn check_read(reg: u8) -> Result<(), String> {
    if OTP_REGS.contains(&reg) {
        Err(format!("register {:#04x} is in the OTP control group: never read", reg))
    } else {
        Ok(())
    }
}

/// The mode-0 fields of `cal_adc.hex` the start applies: payload offsets
/// 0x000, 0x020, 0x040, 0x050, 0x200, 0x4d0. Core arrays by `8 * unit + core`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode0 {
    pub offsets: [i16; 16],
    pub gains: [i16; 16],
    /// Sample-clock codes in the file's order A, C, B, D, unit 0 then unit 1.
    pub clocks: [i16; 8],
    pub refs: [i16; 2],
    /// Clock delay: fine 0, coarse 0, fine 1, coarse 1.
    pub delay: [i16; 4],
    pub fine_gain: [u32; 16],
}

mod calibration;
pub(crate) use calibration::apply_single_mode_with_stray;
pub(crate) mod stray;
pub use calibration::{
    apply_pair, apply_quad_mode, apply_single_mode, mode0, mode_fields, pair_fields, quad_fields, PairMode, QuadMode,
    SingleMode,
};

struct LogicalWord(u16);
struct WireWord(u16);

impl LogicalWord {
    fn on_wire(self, register: u8) -> WireWord {
        WireWord(self.0 ^ invert(register))
    }
}

/// What the mode-3 application did: its bridge writes and reads, its FPGA writes, and the clock-delay read-back per
/// unit (diagnostic only, as in the start).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode3 {
    pub adc_writes: usize,
    pub adc_reads: usize,
    pub fpga_writes: usize,
    pub clock_delay: [Option<u16>; UNITS],
}

fn apply_channel_mode(
    io: &mut impl Io,
    shadows: &mut Shadows,
    fpga: &mut Fpga,
    mux: [[u16; 2]; UNITS],
    mode: usize,
    m: &Mode0,
    stray: Option<&stray::SingleStray<'_>>,
) -> Result<Mode3, String> {
    for c in 0..CORES {
        let (g, o) = (0x15 + 8 * c, 0x14 + 8 * c);
        if (shadows.logical[0][g] ^ shadows.logical[1][g]) & 0xff80 != 0
            || (shadows.logical[0][o] ^ shadows.logical[1][o]) & 0xf800 != 0
        {
            return Err(format!(
                "ADC channel mode {}: the two ADCs' kept bits of core {} differ; nothing written",
                mode, c
            ));
        }
    }
    let mut st = Start {
        io,
        s: shadows.clone(),
        select: fpga.select,
        align: fpga.align,
        adjust: fpga.adjust,
        s1000: fpga.s1000,
        s1010: fpga.s1010,
        s105c: fpga.s105c,
        s4004: fpga.s4004,
        r: blank_report(),
    };
    let res = (|| {
        for (u, words) in mux.into_iter().enumerate() {
            for (reg, word) in [0x54, 0x55].into_iter().zip(words) {
                st.logical(u, reg, word)?;
            }
        }
        st.corrections(m, mode, stray)
    })();
    // A partial application is fatal to the caller, not a new applied mode.
    res.map_err(|e| format!("ADC channel mode {}: {}", mode, e))?;
    *shadows = st.s.clone();
    *fpga = Fpga {
        s1000: st.s1000,
        s1010: st.s1010,
        select: st.select,
        align: st.align,
        s105c: st.s105c,
        adjust: st.adjust,
        s4004: st.s4004,
    };
    Ok(Mode3 {
        adc_writes: st.r.adc_writes,
        adc_reads: st.r.adc_reads,
        fpga_writes: st.r.fpga_writes,
        clock_delay: st.r.clock_delay,
    })
}

/// What the start drives: the FPGA's registers (the ADC bridge among them, `Bus`), waits and a monotonic clock.
pub trait Io: Bus {
    fn sleep_us(&mut self, us: u64);
    /// Microseconds on a monotonic clock.
    fn now_us(&mut self) -> u64;
}

/// FPGA registers of the start (the ADC bridge, the training and the DDR) beside those of `datalines` (0x1014 its
/// `SELECT`, 0x1018 `DELAY`, the line feedback `CHECK`, the alignment observation `PREAMBLE`) and `settings::ALIGN`:
/// the reset and synchronization word, the fine gains, the per-core adjustment control.
pub const SYNC: u32 = 0x1000;
pub const FINE_GAIN: u32 = 0x1058;
pub const ADJUST: u32 = 0x1574;

/// 0x1000 bit 1: the ADCs' synchronization, written 0, 1, 0 with 200 µs after the first and second write. Every other
/// bit comes from the start's one 0x1000 shadow, which the processing bootstrap's resets and the
/// DDR-skip branch leave 0 here, as stock's word is at this point of its start.
const SYNC_BIT: u32 = 1 << 1;
const SYNC_WAIT_US: u64 = 200;
/// 0x1014 as the processing bootstrap leaves it before the training: bit 0 forced high and the four lane bit-range
/// flags [23:20] set by its bit-range programming (all four channels' flags 1 at the start); every other field 0.
pub const SELECT_START: u32 = BIT_RANGE;
/// 0x1574 bit 0: the offset bypass the mode-0 corrections set below 500 MSa/s (the start's prepared rate is 0), then
/// 20 ms.
pub const OFFSET_BYPASS: u32 = 1;
pub const BYPASS_WAIT_US: u64 = 20_000;

/// At ≤500 MSa/s stock clears bypass for grouped inputs without writing correction slots or
/// waiting (G-ACQ-25). A single sets bypass and waits. Neither changes bits 4 or 8.
pub fn stray_low_rate(io: &mut impl Io, adjust: &mut u32, grouped: bool) {
    *adjust = if grouped { *adjust & !OFFSET_BYPASS } else { *adjust | OFFSET_BYPASS };
    io.wr(ADJUST, *adjust);
    if !grouped {
        io.sleep_us(BYPASS_WAIT_US);
    }
}

/// 0x1018 (`datalines::DELAY`): bits 31:30 and 11:9 carry no known field, and their value differs between stock
/// writes. OOS writes them as every stock write seen of the same phase has them (the owner's rule for the one place
/// where every such write has 1): 1 in the scan's taps 1 to 31, 0 at its tap 0 and in the application of the taps
/// (G-ACQ-3).
pub const CARRY_SCAN: u32 = 0xc000_0e00;

/// Data mode words (register 0x0d, `datalines::ADC_MODE`, logical): the stock data-mode writes keep `0x90e0` of the
/// register's last word and set the rest; mode 2 is the test pattern, mode 4 the normal data.
const MODE_KEEP: u16 = 0x90e0;
const MODE_2: u16 = 0x650f;
const MODE_4: u16 = 0x620f;
/// The SYNC-delay field of register 6 and the scan's feedback, bit 1 of register 7; the scan waits 20 ms per code.
const SYNC_DELAY: u16 = 0x7 << 8;
const SYNC_FEEDBACK: u16 = 1 << 1;
const SYNC_SCAN_WAIT_US: u64 = 20_000;
/// QADC: enable bit 14 of 0x13 + 8k, done bit 6 of 0x16 + 8k, at most 2 s (as the stock start; OOS counts them on a
/// monotonic clock).
const QADC_ENABLE: u16 = 1 << 14;
const QADC_DONE: u16 = 1 << 6;
pub const QADC_LIMIT_US: u64 = 2_000_000;
/// The output code, bit 15 of 0x16 + 8k.
const OUTPUT_CODE: u16 = 1 << 15;
/// The wait after the second core alignment.
const AFTER_ALIGN_US: u64 = 1000;

/// The processing bootstrap (the stock SPU and SCU initialization after the ADC bootstrap), ten whole-word writes
/// from the start's shadows: 0x1000's acquisition reset (bit 0: 1, 0) and transmit reset (bit 4: 0, 1, 0); the coarse
/// ADC gain 0x105c of the stock sample packer for (mask 1, index 0, code 1) in lane mode 1, the gain byte 85 * 1 in all
/// four bytes; 0x1010's last-transfer control (bit 29: the inverted low bit of the stock request 0); 0x1014's bit 0 and
/// the four lane bit-range flags [23:20] (mask 0xf, the flag bytes 1, 1, 1, 1); the SCU's initialization request
/// (0x4004 bit 31 set, then bits 31 and 2 cleared). No sleep, read or poll, as stock.
pub const RESET: u32 = 1 << 0;
pub const TX_RESET: u32 = 1 << 4;
pub const COARSE_GAIN: u32 = 0x105c;
pub const COARSE_GAIN_CODE1_LANE1: u32 = 0x5555_5555;
pub const TRANSMIT: u32 = 0x1010;
pub const LAST_TRANSFER: u32 = 1 << 29;
/// 0x1014's bit 0 and lane bit-range flags, and the bits the bit-range programming leaves (`(S & 0xff0ffffe) | ...`).
pub const BIT_RANGE: u32 = 1 | 0xf << 20;
pub const BIT_RANGE_KEEP: u32 = 0xff0f_fffe;
pub const SCU_INIT: u32 = 1 << 31;
pub const PLAY_LAST: u32 = 1 << 2;
/// The memory resets A and B (0x1000 bits 2 and 3): the stock DDR-skip branch requests both low in one write.
pub const MEMORY_RESETS: u32 = 3 << 2;

/// The DDR readiness test at start-up: 0x1008 bit 29 read once, then while it reads clear at most 200 more times, each
/// after a 50 ms sleep. Stock selects block RAM (0x1008 bit 31) after the last and goes on; OOS stops.
pub const DDR_STATUS: u32 = 0x1008;
pub const DDR_READY: u32 = 1 << 29;
pub const DDR_RETRIES: usize = 200;
pub const DDR_WAIT_US: u64 = 50_000;
/// The DDR-skip codes the stock start reads and logs, without applying them, because the series-900 configuration sets
/// its DDR-skip flag; then it requests both memory resets low.
pub const SKIP_CODES: [u32; 5] = [0x1498, 0x14a0, 0x14a4, 0x14ac, 0x14b4];

/// The FPGA words the start owns as it leaves them (whole-word shadows: every bit OOS sends is one of these): 0x1000,
/// 0x1010, 0x1014, 0x1020, 0x105c, 0x1574, 0x4004. Later steps of the bring-up continue from them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fpga {
    pub s1000: u32,
    pub s1010: u32,
    pub select: u32,
    pub align: u32,
    pub s105c: u32,
    pub adjust: u32,
    pub s4004: u32,
}

/// What the DDR readiness test saw: the reads of 0x1008 made, the time from the first to the last on the start's
/// clock, and whether the last read had bit 29 set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ddr {
    pub reads: usize,
    pub us: u64,
    pub ready: bool,
}

/// The ADCs' words as the start leaves them: per unit the logical words the later steps edit, and the last wire word
/// written to each register (None: not written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shadows {
    pub logical: [[u16; 0x80]; UNITS],
    pub written: [[Option<u16>; 0x80]; UNITS],
}

/// The reference of the data-line training (stock's search on unit 0's feedback bit 2): the first run of one level
/// bounded by a change on both sides and at least `datalines::MIN_RUN` taps wide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reference {
    pub center: usize,
    pub polarity: bool,
    pub left: usize,
    pub right: usize,
    pub width: usize,
    pub end: usize,
}

/// The data-line feedback of one tap as stock combines it (the training's line judgements): the low halfwords of
/// 0x1024 and 0x1028, the second shifted by 14, added (not ORed), modulo 2^32.
pub fn feedback(r1024: u32, r1028: u32) -> u32 {
    (r1024 & 0xffff).wrapping_add((r1028 & 0xffff) << 14)
}

/// The shared reference search on bit `bit` of the feedback, with start's report vocabulary.
pub fn reference(words: &[u32; TAPS], bit: u32) -> Option<Reference> {
    let r = dl::reference(words, bit as usize)?;
    Some(Reference {
        center: r.centre,
        polarity: r.value,
        left: r.first,
        right: r.last,
        width: r.width,
        end: r.last + 1,
    })
}

impl Reference {
    fn probes(self) -> dl::RefWindow {
        dl::RefWindow {
            centre: self.center,
            value: self.polarity,
            first: self.left,
            last: self.right,
            width: self.width,
        }
    }
}

pub use dl::Window;

/// Pick taps for the 14 lines starting at bit `base` (0 or 14). Err names the first line that fails the probes.
pub fn windows(words: &[u32; TAPS], base: usize, r: &Reference) -> Result<[Window; GROUP], usize> {
    let mut taps = [Window { tap: 0, width: 0 }; GROUP];
    for (i, tap) in taps.iter_mut().enumerate() {
        *tap = dl::select_window(words, base + i, &r.probes()).ok_or(base + i)?;
    }
    Ok(taps)
}

/// The SYNC delays from the scans' feedback (bit 1 of register 7 at codes 0 to 7, per unit): unit 0 the code before its
/// first 1-to-0 change, unit 1 likewise from the code after unit 0's. Err names the unit without an edge.
pub fn sync_delays(seen: &[[bool; 8]; UNITS]) -> Result<[u16; UNITS], usize> {
    let mut out = [0u16; UNITS];
    let mut from = 1;
    for (u, s) in seen.iter().enumerate() {
        let i = (from..8).find(|&i| s[i - 1] && !s[i]).ok_or(u)?;
        out[u] = (i - 1) as u16;
        from = i;
    }
    Ok(out)
}

/// A core alignment's selections per unit: fields 3:0 and 11:8 of the word it wrote to the unit.
pub fn selections(a: &dl::CoreAlign) -> [[u32; 2]; UNITS] {
    a.words.map(|w| [w & 0xf, w >> 8 & 0xf])
}

/// Per unit whether bytes 0 and 2 of its first observation differ (stock warns of a preamble mismatch and goes on).
pub fn mismatch(a: &dl::CoreAlign) -> [bool; UNITS] {
    a.codes.map(|o| o[0] & 0xff != o[0] >> 16 & 0xff)
}

/// What the data-line training saw and chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lines {
    /// Per unit and tap the reads of 0x1024 and 0x1028.
    pub reads: [[(u32, u32); TAPS]; UNITS],
    pub reference: Option<Reference>,
    /// Per unit and group (lines 0 to 13, 14 to 27) the windows; None for a group that failed.
    pub taps: [[Option<[Window; GROUP]>; 2]; UNITS],
}

impl Lines {
    /// Old and selected taps from the same scan for the bench log. A refused group has no selected tap.
    fn tap_comparison(&self) -> impl Iterator<Item = String> + '_ {
        self.reference.into_iter().flat_map(|r| {
            self.reads.iter().zip(&self.taps).enumerate().map(move |(u, (scan, taps))| {
                let grid = scan.map(|(a, b)| feedback(a, b));
                let pairs: Vec<_> = (0..LINES)
                    .map(|i| {
                        let old = dl::previous_tap(&grid, i, &r.probes());
                        let new = taps[i / GROUP].map(|group| group[i % GROUP].tap as usize);
                        let show = |tap: Option<usize>| tap.map_or("-".into(), |tap| tap.to_string());
                        format!("{}/{}", show(old), show(new))
                    })
                    .collect();
                format!("ADC {u} taps old/new, lines 0 to 27: {}", pairs.join(" "))
            })
        })
    }
}
/// The check of every line at its applied tap (`line_check`): per unit the reads of 0x1024 and 0x1028, and per line
/// whether its feedback bit holds the reference's level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineCheck {
    pub reads: [(u32, u32); UNITS],
    pub pass: [[bool; LINES]; UNITS],
}

impl LineCheck {
    /// The lines that failed, as `ADC u line l`.
    pub fn failed(&self) -> Vec<String> {
        (0..UNITS)
            .flat_map(|u| (0..LINES).filter(move |&l| !self.pass[u][l]).map(move |l| format!("ADC {} line {}", u, l)))
            .collect()
    }
}

/// Whether each line of one unit passes at its applied tap: its bit of the feedback (`feedback`, as the scan combines
/// it) holds the level of the reference (`Reference::polarity`), which is what the window search requires of a line
/// at the taps it counts.
pub fn line_pass(r1024: u32, r1028: u32, r: &Reference) -> [bool; LINES] {
    let w = feedback(r1024, r1028);
    std::array::from_fn(|l| (w >> l & 1 != 0) == r.polarity)
}

/// What the start did: counts, the results of each step, the words it left.
#[derive(Clone, Debug)]
pub struct Report {
    /// ADC bridge writes and reads, FPGA register writes (the bridge's included) and reads.
    pub adc_writes: usize,
    pub adc_reads: usize,
    pub fpga_writes: usize,
    pub fpga_reads: usize,
    /// The clock-delay read-back after the mode-0 corrections, per unit (valid reads only; diagnostic only).
    pub clock_delay: [Option<u16>; UNITS],
    pub sync_seen: [[bool; 8]; UNITS],
    pub sync: Option<[u16; UNITS]>,
    pub lines: Option<Lines>,
    /// The check of every line at its applied tap, after the taps.
    pub line_check: Option<LineCheck>,
    /// The check repeated over a time, when asked for (`run_with`).
    pub line_check_count: Option<LineCheckCount>,
    /// What each core alignment read (`codes`) and wrote (`words`).
    pub align: Vec<dl::CoreAlign>,
    /// QADC: the time to the last core done, and the polls.
    pub qadc_us: Option<u64>,
    pub qadc_polls: usize,
    pub shadows: Shadows,
    /// The processing bootstrap's ten writes made.
    pub processing: bool,
    /// The DDR-skip codes as read (the unit's: printed only with `values`).
    pub skip_codes: Option<[u32; 5]>,
    pub ddr: Option<Ddr>,
    pub fpga: Fpga,
}

/// The start in progress over an `Io`.
struct Start<'a, I: Io> {
    io: &'a mut I,
    s: Shadows,
    /// 0x1014 and 0x1020 as last written: the stock start keeps one word of each, for both units.
    select: u32,
    align: u32,
    adjust: u32,
    /// 0x1000, 0x1010, 0x105c and 0x4004 as last written (one owner of each word).
    s1000: u32,
    s1010: u32,
    s105c: u32,
    s4004: u32,
    r: Report,
}

/// The FPGA as `datalines` drives it, every access counted.
impl<I: Io> Bus for Start<'_, I> {
    fn wr(&mut self, off: u32, v: u32) {
        self.fpga(off, v)
    }
    fn rd(&mut self, off: u32) -> u32 {
        self.fpga_rd(off)
    }
}

impl<'a, I: Io> Start<'a, I> {
    fn fpga(&mut self, off: u32, v: u32) {
        self.io.wr(off, v);
        self.r.fpga_writes += 1;
    }

    fn fpga_rd(&mut self, off: u32) -> u32 {
        self.r.fpga_reads += 1;
        self.io.rd(off)
    }

    /// One bridge write of `wire` to register `reg` of unit `unit`, after `check_write` (`at`: the bootstrap's index):
    /// the command, 100 µs, the command without its strobe, as the stock start writes it (no wait after it).
    fn adc(&mut self, unit: usize, reg: u8, wire: u16, at: Option<usize>) -> Result<(), String> {
        check_write(reg, wire, at)?;
        let words = if OTP_REGS.contains(&reg) {
            acq::adc_write_otp(unit as u32, reg as u32, wire)
        } else {
            acq::adc_write(unit as u32, reg as u32, wire)
        };
        let [first, second] =
            words.ok_or_else(|| format!("no bridge transfer for ADC {} register {:#04x}", unit, reg))?;
        self.fpga(first.0, first.1);
        self.io.sleep_us(acq::ADC_SPI_WAIT_US);
        self.fpga(second.0, second.1);
        self.s.written[unit][reg as usize] = Some(wire);
        self.r.adc_writes += 1;
        Ok(())
    }

    /// Sets the logical word of `reg` on unit `unit` and writes it (its `invert` bits inverted).
    fn logical(&mut self, unit: usize, reg: u8, word: u16) -> Result<(), String> {
        let word = LogicalWord(word);
        self.s.logical[unit][reg as usize] = word.0;
        let WireWord(wire) = word.on_wire(reg);
        self.adc(unit, reg, wire, None)
    }

    /// One bridge read of register `reg` of unit `unit`, after `check_read`: its 16 bits; Err without the valid bit.
    fn adc_rd(&mut self, unit: usize, reg: u8) -> Result<u16, String> {
        check_read(reg)?;
        let words = acq::adc_read(unit as u32, reg as u32)
            .ok_or_else(|| format!("no bridge transfer for ADC {} register {:#04x}", unit, reg))?;
        for (o, w) in words {
            self.fpga(o, w);
            self.io.sleep_us(acq::ADC_SPI_WAIT_US);
        }
        let answer = self.fpga_rd(acq::ADC_SPI_READ);
        let v = b::bridge_value(answer).ok_or_else(|| {
            format!("the read of ADC {} register {:#04x} came back not valid ({:#010x})", unit, reg, answer)
        })?;
        self.r.adc_reads += 1;
        Ok(v)
    }

    /// 0x1000 bit 1: 0, 1, 0 with 200 µs after the first and second write, every other bit kept from the shadow.
    fn sync(&mut self) {
        self.s1000 &= !SYNC_BIT;
        self.fpga(SYNC, self.s1000);
        self.io.sleep_us(SYNC_WAIT_US);
        self.fpga(SYNC, self.s1000 | SYNC_BIT);
        self.io.sleep_us(SYNC_WAIT_US);
        self.fpga(SYNC, self.s1000);
    }

    fn set_1000(&mut self, v: u32) {
        self.s1000 = v;
        self.fpga(SYNC, v);
    }

    /// The processing bootstrap (`RESET` and the constants beside it): the ten writes in the stock order, each from its
    /// shadow. Refused before any write while the 0x4004 shadow holds a run request (bit 0), which the SCU's
    /// initialization keeps (never so here, where nothing has written 0x4004).
    fn processing(&mut self) -> Result<(), String> {
        if self.s4004 & 1 != 0 {
            return Err("the 0x4004 shadow holds a run request; nothing written".into());
        }
        self.set_1000(self.s1000 | RESET);
        self.set_1000(self.s1000 & !RESET);
        self.set_1000(self.s1000 & !TX_RESET);
        self.set_1000(self.s1000 | TX_RESET);
        self.set_1000(self.s1000 & !TX_RESET);
        self.s105c = COARSE_GAIN_CODE1_LANE1;
        self.fpga(COARSE_GAIN, self.s105c);
        self.s1010 |= LAST_TRANSFER;
        self.fpga(TRANSMIT, self.s1010);
        self.set_select((self.select & BIT_RANGE_KEEP) | BIT_RANGE);
        self.s4004 |= SCU_INIT;
        self.fpga(acq::scu::CTRL, self.s4004);
        self.s4004 &= !(SCU_INIT | PLAY_LAST);
        self.fpga(acq::scu::CTRL, self.s4004);
        self.r.processing = true;
        Ok(())
    }

    /// The DDR-skip branch and the readiness test (`DDR_STATUS` and the constants beside it): the five skip codes read
    /// (kept for the report), both memory resets requested low in one write, then 0x1008 read until bit 29 is set, at
    /// most `DDR_RETRIES` more times after the first, `DDR_WAIT_US` before each. Err when it never reads set: stock
    /// selects block RAM and goes on, OOS stops and writes nothing more.
    fn ddr(&mut self) -> Result<(), String> {
        self.r.skip_codes = Some(SKIP_CODES.map(|o| self.fpga_rd(o)));
        self.set_1000(self.s1000 & !MEMORY_RESETS);
        let start = self.io.now_us();
        let mut reads = 0;
        loop {
            reads += 1;
            let ready = self.fpga_rd(DDR_STATUS) & DDR_READY != 0;
            let us = self.io.now_us().saturating_sub(start);
            self.r.ddr = Some(Ddr { reads, us, ready });
            if ready {
                return Ok(());
            }
            if reads > DDR_RETRIES {
                return Err(format!(
                    "DDR not ready: 0x1008 bit 29 clear at all {} reads over {} ms (the stock start would select block \
                     RAM and go on); nothing more written",
                    reads,
                    us / 1000
                ));
            }
            self.io.sleep_us(DDR_WAIT_US);
        }
    }

    fn set_select(&mut self, v: u32) {
        self.select = v;
        self.fpga(dl::SELECT, v);
    }

    /// Unit `unit` selected in 0x1014 (bits 19:12: 1 for unit 0, 2 for unit 1), every other bit kept.
    fn select_unit(&mut self, unit: usize) {
        self.set_select(dl::with_adc(self.select, unit));
    }

    /// Both units to data mode `mode` (2 or 4), one shared logical word as stock keeps it.
    fn data_mode(&mut self, set: u16) -> Result<(), String> {
        let word = (self.s.logical[0][dl::ADC_MODE as usize] & MODE_KEEP) | set;
        for u in 0..UNITS {
            self.logical(u, dl::ADC_MODE as u8, word)?;
        }
        Ok(())
    }

    fn bootstrap(&mut self) -> Result<(), String> {
        for (i, x) in BOOTSTRAP.iter().enumerate() {
            for u in 0..UNITS {
                self.adc(u, x.reg, x.wire(), Some(i)).map_err(|e| format!("bootstrap word {}: {}", i, e))?;
                self.s.logical[u][x.reg as usize] = x.logical();
            }
        }
        for k in 0..3 {
            for (u, t) in TAIL.iter().enumerate() {
                self.adc(u, t[k].reg, t[k].wire(), None)?;
                self.s.logical[u][t[k].reg as usize] = t[k].logical();
            }
        }
        for (reg, seed) in SAMPLE_CLOCK_SEEDS {
            for u in 0..UNITS {
                self.s.logical[u][reg as usize] = seed;
            }
        }
        Ok(())
    }

    /// The mode-0 corrections from `m`, in the stock order: references, fine gains, core gains by
    /// quarters, the offset bypass and 20 ms, core offsets, sample clocks (A, C, B, D, every intermediate word), clock
    /// delay with a read-back each, synchronization.
    fn mode0(&mut self, m: &Mode0) -> Result<(), String> {
        self.corrections(m, 0, None)
    }

    fn corrections(&mut self, m: &Mode0, mode: usize, stray: Option<&stray::SingleStray<'_>>) -> Result<(), String> {
        for u in 0..UNITS {
            let w = (self.s.logical[u][0x09] & 0xffc0) | (m.refs[u] as u16 & 0x3f);
            self.logical(u, 0x09, w)?;
        }
        let fine = m.fine_gain.iter().enumerate().fold(0u32, |w, (i, &c)| w | (c & 3) << (2 * i));
        self.fpga(FINE_GAIN, fine);
        for q in if (4..=9).contains(&mode) { [0, 2, 1, 3] } else { [0, 1, 2, 3] } {
            for (u, c) in [(0, q), (0, q + 4), (1, q), (1, q + 4)] {
                let reg = (0x15 + 8 * c) as u8;
                let w = (self.s.logical[u][reg as usize] & 0xff80) | (m.gains[8 * u + c] as u16 & 0x7f);
                self.logical(u, reg, w)?;
            }
        }
        self.r.fpga_writes += stray::configure(self.io, &mut self.adjust, mode >= 4, stray);
        for (i, &o) in m.offsets.iter().enumerate() {
            let (u, c) = (i / CORES, i % CORES);
            let reg = (0x14 + 8 * c) as u8;
            let w = (self.s.logical[u][reg as usize] & 0xf800) | calibration::CoreOffset(o).logical_bits();
            self.logical(u, reg, w)?;
        }
        for u in 0..UNITS {
            for (k, reg) in [0x04u8, 0x05, 0x04, 0x05].into_iter().enumerate() {
                let code = m.clocks[4 * u + k] as u16 & 0xff;
                let shift = if k < 2 { 0 } else { 8 };
                let w = (self.s.logical[u][reg as usize] & (0xff00 >> shift)) | code << shift;
                self.logical(u, reg, w)?;
            }
        }
        for u in 0..UNITS {
            let (fine, coarse) = (m.delay[2 * u] as u16, m.delay[2 * u + 1] as u16);
            let w = (self.s.logical[u][0x01] & 0xe000) | (coarse & 7) << 10 | (fine & 0x3ff);
            self.logical(u, 0x01, w)?;
            self.r.clock_delay[u] = Some(self.adc_rd(u, 0x01)?);
        }
        self.sync();
        Ok(())
    }

    /// The SYNC-delay scan: per unit codes 0 to 7 into register 6, 20 ms, synchronization,
    /// bit 1 of register 7; then each unit's code, then synchronization. Without an edge it stops before the codes.
    fn sync_scan(&mut self) -> Result<(), String> {
        for u in 0..UNITS {
            for d in 0..8u16 {
                let w = (self.s.logical[u][0x06] & !SYNC_DELAY) | d << 8;
                self.logical(u, 0x06, w)?;
                self.io.sleep_us(SYNC_SCAN_WAIT_US);
                self.sync();
                self.r.sync_seen[u][d as usize] = self.adc_rd(u, 0x07)? & SYNC_FEEDBACK != 0;
            }
        }
        let codes = sync_delays(&self.r.sync_seen)
            .map_err(|u| format!("the SYNC-delay scan found no 1-to-0 edge on ADC {}; no SYNC delay written", u))?;
        for (u, &d) in codes.iter().enumerate() {
            let w = (self.s.logical[u][0x06] & !SYNC_DELAY) | d << 8;
            self.logical(u, 0x06, w)?;
        }
        self.sync();
        self.r.sync = Some(codes);
        Ok(())
    }

    /// The data-line scan (the data-line training): data mode 2, output code 0
    /// on every core, Gray off, synchronization; per unit its selection, then per tap 0 to 31 the tap into all lines,
    /// the calibration pulse and the two feedback reads; data mode 4. The writes never depend on the reads.
    fn line_scan(&mut self) -> Result<[[(u32, u32); TAPS]; UNITS], String> {
        self.data_mode(MODE_2)?;
        for u in 0..UNITS {
            for c in 0..CORES {
                let reg = (0x16 + 8 * c) as u8;
                let w = self.s.logical[u][reg as usize] & !OUTPUT_CODE;
                self.logical(u, reg, w)?;
            }
        }
        self.set_select(self.select & !dl::GRAY);
        self.sync();
        let mut reads = [[(0u32, 0u32); TAPS]; UNITS];
        for (u, row) in reads.iter_mut().enumerate() {
            self.select_unit(u);
            for (t, read) in row.iter_mut().enumerate() {
                let carry = if t == 0 { 0 } else { CARRY_SCAN };
                self.fpga(dl::DELAY, carry | t as u32);
                for (o, w) in dl::load_all(t as u32) {
                    self.fpga(o, w | carry);
                }
                self.set_select(self.select & !dl::LATCH);
                self.set_select(self.select | dl::LATCH);
                self.set_select(self.select & !dl::LATCH);
                *read = (self.fpga_rd(dl::CHECK[0]), self.fpga_rd(dl::CHECK[1]));
            }
        }
        self.data_mode(MODE_4)?;
        Ok(reads)
    }

    /// The taps into every line of both units: per unit its selection, then lines 0 to 27, each with the three writes
    /// the stock start makes (tap, then `datalines::load_line`: tap with the line's selection, tap), bits 31:30 and
    /// 11:9 0.
    fn load_taps(&mut self, taps: &[[u32; LINES]; UNITS]) {
        for (u, t) in taps.iter().enumerate() {
            self.select_unit(u);
            for (line, &tap) in t.iter().enumerate() {
                self.fpga(dl::DELAY, tap & 0x1ff);
                for (o, w) in dl::load_line(line, tap) {
                    self.fpga(o, w);
                }
            }
        }
    }

    /// The check of every line at its applied tap (OOS's addition): the scan's own test
    /// under the scan's conditions, at each line's tap instead of one tap for all: data mode 2 (the test pattern) on
    /// both units, synchronization, per unit its selection, the calibration pulse and the two feedback reads, then data
    /// mode 4. Every write is one the scan makes; nothing else is written. A line passes when its feedback bit holds
    /// the reference's level (`line_pass`).
    /// With `repeat_us` above 0, and only when every line passed, the judgements are then repeated, both units in turn,
    /// until `repeat_us` have passed since the first repeat (`LineCheckCount`), before data mode 4: the same writes
    /// again, nothing else. A failed check goes to data mode 4 at once.
    fn line_check(&mut self, r: &Reference, repeat_us: u64) -> Result<LineCheck, String> {
        self.data_mode(MODE_2)?;
        self.sync();
        let mut reads = [(0u32, 0u32); UNITS];
        for (u, read) in reads.iter_mut().enumerate() {
            *read = self.judge(u);
        }
        let pass = reads.map(|(a, c)| line_pass(a, c, r));
        if repeat_us > 0 && pass.iter().all(|p| p.iter().all(|&x| x)) {
            let mut c = LineCheckCount::default();
            let start = self.io.now_us();
            while c.us < repeat_us {
                for u in 0..UNITS {
                    let read = self.judge(u);
                    c.add(u, read, r.polarity);
                }
                c.us = self.io.now_us().saturating_sub(start);
            }
            self.r.line_check_count = Some(c);
        }
        self.data_mode(MODE_4)?;
        Ok(LineCheck { reads, pass })
    }

    /// One judgement of unit `unit`'s lines: its selection, the calibration pulse, the two check reads.
    fn judge(&mut self, unit: usize) -> (u32, u32) {
        self.select_unit(unit);
        self.set_select(self.select & !dl::LATCH);
        self.set_select(self.select | dl::LATCH);
        self.set_select(self.select & !dl::LATCH);
        (self.fpga_rd(dl::CHECK[0]), self.fpga_rd(dl::CHECK[1]))
    }

    /// One core alignment as the stock start calls it (synchronization requested, alignment enabled): 0x1014's
    /// configuration byte (`datalines::ALIGN_MODE`), data mode 4,
    /// synchronization, then `datalines::core_align_with` on the words the stock start keeps (`AlignWords::Kept`: one
    /// 0x1020 word for both units, 0x1014 left as it ends).
    fn core_align(&mut self) -> Result<(), String> {
        self.set_select((self.select & 0x00ff_ffff) | dl::ALIGN_MODE);
        self.data_mode(MODE_4)?;
        self.sync();
        let (mut select, mut align) = (self.select, self.align);
        let a = dl::core_align_with(self, dl::AlignWords::Kept { select: &mut select, align: &mut align });
        (self.select, self.align) = (select, align);
        self.r.align.push(a);
        Ok(())
    }

    /// The QADC handshake as the stock start makes it: bit 14 of 0x13 + 8k set
    /// on all 16 cores (unit 0 first), then per core bit 6 of 0x16 + 8k polled until it reads 1 and its enable cleared.
    /// After every poll, done or not, more than 2 s since the first enable stops it (stock tests its time only on a
    /// poll that is not done), with that core's enable and the later ones left set, as stock leaves them on its
    /// timeout; nothing here clears them.
    fn qadc(&mut self) -> Result<(), String> {
        let start = self.io.now_us();
        for u in 0..UNITS {
            for c in 0..CORES {
                let reg = (0x13 + 8 * c) as u8;
                let w = self.s.logical[u][reg as usize] | QADC_ENABLE;
                self.logical(u, reg, w)?;
            }
        }
        for u in 0..UNITS {
            for c in 0..CORES {
                loop {
                    self.r.qadc_polls += 1;
                    let done = self.adc_rd(u, (0x16 + 8 * c) as u8)? & QADC_DONE != 0;
                    if self.io.now_us().saturating_sub(start) > QADC_LIMIT_US {
                        return Err(format!(
                            "QADC: ADC {} core {} not done within 2 s of the first enable; its enable and those after \
                             it stay set",
                            u, c
                        ));
                    }
                    if done {
                        break;
                    }
                }
                let reg = (0x13 + 8 * c) as u8;
                let w = self.s.logical[u][reg as usize] & !QADC_ENABLE;
                self.logical(u, reg, w)?;
            }
        }
        self.r.qadc_us = Some(self.io.now_us().saturating_sub(start));
        Ok(())
    }
}

/// The ADCs' start, in the stock start's order: the bootstrap and its tail, the processing bootstrap, the DDR-skip
/// branch and the DDR readiness test (stock's place: G-ACQ-16 of the build), the mode-0 corrections from `m`, the
/// SYNC-delay scan, the data-line scan, its taps, OOS's check of every line at its tap, the core alignment, QADC, data
/// mode 4, the core alignment again, 1 ms. The report (so far, after a failure) and Err with the reason (the step's
/// message adds `bringup::POWER_OFF`). The stock start's board notification and generator MCU reset request, between
/// the processing bootstrap and the DDR test, are not made: nothing establishes that the acquisition needs them.
pub fn run(io: &mut impl Io, m: &Mode0) -> (Report, Result<(), String>) {
    run_with(io, m, 0)
}

/// `run`, with the line check repeated for `repeat_us` (at most `LINE_CHECK_LIMIT_US`; 0: not repeated, `run`'s
/// sequence) and counted (`Report::line_check_count`).
pub fn run_with(io: &mut impl Io, m: &Mode0, repeat_us: u64) -> (Report, Result<(), String>) {
    let r = blank_report();
    let mut st =
        Start { io, s: r.shadows.clone(), select: 0, align: 0, adjust: 0, s1000: 0, s1010: 0, s105c: 0, s4004: 0, r };
    let res = if repeat_us > LINE_CHECK_LIMIT_US {
        Err(format!("the line check is repeated for at most {} s; nothing written", LINE_CHECK_LIMIT_US / 1_000_000))
    } else {
        steps(&mut st, m, repeat_us)
    };
    st.r.shadows = st.s.clone();
    st.r.fpga = Fpga {
        s1000: st.s1000,
        s1010: st.s1010,
        select: st.select,
        align: st.align,
        s105c: st.s105c,
        adjust: st.adjust,
        s4004: st.s4004,
    };
    (st.r, res)
}

/// A report of nothing done yet, every shadow 0.
fn blank_report() -> Report {
    Report {
        adc_writes: 0,
        adc_reads: 0,
        fpga_writes: 0,
        fpga_reads: 0,
        clock_delay: [None; UNITS],
        sync_seen: [[false; 8]; UNITS],
        sync: None,
        lines: None,
        line_check: None,
        line_check_count: None,
        align: Vec::new(),
        qadc_us: None,
        qadc_polls: 0,
        shadows: Shadows { logical: [[0; 0x80]; UNITS], written: [[None; 0x80]; UNITS] },
        processing: false,
        skip_codes: None,
        ddr: None,
        fpga: Fpga::default(),
    }
}

fn steps<I: Io>(st: &mut Start<I>, m: &Mode0, repeat_us: u64) -> Result<(), String> {
    st.bootstrap().map_err(|e| format!("bootstrap: {}", e))?;
    st.processing().map_err(|e| format!("processing bootstrap: {}", e))?;
    st.ddr()?;
    st.mode0(m).map_err(|e| format!("mode-0 corrections: {}", e))?;
    st.sync_scan().map_err(|e| format!("SYNC-delay scan: {}", e))?;
    let reads = st.line_scan().map_err(|e| format!("data-line scan: {}", e))?;
    let words = reads.map(|row| {
        let mut w = [0u32; TAPS];
        for (t, &(a, bb)) in row.iter().enumerate() {
            w[t] = feedback(a, bb);
        }
        w
    });
    let reference = reference(&words[0], 2);
    let mut lines = Lines { reads, reference, taps: [[None; 2]; UNITS] };
    let mut failed = Vec::new();
    if let Some(r) = reference {
        for (u, w) in words.iter().enumerate() {
            for (g, base) in [0, GROUP].into_iter().enumerate() {
                match windows(w, base, &r) {
                    Ok(t) => lines.taps[u][g] = Some(t),
                    Err(line) => failed.push(format!("ADC {} line {}", u, line)),
                }
            }
        }
    }
    st.r.lines = Some(lines.clone());
    if reference.is_none() {
        return Err("data-line training: no reference (no run of at least 9 taps bounded on both sides on ADC 0's \
                    feedback bit 2); no tap written"
            .into());
    }
    if !failed.is_empty() {
        return Err(format!(
            "data-line training: no window for {} (the reference's level at none of its center, left and right); no \
             tap written",
            failed.join(", ")
        ));
    }
    let taps: [[u32; LINES]; UNITS] =
        std::array::from_fn(|u| std::array::from_fn(|l| lines.taps[u][l / GROUP].map_or(0, |g| g[l % GROUP].tap)));
    st.load_taps(&taps);
    let rf = reference.ok_or("no reference")?;
    let check = st.line_check(&rf, repeat_us).map_err(|e| format!("line check: {}", e))?;
    st.r.line_check = Some(check.clone());
    let failed = check.failed();
    if !failed.is_empty() {
        return Err(format!(
            "line check at the applied taps: {} of {} lines do not hold the reference's level ({}); data mode 4 \
             restored, nothing aligned",
            failed.len(),
            UNITS * LINES,
            failed.join(", ")
        ));
    }
    st.core_align().map_err(|e| format!("core alignment 1: {}", e))?;
    st.qadc()?;
    st.data_mode(MODE_4).map_err(|e| format!("data mode 4: {}", e))?;
    st.core_align().map_err(|e| format!("core alignment 2: {}", e))?;
    st.io.sleep_us(AFTER_ALIGN_US);
    Ok(())
}

/// The report's lines for the log: counts, the clock-delay read-back (its words only with `values`, they come from
/// the unit's calibration), the SYNC delays, the reference and the taps, the alignments' selections (their observations
/// only with `values`), QADC; with `values` also every unit's 32 feedback reads. What a step that did not run did not
/// see is left out.
pub fn report_lines(r: &Report, values: bool) -> Vec<String> {
    let mut out = vec![format!(
        "{} ADC writes and {} ADC reads through the bridge; {} FPGA writes and {} FPGA reads in all",
        r.adc_writes, r.adc_reads, r.fpga_writes, r.fpga_reads
    )];
    if r.processing {
        out.push(
            "processing bootstrap: 10 writes (acquisition and transmit resets, coarse ADC gain code 1, last-transfer \
             control, bit range, SCU initialization)"
                .into(),
        );
    }
    if let Some(c) = r.skip_codes {
        let v = if values { format!(" {:08x?}", c) } else { String::new() };
        out.push(format!("DDR-skip codes read and not applied, as stock{}; both memory resets low", v));
    }
    if let Some(d) = r.ddr {
        out.push(if d.ready {
            format!(
                "DDR ready (0x1008 bit 29) at read {} of at most {}, {} ms after the first",
                d.reads,
                DDR_RETRIES + 1,
                d.us / 1000
            )
        } else {
            format!("DDR NOT ready after {} reads over {} ms", d.reads, d.us / 1000)
        });
    }
    if r.clock_delay.iter().all(Option::is_some) {
        let same: Vec<String> = (0..UNITS)
            .map(|u| {
                let (w, got) = (r.shadows.written[u][0x01].unwrap_or(0), r.clock_delay[u].unwrap_or(0));
                let v = if values { format!(" {:#06x} (written {:#06x})", got, w) } else { String::new() };
                format!("ADC {}{}: {}", u, v, if got == w { "as written" } else { "not as written" })
            })
            .collect();
        out.push(format!("clock delay read back (diagnostic, as stock logs it): {}", same.join(", ")));
    }
    if let Some([a, c]) = r.sync {
        out.push(format!("SYNC delay: ADC 0 code {}, ADC 1 code {}", a, c));
    }
    if let Some(l) = &r.lines {
        out.extend(l.tap_comparison());
        if let Some(rf) = l.reference {
            out.push(format!(
                "data lines: reference on ADC 0's feedback bit 2: {} run of {} taps from {} to {} (center {})",
                if rf.polarity { "high" } else { "low" },
                rf.width,
                rf.left - 1,
                rf.end - 1,
                rf.center
            ));
        }
        for (u, groups) in l.taps.iter().enumerate() {
            let t: Vec<String> = groups
                .iter()
                .map(|g| g.map_or("(no window)".to_string(), |g| g.map(|x| x.tap.to_string()).join(" ")))
                .collect();
            out.push(format!("data lines: ADC {} taps, lines 0 to 27: {}", u, t.join(" | ")));
            if let Some(n) = groups.iter().flatten().flat_map(|g| g.iter().map(|x| x.width)).min() {
                out.push(format!("data lines: ADC {} narrowest window {} taps", u, n));
            }
            if let Some(runs) = line_runs(l)[u] {
                let n = runs.iter().min().copied().unwrap_or(0);
                out.push(format!(
                    "data lines: ADC {} narrowest run of its own at the applied taps {} taps, on line(s) {} (OOS's \
                     margin report)",
                    u,
                    n,
                    lines_text(&narrowest_lines(&runs))
                ));
                out.extend(dl::margin_warning(u, &dl::thin_lines(&runs)));
                let g: Vec<String> = runs
                    .chunks(GROUP)
                    .map(|c| c.iter().map(usize::to_string).collect::<Vec<String>>().join(" "))
                    .collect();
                out.push(format!("data lines: ADC {} run at the applied tap, lines 0 to 27: {}", u, g.join(" | ")));
            }
        }
        if values {
            for (u, row) in l.reads.iter().enumerate() {
                let w: Vec<String> = row.iter().map(|(a, c)| format!("{:08x}/{:08x}", a, c)).collect();
                out.push(format!("data lines: ADC {} 0x1024/0x1028 at taps 0 to 31: {}", u, w.join(" ")));
            }
        }
    }
    if let Some(c) = &r.line_check {
        let per: Vec<String> = (0..UNITS)
            .map(|u| format!("ADC {} {} of {} lines pass", u, c.pass[u].iter().filter(|&&p| p).count(), LINES))
            .collect();
        let failed = c.failed();
        out.push(format!(
            "line check at the applied taps (test pattern, each line at its tap): {}{}",
            per.join(", "),
            if failed.is_empty() { String::new() } else { format!("; FAILED: {}", failed.join(", ")) }
        ));
        if values {
            let w: Vec<String> = c.reads.iter().map(|(a, b)| format!("{:08x}/{:08x}", a, b)).collect();
            out.push(format!("line check: 0x1024/0x1028 of ADC 0 and 1: {}", w.join(" ")));
        }
    }
    if let Some(c) = &r.line_check_count {
        out.extend(line_check_count_lines(c));
    }
    for (k, a) in r.align.iter().enumerate() {
        let (m, sel) = (mismatch(a), selections(a));
        let warn: Vec<String> = (0..UNITS).filter(|&u| m[u]).map(|u| format!("ADC {}", u)).collect();
        let mut s = format!(
            "core alignment {}: selections ADC 0 {}/{}, ADC 1 {}/{}; {}",
            k + 1,
            sel[0][0],
            sel[0][1],
            sel[1][0],
            sel[1][1],
            if warn.is_empty() {
                "preamble bytes equal on both ADCs".to_string()
            } else {
                format!("preamble bytes differ on {} (stock warns and goes on)", warn.join(", "))
            }
        );
        if values {
            s += &format!("; observations {:08x?} {:08x?}", a.codes[0], a.codes[1]);
        }
        out.push(s);
    }
    if r.align.len() == 2 {
        let same = selections(&r.align[0]) == selections(&r.align[1]);
        out.push(format!("the two core alignments chose {} selections", if same { "the same" } else { "other" }));
    }
    if let Some(us) = r.qadc_us {
        out.push(format!("QADC: 16 of 16 cores done in {} ms ({} polls)", us / 1000, r.qadc_polls));
    }
    out
}

/// The restarts the stage's pass asks for after the first start: ten, each after a supply cycle.
pub const RESTARTS: usize = 10;

/// One start as the S4 criteria and the comparison of restarts see it (`summary`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The start ran to its end (the census after it included).
    pub completed: bool,
    pub census_valid: bool,
    pub sync: Option<[u16; UNITS]>,
    pub taps: Option<[[u32; LINES]; UNITS]>,
    /// The narrowest window per unit.
    pub narrowest: [Option<usize>; UNITS],
    /// Per unit the lines whose run at the applied tap is the narrowest (`narrowest_lines`); empty without taps.
    pub narrowest_lines: [Vec<usize>; UNITS],
    /// Per unit the lines whose run at the applied tap is under OOS's margin (`datalines::thin_lines`), with their
    /// runs.
    pub thin: [Vec<(usize, usize)>; UNITS],
    /// Each core alignment's selections.
    pub selections: Vec<[[u32; 2]; UNITS]>,
    /// Whether every line passed the check at its applied tap; None when the check did not run.
    pub lines_pass: Option<bool>,
    pub qadc_us: Option<u64>,
}

/// The summary of the start `r` reported, whether it `completed` and whether its census came back valid.
pub fn summary(r: &Report, completed: bool, census_valid: bool) -> Summary {
    let lines = r.lines.as_ref();
    let narrowest = lines.map_or([None; UNITS], applied_runs);
    let narrowest_lines =
        lines.map_or([Vec::new(), Vec::new()], |l| line_runs(l).map(|r| r.map_or(Vec::new(), |r| narrowest_lines(&r))));
    let thin =
        lines.map_or([Vec::new(), Vec::new()], |l| line_runs(l).map(|r| r.map_or(Vec::new(), |r| dl::thin_lines(&r))));
    let taps = lines.and_then(|l| {
        l.taps.iter().all(|g| g.iter().all(Option::is_some)).then(|| {
            std::array::from_fn(|u| std::array::from_fn(|i| l.taps[u][i / GROUP].map_or(0, |g| g[i % GROUP].tap)))
        })
    });
    Summary {
        completed,
        census_valid,
        sync: r.sync,
        taps,
        narrowest,
        narrowest_lines,
        thin,
        selections: r.align.iter().map(selections).collect(),
        lines_pass: r.line_check.as_ref().map(|c| c.failed().is_empty()),
        qadc_us: r.qadc_us,
    }
}

/// The width of the run of taps on line `line` of the feedback words `words` that holds the reference's level
/// (`polarity`) and contains `tap`; 0 when the tap itself does not hold it. This is the line's own window at its applied
/// tap, which can be narrower than the width the window search chose the tap from (a left-only match takes the
/// reference's width).
pub fn run_at(words: &[u32; TAPS], line: usize, tap: u32, polarity: bool) -> usize {
    let at = |t: usize| (words[t] >> line & 1 != 0) == polarity;
    let t = tap as usize;
    if t >= TAPS || !at(t) {
        return 0;
    }
    let lo = (0..t).rev().take_while(|&k| at(k)).count();
    let hi = (t + 1..TAPS).take_while(|&k| at(k)).count();
    lo + 1 + hi
}

/// Per unit every line's own run at its applied tap (`run_at`), line n at index n (the numbering of `datalines`: lines
/// 0 to 13 group 0, 14 to 27 group 1); None for a unit the training gave no taps.
pub fn line_runs(l: &Lines) -> [Option<[usize; LINES]>; UNITS] {
    let Some(r) = l.reference else { return [None; UNITS] };
    std::array::from_fn(|u| {
        let words: [u32; TAPS] = std::array::from_fn(|t| feedback(l.reads[u][t].0, l.reads[u][t].1));
        (0..LINES)
            .map(|i| l.taps[u][i / GROUP].map(|g| run_at(&words, i, g[i % GROUP].tap, r.polarity)))
            .collect::<Option<Vec<usize>>>()
            .and_then(|v| v.try_into().ok())
    })
}

/// Per unit the narrowest of its lines' own runs at their applied taps (`line_runs`), None when the training gave no
/// taps.
pub fn applied_runs(l: &Lines) -> [Option<usize>; UNITS] {
    line_runs(l).map(|r| r.and_then(|r| r.into_iter().min()))
}

/// The lines (by index, ascending) whose run is the narrowest of `runs`.
pub fn narrowest_lines(runs: &[usize; LINES]) -> Vec<usize> {
    let min = runs.iter().min().copied().unwrap_or(0);
    (0..LINES).filter(|&i| runs[i] == min).collect()
}

/// The margin report of start `s` (`datalines::MARGIN_RUN`): one line with the narrowest run of each ADC and its
/// line(s), then a warning per ADC with lines under the margin.
pub fn margin_lines(s: &Summary) -> Vec<String> {
    let per: Vec<String> = (0..UNITS)
        .map(|u| match s.narrowest[u] {
            Some(n) => format!("ADC {} {} taps on line(s) {}", u, n, lines_text(&s.narrowest_lines[u])),
            None => format!("ADC {} no taps", u),
        })
        .collect();
    let mut out = vec![format!(
        "margin (OOS's report): narrowest run at the applied taps {}; stock accepts a line by its match at the \
         reference positions",
        per.join(", ")
    )];
    out.extend((0..UNITS).filter_map(|u| dl::margin_warning(u, &s.thin[u])));
    out
}

/// Lines by index for the log: `17` or `3+17`.
pub fn lines_text(lines: &[usize]) -> String {
    let v: Vec<String> = lines.iter().map(usize::to_string).collect();
    v.join("+")
}

type Check = (&'static str, fn(&Summary) -> bool);

/// The criteria every start must meet (the stage's pass, per start).
const CHECKS: [Check; 4] = [
    ("start completed", |s| s.completed),
    ("both core alignments agree", |s| s.selections.len() == 2 && s.selections[0] == s.selections[1]),
    ("every line passes at its applied tap", |s| s.lines_pass == Some(true)),
    ("census 3 valid", |s| s.census_valid),
];

/// Whether start `s` meets every criterion of a single start; Err names those it does not meet. The bring-up checks it
/// before any later hardware step (a restart, the first acquisition).
pub fn start_ok(s: &Summary) -> Result<(), String> {
    let unmet: Vec<&str> = CHECKS.iter().filter(|(_, ok)| !ok(s)).map(|(n, _)| *n).collect();
    if unmet.is_empty() {
        Ok(())
    } else {
        Err(format!("the start does not meet: {}; nothing more is started", unmet.join("; ")))
    }
}

/// Each criterion of a single start named met or UNMET for start `s`, as one line.
pub fn start_line(s: &Summary) -> String {
    let parts: Vec<String> =
        CHECKS.iter().map(|(n, ok)| format!("{}: {}", n, if ok(s) { "met" } else { "UNMET" })).collect();
    format!("the start's criteria: {}", parts.join("; "))
}

/// The S4 criteria over `starts` (the first start, then each restart): one line naming each criterion met or unmet,
/// with the count of starts that met it, and whether every criterion checked here is met. The comparison of census 3
/// with the stock system's own `:CALibration:ADC:REG?` is the owner's, under stock, and is named as not checked here.
pub fn criteria(starts: &[Summary]) -> (String, bool) {
    let n = starts.len();
    let mut all = n > 0;
    let mut parts: Vec<String> = CHECKS
        .iter()
        .map(|(name, ok)| {
            let k = starts.iter().filter(|s| ok(s)).count();
            all &= k == n;
            format!("{}: {} ({} of {} starts)", name, if k == n && n > 0 { "met" } else { "UNMET" }, k, n)
        })
        .collect();
    let narrowest: Vec<String> = (0..UNITS)
        .map(|u| {
            let w: Vec<usize> = starts.iter().filter_map(|s| s.narrowest[u]).collect();
            w.iter().min().map_or(format!("ADC {} no taps", u), |m| format!("ADC {} {} taps", u, m))
        })
        .collect();
    parts.push(format!(
        "margin: narrowest run {} (OOS's report; stock accepts a line by its match at the reference positions)",
        narrowest.join(", ")
    ));
    let restarts = n.saturating_sub(1);
    all &= restarts >= RESTARTS;
    parts.push(format!(
        "{} restarts: {} ({} done)",
        RESTARTS,
        if restarts >= RESTARTS { "met" } else { "UNMET" },
        restarts
    ));
    parts.push(
        "census 3 against the stock system's :CALibration:ADC:REG?: not checked here (the owner's comparison under \
         stock)"
            .into(),
    );
    let verdict =
        if all { "; the automated criteria met: S4 passes once the owner's stock comparison agrees" } else { "" };
    (format!("S4 criteria: {}{}", parts.join("; "), verdict), all)
}

/// How the starts' results spread (`starts` as in `criteria`): the SYNC codes, the taps, the alignment selections, the
/// narrowest windows and QADC's time, as counts and ranges.
pub fn spread_lines(starts: &[Summary]) -> Vec<String> {
    let n = starts.len();
    let distinct = |v: Vec<String>| {
        let mut v = v;
        v.sort();
        v.dedup();
        v.len()
    };
    let mut out = Vec::new();
    let syncs: Vec<[u16; UNITS]> = starts.iter().filter_map(|s| s.sync).collect();
    let k = distinct(syncs.iter().map(|s| format!("{:?}", s)).collect());
    let range = |u: usize| {
        let c = syncs.iter().map(|s| s[u]);
        format!("{} to {}", c.clone().min().unwrap_or(0), c.max().unwrap_or(0))
    };
    out.push(format!(
        "SYNC codes: {} distinct pair(s) over {} of {} starts (ADC 0 {}, ADC 1 {})",
        k,
        syncs.len(),
        n,
        range(0),
        range(1)
    ));
    let taps: Vec<[[u32; LINES]; UNITS]> = starts.iter().filter_map(|s| s.taps).collect();
    if let Some(first) = taps.first() {
        let mut moved = 0;
        let mut widest = 0;
        for u in 0..UNITS {
            for l in 0..LINES {
                let (lo, hi) =
                    taps.iter().fold((first[u][l], first[u][l]), |(a, b), t| (a.min(t[u][l]), b.max(t[u][l])));
                moved += (hi != lo) as usize;
                widest = widest.max(hi - lo);
            }
        }
        out.push(format!(
            "taps: {} of {} lines took more than one tap over {} starts, at most {} taps apart",
            moved,
            UNITS * LINES,
            taps.len(),
            widest
        ));
    }
    let sel = distinct(starts.iter().flat_map(|s| s.selections.iter().map(|x| format!("{:?}", x))).collect());
    out.push(format!("core alignment selections: {} distinct over {} starts (both passes)", sel, n));
    for u in 0..UNITS {
        let w: Vec<usize> = starts.iter().filter_map(|s| s.narrowest[u]).collect();
        out.push(format!(
            "narrowest run at the applied taps, ADC {}: {} to {} taps over {} starts",
            u,
            w.iter().min().unwrap_or(&0),
            w.iter().max().unwrap_or(&0),
            w.len()
        ));
    }
    for u in 0..UNITS {
        let per: Vec<String> = starts
            .iter()
            .map(|s| if s.narrowest_lines[u].is_empty() { "-".into() } else { lines_text(&s.narrowest_lines[u]) })
            .collect();
        out.push(format!("narrowest line(s) at the applied taps, ADC {}, start by start: {}", u, per.join(", ")));
    }
    for u in 0..UNITS {
        let thin: Vec<&[(usize, usize)]> = starts.iter().map(|s| &s.thin[u][..]).collect();
        out.extend(dl::spread_warning(u, &thin));
    }
    let q: Vec<u64> = starts.iter().filter_map(|s| s.qadc_us).collect();
    out.push(format!(
        "QADC: {} to {} ms over {} starts",
        q.iter().min().unwrap_or(&0) / 1000,
        q.iter().max().unwrap_or(&0) / 1000,
        q.len()
    ));
    out
}

/// The `adc` step's reads before the start (registers of both ADCs as `(register, answer word)`): Ok only when every
/// read came back valid. The start writes 226 words before its first read, so an ADC that does not answer is refused
/// before them. Err names the reads that were not valid.
pub fn check_prerequisite(reads: &[(u32, u32)]) -> Result<(), String> {
    let bad: Vec<String> =
        reads.iter().filter(|r| b::bridge_value(r.1).is_none()).map(|r| format!("{:#04x}", r.0)).collect();
    if reads.is_empty() {
        Err("no read before the ADC start".into())
    } else if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} of {} reads before the ADC start came back not valid ({}): no ADC word written",
            bad.len(),
            reads.len(),
            bad.join(" ")
        ))
    }
}

/// The census after the start (census 3): every register of `bringup::census_regs` of ADC 0, then ADC 1, read twice
/// back to back, each read after `check_read` and stopped at the first answer without its valid bit (Err names it).
pub fn census_after(io: &mut impl Io) -> Result<[b::CensusReads; UNITS], String> {
    census(io, 3)
}

/// Census `pass` of both ADCs, read as `census_after` reads census 3 (read only; Err names the pass and the first read
/// without its valid bit).
pub fn census(io: &mut impl Io, pass: u32) -> Result<[b::CensusReads; UNITS], String> {
    let mut read = |unit: usize, reg: u32| -> Result<u32, String> {
        check_read(reg as u8)?;
        let words = acq::adc_read(unit as u32, reg)
            .ok_or_else(|| format!("no bridge transfer for ADC {} register {:#04x}", unit, reg))?;
        for (o, w) in words {
            io.wr(o, w);
            io.sleep_us(acq::ADC_SPI_WAIT_US);
        }
        let answer = io.rd(acq::ADC_SPI_READ);
        b::bridge_value(answer).map(|_| answer).ok_or_else(|| {
            format!("census {}: the read of ADC {} register {:#04x} came back not valid", pass, unit, reg)
        })
    };
    let mut out: [b::CensusReads; UNITS] = [Vec::new(), Vec::new()];
    for (u, reads) in out.iter_mut().enumerate() {
        for reg in b::census_regs() {
            let first = read(u, reg)?;
            let second = read(u, reg)?;
            reads.push(b::CensusRead { reg, words: [first, second] });
        }
    }
    Ok(out)
}

/// Bits that read otherwise than written on a running unit under stock, left out when the
/// census after the start is compared with the words written: register 9 bits 10:8 (written 0, read 1) and register
/// 0x0a bits 15 and 7 (its read differs in exactly those).
pub const READS_OTHERWISE: [(u32, u16); 2] = [(0x09, 0x0700), (0x0a, 0x8080)];

/// The census after the start against the words it wrote: registers equal, those that differ (named), live, not
/// written, of the OTP group (never read).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AfterStart {
    pub equal: usize,
    pub differ: Vec<String>,
    pub live: usize,
    pub not_written: usize,
}

/// Compares a census of both ADCs (`bringup::census_regs`, each read twice) with the last word written to each
/// register: over the registers written and live in neither read, without the status bits (`bringup::status_mask`) and
/// `READS_OTHERWISE`. Err when a read is not valid or the census does not hold the census's registers.
pub fn after_start(written: &[[Option<u16>; 0x80]; UNITS], census: &[b::CensusReads; 2]) -> Result<AfterStart, String> {
    let mut out = AfterStart::default();
    for (a, reads) in census.iter().enumerate() {
        b::check_census(a as u32, reads)?;
        for r in reads {
            let Some(w) = written[a][r.reg as usize] else {
                out.not_written += 1;
                continue;
            };
            if r.live() {
                out.live += 1;
                continue;
            }
            let otherwise = READS_OTHERWISE.iter().filter(|x| x.0 == r.reg).fold(0, |m, x| m | x.1);
            let mask = !(b::status_mask(r.reg) | otherwise);
            match b::bridge_value(r.words[0]) {
                Some(v) if (v ^ w) & mask == 0 => out.equal += 1,
                _ => out.differ.push(format!("ADC {} {:#04x}", a, r.reg)),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a field over another's bits, a value wider than its field, a word with bits in no field.
    #[test]
    fn every_word_is_its_fields_and_every_bit_in_one_field() {
        let all = BOOTSTRAP.iter().chain(TAIL.iter().flatten());
        for x in all {
            let mut covered = 0u16;
            for fl in x.fields {
                assert!(fl.hi >= fl.lo && fl.hi < 16, "{:#04x}", x.reg);
                assert_eq!(covered & fl.mask(), 0, "{:#04x}: fields overlap", x.reg);
                assert_eq!(fl.value as u32 >> (fl.hi - fl.lo + 1), 0, "{:#04x}: {} too wide", x.reg, fl.meaning);
                covered |= fl.mask();
            }
            assert_eq!(covered, 0xffff, "{:#04x}: bits in no field", x.reg);
        }
    }

    // Break it catches: the stock start's order (prologue, sweep, skipped registers) changed, a register twice in
    // the sweep, the OTP group's entries other than stock's ten.
    #[test]
    fn the_bootstrap_has_stocks_order() {
        let regs: Vec<u8> = BOOTSTRAP.iter().map(|x| x.reg).collect();
        assert_eq!(regs[..8], [0x63, 0x60, 0x5f, 0x00, 0x0a, 0x0e, 0x0f, 0x0d]);
        assert!(regs[8..].windows(2).all(|w| w[0] < w[1]), "the sweep goes up");
        let mut set = regs.clone();
        set.sort_unstable();
        set.dedup();
        assert_eq!(set.len(), 102);
        for skipped in [0x5a, 0x5c, 0x5d, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d] {
            assert!(!regs.contains(&skipped));
        }
        let otp: Vec<usize> = (0..110).filter(|&i| OTP_REGS.contains(&regs[i])).collect();
        assert_eq!(otp, [0, 1, 2, 100, 101, 102, 103, 104, 105, 106]);
        assert_eq!(regs[109], 0x6e);
        assert_eq!(counts().iter().sum::<usize>(), 110);
        assert_eq!(counts(), [29, 43, 28, 10], "named, stock value, stock value 0, OTP control");
    }

    // Break it catches (G-ACQ-11): a forbidden OTP bit set by the bootstrap, a bootstrap word in the group that is
    // not the stock start's level in the logical frame (0x60 bits 2 and 3 set, 4 and 12 clear; 0x5f bit 12 clear;
    // 0x64 bits 13 and 14 clear).
    #[test]
    fn the_otp_group_keeps_its_rules() {
        for &(i, reg, w) in &OTP_WIRE {
            assert_eq!((BOOTSTRAP[i].reg, BOOTSTRAP[i].wire()), (reg, w), "the fields compose stock's word at {}", i);
            check_write(reg, w, Some(i)).unwrap();
            assert!(check_write(reg, w ^ 1, Some(i)).is_err(), "another word at {}", i);
            assert!(check_write(reg, w, Some(i + 3)).is_err() || OTP_WIRE.contains(&(i + 3, reg, w)));
            assert!(check_write(reg, w, None).is_err(), "outside the bootstrap");
        }
        for x in BOOTSTRAP.iter().filter(|x| OTP_REGS.contains(&x.reg)) {
            assert!(x.fields.iter().all(|f| f.class == Otp));
            let l = x.logical();
            match x.reg {
                0x60 => assert_eq!(l & (1 << 4 | 1 << 12 | 0b1111), 0b1101),
                0x5f => assert_eq!(l & (1 << 12 | 1 << 11 | 3 << 9), 1 << 11),
                0x64 => assert_eq!(l, 0),
                _ => {}
            }
        }
        assert!(check_write(0x64, 1 << 13, Some(105)).is_err());
        assert!(check_write(0x64, 1 << 14, Some(105)).is_err());
        assert!(check_write(0x5f, 0x0800 | 1 << 12, Some(2)).is_err());
        assert!(check_write(0x60, 0x0c08 | 1 << 4, Some(1)).is_err());
        assert!(check_write(0x60, 0x0c08 | 1 << 12, Some(1)).is_err());
        assert!(check_write(0x5e, 0xffff, None).is_ok());
        for r in OTP_REGS {
            assert!(check_read(r).is_err());
        }
        assert!(check_read(0x5e).is_ok() && check_read(0x66).is_ok());
    }

    // Break it catches: a word that went out with `invert`'s inversion where stock writes raw, or without it
    // where its named fields are logical; the tail's per-ADC words swapped.
    #[test]
    fn named_words_have_the_stock_wire_words() {
        let at = |i: usize| BOOTSTRAP[i].wire();
        assert_eq!(BOOTSTRAP[21].reg, 0x0d);
        assert_eq!(at(21), 0x520f, "data mode 4 is (0x620f) ^ 0x3000");
        assert_eq!(BOOTSTRAP[92].reg, 0x54);
        assert_eq!((at(92), at(93)), (0x00c5, 0x0006), "the mode-3 mux's wire words");
        assert_eq!(BOOTSTRAP[27].wire(), 0, "QITRIM goes out 0");
        assert_eq!((TAIL[0][0].wire(), TAIL[1][0].wire()), (0x0d, 0x05));
        assert_eq!((TAIL[0][1].logical(), TAIL[1][1].logical()), (0x5721, 0x4721), "the stock start's final words");
        assert_eq!((TAIL[0][2].wire(), TAIL[1][2].wire()), (0, 0));
    }

    /// A fake board: per unit the ADC registers as written, the bridge's answer, a SYNC feedback edge, a line window,
    /// QADC done after a number of polls, the FPGA writes and reads in order.
    struct Board {
        regs: [[u16; 0x80]; UNITS],
        log: Vec<(char, u32, u32)>,
        answer: u32,
        control: u32,
        now: u64,
        /// Codes of register 6 at which bit 1 of register 7 reads 1, per unit.
        sync_high: [std::ops::Range<u16>; UNITS],
        /// Taps at which every line's feedback bit is set (the rest clear).
        window: std::ops::Range<u32>,
        qadc_after: usize,
        polls: usize,
        /// A stall of 3 s before the answer of this QADC poll (counted from 1).
        stall_at_poll: Option<usize>,
        /// Per unit and line a shift of `window`.
        shift: [[u32; LINES]; UNITS],
        invalid_at: Option<u8>,
        adc_reads: Vec<(usize, u8)>,
        adc_writes: Vec<(usize, u8, u16)>,
        /// Per unit and line the tap loaded (0x1018 writes with a group bit load the masked lines of the selected unit).
        taps: [[u32; LINES]; UNITS],
        /// Rising edges of the calibration pulse (0x1014 bit 2) so far, and a line whose feedback bit is inverted after
        /// this many: (pulses, unit, line).
        latches: usize,
        flip: Option<(usize, usize, usize)>,
        /// 0x1008 reads bit 29 set from this read on (counted from 1; 0: never), and the reads so far.
        ddr_ready_at: usize,
        ddr_reads: usize,
    }

    impl Board {
        fn new() -> Board {
            Board {
                regs: [[0; 0x80]; UNITS],
                log: Vec::new(),
                answer: 0,
                control: 0,
                taps: [[0; LINES]; UNITS],
                latches: 0,
                flip: None,
                ddr_ready_at: 1,
                ddr_reads: 0,
                now: 0,
                sync_high: [0..3, 0..5],
                window: 8..20,
                qadc_after: 2,
                polls: 0,
                stall_at_poll: None,
                shift: [[0; LINES]; UNITS],
                invalid_at: None,
                adc_reads: Vec::new(),
                adc_writes: Vec::new(),
            }
        }
    }

    impl Bus for Board {
        fn wr(&mut self, off: u32, v: u32) {
            self.log.push(('w', off, v));
            match off {
                0x3000 if v & 1 << 26 == 0 => {
                    let unit = if v & 1 << 24 != 0 { 0 } else { 1 };
                    let reg = (v >> 16 & 0x7f) as u8;
                    if v & 1 << 23 != 0 {
                        self.adc_reads.push((unit, reg));
                        let val = match reg {
                            0x07 => {
                                let code = self.regs[unit][6] >> 8 & 7;
                                if self.sync_high[unit].contains(&code) {
                                    2
                                } else {
                                    0
                                }
                            }
                            r if r >= 0x16 && (r - 0x16) % 8 == 0 => {
                                self.polls += 1;
                                if self.stall_at_poll == Some(self.polls) {
                                    self.now += 3_000_000;
                                }
                                if self.polls > self.qadc_after {
                                    0x44
                                } else {
                                    0x04
                                }
                            }
                            r => self.regs[unit][r as usize],
                        };
                        let valid = if self.invalid_at == Some(reg) { 0 } else { 1 << 16 };
                        self.answer = valid | val as u32;
                    } else {
                        self.adc_writes.push((unit, reg, v as u16));
                        self.regs[unit][reg as usize] = v as u16;
                    }
                }
                0x1014 => {
                    self.latches += (v & dl::LATCH != 0 && self.control & dl::LATCH == 0) as usize;
                    self.control = v;
                }
                0x1018 => {
                    let unit = if self.control >> 12 & 0xff == 2 { 1 } else { 0 };
                    for j in 0..GROUP {
                        for (g, base) in [(1 << 28, 0), (1 << 29, GROUP)] {
                            if v & g != 0 && v >> (12 + j) & 1 != 0 {
                                self.taps[unit][base + j] = v & 0x1ff;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        fn rd(&mut self, off: u32) -> u32 {
            self.log.push(('r', off, 0));
            match off {
                0x3004 => self.answer,
                0x1024 | 0x1028 => {
                    let unit = if self.control >> 12 & 0xff == 2 { 1 } else { 0 };
                    let first = if off == 0x1024 { 0 } else { GROUP };
                    (0..GROUP).fold(0, |w, j| {
                        let (line, tap) = (first + j, self.taps[unit][first + j]);
                        let s = self.shift[unit][line];
                        let mut bit = tap >= s && self.window.contains(&(tap - s));
                        if let Some((after, u, l)) = self.flip {
                            bit ^= self.latches > after && u == unit && l == line;
                        }
                        w | (bit as u32) << j
                    })
                }
                0x1030 => 0x0065_0065,
                0x1008 => {
                    self.ddr_reads += 1;
                    let ready = self.ddr_ready_at != 0 && self.ddr_reads >= self.ddr_ready_at;
                    0x0001_0001 | (ready as u32) << 29
                }
                _ => 0,
            }
        }
    }

    impl Io for Board {
        fn sleep_us(&mut self, us: u64) {
            self.log.push(('s', us as u32, 0));
            self.now += us;
        }
        fn now_us(&mut self) -> u64 {
            self.now += 1;
            self.now
        }
    }

    fn cal() -> Mode0 {
        Mode0 {
            offsets: std::array::from_fn(|i| i as i16 * 3 - 20),
            gains: std::array::from_fn(|i| i as i16 - 8),
            clocks: [100, 101, 102, 103, 110, 111, 112, 113],
            refs: [31, 30],
            delay: [500, 1, 0, 0],
            fine_gain: std::array::from_fn(|i| i as u32 % 4),
        }
    }

    fn started(board: &mut Board) -> Report {
        let (r, res) = run(board, &cal());
        res.unwrap();
        r
    }

    #[test]
    fn ch1_ch4_use_stock_banks_order_and_bypass() {
        use crate::mho::first_frame::PairInputs;
        let mut payload = vec![0; 0x790];
        let put = |buf: &mut [u8], at, value: i16| buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
        for i in 0..16 {
            put(&mut payload, 0x2a0 + 2 * i, 310 + i as i16);
            put(&mut payload, 0x020 + 2 * i, 10 + i as i16);
            put(&mut payload, 0x170 + 2 * i, 40 + i as i16);
            payload[0x4d0 + 4 * i] = if i < 8 { 1 } else { 2 };
            payload[0x590 + 4 * i] = if i < 8 { 0 } else { 3 };
        }
        for (at, code) in [(0x040, 71), (0x190, 81), (0x200, 201), (0x350, 301), (0x050, 21)] {
            put(&mut payload, at, code);
        }
        let mode = pair_fields(&payload, PairInputs::Ch1Ch4).unwrap();
        let fields = &mode.fields;
        assert_eq!((fields.offsets[0], fields.offsets[15]), (310, 325));
        assert_eq!(fields.gains, [10, 41, 12, 43, 14, 45, 16, 47, 18, 49, 20, 51, 22, 53, 24, 55]);
        assert_eq!((fields.clocks[0], fields.delay[0], fields.refs[0]), (71, 201, 21));
        assert_eq!(fields.fine_gain, [1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3, 3, 3, 3]);
        let mut io = Board::new();
        let r = started(&mut io);
        let (mut shadows, mut fpga) = (r.shadows, r.fpga);
        fpga.adjust = 0x11;
        let (at, log) = (io.adc_writes.len(), io.log.len());
        apply_pair(&mut io, &mut shadows, &mut fpga, &mode).unwrap();
        let writes = &io.adc_writes[at..];
        assert_eq!(&writes[..4], &[(0, 0x54, 0x9460), (0, 0x55, 4), (1, 0x54, 0x00c5), (1, 0x55, 6)]);
        assert_eq!(
            writes[6..22].iter().map(|&(u, r, _)| (u, r)).collect::<Vec<_>>(),
            [
                (0, 0x15),
                (0, 0x35),
                (1, 0x15),
                (1, 0x35),
                (0, 0x25),
                (0, 0x45),
                (1, 0x25),
                (1, 0x45),
                (0, 0x1d),
                (0, 0x3d),
                (1, 0x1d),
                (1, 0x3d),
                (0, 0x2d),
                (0, 0x4d),
                (1, 0x2d),
                (1, 0x4d),
            ]
        );
        assert_eq!(fpga.adjust, 0x10);
        let events = &io.log[log..];
        assert!(events.contains(&('w', FINE_GAIN, 0xffff_5555)));
        assert_eq!(events.iter().filter(|e| e.1 == ADJUST).copied().collect::<Vec<_>>(), [('w', ADJUST, 0x10)]);
        assert!(!events.iter().any(|e| e == &('s', BYPASS_WAIT_US as u32, 0) || (0x155c..=0x1570).contains(&e.1)));
        assert!(!writes.iter().any(|&(_, r, _)| OTP_REGS.contains(&r)));

        io.invalid_at = Some(0x01);
        let before = (shadows.clone(), fpga);
        let mut changed = mode;
        changed.fields.gains[0] += 1;
        assert!(apply_pair(&mut io, &mut shadows, &mut fpga, &changed).is_err());
        assert_eq!((shadows, fpga), before, "a partial mode never becomes applied state");
    }

    #[test]
    fn grouped_modes_select_checked_coefficients_and_write_mux_in_unit_order() {
        use crate::mho::first_frame::PairInputs;
        let mut payload = vec![0; 0x790];
        for i in 0..16 {
            for bank in 0..=10 {
                let at = 0x70 * bank + 2 * i;
                payload[at..at + 2].copy_from_slice(&(bank as i16 * 50 + i as i16).to_le_bytes());
            }
            for bank in 0..=4 {
                payload[0x20 + 0x70 * bank + 2 * i] = 10 * bank as u8 + i as u8;
            }
            for bank in 0..4 {
                payload[0x4d0 + 0x40 * bank + 4 * i] = bank as u8;
            }
        }
        payload[0x040] = 79;
        payload[0x200] = 84;
        let mux = [[0x9460, 4], [0x1803, 5], [0x3149, 0], [0x00c5, 6]];
        let mut io = Board::new();
        let r = started(&mut io);
        let (mut shadows, mut fpga) = (r.shadows, r.fpga);
        for (index, (mask, [a, b])) in
            [(3, [0, 1]), (5, [0, 2]), (9, [0, 3]), (6, [1, 2]), (10, [1, 3]), (12, [2, 3])].into_iter().enumerate()
        {
            let inputs = PairInputs::from_mask(mask).unwrap();
            assert_eq!(inputs.selector(), index + 4);
            let mode = pair_fields(&payload, inputs).unwrap();
            assert_eq!(mode.fields.offsets[15], (index as i16 + 4) * 50 + 15);
            assert_eq!(mode.fields.gains, std::array::from_fn(|i| (10 * [a, b][i % 2] + i) as i16));
            assert_eq!(mode.fields.fine_gain, std::array::from_fn(|i| [a, b][i / 8] as u32));
            assert_eq!((mode.fields.clocks[0], mode.fields.delay[0]), (79, 84));
            let at = io.adc_writes.len();
            apply_pair(&mut io, &mut shadows, &mut fpga, &mode).unwrap();
            assert_eq!(
                &io.adc_writes[at..at + 4],
                &[(0, 0x54, mux[a][0]), (0, 0x55, mux[a][1]), (1, 0x54, mux[b][0]), (1, 0x55, mux[b][1]),]
            );
        }
        let mode = quad_fields(&payload).unwrap();
        assert_eq!(mode.0.offsets[15], 515);
        assert_eq!(mode.0.gains, std::array::from_fn(|i| (10 * (i % 4) + i) as i16));
        assert_eq!(mode.0.fine_gain, std::array::from_fn(|i| (i / 4) as u32));
        assert_eq!((mode.0.clocks[0], mode.0.delay[0]), (79, 84));
        fpga.adjust = 0x111;
        let (at, log) = (io.adc_writes.len(), io.log.len());
        apply_quad_mode(&mut io, &mut shadows, &mut fpga, &mode).unwrap();
        let writes = &io.adc_writes[at..];
        assert_eq!(&writes[..4], &[(0, 0x54, 0x1860), (0, 0x55, 5), (1, 0x54, 0x0149), (1, 0x55, 6)]);
        assert_eq!([6, 10, 14, 18].map(|i| writes[i].1), [0x15, 0x1d, 0x25, 0x2d]);
        assert_eq!(fpga.adjust, 0x110);
        assert!(!io.log[log..]
            .iter()
            .any(|e| e == &('s', BYPASS_WAIT_US as u32, 0) || (0x155c..=0x1570).contains(&e.1)));
        assert!(!writes.iter().any(|&(_, r, _)| OTP_REGS.contains(&r)));
    }

    #[test]
    fn single_channel_modes_use_their_own_banks_and_mux() {
        let mut payload = vec![0; 0x790];
        for (mode, [o, g, c, d, f]) in [
            [0x000, 0x020, 0x040, 0x200, 0x4d0],
            [0x070, 0x090, 0x0b0, 0x270, 0x510],
            [0x0e0, 0x100, 0x120, 0x2e0, 0x550],
            [0x150, 0x170, 0x190, 0x350, 0x590],
        ]
        .into_iter()
        .enumerate()
        {
            let r = 0x50;
            for i in 0..16 {
                payload[o + 2 * i..o + 2 * i + 2].copy_from_slice(&(100 * mode as i16 + i as i16).to_le_bytes());
                payload[g + 2 * i..g + 2 * i + 2].copy_from_slice(&(10 * mode as i16 + i as i16).to_le_bytes());
                payload[f + 4 * i..f + 4 * i + 4].copy_from_slice(&(mode as u32).to_le_bytes());
            }
            payload[c..c + 2].copy_from_slice(&(20 * mode as i16).to_le_bytes());
            payload[c + 8..c + 10].copy_from_slice(&(20 * mode as i16 + 1).to_le_bytes());
            payload[r..r + 2].copy_from_slice(&17i16.to_le_bytes());
            payload[r + 2..r + 4].copy_from_slice(&18i16.to_le_bytes());
            payload[d..d + 2].copy_from_slice(&(30 * mode as i16).to_le_bytes());
            payload[d + 4..d + 6].copy_from_slice(&(30 * mode as i16 + 1).to_le_bytes());
        }
        for (mode, mux) in [[0x9460, 4], [0x1803, 5], [0x3149, 0], [0x00c5, 6]].into_iter().enumerate() {
            let channel = crate::mho::first_frame::AnalogChannel::from_index(mode).unwrap();
            let single = mode_fields(&payload, channel).unwrap();
            let m = &single.fields;
            assert_eq!(m.offsets[15], 100 * mode as i16 + 15);
            assert_eq!(m.gains[15], 10 * mode as i16 + 15);
            assert_eq!(m.clocks[0], 20 * mode as i16);
            assert_eq!(m.clocks[4], 20 * mode as i16 + 1);
            assert_eq!(m.refs, [17, 18]);
            assert_eq!(m.delay[0], 30 * mode as i16);
            assert_eq!(m.delay[2], 30 * mode as i16 + 1);
            assert_eq!(m.fine_gain, [mode as u32; 16]);
            let mut board = Board::new();
            let r = started(&mut board);
            let mut shadows = r.shadows;
            let mut fpga = r.fpga;
            let n = board.adc_writes.len();
            let l = board.log.len();
            apply_single_mode(&mut board, &mut shadows, &mut fpga, &single).unwrap();
            assert_eq!(
                board.adc_writes[n..n + 4],
                [(0, 0x54, mux[0]), (0, 0x55, mux[1]), (1, 0x54, mux[0]), (1, 0x55, mux[1])]
            );
            assert_eq!(fpga.adjust & OFFSET_BYPASS, OFFSET_BYPASS);
            assert!(board.log[l..].contains(&('s', BYPASS_WAIT_US as u32, 0)));
            assert!(board.adc_writes[n..].iter().all(|w| !OTP_REGS.contains(&w.1)));
        }
    }

    fn failed(board: &mut Board) -> (Report, String) {
        let (r, res) = run(board, &cal());
        (r, res.unwrap_err())
    }

    // Break it catches: a write to the OTP group outside the bootstrap, a read of the group, a forbidden bit set by
    // any step; the bootstrap not to both ADCs in pair order; the tail not after it.
    #[test]
    fn a_whole_start_keeps_the_otp_rules_and_stocks_order() {
        let mut board = Board::new();
        let r = started(&mut board);
        assert!(board.adc_reads.iter().all(|&(_, reg)| !OTP_REGS.contains(&reg)), "no read of the group");
        let otp: Vec<usize> =
            board.adc_writes.iter().enumerate().filter(|(_, w)| OTP_REGS.contains(&w.1)).map(|(i, _)| i).collect();
        assert_eq!(otp.len(), 20, "the bootstrap's ten, to both ADCs");
        assert!(otp.iter().all(|&i| i < 220), "all in the bootstrap");
        for (k, &(_, reg, w)) in board.adc_writes.iter().enumerate() {
            check_write(reg, w, (k < 220).then_some(k / 2)).unwrap();
        }
        for (i, x) in BOOTSTRAP.iter().enumerate() {
            assert_eq!(board.adc_writes[2 * i], (0, x.reg, x.wire()));
            assert_eq!(board.adc_writes[2 * i + 1], (1, x.reg, x.wire()));
        }
        let tail: Vec<(usize, u8)> = board.adc_writes[220..226].iter().map(|w| (w.0, w.1)).collect();
        assert_eq!(tail, [(0, 0), (1, 0), (0, 9), (1, 9), (0, 8), (1, 8)]);
        assert_eq!(r.sync, Some([2, 4]));
        assert_eq!(r.align.len(), 2);
        assert!(r.qadc_us.is_some());
        assert_eq!(r.adc_writes, board.adc_writes.len());
    }

    // Break it catches: the mode-0 corrections in another order or encoding (references XOR 0x2720, gains by quarters,
    // the bypass before the offsets, the sample clocks' intermediate words from the starting words, the clock delay
    // with a read each).
    #[test]
    fn the_mode0_corrections_are_stocks_sequence() {
        let mut board = Board::new();
        started(&mut board);
        let w = &board.adc_writes[226..226 + 2 + 16 + 16 + 8 + 2];
        assert_eq!(w[0], (0, 0x09, (0x5700 | 31) ^ 0x2720));
        assert_eq!(w[1], (1, 0x09, (0x4700 | 30) ^ 0x2720));
        let gains: Vec<(usize, u8)> = w[2..18].iter().map(|x| (x.0, x.1)).collect();
        assert_eq!(gains[..4], [(0, 0x15), (0, 0x35), (1, 0x15), (1, 0x35)]);
        assert_eq!(w[2].2, (-8i16 as u16) & 0x7f);
        assert_eq!(w[18], (0, 0x14, (-20i16 as u16) & 0x7ff));
        let clocks: Vec<u16> = w[34..42].iter().map(|x| x.2).collect();
        // unit 0: A into the seed 0x8000, C into the seed 0, B, D; every word XOR 0x8080
        assert_eq!(
            clocks[..4],
            [(0x8000 | 100) ^ 0x8080, 101 ^ 0x8080, (102 << 8 | 100) ^ 0x8080, (103 << 8 | 101) ^ 0x8080]
        );
        assert_eq!(w[42], (0, 0x01, 1 << 10 | 500));
        let bypass = board.log.iter().position(|x| x.1 == ADJUST).unwrap();
        let first_offset = board
            .log
            .iter()
            .position(|x| {
                x.1 == 0x3000
                    && x.2 >> 16 & 0x7f == 0x14
                    && x.2 & 1 << 23 == 0
                    && x.2 & 0xffff == ((-20i16 as u16) & 0x7ff) as u32
            })
            .unwrap();
        assert!(bypass < first_offset);
        assert_eq!(board.log[bypass].2, 1);
        assert!(board.log.contains(&('w', FINE_GAIN, 0xe4e4_e4e4)));
    }

    // Break it catches: the scan's carried bits at tap 0 or in the application, a tap written before the scan of both
    // units ended, the all-line selection wrong, the taps not each line's.
    #[test]
    fn the_line_training_carries_bits_only_in_the_scans_taps_1_to_31() {
        let mut board = Board::new();
        let r = started(&mut board);
        let delays: Vec<u32> = board.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1018).map(|x| x.2).collect();
        assert_eq!(delays.len(), 2 * 32 * 3 + 2 * 28 * 3);
        for (i, d) in delays[..192].iter().enumerate() {
            let tap = (i / 3) % 32;
            let carry = if tap == 0 { 0 } else { CARRY_SCAN };
            assert_eq!(d & CARRY_SCAN, carry);
            assert_eq!(d & 0x1ff, tap as u32);
            assert_eq!(d & 0x3fff_f000, if i % 3 == 1 { 0x3fff_f000 } else { 0 }, "every line, both groups");
        }
        assert!(delays[192..].iter().all(|d| d & CARRY_SCAN == 0));
        assert_eq!(delays[193], 0x1000_1000 | delays[192], "line 0: group bit 28, position bit 12");
        let lines = r.lines.unwrap();
        let rf = lines.reference.unwrap();
        assert_eq!((rf.center, rf.width, rf.polarity), (14, 12, true));
        assert!(lines.taps.iter().flatten().all(|g| g.unwrap().iter().all(|w| w.tap == 13 && w.width == 12)));
    }

    // Break it catches: a start that goes on without a SYNC edge, a training without a reference or with a failing
    // group, a QADC timeout, an invalid read; any tap or QADC write after such a failure.
    #[test]
    fn every_stock_failure_stops_the_start() {
        let mut b1 = Board::new();
        b1.sync_high[1] = 0..0;
        let (r, e) = failed(&mut b1);
        assert!(e.contains("no 1-to-0 edge on ADC 1"), "{}", e);
        assert!(r.lines.is_none());
        assert_eq!(b1.adc_writes.iter().skip(226).filter(|w| w.1 == 0x06).count(), 16, "the scan's writes, no code");

        let mut b2 = Board::new();
        b2.window = 0..0;
        let (_, e) = failed(&mut b2);
        assert!(e.contains("no reference"), "{}", e);
        let after_scan = b2.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1018).count();
        assert_eq!(after_scan, 192, "no tap application");

        let mut b3 = Board::new();
        b3.window = 8..32;
        let (_, e) = failed(&mut b3);
        assert!(e.contains("no reference"), "a run to the scan's end is no reference: {}", e);

        let mut b4 = Board::new();
        b4.qadc_after = usize::MAX;
        let (_, e) = failed(&mut b4);
        assert!(e.contains("QADC: ADC 0 core 0 not done"), "{}", e);
        let clears =
            b4.adc_writes.iter().filter(|w| (0x13..=0x4b).contains(&w.1) && (w.1 - 0x13) % 8 == 0 && w.2 == 0).count();
        assert_eq!(clears, 16, "only the bootstrap's zeros: no enable cleared after the timeout");

        let mut b5 = Board::new();
        b5.invalid_at = Some(0x01);
        let (r, e) = failed(&mut b5);
        assert!(e.contains("not valid"), "{}", e);
        assert_eq!(r.sync_seen, [[false; 8]; 2], "stopped at once");
        assert_eq!(b5.log.last(), Some(&('r', acq::ADC_SPI_READ, 0)), "the failing answer is the last bus event");
        assert_eq!(r.clock_delay, [None, None], "no read-back taken from a failed read");

        let mut b6 = Board::new();
        b6.shift[1][14..].iter_mut().for_each(|x| *x = 20);
        let (r, e) = failed(&mut b6);
        assert!(e.contains("no window for ADC 1 line 14"), "a late group fails: {}", e);
        assert!(r.lines.unwrap().taps[1][1].is_none());
        assert_eq!(b6.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1018).count(), 192, "no tap applied");

        let mut b7 = Board::new();
        b7.qadc_after = 0;
        b7.stall_at_poll = Some(16);
        let (r, e) = failed(&mut b7);
        assert!(e.contains("QADC: ADC 1 core 7 not done within 2 s"), "done after the limit fails: {}", e);
        assert!(r.qadc_us.is_none());
        let last = b7.adc_writes.last().unwrap();
        assert_eq!((last.1, last.2), (0x43, 0), "the last write clears core 6 of ADC 1, not core 7");
    }

    #[test]
    fn startup_window_search_uses_the_matching_run() {
        // fixed tap patterns: a reference from highs 8..=19
        let run_of = |lo: u32, hi: u32| -> [u32; TAPS] {
            std::array::from_fn(|t| if (lo..hi).contains(&(t as u32)) { 0x3fff } else { 0 })
        };
        let r = reference(&run_of(8, 20), 2).unwrap();
        assert_eq!(r, Reference { center: 14, polarity: true, left: 9, right: 19, width: 12, end: 20 });
        for (lo, hi, tap) in
            [(8, 20, Some(13)), (15, 20, Some(17)), (18, 22, Some(19)), (8, 13, Some(10)), (0, 0, None)]
        {
            assert_eq!(
                windows(&run_of(lo, hi), 0, &r).ok().map(|g| g.map(|w| w.tap)),
                tap.map(|t| [t; GROUP]),
                "{}..{}",
                lo,
                hi
            );
        }
        assert!(reference(&run_of(0, 0), 2).is_none());
        assert!(reference(&run_of(0, 20), 2).is_none(), "leading run");
        assert!(reference(&run_of(8, 16), 2).is_none(), "width 8");
        assert!(reference(&run_of(8, 17), 2).is_some(), "width 9");
        assert!(
            !reference(&std::array::from_fn(|t| if (8..20).contains(&t) { 0 } else { 0x3fff }), 2).unwrap().polarity
        );
        assert_eq!(feedback(0xffff, 0x3), 0xffff + (3 << 14), "added, not ORed");
    }

    // Break it catches: the second unit's search from 1 instead of after unit 0's code, an edge 0-to-1 taken.
    #[test]
    fn the_sync_delay_is_the_code_before_the_first_falling_edge() {
        let s = |high: std::ops::Range<usize>| std::array::from_fn(|i| high.contains(&i));
        assert_eq!(sync_delays(&[s(0..3), s(0..5)]), Ok([2, 4]));
        assert_eq!(sync_delays(&[s(0..3), s(0..2)]), Err(1), "unit 1 searches after unit 0's code");
        assert_eq!(sync_delays(&[s(0..3), s(2..3)]), Ok([2, 2]), "unit 1's code may equal unit 0's");
        assert_eq!(sync_delays(&[s(2..8), s(0..5)]), Err(0));
    }

    // Break it catches: the selections taken from other bits of the word written, the mismatch from another byte or
    // observation.
    #[test]
    fn the_alignment_selections_are_the_words_fields() {
        let at = |a: u32, c: u32| [a | c << 16, 0, 0, 0];
        let a = dl::CoreAlign { codes: [at(0x65, 0x66), at(0x65, 0x65)], words: [0x1214, 0x1111] };
        assert_eq!(selections(&a), [[4, 2], [1, 1]]);
        assert_eq!(mismatch(&a), [true, false]);
    }

    // Break it catches: the alignment shadow kept per unit (stock keeps one word for both), the enables written before
    // the selections, 0x1014 without its configuration byte.
    #[test]
    fn the_core_alignment_shares_one_word_for_both_units() {
        let mut board = Board::new();
        started(&mut board);
        let aligns: Vec<u32> = board.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1020).map(|x| x.2).collect();
        assert_eq!(aligns[..6], [0, 0, 0x0101, 0x1111, 0x1111, 0x1111]);
        assert_eq!(aligns[6..8], [0x0101, 0x0101], "the second pass disables, keeping the selections");
        let control: Vec<u32> = board.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1014).map(|x| x.2).collect();
        assert!(control.iter().any(|&v| v >> 24 == 0x14));
        assert!(control.iter().all(|&v| v & SELECT_START == SELECT_START));
    }

    // Break it catches: a field outside its range taken, a payload of another size taken, a value in the
    // message.
    #[test]
    fn cal_adc_fields_out_of_range_are_refused() {
        let mut p = vec![0u8; 1936];
        assert!(mode0(&p).is_ok());
        p[0x020..0x022].copy_from_slice(&64i16.to_le_bytes());
        assert_eq!(mode0(&p).unwrap_err(), "cal_adc.hex: core gain 0 outside -64 to 63");
        p[0x020..0x022].copy_from_slice(&(-64i16).to_le_bytes());
        p[0x4d0 + 4 * 15] = 4;
        assert_eq!(mode0(&p).unwrap_err(), "cal_adc.hex: fine-gain code 15 outside 0 to 3");
        p[0x4d0 + 4 * 15] = 3;
        p[0x202] = 8;
        assert_eq!(mode0(&p).unwrap_err(), "cal_adc.hex: coarse clock delay 0 outside 0 to 7");
        assert!(mode0(&p[..100]).is_err());
    }

    // Break it catches: a status bit or a bit known to read otherwise counted as a difference, a register not written
    // compared, an invalid census accepted.
    #[test]
    fn the_census_after_the_start_compares_only_what_was_written() {
        let mut written = [[None; 0x80]; UNITS];
        written[0][0x09] = Some(0x7001);
        written[0][0x16] = Some(0x0004);
        written[1][0x02] = Some(0x0000);
        let census: [b::CensusReads; 2] = std::array::from_fn(|a| {
            b::census_regs()
                .map(|reg| {
                    let v = match (a, reg) {
                        (0, 0x09) => 0x7701,
                        (0, 0x16) => 0x0044,
                        (1, 0x02) => 0x0001,
                        _ => 0,
                    };
                    b::CensusRead { reg, words: [1 << 16 | v, 1 << 16 | v] }
                })
                .collect()
        });
        let c = after_start(&written, &census).unwrap();
        assert_eq!(c.equal, 2);
        assert_eq!(c.differ, ["ADC 1 0x02"]);
        assert_eq!(c.not_written, 2 * 121 - 3);
        let mut bad = census.clone();
        bad[0][0].words[1] = 0;
        assert!(after_start(&written, &bad).is_err());
    }

    // Break it catches: calibration-derived words printed without `values`, a step's line missing.
    #[test]
    fn the_report_says_what_each_step_found() {
        let mut board = Board::new();
        let r = started(&mut board);
        let text = report_lines(&r, false).join("\n");
        assert!(text.contains("SYNC delay: ADC 0 code 2, ADC 1 code 4"), "{}", text);
        assert!(text.contains("high run of 12 taps from 8 to 19 (center 14)"), "{}", text);
        assert!(text.contains("the two core alignments chose the same selections"), "{}", text);
        assert!(text.contains("QADC: 16 of 16 cores done"), "{}", text);
        assert!(text.contains("ADC 0: as written"), "{}", text);
        assert!(!text.contains("0x1024/0x1028") && !text.contains("observations"), "{}", text);
        assert!(report_lines(&r, true).join("\n").contains("observations"));
    }

    // Break it catches: a bridge write with a wait after its second word (stock waits only between the two), a read
    // without its two waits.
    #[test]
    fn bridge_transfers_have_stocks_waits() {
        let mut board = Board::new();
        started(&mut board);
        let head: Vec<(char, u32)> = board.log[..5].iter().map(|x| (x.0, x.1)).collect();
        assert_eq!(head, [('w', 0x3000), ('s', 100), ('w', 0x3000), ('w', 0x3000), ('s', 100)]);
        let first_read = board.log.iter().position(|x| x.0 == 'r' && x.1 == acq::ADC_SPI_READ).unwrap();
        let ev: Vec<(char, u32)> = board.log[first_read - 4..=first_read].iter().map(|x| (x.0, x.1)).collect();
        assert_eq!(ev, [('w', 0x3000), ('s', 100), ('w', 0x3000), ('s', 100), ('r', 0x3004)]);
    }

    // Break it catches: a line's tap applied to another line, the selection of line 0 repeated, a unit's taps to the
    // other unit.
    #[test]
    fn each_line_gets_its_own_tap() {
        let mut board = Board::new();
        board.shift[1][27] = 2;
        board.shift[0][3] = 1;
        let r = started(&mut board);
        let delays: Vec<u32> = board.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1018).map(|x| x.2).collect();
        let lines = r.lines.unwrap();
        assert_eq!(lines.taps[1][1].unwrap()[13].tap, 15);
        assert_eq!(lines.taps[0][0].unwrap()[3].tap, 14);
        let comparisons: Vec<_> = lines.tap_comparison().collect();
        assert!(comparisons[0].contains("13/13 13/13 13/13 14/14"));
        assert!(comparisons[1].ends_with("13/13 15/15"));
        for u in 0..UNITS {
            for l in 0..LINES {
                let tap = match (u, l) {
                    (1, 27) => 15,
                    (0, 3) => 14,
                    _ => 13,
                };
                let k = 192 + 3 * (LINES * u + l);
                let sel = if l < 14 { 1 << 28 | 1 << (12 + l) } else { 1 << 29 | 1 << (12 + l - 14) };
                assert_eq!(delays[k..k + 3], [tap, tap | sel, tap], "ADC {} line {}", u, l);
            }
        }
        let selects: Vec<u32> =
            board.log.iter().filter(|x| x.0 == 'w' && x.1 == 0x1014).map(|x| x.2 >> 12 & 0xff).collect();
        assert!(selects.contains(&2));
    }

    /// The bus events from the last tap written to the first alignment word (the line check's place).
    fn check_events(board: &Board) -> Vec<(char, u32, u32)> {
        let last_tap = board.log.iter().rposition(|x| x.0 == 'w' && x.1 == 0x1018).unwrap();
        let first_align = board.log.iter().position(|x| x.0 == 'w' && x.1 == 0x1020).unwrap();
        board.log[last_tap + 1..first_align].to_vec()
    }

    // Break it catches: the check before the taps or after the alignment, a write the scan does not make (a tap, a
    // carried bit), a line judged against the other level, data mode 2 left on.
    #[test]
    fn every_line_is_checked_at_its_tap_with_the_scans_writes_only() {
        let mut board = Board::new();
        let r = started(&mut board);
        let c = r.line_check.unwrap();
        assert!(c.failed().is_empty());
        assert_eq!(c.pass, [[true; LINES]; UNITS]);
        let ev = check_events(&board);
        let reads: Vec<u32> = ev.iter().filter(|x| x.0 == 'r').map(|x| x.1).collect();
        assert_eq!(reads[reads.len() - 4..], [0x1024, 0x1028, 0x1024, 0x1028]);
        assert!(ev.iter().filter(|x| x.0 == 'w').all(|x| [0x3000, 0x1000, 0x1014].contains(&x.1)), "{:x?}", ev);
        let modes: Vec<u16> = board.adc_writes.iter().filter(|w| w.1 == 0x0d).map(|w| w.2).collect();
        let n = modes.len();
        // scan: mode 2, mode 4; check: mode 2, mode 4; then the alignments' and QADC's mode 4
        assert_eq!(modes[n - 10..n - 6], [0x550f, 0x550f, 0x520f, 0x520f], "{:x?}", modes);
        assert!(line_pass(0, 0, &Reference { polarity: false, ..reference_of_test() }).iter().all(|&p| p));
        assert!(line_pass(0, 0, &reference_of_test()).iter().all(|&p| !p));
    }

    // Break it catches: the repeated judgements with another write than the check's (a tap, a mode), the repeats after
    // data mode 4, a failure counted on another line than its index (a group 1 line), the high halfwords not counted,
    // repeats beyond the limit started, a run without the repeats that differs from `run`.
    #[test]
    fn the_repeated_line_check_counts_the_judgements_by_line() {
        let mut plain = Board::new();
        let mut zero = Board::new();
        started(&mut plain);
        run_with(&mut zero, &cal(), 0).1.unwrap();
        assert_eq!(plain.log, zero.log, "no repeats: the sequence of `run`");
        let mut board = Board::new();
        // ADC 1 line 20 (0x1028 bit 6) reads the other level from the 200th judgement after the scan on
        board.flip = Some((2 * TAPS + 2 + 200, 1, 20));
        let (r, res) = run_with(&mut board, &cal(), 1000);
        res.unwrap();
        let c = r.line_check_count.clone().unwrap();
        assert!(c.us >= 1000 && c.judgements[0] == c.judgements[1] && c.judgements[0] > 100, "{:?}", c.judgements);
        assert_eq!(c.failed[0], [0; LINES]);
        let mut want = [0; LINES];
        want[20] = c.judgements[1] - 100;
        assert_eq!(c.failed[1], want, "{:?}", c.failed[1]);
        assert_eq!((c.high[0], c.high[1]), ([0; LINES], [0; LINES]));
        let ev = check_events(&board);
        assert!(
            ev.iter().filter(|x| x.0 == 'w').all(|x| [0x3000, 0x1000, 0x1014].contains(&x.1)),
            "only the check's writes"
        );
        let modes: Vec<u16> = board.adc_writes.iter().filter(|w| w.1 == 0x0d).map(|w| w.2).collect();
        let n = modes.len();
        assert_eq!(modes[n - 10..n - 6], [0x550f, 0x550f, 0x520f, 0x520f], "{:x?}", modes);
        let mode4 = ev.iter().rposition(|x| x.0 == 'w' && x.1 == 0x3000 && x.2 >> 16 & 0x7f == 0x0d).unwrap();
        assert!(ev[..mode4].iter().filter(|x| x.0 == 'r' && x.1 == 0x1024).count() == 2 + 2 * c.judgements[0]);
        // after the check's own two judgements, each repeat is exactly the selection, the pulse and the two reads, then
        // data mode 4 (the bridge writes of both ADCs)
        let first = ev.iter().position(|x| x.0 == 'r' && x.1 == 0x1024).unwrap();
        let repeats = &ev[first + 8..];
        for (k, j) in repeats[..12 * c.judgements[0]].chunks(6).enumerate() {
            let u = (k % 2) as u32;
            let kinds: Vec<(char, u32)> = j.iter().map(|x| (x.0, x.1)).collect();
            assert_eq!(
                kinds,
                [('w', 0x1014), ('w', 0x1014), ('w', 0x1014), ('w', 0x1014), ('r', 0x1024), ('r', 0x1028)]
            );
            assert_eq!(j[0].2 >> 12 & 0xff, u + 1, "the selection of ADC {}", u);
            let latch: Vec<bool> = j[1..4].iter().map(|x| x.2 & dl::LATCH != 0).collect();
            assert_eq!(latch, [false, true, false], "the pulse");
            assert!(j[1..4].iter().all(|x| x.2 & !dl::LATCH == j[0].2 & !dl::LATCH));
        }
        let after = &repeats[12 * c.judgements[0]..];
        let writes: Vec<&(char, u32, u32)> = after.iter().filter(|x| x.0 != 's').take(4).collect();
        assert!(writes.iter().all(|x| x.0 == 'w' && x.1 == 0x3000 && x.2 >> 16 & 0x7f == 0x0d), "{:x?}", writes);
        let text = report_lines(&r, false).join("\n");
        assert!(
            text.contains(&format!("ADC 1 {} judgements of 28 lines, {} failed", c.judgements[1], want[20])),
            "{}",
            text
        );
        assert!(text.contains(&format!("lines with a failure: 20 ({})", want[20])), "{}", text);
        assert!(
            text.contains("ADC 0")
                && text.contains("lines with a failure: none; high-halfword bits set 0 (lines: none)")
        );
        let mut h = LineCheckCount::default();
        h.add(0, (0x0002_3fff, 0x2000_3fff), true);
        assert_eq!((h.high[0][1], h.high[0][27], h.high[0].iter().sum::<usize>()), (1, 1, 2));
        // a check that failed is not repeated: data mode 4 at once, the start stops
        let mut failing = Board::new();
        failing.flip = Some((2 * TAPS, 1, 5));
        let (r, res) = run_with(&mut failing, &cal(), 1000);
        assert!(res.unwrap_err().contains("ADC 1 line 5") && r.line_check_count.is_none());
        let reads = failing.log.iter().filter(|x| x.0 == 'r' && x.1 == 0x1024).count();
        assert_eq!(reads, 2 * TAPS + 2, "the scan's and the check's reads only");
        assert_eq!(failing.adc_writes.last().map(|w| (w.1, w.2)), Some((0x0d, 0x520f)), "data mode 4 again");
        let mut none = Board::new();
        let (_, res) = run_with(&mut none, &cal(), LINE_CHECK_LIMIT_US + 1);
        assert!(res.unwrap_err().contains("at most 600 s") && none.log.is_empty());
    }

    fn reference_of_test() -> Reference {
        Reference { center: 14, polarity: true, left: 9, right: 19, width: 12, end: 20 }
    }

    // Break it catches: a line that fails at its tap taken as passing, the core alignment after a failed check, data
    // mode 4 not restored by the check.
    #[test]
    fn a_line_that_fails_at_its_tap_stops_the_start() {
        let mut board = Board::new();
        board.flip = Some((2 * TAPS, 1, 5));
        let (r, e) = failed(&mut board);
        assert!(e.contains("1 of 56 lines") && e.contains("ADC 1 line 5"), "{}", e);
        assert_eq!(r.line_check.as_ref().unwrap().failed(), ["ADC 1 line 5"]);
        assert!(r.align.is_empty());
        assert!(!board.log.iter().any(|x| x.1 == 0x1020), "nothing aligned");
        assert_eq!(board.adc_writes.last().map(|w| (w.1, w.2)), Some((0x0d, 0x520f)), "data mode 4 again");
        let text = report_lines(&r, false).join("\n");
        assert!(text.contains("ADC 1 27 of 28 lines pass; FAILED: ADC 1 line 5"), "{}", text);
    }

    // Break it catches: a criterion met by fewer than every start, ten restarts counted with the first start, the stock
    // comparison claimed, a line under OOS's margin failing the start or left out of the spread's warning.
    #[test]
    fn the_s4_criteria_need_every_start_and_ten_restarts() {
        let mut board = Board::new();
        let r = started(&mut board);
        let good = summary(&r, true, true);
        assert_eq!(good.narrowest, [Some(12), Some(12)]);
        assert_eq!(good.lines_pass, Some(true));
        let (line, ok) = criteria(&vec![good.clone(); 11]);
        assert!(ok, "{}", line);
        assert!(line.contains("margin: narrowest run ADC 0 12 taps, ADC 1 12 taps (OOS's report"), "{}", line);
        assert!(!line.contains("at least 9 taps"), "the margin is no criterion: {}", line);
        assert!(line.ends_with("S4 passes once the owner's stock comparison agrees"), "{}", line);
        assert!(line.contains("10 restarts: met (10 done)"), "{}", line);
        assert!(line.contains(":CALibration:ADC:REG?: not checked here"), "{}", line);
        let (line, ok) = criteria(&vec![good.clone(); 10]);
        assert!(!ok && line.contains("10 restarts: UNMET (9 done)"), "{}", line);
        // a line under OOS's margin is reported and warned of, never a failure: stock accepts a line by its match
        let mut narrow = good.clone();
        narrow.narrowest[1] = Some(8);
        narrow.narrowest_lines[1] = vec![7, 12];
        narrow.thin[1] = vec![(7, 8), (12, 8)];
        let mut v = vec![good.clone(); 11];
        v[4] = narrow;
        let (line, ok) = criteria(&v);
        assert!(ok && line.contains("margin: narrowest run ADC 0 12 taps, ADC 1 8 taps"), "{}", line);
        assert!(start_ok(&v[4]).is_ok());
        assert!(start_ok(&good).is_ok());
        let m = margin_lines(&v[4]).join("\n");
        assert!(m.contains("ADC 1 8 taps on line(s) 7+12"), "{}", m);
        assert!(
            m.contains("WARNING: ADC 1 data line(s) 7 (8 taps), 12 (8 taps)") && m.contains("not a failure"),
            "{}",
            m
        );
        assert!(!margin_lines(&good).join("\n").contains("WARNING"));
        let w = spread_lines(&v).join("\n");
        assert!(w.contains("WARNING: ADC 1 data line(s) 7+12 under OOS's margin of 9 taps in 1 of 11 starts"), "{}", w);
        assert!(!spread_lines(std::slice::from_ref(&good)).join("\n").contains("WARNING"));
        assert!(!start_line(&good).contains("UNMET") && start_line(&good).contains("census 3 valid: met"));
        assert!(
            start_line(&v[4]).contains("every line passes at its applied tap: met") && !start_line(&v[4]).contains("9")
        );
        let mut other = good.clone();
        other.selections[1][0][1] = 4;
        assert!(criteria(&[other.clone()]).0.contains("both core alignments agree: UNMET (0 of 1"));
        let mut moved = good.clone();
        moved.taps.as_mut().unwrap()[0][3] += 2;
        moved.sync = Some([3, 4]);
        let s = spread_lines(&[good.clone(), moved, other]).join("\n");
        assert!(s.contains("SYNC codes: 2 distinct pair(s) over 3 of 3 starts (ADC 0 2 to 3, ADC 1 4 to 4)"), "{}", s);
        assert!(s.contains("taps: 1 of 56 lines took more than one tap over 3 starts, at most 2 taps apart"), "{}", s);
        assert!(s.contains("core alignment selections: 2 distinct"), "{}", s);
    }

    /// The FPGA events (no bridge traffic, no sleeps) from the tail's last bridge write to the first of the corrections.
    fn between_tail_and_corrections(board: &Board) -> Vec<(char, u32, u32)> {
        let bridge: Vec<usize> =
            board.log.iter().enumerate().filter(|(_, x)| x.0 == 'w' && x.1 == 0x3000).map(|(i, _)| i).collect();
        // 226 bridge writes (two words each) end the tail; the next bridge word is the first correction's
        board.log[bridge[2 * 226 - 1] + 1..bridge[2 * 226]].iter().filter(|x| x.0 != 's').copied().collect()
    }

    // Break it catches: the processing bootstrap left out, out of stock's order or with other words, a word not from
    // its shadow, the DDR test before it or after the corrections, the skip branch's memory-reset write lost.
    #[test]
    fn the_processing_bootstrap_and_the_ddr_test_come_between_the_tail_and_the_corrections() {
        let mut board = Board::new();
        let r = started(&mut board);
        let ev = between_tail_and_corrections(&board);
        let want: Vec<(char, u32, u32)> = vec![
            ('w', 0x1000, 1),
            ('w', 0x1000, 0),
            ('w', 0x1000, 0),
            ('w', 0x1000, 0x10),
            ('w', 0x1000, 0),
            ('w', 0x105c, 0x5555_5555),
            ('w', 0x1010, 0x2000_0000),
            ('w', 0x1014, 0x00f0_0001),
            ('w', 0x4004, 0x8000_0000),
            ('w', 0x4004, 0),
            ('r', 0x1498, 0),
            ('r', 0x14a0, 0),
            ('r', 0x14a4, 0),
            ('r', 0x14ac, 0),
            ('r', 0x14b4, 0),
            ('w', 0x1000, 0),
            ('r', 0x1008, 0),
        ];
        assert_eq!(ev, want);
        assert!(r.processing);
        assert_eq!(r.ddr, Some(Ddr { reads: 1, us: r.ddr.unwrap().us, ready: true }));
        assert_eq!(r.fpga.s105c, 0x5555_5555);
        assert_eq!((r.fpga.s1010, r.fpga.s4004, r.fpga.s1000), (0x2000_0000, 0, 0));
        assert_eq!(r.fpga.select >> 24, 0x14, "0x1014 as the second alignment leaves it");
        let w1000: Vec<u32> = board.log.iter().filter(|x| x.0 == 'w' && x.1 == SYNC).map(|x| x.2).collect();
        assert!(w1000.iter().all(|w| w & !0x13 == 0), "0x1000 bits 0, 1 and 4 only: {:x?}", w1000);
        // the corrections 1, the SYNC scan 16 and 1, the line scan 1, the line check 1, the alignments 2
        assert_eq!(w1000.iter().filter(|&&w| w == SYNC_BIT).count(), 22, "every sync from the shadow");
        let text = report_lines(&r, false).join("\n");
        assert!(
            text.contains("processing bootstrap: 10 writes") && text.contains("DDR ready (0x1008 bit 29) at read 1")
        );
        assert!(!report_lines(&r, false).join(" ").contains("00010001"), "the skip codes only with values");
    }

    // Break it catches: the DDR test given up before 201 reads or without the 50 ms between them, the start going on
    // without DDR (stock's block-RAM fallback), a write after the failed test.
    #[test]
    fn ddr_that_does_not_read_ready_stops_the_start() {
        let mut late = Board::new();
        late.ddr_ready_at = 5;
        let r = started(&mut late);
        assert_eq!(r.ddr.map(|d| (d.reads, d.ready)), Some((5, true)));
        let ev = between_tail_and_corrections(&late);
        assert_eq!(ev.iter().filter(|x| x.1 == DDR_STATUS).count(), 5);
        let mut never = Board::new();
        never.ddr_ready_at = 0;
        let (r, e) = failed(&mut never);
        assert!(e.starts_with("DDR not ready: 0x1008 bit 29 clear at all 201 reads over 10"), "{}", e);
        assert_eq!(r.ddr.map(|d| (d.reads, d.ready)), Some((201, false)));
        let waits = never.log.iter().filter(|x| x.0 == 's' && x.1 == DDR_WAIT_US as u32).count();
        assert_eq!(waits, 200);
        assert_eq!(never.adc_writes.len(), 226, "no correction written");
        assert_eq!(never.log.last(), Some(&('r', DDR_STATUS, 0)), "nothing after the last read");
        assert!(!never.log.iter().any(|x| x.0 == 'w' && x.1 == DDR_STATUS), "no block-RAM selection");
    }

    // Measure the line's own run at its tap, including a narrower left-only run.
    #[test]
    fn the_s4_window_is_each_lines_own_run_at_its_tap() {
        let w: [u32; TAPS] = std::array::from_fn(|t| if (8..13).contains(&t) { 1 } else { 0 });
        assert_eq!(run_at(&w, 0, 10, true), 5);
        assert_eq!(run_at(&w, 0, 8, true), 5);
        assert_eq!(run_at(&w, 0, 13, true), 0);
        assert_eq!(run_at(&w, 0, 13, false), 32 - 13);
        // a left-only match: the reference (bit 2) holds taps 8 to 19, line 5 only 7 to 11
        let words: [u32; TAPS] = std::array::from_fn(|t| {
            (((8..20).contains(&t) as u32) << 2)
                | (((7..12).contains(&t) as u32) << 5)
                | if (8..20).contains(&t) { 0x3fdb } else { 0 } & !(1 << 5)
        });
        let r = reference(&words, 2).unwrap();
        let g = windows(&words, 0, &r).unwrap();
        assert_eq!(g[5].width, 5);
        assert_eq!(run_at(&words, 5, g[5].tap, r.polarity), 5);
        let mut board = Board::new();
        let st = started(&mut board);
        assert_eq!(applied_runs(st.lines.as_ref().unwrap()), [Some(12), Some(12)]);
    }

    // Break it catches: a line of 9 taps at its tap warned of, a line of 8 not warned of or without its index and run,
    // the margin taken for a failure of the start.
    #[test]
    fn a_line_under_the_margin_is_a_warning_not_a_failure() {
        // a training whose ADC 1 line 20 (0x1028 bit 6) holds only taps 9 to 17 around its tap 13
        let mut board = Board::new();
        let mut st = started(&mut board);
        for (t, read) in st.lines.as_mut().unwrap().reads[1].iter_mut().enumerate() {
            if !(9..18).contains(&t) {
                read.1 &= !(1 << 6);
            }
        }
        let text = report_lines(&st, false).join("\n");
        assert!(text.contains("ADC 1 narrowest run of its own at the applied taps 9 taps"), "{}", text);
        assert!(text.contains("(OOS's margin report)"), "{}", text);
        assert!(!text.contains("WARNING"), "9 taps is not under the margin");
        assert!(summary(&st, true, true).thin.iter().all(Vec::is_empty));
        // line 20 over 8 taps: warned of, with its run
        for (t, read) in st.lines.as_mut().unwrap().reads[1].iter_mut().enumerate() {
            if t == 17 {
                read.1 &= !(1 << 6);
            }
        }
        let text = report_lines(&st, false).join("\n");
        assert!(text.contains("WARNING: ADC 1 data line(s) 20 (8 taps) hold the reference's level"), "{}", text);
        let s = summary(&st, true, true);
        assert_eq!(s.thin[1], [(20, 8)]);
        assert!(start_ok(&s).is_ok());
    }

    // Break it catches: the narrowest line named by another index than its feedback bit (lines 14 to 27 in 0x1028's
    // halfword, line n at bit n of the combined word), a tie reduced to one line, the per-line widths out of order, the
    // spread losing the narrowest line of a start.
    #[test]
    fn the_narrowest_lines_are_named_by_their_index() {
        let mut runs = [12usize; LINES];
        runs[17] = 9;
        assert_eq!(narrowest_lines(&runs), [17]);
        runs[3] = 9;
        assert_eq!((narrowest_lines(&runs), lines_text(&narrowest_lines(&runs))), (vec![3, 17], "3+17".to_string()));
        // a training whose ADC 1 line 20 (0x1028 bit 6) holds only taps 9 to 17 around its tap 13
        let mut board = Board::new();
        let mut st = started(&mut board);
        let l = st.lines.as_mut().unwrap();
        for (t, read) in l.reads[1].iter_mut().enumerate() {
            if !(9..18).contains(&t) {
                read.1 &= !(1 << 6);
            }
        }
        let r = line_runs(l);
        assert_eq!(r[0], Some([12; LINES]));
        let one = r[1].unwrap();
        assert_eq!((one[20], one.iter().filter(|&&w| w == 12).count()), (9, 27));
        let text = report_lines(&st, false).join("\n");
        assert!(text.contains("ADC 1 narrowest run of its own at the applied taps 9 taps, on line(s) 20"), "{}", text);
        assert!(
            text.contains("ADC 0 narrowest run of its own at the applied taps 12 taps, on line(s) 0+1+2"),
            "{}",
            text
        );
        let widths = "ADC 1 run at the applied tap, lines 0 to 27: 12 12 12 12 12 12 12 12 12 12 12 12 12 12 | 12 12 \
                      12 12 12 12 9 12";
        assert!(text.contains(widths), "{}", text);
        let s = summary(&st, true, true);
        assert_eq!(s.narrowest_lines[1], [20]);
        let mut other = s.clone();
        other.narrowest_lines[1] = vec![3, 20];
        let spread = spread_lines(&[s.clone(), other, s]).join("\n");
        assert!(
            spread.contains("narrowest line(s) at the applied taps, ADC 1, start by start: 20, 3+20, 20"),
            "{}",
            spread
        );
    }

    // Break it catches: an ADC start after a prerequisite read that was not valid; a census that goes on after an
    // answer without its valid bit or reads the OTP group.
    #[test]
    fn the_start_needs_every_read_before_it_and_the_census_stops_at_the_first_bad_one() {
        let ok = |r: u32| (r, 1 << 16);
        assert!(check_prerequisite(&(0..16).map(ok).collect::<Vec<_>>()).is_ok());
        let mut one_bad: Vec<(u32, u32)> = (0..16).map(ok).collect();
        one_bad[5].1 = 0;
        assert!(check_prerequisite(&one_bad).unwrap_err().contains("1 of 16"));
        assert!(check_prerequisite(&[]).is_err());

        let mut board = Board::new();
        let c = census_after(&mut board).unwrap();
        assert_eq!((c[0].len(), c[1].len()), (121, 121));
        assert!(board.adc_reads.iter().all(|r| !OTP_REGS.contains(&r.1)));
        assert_eq!(board.adc_reads.len(), 484);
        let mut bad = Board::new();
        bad.invalid_at = Some(0x20);
        let e = census_after(&mut bad).unwrap_err();
        assert!(e.contains("ADC 0 register 0x20"), "{}", e);
        assert_eq!(bad.log.last(), Some(&('r', acq::ADC_SPI_READ, 0)));
        assert_eq!(bad.adc_reads.len(), 2 * 0x20 + 1);
    }
}
