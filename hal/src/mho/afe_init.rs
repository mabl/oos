// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The front ends' set-up at the start (protocols/mho-acquisition.md, section 1.2): per chip OOS's own register image,
//! the chip's six efuse words read through register 0, and the chip's correction words, in the order the stock start
//! writes them. The pure parts: the image as named fields, the access sequence, the efuse words from the reads, the
//! checks. `oos-fpgad bringup --until afe` runs it, only when an owner starts it by hand.
//!
//! **The image is OOS's own source of the stock image.** Each field carries its name and what it does as far as that
//! is known (the range fields, the zero and bandwidth corrections the calibration files fill, the filter triplet);
//! where nothing explains the value, or a bit lies outside every named field, the field is still written at the stock image's value
//! (`Class::Stock`, gap G-ACQ-2): the goal is to understand each write, not to replace one that is not understood. The
//! six words the efuse replaces carry the stock image's placeholders (`Class::Efuse`). The two registers that select
//! the efuse word and bit, 0x2a and 0x2b, carry the stock image's field values (`Class::Carried`), so that every word
//! the efuse read sends is the word the stock start sends: what the chip's efuse does beyond the stock start's read
//! of it is not known, and the read is not to differ from the one the stock start makes at every power-on (the safety
//! note at `EFUSE_CODES`). The image therefore sends the stock image's words; with 0 in 0x2e [5:0] no filter path is
//! selected and the input does not reach the ADC (`filter_triplet`).
//!
//! **Verified on the unit** (an MHO984, hardware code 3). The order, the efuse sequence, the image's words and the
//! corrections are those of the stock start's front-end set-up.

/// The four front ends, one per channel, CH1 first (chip 0 is CH1). The stock start sets them up in this order, each
/// completely before the next.
pub const CHIPS: usize = 4;

/// How OOS's image comes by a field's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A value with a known meaning (a path's or range's state, an enable).
    Named,
    /// The stock image's value of a named field in a register that selects the efuse word or bit (0x2a, 0x2b): kept so
    /// that the efuse read's words are the stock start's. What the value does is not known beyond the field's role.
    Carried,
    /// The stock image's value of a field nothing explains at that value, or of bits outside every named field: on some
    /// paths it stays (input 0 keeps the bandwidth corrections of inputs 1 to 3, register 7 its bits 10 and 6), on others
    /// a range or bandwidth setting rewrites it before analog use. Written as stock writes it (the owner: follow stock,
    /// and explain as far as possible), gap G-ACQ-2, which names what stays unknown.
    Stock,
    /// The stock image's placeholder of a word the chip's efuse word and its correction replace before any range is set
    /// (`EFUSE_CODES`, `correction`); the placeholder itself has no known meaning (G-ACQ-2).
    Efuse,
}

impl Class {
    /// The gap entry of the build (docs/mainline-gaps.md) that records the class, None when nothing is given up.
    pub fn gap(self) -> Option<&'static str> {
        match self {
            Class::Named => None,
            Class::Carried => Some("G-ACQ-14"),
            Class::Stock | Class::Efuse => Some("G-ACQ-2"),
        }
    }
}

/// A field of a front-end register: bits `hi` to `lo`, the value OOS writes there, its class and what it is.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub reg: u8,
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

const fn f(reg: u8, hi: u8, lo: u8, value: u16, class: Class, meaning: &'static str) -> Field {
    Field { reg, hi, lo, value, class, meaning }
}

/// The image's registers, written in this order first.
pub const IMAGE_REGS: std::ops::RangeInclusive<u8> = 0x20..=0x37;

/// What each image register holds: the range fields, the zero corrections (`cal_afe_zero.hex`), the bandwidth
/// corrections (`cal_afe_bandwidth.hex`, with the field names of the `:CAL:AFE:BREG` command), the filter triplet, the
/// efuse read's selects. A register with no field in `IMAGE` is written 0, as the stock image writes it.
pub const ROLES: [(u8, &str); 24] = [
    (0x20, "Hz input gain [15:13] and [2:0] (KINV), bandwidth correction MCCTrim [6:4] (inputs 1 to 3)"),
    (0x21, "bandwidth corrections PKTRim [15:12], MHFHtrim [11:7], MHFLtrim [6:0] (inputs 1 to 3)"),
    (0x22, "bandwidth corrections LFTRim [15:8] (inputs 1 to 3) and DCTRim [7:0]"),
    (0x23, "Hz path select and input bits [13:11], zero correction First [10] and [9:0] (input 0)"),
    (0x24, "bandwidth correction COARseninv [9:0] (input 0)"),
    (0x25, "bandwidth correction FINeninv [9:0] (input 0)"),
    (0x26, "bits [15:11] the zero calibration sets, zero correction First [10] and [9:0] (inputs 1 to 3)"),
    (0x27, "offset DAC enable (bits 15 and 7), zero correction Sga [14:8] and [6:0] (1 MOhm)"),
    (0x28, "offset DAC code"),
    (0x29, "zero correction Vga [15:10], Hz VGA gain [9:8], Hz ATT gain [7:6], zero-calibration VGA output [3:0]"),
    (
        0x2a,
        "Hz SGAR [15:14], Hz SGA [13:12], HIZSga2 [11:10], efuse read bit 9, comparator [8], [6:5], bit select [2:0]",
    ),
    (0x2b, "buffer and Hz outputs (14, 11, 10); efuse read: bit 12, fuse type [9:8], word select [6:4], bit [3:0]"),
    (0x2c, "Lz ATT [15:14], Lz VGA [11:10], Lz zero correction Vga [9:4], Lz SGA [1:0]"),
    (0x2d, "Lz SGAR [15:14], Lz zero correction Sga [13:0]"),
    (0x2e, "MUXR [15:14], MUX [13:11], the filter triplet [7:6], [10:9], [5:0] (by bandwidth selector)"),
    (0x2f, "efuse word 0x57 with its correction; later HIZCctrim [6:5], low-impedance select bit 0"),
    (0x30, "efuse word 0x60 with its correction"),
    (0x31, "efuse word 0x61"),
    (0x32, "efuse word 0x62 with its correction; later the Lz zero correction Vga [13:8]"),
    (0x33, "efuse word 0x63"),
    (0x34, "efuse word 0x64 (five bits)"),
    (0x35, "zero correction Vga [11:9] and [8:0] (Hz input 0)"),
    (0x36, "Lz zero correction Vga [14:12], [11:5], [4:0]"),
    (0x37, "bandwidth field HFINv [15:12]"),
];

use Class::{Carried, Efuse, Named, Stock};

