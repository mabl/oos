// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The register table of the MHO900's clock chip, a TI LMK04826, as OOS's own source (docs/protocols/mho-acquisition.md,
//! section 1.1): every register composed from its named fields with the meaning TI's data sheet gives them (TI
//! SNAS605AS, "LMK0482x Ultra Low-Noise JESD204B Compliant Clock Jitter Cleaner With Dual Loop PLLs", revision AS,
//! May 2020; sections and tables named at each register). No byte of a stock table is in it.
//!
//! What the board needs is the clock plan the units' table of hardware code 3 and up sets, as far as that table and
//! the data sheet show it (hardware codes 1 and 2 have tables of their own; the bring-up writes the
//! unit's for them):
//!
//! - **single-loop mode** (section 9.4.3, table 8): PLL1 powered down, the reference on OSCin straight into PLL2;
//! - **PLL2**: reference divider 1, the reference doubler on, prescaler 2, feedback divider 50, so the VCO runs at
//!   200 × OSCin on VCO0. The stock system's timing (a 250 ps sample period, a 4 ns FPGA clock, a 1 GHz generator
//!   DAC reference) fits a 2 GHz VCO and so a 10 MHz OSCin; neither frequency has been measured, and 2 GHz is above the
//!   LMK04826's guaranteed VCO0 range of 1840 to 1970 MHz (data sheet, electrical characteristics);
//! - **outputs** (by divider at that VCO): DCLKout2 ÷8 (250 MHz, LVDS, with duty cycle correction), DCLKout4 ÷20
//!   (100 MHz, LVPECL 1600 mV) with the same clock on SDCLKout5 (LVDS), DCLKout6 the VCO itself (2 GHz, LVDS) with the
//!   same clock on SDCLKout7 (LVDS), DCLKout8 ÷2 (1 GHz, LCPECL) with SYSREF on SDCLKout9 (LCPECL), DCLKout10 ÷16
//!   (125 MHz, LVDS) with SYSREF on SDCLKout11 (LVPECL 1600 mV), OSCout the buffered OSCin (LVCMOS); SDCLKout3 and the
//!   groups 0/1 and 12/13 off. An SDCLKout carries its group's device clock when SDCLKoutY_MUX selects it (table 22);
//!   SDCLKoutY_PD powers down only its SYSREF path (figure 12: the digital delay, half step and analog delay), and with
//!   SDCLKoutY_DIS_MODE 0 the output stays active (table 24; section 11.1.1.5: SDCLKoutY_PD "can be set" where the pair
//!   uses no SYSREF): only SDCLKoutY_FMT turns the output off (table 25). Which device each output feeds is **not
//!   known**: the board's nets are not traced (the comments name leads, assumed; SDCLKout5 is shown necessary for the
//!   FPGA's clock count at 0x1210, `bringup::ADC_CLOCK_COUNT`);
//! - **SYSREF**: the pulser, with SYSREF requests from the SYNC/SYSREF_REQ pin enabled (continuous pulses while the pin
//!   is asserted) and SYNC mode 3 (a write of SYSREF_PULSE_CNT starts a pulse train), SYSREF divider 320 (6.25 MHz at
//!   2 GHz), the local SYSREF digital delay two VCO cycles; where that pin is driven from is not known;
//! - **status pins**: Status_LD2 the PLL2 lock detect (push-pull), which also makes the lock read-back of 0x183 valid
//!   (table 82); Status_LD1 the PLL1 lock detect (push-pull; low, as PLL1 is off).
//!
//! The rules for a field the plan does not set: a value the data sheet requires is written as it requires it (the fixed
//! registers, SYSREF_CLR, the lock window); a field without effect in this mode (PLL1 and its inputs, holdover, the
//! fields of a powered-down output, delays not used) keeps its power-on default, named as such; where the data sheet's
//! table for single-loop mode or a field's own definition calls for a value, that value. Where the data sheet leaves a
//! choice open and nothing here explains one value over another, the table takes the value the stock system writes,
//! named with its field (`SDCLK_DDLY`, the SYNC mode, DCLKout8's glitchless analog-delay power), and the registers the
//! stock system writes outside the data sheet's map are written as it writes them (`OUTSIDE_MAP`); gap G-ACQ-12 keeps
//! what stays unexplained. Where this differs from the units' tables, `DIFFERENCES` says so per field and why;
//! `compare` checks a unit's table against this one.
//!
//! The order is the data sheet's recommended programming sequence (section 9.5.1): register 0 with RESET, 0x000 to
//! 0x165 in numeric order, 0x171, 0x172, 0x17C, 0x17D, then 0x166 to 0x1FFF; writing 0x168 starts PLL2's VCO
//! calibration. Read-only registers (the ID and read-back registers) are not written. **Verified on the
//! unit** (an MHO984, hardware code 3): PLL2 locks and the FPGA's clock meter reads 49999.

use crate::mho::bringup::chip_word;

/// An output format (DCLKoutX_FMT, SDCLKoutY_FMT: table 25).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Off = 0,
    Lvds = 1,
    Lvpecl1600 = 5,
    Lcpecl = 7,
}

/// The input of a device clock buffer (DCLKoutX_MUX: table 21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DclkMux {
    /// the divider alone
    Divider = 0,
    /// the divider with duty cycle correction and half step
    DividerDcc = 1,
    /// the VCO, the divider unused (an equivalent divide of 1)
    Bypass = 2,
}

/// One output group: a device clock DCLKoutX and its partner SDCLKoutY (Y = X + 1), registers 0x100 + 4·X to
/// 0x107 + 4·X (section 9.7.2, tables 19 to 25).
#[derive(Clone, Copy, Debug)]
pub struct Group {
    /// X, the device clock's number (0, 2, ..., 12)
    pub x: u8,
    /// whether the group is powered (CLKoutX_Y_PD = 0, table 24)
    pub powered: bool,
    /// DCLKoutX_DIV (table 19)
    pub div: u8,
    pub mux: DclkMux,
    pub dclk_fmt: Fmt,
    /// SDCLKoutY_MUX = 1, the SYSREF output instead of the device clock (table 22)
    pub sysref: bool,
    /// whether SDCLKoutY's SYSREF path is powered (SDCLKoutY_PD = 0, table 24): the digital delay, half step and
    /// analog delay that figure 12 draws inside SDCLKoutY_PD. It does not switch the output: with SDCLKoutY_DIS_MODE 0
    /// the output stays active and carries what SDCLKoutY_MUX selects (the device clock needs no SYSREF path)
    pub sysref_path: bool,
    /// SDCLKoutY_FMT; `Fmt::Off` is what powers the output down (table 25)
    pub sdclk_fmt: Fmt,
    /// whether DCLKoutX's glitchless analog delay is powered (DCLKoutX_ADLYg_PD = 0, table 24)
    pub adlyg_powered: bool,
}

