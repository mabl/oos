// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's acquisition board as far as it is described (docs/protocols/mho-acquisition.md): the devices, the
//! register blocks, the ADC's SPI bridge, the front ends' bus, the FPGA image per hardware code and the read-out
//! format.
//!
//! Everything here is known from how the stock MHO900 system (00.01.00.00.26) starts the board and uses its FPGA,
//! compared with the DHO800/DHO900. The board has `acquisition: false` (`target::MHO`, ADR 0028): the image never starts
//! the acquisition by itself. Only an owner who sets the unit up starts it, by hand (`oos-fpgad mho-start` and
//! `bringup`, then `oos-mho-live`, docs/mho.md "Setting a unit up"); what of it has run on units is in
//! docs/protocols/mho-acquisition.md.

/// The register window: the XDMA bypass device, mapped whole. The stock system maps 16 MiB; the blocks below reach
/// 0x30000.
pub const BAR_DEVICE: &str = "/dev/xdma0_bypass";
/// Bytes the stock system maps of `BAR_DEVICE`.
pub const BAR_LEN: usize = 16 << 20;
/// Bytes of the window that OOS maps (`dho::bus::Bar1::open_len`): every block of `BLOCKS`, up to the multi-channel
/// sync at 0x30000.
pub const WINDOW_USED: usize = 0x40000;
/// The read-out stream (card to host), read with a plain blocking `read()` as on the DHO800/DHO900.
pub const C2H_DEVICE: &str = "/dev/xdma0_c2h_0";