/// OOS's image: every field that is not 0 in the stock image, and the efuse words' registers. A bit in no field is 0, in
/// OOS's image and in the stock image alike.
pub const IMAGE: [Field; 29] = [
    f(0x20, 3, 3, 1, Stock, "outside every named field of 0x20 (input gain, MCCTrim); kept by every later write"),
    f(0x21, 11, 7, 21, Stock, "MHFHtrim, bandwidth correction of inputs 1 to 3 (cal_afe_bandwidth); stays on input 0"),
    f(0x21, 6, 0, 17, Stock, "MHFLtrim, bandwidth correction of inputs 1 to 3 (cal_afe_bandwidth); stays on input 0"),
    f(0x22, 15, 8, 90, Stock, "LFTRim, bandwidth correction of inputs 1 to 3 (cal_afe_bandwidth); stays on input 0"),
    f(0x23, 13, 11, 0b010, Named, "the high-impedance path's input bits (bit 12) as its path select sets them"),
    f(0x26, 15, 11, 6, Stock, "bits the zero calibration sets on inputs 1 to 3; kept on input 0; meaning unknown"),
    f(0x26, 9, 0, 512, Stock, "zero correction First magnitude of inputs 1 to 3, mid-field; stays on input 0"),
    f(0x27, 6, 0, 68, Stock, "zero correction SGA, lower field (1 MOhm); every 1 MOhm range's correction rewrites it"),
    f(0x29, 9, 8, 2, Named, "Hz VGA gain code 2, as the high-impedance path select sets it"),
    f(0x29, 7, 6, 2, Stock, "Hz ATT gain code; every 1 MOhm range rewrites it"),
    f(0x29, 3, 0, 2, Stock, "the zero calibration's VGA output select; ranges keep it; meaning unknown beyond that"),
    f(0x2a, 13, 12, 3, Carried, "Hz SGA gain code; every 1 MOhm range rewrites it"),
    f(0x2a, 11, 10, 3, Carried, "HIZSga2 (bandwidth calibration field 3); meaning unknown"),
    f(0x2a, 6, 5, 2, Carried, "the zero comparator's input select (the zero calibration sets 3 for its search)"),
    f(0x2b, 14, 14, 1, Named, "buffer on (bits 14, 11, 10 together; every range sets them)"),
    f(0x2b, 11, 10, 0b11, Named, "buffer on, and both high-impedance outputs on, as in every range setting"),
    f(
        0x2c,
        3,
        2,
        3,
        Stock,
        "outside every named field of 0x2c; the low-impedance select and every later write keep them",
    ),
    f(0x2e, 13, 11, 3, Stock, "MUX code; every range rewrites it"),
    f(0x2e, 10, 9, 3, Stock, "filter triplet, second code; the bandwidth selector's triplet replaces it"),
    f(0x2e, 8, 8, 1, Stock, "outside every named field of 0x2e; kept by every later write; meaning unknown"),
    f(0x2e, 7, 6, 3, Stock, "filter triplet, first code; the bandwidth selector's triplet replaces it"),
    f(
        0x2e,
        5,
        0,
        57,
        Stock,
        "filter triplet, third code, here one no bandwidth selector uses; the selector's triplet replaces it. Never \
         0: 0 selects no filter path and the input does not reach the ADC (bench A/B, G-ACQ-2)",
    ),
    f(0x2f, 15, 0, 0x5980, Efuse, "placeholder; efuse word 0x57 with its correction replaces it"),
    f(0x30, 15, 0, 0, Efuse, "placeholder; efuse word 0x60 with its correction replaces it"),
    f(0x31, 15, 0, 0, Efuse, "placeholder; efuse word 0x61 replaces it"),
    f(0x32, 15, 0, 0, Efuse, "placeholder; efuse word 0x62 with its correction replaces it"),
    f(0x33, 15, 0, 0x0088, Efuse, "placeholder; efuse word 0x63 replaces it"),
    f(0x34, 15, 0, 0x0009, Efuse, "placeholder; efuse word 0x64 replaces it"),
    f(0x37, 15, 12, 12, Stock, "HFINv (bandwidth calibration field 5); meaning unknown"),
];

/// Register 6, written after the image: the zero correction MUX, lower field
/// [6:0] and upper field [14:8], which every range's zero correction rewrites; bits 15 and 7 clear, as stock writes
/// them.
pub const REG6: u8 = 0x06;
pub const REG6_FIELDS: [Field; 1] =
    [f(REG6, 14, 8, 29, Stock, "zero correction MUX, upper field; every range's zero correction rewrites it")];
/// Register 7, written after register 6: coupling bit 15, input
/// mode [14:13] (0 here, as stock writes it), and two bits outside both that every later write keeps, meaning
/// unknown.
pub const REG7: u8 = 0x07;
pub const REG7_FIELDS: [Field; 3] = [
    f(REG7, 15, 15, 1, Named, "DC coupling (bit 15 set for DC)"),
    f(REG7, 10, 10, 1, Stock, "outside the mode and coupling fields; kept by every later write"),
    f(REG7, 6, 6, 1, Stock, "outside the mode and coupling fields; kept by every later write"),
];

/// A bandwidth selector's filter triplet in register 0x2e: bits 7:6, 10:9 and 5:0. The codes specify no frequency or transfer function; on the bench a 0 in bits 5:0 cut CH4's
/// input from the ADC and each code tried there (1, 2, 8, 11) passed it (G-ACQ-2); no selector's triplet has 0 there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Triplet {
    pub f76: u16,
    pub f109: u16,
    pub f50: u16,
}

/// Register 0x2e's filter fields.
pub const FILTER_REG: u8 = 0x2e;
pub const FILTER_MASK: u16 = 0x06ff;
pub const FILTER_PATH: u16 = 0x003f;

impl Triplet {
    /// The three codes in place.
    pub fn bits(&self) -> u16 {
        (self.f76 & 3) << 6 | (self.f109 & 3) << 9 | (self.f50 & 0x3f)
    }
}

const fn t(f76: u16, f109: u16, f50: u16) -> Triplet {
    Triplet { f76, f109, f50 }
}

/// The filter triplet of effective bandwidth selector `selector` (2 is the 20 MHz limit, 9 200 MHz, 10 250 MHz, 12 350
/// MHz, 14 500 MHz, 17 800 MHz, 18 1 GHz) on the high-impedance (1 MOhm) or the 50 Ohm path, as the stock system sets
/// it (the same for the four channels): every other selector takes 200 MHz's triplet. None for selector 7 and above
/// 27, which the stock system is **assumed** never to use.
pub fn filter_triplet(selector: u32, high_impedance: bool) -> Option<Triplet> {
    let (hz, lz) = match selector {
        7 | 28.. => return None,
        2 => (t(0, 0, 5), t(0, 0, 5)),
        10 => (t(3, 0, 8), t(3, 0, 8)),
        14 => (t(3, 3, 11), t(3, 3, 12)),
        17 | 18 => (t(3, 3, 27), t(3, 3, 27)),
        _ => (t(3, 2, 9), t(3, 2, 10)),
    };
    Some(if high_impedance { hz } else { lz })
}

/// The offset DAC's enable (register 0x27 bits 15 and 7, as the stock start enables it) and the DAC code written next
/// (0x28): midscale, not the zero of a range (that comes with the range).
pub const DAC_ENABLE_REG: u8 = 0x27;
pub const DAC_ENABLE: u16 = 1 << 15 | 1 << 7;
pub const DAC_REG: u8 = 0x28;
pub const DAC_MIDSCALE: u16 = 0x8000;

/// Register 0: the only one the stock start reads. Bit 0 is the efuse feedback while a word and bit are selected;
/// nothing else of it is known to be used here.
pub const STATUS_REG: u8 = 0x00;
pub const EFUSE_FEEDBACK: u16 = 1;

/// The efuse read's registers and bits, as the stock start uses them (the names are OOS's; their silicon meaning is
/// not known). 0x2b bits 9:8: the fuse type, set to 1 before the six words and to 0 after them, and set and cleared
/// again around each word. 0x2b [6:4]: the word select. 0x2b [3:0]
/// (0x2a [2:0] for the five-bit word): the bit select. 0x2b bit 12 and 0x2a bit 9: cleared before each feedback read
/// and never set by the stock system in normal use (only a calibration command that writes any word it is given
/// can).
pub const SEL_A: u8 = 0x2a;
pub const SEL_B: u8 = 0x2b;
pub const FUSE_TYPE_LOW: u16 = 1 << 8;
pub const FUSE_TYPE_HIGH: u16 = 1 << 9;
pub const FUSE_TYPE: u16 = FUSE_TYPE_LOW | FUSE_TYPE_HIGH;
pub const WORD_SELECT_SHIFT: u32 = 4;
pub const WORD_SELECT: u16 = 0x7 << WORD_SELECT_SHIFT;
pub const BIT_SELECT_B: u16 = 0xf;
pub const BIT_SELECT_A: u16 = 0x7;
pub const B_READ_CLEAR: u16 = 1 << 12;
pub const A_READ_CLEAR: u16 = 1 << 9;

