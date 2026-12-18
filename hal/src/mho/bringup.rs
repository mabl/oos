// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The first bring-up of the MHO900's acquisition board under OOS (docs/mho.md, "Bring-up, step 1";
//! docs/protocols/mho-acquisition.md, section 1): the supplies, the sample clock from OOS's own register table
//! (`lmk04826`, hardware codes 3 to 11; codes 1 and 2 are refused), the FPGA from the unit's own image, then PCIe.
//! These are the pure parts: the GPIO lines by name, the clock table's words and their frames on the 3-wire bus, and
//! the payload of a bitstream file. `oos-fpgad bringup` runs them, only when an owner starts it by hand.
//!
//! **Verified on the unit** (an MHO984, hardware code 3).
//! The clock chip is a TI LMK04826: its five ID registers read as the data
//! sheet gives them for that part (TI SNAS605AS, the LMK0482x family; the mask revision tells the LMK04826 from the
//! LMK04821 and LMK04828), and the start sequence checks them. Its frame is that of the data sheet (24 bits, MSB first,
//! a read/write bit, two zero bits, 13 address bits, 8 data bits; data in at the rising clock edge, read data out after
//! the falling one); its frames have not been verified on a unit.

/// The GPIO lines of the bring-up, by the names OOS's device tree gives them (kernel/dts/rk3399-rigol-mho900.dts).
pub mod line {
    /// Supplies in the required order: ADC, front ends, then (after the clock) the FPGA.
    pub const ADC_POWER: &str = "adc_power";
    pub const AFE_POWER: &str = "afe_power";
    pub const FPGA_POWER: &str = "fpga_power";
    /// The clock chip's 3-wire bus: clock, chip select (active low), the one data line, and `sysref_reset`, which
    /// the start sequence pulses before the clock table (`SYSREF_PULSE_US`) and then leaves at 0; where the line goes
    /// on the board is not known. These four are all the CPU uses on this bus. GPIO1_C4 next to them (the
    /// `reset` of the GPIO list) is the DSI panel's reset, not the clock chip's: the bring-up never touches it
    /// (it stopped there with "Resource busy" on an MHO98, GitHub issue #4, because the panel driver holds it).
    pub const PLL_SCLK: &str = "pll_sclk";
    pub const PLL_CS: &str = "pll_cs";
    pub const PLL_SDIO: &str = "pll_sdio";
    pub const SYSREF_RESET: &str = "sysref_reset";
    /// The FPGA's configuration lines (Kintex-7, slave serial): PROGRAM_B out, INIT_B and DONE in.
    pub const PROGRAM_B: &str = "fpga_programb";
    pub const INIT_B: &str = "fpga_initb";
    pub const DONE: &str = "fpga_done";
    /// The hardware code straps (inputs), in GPIO order; `strap_code` packs them (hd_code0 is
    /// bit 3).
    pub const HD_CODE: [&str; 4] = ["hd_code0", "hd_code1", "hd_code2", "hd_code3"];
}

/// Output levels at the end of bring-up (MHO98, hardware code 3).
pub const BRINGUP_OUTPUTS: [(&str, bool); 7] = [
    (line::ADC_POWER, true),
    (line::AFE_POWER, true),
    (line::FPGA_POWER, true),
    (line::PLL_SCLK, false),
    (line::PLL_CS, true),
    (line::PLL_SDIO, false),
    (line::SYSREF_RESET, false),
];

/// The spidev of the FPGA's configuration stream (spi5, data and clock only).
pub const FPGA_SPI: &str = "/dev/spidev5.0";
/// The most bytes one `write()` of spidev takes (its default buffer).
pub const SPI_CHUNK: usize = 4096;
/// Where the unit keeps its FPGA images (`acq::fpga_image` names them).
pub const FPGA_DIR: &str = "/rigol/FPGA";

/// The hardware codes OOS's own clock table (`lmk04826::table`) is for: 3 to 11, on which the CPU writes one
/// table to the clock chip (its file for code 3 and up). Codes 1 and 2 have separate tables
/// that OOS cannot construct: nothing is started on them (docs/mho.md, "Hardware codes").
pub const OWN_CLOCK_CODES: std::ops::RangeInclusive<u32> = 3..=11;

/// Whether OOS has a clock table for hardware code `hw_code`; else why nothing is started on it.
pub fn check_clock_code(hw_code: u32) -> Result<(), String> {
    if OWN_CLOCK_CODES.contains(&hw_code) {
        return Ok(());
    }
    Err(format!(
        "hardware code {}: OOS has no clock table for it (its own is for codes {} to {}); nothing switched on or written",
        hw_code,
        OWN_CLOCK_CODES.start(),
        OWN_CLOCK_CODES.end()
    ))
}

/// The 24-bit words of a clock table: one line `R<n> 0x<aaaadd>` per register (address in bits 23:8, data in 7:0), the
/// fields apart by a tab or spaces. A line may carry a label in brackets after `R<n>`: the first line of the units'
/// tables is `R0 (INIT)` with the reset word 0x000090 (verified on a unit: hp197's MHO98 in GitHub issue #4). Empty
/// lines are passed over; anything else, a word with the read bit (23), more than 24 bits or an address that is not
/// `<n>` is an error, which names the line by its number only.
pub fn parse_clock_table(text: &str) -> Result<Vec<u32>, String> {
    let mut words = Vec::new();
    for (n, l) in text.lines().enumerate() {
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        // the line itself is not repeated: it is a word of the unit's table
        let bad = |what: &str| format!("line {}: not `R<n> 0x<word>`{}", n + 1, what);
        let f: Vec<&str> = l.split_whitespace().collect();
        let (r, v) = match f[..] {
            [r, v] => (r, v),
            [r, label, v] if label.starts_with('(') && label.ends_with(')') => (r, v),
            _ => return Err(bad("")),
        };
        let reg = r.strip_prefix('R').filter(|d| !d.is_empty()).and_then(|d| d.parse::<u32>().ok());
        let w = v.strip_prefix("0x").or(v.strip_prefix("0X")).and_then(|h| u32::from_str_radix(h, 16).ok());
        match (reg, w) {
            (Some(reg), Some(w)) if w < 1 << 23 && w >> 8 == reg => words.push(w),
            _ => return Err(bad(" with a 23-bit write word to register <n>")),
        }
    }
    if words.is_empty() {
        return Err("no register words".into());
    }
    Ok(words)
}

/// Bit 4 of the clock chip's register 0, `SPI_3WIRE_DIS` (data sheet: set, it turns the 3-wire mode off, and with it
/// the read-back on the one data line that the bring-up reads the chip through). The units' tables set it in both
/// words of register 0 (the first one with the reset bit 7); the clock initialization sequence clears it in
/// every word of register 0 before it sends it.
pub const R0_SPI_3WIRE_DIS: u32 = 1 << 4;

/// A table word as it goes to the chip: register 0 without `R0_SPI_3WIRE_DIS`, every other word as it is.
pub fn chip_word(word: u32) -> u32 {
    if word >> 8 == 0 {
        word & !R0_SPI_3WIRE_DIS
    } else {
        word
    }
}

/// The wait with `sysref_reset` high in the pulse the start sequence sends before the table (1, this long, then 0).
pub const SYSREF_PULSE_US: u64 = 1000;

/// The 24 bits of a word on the 3-wire bus, most significant first.
pub fn frame_bits(word: u32) -> [bool; 24] {
    std::array::from_fn(|i| word >> (23 - i) & 1 != 0)
}

/// The first 16 bits of a read of register `addr` (read bit set); the 8 data bits come back on the same line.
pub fn read_word(addr: u16) -> u32 {
    1 << 23 | (addr as u32 & 0x1fff) << 8
}

/// The clock chip's ID registers and what an LMK04826 reads there (data sheet, tables 15 to 17): the product ID
/// 0xd05b and the vendor ID 0x5104 of the LMK0482x family, and the mask revision 37 of the LMK04826 (36 is the
/// LMK04821's, 32 the LMK04828's). The start sequence reads these five and writes nothing to a chip that answers
/// otherwise; the bring-up reads them before the table, so that a wrong bus or pin stops it first, and after it, so
/// that a table that turned the read-back off stops it too. (address, what, value).
pub const ID_REGS: [(u16, &str, u8); 5] = [
    (0x004, "product ID high", 0xd0),
    (0x005, "product ID low", 0x5b),
    (0x006, "mask revision", 0x25),
    (0x00c, "vendor ID high", 0x51),
    (0x00d, "vendor ID low", 0x04),
];