/// The power-on default of DCLKoutX_DIV (table 19): 2 for X = 0 and 12, 4 for X = 2, 8 for the others.
const fn div_default(x: u8) -> u8 {
    match x {
        0 | 12 => 2,
        2 => 4,
        _ => 8,
    }
}

/// A group powered down with all its fields at their defaults but the power-downs and the formats (off).
const fn unused(x: u8) -> Group {
    Group {
        x,
        powered: false,
        div: div_default(x),
        mux: DclkMux::Divider,
        dclk_fmt: Fmt::Off,
        sysref: false,
        sysref_path: false,
        sdclk_fmt: Fmt::Off,
        adlyg_powered: false,
    }
}

/// The seven output groups.
pub const GROUPS: [Group; 7] = [
    // DCLKout0/SDCLKout1: powered down on hardware code 3 and up (used on codes 1 and 2; no consumer known)
    unused(0),
    // DCLKout2: VCO ÷8, 250 MHz at a 2 GHz VCO, LVDS, with duty cycle correction; consumer not known (the FPGA's
    // main clock is 250 MHz, but the FPGA image takes it through a ÷2 buffer from a 500 MHz source, assumed: not this
    // output). SDCLKout3 off (format off): no consumer known.
    Group {
        x: 2,
        powered: true,
        div: 8,
        mux: DclkMux::DividerDcc,
        dclk_fmt: Fmt::Lvds,
        sysref: false,
        sysref_path: false,
        sdclk_fmt: Fmt::Off,
        adlyg_powered: false,
    },
    // DCLKout4: VCO ÷20, 100 MHz, LVPECL 1600 mV; consumer not known (another 100 MHz clock into the FPGA, assumed).
    // SDCLKout5: the same 100 MHz device clock (SDCLKoutY_MUX 0; its SYSREF path powered down, as no SYSREF goes out
    // here), in LVDS. It feeds the FPGA's control clock, a clock its count at 0x1210 needs (`bringup::ADC_CLOCK_COUNT`):
    // on an MHO984 that count stayed 0 with this output off and read 49999, as with the units' tables, with it on, the
    // rest of the table the same (which FPGA input it reaches is assumed: the board's net is not traced). LVDS because
    // the FPGA image takes its control clock through an LVDS input (**assumed**).
    Group {
        x: 4,
        powered: true,
        div: 20,
        mux: DclkMux::Divider,
        dclk_fmt: Fmt::Lvpecl1600,
        sysref: false,
        sysref_path: false,
        sdclk_fmt: Fmt::Lvds,
        adlyg_powered: false,
    },
    // DCLKout6: the VCO, 2 GHz, LVDS (bypass: the divider is unused; its field holds 1, the bypass's equivalent divide);
    // consumer not known (the ADCs' sample clock, assumed). SDCLKout7: the same 2 GHz device clock (SDCLKoutY_MUX 0,
    // SYSREF path powered down), in LVDS like DCLKout6. Its consumer is not known (the second ADC's sample clock,
    // assumed): the count at 0x1210 does not need it (on an MHO984 it read 49999 with SDCLKout5 on and this output
    // off, and 0 with this output on and SDCLKout5 off), and it is on because the units' tables have it on with the
    // acquisition working; LVDS is the format they use, the standard its consumer needs is not known.
    Group {
        x: 6,
        powered: true,
        div: 1,
        mux: DclkMux::Bypass,
        dclk_fmt: Fmt::Lvds,
        sysref: false,
        sysref_path: false,
        sdclk_fmt: Fmt::Lvds,
        adlyg_powered: false,
    },
    // DCLKout8: VCO ÷2, 1 GHz, LCPECL, and SYSREF on SDCLKout9, LCPECL; consumer not known (the generator DAC's 1 GHz
    // clock and its SYSREF, assumed). Its glitchless analog delay is powered, as the stock system sets it (the only
    // group so; no analog delay is selected, so the data sheet gives it no effect here: G-ACQ-12).
    Group {
        x: 8,
        powered: true,
        div: 2,
        mux: DclkMux::Divider,
        dclk_fmt: Fmt::Lcpecl,
        sysref: true,
        sysref_path: true,
        sdclk_fmt: Fmt::Lcpecl,
        adlyg_powered: true,
    },
    // DCLKout10: VCO ÷16, 125 MHz, LVDS, and SYSREF on SDCLKout11, LVPECL 1600 mV; consumer not known (the FPGA's
    // transceiver reference for the generator DAC's link, and its SYSREF, assumed).
    Group {
        x: 10,
        powered: true,
        div: 16,
        mux: DclkMux::Divider,
        dclk_fmt: Fmt::Lvds,
        sysref: true,
        sysref_path: true,
        sdclk_fmt: Fmt::Lvpecl1600,
        adlyg_powered: false,
    },
    // DCLKout12/SDCLKout13: powered down on hardware code 3 and up (used on codes 1 and 2; no consumer known)
    unused(12),
];

/// SDCLKoutY_DDLY (table 22), the local SYSREF digital delay, in every group: code 1, two VCO cycles, as the stock system
/// sets it. On SDCLKout9 and 11 it delays SYSREF against its device clock; on SDCLKout5 and 7, which carry the device
/// clock, and in the groups that are off it has no effect. Why two cycles and not the bypass is not known (G-ACQ-12).
pub const SDCLK_DDLY: u8 = 1;

/// The word the stock system writes to the address 0x102 + 4·X of each group, which is not in the data sheet's register
/// map (table 11; the same as the group's digital delay counters at 0x101 + 4·X hold). Its meaning and reset value are
/// not known; written as the stock system writes it, in its place (`OUTSIDE_MAP`, G-ACQ-12).
pub const GROUP_HOLE: u8 = 0x55;