/// The six efuse words in the order the stock start reads them, by their codes. The code never goes
/// on the wire: `efuse_index` makes the word index of it, which selects the word ((index + 1) & 7 in `WORD_SELECT`) and
/// names the register the corrected word goes to (0x20 + index).
///
/// Safety note (the efuse is permanent where it is programmed): the stock system is **assumed** never to write the
/// efuse. Its efuse read sets the fuse type and selects word and bit, clears 0x2b bit 12 and 0x2a bit 9 before each
/// read, and its only other access is the read of register 0. The stock system never sets 0x2b bit 12 or 0x2a bit 9 in
/// normal use (only a calibration command that writes any word it is given can); its other writes to 0x2a and 0x2b
/// (range, buffer, outputs, comparator, bandwidth fields) touch neither those bits nor the selects. As far as the stock
/// system's behaviour shows there is therefore no path that programs the efuse, and the read sends none of its words.
/// Without a data sheet that says nothing of the silicon, so OOS sends exactly the stock start's words here (the
/// image's 0x2a and 0x2b are the stock image's, `Class::Carried`), in its order, never anything else, never twice the
/// fuse type without the image before it, and never sets either of the two bits (tested).
pub const EFUSE_CODES: [u8; 6] = [0x57, 0x60, 0x61, 0x62, 0x63, 0x64];
/// The word index of the five-bit word (code 0x64), whose bit select is 0x2a [2:0].
pub const FIVE_BIT_INDEX: u8 = 20;

/// The word index of efuse code `code`; the stock start reads only indices 15 to 20 (None for another code).
pub fn efuse_index(code: u8) -> Option<u8> {
    let c = code as u32;
    let index = ((c & 0xf0).wrapping_sub(0x40) >> 1 | c & 0x0f) as u8;
    (15..=20).contains(&index).then_some(index)
}

/// How many feedback bits a word with index `index` has: 5 for the five-bit word, else 16.
pub fn efuse_bits(index: u8) -> u8 {
    if index == FIVE_BIT_INDEX {
        5
    } else {
        16
    }
}

/// The register a word with index `index` goes to.
pub fn efuse_reg(index: u8) -> u8 {
    0x20 + index
}

/// Register 0 reads per efuse read of a chip: 5 words of 16 bits and one of 5.
pub const EFUSE_READS: usize = 85;

/// The corrections the stock start applies to the efuse words before it writes them: 0x2f (code 0x57) with bits
/// 3:2 set, 0x30 (0x60) with bits 6:4 clear, 0x32 (0x62) with bits 15:14 replaced by 01; the others as read. What the
/// corrections do is not known (G-ACQ-14); they are the stock rule, applied to the chip's own words.
pub fn correction(words: &[u16; 6]) -> [(u8, u16); 6] {
    let w = |code: u8| words[EFUSE_CODES.iter().position(|&c| c == code).unwrap_or(0)];
    [
        (0x2f, w(0x57) | 0x000c),
        (0x30, w(0x60) & !0x0070),
        (0x31, w(0x61)),
        (0x32, w(0x62) & 0x3fff | 0x4000),
        (0x33, w(0x63)),
        (0x34, w(0x64)),
    ]
}

/// The word of image register `reg` (0 for a register outside the image or with no field).
pub fn image_word(reg: u8) -> u16 {
    word(&IMAGE, reg)
}

fn word(fields: &[Field], reg: u8) -> u16 {
    fields.iter().filter(|x| x.reg == reg).fold(0, |w, x| w | x.bits())
}

/// The image's (register, word) pairs in the order they are written.
pub fn image() -> Vec<(u8, u16)> {
    IMAGE_REGS.map(|r| (r, image_word(r))).collect()
}

/// One access of the sequence: a write of a whole register word, or a read of register 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Write(u8, u16),
    ReadStatus,
}

/// The register shadows of one chip as the sequence leaves them, and the accesses so far.
struct Seq {
    s: [u16; 0x40],
    ops: Vec<Op>,
}

impl Seq {
    fn write(&mut self, reg: u8, v: u16) {
        self.s[reg as usize] = v;
        self.ops.push(Op::Write(reg, v));
    }
    /// Clears `clear`, sets `set` in the shadow of `reg` and writes the whole word, as the stock system writes it.
    fn edit(&mut self, reg: u8, clear: u16, set: u16) {
        let v = self.s[reg as usize] & !clear | set;
        self.write(reg, v);
    }
    /// One efuse word as the stock start reads it: fuse type set (bit 8, then bit 9, two writes), 0x2a bit 9
    /// cleared, the word selected; per bit, ascending: the bit selected, 0x2b bit 12 cleared, 0x2a bit 9 cleared, a read
    /// of register 0; then the fuse type cleared (bit 8, then bit 9).
    fn efuse_word(&mut self, index: u8) {
        self.edit(SEL_B, 0, FUSE_TYPE_LOW);
        self.edit(SEL_B, 0, FUSE_TYPE_HIGH);
        self.edit(SEL_A, A_READ_CLEAR, 0);
        self.edit(SEL_B, WORD_SELECT, ((index as u16 + 1) & 7) << WORD_SELECT_SHIFT);
        for bit in 0..efuse_bits(index) as u16 {
            if index == FIVE_BIT_INDEX {
                self.edit(SEL_A, BIT_SELECT_A, bit);
            } else {
                self.edit(SEL_B, BIT_SELECT_B, bit);
            }
            self.edit(SEL_B, B_READ_CLEAR, 0);
            self.edit(SEL_A, A_READ_CLEAR, 0);
            self.ops.push(Op::ReadStatus);
        }
        self.edit(SEL_B, FUSE_TYPE_LOW, 0);
        self.edit(SEL_B, FUSE_TYPE_HIGH, 0);
    }
}

/// The stock start's accesses for one chip up to the efuse read's end, with OOS's image: the image (`IMAGE_REGS`
/// ascending), registers 6 and 7, the offset DAC enabled and set to midscale, the fuse type set to 1 (one write), the
/// six words of `EFUSE_CODES`, the fuse type cleared (one write). 321 writes and 85 reads of register 0.
/// The words written never depend on what is read. With the shadows it leaves.
fn read_seq() -> Seq {
    let mut q = Seq { s: [0; 0x40], ops: Vec::new() };
    for (r, w) in image() {
        q.write(r, w);
    }
    q.write(REG6, word(&REG6_FIELDS, REG6));
    q.write(REG7, word(&REG7_FIELDS, REG7));
    q.edit(DAC_ENABLE_REG, 0, DAC_ENABLE);
    q.write(DAC_REG, DAC_MIDSCALE);
    q.edit(SEL_B, 0, FUSE_TYPE);
    for code in EFUSE_CODES {
        q.efuse_word(efuse_index(code).expect("the six codes have indices 15 to 20"));
    }
    q.edit(SEL_B, FUSE_TYPE, 0);
    q
}

/// The accesses of one efuse read pass (`read_seq`).
pub fn read_pass() -> Vec<Op> {
    read_seq().ops
}