/// The ID registers as read, in the order of `ID_REGS`, against what an LMK04826 reads: the registers that differ.
pub fn check_id(read: &[u8]) -> Result<(), String> {
    if read.len() != ID_REGS.len() {
        return Err(format!("{} ID registers read, {} wanted", read.len(), ID_REGS.len()));
    }
    let off: Vec<String> = ID_REGS
        .iter()
        .zip(read)
        .filter(|((_, _, want), got)| want != *got)
        .map(|((a, what, want), got)| format!("{:#05x} {} {:#04x} (an LMK04826: {:#04x})", a, what, got, want))
        .collect();
    if off.is_empty() {
        Ok(())
    } else {
        Err(format!("not an LMK04826 on the bus: {}", off.join(", ")))
    }
}

/// The chip's PLL2 lock read-back (data sheet, table 82, register 0x183): bit 1 `RB_PLL2_LD` the PLL2 digital lock
/// detect, bit 2 `RB_PLL2_LD_LOST` set when that lock detect falls, bit 0 `CLR_PLL2_LD_LOST`, which holds bit 2 clear
/// while it is set (the latch is cleared by writing it 1, then 0). The read-back is valid only while one of the two
/// status pins' multiplexers selects the PLL2 lock detect (value 2): `PLL1_LD_MUX`, bits 7:3 of 0x15f (Status_LD1,
/// table 63), or `PLL2_LD_MUX`, bits 7:3 of 0x16e (Status_LD2, table 76). The start sequence reads 0x16e and 0x183
/// after its table (0x02 at every logged start) and tests neither.
pub const PLL2_LOCK: u16 = 0x183;
pub const PLL1_LD_MUX: u16 = 0x15f;
pub const PLL2_LD_MUX: u16 = 0x16e;
pub const RB_PLL2_LD: u8 = 1 << 1;
pub const RB_PLL2_LD_LOST: u8 = 1 << 2;
pub const CLR_PLL2_LD_LOST: u8 = 1 << 0;
/// The multiplexer value that selects the PLL2 digital lock detect.
pub const LD_MUX_PLL2_DLD: u8 = 2;

/// What the lock read-back says after the table, from 0x183, 0x15f and 0x16e: Ok only with the read-back valid (a
/// status multiplexer on the PLL2 lock detect), the loss latch armed (bit 0 clear), the lock detect high and no loss
/// latched. Err says which of these failed: a read-back that is not valid, a latch held clear (a loss could not have
/// been seen), PLL2 not locked, or locked with a loss latched. The bring-up goes on only with Ok (the start sequence
/// goes on whatever it reads).
pub fn pll2_lock(r183: u8, r15f: u8, r16e: u8) -> Result<String, String> {
    let (mux1, mux2) = (r15f >> 3, r16e >> 3);
    let what = format!(
        "0x183 = {:#04x}, 0x15f = {:#04x} (PLL1_LD_MUX {}), 0x16e = {:#04x} (PLL2_LD_MUX {})",
        r183, r15f, mux1, r16e, mux2
    );
    if mux1 != LD_MUX_PLL2_DLD && mux2 != LD_MUX_PLL2_DLD {
        return Err(format!(
            "the PLL2 lock read-back is not valid: neither status multiplexer selects the PLL2 lock detect ({})",
            what
        ));
    }
    if r183 & CLR_PLL2_LD_LOST != 0 {
        return Err(format!(
            "the PLL2 loss-of-lock latch is held clear (bit 0 set): a loss could not be seen ({})",
            what
        ));
    }
    match (r183 & RB_PLL2_LD != 0, r183 & RB_PLL2_LD_LOST != 0) {
        (true, false) => Ok(format!("PLL2 locked, no loss of lock latched ({})", what)),
        (true, true) => Err(format!("PLL2 locked now, but a loss of lock is latched ({})", what)),
        (false, _) => Err(format!("PLL2 not locked ({})", what)),
    }
}

/// A bitstream file of the unit (`.bit`): the part it is for and the configuration data to stream. The header is a
/// run of fields after a fixed 13-byte start: a key (`a` design, `b` part, `c` date, `d` time) with a 16-bit big-endian
/// length and that many bytes, then `e` with a 32-bit length and the data. The data must hold the sync word
/// AA 99 55 66 near its start.
pub fn bit_payload(b: &[u8]) -> Result<(String, &[u8]), String> {
    let mut at = 13;
    let mut part = String::new();
    loop {
        let key = *b.get(at).ok_or("bitstream header cut short")?;
        if key == b'e' {
            let n = b.get(at + 1..at + 5).ok_or("bitstream header cut short")?;
            let n = u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize;
            let data = b.get(at + 5..at + 5 + n).ok_or("bitstream shorter than its header says")?;
            let head = &data[..data.len().min(256)];
            if !head.windows(4).any(|w| w == [0xaa, 0x99, 0x55, 0x66]) {
                return Err("no sync word at the start of the bitstream".into());
            }
            return Ok((part, data));
        }
        if !matches!(key, b'a'..=b'd') {
            return Err(format!("bitstream header: field {:#04x} unknown", key));
        }
        let n = b.get(at + 1..at + 3).ok_or("bitstream header cut short")?;
        let n = u16::from_be_bytes([n[0], n[1]]) as usize;
        let v = b.get(at + 3..at + 3 + n).ok_or("bitstream header cut short")?;
        if key == b'b' {
            part = String::from_utf8_lossy(v).trim_end_matches('\0').to_string();
        }
        at += 3 + n;
    }
}

/// The FPGA's version word, the first of `FIRST_READS`.
pub const FPGA_VERSION: u32 = 0x0004;

/// FPGA registers read once PCIe is up:
/// (offset, name). All lie in the first 32 KiB of the register window and support CPU reads.
pub const FIRST_READS: [(u32, &str); 9] = [
    (FPGA_VERSION, "FPGA version"),
    (0x401c, "hardware version"),
    (0x1000, "SPU control"),
    (0x2028, "TPU trigger A"),
    (0x3000, "ADC SPI bridge, last word"),
    (0x3004, "ADC SPI bridge, read data"),
    (0x4008, "SCU mode"),
    (0x4030, "SCU status 2"),
    (0x4034, "SCU status"),
];

/// The FPGA's clock meter, still named the ADC clock count after the DHO800/DHO900's register at the same offset. On
/// the MHO900 it compares two clocks (**assumed**): a gate in the FPGA's main clock f0
/// (about 250 MHz; its source is not known, the converters' returned data clock is a lead) stays high for 125000 f0
/// cycles, a 16-bit counter counts the FPGA's control clock f_A (about 100 MHz, the clock chip's SDCLKout5) meanwhile,
/// and when the gate falls a load in the f_A domain copies the count less one: 125000 · f_A / f0 − 1. Until both
/// clocks run nothing is loaded and it reads 0.
pub const ADC_CLOCK_COUNT: u32 = 0x1210;
/// What the meter reads with the clock table of hardware code 3 and up: 49999, f0/f_A = 2.5 (on two units before
/// and after starting OOS with their own tables, hardware code 3; for codes 4 to 11, which share that table, the
/// same is assumed). The DHO800/DHO900 reference of 62500 does not apply here.
pub const CLOCK_METER_COUNT: u32 = 49_999;
/// How far a count may lie from `CLOCK_METER_COUNT`: one part in 10^4, the relative tolerance of the start sequence's
/// own check (62500 · (1 ± 10^-4)). Both clocks come from the clock chip's one VCO, as far as is known, so their ratio
/// is fixed and a count varies by the gate's synchronisation only.
pub const CLOCK_METER_TOLERANCE: u32 = 5;