/// A register block of the FPGA: (first offset, last offset, name). The offsets are the ones the stock system uses;
/// a block may hold more registers than listed.
pub type Block = (u32, u32, &'static str);

/// The register blocks of the MHO900's FPGA, in address order.
pub const BLOCKS: [Block; 13] = [
    (0x0004, 0x0004, "version"),
    (0x1000, 0x1574, "SPU: ADC lanes, sample rate, memory, filters, interpolation, read-out window, LA, probes"),
    (0x2000, 0x2274, "TPU: trigger, serial triggers, auto trigger"),
    (0x2438, 0x2438, "WAU: mask control"),
    (0x3000, 0x3004, "ADC SPI bridge (DHO800/DHO900: the generator)"),
    (0x4000, 0x4104, "SCU: run, record and play, status, time stamps, stop reason"),
    (0x5000, 0x5040, "Bode analysis"),
    (0x6058, 0x6064, "WAU: Bode source"),
    (0x610c, 0x6158, "WAU: mask and pass/fail (DHO800/DHO900: 0x1184..0x11cc)"),
    (0x10100, 0x10108, "generators 1 and 2: offset (a PWM code)"),
    (0x10120, 0x10120, "generators: DAC sync request"),
    (0x20004, 0x20818, "generators: serial DAC link and digital multipliers (not the ADCs')"),
    (0x30000, 0x30000, "multi-channel sync"),
];

/// SCU registers the run and read-out sequences use: the same offsets and bits as on the DHO800/DHO900
/// (acquisition-start.md, record-play.md).
pub mod scu {
    /// bit 0 FSM start, bit 2 play-last pulse, bit 31 stop.
    pub const CTRL: u32 = 0x4004;
    /// bits 3:0 the FSM's channel mask, bit 17 roll, bit 22 scan, bits 23/24 analog/LA stream select.
    pub const MODE: u32 = 0x4008;
    /// record and play mode bits (bits 25, 28, 29 in the record sequence).
    pub const RECORD: u32 = 0x400c;
    /// frame window of a record or play: first, current, last.
    pub const WINDOW: [u32; 3] = [0x4010, 0x4014, 0x4018];
    /// trigger and done status (read; written to clear).
    pub const STATUS: u32 = 0x4034;
    /// a second status word, read together with `STATUS`.
    pub const STATUS2: u32 = 0x4030;
    /// the record sequence's wait after each frame and its second word, written as on the DHO800/DHO900.
    pub const RECORD_EXTRA: [u32; 2] = [0x4068, 0x406c];
    /// why the last acquisition stopped (read, written to clear).
    pub const STOP_REASON: u32 = 0x4100;
}

/// The ADC's SPI bridge: one word per transfer into `ADC_SPI`, written with the strobe and again without it.
pub const ADC_SPI: u32 = 0x3000;
/// Where a read transfer's 16 data bits come back.
pub const ADC_SPI_READ: u32 = 0x3004;
/// Set in `ADC_SPI_READ` when its 16 data bits are a valid answer of the ADC (assumed; not yet verified on hardware).
pub const ADC_SPI_VALID: u32 = 1 << 16;
/// The wait after each of the two writes of a transfer, in microseconds.
pub const ADC_SPI_WAIT_US: u64 = 100;
const ADC_STROBE: u32 = 1 << 26;
const ADC_READ: u32 = 1 << 23;

/// The ADC registers of the OTP control group: the registers through which the ADCs' OTP and fuses are **assumed** to
/// be programmed, committed and read, which may be permanent where it is programmed. The stock start makes none of
/// those accesses, and it reads none of the group. Every transfer OOS makes to an ADC is encoded here, and `adc_write`
/// and `adc_read` refuse the group, for every caller; the only words OOS sends there are the stock bootstrap's ten,
/// through `adc_write_otp`, which only this crate's `adc_start` calls.
pub const OTP_REGS: std::ops::RangeInclusive<u32> = 0x5f..=0x65;

/// The two words of one ADC register write: data in bits 15:0, register address in bits 22:16, the ADC select in bit
/// 24 (ADC 0) or 25 (ADC 1), the strobe in bit 26 (first word only). The stock system XORs the data with a fixed mask
/// per register before it writes it; that mask is the caller's. `None` for an ADC other than 0 or 1, an address that
/// does not fit 7 bits, or one of `OTP_REGS`.
pub fn adc_write(adc: u32, addr: u32, data: u16) -> Option<[(u32, u32); 2]> {
    if OTP_REGS.contains(&addr) {
        return None;
    }
    adc_write_any(adc, addr, data)
}

/// `adc_write` for a register of `OTP_REGS` only: the encoding of the bootstrap's ten words there (`adc_start`, which
/// checks each against the stock word at its place first).
pub(crate) fn adc_write_otp(adc: u32, addr: u32, data: u16) -> Option<[(u32, u32); 2]> {
    OTP_REGS.contains(&addr).then(|| adc_write_any(adc, addr, data))?
}

fn adc_write_any(adc: u32, addr: u32, data: u16) -> Option<[(u32, u32); 2]> {
    let w = adc_select(adc)? | adc_addr(addr)? << 16 | data as u32;
    Some([(ADC_SPI, w | ADC_STROBE), (ADC_SPI, w)])
}

/// The two words of one ADC register read (bit 23 set); the data is read from `ADC_SPI_READ` after the second. `None`
/// for an ADC other than 0 or 1, an address that does not fit 7 bits, or one of `OTP_REGS` (never read).
pub fn adc_read(adc: u32, addr: u32) -> Option<[(u32, u32); 2]> {
    if OTP_REGS.contains(&addr) {
        return None;
    }
    let w = adc_select(adc)? | adc_addr(addr)? << 16 | ADC_READ;
    Some([(ADC_SPI, w | ADC_STROBE), (ADC_SPI, w)])
}

fn adc_select(adc: u32) -> Option<u32> {
    match adc {
        0 => Some(1 << 24),
        1 => Some(1 << 25),
        _ => None,
    }
}

fn adc_addr(addr: u32) -> Option<u32> {
    (addr < 0x80).then_some(addr)
}

/// The FPGA image the stock system loads for a hardware code (the code its `hdcode` driver reports), as a file name
/// under `/rigol/FPGA` of the unit. OOS ships no image (ADR 0013): a loader would read the unit's own file.
pub fn fpga_image(hw_code: u32) -> Option<&'static str> {
    match hw_code {
        1 => Some("sparrow3_K160T.bit"),
        2..=7 => Some("sparrow3_RT688.bit"),
        8..=11 => Some("sparrow3_K160T_LR.bit"),
        _ => None,
    }
}