/// The six efuse words from the 85 reads of register 0 of a pass, in `EFUSE_CODES` order: bit 0 of each read, at the
/// bit then selected. None for another number of reads.
pub fn efuse_words(reads: &[u16]) -> Option<[u16; 6]> {
    if reads.len() != EFUSE_READS {
        return None;
    }
    let mut words = [0u16; 6];
    let mut it = reads.iter();
    for (k, code) in EFUSE_CODES.into_iter().enumerate() {
        let index = efuse_index(code)?;
        for bit in 0..efuse_bits(index) {
            words[k] |= (it.next()? & EFUSE_FEEDBACK) << bit;
        }
    }
    Some(words)
}

/// The register shadows of a chip after its set-up with efuse words `words`: the shadows the read sequence leaves
/// (including the selects it leaves in 0x2a and 0x2b, as the stock start leaves them) with the corrected words
/// (`correction`). Registers 0x06, 0x07 and `IMAGE_REGS`.
pub fn shadows_after(words: &[u16; 6]) -> Vec<(u8, u16)> {
    let q = read_seq();
    let mut s = q.s;
    for (r, w) in correction(words) {
        s[r as usize] = w;
    }
    [REG6, REG7].into_iter().chain(IMAGE_REGS).map(|r| (r, s[r as usize])).collect()
}

/// The front ends' bus as the set-up drives it: chip `chip` (0 to 3, CH1 first). A write or read that fails is
/// reported, never taken as done or as data.
pub trait Bus {
    fn write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String>;
    /// Register `reg`'s 16 bits.
    fn read(&mut self, chip: usize, reg: u8) -> Result<u16, String>;
}

/// What one efuse read pass of a chip saw: the six words, and bits 15:1 of register 0 (the same in every read of the
/// pass, else the pass fails).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pass {
    pub words: [u16; 6],
    pub status_rest: u16,
}

/// Runs one read pass (`read_pass`) on chip `chip`, counting each access in `writes` and `reads`. A write or read that
/// fails stops it at once (the bus cannot be trusted with the next word). Otherwise the pass runs to its end, the fuse
/// type cleared, whatever the reads give, and is judged after: it fails unless bits 15:1 of register 0 read the same in
/// all 85 reads (the stock start saw them unchanged throughout its reads; a change says the feedback is not that
/// register's bit 0 alone).
pub fn run_pass(bus: &mut impl Bus, chip: usize, writes: &mut usize, reads: &mut usize) -> Result<Pass, String> {
    let mut seen = Vec::with_capacity(EFUSE_READS);
    for op in read_pass() {
        match op {
            Op::Write(r, v) => {
                bus.write(chip, r, v).map_err(|e| format!("write of register {:#04x} failed: {}", r, e))?;
                *writes += 1;
            }
            Op::ReadStatus => {
                let v = bus.read(chip, STATUS_REG).map_err(|e| format!("read of register 0 failed: {}", e))?;
                *reads += 1;
                seen.push(v);
            }
        }
    }
    let words = efuse_words(&seen).ok_or_else(|| format!("{} reads of register 0, not {}", seen.len(), EFUSE_READS))?;
    let rest = |v: u16| v & !EFUSE_FEEDBACK;
    let changed = seen.iter().filter(|&&v| rest(v) != rest(seen[0])).count();
    if changed != 0 {
        return Err(format!(
            "bits 15:1 of register 0 changed in {} of {} reads during the efuse read: the feedback is not to be trusted",
            changed, EFUSE_READS
        ));
    }
    Ok(Pass { words, status_rest: rest(seen[0]) })
}

/// The set-up of one chip as the bring-up makes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub chip: usize,
    /// The efuse words, the same in both passes (the unit's own: printed only on request).
    pub words: [u16; 6],
    /// Bits 15:1 of register 0, the same in every read of both passes.
    pub status_rest: u16,
    pub writes: usize,
    pub reads: usize,
}

/// The set-up of chip `chip`: the efuse read twice, each pass the stock start's sequence from the image to the
/// fuse type cleared (`read_pass`; the image written again before the second, so that it sends the same words); the two
/// must give the same six words and the same bits 15:1 of register 0, else it fails before any correction word is
/// written. Then the corrected words (`correction`) to 0x2f to 0x34 in ascending order, the stock start's last
/// writes: the second pass and these are the stock start's set-up of the chip. 648 writes and 170 reads.
pub fn set_up_chip(bus: &mut impl Bus, chip: usize) -> Result<Chip, String> {
    let (mut writes, mut reads) = (0, 0);
    let first = run_pass(bus, chip, &mut writes, &mut reads).map_err(|e| format!("first efuse read: {}", e))?;
    let second = run_pass(bus, chip, &mut writes, &mut reads).map_err(|e| format!("second efuse read: {}", e))?;
    let differ: Vec<String> =
        (0..6).filter(|&k| first.words[k] != second.words[k]).map(|k| format!("{:#04x}", EFUSE_CODES[k])).collect();
    if !differ.is_empty() {
        return Err(format!(
            "the two efuse reads differ in {} of 6 words (codes {}); no correction word written",
            differ.len(),
            differ.join(", ")
        ));
    }
    if first.status_rest != second.status_rest {
        return Err(
            "bits 15:1 of register 0 read otherwise in the second efuse read; no correction word written".into()
        );
    }
    for (k, (r, w)) in correction(&second.words).into_iter().enumerate() {
        bus.write(chip, r, w).map_err(|e| {
            format!(
                "correction write of register {:#04x} failed ({} of 6 correction words written before): {}",
                r, k, e
            )
        })?;
        writes += 1;
    }
    Ok(Chip { chip, words: second.words, status_rest: second.status_rest, writes, reads })
}

/// The set-up of the four chips in the stock order, each completely before the next, `done` called for each that
/// passed; the first that fails ends it, with the chips before it set up and no set-up write to those after it:
/// (chip, reason).
pub fn set_up_all(bus: &mut impl Bus, mut done: impl FnMut(&Chip)) -> Result<Vec<Chip>, (usize, String)> {
    (0..CHIPS)
        .map(|c| {
            let chip = set_up_chip(bus, c).map_err(|e| (c, e))?;
            done(&chip);
            Ok(chip)
        })
        .collect()
}

/// The one hardware code the set-up runs on: the stock start's set-up and its efuse use are known from the units of
/// that code only.
pub const HW_CODE: u32 = 3;

/// Whether the set-up may run with hardware code `given` (`--hw-code`) and the straps' code `straps` (None when they
/// could not be read): only when both are `HW_CODE`.
pub fn check_code(given: u32, straps: Option<u32>) -> Result<(), String> {
    match straps {
        None => Err("the hardware-code straps could not be read".into()),
        Some(s) if s != given => Err(format!("the straps read hardware code {}, not the code {} given", s, given)),
        Some(HW_CODE) => Ok(()),
        Some(c) => Err(format!("hardware code {}: the front ends' set-up is established on code {} only", c, HW_CODE)),
    }
}

/// Register 0 of the four chips as the report prints it: bits 15:1 (bit 0, the efuse feedback, only with `values`).
/// Reported, never taken to show a set-up: the stock start reads the same bits before and during its own.
pub fn status_line(words: &[u16], values: bool) -> String {
    let w: Vec<String> = words
        .iter()
        .enumerate()
        .map(|(c, &v)| format!("CH{} {:#06x}", c + 1, if values { v } else { v & !EFUSE_FEEDBACK }))
        .collect();
    format!(
        "{} ({}; reported only, no sign of a set-up)",
        w.join(", "),
        if values { "16 bits" } else { "bits 15:1, bit 0 (the efuse feedback) left out" }
    )
}