/// The registers of a group (section 9.7.2), in numeric order, as (address, data).
pub fn group_words(g: &Group) -> [(u16, u8); 8] {
    let base = 0x100 + 4 * g.x as u16;
    let bit = |b: bool, n: u8| (b as u8) << n;
    [
        // table 19: CLKoutX_Y_ODL 0, CLKoutX_Y_IDL 0 (default drive levels), DCLKoutX_DIV (32 is written 0)
        (base, g.div & 0x1f),
        // table 20: DCLKoutX_DDLY_CNTH 5, _CNTL 5 (defaults; no digital delay is used)
        (base + 1, 5 << 4 | 5),
        // not in the register map: the stock system's word (`GROUP_HOLE`)
        (base + 2, GROUP_HOLE),
        // table 21: DCLKoutX_ADLY 0, DCLKoutX_ADLY_MUX 0 (defaults; no analog delay), DCLKoutX_MUX
        (base + 3, g.mux as u8),
        // table 22: DCLKoutX_HS 0, SDCLKoutY_MUX (SYSREF or device clock), SDCLKoutY_DDLY (`SDCLK_DDLY`),
        // SDCLKoutY_HS 0
        (base + 4, bit(g.sysref, 5) | SDCLK_DDLY << 1),
        // table 23: SDCLKoutY_ADLY_EN 0, SDCLKoutY_ADLY 0 (defaults; no analog delay)
        (base + 5, 0),
        // table 24: DCLKoutX_DDLY_PD 1: the digital delay is used only for a SYNC, which this table does not do
        // (section 9.3.1, item 3: powered down after it); DCLKoutX_HSg_PD 1, DCLKoutX_ADLY_PD 1 (defaults: half step and
        // analog delay unused); DCLKoutX_ADLYg_PD (`Group::adlyg_powered`); CLKoutX_Y_PD; SDCLKoutY_DIS_MODE 0
        // (default): the output stays active while SDCLKoutY_PD is set, so that an SDCLKout on the device clock runs;
        // SDCLKoutY_PD, the SYSREF path's power-down (figure 12)
        (base + 6, 1 << 7 | 1 << 6 | bit(!g.adlyg_powered, 5) | 1 << 4 | bit(!g.powered, 3) | bit(!g.sysref_path, 0)),
        // table 25: SDCLKoutY_POL 0, SDCLKoutY_FMT (off powers the output down), DCLKoutX_POL 0 (normal polarity),
        // DCLKoutX_FMT
        (base + 7, (g.sdclk_fmt as u8) << 4 | g.dclk_fmt as u8),
    ]
}

/// The registers the stock system writes that are not in the data sheet's register map (table 11): the seven group
/// addresses 0x102 + 4·X (`GROUP_HOLE`) and 0x189 to 0x18B (0, after the read-back registers). Their meaning and reset
/// values are not known; OOS writes them as the stock system writes them, in its order (G-ACQ-12).
pub const OUTSIDE_MAP: [u16; 10] = [0x102, 0x10a, 0x112, 0x11a, 0x122, 0x12a, 0x132, 0x189, 0x18a, 0x18b];

/// PLL2 (section 9.7.8): reference divider, prescaler code (table 66: 1 is ÷2), feedback divider.
pub const PLL2_R: u16 = 1;
pub const PLL2_P_CODE: u8 = 1;
pub const PLL2_N: u32 = 50;
/// The SYSREF divider (table 28): 320, 6.25 MHz at a 2 GHz VCO.
pub const SYSREF_DIV: u16 = 320;
/// The two fixed values of OPT_REG_1 and OPT_REG_2 for the LMK04826 (tables 79, 80).
pub const OPT_REG_1: u8 = 24;
pub const OPT_REG_2: u8 = 119;

/// A field's value `v` at its lowest bit `lsb`, for fields written as 0 by name.
const fn field(v: u8, lsb: u8) -> u8 {
    v << lsb
}