/// What the clock meter's word `count` says on hardware code `hw_code`. The meter is 16 bits wide (the image's counter
/// and its holding registers); what the register's upper 16 bits hold is not known, so a word with any of them set is
/// refused as such, without a ratio. Err when it never latched (0: f0 or f_A is not running; the count does not tell
/// which), and on hardware code 3 and up when it lies outside `CLOCK_METER_COUNT` ± `CLOCK_METER_TOLERANCE`. A ratio
/// given with a count assumes the counter did not wrap (a count is modulo 65536). Codes OOS has no clock table for
/// (`check_clock_code`) are refused: nothing is started on them, so no count of theirs is judged.
pub fn check_clock_meter(hw_code: u32, count: u32) -> Result<String, String> {
    check_clock_code(hw_code)?;
    if count >> 16 != 0 {
        return Err(format!(
            "{:#06x} = {:#010x}: bits above the meter's 16-bit count are set (what they mean is not known); its low 16 \
             bits read {}",
            ADC_CLOCK_COUNT,
            count,
            count & 0xffff
        ));
    }
    if count == 0 {
        return Err(format!(
            "{:#06x} = 0: the clock meter never latched: the FPGA's main clock f0 (from the converters, assumed) or its \
             control clock f_A (the clock chip's SDCLKout5) is not running (the count does not tell which)",
            ADC_CLOCK_COUNT
        ));
    }
    let ratio = format!("f0/f_A = {:.4} if the counter did not wrap", 125_000.0 / (count as f64 + 1.0));
    let (lo, hi) = (CLOCK_METER_COUNT - CLOCK_METER_TOLERANCE, CLOCK_METER_COUNT + CLOCK_METER_TOLERANCE);
    if !(lo..=hi).contains(&count) {
        return Err(format!(
            "{:#06x} = {}: not the MHO900's count ({}..={}, f0/f_A = 2.5): a wrong clock ratio, {}",
            ADC_CLOCK_COUNT, count, lo, hi, ratio
        ));
    }
    Ok(format!(
        "{:#06x} = {}: the clock meter latched at the MHO900's count ({}..={}), {}",
        ADC_CLOCK_COUNT, count, lo, hi, ratio
    ))
}
/// The ADC registers the `adc` step reads from each ADC, as raw words (the CPU XORs a mask on top).
pub const ADC_READ_REGS: std::ops::Range<u32> = 0x00..0x10;

/// The 16 data bits of a word read from the bridge's answer register (`acq::ADC_SPI_READ`), None when its valid bit
/// (`acq::ADC_SPI_VALID`) is clear.
pub fn bridge_value(word: u32) -> Option<u16> {
    (word & crate::mho::acq::ADC_SPI_VALID != 0).then_some(word as u16)
}

/// One read for the log: `rr=vvvv` (register and data, hex), or `rr=-(word)` with the whole answer word when it was
/// not marked valid.
pub fn read_token(reg: u32, word: u32) -> String {
    match bridge_value(word) {
        Some(v) => format!("{:02x}={:04x}", reg, v),
        None => format!("{:02x}=-({:#x})", reg, word),
    }
}

/// The supply cycle of low-power mode (protocols/mho-acquisition.md, section 4): on entry the CPU
/// stops the acquisition and waits for the stop, then `CYCLE_IDLE_MS`, then switches the front ends' supply,
/// then the ADCs', off one after the other, then `CYCLE_OFF_MS`; on exit the ADCs' supply, then the front ends', on
/// one after the other, `CYCLE_ON_MS`, the clock table again, `CYCLE_CLOCK_MS`. The FPGA's supply is not touched, nor
/// the FPGA. The ADC and front-end supplies stay off for as long as the scope sleeps, at least `CYCLE_OFF_MS`.
pub const CYCLE_OFF: [&str; 2] = [line::AFE_POWER, line::ADC_POWER];
pub const CYCLE_ON: [&str; 2] = [line::ADC_POWER, line::AFE_POWER];
pub const CYCLE_IDLE_MS: u64 = 100;
pub const CYCLE_OFF_MS: u64 = 1000;
pub const CYCLE_ON_MS: u64 = 100;
pub const CYCLE_CLOCK_MS: u64 = 100;
/// What a step that writes the front ends or the ADCs says after a failed access: the bus is not to be trusted, and
/// nothing in OOS clears what a cut-off sequence left in a chip.
pub const POWER_OFF: &str = "power the unit off before anything else";