/// The report of a chip that passed: counts, and the efuse words only with `values` (they are the unit's).
pub fn chip_line(c: &Chip, values: bool) -> String {
    let mut s = format!(
        "front end CH{}: passed: the efuse read twice, the six words the same both times, {} of {} reads of register 0 \
         with bits 15:1 the same in all; {} writes",
        c.chip + 1,
        c.reads,
        2 * EFUSE_READS,
        c.writes
    );
    if values {
        let w: Vec<String> = EFUSE_CODES.iter().zip(c.words).map(|(k, v)| format!("{:#04x}={:#06x}", k, v)).collect();
        s += &format!("; efuse {}", w.join(" "));
    }
    s
}

/// The front ends' bus on the GPIO lines of OOS's device tree, as the stock system drives it
/// (protocols/mho-acquisition.md, section 8): SPI mode 0, MSB first, about 5 us half period; a write is 24 clocks
/// (register, data high, data low), a read 32 (the register with bit 7, then 24 bits of which the first 16 are the
/// value, the third byte clocked and left, as the stock system reads it). Chip `chip` (CH1 first) is on chip select
/// `acq::afe::CS_NAMES[chip]` (`spi_afe_cs_3` for CH1). Unlike the DHO800/DHO900's bus (`dho::afe::GpioAfe`), every
/// line operation that fails is returned.
#[cfg(target_os = "linux")]
pub struct GpioBus {
    sclk: crate::dho::gpio::Line,
    mosi: crate::dho::gpio::Line,
    miso: crate::dho::gpio::Line,
    cs: [crate::dho::gpio::Line; CHIPS],
}

#[cfg(target_os = "linux")]
impl GpioBus {
    pub fn open() -> Result<GpioBus, String> {
        use crate::dho::gpio::Line;
        use crate::mho::acq::afe;
        let out = |n: &str, v: bool| Line::output(n, v).map_err(|e| format!("{}: {}", n, e));
        let cs = |c: usize| out(afe::CS_NAMES[c], true);
        Ok(GpioBus {
            sclk: out(afe::SCLK_NAME, false)?,
            mosi: out(afe::MOSI_NAME, false)?,
            miso: Line::input(afe::MISO_NAME).map_err(|e| format!("{}: {}", afe::MISO_NAME, e))?,
            cs: [cs(0)?, cs(1)?, cs(2)?, cs(3)?],
        })
    }
    fn half() {
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_micros(5) {
            std::hint::spin_loop();
        }
    }
    fn set(l: &crate::dho::gpio::Line, v: bool) -> Result<(), String> {
        l.set(v).map_err(|e| e.to_string())?;
        Self::half();
        Ok(())
    }
    fn byte_out(&self, v: u8) -> Result<(), String> {
        Self::set(&self.sclk, false)?;
        for i in (0..8).rev() {
            Self::set(&self.mosi, (v >> i) & 1 != 0)?;
            Self::set(&self.sclk, false)?;
            Self::set(&self.sclk, true)?;
        }
        Self::set(&self.sclk, false)
    }
    fn byte_in(&self) -> Result<u8, String> {
        let mut v = 0u8;
        Self::set(&self.sclk, false)?;
        for _ in 0..8 {
            Self::set(&self.sclk, false)?;
            Self::set(&self.sclk, true)?;
            v = (v << 1) | self.miso.get().map_err(|e| e.to_string())? as u8;
        }
        Self::set(&self.sclk, false)?;
        Ok(v)
    }
    /// The chip select of chip `chip`, low for `frame`, then high again (also when the frame failed).
    fn framed<T>(&self, chip: usize, frame: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let cs = self.cs.get(chip).ok_or("no such chip")?;
        Self::set(cs, false)?;
        let r = frame();
        let end = Self::set(cs, true);
        let v = r?;
        end.map(|_| v)
    }
}