/// The registers of 0x138 to 0x165 (sections 9.7.3 to 9.7.8.3), in numeric order, as (address, data).
fn system_words() -> Vec<(u16, u8)> {
    vec![
        // 0x138 (table 26): VCO_MUX 0, VCO0 drives the distribution; OSCout_MUX 0, the buffered OSCin; OSCout_FMT 6,
        // LVCMOS (normal, inverted). OSCout is used: consumer not known.
        (0x138, field(0, 5) | field(0, 4) | 6),
        // 0x139 (table 27): SYSREF_CLKin0_MUX 0, from the SYSREF mux; SYSREF_MUX 2, the pulser (the SYSREF request
        // mode of section 9.3.2.2.3 needs it)
        (0x139, 2),
        // 0x13A, 0x13B (table 28): SYSREF_DIV
        (0x13a, (SYSREF_DIV >> 8) as u8),
        (0x13b, SYSREF_DIV as u8),
        // 0x13C, 0x13D (table 29): SYSREF_DDLY 8 (default; the SYSREF digital delay is powered down in 0x140)
        (0x13c, 0),
        (0x13d, 8),
        // 0x13E (table 30): SYSREF_PULSE_CNT 3, 8 pulses (default). With SYNC_MODE 3 a write of this register starts a
        // pulse train; 0x143 sets that mode after this write, so the table itself starts none
        (0x13e, 3),
        // 0x13F (table 31): PLL2_NCLK_MUX 0, the prescaler; PLL1_NCLK_MUX 0; FB_MUX 0; FB_MUX_EN 0, no zero-delay
        // (single-loop mode, table 8)
        (0x13f, 0),
        // 0x140 (table 32): PLL1_PD 1 (single-loop mode); VCO_LDO_PD 0, VCO_PD 0, OSCin_PD 0 (the VCO and OSCin run);
        // SYSREF_GBL_PD 0; SYSREF_PD 0 (SYSREF outputs in use); SYSREF_DDLY_PD 1 (the global SYSREF digital delay is
        // not used); SYSREF_PLSR_PD 0 (the pulser powered, as table 1 has it for SYSREF requests)
        (0x140, 1 << 7 | 1 << 1),
        // 0x141 (table 33): no dynamic digital delay (default)
        (0x141, 0),
        // 0x142 (table 34): DDLYd_STEP_CNT 0, no adjustment (default)
        (0x142, 0),
        // 0x143 (table 35): SYSREF_CLR 0: set by the reset, it must be cleared before SYSREF is used (section
        // 9.3.2.1.2); the reset and the words before this one hold it far longer than the 15 cycles it needs.
        // SYNC_1SHOT_EN 0, SYNC_POL 0 (defaults); SYNC_EN 1 (needed for SYSREF, table 2); SYNC_PLL2_DLD 0,
        // SYNC_PLL1_DLD 0 (defaults); SYNC_MODE 3, the pulser started by a write of SYSREF_PULSE_CNT (table 1, "JESD204B
        // pulser on SPI programming"), as the stock system sets it. Table 1 pairs the pin's SYSREF requests
        // (SYSREF_REQ_EN, 0x16A) with SYNC_MODE 0; which of the two the board uses is not known (G-ACQ-12)
        (0x143, 1 << 4 | 3),
        // 0x144 (table 36): SYNC_DISSYSREF and every SYNC_DISX 1: SYSREF neither resets its own divider nor the
        // device clocks' (section 9.3.2.1.1, step 3), so the clocks run on while SYSREF pulses
        (0x144, 0xff),
        // 0x145 (table 37): fixed, always 127
        (0x145, 127),
        // 0x146 (table 40): CLKin1_EN 1, CLKin0_EN 1, bipolar inputs (defaults; PLL1 and its inputs are off)
        (0x146, 1 << 4 | 1 << 3),
        // 0x147 (table 41): CLKin_SEL_POL 0, CLKin_SEL_MODE 3 (defaults; PLL1 is off); CLKin1_OUT_MUX 3 and
        // CLKin0_OUT_MUX 3, off: single-loop mode turns CLKin1 off (table 8) and uses neither input
        (0x147, 3 << 4 | 3 << 2 | 3),
        // 0x148 (table 42): CLKin_SEL0_MUX 0, CLKin_SEL0_TYPE 2, an input with pull-down (defaults)
        (0x148, 2),
        // 0x149 (table 43): SDIO_RDBK_TYPE 1, the data line open drain during a read-back in 3-wire mode (default; the
        // bring-up reads the chip through it); CLKin_SEL1_MUX 0, CLKin_SEL1_TYPE 2, an input with pull-down (defaults)
        (0x149, 1 << 6 | 2),
        // 0x14A (table 44): RESET_MUX 0, RESET_TYPE 2, an input with pull-down (defaults). The data sheet advises an
        // output when the pin is unused (section 9.5.1.3); where the pin goes is not known (the line sysref_reset may
        // drive it), and an output could drive against it: it stays an input.
        (0x14a, 2),
        // 0x14B to 0x152 (tables 45 to 52): holdover at its defaults (it needs PLL1): TRACK_EN 1, MAN_DAC_EN 1,
        // MAN_DAC 512, DAC_TRIP_LOW 0, DAC_CLK_MULT 0, DAC_TRIP_HIGH 0, DAC_CLK_CNTR 127, HOLDOVER_HITLESS_SWITCH 1,
        // HOLDOVER_EN 1, HOLDOVER_DLD_CNT 512
        (0x14b, 1 << 4 | 1 << 2 | 2),
        (0x14c, 0),
        (0x14d, 0),
        (0x14e, 0),
        (0x14f, 127),
        (0x150, 1 << 1 | 1),
        (0x151, 2),
        (0x152, 0),
        // 0x153 to 0x15E (tables 53 to 62): PLL1's dividers, charge pump, lock count and delays at their defaults
        // (PLL1 is powered down): CLKin0_R 120, CLKin1_R 150, CLKin2_R 150, PLL1_N 120, PLL1_WND_SIZE 3, CP_TRI 0,
        // CP_POL 1, CP_GAIN 4, PLL1_DLD_CNT 8192, PLL1_R_DLY 0, PLL1_N_DLY 0
        (0x153, 0),
        (0x154, 120),
        (0x155, 0),
        (0x156, 150),
        (0x157, 0),
        (0x158, 150),
        (0x159, 0),
        (0x15a, 120),
        (0x15b, 3 << 6 | 1 << 4 | 4),
        (0x15c, 0x20),
        (0x15d, 0),
        (0x15e, 0),
        // 0x15F (table 63): PLL1_LD_MUX 1, Status_LD1 shows the PLL1 lock detect (low: PLL1 is off); PLL1_LD_TYPE 3,
        // push-pull. The pin is driven: consumer not known.
        (0x15f, 1 << 3 | 3),
        // 0x160, 0x161 (table 65): PLL2_R
        (0x160, (PLL2_R >> 8) as u8),
        (0x161, PLL2_R as u8),
        // 0x162 (table 66): PLL2_P (code 1: ÷2); OSCin_FREQ 0, 0 to 63 MHz: the reference the frequency calibration is
        // set for, and every OSCin with which PLL2 can lock at 200 × OSCin (9.2 to 12.5 MHz for the VCO ranges, 18.4
        // to 25 MHz doubled) is below 63 MHz; PLL2_XTAL_EN 0, no crystal; PLL2_REF_2X_EN 1, the doubler on
        (0x162, PLL2_P_CODE << 5 | field(0, 2) | field(0, 1) | 1),
        // 0x163 to 0x165 (table 68): PLL2_N_CAL, the feedback divider of the calibration in cascaded zero-delay mode
        // only (PLL2_NCLK_MUX 0 here): the same as PLL2_N, so the calibration aims at the VCO frequency in any reading
        (0x163, (PLL2_N >> 16) as u8),
        (0x164, (PLL2_N >> 8) as u8),
        (0x165, PLL2_N as u8),
    ]
}