/// Where `oos-mho-live` leaves the `RESULT:` line of its last start of the board, in RAM (a new boot has none), for
/// System info (`start_failure`): the owner's start fails with a reason, the screen stays on the demo signal, and the
/// reason shows there until a later start does not fail.
pub const START_RESULT: &str = "/tmp/oos-mho-start.result";

/// Why the last start failed, from the text of `START_RESULT`: its last `RESULT:` line, unless the start handed the
/// board over (`acquiring`, OOS's own start, `handover::result_line`) or read a frame (`IT MEASURES`, `a frame was
/// read`, the start from a snapshot): then oos-ui takes the board; None for a start that did not fail or no line.
pub fn start_failure(text: &str) -> Option<String> {
    let last = last_result(text)?;
    let taken = ["acquiring ", "IT MEASURES", "a frame was read", RELEASED].iter().any(|t| last.starts_with(t));
    (!taken).then(|| last.to_string())
}

/// How oos-ui's RESULT line after an orderly release of the own start's board begins (`start_release`).
pub const RELEASED: &str = "the screen's acquisition was released in order: ";

/// What the last orderly release of the own start's board left, from the text of `START_RESULT`: its last `RESULT:`
/// line after `RELEASED`; not a failure (`start_failure`), but the supplies it left on.
pub fn start_release(text: &str) -> Option<String> {
    last_result(text)?.strip_prefix(RELEASED).map(str::to_string)
}

fn last_result(text: &str) -> Option<&str> {
    Some(text.lines().rev().find_map(|l| l.trim().strip_prefix("RESULT:"))?.trim())
}

/// The warnings of the last start, from the text of `START_RESULT`: its `WARNING:` lines (the margin report of the
/// own start's data lines, `adc_start::margin_lines`), whether or not it failed.
pub fn start_warnings(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| l.starts_with("WARNING:")).map(str::to_string).collect()
}

/// Power and detect lines of the acquisition board the stock start script drives through sysfs, in its order:
/// (GPIO number, name, value written). The LA probe detect is an input. None of them is named in OOS's device tree.
pub const POWER_LINES: [(u32, &str, Option<u8>); 4] = [
    (1, "GPIO0_A1 ADC supply enable", Some(1)),
    (2, "GPIO0_A2 front-end supply enable", Some(1)),
    (32, "GPIO1_A0 FPGA supply enable", Some(1)),
    (120, "GPIO3_D0 LA probe detect", None),
];

/// The front ends' bus (driver `spi2afe_gpio`): the processor drives it bit by bit on GPIOs, one chip select per
/// channel. **Verified on the unit**, read under the stock system with the kernel's `gpio_value` trace (`mho-check.py
/// --afe` on an MHO934 twice, an MHO954 and two MHO98, GitHub issues #4 and #248): the lines, the frames and the
/// registers and bits named here. What the other registers and bits do is not known yet, and most of their values are
/// the unit's own (docs/protocols/mho-acquisition.md, section 8).
pub mod afe {
    /// Clock, data out and data in.
    pub const SCLK: u32 = 75;
    pub const MOSI: u32 = 74;
    pub const MISO: u32 = 73;
    /// The chip select of each channel's front end, CH1 first (the driver's cs3, cs2, cs1 and cs0).
    pub const CS: [u32; 4] = [68, 69, 66, 76];
    /// The select line `a` of each channel, CH1 first: high at 5 and 10 V/div at 1 MOhm, and at 1 V/div at 50 ohm.
    pub const SELECT_A: [u32; 4] = [149, 129, 125, 122];
    /// The select line `b` of each channel, CH1 first (named so by the stock driver; it changed in no step).
    pub const SELECT_B: [u32; 4] = [152, 130, 126, 123];
    /// The select line `c` of each channel, CH1 first: high at 0.1 and 0.2 V/div at 1 MOhm, low at 50 ohm.
    pub const SELECT_C: [u32; 4] = [153, 131, 127, 124];
    /// The bus lines by their names in OOS's device tree (kernel/dts/rk3399-rigol-mho900.dts), the chip selects CH1
    /// first.
    pub const SCLK_NAME: &str = "spi_afe_sclk";
    pub const MOSI_NAME: &str = "spi_afe_mosi";
    pub const MISO_NAME: &str = "spi_afe_miso";
    pub const CS_NAMES: [&str; 4] = ["spi_afe_cs_3", "spi_afe_cs_2", "spi_afe_cs_1", "spi_afe_cs_0"];