#[cfg(target_os = "linux")]
impl Bus for GpioBus {
    fn write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
        self.framed(chip, || {
            self.byte_out(reg)?;
            self.byte_out((value >> 8) as u8)?;
            self.byte_out(value as u8)
        })
    }
    fn read(&mut self, chip: usize, reg: u8) -> Result<u16, String> {
        self.framed(chip, || {
            self.byte_out(reg | crate::mho::acq::afe::READ)?;
            let hi = self.byte_in()? as u16;
            let lo = self.byte_in()? as u16;
            self.byte_in()?;
            Ok(hi << 8 | lo)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake bus: records every access per chip, answers register 0 with `status` and the efuse bit of `fuse` that the
    /// current selects address (word from 0x2b [6:4], bit from 0x2b [3:0] or 0x2a [2:0]), and can fail at an access.
    #[derive(Default)]
    struct Fake {
        ops: Vec<(usize, Op)>,
        sel: [[u16; 2]; CHIPS],
        status: u16,
        /// per chip the words by word select ((index + 1) & 7)
        fuse: [[u16; 8]; CHIPS],
        fail_at: Option<usize>,
        /// a read after which the status bits 15:1 change
        flip_after: Option<usize>,
        /// toggles the fuse words between passes (the n-th fuse-type set of the whole run flips bit 0 of word 0)
        unstable: bool,
        reads: usize,
    }

    impl Fake {
        fn tick(&mut self) -> Result<(), String> {
            if self.fail_at == Some(self.ops.len()) {
                return Err("line failed".into());
            }
            Ok(())
        }
    }

    impl Bus for Fake {
        fn write(&mut self, chip: usize, reg: u8, value: u16) -> Result<(), String> {
            self.tick()?;
            self.ops.push((chip, Op::Write(reg, value)));
            match reg {
                SEL_A => self.sel[chip][0] = value,
                SEL_B => {
                    if self.unstable && value & FUSE_TYPE == FUSE_TYPE && self.sel[chip][1] & FUSE_TYPE == 0 {
                        self.fuse[chip][0] ^= 1;
                    }
                    self.sel[chip][1] = value
                }
                _ => {}
            }
            Ok(())
        }
        fn read(&mut self, chip: usize, reg: u8) -> Result<u16, String> {
            self.tick()?;
            assert_eq!(reg, STATUS_REG, "only register 0 is read");
            self.ops.push((chip, Op::ReadStatus));
            self.reads += 1;
            let [a, b] = self.sel[chip];
            let word = ((b & WORD_SELECT) >> WORD_SELECT_SHIFT) as usize;
            let bit = if word == ((FIVE_BIT_INDEX as usize + 1) & 7) { a & BIT_SELECT_A } else { b & BIT_SELECT_B };
            let flip = self.flip_after.is_some_and(|n| self.reads > n) as u16;
            Ok(self.status ^ flip << 4 | (self.fuse[chip][word] >> bit) & 1)
        }
    }

    fn words_of(fuse: &[u16; 8]) -> [u16; 6] {
        EFUSE_CODES.map(|c| {
            let i = efuse_index(c).unwrap();
            fuse[(i as usize + 1) & 7] & ((1u32 << efuse_bits(i)) - 1) as u16
        })
    }

    // Break it catches: a field outside its register's bits, two fields over the same bits, a field outside the image
    // and registers 6 and 7, a register of the image without its role.
    #[test]
    fn every_field_is_in_its_register_and_no_two_overlap() {
        let all: Vec<&Field> = IMAGE.iter().chain(&REG6_FIELDS).chain(&REG7_FIELDS).collect();
        for x in &all {
            assert!(x.hi >= x.lo && x.hi < 16, "{:?}", x);
            assert_eq!(x.value << x.lo & !x.mask(), 0, "value fits: {:?}", x);
            assert!(IMAGE_REGS.contains(&x.reg) || x.reg == REG6 || x.reg == REG7, "{:?}", x);
            assert!(!x.meaning.is_empty());
        }
        for (i, x) in all.iter().enumerate() {
            for y in &all[i + 1..] {
                assert!(x.reg != y.reg || x.mask() & y.mask() == 0, "{:?} {:?}", x, y);
            }
        }
        let roles: Vec<u8> = ROLES.iter().map(|r| r.0).collect();
        assert_eq!(roles, IMAGE_REGS.collect::<Vec<_>>());
    }

    // Break it catches: a stock-valued or efuse field without its gap, a carried field outside the selection
    // registers, the efuse words' registers not whole, a field at 0 that the stock image sets (every field listed is
    // one the stock image sets: OOS's image is the stock image's 51 set bits in 0x20..0x37 and 7 in registers 6 and 7).
    #[test]
    fn stock_and_efuse_fields_name_their_gap_and_the_image_has_the_stock_bits() {
        for x in IMAGE.iter().chain(&REG6_FIELDS).chain(&REG7_FIELDS) {
            match x.class {
                Class::Stock | Class::Efuse => assert_eq!(x.class.gap(), Some("G-ACQ-2")),
                Class::Carried => assert_eq!(x.class.gap(), Some("G-ACQ-14")),
                Class::Named => assert_eq!(x.class.gap(), None),
            }
            if x.class == Class::Carried {
                assert!(x.reg == SEL_A || x.reg == SEL_B, "only the selection registers carry stock values: {:?}", x);
            }
            if x.class != Class::Efuse {
                assert_ne!(x.value, 0, "a field listed is one the stock image sets: {:?}", x);
            }
        }
        for code in EFUSE_CODES {
            let reg = efuse_reg(efuse_index(code).unwrap());
            let fx: Vec<&Field> = IMAGE.iter().filter(|x| x.reg == reg).collect();
            assert_eq!(fx.len(), 1);
            assert_eq!((fx[0].class, fx[0].mask()), (Class::Efuse, 0xffff));
        }
        let ones = |w: u16| w.count_ones();
        assert_eq!(image().iter().map(|&(_, w)| ones(w)).sum::<u32>(), 51);
        assert_eq!(ones(word(&REG6_FIELDS, REG6)) + ones(word(&REG7_FIELDS, REG7)), 7);
        assert_ne!(image_word(FILTER_REG) & FILTER_PATH, 0, "the image never starts a chip with no filter path");
    }

    // Break it catches, independently of the bit count: a stock-valued field or placeholder at another value or place
    // (the values the stock start writes, field by field).
    #[test]
    fn the_stock_valued_fields_hold_the_stock_values() {
        let got: Vec<(u8, u8, u8, u16)> = IMAGE
            .iter()
            .chain(&REG6_FIELDS)
            .chain(&REG7_FIELDS)
            .filter(|x| matches!(x.class, Class::Stock | Class::Efuse) && x.value != 0)
            .map(|x| (x.reg, x.hi, x.lo, x.value))
            .collect();
        let want: [(u8, u8, u8, u16); 22] = [
            (0x20, 3, 3, 1),
            (0x21, 11, 7, 21),
            (0x21, 6, 0, 17),
            (0x22, 15, 8, 90),
            (0x26, 15, 11, 6),
            (0x26, 9, 0, 0x200),
            (0x27, 6, 0, 0x44),
            (0x29, 7, 6, 2),
            (0x29, 3, 0, 2),
            (0x2c, 3, 2, 3),
            (0x2e, 13, 11, 3),
            (0x2e, 10, 9, 3),
            (0x2e, 8, 8, 1),
            (0x2e, 7, 6, 3),
            (0x2e, 5, 0, 0x39),
            (0x2f, 15, 0, 0x5980),
            (0x33, 15, 0, 0x0088),
            (0x34, 15, 0, 0x0009),
            (0x37, 15, 12, 0xc),
            (REG6, 14, 8, 0x1d),
            (REG7, 10, 10, 1),
            (REG7, 6, 6, 1),
        ];
        assert_eq!(got, want);
    }

    // Break it catches: a bandwidth class (or the switch's default) with filter code 0 in bits 5:0 (the input cut off,
    // the S5 bench), a code outside its field, the two paths swapped for 500 MHz, the classes without a filter path
    // given a triplet; 800 MHz's and 1 GHz's triplet in place (0x06db).
    #[test]
    fn every_bandwidth_class_has_a_filter_path() {
        for sel in 0..=27u32 {
            for hz in [true, false] {
                let Some(tr) = filter_triplet(sel, hz) else {
                    assert_eq!(sel, 7);
                    continue;
                };
                assert_ne!(tr.f50, 0, "selector {} {}", sel, hz);
                assert!(tr.f76 < 4 && tr.f109 < 4 && tr.f50 < 64);
                assert_eq!(tr.bits() & !FILTER_MASK, 0);
            }
        }
        assert_eq!(filter_triplet(28, true), None);
        assert_eq!(filter_triplet(14, true), Some(Triplet { f76: 3, f109: 3, f50: 11 }));
        assert_eq!(filter_triplet(14, false).unwrap().bits(), 0x06cc);
        assert_eq!(
            (filter_triplet(17, true).unwrap().bits(), filter_triplet(18, false).unwrap().bits()),
            (0x06db, 0x06db)
        );
        assert_eq!(filter_triplet(2, true).unwrap().bits(), 5);
        assert_eq!(filter_triplet(0, true), filter_triplet(9, true), "every other selector takes 200 MHz's");
    }

    // Break it catches: an image that sets an efuse-read bit, a select or the fuse type in 0x2a/0x2b before the read,
    // a DAC enable or midscale in the image instead of their own writes.
    #[test]
    fn the_image_leaves_the_efuse_read_bits_clear() {
        assert_eq!(image_word(SEL_B) & (FUSE_TYPE | B_READ_CLEAR | WORD_SELECT | BIT_SELECT_B), 0);
        assert_eq!(image_word(SEL_A) & (A_READ_CLEAR | BIT_SELECT_A), 0);
        assert_eq!(image_word(DAC_ENABLE_REG) & DAC_ENABLE, 0);
        assert_eq!(image_word(DAC_REG), 0);
        assert_eq!(image().len(), 24);
        assert!(image().windows(2).all(|w| w[1].0 == w[0].0 + 1));
    }

    #[test]
    fn efuse_indices_are_the_stock_starts() {
        let ix: Vec<u8> = EFUSE_CODES.iter().map(|&c| efuse_index(c).unwrap()).collect();
        assert_eq!(ix, [15, 16, 17, 18, 19, 20]);
        assert_eq!(ix.iter().map(|&i| efuse_reg(i)).collect::<Vec<_>>(), [0x2f, 0x30, 0x31, 0x32, 0x33, 0x34]);
        assert_eq!(ix.iter().map(|&i| efuse_bits(i) as usize).sum::<usize>(), EFUSE_READS);
        assert_eq!(efuse_index(0x56), None, "index 14: not read");
        assert_eq!(efuse_index(0x65), None);
        assert_eq!(efuse_index(0x00), None, "the subtraction wraps before narrowing");
    }

    // Break it catches: another order, a missing or extra access, a write between reads that depends on a read, the
    // fuse type set twice or not cleared, a select at another place.
    #[test]
    fn a_pass_is_the_stock_starts_order() {
        let ops = read_pass();
        let writes: Vec<(u8, u16)> =
            ops.iter().filter_map(|o| if let Op::Write(r, v) = o { Some((*r, *v)) } else { None }).collect();
        assert_eq!(writes.len(), 321);
        assert_eq!(ops.iter().filter(|o| **o == Op::ReadStatus).count(), EFUSE_READS);
        assert_eq!(writes[..24], image()[..]);
        assert_eq!(writes[24].0, REG6);
        assert_eq!(writes[25], (REG7, word(&REG7_FIELDS, REG7)));
        assert_eq!(writes[26], (DAC_ENABLE_REG, image_word(DAC_ENABLE_REG) | DAC_ENABLE));
        assert_eq!(writes[27], (DAC_REG, DAC_MIDSCALE));
        assert_eq!(writes[28], (SEL_B, image_word(SEL_B) | FUSE_TYPE), "fuse type: one write");
        assert_eq!(*writes.last().unwrap(), (SEL_B, writes.last().unwrap().1 & !FUSE_TYPE));
        // per word: 4 + 3 per bit + 2 writes; after the enable only 0x2a and 0x2b are written
        assert_eq!(writes.len(), 28 + 1 + 5 * (4 + 16 * 3 + 2) + (4 + 5 * 3 + 2) + 1);
        assert!(writes[28..].iter().all(|(r, _)| *r == SEL_A || *r == SEL_B));
        // each read follows the three writes of its bit: select, 0x2b bit 12 clear, 0x2a bit 9 clear
        for (i, _) in ops.iter().enumerate().filter(|(_, o)| **o == Op::ReadStatus) {
            let [Op::Write(r1, _), Op::Write(r2, v2), Op::Write(r3, v3)] = &ops[i - 3..i] else { panic!("at {}", i) };
            assert!(*r1 == SEL_A || *r1 == SEL_B);
            assert_eq!((*r2, v2 & B_READ_CLEAR, *r3, v3 & A_READ_CLEAR), (SEL_B, 0, SEL_A, 0));
        }
        assert_eq!(read_pass(), ops, "the same accesses every pass");
    }

    // Break it catches: the read setting 0x2b bit 12 or 0x2a bit 9, or changing bits of 0x2a/0x2b other than the fuse
    // type, the word and bit selects and those two; another register written with the fuse type set.
    #[test]
    fn the_read_sets_neither_read_bit_and_edits_only_the_selects() {
        let ops = read_pass();
        let mut last = [image_word(SEL_A), image_word(SEL_B)];
        let mut fuse_type_on = false;
        for o in &ops[24..] {
            if let Op::Write(r, v) = *o {
                if fuse_type_on {
                    assert!(r == SEL_A || r == SEL_B, "register {:#x} written during the efuse read", r);
                }
                let k = match r {
                    SEL_A => 0,
                    SEL_B => 1,
                    _ => continue,
                };
                let allowed = [A_READ_CLEAR | BIT_SELECT_A, FUSE_TYPE | B_READ_CLEAR | WORD_SELECT | BIT_SELECT_B][k];
                assert_eq!((last[k] ^ v) & !allowed, 0, "register {:#x}: {:#06x} -> {:#06x}", r, last[k], v);
                assert_eq!(v & [A_READ_CLEAR, B_READ_CLEAR][k], 0, "a read bit set in {:#x}", r);
                last[k] = v;
                if r == SEL_B {
                    fuse_type_on = v & FUSE_TYPE != 0;
                }
            }
        }
        assert!(!fuse_type_on, "the pass ends with the fuse type cleared");
    }

    // Break it catches, independently of `image_word`: a carried field of 0x2a at another value (the efuse read's
    // words would no longer be the stock start's), and a per-word order changed with the same end state (the two
    // fuse-type clears merged or swapped, the 0x2a clear moved, the word select before the fuse type).
    #[test]
    fn the_selection_words_follow_the_stock_start_field_by_field() {
        let carried: Vec<(u8, u8, u8, u16)> =
            IMAGE.iter().filter(|x| x.class == Class::Carried).map(|x| (x.reg, x.hi, x.lo, x.value)).collect();
        assert_eq!(carried, [(SEL_A, 13, 12, 3), (SEL_A, 11, 10, 3), (SEL_A, 6, 5, 2)]);
        let a0: u16 = 3 << 12 | 3 << 10 | 2 << 5;
        let b0: u16 = 1 << 14 | 1 << 11 | 1 << 10;
        assert_eq!((image_word(SEL_A), image_word(SEL_B)), (a0, b0));
        let ops = read_pass();
        let w = |r: u8, v: u16| Op::Write(r, v);
        let (t8, t9) = (1u16 << 8, 1u16 << 9);
        // the fuse type, then the first word (code 0x57, index 15, select 0) up to its first read
        assert_eq!(
            ops[28..37],
            [
                w(SEL_B, b0 | t8 | t9),
                w(SEL_B, b0 | t8 | t9),
                w(SEL_B, b0 | t8 | t9),
                w(SEL_A, a0),
                w(SEL_B, b0 | t8 | t9),
                w(SEL_B, b0 | t8 | t9),
                w(SEL_B, b0 | t8 | t9),
                w(SEL_A, a0),
                Op::ReadStatus,
            ]
        );
        // the first word's end: bit 15 selected and read, then bit 8 cleared, then bit 9, one write each
        let end = 29 + 4 + 16 * 4;
        assert_eq!(ops[end - 1], Op::ReadStatus);
        assert_eq!(ops[end..end + 2], [w(SEL_B, b0 | t9 | 15), w(SEL_B, b0 | 15)]);
        // the second word (index 16, select 1): bit 8, bit 9, 0x2a, the select
        assert_eq!(
            ops[end + 2..end + 6],
            [w(SEL_B, b0 | t8 | 15), w(SEL_B, b0 | t8 | t9 | 15), w(SEL_A, a0), w(SEL_B, b0 | t8 | t9 | 1 << 4 | 15)]
        );
        // the five-bit word's bit select is 0x2a [2:0], with 0x2b's bit select left at 15
        let last_read = ops.iter().rposition(|o| *o == Op::ReadStatus).unwrap();
        assert_eq!(ops[last_read - 3], w(SEL_A, a0 | 4));
        assert_eq!(
            ops[last_read + 1..],
            [w(SEL_B, b0 | t9 | 5 << 4 | 15), w(SEL_B, b0 | 5 << 4 | 15), w(SEL_B, b0 | 5 << 4 | 15)]
        );
    }

    // Break it catches: a failed correction write taken as done, or the words before it not reported as written.
    #[test]
    fn a_failed_correction_write_stops_and_says_how_many_were_written() {
        let mut bus = Fake { fail_at: Some(2 * (321 + 85) + 2), status: 0x0440, ..Default::default() };
        let (chip, e) = set_up_all(&mut bus, |_| ()).unwrap_err();
        assert_eq!(chip, 0);
        assert!(
            e.starts_with("correction write of register 0x31 failed (2 of 6 correction words written before)"),
            "{}",
            e
        );
        assert_eq!(bus.ops.len(), 2 * (321 + 85) + 2);
    }

    #[test]
    fn the_words_are_bit_0_of_the_reads_at_the_selected_bits() {
        let mut fuse = [[0u16; 8]; CHIPS];
        fuse[2] = [0x8001, 0x0000, 0x1234, 0xbeef, 0x00f0, 0xfff3, 0xa5a5, 0x5a5a];
        let mut bus = Fake { fuse, status: 0x0440, ..Default::default() };
        let (mut w, mut r) = (0, 0);
        let p = run_pass(&mut bus, 2, &mut w, &mut r).unwrap();
        assert_eq!(p, Pass { words: words_of(&fuse[2]), status_rest: 0x0440 });
        assert_eq!(p.words, [0x8001, 0x0000, 0x1234, 0xbeef, 0x00f0, 0x13], "five bits of the last word");
        assert_eq!((w, r), (321, 85));
        assert!(bus.ops.iter().all(|(c, _)| *c == 2));
        assert_eq!(efuse_words(&[0; 84]), None);
    }

    // Break it catches: a chip set up out of order or before the one before it is done, a correction word written
    // before the second read agreed, another correction, a count that is not the stock start's.
    #[test]
    fn four_chips_in_order_each_read_twice_then_corrected() {
        let mut fuse = [[0u16; 8]; CHIPS];
        for (c, f) in fuse.iter_mut().enumerate() {
            *f = std::array::from_fn(|k| (0x1111 * (c as u16 + 1)).rotate_left(k as u32));
        }
        let mut bus = Fake { fuse, status: 0x0440, ..Default::default() };
        let chips = set_up_all(&mut bus, |_| ()).unwrap();
        assert_eq!(chips.len(), 4);
        for (c, chip) in chips.iter().enumerate() {
            assert_eq!((chip.chip, chip.words, chip.status_rest), (c, words_of(&fuse[c]), 0x0440));
            assert_eq!((chip.writes, chip.reads), (2 * 321 + 6, 2 * 85));
        }
        let order: Vec<usize> = bus.ops.iter().map(|(c, _)| *c).collect();
        assert!(order.windows(2).all(|w| w[0] <= w[1]), "each chip done before the next");
        let ch1: Vec<Op> = bus.ops.iter().filter(|(c, _)| *c == 0).map(|(_, o)| *o).collect();
        let pass = read_pass();
        assert_eq!(ch1[..pass.len()], pass[..]);
        assert_eq!(ch1[pass.len()..2 * pass.len()], pass[..], "the image again before the second read");
        let tail: Vec<Op> = correction(&chips[0].words).iter().map(|&(r, v)| Op::Write(r, v)).collect();
        assert_eq!(ch1[2 * pass.len()..], tail[..]);
        // the stock rule: 0x2f bits 3:2 set, 0x30 bits 6:4 clear, 0x32 bits 15:14 = 01
        let c = correction(&[0xffff, 0xffff, 0x8001, 0xffff, 0x0001, 0x1f]);
        assert_eq!(c, [(0x2f, 0xffff), (0x30, 0xff8f), (0x31, 0x8001), (0x32, 0x7fff), (0x33, 0x0001), (0x34, 0x1f)]);
        let c = correction(&[0, 0, 0, 0x8000, 0, 0]);
        assert_eq!((c[0].1, c[3].1), (0x000c, 0x4000));
    }

    #[test]
    fn the_shadows_after_are_the_sequences_with_the_corrected_words() {
        let words = [0x0100, 0x0070, 0x0002, 0xc003, 0x0004, 0x0005];
        let s = shadows_after(&words);
        let get = |r: u8| s.iter().find(|x| x.0 == r).unwrap().1;
        assert_eq!(s.len(), 26);
        assert_eq!((get(0x2f), get(0x30), get(0x32)), (0x010c, 0x0000, 0x4003));
        assert_eq!(get(DAC_ENABLE_REG) & DAC_ENABLE, DAC_ENABLE);
        assert_eq!(get(DAC_REG), DAC_MIDSCALE);
        assert_eq!(get(SEL_B) & (FUSE_TYPE | B_READ_CLEAR), 0);
        assert_eq!(get(SEL_B) & (WORD_SELECT | BIT_SELECT_B), 5 << 4 | 15, "the selects the read leaves");
        assert_eq!(get(SEL_A) & (A_READ_CLEAR | BIT_SELECT_A), 4);
        assert_eq!(get(SEL_A) & !BIT_SELECT_A, image_word(SEL_A));
    }

    // Break it catches: a failed access taken as done (the run goes on), a failure on chip 2 that touches chip 3, a
    // correction written after a failed read.
    #[test]
    fn a_failed_access_stops_at_once_and_no_later_chip_is_touched() {
        let per_chip = 2 * (321 + 85) + 6;
        for at in [0, 30, 120, 406, 500, 811] {
            let mut bus = Fake { fail_at: Some(2 * per_chip + at), status: 0x0440, ..Default::default() };
            let (chip, e) = set_up_all(&mut bus, |_| ()).unwrap_err();
            assert_eq!(chip, 2, "{}", e);
            assert!(e.contains("failed: line failed"), "{}", e);
            assert_eq!(bus.ops.len(), 2 * per_chip + at, "nothing after the failed access");
            assert!(bus.ops.iter().all(|(c, _)| *c <= 2));
            let ch2_tail = bus.ops.iter().filter(|(c, o)| *c == 2 && matches!(o, Op::Write(0x2f..=0x34, _))).count();
            assert!(ch2_tail <= 12, "only the image's words in 0x2f..0x34");
        }
    }

    // Break it catches: changing status bits taken as good feedback; a pass cut short at the bad read (it runs to the
    // fuse type cleared); correction words written after it.
    #[test]
    fn unstable_status_bits_fail_the_chip_after_the_pass_ends() {
        let mut bus = Fake { status: 0x0440, flip_after: Some(40), ..Default::default() };
        let (chip, e) = set_up_all(&mut bus, |_| ()).unwrap_err();
        assert_eq!(chip, 0);
        assert!(e.starts_with("first efuse read: bits 15:1 of register 0 changed in 45 of 85"), "{}", e);
        assert_eq!(bus.ops.len(), 321 + 85, "the pass ran to its end");
        assert_eq!(bus.ops.last().unwrap().1, Op::Write(SEL_B, image_word(SEL_B) | 5 << 4 | 15));
    }

    // Break it catches: two passes that differ taken as the chip's words (or the differing words printed).
    #[test]
    fn two_reads_that_differ_fail_before_any_correction() {
        let mut bus = Fake { status: 0x0440, unstable: true, ..Default::default() };
        let (chip, e) = set_up_all(&mut bus, |_| ()).unwrap_err();
        assert_eq!(chip, 0);
        assert_eq!(e, "the two efuse reads differ in 1 of 6 words (codes 0x57); no correction word written");
        assert_eq!(bus.ops.len(), 2 * (321 + 85), "no correction word");
    }

    // Break it catches: the set-up on another code or with straps that disagree; efuse words or the feedback bit in
    // the report without --values.
    #[test]
    fn code_gate_and_report_without_values() {
        assert!(check_code(3, Some(3)).is_ok());
        for (given, straps) in [(3, None), (3, Some(1)), (1, Some(1)), (2, Some(2)), (4, Some(4))] {
            assert!(check_code(given, straps).is_err(), "{} {:?}", given, straps);
        }
        let c = Chip {
            chip: 3,
            words: [0xabcd, 0x1234, 0x5678, 0x9abc, 0xdef0, 0x15],
            status_rest: 0x0440,
            writes: 648,
            reads: 170,
        };
        let l = chip_line(&c, false);
        assert!(
            l.starts_with("front end CH4: passed") && l.contains("170 of 170") && l.contains("648 writes"),
            "{}",
            l
        );
        assert!(!l.contains("abcd") && !l.contains("efuse 0x"), "{}", l);
        assert!(chip_line(&c, true).contains("0x57=0xabcd") && chip_line(&c, true).contains("0x64=0x0015"));
        assert!(status_line(&[0x0441, 0x0440], false).starts_with("CH1 0x0440, CH2 0x0440 (bits 15:1"));
        assert!(status_line(&[0x0441], true).starts_with("CH1 0x0441 (16 bits"));
    }

    #[test]
    fn class_counts_of_the_image() {
        let count = |c: Class| IMAGE.iter().filter(|x| x.class == c).count();
        assert_eq!((count(Named), count(Carried), count(Stock), count(Efuse)), (4, 3, 16, 6));
        let regs = |c: Class| IMAGE_REGS.filter(|&r| IMAGE.iter().any(|x| x.reg == r && x.class == c)).count();
        assert_eq!((regs(Named), regs(Carried), regs(Stock), regs(Efuse)), (3, 1, 9, 6));
    }
}