/// The registers after 0x165, in the data sheet's order (section 9.5.1, steps 3 to 6), as (address, data).
fn pll2_words() -> Vec<(u16, u8)> {
    vec![
        // 0x171, 0x172 (tables 38, 39): fixed, always 170 and 2
        (0x171, 170),
        (0x172, 2),
        // 0x174 (VCO1_DIV) is the LMK04821's alone, "left unprogrammed" on the LMK04826 (table 78): not written
        // 0x17C, 0x17D (tables 79, 80): the LMK04826's values, written before PLL2_N
        (0x17c, OPT_REG_1),
        (0x17d, OPT_REG_2),
        // 0x166 to 0x168 (table 70): PLL2_FCAL_DIS 0, the VCO calibration runs when 0x168 is written; PLL2_N
        (0x166, (PLL2_N >> 16) as u8 & 3),
        (0x167, (PLL2_N >> 8) as u8),
        (0x168, PLL2_N as u8),
        // 0x169 (table 71): PLL2_WND_SIZE 2 (3.7 ns, the only value allowed); PLL2_CP_GAIN 3, 3200 uA (default);
        // PLL2_CP_POL 0, negative slope (required for the internal VCO); PLL2_CP_TRI 0; bit 0 1 (required)
        (0x169, 2 << 5 | 3 << 3 | 1),
        // 0x16A, 0x16B (table 73): SYSREF_REQ_EN 1, the SYNC/SYSREF_REQ pin requests continuous SYSREF (section
        // 9.3.2.2.3; where the pin is driven from is not known); PLL2_DLD_CNT 8192 (default)
        (0x16a, 1 << 6 | 0x20),
        (0x16b, 0),
        // 0x16C, 0x16D (tables 74, 75): the internal loop filter poles at their defaults, R4 = R3 = 200 Ohm,
        // C4 = C3 = 10 pF, the least they add to the board's external loop filter (not known)
        (0x16c, 0),
        (0x16d, 0),
        // 0x16E (table 76): PLL2_LD_MUX 2, Status_LD2 shows the PLL2 lock detect, which makes 0x183's lock bit valid
        // (table 82); PLL2_LD_TYPE 3, push-pull
        (0x16e, 2 << 3 | 3),
        // 0x173 (table 77): PLL2_PRE_PD 0, PLL2_PD 0: PLL2 and its prescaler run
        (0x173, 0),
        // 0x182, 0x183 (tables 81, 82): CLR_PLL1_LD_LOST 0, CLR_PLL2_LD_LOST 0: the loss-of-lock latches armed (the
        // bring-up's lock check needs bit 0 of 0x183 clear)
        (0x182, 0),
        (0x183, 0),
        // 0x189 to 0x18B: not in the register map; 0, as the stock system writes them (`OUTSIDE_MAP`)
        (0x189, 0),
        (0x18a, 0),
        (0x18b, 0),
        // 0x1FFD to 0x1FFF (table 86): SPI_LOCK 0, 0, 83: registers unlocked, written in this order
        (0x1ffd, 0),
        (0x1ffe, 0),
        (0x1fff, 83),
    ]
}

/// The table as (address, data), in the order it is written.
pub fn registers() -> Vec<(u16, u8)> {
    // 0x000 (table 12): RESET 1 with SPI_3WIRE_DIS 0 (the 3-wire mode kept: the chip is read back through it), then
    // RESET 0; 0x002 (table 13): POWERDOWN 0
    let mut v = vec![(0x000, 1 << 7), (0x000, 0), (0x002, 0)];
    v.extend(GROUPS.iter().flat_map(group_words));
    v.extend(system_words());
    v.extend(pll2_words());
    v
}

/// The table as 24-bit write words (address in bits 23:8, data in 7:0), as a unit's table holds them.
pub fn table() -> Vec<u32> {
    registers().iter().map(|&(a, d)| (a as u32) << 8 | d as u32).collect()
}

const READ_ONLY: &str = "read-only (tables 14 to 18, 83 to 85): a write has no effect; OOS does not write it";
const OFF_GROUP: &str =
    "any field of a powered-down output group (CLKoutX_Y_PD 1 in a register that compares equal): no \
                         effect; OOS keeps the defaults and turns the formats off";
const NO_ADLY: &str = "DCLKoutX_ADLY and DCLKoutX_ADLY_MUX, used only with DCLKoutX_MUX 3: no effect with this \
                       output's mux; OOS keeps the defaults";
const PLL1_OFF: &str = "a PLL1, CLKin or holdover field, without effect while PLL1 is powered down; OOS keeps the \
                        default";
/// What may differ in a documented register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allowed {
    /// both tables write it the same number of times; the values may differ in these bits only (the documented
    /// fields)
    Bits(u8),
    /// only the unit's table writes it
    OnlyUnit,
}

/// The registers where OOS's table is known to differ from the units' table for hardware code 3 and up
/// (`init_all_clock_V00_03.txt`), the fields (bits) that may differ or that only the unit's table writes the register,
/// and why (docs/protocols/mho-acquisition.md, section 1.1). Found by `compare` (register by register, no values)
/// against the stock update's copy of that file and both units', and explained from the data sheet where it can be;
/// "unexplained" marks those it cannot. Any other difference (another bit, a register missing or written another
/// number of times) stops the bring-up before it switches anything on.
pub const DIFFERENCES: [(u16, Allowed, &str); 22] = [
    (0x003, Allowed::OnlyUnit, READ_ONLY),
    (0x004, Allowed::OnlyUnit, READ_ONLY),
    (0x005, Allowed::OnlyUnit, READ_ONLY),
    (0x006, Allowed::OnlyUnit, READ_ONLY),
    (0x00c, Allowed::OnlyUnit, READ_ONLY),
    (0x00d, Allowed::OnlyUnit, READ_ONLY),
    (0x100, Allowed::Bits(0x7f), OFF_GROUP),
    (0x107, Allowed::Bits(0xff), OFF_GROUP),
    (0x11b, Allowed::Bits(0xfc), NO_ADLY),
    (0x123, Allowed::Bits(0xfc), NO_ADLY),
    (0x130, Allowed::Bits(0x7f), OFF_GROUP),
    (0x137, Allowed::Bits(0xff), OFF_GROUP),
    (0x146, Allowed::Bits(0x3f), PLL1_OFF),
    (
        0x147,
        Allowed::Bits(0x7f),
        "CLKin1_OUT_MUX and CLKin0_OUT_MUX: OOS turns both off, as table 8 has it for single-loop mode (neither input is \
         used); CLKin_SEL_MODE at its default (PLL1 off)",
    ),
    (0x14e, Allowed::Bits(0xff), PLL1_OFF),
    (0x156, Allowed::Bits(0xff), PLL1_OFF),
    (0x15a, Allowed::Bits(0xff), PLL1_OFF),
    (
        0x162,
        Allowed::Bits(0x1c),
        "OSCin_FREQ: OOS sets 0 to 63 MHz, the range of every reference with which PLL2 can lock at 200 x OSCin; the \
         units' table sets another range and locks all the same (why is not known). With OOS's range PLL2 locked and \
         the FPGA's clock count read 49999 on an MHO984 (2026-12-06), so it stays; PLL2_P and the doubler must be \
         equal",
    ),
    (
        0x165,
        Allowed::Bits(0xff),
        "PLL2_N_CAL[7:0], used only in cascaded zero-delay mode: OOS sets it to PLL2_N; the units' table has another \
         value",
    ),
    (0x184, Allowed::OnlyUnit, READ_ONLY),
    (0x185, Allowed::OnlyUnit, READ_ONLY),
    (0x188, Allowed::OnlyUnit, READ_ONLY),
];