/// The ADCs' and front ends' supplies switched off after a failure or without an owner of the board, in this order:
/// wait after the stop (`CYCLE_IDLE_MS`), then `CYCLE_OFF` in order, each tried even
/// when one before failed (`set(line, false)`); the FPGA's supply stays on (a configured FPGA powered off under a bound
/// PCIe endpoint is a hazard of its own). What a RESULT line says about it: Ok when every supply switched, else Err
/// with each failure, and for a partial switch which supply is off and which is not (`PARTIAL_POWER`).
pub fn power_down(
    set: &mut impl FnMut(&str, bool) -> Result<(), String>,
    sleep: &mut impl FnMut(u64),
) -> Result<String, String> {
    sleep(CYCLE_IDLE_MS);
    let (mut off, mut on, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for n in CYCLE_OFF {
        match set(n, false) {
            Ok(()) => off.push(n),
            Err(e) => {
                on.push(n);
                failed.push(e);
            }
        }
    }
    if failed.is_empty() {
        Ok("the ADC and front-end supplies are switched off again, in shutdown order (the FPGA \
            stays powered)"
            .into())
    } else if off.is_empty() {
        Err(format!("switching the supplies off failed ({}): {}", failed.join("; "), POWER_OFF))
    } else {
        Err(format!(
            "switching the supplies off failed ({}): {} off, {} not: {}",
            failed.join("; "),
            off.join(", "),
            on.join(", "),
            PARTIAL_POWER
        ))
    }
}

/// What the bring-up says when one supply switched and the next did not: the board is half powered, and the
/// consequences are unknown.
pub const PARTIAL_POWER: &str = "a supply did not switch after another had switched: power the whole unit off now";

/// The hardware code from the four strap inputs as they read, `hd_code0` first: pack GPIO12,
/// GPIO11, GPIO8 and GPIO4 as bits 0 to 3, which OOS's device tree names `hd_code3`, `hd_code2`, `hd_code1` and
/// `hd_code0` (in GPIO order), with no inversion. An MHO984 reported as hardware code 3 outside OOS read
/// `0 0 1 1` in the bring-up.
pub fn strap_code(levels: [bool; 4]) -> u32 {
    levels.iter().enumerate().map(|(i, &l)| (l as u32) << (3 - i)).sum()
}

/// Whether the bring-up may go on with hardware code `given` (`--hw-code`, already checked by `check_clock_code`) and
/// the straps' code `straps` (None when they could not be read), before anything is switched on: refused when the
/// straps read and give another code, or one OOS has no clock table for. Unread straps leave the code given, as the
/// owner states it; the steps that need the straps (`check_cycle_code`, `afe_init::check_code`) refuse them on their
/// own.
pub fn check_strap_code(given: u32, straps: Option<u32>) -> Result<(), String> {
    let Some(s) = straps else { return Ok(()) };
    check_clock_code(s).map_err(|e| format!("the straps read {}", e))?;
    if s != given {
        return Err(format!(
            "the straps read hardware code {}, not the code {} given; nothing switched on or written",
            s, given
        ));
    }
    Ok(())
}

/// The one hardware code on which the bring-up cycles the supplies: the only one the cycle's evidence is from (the
/// low-power mode's behaviour and the bring-up's runs on code-3 units).
pub const CYCLE_HW_CODE: u32 = 3;

/// Whether the supply cycle may run with hardware code `given` (`--hw-code`) and the straps' code `straps` (None when
/// they could not be read): only when both are `CYCLE_HW_CODE`. Low-power mode is unavailable on
/// code 1. The supply cycle is unverified on codes other than 3.
pub fn check_cycle_code(given: u32, straps: Option<u32>) -> Result<(), String> {
    let Some(s) = straps else {
        return Err("the hardware-code straps could not be read".into());
    };
    if s != given {
        return Err(format!("the straps read hardware code {}, not the code {} given", s, given));
    }
    match given {
        CYCLE_HW_CODE => Ok(()),
        1 => Err("hardware code 1: low-power mode unavailable".into()),
        c => Err(format!("hardware code {}: the supply cycle is established on code {} only", c, CYCLE_HW_CODE)),
    }
}

/// Bits of the acquisition status `acq::scu::STATUS` (0x4034) and its qualifier `acq::scu::STATUS2` (0x4030) that the
/// CPU's acquisition status depends on; their meaning beyond that is not known.
pub const STATUS_TOP: u32 = 1 << 6;
pub const STATUS_RUN_OPEN: u32 = 1 << 5;
pub const STATUS2_QUALIFIER: u32 = 1 << 12;

/// The acquisition status: `run` is the run bit last written to
/// `acq::scu::CTRL` (0x4004 is not read back), `auto` the AUTO indication. The first row that matches gives the
/// status: 0x4034 bit 6 → 4; AUTO and run with bit 5 clear → 2; run with bit 5 clear → 3 with 0x4030 bit 12, else 1;
/// otherwise 0, stopped.
pub fn status_decoder(r4030: u32, r4034: u32, run: bool, auto: bool) -> u8 {
    let open = r4034 & STATUS_RUN_OPEN == 0;
    if r4034 & STATUS_TOP != 0 {
        4
    } else if auto && run && open {
        2
    } else if run && open {
        if r4030 & STATUS2_QUALIFIER != 0 {
            3
        } else {
            1
        }
    } else {
        0
    }
}

/// Whether the acquisition is stopped before the supplies go off, as the low-power entry has it after its Stop:
/// the decoder on 0x4030 and 0x4034 with the run bit clear (the bring-up loads the FPGA's image anew and writes
/// no register of the FPGA but the ADC bridge `acq::ADC_SPI`, so nothing wrote the run control or armed an acquisition)
/// must give 0. Err otherwise (0x4034 bit 6 set gives 4 whatever was written).
pub fn check_idle(r4030: u32, r4034: u32) -> Result<String, String> {
    let what = format!("0x4030 = {:#010x}, 0x4034 = {:#010x}", r4030, r4034);
    match status_decoder(r4030, r4034, false, false) {
        0 => Ok(format!("acquisition stopped: the status decoder gives 0 with the run bit clear ({})", what)),
        s => Err(format!("the status decoder gives {}, not stopped ({}): the supplies stay on", s, what)),
    }
}

/// What reads of the same registers before and after the cycle, both with the supplies on, say: reads that differ (by
/// the valid bit or the data) are evidence that the cycle reached the ADCs, not proof that their supplies discharged;
/// none differing is inconclusive. Err when the two do not hold the same registers.
pub fn cycle_evidence(before: &[(u32, u32)], after: &[(u32, u32)]) -> Result<String, String> {
    if before.len() != after.len() || before.iter().zip(after).any(|(p, q)| p.0 != q.0) {
        return Err("the reads before and after the cycle are not of the same registers".into());
    }
    let n = before.iter().zip(after).filter(|(p, q)| bridge_value(p.1) != bridge_value(q.1)).count();
    Ok(if n == 0 {
        format!(
            "all {} reads the same before and after the cycle: inconclusive (the cycle may not have reached the ADCs, or \
             they came back to the same values)",
            before.len()
        )
    } else {
        format!(
            "{} of {} reads differ before and after the cycle: evidence that it reached the ADCs, not proof that their \
             supplies discharged",
            n,
            before.len()
        )
    })
}

/// The ADC's register addresses: the bridge's transfer has 7 address bits (`acq::adc_read`).
pub const ADC_REGS: std::ops::Range<u32> = 0x00..0x80;
/// Reads per census line, for the log.
pub const CENSUS_LINE_REGS: usize = 16;

/// The registers the census reads from each ADC, in ascending order: `ADC_REGS` without the OTP group
/// (`acq::OTP_REGS`), which the census never reads: an OTP or fuse read is **assumed** to take writes to control
/// registers of the group, so a read there is not known to be free of side effects, and the start
/// reads none of them. The census lists them as not read.
pub fn census_regs() -> impl Iterator<Item = u32> + Clone {
    ADC_REGS.filter(|r| !crate::mho::acq::OTP_REGS.contains(r))
}

/// Bits of ADC registers that startup polls as a status or feedback, not as a setting it wrote: (register,
/// bits, role). Bit 1 of 0x07: the start sequence's SYNC-delay scan steps the delay field of register 0x06 and reads
/// this bit after each step as its feedback. Bit 6 of 0x16 + 8k (core k of 8): the QADC calibration enables the core
/// and polls this bit, taking 1 as done (that it is a completion flag is **assumed**; nothing has
/// shown it read 0). The CPU reads register 0x0f whole, but its known fields there are settings and no bit is known
/// as a status, so 0x0f is compared whole. Two censuses are compared without these bits (`compare_census`): a
/// status may read otherwise after a cycle while the settings read the same. No other register is known as a status, a
/// feedback or a measurement; a register that changes on its own is found by reading it twice
/// (`CensusRead::live`).
pub const STATUS_BITS: [(u32, u16, &str); 9] = [
    (0x07, 1 << 1, "SYNC feedback"),
    (0x16, 1 << 6, "core 0 done"),
    (0x1e, 1 << 6, "core 1 done"),
    (0x26, 1 << 6, "core 2 done"),
    (0x2e, 1 << 6, "core 3 done"),
    (0x36, 1 << 6, "core 4 done"),
    (0x3e, 1 << 6, "core 5 done"),
    (0x46, 1 << 6, "core 6 done"),
    (0x4e, 1 << 6, "core 7 done"),
];

/// The bits of register `reg` in `STATUS_BITS`, 0 for a register with none.
pub fn status_mask(reg: u32) -> u16 {
    STATUS_BITS.iter().filter(|s| s.0 == reg).fold(0, |m, s| m | s.1)
}

/// `STATUS_BITS` for the log: each register, its bits and its role.
pub fn status_bits_line() -> String {
    let each: Vec<String> = STATUS_BITS
        .iter()
        .map(|&(r, m, role)| {
            let bits: Vec<String> = (0..16).filter(|b| m & (1 << b) != 0).map(|b| b.to_string()).collect();
            format!("{:#04x} bit {} ({})", r, bits.join(","), role)
        })
        .collect();
    format!(
        "status bits by role (the start sequence polls them as status), not compared between censuses, both ADCs: {}",
        each.join(", ")
    )
}

/// The role of a register that holds between two reads of a census but reads another value after every supply cycle.
pub const SETTLES: &str = "settles at each power-up";

/// Registers of one ADC (not of both) with a role found at the bench, with no other known meaning: (ADC, register,
/// role). Two censuses are compared without them (`compare_census`); they count as a cycle's evidence. ADC 0's 0x37
/// (`SETTLES`): on an MHO984 it read the same in both reads of each census and another, slightly different value
/// after each of three supply cycles, while ADC 1's 0x37 read the same throughout; no meaning is known
/// for it (0x37 is the `0x17 + 8k` slot of core 4 in the per-core block), and why it settles is an open question
/// (G-ACQ-13). Later findings add entries here.
pub const ADC_ROLES: [(u32, u32, &str); 1] = [(0, 0x37, SETTLES)];

/// The role of register `reg` of ADC `adc` in `ADC_ROLES`, None for a register with none.
pub fn adc_role(adc: u32, reg: u32) -> Option<&'static str> {
    ADC_ROLES.iter().find(|r| r.0 == adc && r.1 == reg).map(|r| r.2)
}

/// `ADC_ROLES` for the log: each ADC, register and role.
pub fn adc_roles_line() -> String {
    let each: Vec<String> = ADC_ROLES.iter().map(|&(a, r, role)| format!("ADC {} {:#04x} ({})", a, r, role)).collect();
    format!("registers by role, not compared between censuses: {}", each.join(", "))
}

/// One register of a census: its address and the bridge's answer words of two read transfers made back to back.
#[derive(Clone, Debug, PartialEq)]
pub struct CensusRead {
    pub reg: u32,
    pub words: [u32; 2],
}

impl CensusRead {
    /// Whether the register is live: its two back-to-back reads differ (by the valid bit or the data), so it reads
    /// something that changes on its own (a counter, a measurement, a status), not only a setting that holds. A live
    /// register is not compared with another census.
    pub fn live(&self) -> bool {
        bridge_value(self.words[0]) != bridge_value(self.words[1])
    }

    /// The read for the log: `rr=vvvv` when both reads came back valid with the same data, else both reads, each as
    /// `vvvv` or `-(word)` (`read_token`), `rr=vvvv/vvvv` for a live register.
    pub fn token(&self) -> String {
        let [a, b] = self.words;
        match (bridge_value(a), bridge_value(b)) {
            (Some(x), Some(y)) if x == y => read_token(self.reg, a),
            _ => format!("{}/{}", read_token(self.reg, a), &read_token(self.reg, b)[3..]),
        }
    }
}

/// The census of one ADC: each register of `census_regs`, read twice.
pub type CensusReads = Vec<CensusRead>;

/// The census lines of ADC `adc` in pass `pass`: `census <pass> ADC <adc>: ` and up to `CENSUS_LINE_REGS` reads in
/// `CensusRead::token`'s form. The raw words go to the owner's terminal or log only, as the `adc` step's do.
pub fn census_lines(pass: u32, adc: u32, reads: &[CensusRead]) -> Vec<String> {
    reads
        .chunks(CENSUS_LINE_REGS)
        .map(|c| {
            let t: Vec<String> = c.iter().map(CensusRead::token).collect();
            format!("census {} ADC {}: {}", pass, adc, t.join(" "))
        })
        .collect()
}