    /// The device-tree name of select line `gpio` (`afe_sel_a_ch1` ...), None for another line.
    pub fn select_name(gpio: u32) -> Option<String> {
        [("a", SELECT_A), ("b", SELECT_B), ("c", SELECT_C)].iter().find_map(|(k, lines)| {
            lines.iter().position(|&g| g == gpio).map(|ch| format!("afe_sel_{}_ch{}", k, ch + 1))
        })
    }

    /// The front ends' overload inputs, CH1 first: GPIO4_D5 to GPIO4_D2, offsets 29 to 26 of GPIO4. **Assumed**: as
    /// the stock software associates them with the channels; the mapping is not verified electrically. The stock
    /// software asks for them to be sampled every `OVERLOAD_SAMPLE_US` and reacts to a fall from high to low. Not
    /// known: their level at 1 MOhm, the delay from an overload to a fall, whether a level shows an input safe
    /// (protocols/mho-acquisition.md, section 8.1). OOS only reads them, by these names in its device tree.
    pub const OVERLOAD: [u32; 4] = [157, 156, 155, 154];
    pub const OVERLOAD_NAMES: [&str; 4] =
        ["afe_overload_ch1", "afe_overload_ch2", "afe_overload_ch3", "afe_overload_ch4"];
    pub const OVERLOAD_SAMPLE_US: u64 = 100;

    /// Bits of a write frame, sent MSB first: the driver sets the data line, then the clock low and high, so a bit is
    /// valid at the rising edge.
    pub const FRAME_BITS: u32 = 24;
    /// Coupling and input stage: bit 15 DC (0 AC), bit 14 set from 1 mV/div to 50 mV/div, bit 13 50 ohm. GND
    /// coupling sends no word: the FPGA sets the lane's gain to 0.
    pub const COUPLING: u8 = 0x07;
    pub const COUPLING_DC: u16 = 1 << 15;
    pub const COUPLING_HIGH_GAIN: u16 = 1 << 14;
    pub const COUPLING_FIFTY: u16 = 1 << 13;
    /// The offset DAC: about 0x8000 at 0 V (the unit's own zero per scale and channel, which moves by up to a dozen
    /// codes between two runs), 471 codes per 0.3 V at 0.1 V/div on every channel; it rises with the offset at 0.1
    /// and 1 V/div and falls with it at 10 mV/div.
    pub const OFFSET: u8 = 0x28;
    /// Filter. The 20 MHz bandwidth limit writes 0x1905 on every channel of every unit. At full bandwidth bits 13:0
    /// are 0x1fcb (0x17cb at 5 V/div) on the MHO954, both MHO98 and the MHO934 after a change of its licences, and
    /// were 0x1dc9 on the MHO934 before (assumed: bits 9 and 1 follow the licensed bandwidth). Bits 15:14 change with
    /// the scale, differently per unit.
    pub const FILTER: u8 = 0x2e;
    pub const FILTER_20M: u16 = 0x1905;
    /// The bits of `FILTER` that differed on the MHO934 before and after the licence change.
    pub const FILTER_LICENCE_BITS: u16 = 0x0202;
    /// A read: the stock system's frame on this bus is 32 clocks, the register with bit 7 (`READ`; register 0: 0x80),
    /// then 24 bits back on `MISO`, of which the register's value is the first 16, high byte first; the third byte is
    /// not data. OOS reads the 16 bits (`dho::afe::AfeBus::read`). The stock system reads register 0 twice, 2 ms apart,
    /// every few hundred ms while the channel is at 50 ohm, and once when it goes back to 1 MOhm: 0x0c40 at 50 ohm and
    /// 0x0440 after (the frames 0x0c40ff and 0x0440ff with the third byte; assumed: bit 11 a state of the 50 ohm path).
    pub const READ_FRAME_BITS: u32 = 32;
    pub const READ: u8 = 0x80;
    pub const STATUS_FIFTY: u16 = 1 << 11;
    /// Bits 6 and 10 of register 0, set in 0x0440: the stock system's reads see them set already while it reads a
    /// front end's efuse, before its set-up. So the word is reported, never taken to show that a front end is set up.
    pub const STATUS_BEFORE_SET_UP: u16 = 1 << 10 | 1 << 6;