/// How a register compares between OOS's table and a unit's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    /// both write it, the same values in the same order
    Equal,
    /// both write it as often, but not the same values; `bits` are those that differ in any write (never printed: with
    /// OOS's own values they would give the unit's)
    Differs { bits: u8 },
    /// both write it, but not as often (`own`, `unit` times)
    Count { own: usize, unit: usize },
    /// only OOS's table writes it
    OnlyOwn,
    /// only the unit's table writes it
    OnlyUnit,
}

/// Per register (by address, ascending) how `own` and `unit` compare: the values each writes to it, in order. A unit's
/// register-0 words are taken as the bring-up sends them (`bringup::chip_word`, bit 4 cleared). The order of the
/// registers within a table is not compared.
pub fn compare(own: &[u32], unit: &[u32]) -> Vec<(u16, Cmp)> {
    use std::collections::BTreeMap;
    let mut m: BTreeMap<u16, (Vec<u8>, Vec<u8>)> = BTreeMap::new();
    for &w in own {
        m.entry((w >> 8) as u16).or_default().0.push(w as u8);
    }
    for &w in unit {
        m.entry((w >> 8) as u16).or_default().1.push(chip_word(w) as u8);
    }
    m.into_iter()
        .map(|(a, (o, u))| {
            let c = match (o.len(), u.len()) {
                (_, 0) => Cmp::OnlyOwn,
                (0, _) => Cmp::OnlyUnit,
                (n, k) if n != k => Cmp::Count { own: n, unit: k },
                _ if o == u => Cmp::Equal,
                _ => Cmp::Differs { bits: o.iter().zip(&u).fold(0, |b, (x, y)| b | (x ^ y)) },
            };
            (a, c)
        })
        .collect()
}

/// Whether a register's comparison is equal or one `DIFFERENCES` allows: only the unit's table writes it where that
/// is documented, or both write it as often and every differing bit is in the documented fields.
pub fn documented(addr: u16, c: Cmp) -> bool {
    let allowed = DIFFERENCES.iter().find(|d| d.0 == addr).map(|d| d.1);
    match (c, allowed) {
        (Cmp::Equal, _) => true,
        (Cmp::Differs { bits }, Some(Allowed::Bits(m))) => bits & !m == 0,
        (Cmp::OnlyUnit, Some(Allowed::OnlyUnit)) => true,
        _ => false,
    }
}

/// The registers of a comparison whose difference `DIFFERENCES` does not allow.
pub fn unexpected(cmp: &[(u16, Cmp)]) -> Vec<u16> {
    cmp.iter().filter(|(a, c)| !documented(*a, *c)).map(|(a, _)| *a).collect()
}