/// The census of ADC `adc` checked: exactly the registers of `census_regs`, in order, and both reads of each valid.
/// Err names the registers with a read that came back not valid (no data).
pub fn check_census(adc: u32, reads: &[CensusRead]) -> Result<(), String> {
    if !reads.iter().map(|r| r.reg).eq(census_regs()) {
        return Err(format!("ADC {}: the census does not hold the registers it reads", adc));
    }
    let bad: Vec<String> = reads
        .iter()
        .filter(|r| r.words.iter().any(|w| bridge_value(*w).is_none()))
        .map(|r| format!("{:#04x}", r.reg))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("ADC {}: {} of {} registers with a read not valid: {}", adc, bad.len(), reads.len(), bad.join(" ")))
    }
}

/// The live registers of a census of both ADCs (`[ADC 0, ADC 1]`), and how many are left to compare, for the log:
/// `<n> live (...): ADC <a> <reg>, ...; <m> compared` (registers only, no data).
pub fn census_live(reads: &[CensusReads; 2]) -> String {
    let live: Vec<String> = reads
        .iter()
        .enumerate()
        .flat_map(|(a, r)| r.iter().filter(|c| c.live()).map(move |c| format!("ADC {} {:#04x}", a, c.reg)))
        .collect();
    let n = reads[0].len() + reads[1].len();
    if live.is_empty() {
        format!("0 live (every register read the same twice back to back); {} compared", n)
    } else {
        format!(
            "{} live (the two reads differ, not compared): {}; {} compared",
            live.len(),
            live.join(", "),
            n - live.len()
        )
    }
}

/// Two censuses of both ADCs compared: how many registers were compared, how many left out as live in either census,
/// which were left out by their role (`ADC_ROLES`, named as `ADC <a> <reg>`), and which differ (named so).
#[derive(Debug, Default)]
pub struct CensusDifferences {
    pub compared: usize,
    pub live: usize,
    pub by_role: Vec<String>,
    pub differ: Vec<String>,
}

/// Two censuses of both ADCs (`[ADC 0, ADC 1]`) compared register by register, over the registers live in neither,
/// by the valid bit and the 16 data bits of the first read; when `settings_only`, the bits of `STATUS_BITS` and the
/// registers of `ADC_ROLES` are left out. Err when the censuses do not hold the same registers.
pub fn census_differences(
    first: &[CensusReads; 2],
    second: &[CensusReads; 2],
    settings_only: bool,
) -> Result<CensusDifferences, String> {
    let mut d = CensusDifferences::default();
    for (a, (x, y)) in first.iter().zip(second).enumerate() {
        if x.len() != y.len() || !x.iter().zip(y).all(|(p, q)| p.reg == q.reg) {
            return Err(format!("ADC {}: the two censuses do not hold the same registers", a));
        }
        for (p, q) in x.iter().zip(y) {
            if p.live() || q.live() {
                d.live += 1;
                continue;
            }
            if settings_only && adc_role(a as u32, p.reg).is_some() {
                d.by_role.push(format!("ADC {} {:#04x}", a, p.reg));
                continue;
            }
            d.compared += 1;
            let mask = if settings_only { !status_mask(p.reg) } else { 0xffff };
            let same = match (bridge_value(p.words[0]), bridge_value(q.words[0])) {
                (Some(u), Some(v)) => (u ^ v) & mask == 0,
                (u, v) => u.is_none() && v.is_none(),
            };
            if !same {
                d.differ.push(format!("ADC {} {:#04x}", a, p.reg));
            }
        }
    }
    Ok(d)
}

/// Census `after` (after a cycle) against census `before`, as the cycle's evidence: over the registers live in
/// neither, whole words (a status or a register of `ADC_ROLES` that changed counts), reads that differ are evidence
/// that the cycle reached the ADCs, not proof that their supplies discharged; none differing is inconclusive.
pub fn census_evidence(before: &[CensusReads; 2], after: &[CensusReads; 2]) -> Result<String, String> {
    let CensusDifferences { compared: m, live, differ, .. } = census_differences(before, after, false)?;
    Ok(if differ.is_empty() {
        format!(
            "all {} compared registers read the same before and after the cycle ({} live in either census left out): \
             inconclusive (the cycle may not have reached the ADCs, or they came back to the same values)",
            m, live
        )
    } else {
        format!(
            "{} of {} compared registers differ before and after the cycle ({} live in either census left out): \
             evidence that it reached the ADCs, not proof that their supplies discharged",
            differ.len(),
            m,
            live
        )
    })
}