    /// The 24-bit frame of one register write: the address in bits 23:16, the data in bits 15:0.
    pub fn frame(reg: u8, data: u16) -> u32 {
        (reg as u32) << 16 | data as u32
    }

    /// The range field of register 0x29, bits 9:8: 0 from 1 to 5 mV/div, 1 from 10 to 50 mV/div, 2 from 0.1 V/div, 3
    /// at 50 ohm. Bits 15:10 of the register are the unit's own.
    pub const RANGE: u8 = 0x29;
    pub fn range(scale_uv: u32, fifty: bool) -> u16 {
        match (fifty, scale_uv) {
            (true, _) => 3,
            (false, 0..=9_999) => 0,
            (false, 10_000..=99_999) => 1,
            (false, _) => 2,
        }
    }
}

/// The 20 MHz bandwidth limit after the ADC: one bit per ADC lane in each of the two SPU words, bit 20 + lane (lane 0
/// first). With four channels lane k carries CH k+1; CH1 alone sets all four. **Verified on the unit** (MHO934
/// `--map`, each channel's limit with all four on; MHO98 and MHO934 with CH1 alone).
pub const BW_LIMIT_REGS: [u32; 2] = [0x1004, 0x1014];
pub fn bw_limit_bit(lane: u32) -> Option<u32> {
    (lane < 4).then(|| 1 << (20 + lane))
}

/// Read-out words: 16 bits little endian, 7500 codes per division around 32768, the same as on the DHO800/DHO900. The
/// channels of a read-out share the words as there: one channel alone, two on even and odd words, three or four in
/// groups of four (horizontal-config.md 2.2).
pub const CODES_PER_DIV: f64 = 7500.0;
/// The read-out code of the screen centre (0 V at zero offset).
pub const CODE_CENTRE: u16 = 32768;