/// The reason `DIFFERENCES` gives for a register.
pub fn why(addr: u16) -> Option<&'static str> {
    DIFFERENCES.iter().find(|d| d.0 == addr).map(|d| d.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a register written twice by mistake, a read-only register written, the reset or the 3-wire bit
    // wrong, a register outside the data sheet's map.
    #[test]
    fn every_register_is_the_data_sheets_and_written_once() {
        let r = registers();
        assert_eq!(&r[..2], &[(0x000, 0x80), (0x000, 0x00)], "reset keeping the 3-wire mode, then normal");
        let mut seen = std::collections::BTreeSet::new();
        for &(a, _) in &r[1..] {
            assert!(seen.insert(a), "{:#05x} written twice", a);
        }
        let writable = |a: u16| match a {
            0x000 | 0x002 | 0x138..=0x16e | 0x171..=0x173 | 0x17c | 0x17d | 0x182 | 0x183 | 0x1ffd..=0x1fff => true,
            0x100..=0x137 => a % 8 != 2,
            _ => false,
        };
        for &(a, _) in &r {
            assert!(
                writable(a) || OUTSIDE_MAP.contains(&a),
                "{:#05x} is neither a writable register of the LMK04826 nor one the stock system writes outside the map",
                a
            );
        }
        assert!(OUTSIDE_MAP.iter().all(|&a| !writable(a) && r.iter().filter(|x| x.0 == a).count() == 1));
        // 0x000 twice, 0x002, seven groups of eight, 0x138..=0x16e, 0x171..=0x173, 0x17c, 0x17d, 0x182, 0x183,
        // 0x189..=0x18b, SPI_LOCK
        assert_eq!(r.len(), 3 + 56 + (0x16e - 0x138 + 1) + 3 + 2 + 2 + 3 + 3);
        assert!(table().iter().all(|w| w >> 23 == 0 && chip_word(*w) == *w), "no read bit, no 3-wire disable");
    }

    // Break it catches: the data sheet's sequence broken (PLL2_N before the fixed and OPT registers, SPI_LOCK out of
    // order), the VCO calibration started before the PLL2 reference settings.
    #[test]
    fn the_order_is_the_recommended_sequence() {
        let pos = |a: u16| registers().iter().position(|r| r.0 == a).unwrap();
        assert!(pos(0x165) < pos(0x171) && pos(0x172) < pos(0x17c) && pos(0x17d) < pos(0x166));
        assert!(pos(0x160) < pos(0x168) && pos(0x162) < pos(0x168) && pos(0x140) < pos(0x168));
        assert!(pos(0x1ffd) + 1 == pos(0x1ffe) && pos(0x1ffe) + 1 == pos(0x1fff));
        let r = registers();
        let numeric: Vec<u16> = r[1..].iter().map(|r| r.0).take_while(|&a| a <= 0x165).collect();
        assert!(numeric.windows(2).all(|w| w[0] < w[1]), "0x000 to 0x165 in numeric order");
    }

    fn reg(a: u16) -> u8 {
        registers().iter().rev().find(|r| r.0 == a).unwrap().1
    }

    // Break it catches: a wrong field position in the PLL2 words (the VCO would not be 200 x OSCin), the lock window or
    // fixed bit lost, the read-back multiplexer off the PLL2 lock detect (the bring-up's lock check needs it).
    #[test]
    fn pll2_runs_the_vco_at_200_times_oscin_and_reports_its_lock() {
        let r = (reg(0x160) as u32 & 0xf) << 8 | reg(0x161) as u32;
        let n = (reg(0x166) as u32 & 3) << 16 | (reg(0x167) as u32) << 8 | reg(0x168) as u32;
        let p = match reg(0x162) >> 5 {
            0 => 8,
            1 | 2 => 2,
            c => c as u32,
        };
        let doubler = 1 + (reg(0x162) & 1) as u32;
        assert_eq!(doubler * p * n / r, 200);
        assert_eq!(reg(0x162) >> 2 & 7, 0, "OSCin_FREQ: below 63 MHz");
        assert_eq!(reg(0x13f) & 0x10, 0, "PLL2 N from the prescaler");
        assert_eq!(reg(0x138) >> 5 & 3, 0, "VCO0");
        assert_eq!(reg(0x140) >> 4 & 0xf, 0b1000, "PLL1 down; VCO LDO, VCO and OSCin up");
        assert_eq!((reg(0x169) >> 5 & 3, reg(0x169) & 0b101), (2, 1), "window 3.7 ns, CP_POL 0, bit 0 set");
        assert_eq!(reg(0x16e) >> 3, crate::mho::bringup::LD_MUX_PLL2_DLD);
        assert_eq!(reg(0x183) & crate::mho::bringup::CLR_PLL2_LD_LOST, 0);
        assert_eq!((reg(0x145), reg(0x171), reg(0x172), reg(0x17c), reg(0x17d)), (127, 170, 2, 24, 119));
        assert_eq!((reg(0x1ffd), reg(0x1ffe), reg(0x1fff)), (0, 0, 83));
    }

    // Break it catches: an output's divider, format or mux in the wrong bits, a SYSREF output left on the device clock,
    // a powered-down group with an output still on, SDCLKout5 or 7 off again.
    #[test]
    fn the_outputs_are_the_clock_plans() {
        let freq = |x: u8| {
            let g = GROUPS.iter().find(|g| g.x == x).unwrap();
            let w = group_words(g);
            let div = match (w[3].1 & 3, w[0].1 & 0x1f) {
                (2, _) => 1,
                (_, 0) => 32,
                (_, d) => d as u32,
            };
            (2000 / div, w[6].1 >> 3 & 1 == 0, w[7].1 & 7, w[7].1 >> 4 & 7, w[4].1 >> 5 & 1, w[6].1 & 1 == 0)
        };
        // (MHz at 2 GHz, group powered, DCLK format, SDCLK format, SDCLK is SYSREF, SDCLK's SYSREF path powered)
        assert_eq!(freq(2), (250, true, 1, 0, 0, false));
        assert_eq!(freq(4), (100, true, 5, 1, 0, false));
        assert_eq!(freq(6), (2000, true, 1, 1, 0, false));
        assert_eq!(freq(8), (1000, true, 7, 7, 1, true));
        assert_eq!(freq(10), (125, true, 1, 5, 1, true));
        for x in [0, 12] {
            let w = group_words(GROUPS.iter().find(|g| g.x == x).unwrap());
            assert_eq!((w[6].1, w[7].1), (0xf9, 0), "group {} all off", x);
        }
        assert_eq!(GROUPS.map(|g| g.x), [0, 2, 4, 6, 8, 10, 12]);
        let sysref_div = (reg(0x13a) as u32 & 0x1f) << 8 | reg(0x13b) as u32;
        assert_eq!(2_000_000 / sysref_div, 6250, "SYSREF 6.25 MHz");
        assert_eq!((reg(0x139) & 3, reg(0x16a) >> 6 & 1, reg(0x143) & 3, reg(0x143) >> 4 & 1), (2, 1, 3, 1));
        assert!(registers().iter().position(|r| r.0 == 0x13e) < registers().iter().position(|r| r.0 == 0x143));
        assert_eq!(reg(0x143) >> 7, 0, "SYSREF_CLR cleared");
    }

    // Break it catches: an SDCLKout taken as off because SDCLKoutY_PD is set (it powers down the SYSREF path only), a
    // disable mode that would idle an SDCLKout on the device clock, a SYSREF output without its SYSREF path, SDCLKout5
    // (the FPGA's control clock) or SDCLKout7 left off.
    #[test]
    fn each_sdclkout_with_a_format_carries_a_clock() {
        let (mut device, mut sysref, mut off) = (vec![], vec![], vec![]);
        for g in GROUPS {
            let w = group_words(&g);
            let y = g.x + 1;
            let (group_on, fmt) = (w[6].1 >> 3 & 1 == 0, w[7].1 >> 4 & 7);
            let (dis_mode, path_on, sysref_mux) = (w[6].1 >> 1 & 3, w[6].1 & 1 == 0, w[4].1 >> 5 & 1 == 1);
            if !group_on || fmt == Fmt::Off as u8 {
                off.push(y);
                continue;
            }
            assert_eq!(dis_mode, 0, "SDCLKout{} active in normal operation", y);
            if sysref_mux {
                assert!(path_on, "SDCLKout{}: a SYSREF output needs SDCLKoutY_PD 0 (table 1)", y);
                sysref.push(y);
            } else {
                assert!(!path_on, "SDCLKout{}: no SYSREF path for the device clock (section 11.1.1.5)", y);
                device.push(y);
            }
        }
        assert_eq!((device, sysref, off), (vec![5, 7], vec![9, 11], vec![1, 3, 13]));
        assert_eq!(reg(0x140) >> 2 & 3, 0, "SYSREF_GBL_PD 0, SYSREF_PD 0");
        // SDCLKout5's format is LVDS, the FPGA's input standard for its control clock
        assert_eq!(reg(0x117) >> 4 & 7, Fmt::Lvds as u8);
    }

    // Break it catches: a register-0 word of a unit compared with bit 4 set (every unit's table would differ there), a
    // register only one side writes taken as equal, a second write of a register lost.
    #[test]
    fn a_comparison_names_each_register_once() {
        let own = [0x000080, 0x000000, 0x000200, 0x014000];
        let unit = [0x000090, 0x000010, 0x000201, 0x000306, 0x014000];
        assert_eq!(
            compare(&own, &unit),
            [(0x000, Cmp::Equal), (0x002, Cmp::Differs { bits: 1 }), (0x003, Cmp::OnlyUnit), (0x140, Cmp::Equal)]
        );
        assert_eq!(compare(&own, &own[..2]), [(0x000, Cmp::Equal), (0x002, Cmp::OnlyOwn), (0x140, Cmp::OnlyOwn)]);
        assert_eq!(compare(&[0x000080, 0x000000], &[0x000080])[0].1, Cmp::Count { own: 2, unit: 1 });
        let t = table();
        assert!(compare(&t, &t).iter().all(|c| c.1 == Cmp::Equal));
        assert!(unexpected(&compare(&t, &t)).is_empty());
        assert!(DIFFERENCES.windows(2).all(|w| w[0].0 < w[1].0), "sorted, each register once");
        // a register documented as only the unit's is one OOS does not write, one with bits is one it writes
        let own: std::collections::BTreeSet<u16> = registers().iter().map(|r| r.0).collect();
        for (a, allowed, why) in DIFFERENCES {
            assert_eq!(own.contains(&a), allowed != Allowed::OnlyUnit, "{:#05x}", a);
            assert!(!why.is_empty());
        }
    }

    // Break it catches: a field taken over from the stock system lost or moved (SYSREF's local delay, the SYNC mode,
    // DCLKout8's glitchless analog-delay power), a register outside the map written at another place or not at all.
    #[test]
    fn the_stock_choices_are_in_their_fields() {
        for g in GROUPS {
            let w = group_words(&g);
            assert_eq!(w[4].1 >> 1 & 0xf, 1, "group {}: SDCLKoutY_DDLY two VCO cycles", g.x);
            assert_eq!(w[2], (0x102 + 4 * g.x as u16, GROUP_HOLE));
            assert_eq!(w[6].1 >> 5 & 1 == 0, g.x == 8, "group {}: DCLKoutX_ADLYg_PD", g.x);
        }
        assert_eq!(reg(0x143) & 3, 3, "SYNC_MODE 3");
        let pos = |a: u16| registers().iter().position(|r| r.0 == a).unwrap();
        assert!(pos(0x183) < pos(0x189) && pos(0x189) + 2 == pos(0x18b) && pos(0x18b) < pos(0x1ffd));
        assert_eq!((reg(0x189), reg(0x18a), reg(0x18b)), (0, 0, 0));
    }

    /// OOS's table with the documented differences applied in their fields: a stand-in for a unit's table.
    fn documented_unit() -> Vec<u32> {
        let mut u: Vec<u32> = table()
            .iter()
            .map(|&w| match DIFFERENCES.iter().find(|d| d.0 as u32 == w >> 8) {
                Some((_, Allowed::Bits(m), _)) => w ^ (*m as u32 & m.wrapping_neg() as u32),
                _ => w,
            })
            .collect();
        u.extend(DIFFERENCES.iter().filter(|d| d.1 == Allowed::OnlyUnit).map(|d| (d.0 as u32) << 8));
        u
    }

    // Break it catches: a documented address taken as a licence for any bit (the PLL2 prescaler or the doubler changed
    // beside OSCin_FREQ at 0x162), a documented register missing from the unit's table or written twice, a register
    // only the unit's table writes where OOS's writes it too.
    #[test]
    fn only_the_documented_fields_may_differ() {
        let own = table();
        let unit = documented_unit();
        let cmp = compare(&own, &unit);
        assert!(unexpected(&cmp).is_empty(), "{:x?}", unexpected(&cmp));
        assert!(cmp.iter().any(|c| c.0 == 0x162 && matches!(c.1, Cmp::Differs { .. })));
        let with = |f: &dyn Fn(&mut Vec<u32>)| {
            let mut u = unit.clone();
            f(&mut u);
            unexpected(&compare(&own, &u))
        };
        let at = |u: &Vec<u32>, a: u32| u.iter().position(|w| w >> 8 == a).unwrap();
        // the prescaler code (bits 7:5) and the doubler (bit 0) beside the documented OSCin_FREQ
        assert_eq!(
            with(&|u| {
                let i = at(u, 0x162);
                u[i] ^= 1 << 5
            }),
            [0x162]
        );
        assert_eq!(
            with(&|u| {
                let i = at(u, 0x162);
                u[i] ^= 1
            }),
            [0x162]
        );
        // a table with SDCLKout5 or SDCLKout7 off: no longer a documented difference
        for a in [0x117, 0x11f] {
            assert_eq!(
                with(&|u| {
                    let i = at(u, a);
                    u[i] &= !0x70
                }),
                [a as u16]
            );
        }
        // a documented register missing, or written twice
        assert_eq!(
            with(&|u| {
                let i = at(u, 0x162);
                u.remove(i);
            }),
            [0x162]
        );
        assert_eq!(
            with(&|u| {
                let i = at(u, 0x162);
                u.push(u[i])
            }),
            [0x162]
        );
        // an equal register written twice, a read-only one in OOS's table too
        assert_eq!(
            with(&|u| {
                let i = at(u, 0x168);
                u.push(u[i])
            }),
            [0x168]
        );
        let mut own2 = own.clone();
        own2.push(0x000306);
        assert_eq!(unexpected(&compare(&own2, &unit)), [0x003]);
    }
}