/// Two censuses after a cycle each, which must read the same: over the registers live in neither, by the valid bit
/// and the data without `STATUS_BITS`, the registers of `ADC_ROLES` left out. Ok says how many were compared and how
/// many left out; Err names each register (and ADC) that differs, without its data, or says that no register was left
/// to compare.
pub fn compare_census(first: &[CensusReads; 2], second: &[CensusReads; 2]) -> Result<String, String> {
    let CensusDifferences { compared: m, live, by_role, differ } = census_differences(first, second, true)?;
    let roles = if by_role.is_empty() {
        String::new()
    } else {
        format!("; {} by role not compared: {}", by_role.len(), by_role.join(", "))
    };
    if m == 0 {
        return Err(format!(
            "no register to compare: {} are live in either census{}, so the two censuses say nothing",
            live, roles
        ));
    }
    if differ.is_empty() {
        Ok(format!(
            "{} of {} compared registers read the same ({} live in either census not comparable{}; the status bits by \
             role not compared)",
            m, m, live, roles
        ))
    } else {
        Err(format!(
            "{} of {} compared registers differ between the two censuses ({} live in either census left out{}): {}",
            differ.len(),
            m,
            live,
            roles,
            differ.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: the supplies switched off in another order than the low-power mode's, without its
    // wait first, the FPGA's supply switched, a failed switch ending the others, a failure not said or taken for a
    // success, a partial switch not named as one.
    #[test]
    fn the_supplies_go_off_in_the_required_order() {
        let log = std::cell::RefCell::new(Vec::new());
        let said = power_down(
            &mut |n, on| {
                log.borrow_mut().push(format!("{}={}", n, on as u8));
                Ok(())
            },
            &mut |ms| log.borrow_mut().push(format!("sleep {}", ms)),
        )
        .unwrap();
        assert_eq!(*log.borrow(), ["sleep 100", "afe_power=0", "adc_power=0"]);
        assert!(said.contains("switched off again") && said.contains("FPGA stays powered"));
        let failing = |bad: &'static [&'static str]| {
            let mut tried = Vec::new();
            let said = power_down(
                &mut |n, _| {
                    tried.push(n.to_string());
                    if bad.contains(&n) {
                        Err(format!("{}: busy", n))
                    } else {
                        Ok(())
                    }
                },
                &mut |_| {},
            );
            assert_eq!(tried, ["afe_power", "adc_power"], "each tried whatever failed before");
            said.unwrap_err()
        };
        let said = failing(&[line::ADC_POWER]);
        assert!(said.contains("adc_power: busy") && said.contains("afe_power off, adc_power not"), "{}", said);
        assert!(said.contains(PARTIAL_POWER), "{}", said);
        let said = failing(&[line::AFE_POWER]);
        assert!(said.contains("afe_power: busy") && said.contains("adc_power off, afe_power not"), "{}", said);
        let said = failing(&[line::AFE_POWER, line::ADC_POWER]);
        assert!(said.contains("afe_power: busy; adc_power: busy") && said.contains(POWER_OFF), "{}", said);
        assert!(!said.contains(PARTIAL_POWER), "{}", said);
    }

    #[test]
    fn the_clock_table_is_read_word_by_word() {
        assert_eq!(parse_clock_table("R0 0x000090\n\nR2 0x000200\r\nR352 0x016003\n"), Ok(vec![0x90, 0x200, 0x16003]));
        // the units' first line: a label, then a tab (hp197's MHO98, GitHub issue #4)
        assert_eq!(parse_clock_table("R0 (INIT)\t0x000090\nR0\t0x000010\n"), Ok(vec![0x90, 0x10]));
        assert!(parse_clock_table("R0 INIT 0x000090").is_err(), "a label is in brackets");
        assert!(parse_clock_table("R3 0x000200").is_err(), "the word's address is the register's");
        assert!(parse_clock_table("").is_err());
        assert!(parse_clock_table("R0 0x800000").is_err(), "a read word is no table entry");
        assert!(parse_clock_table("R0 0x1000000").is_err());
        assert!(parse_clock_table("R0 90").is_err());
        assert!(parse_clock_table("X0 0x000090").is_err());
        assert!(parse_clock_table("R0 0x000090 extra").is_err());
        let e = parse_clock_table("R0 0x000090\nR354 0x0163ab\n").unwrap_err();
        assert!(e.starts_with("line 2:") && !e.contains("63ab") && !e.contains("R354"), "no word repeated: {}", e);
    }

    // Break it catches: register 0 sent with the 3-wire mode turned off (the read-back after the table is lost), the
    // reset bit or another bit of register 0 cleared with it, bit 4 cleared in a register other than 0.
    #[test]
    fn register_0_keeps_the_3_wire_mode() {
        assert_eq!(chip_word(0x000090), 0x000080, "the reset keeps the 3-wire mode");
        assert_eq!(chip_word(0x000010), 0x000000);
        assert_eq!(chip_word(0x000080), 0x000080);
        assert_eq!(chip_word(0x000002), 0x000002);
        assert_eq!(chip_word(0x014c1f), 0x014c1f, "bit 4 of another register stays");
        assert_eq!(chip_word(0x000110), 0x000110);
    }

    // Break it catches: a chip of the family taken for the LMK04826 (the mask revision not compared), a check of the
    // vendor ID only, a short read taken as a match.
    #[test]
    fn the_id_is_the_lmk04826s_or_nothing_is_written() {
        let id: Vec<u8> = ID_REGS.iter().map(|r| r.2).collect();
        assert_eq!(check_id(&id), Ok(()));
        assert_eq!(ID_REGS.map(|r| r.0), [0x004, 0x005, 0x006, 0x00c, 0x00d]);
        let mut lmk04828 = id.clone();
        lmk04828[2] = 32;
        let e = check_id(&lmk04828).unwrap_err();
        assert!(e.contains("0x006 mask revision 0x20") && !e.contains("0x00c"), "{}", e);
        assert!(check_id(&[0xff; 5]).unwrap_err().matches(", ").count() == 4, "every register named");
        assert!(check_id(&id[..4]).is_err());
    }

    // Break it catches: an unlocked PLL2 passed, a latched loss of lock passed, the clear bit taken for the lock, a
    // lock read while no status multiplexer selects the PLL2 lock detect (the bit is not valid then), a lock read while
    // the loss latch is held clear (a loss could not have been seen).
    #[test]
    fn the_lock_read_back_needs_a_valid_read_an_armed_latch_the_lock_and_no_loss() {
        let (mux_pll2, mux_pll1, mux_low) = (0x13, 0x0b, 0x03); // PLL2 DLD, PLL1 DLD, logic low (push-pull)
        assert!(pll2_lock(0x02, mux_pll1, mux_pll2).unwrap().contains("PLL2_LD_MUX 2"));
        assert!(pll2_lock(0x02, mux_pll2, mux_low).is_ok(), "Status_LD1 on the PLL2 lock detect is valid too");
        let invalid = pll2_lock(0x02, mux_pll1, mux_low).unwrap_err();
        assert!(invalid.contains("not valid"), "{}", invalid);
        assert!(pll2_lock(0x02, 0x00, 0x00).unwrap_err().contains("not valid"));
        let held = pll2_lock(0x03, mux_pll1, mux_pll2).unwrap_err();
        assert!(held.contains("held clear"), "{}", held);
        assert!(pll2_lock(0x00, mux_pll1, mux_pll2).unwrap_err().contains("not locked"));
        assert!(pll2_lock(0x06, mux_pll1, mux_pll2).unwrap_err().contains("loss of lock is latched"));
        assert!(pll2_lock(0x04, mux_pll1, mux_pll2).unwrap_err().contains("not locked"));
        assert!(pll2_lock(0x01, mux_pll1, mux_pll2).is_err(), "bit 0 is the clear bit, not the lock");
    }

    #[test]
    fn frames_go_out_most_significant_bit_first() {
        let f = frame_bits(0x80_0001);
        assert!(f[0] && f[23]);
        assert_eq!(f.iter().filter(|b| **b).count(), 2);
        assert_eq!(read_word(0x00c), 0x80_0c00);
        assert_eq!(read_word(0xffff), 0x9f_ff00, "13 address bits");
    }

    #[test]
    fn the_own_clock_table_is_for_hardware_code_3_and_up() {
        for code in 1..=11 {
            assert!(crate::mho::acq::fpga_image(code).is_some(), "code {}", code);
            assert_eq!(check_clock_code(code).is_ok(), code >= 3, "code {}", code);
        }
        for code in [0, 1, 2, 12] {
            assert!(check_clock_code(code).unwrap_err().contains("OOS has no clock table"), "code {}", code);
        }
    }

    fn bit_file(data: &[u8]) -> Vec<u8> {
        let mut b = vec![0x00, 0x09, 0x0f, 0xf0, 0x0f, 0xf0, 0x0f, 0xf0, 0x0f, 0xf0, 0x00, 0x00, 0x01];
        for (k, v) in [
            (b'a', &b"design;UserID=0\0"[..]),
            (b'b', b"7k160tffg676\0"),
            (b'c', b"2026/05/22\0"),
            (b'd', b"10:32:00\0"),
        ] {
            b.push(k);
            b.extend((v.len() as u16).to_be_bytes());
            b.extend(v);
        }
        b.push(b'e');
        b.extend((data.len() as u32).to_be_bytes());
        b.extend(data);
        b
    }

    #[test]
    fn the_bitstream_payload_starts_after_the_header() {
        let data =
            [[0xffu8; 32].as_slice(), &[0x00, 0x00, 0x00, 0xbb, 0x11, 0x22, 0x00, 0x44], &[0xaa, 0x99, 0x55, 0x66]]
                .concat();
        let f = bit_file(&data);
        assert_eq!(bit_payload(&f), Ok(("7k160tffg676".to_string(), &data[..])));
        assert!(bit_payload(&bit_file(&[0xff; 64])).is_err(), "no sync word");
        assert!(bit_payload(&f[..f.len() - 1]).is_err(), "cut short");
        assert!(bit_payload(&[0u8; 20]).is_err());
    }

    // Break it catches: a meter that never latched (0) passed, the DHO800/DHO900's 62500 taken as the MHO900's count, a
    // window wider than one part in 10^4, bits above the 16-bit count ignored or turned into a ratio, a count passed
    // on a hardware code OOS has no clock table for.
    #[test]
    fn the_clock_meter_must_latch_at_the_ratio_of_two_and_a_half() {
        let ok = check_clock_meter(3, 49_999).unwrap();
        assert!(ok.contains("0x1210 = 49999") && ok.contains("f0/f_A = 2.5000 if the counter did not wrap"), "{}", ok);
        assert!(check_clock_meter(3, 49_994).is_ok() && check_clock_meter(11, 50_004).is_ok());
        for c in [49_993, 50_005, 62_500] {
            let e = check_clock_meter(3, c).unwrap_err();
            assert!(e.contains("wrong clock ratio") && e.contains("49994..=50004"), "{}", e);
        }
        assert!(check_clock_meter(3, 62_499).unwrap_err().contains("f0/f_A = 2.0000"), "the DHO's count: a 2:1 ratio");
        // the nominal count with an upper bit set: refused for the bit, never turned into a ratio
        for code in [3, 11] {
            let e = check_clock_meter(code, 0x1_c34f).unwrap_err();
            assert!(e.contains("bits above") && e.contains("0x0001c34f") && !e.contains("f0/f_A"), "{}", e);
        }
        for code in [3, 11] {
            let e = check_clock_meter(code, 0).unwrap_err();
            assert!(e.contains("never latched") && e.contains("SDCLKout5"), "{}", e);
        }
        for code in [0, 1, 2, 12] {
            assert!(check_clock_meter(code, 49_999).unwrap_err().contains("no clock table"), "code {}", code);
        }
        assert_eq!(CLOCK_METER_TOLERANCE * 10_000, CLOCK_METER_COUNT + 1, "one part in 10^4");
    }

    // Break it catches: the FPGA's supply cycled with the others, the required order turned round (the ADCs' supply off
    // first or on last), a wait other than the low-power mode's.
    #[test]
    fn the_supply_cycle_follows_low_power_order() {
        assert_eq!(CYCLE_OFF, [line::AFE_POWER, line::ADC_POWER]);
        assert_eq!(CYCLE_ON, [line::ADC_POWER, line::AFE_POWER]);
        assert!(!CYCLE_OFF.contains(&line::FPGA_POWER) && !CYCLE_ON.contains(&line::FPGA_POWER));
        assert_eq!((CYCLE_IDLE_MS, CYCLE_OFF_MS, CYCLE_ON_MS, CYCLE_CLOCK_MS), (100, 1000, 100, 100));
    }

    // Break it catches: an answer without the valid bit taken as data, the bits above the 16 data bits kept.
    #[test]
    fn a_bridge_answer_counts_only_with_its_valid_bit() {
        assert_eq!(bridge_value(0x1_abcd), Some(0xabcd));
        assert_eq!(bridge_value(0x0_abcd), None);
        assert_eq!(bridge_value(0x8001_0002), Some(2));
        assert_eq!(read_token(0x0a, 0x1_0080), "0a=0080");
        assert_eq!(read_token(0x7f, 0x1234), "7f=-(0x1234)");
    }

    // Break it catches: the straps packed in the device tree's name order (hd_code0 as bit 0), an inversion.
    #[test]
    fn the_straps_pack_into_the_hardware_code() {
        assert_eq!(strap_code([false, false, true, true]), 3, "the code-3 MHO984's straps");
        assert_eq!(strap_code([true, false, false, false]), 8);
        assert_eq!(strap_code([false, false, false, true]), 1);
        assert_eq!(strap_code([true; 4]), 15);
    }

    // Break it catches: a hand-given --hw-code trusted over straps that read another code, straps that read a code
    // OOS has no clock table for passed, or unread straps refused here (the steps that need them refuse on their own).
    #[test]
    fn the_straps_must_agree_with_the_code_given_before_anything_is_switched() {
        assert_eq!(check_strap_code(3, Some(3)), Ok(()));
        assert_eq!(check_strap_code(3, None), Ok(()), "unread straps: the code given stands");
        let e = check_strap_code(3, Some(4)).unwrap_err();
        assert!(
            e.contains("straps read hardware code 4, not the code 3 given") && e.contains("nothing switched"),
            "{}",
            e
        );
        for s in [0, 1, 2, 12, 15] {
            let e = check_strap_code(3, Some(s)).unwrap_err();
            assert!(e.contains("the straps read hardware code") && e.contains("no clock table"), "{}", e);
        }
    }

    // Break it catches: the cycle on hardware code 1 (refuses it), on a code nothing establishes, on straps that
    // could not be read or that read another code than the one given.
    #[test]
    fn the_cycle_runs_on_hardware_code_3_with_matching_straps_only() {
        assert_eq!(check_cycle_code(3, Some(3)), Ok(()));
        assert!(check_cycle_code(1, Some(1)).unwrap_err().contains("hardware code 1: low-power mode unavailable"));
        for c in [0, 2, 4, 11] {
            assert!(check_cycle_code(c, Some(c)).unwrap_err().contains("code 3 only"), "{}", c);
        }
        assert!(check_cycle_code(3, Some(2)).unwrap_err().contains("not the code 3 given"));
        assert!(check_cycle_code(3, None).unwrap_err().contains("could not be read"));
    }

    // Break it catches: a decoder row taken in another order (bit 6 below the run rows), the qualifier ignored, a
    // status other than 0 taken as stopped, the run bit assumed set by the idle check.
    #[test]
    fn idle_requires_a_zero_status_code() {
        assert_eq!(status_decoder(0, STATUS_TOP, true, true), 4);
        assert_eq!(status_decoder(0, 0, true, true), 2);
        assert_eq!(status_decoder(STATUS2_QUALIFIER, 0, true, false), 3);
        assert_eq!(status_decoder(0, 0, true, false), 1);
        assert_eq!(status_decoder(0, STATUS_RUN_OPEN, true, true), 0);
        assert_eq!(status_decoder(STATUS2_QUALIFIER, 0, false, true), 0, "run clear: stopped");
        assert!(check_idle(STATUS2_QUALIFIER, 0x2000).unwrap().contains("acquisition stopped"));
        let e = check_idle(0, STATUS_TOP | 0x2000).unwrap_err();
        assert!(e.contains("gives 4") && e.contains("the supplies stay on"), "{}", e);
    }

    // Break it catches: equal reads taken as proof of the cycle, a change of the valid bit only missed, bits above the
    // data counted, reads of different registers compared.
    #[test]
    fn reads_before_and_after_the_cycle_are_evidence_or_inconclusive() {
        let before = [(0, 0x1_0700), (1, 0x1_0000), (2, 0x1_8080)];
        let same = cycle_evidence(&before, &[(0, 0x1_0700), (1, 0x8001_0000), (2, 0x1_8080)]).unwrap();
        assert!(same.starts_with("all 3 reads the same") && same.contains("inconclusive"), "{}", same);
        let moved = cycle_evidence(&before, &[(0, 0x1_0701), (1, 0x0_0000), (2, 0x1_8080)]).unwrap();
        assert!(moved.starts_with("2 of 3 reads differ") && moved.contains("not proof"), "{}", moved);
        assert!(cycle_evidence(&before, &before[..2]).is_err());
        assert!(cycle_evidence(&before, &[(0, 0x1_0700), (2, 0x1_0000), (1, 0x1_8080)]).is_err());
    }

    // Break it catches: a register of the OTP/fuse group read, a register next to it left out, a register of the ADC
    // left out at either end, an address the bridge cannot send.
    #[test]
    fn the_census_reads_every_register_but_the_otp_fuse_group() {
        let regs: Vec<u32> = census_regs().collect();
        assert_eq!(regs.len(), 128 - 7);
        assert!(regs.iter().all(|r| !(0x5f..=0x65).contains(r)));
        for r in [0x00, 0x5e, 0x66, 0x7f] {
            assert!(regs.contains(&r), "{:#04x}", r);
        }
        assert!(regs.windows(2).all(|w| w[0] < w[1]));
        assert!(regs.iter().all(|&r| (0..2).all(|a| crate::mho::acq::adc_read(a, r).is_some())));
        assert!(crate::mho::acq::adc_read(0, ADC_REGS.end).is_none(), "ADC_REGS is the bridge's whole range");
    }

    const VALID: u32 = crate::mho::acq::ADC_SPI_VALID;

    fn synthetic(seed: u32) -> CensusReads {
        census_regs()
            .map(|r| {
                let w = VALID | (((r * 0x0101) ^ seed) & 0xffff);
                CensusRead { reg: r, words: [w, w] }
            })
            .collect()
    }

    /// The index of register `r` in a census.
    fn idx(r: u32) -> usize {
        census_regs().position(|x| x == r).unwrap()
    }

    /// Both reads of entry `i` set to `word`: a register that reads otherwise, not live.
    fn set(reads: &mut CensusReads, i: usize, word: u32) {
        reads[i].words = [word, word];
    }

    // Break it catches: a line that drops a read, reads of another ADC or pass mixed in, the census printed in another
    // form than the adc step's reads (the host tool parses it), a live register printed with one read only.
    #[test]
    fn the_census_prints_every_read_in_lines_of_sixteen() {
        let reads = synthetic(0);
        let lines = census_lines(2, 1, &reads);
        assert_eq!(lines.len(), 121usize.div_ceil(CENSUS_LINE_REGS));
        assert!(lines.iter().all(|l| l.starts_with("census 2 ADC 1: ")));
        let tokens: Vec<&str> = lines.iter().flat_map(|l| l["census 2 ADC 1: ".len()..].split(' ')).collect();
        assert_eq!(tokens.len(), 121);
        assert_eq!(tokens[0], "00=0000");
        assert_eq!(tokens[0x5f], "66=6666", "0x5f..=0x65 are not in the census");
        let mut bad = reads.clone();
        set(&mut bad, 3, 0x1234);
        bad[4].words[1] = 0x1234;
        bad[5].words[1] ^= 0x0100;
        bad[6].words[1] |= 0x8000_0000;
        let line = &census_lines(1, 0, &bad)[0];
        assert!(line.contains(" 03=-(0x1234)/-(0x1234) "), "{}", line);
        assert!(line.contains(" 04=0404/-(0x1234) "), "{}", line);
        assert!(line.contains(" 05=0505/0405 "), "a live register shows both reads: {}", line);
        assert!(line.contains(" 06=0606 "), "bits above the data do not count: {}", line);
    }

    // Break it catches: a census with a read not valid passed (the first or the second read of a register), the
    // registers not named, a census of other registers (one left out, the OTP/fuse group read) passed.
    #[test]
    fn every_census_read_must_be_valid() {
        let reads = synthetic(0x5a5a);
        assert_eq!(check_census(0, &reads), Ok(()));
        let mut bad = reads.clone();
        bad[0].words[0] = 0;
        bad[120].words[1] &= !VALID;
        let e = check_census(1, &bad).unwrap_err();
        assert!(e.contains("ADC 1: 2 of 121 registers with a read not valid: 0x00 0x7f"), "{}", e);
        assert!(check_census(0, &reads[1..]).is_err());
        let mut otp = reads.clone();
        otp[0x5f].reg = 0x5f;
        assert!(check_census(0, &otp).is_err());
    }

    // Break it catches: two reads back to back that differ (by data or the valid bit) not marked live, a register
    // whose reads differ only above the data marked live, the live registers not named or their data printed.
    #[test]
    fn a_register_whose_two_reads_differ_is_live() {
        let mut one = [synthetic(1), synthetic(2)];
        assert!(one.iter().flatten().all(|c| !c.live()));
        assert_eq!(census_live(&one), "0 live (every register read the same twice back to back); 242 compared");
        one[0][0x37].words[1] ^= 0x0040;
        one[1][idx(0x6a)].words[1] &= !VALID;
        one[1][0x10].words[1] |= 0x8000_0000;
        assert!(one[0][0x37].live() && one[1][idx(0x6a)].live() && !one[1][0x10].live());
        let s = census_live(&one);
        assert_eq!(s, "2 live (the two reads differ, not compared): ADC 0 0x37, ADC 1 0x6a; 240 compared");
        assert!(!s.contains(&format!("{:04x}", one[0][0x37].words[1] & 0xffff)), "no data: {}", s);
    }

    // Break it catches: two censuses with different data passed as the same, a change of the valid bit only missed,
    // the differing data printed, bits above the data compared (they are not the ADC's), ADC 1 not compared.
    #[test]
    fn a_second_census_must_read_the_same() {
        let one = [synthetic(1), synthetic(2)];
        let ok = compare_census(&one, &one.clone()).unwrap();
        assert!(ok.starts_with("241 of 241 compared registers read the same"), "{}", ok);
        let mut high = one.clone();
        let w = high[0][5].words[0] | 0x8000_0000;
        set(&mut high[0], 5, w);
        assert!(compare_census(&one, &high).is_ok(), "only the valid bit and the data count");
        let mut two = one.clone();
        let w = two[1][0x10].words[0] ^ 0x0004;
        set(&mut two[1], 0x10, w);
        let w = two[0][2].words[0] & !VALID;
        set(&mut two[0], 2, w);
        let e = compare_census(&one, &two).unwrap_err();
        assert!(
            e.starts_with("2 of 241 compared registers differ between the two censuses")
                && e.contains("ADC 0 0x02")
                && e.contains("ADC 1 0x10"),
            "{}",
            e
        );
        let data = format!("{:04x}", w & 0xffff);
        assert!(!e.contains(&data), "no data in the message: {}", e);
        let mut short = one.clone();
        short[1].pop();
        assert!(compare_census(&one, &short).unwrap_err().contains("same registers"));
    }

    // Break it catches: a register that changes between back-to-back reads compared across censuses (and failing them),
    // a register live in only one of the two censuses compared, a register stable in both censuses but differing
    // between them passed because another one is live, two censuses passed with nothing left to compare.
    #[test]
    fn a_live_register_is_left_out_and_a_settled_one_still_fails() {
        let one = [synthetic(1), synthetic(2)];
        let mut two = one.clone();
        two[0][0x37].words = [VALID | 0x0001, VALID | 0x0002];
        let mut first = one.clone();
        first[1][idx(0x66)].words[1] ^= 0x2000;
        let w = two[1][idx(0x66)].words[0] ^ 0x4000;
        set(&mut two[1], idx(0x66), w);
        let ok = compare_census(&first, &two).unwrap();
        assert_eq!(
            ok,
            "240 of 240 compared registers read the same (2 live in either census not comparable; the status bits by \
             role not compared)"
        );
        let w = two[1][idx(0x7a)].words[0] ^ 0x4000;
        set(&mut two[1], idx(0x7a), w);
        let e = compare_census(&first, &two).unwrap_err();
        assert_eq!(
            e,
            "1 of 240 compared registers differ between the two censuses (2 live in either census left out): ADC 1 0x7a"
        );
        let mut all = one.clone();
        all.iter_mut().flatten().for_each(|c| c.words[1] ^= 1);
        let e = compare_census(&all, &one).unwrap_err();
        assert!(e.starts_with("no register to compare: 242 are live"), "{}", e);
    }

    // Break it catches: ADC 0's 0x37 failing two censuses when it reads another value after a cycle, the role taken for
    // both ADCs (ADC 1's 0x37 holds and is compared), the register not named, its change not counted as evidence.
    #[test]
    fn a_register_that_settles_at_each_power_up_is_left_out_on_its_adc_only() {
        assert_eq!(ADC_ROLES, [(0, 0x37, SETTLES)]);
        assert_eq!(adc_role(0, 0x37), Some("settles at each power-up"));
        assert_eq!(adc_role(1, 0x37), None);
        assert_eq!(
            adc_roles_line(),
            "registers by role, not compared between censuses: ADC 0 0x37 (settles at each power-up)"
        );
        let one = [synthetic(1), synthetic(2)];
        let mut two = one.clone();
        let w = two[0][0x37].words[0] ^ 0x01a0;
        set(&mut two[0], 0x37, w);
        let ok = compare_census(&one, &two).unwrap();
        assert_eq!(
            ok,
            "241 of 241 compared registers read the same (0 live in either census not comparable; 1 by role not \
             compared: ADC 0 0x37; the status bits by role not compared)"
        );
        assert!(census_evidence(&one, &two).unwrap().starts_with("1 of 242 compared registers differ"));
        let mut three = one.clone();
        let w = three[1][0x37].words[0] ^ 0x01a0;
        set(&mut three[1], 0x37, w);
        let e = compare_census(&one, &three).unwrap_err();
        assert!(
            e.ends_with("(0 live in either census left out; 1 by role not compared: ADC 0 0x37): ADC 1 0x37"),
            "{}",
            e
        );
    }

    // Break it catches: a status bit by role failing the comparison of two censuses, a setting bit of the same register
    // left out with it, the status bits not counted as the cycle's evidence, the roles not those the start sequence
    // polls (0x07 bit 1, bit 6 of 0x16 + 8k for the eight cores).
    #[test]
    fn status_bits_by_role_are_not_compared_but_count_as_evidence() {
        let regs: Vec<u32> = STATUS_BITS.iter().map(|s| s.0).collect();
        assert_eq!(regs, [0x07, 0x16, 0x1e, 0x26, 0x2e, 0x36, 0x3e, 0x46, 0x4e]);
        assert_eq!(status_mask(0x07), 0x0002);
        assert!((0..8).all(|k| status_mask(0x16 + 8 * k) == 0x0040));
        assert_eq!(status_mask(0x0f), 0, "0x0f has no bit named a status");
        assert_eq!(status_mask(0x37), 0);
        let line = status_bits_line();
        assert!(line.contains("0x07 bit 1 (SYNC feedback)") && line.contains("0x4e bit 6 (core 7 done)"), "{}", line);
        let one = [synthetic(1), synthetic(2)];
        let mut two = one.clone();
        let w = two[1][0x07].words[0] ^ 0x0002;
        set(&mut two[1], 0x07, w);
        let w = two[0][0x36].words[0] ^ 0x0040;
        set(&mut two[0], 0x36, w);
        assert!(compare_census(&one, &two).is_ok());
        let ev = census_evidence(&one, &two).unwrap();
        assert!(ev.starts_with("2 of 242 compared registers differ before and after the cycle"), "{}", ev);
        assert!(census_evidence(&one, &one).unwrap().contains("inconclusive"));
        let w = two[1][0x07].words[0] ^ 0x0001;
        set(&mut two[1], 0x07, w);
        assert!(compare_census(&one, &two).unwrap_err().contains("ADC 1 0x07"));
    }

    #[test]
    fn the_first_reads_stay_in_the_mapped_window() {
        assert!(FIRST_READS.iter().all(|(o, _)| *o < 0x8000 && o % 4 == 0));
        assert_eq!(FIRST_READS[0].0, FPGA_VERSION);
        // every register the adc step reads makes a read transfer for both ADCs
        assert!(ADC_READ_REGS.clone().all(|r| (0..2).all(|a| crate::mho::acq::adc_read(a, r).is_some())));
        assert_eq!(ADC_CLOCK_COUNT % 4, 0);
    }
}