/// Volts of read-out word `x` at `scale` V/div and `offset` V: the stock system's vertical increment (V/div / 7500)
/// and ground (32768 plus the offset in codes).
pub fn volts(x: u16, scale: f64, offset: f64) -> f64 {
    (x as f64 - CODE_CENTRE as f64) / CODES_PER_DIV * scale - offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blocks_are_ordered_and_apart() {
        assert!(BLOCKS.iter().all(|b| b.0 <= b.1 && b.1 % 4 == 0 && b.0 % 4 == 0));
        assert!(BLOCKS.windows(2).all(|w| w[0].1 < w[1].0));
        assert!(BLOCKS.iter().all(|b| (b.1 as usize) < WINDOW_USED && WINDOW_USED <= BAR_LEN));
    }

    #[test]
    fn an_adc_write_is_two_words_with_the_strobe_first() {
        assert_eq!(adc_write(0, 0x12, 0xbeef), Some([(0x3000, 0x0512_beef), (0x3000, 0x0112_beef)]));
        assert_eq!(adc_write(1, 0x7f, 0), Some([(0x3000, 0x067f_0000), (0x3000, 0x027f_0000)]));
        assert_eq!(adc_write(2, 0, 0), None);
        assert_eq!(adc_write(0, 0x80, 0), None);
    }

    // Break it catches (G-ACQ-11): a transfer to the OTP control group through the public encoders, by
    // any caller (the bring-up, mho-start's recipes and replay, oos-ui).
    #[test]
    fn no_public_transfer_reaches_the_otp_group() {
        for r in OTP_REGS {
            assert_eq!(adc_write(0, r, 0), None);
            assert_eq!(adc_read(1, r), None);
            assert!(adc_write_otp(0, r, 0).is_some());
        }
        assert!(adc_write(0, 0x5e, 0).is_some() && adc_read(0, 0x66).is_some());
        assert_eq!(adc_write_otp(0, 0x5e, 0), None, "the OTP encoder only for the group");
    }

    #[test]
    fn an_adc_read_sets_bit_23() {
        assert_eq!(adc_read(0, 0x05), Some([(0x3000, 0x0585_0000), (0x3000, 0x0185_0000)]));
        assert_eq!(adc_read(1, 0x05), Some([(0x3000, 0x0685_0000), (0x3000, 0x0285_0000)]));
    }

    // Break it catches: a failed start not reported, a start that read a frame reported as failed, an earlier result
    // taken over the last one (a failure, then a start that measured: nothing to report).
    #[test]
    fn the_last_start_result_says_whether_the_start_failed() {
        let failed = "RESULT: the bring-up stopped at clock: PLL2 not locked (0x183 = 0x00)\n";
        assert_eq!(
            start_failure(failed).as_deref(),
            Some("the bring-up stopped at clock: PLL2 not locked (0x183 = 0x00)")
        );
        assert_eq!(start_failure("RESULT: IT MEASURES: the probe compensation signal on CH2\n"), None);
        assert_eq!(
            start_failure(&format!(
                "{}\n{}\n",
                failed,
                super::super::handover::result_line(7, 50_000_000, &super::super::first_frame::FIRST_HORIZONTAL)
            )),
            None
        );
        let stopped = "RESULT: the own start stopped at fpga-zone: no thermal zone fpga-thermal";
        assert_eq!(start_failure(stopped).as_deref(), Some(&stopped[8..]));
        let ui = "RESULT: the screen's acquisition stopped: the read returned 2 bytes";
        assert!(start_failure(&format!(
            "{}\n{}",
            super::super::handover::result_line(7, 50_000_000, &super::super::first_frame::FIRST_HORIZONTAL),
            ui
        ))
        .is_some());
        assert_eq!(start_failure("RESULT: a frame was read, but no variant held the square wave\n"), None);
        assert_eq!(start_failure(&format!("{}RESULT: IT MEASURES in a diagnostic variant: x\n", failed)), None);
        assert_eq!(start_failure("no result\n"), None);
        let released = format!("RESULT: {RELEASED}the stop sequence was requested; the supplies stay on");
        assert_eq!(start_failure(&format!("{failed}{released}\n")), None, "an orderly release is no failure");
        assert_eq!(start_release(&released).as_deref(), Some("the stop sequence was requested; the supplies stay on"));
        assert_eq!(start_release(&format!("{released}\n{failed}")), None, "only the last line counts");
        assert_eq!(start_release(failed), None);
        assert!(start_failure("RESULT: no acquisition was read; the lines above say how far it got").is_some());
        let warned = "WARNING: ADC 1 data line(s) 7 (8 taps) hold ...\nRESULT: a frame was read\n";
        assert_eq!(start_warnings(warned), ["WARNING: ADC 1 data line(s) 7 (8 taps) hold ..."]);
        assert_eq!(start_failure(warned), None);
        assert!(start_warnings(failed).is_empty());
    }

    #[test]
    fn every_hardware_code_of_the_stock_table_has_an_image() {
        assert_eq!(fpga_image(1), Some("sparrow3_K160T.bit"));
        assert!((2..=7).all(|c| fpga_image(c) == Some("sparrow3_RT688.bit")));
        assert!((8..=11).all(|c| fpga_image(c) == Some("sparrow3_K160T_LR.bit")));
        assert_eq!(fpga_image(0), None);
        assert_eq!(fpga_image(12), None);
    }

    // Break it catches: a select line named for the wrong channel or letter (the device tree names them by number)
    #[test]
    fn select_lines_are_named_by_letter_and_channel() {
        assert_eq!(afe::select_name(149).as_deref(), Some("afe_sel_a_ch1"));
        assert_eq!(afe::select_name(131).as_deref(), Some("afe_sel_c_ch2"));
        assert_eq!(afe::select_name(126).as_deref(), Some("afe_sel_b_ch3"));
        assert_eq!(afe::select_name(122).as_deref(), Some("afe_sel_a_ch4"));
        assert_eq!(afe::select_name(75), None);
        let dts = include_str!("../../../kernel/dts/rk3399-rigol-mho900.dts");
        for g in afe::SELECT_A.iter().chain(&afe::SELECT_B).chain(&afe::SELECT_C) {
            let name = afe::select_name(*g).unwrap();
            assert!(dts.contains(&format!("\"{}\"", name)), "{} is not named in the device tree", name);
        }
        for n in afe::CS_NAMES.iter().chain(&[afe::SCLK_NAME, afe::MOSI_NAME, afe::MISO_NAME]) {
            assert!(dts.contains(&format!("\"{}\"", n)), "{} is not named in the device tree", n);
        }
    }

    /// The names of bank `bank`'s lines in the device tree, offset 0 first.
    fn line_names(dts: &str, bank: u32) -> Vec<&str> {
        let node = &dts[dts.find(&format!("&gpio{} {{", bank)).expect("the bank's node")..];
        let list = &node[node.find("gpio-line-names").expect("its line names")..];
        list[..list.find(';').expect("the list's end")].split('"').skip(1).step_by(2).collect()
    }

    // Break it catches: an overload input named at the wrong offset or for the wrong channel, or named twice
    #[test]
    fn overload_inputs_are_named_at_their_offsets() {
        let dts = include_str!("../../../kernel/dts/rk3399-rigol-mho900.dts");
        let gpio4 = line_names(dts, 4);
        assert_eq!(gpio4.len(), 32);
        // GPIO4_D5 (CH1) down to GPIO4_D2 (CH4): bank 4, port D (offset 24), pins 5 to 2
        assert_eq!(afe::OVERLOAD, [5, 4, 3, 2].map(|pin| 4 * 32 + 24 + pin));
        for (ch, (&gpio, name)) in afe::OVERLOAD.iter().zip(afe::OVERLOAD_NAMES).enumerate() {
            assert_eq!(name, format!("afe_overload_ch{}", ch + 1));
            assert_eq!(gpio4[(gpio - 4 * 32) as usize], name, "gpio {}", gpio);
            assert_eq!(dts.matches(&format!("\"{}\"", name)).count(), 1, "{} named once", name);
        }
        assert_eq!(&gpio4[26..30], ["afe_overload_ch4", "afe_overload_ch3", "afe_overload_ch2", "afe_overload_ch1"]);
        assert_eq!(afe::OVERLOAD_SAMPLE_US, 100);
    }

    #[test]
    fn a_front_end_frame_is_address_then_data() {
        // MHO934 --afe: CH1's offset at -0.3 V and DC coupling at 1 V/div, as sent on the bus
        assert_eq!(afe::frame(afe::OFFSET, 0x7e11), 0x28_7e11);
        assert_eq!(afe::frame(afe::COUPLING, 0x8440), 0x07_8440);
        assert!(afe::frame(0xff, 0xffff) < 1 << afe::FRAME_BITS);
        assert_eq!(0x1fcb ^ 0x1dc9, afe::FILTER_LICENCE_BITS);
        assert_eq!(afe::frame(afe::FILTER, afe::FILTER_20M), 0x2e_1905);
        // the coupling word of CH1 at 10 mV/div, DC, 50 ohm (MHO934 --fifty)
        assert_eq!(0x8440 | afe::COUPLING_HIGH_GAIN | afe::COUPLING_FIFTY, 0xe440);
        // register 0 read as the stock system's frames 0x0c40ff and 0x0440ff: the first 16 bits are the value
        assert_eq!(afe::READ, 0x80, "bit 7 with register 0");
        let value = |frame: u32| (frame >> 8) as u16;
        assert_eq!((value(0x0c40ff), value(0x0440ff)), (0x0c40, 0x0440));
        assert_eq!((0x0c40 & afe::STATUS_FIFTY, 0x0440 & afe::STATUS_FIFTY), (afe::STATUS_FIFTY, 0));
        assert_eq!(0x0440 & afe::STATUS_BEFORE_SET_UP, afe::STATUS_BEFORE_SET_UP);
        let named = afe::CS.iter().chain(&afe::SELECT_A).chain(&afe::SELECT_B).chain(&afe::SELECT_C);
        let mut lines: Vec<u32> = named.chain(&afe::OVERLOAD).copied().collect();
        lines.extend([afe::SCLK, afe::MOSI, afe::MISO]);
        let n = lines.len();
        lines.sort_unstable();
        lines.dedup();
        assert_eq!(lines.len(), n, "every line once");
    }

    #[test]
    fn the_range_field_switches_at_ten_millivolts_and_a_tenth_of_a_volt() {
        // 0x29 of CH1 on the MHO934: 0x7c42 at 2 mV/div, 0x7d42 at 20 mV/div, 0x7e42 at 1 V/div, 0x7f82 at 50 ohm
        for (uv, fifty, word) in
            [(2_000, false, 0x7c42u16), (20_000, false, 0x7d42), (1_000_000, false, 0x7e42), (10_000, true, 0x7f82)]
        {
            assert_eq!(afe::range(uv, fifty), word >> 8 & 3);
        }
        assert_eq!(afe::range(9_999, false), 0);
        assert_eq!(afe::range(100_000, false), 2);
    }

    #[test]
    fn the_bandwidth_limit_has_one_bit_per_lane() {
        // MHO934 --map: 0x1004 0x4004a50 with no limit, 0x4104a50 with CH1's, 0x4804a50 with CH4's (all four on)
        assert_eq!(0x0400_4a50 | bw_limit_bit(0).unwrap(), 0x0410_4a50);
        assert_eq!(0x0400_4a50 | bw_limit_bit(3).unwrap(), 0x0480_4a50);
        assert_eq!((0..4).map(|l| bw_limit_bit(l).unwrap()).sum::<u32>(), 0xf << 20);
        assert_eq!(bw_limit_bit(4), None);
    }

    #[test]
    fn a_read_out_word_is_converted_as_on_the_dho() {
        assert_eq!(volts(32768, 1.0, 0.0), 0.0);
        assert!((volts(32768 + 7500, 0.5, 0.0) - 0.5).abs() < 1e-12);
        assert!((volts(32768 - 15000, 2.0, 0.25) + 4.25).abs() < 1e-12);
        // the DHO800/DHO900's decode of the same words gives the same volts
        let w = [0u16, 1000, 32768, 40268, 65535];
        let dho = crate::dho::seq::volts(&w, 0.2, 0.05);
        for (x, d) in w.iter().zip(dho) {
            assert!((volts(*x, 0.2, 0.05) as f32 - d).abs() < 1e-5);
        }
    }
}
