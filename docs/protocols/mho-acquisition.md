# MHO900 acquisition: start-up, registers, read-out, measurements

Status: a **preview** (ADR 0082, [mho.md](../mho.md)). Sections 1 to 9 describe how the stock MHO900 system
(00.01.00.00.26) starts the acquisition board and uses its FPGA, compared with the DHO800/DHO900 pages in this folder;
sections 10 to 12 how OOS starts and drives it from the unit's own recordings, and what owners' units showed. Each
fact says how it is known: verified on the unit, assumed, or not yet verified on hardware; "assumed" marks an
interpretation.

In one sentence: the main board, the register window, the read-out path and the sample format are the DHO's; the
start-up of the board, the ADCs and their clock, the front ends and the mask block are new.

## 1. Start-up of the acquisition board (stock order)

The stock start script reads the board's **hardware code** first (a GPIO strap driver, `hdcode`), and several steps
depend on it. Code 1 is an early board; codes 2 and up are later ones.

| # | step | how |
|---|---|---|
| 1 | hardware code | `/sys/class/hdcode/hdcode_dev/hdcode_value` (0 when the driver gives none) |
| 2 | fan | code 1: an on/off line; codes 3 and up: PWM1, `pwm-fan` (as in OOS's device tree) |
| 3 | ADC supply | GPIO0_A1 (gpio 1) = 1 (not on code 1) |
| 4 | front-end supply | GPIO0_A2 (gpio 2) = 1 (not on code 1) |
| 5 | Ethernet PHY | Motorcomm driver, link down and up again |
| 6 | sample clock | a **TI LMK04826** on a GPIO 3-wire bus (`/dev/spi_3wires`), one register table per hardware code (codes 1, 2, 3 and up), written by the stock program `spi2pll` |
| 7 | FPGA supply | GPIO1_A0 (gpio 32) = 1 |
| 8 | FPGA image | a Kintex-7 in slave serial mode: PROGRAM_B, INIT_B and DONE on GPIOs (`/dev/spi2k7_ctl`: GPIO1_B5, GPIO2_C7, GPIO2_C4 from the platform probe), the bitstream streamed over SPI (`/dev/spidev1.0` or `/dev/spidev5.0`: on code 3 the stock device tree enables only spi5 with its spidev, and `/dev/spidev1.0` is not there (platform probes of an MHO954 and an MHO98); `/dev/spidev5.0` on code 1); then 5 s |
| 9 | PCIe | `pcie-rockchip`, then `xdma`; when no `/dev/xdma0_*` appears, both are unloaded and loaded again, up to 10 times |
| 10 | front-end bus, generator | the AFE bus on GPIOs (`/dev/spi_simulate`, one chip select per channel, 24-bit frames: section 8); the generator board on `ttyS4` (codes 2 and up) |
| 11 | others | DAC range driver, LA probe detect GPIO3_D0 (gpio 120, input), front-end overload inputs (`afe_rms`) |
| 12 | application | per channel the front-end init, the SCU init, the ADCs and their data lines (section 4), then the generators with their serial DAC link (section 12.5) |

The clock tables are TI register words: 136 lines `R<n> 0x<aaaadd>`, 24 bits = register address (bits 23:8) and data
(bits 7:0), the fields apart by a tab; the first line, a reset of R0, carries a label: `R0 (INIT)` then `0x000090`
(verified on a unit: the bring-up's error on an MHO98, GitHub issue #4). They are the unit's own files `/rigol/resource/conf/init_all_clock_V00_01.txt`
(code 1), `_V00_02.txt` (code 2) and `_V00_03.txt` (codes 3 and up) (platform probe). OOS ships none of them: for
codes 3 and up it has a table of its own (section 1.1), and for codes 1 and 2 the bring-up of docs/mho.md reads the
unit's own at run time, as it reads the FPGA image. The bus: chip select gpio 50
(active low, idle high), clock gpio 49 (idle low), one data line gpio 51, and `sysref_reset` gpio 54, left at 0 by the
stock system (platform probe). The stock clock driver takes these four lines and no others. gpio 52 (GPIO1_C4), listed
as `reset` beside them in the platform probe, is the DSI panel's reset, as on the DHO: under OOS the panel driver holds
it, and the bring-up's request for it failed with "Resource busy" on an MHO98 (verified on the unit, GitHub issue #4).
The frame is assumed to be the data sheet's (TI SNAS605AS, the LMK0482x family).

The chip is an LMK04826: its ID registers read the family's product ID (0x004, 0x005: 0xd0 0x5b) and vendor ID
(0x00c, 0x00d: 0x51 0x04) and the LMK04826's mask revision (0x006: 37; the LMK04821 reads 36, the LMK04828 32), the
values of the data sheet. Before it writes the table, `spi2pll` reads these five registers and stops, writing
nothing, unless each holds that value. Then it sets `sysref_reset` to 1 for 1 ms and back to 0 (where the line goes
on the board is not known), and sends the table's words in file order, about 10 us apart. The tables set bit 4 in
the words of register 0 (`R0 (INIT)` 0x000090 with the reset bit 7); bit 4 is `SPI_3WIRE_DIS`, which turns off the
3-wire mode the chip is read back through. `spi2pll` clears it in every word of register 0, so the first goes out as
0x80, a reset that keeps the 3-wire mode. After the table it reads 0x16e (`PLL2_LD_MUX`, what
the Status_LD2 pin shows) and 0x183 (bit 1 the PLL2 lock detect, bit 2 a latched loss of that lock, bit 0 the clear
bit of the latch) and logs them, 0x02 at every start (PLL2 locked, no loss latched); it goes on whatever they read.
This is known from the stock clock program's behaviour (with its log of the starts) and the data sheet; under OOS
**Verified on the unit** (an MHO984, hardware code 3).
The bring-up of [mho.md](../mho.md) does the same, but goes on only with all five ID
registers as above, before and after the table, and with a PLL2 lock read-back that is valid and good: it reads
0x15f and 0x16e too, and goes on only when one of the two status multiplexers (`PLL1_LD_MUX`, `PLL2_LD_MUX`, bits 7:3)
selects the PLL2 lock detect (2; the data sheet makes the read-back valid only then), bit 0 of 0x183 is clear (set,
it holds the loss latch clear, so a loss could not be seen), bit 1 is set and bit 2 clear. The message tells these
cases apart.

### 1.1 OOS's own clock table (hardware code 3 and up)

`hal/src/mho/lmk04826.rs` holds the clock chip's table as OOS's own source: each register composed from its named
fields with the meaning of TI's data sheet (SNAS605AS, revision AS, May 2020; the section and table of each register
are named in the code), in the data sheet's recommended order (section 9.5.1: register 0 with RESET, 0x000 to 0x165,
0x171, 0x172, 0x17C, 0x17D, then 0x166 to 0x1FFF; writing 0x168 starts the VCO calibration). It writes 127 words;
read-only registers are not written. **Verified on the unit** (an MHO984, hardware code 3): PLL2 locks and the FPGA's
clock meter reads 49999.

What the board needs is the clock plan the units' table for code 3 and up sets, read with the data sheet (assumed
where marked):

| part | setting |
|---|---|
| mode | single loop (data sheet 9.4.3, table 8): PLL1 powered down, the reference on OSCin straight into PLL2 |
| PLL2 | reference divider 1, the doubler on, prescaler 2, feedback divider 50: the VCO (VCO0) at 200 × OSCin. The stock system's timing fits a 2 GHz VCO and so a 10 MHz OSCin (assumed: neither is measured; 2 GHz is above VCO0's guaranteed 1840 to 1970 MHz) |
| DCLKout2 | ÷8 (250 MHz at 2 GHz), LVDS, with duty cycle correction |
| DCLKout4, SDCLKout5 | ÷20 (100 MHz), LVPECL 1600 mV; the same device clock, LVDS (the FPGA's control clock, which its count at 0x1210 needs: section 4) |
| DCLKout6, SDCLKout7 | the VCO (2 GHz), LVDS; the same device clock, LVDS (consumer not known) |
| DCLKout8, SDCLKout9 | ÷2 (1 GHz), LCPECL; SYSREF, LCPECL |
| DCLKout10, SDCLKout11 | ÷16 (125 MHz), LVDS; SYSREF, LVPECL 1600 mV |
| OSCout | the buffered OSCin, LVCMOS |
| groups 0/1, 12/13 and SDCLKout3 | powered down (SDCLKout3: format off) |
| SYSREF | the pulser, with requests from the SYNC/SYSREF_REQ pin enabled (continuous pulses while it is asserted) and SYNC_MODE 3 (a write of SYSREF_PULSE_CNT starts a pulse train), as the stock system sets it; divider 320 (6.25 MHz); the local SYSREF digital delay two VCO cycles in every group, as the stock system sets it; no divider is reset by SYSREF (every SYNC_DIS bit set) |
| status pins | Status_LD2 the PLL2 lock detect (which makes the lock bit of 0x183 valid), Status_LD1 the PLL1 lock detect (low), both push-pull |

Which device each output feeds is not known (the board's nets are not traced); the code names leads (the ADCs'
sample clock on DCLKout6, the generator DAC's clock and SYSREF on DCLKout8/SDCLKout9, a transceiver reference and
SYSREF for its link on DCLKout10/SDCLKout11, the second ADC's sample clock on SDCLKout7), all assumed. A field the
plan does not set: a value the data sheet requires is written so (the fixed registers 0x145, 0x171, 0x172, the
LMK04826's OPT_REG values, the PLL2 lock window, SYSREF_CLR cleared); a field without effect in this mode (PLL1, its
inputs and holdover, the fields of a powered-down output, delays not used) keeps its power-on default or is turned off;
where the data sheet's own definition calls for a value, that value. Where the data sheet leaves a choice open and
nothing explains one value over another, the table takes the stock system's value, named with its field: the local
SYSREF digital delay `SDCLKoutY_DDLY` (two VCO cycles), `SYNC_MODE` 3, DCLKout8's glitchless analog-delay power
`DCLKout8_ADLYg_PD` 0. The ten registers the stock system writes outside the data sheet's register map (0x102 + 4·X
of each group, 0x55; 0x189 to 0x18B, 0) are written as it writes them, in its place: their meaning and reset values are
not known (the build's gap G-ACQ-12).

An SDCLKout is not switched off by `SDCLKoutY_PD`. In the data sheet's figure 12 that bit powers down only the
output's SYSREF path (digital delay, half step, analog delay); the device clock reaches `SDCLKoutY_MUX` outside it,
and table 24 puts the output into the `SDCLKoutY_DIS_MODE` state, which for mode 0 is "active in normal operation"
(section 11.1.1.5 too: `SDCLKoutY_PD` "can be set" where a pair uses no SYSREF). With `SDCLKoutY_MUX` on the device
clock the output carries its group's device clock; only `SDCLKoutY_FMT` = 0 powers it down. OOS's first table read
`SDCLKoutY_PD` as the output's power-down and turned SDCLKout5 and 7 off as unused. On an MHO984 (one power-on, PLL2
locked in every run) the FPGA's count at 0x1210 (section 4) then read 0; with SDCLKout5 on it read 49999, as with the
units' tables, with SDCLKout7 alone on it read 0, and the units' table with these two outputs off read 0 too.
SDCLKout5 is therefore a clock that count needs, taken to be the FPGA's control clock (its LVDS format matches the
FPGA's LVDS input for that clock, **assumed**). The count does not need SDCLKout7;
it is on as in the units' tables, consumer not known.

`oos-fpgad clock-table --compare FILE` compares a unit's table with OOS's register by register (register 0 as sent,
bit 4 cleared): equal, differs (in the documented fields only, or beyond them), written another number of times, or
written by one only, with the documented reason, and the counts; it never prints a value of the unit's table. A
difference is allowed only as `lmk04826::DIFFERENCES` documents it, per field: for each register the bits that may
differ (both tables writing it as often), or that only the unit's table writes it. Another bit, a register missing or
written another number of times is a difference beyond the documented ones. Against the code-3 table of the stock
update and of two MHO984s (one per unit, the same result): 135 registers, 113 equal, 13 differ, 0 written another
number of times, 0 only in OOS's table, 9 only in the unit's, none beyond the documented differences:

| registers | fields that may differ, why |
|---|---|
| 0x003–0x006, 0x00C, 0x00D, 0x184, 0x185, 0x188 | read-only (ID and read-back registers): a write has no effect |
| 0x100, 0x107, 0x130, 0x137 | any field of the powered-down groups 0/1 and 12/13: no effect |
| 0x11B, 0x123 | DCLKoutX_ADLY and _ADLY_MUX, used only with another output mux: no effect |
| 0x146, 0x14E, 0x156, 0x15A | any PLL1, CLKin or holdover field there: no effect with PLL1 powered down |
| 0x147 | CLKin_SEL_MODE, CLKin1_OUT_MUX, CLKin0_OUT_MUX: both inputs routed off, as the data sheet's table 8 has it for single-loop mode |
| 0x162 | OSCin_FREQ only (PLL2_P and the doubler must be equal): OOS sets 0 to 63 MHz, the range of every reference with which PLL2 can lock at 200 × OSCin; the units' table sets another range and locks all the same (why is not known); with OOS's range PLL2 locked and the FPGA's clock count read 49999 on an MHO984 (2026-12-06) |
| 0x165 | PLL2_N_CAL[7:0], used only in cascaded zero-delay mode: OOS sets it to PLL2_N |

The bring-up (`oos-fpgad bringup`, docs/mho.md) writes OOS's table for codes 3 and up. Before anything is switched
on it reads the unit's `init_all_clock_V00_03.txt` and compares it with OOS's; it stops when that file is missing,
unreadable or malformed (a malformed line is named by its number only) or differs beyond the documented differences.
`--clock-table FILE` writes FILE instead (a file that reads and parses: the unit's table, for a comparison on the
bench). An option given without its value is refused. Codes 1 and 2 keep
the unit's tables: their PLL2 and outputs differ from code 3's, and no own table is written for them yet. mho-start
writes the unit's table as before.

The FPGA image is chosen by the hardware code; the file is the unit's own under `/rigol/FPGA` (OOS may read it at run
time, it cannot ship it, ADR 0013):

| hardware code | image |
|---|---|
| 1 | `sparrow3_K160T.bit` |
| 2 to 7 | `sparrow3_RT688.bit` |
| 8 to 11 | `sparrow3_K160T_LR.bit` |

### 1.2 The front ends' set-up: OOS's own image and the chips' efuse (hardware code 3)

The stock start sets the four front ends up in step 12, after the PCIe mapping and before anything of the ADCs, one
chip after the other, CH1 first, each completely before the next. Per chip (the bus of section 8; in the order the
stock start writes):

1. the image: 24 whole words to registers 0x20 to 0x37 in ascending order, then register 6, then register 7;
2. the offset DAC enabled (register 0x27 bits 15 and 7, one write) and set to midscale (0x28 = 0x8000, not the zero of
   a range);
3. the fuse type set to 1 (register 0x2b bits 9:8, one write);
4. six efuse words, by their codes 0x57 and 0x60 to 0x64: per word, 0x2b bit 8 set, bit 9 set, 0x2a bit
   9 cleared, the word selected in 0x2b [6:4] ((index + 1) & 7, index 15 to 20 from the code); per bit, ascending (16
   bits, 5 for the last word), the bit selected in 0x2b [3:0] (0x2a [2:0] for the five-bit word), 0x2b bit 12
   cleared, 0x2a bit 9 cleared, register 0 read: its bit 0 is the word's bit; then 0x2b bits 8 and 9 cleared, one write
   each. Every write is the register's whole word as the sequence left it. The words written never depend on what is
   read;
5. the fuse type cleared (one write);
6. the words to registers 0x2f to 0x34 (0x20 + index) in ascending order, corrected: 0x2f with bits 3:2 set, 0x30 with
   bits 6:4 cleared, 0x32 with bits 15:14 set to 01; the other three as read.

That is 327 writes and 85 reads of register 0 per chip. The stock start checks nothing of it and carries on whatever
the bus does. What the image's fields, the efuse words and the corrections do in the chip is not known: no data sheet
of the front ends is known.

**OOS's image** (`hal/src/mho/afe_init.rs`, `IMAGE`, `REG6_FIELDS`, `REG7_FIELDS`) is its own source of the words
the stock start writes, every field with its name and what it does as far as that is known (the range fields, the
zero and bandwidth corrections the calibration files fill, the filter triplet), in four classes:

| class | fields | what OOS writes |
|---|---|---|
| named | the high-impedance path's input bits of 0x23 and VGA code of 0x29 as its path select sets them; the buffer and high-impedance output bits of 0x2b; DC coupling in register 7 | the value the name gives |
| carried | three fields of 0x2a (SGA code, the bandwidth field `HIZSga2`, the zero comparator's input select) | the stock values: 0x2a and 0x2b select the efuse word and bit, so every word of the efuse read is the stock start's |
| stock | bits outside every named field (0x20 bit 3, 0x2c bits 3:2, 0x2e bit 8, register 7 bits 10 and 6), and named fields at a value nothing explains (the bandwidth corrections of inputs 1 to 3 in 0x21 and 0x22, which stay on input 0; the zero-correction fields of 0x26, 0x27 and register 6; the bits of 0x26 the zero calibration sets; the zero calibration's VGA output select in 0x29; the ATT code of 0x29; MUX and the filter triplet of 0x2e, whose third code is never 0; the bandwidth field `HFINv` of 0x37) | the stock value, each field naming what is known of it and the gap that records what is not |
| efuse | the whole words of 0x2f to 0x34 | the stock placeholders, until the chip's corrected words replace them in step 6 |

A bit in no field is 0, as in the stock words; the image's words are the stock start's. The filter triplet's third
code, 0x2e bits 5:0, is never 0: with 0 there no filter path is selected and the input does not reach the ADC. On an
MHO984 CH4's first acquisition then read a constant level; each code 1, 2, 8 and 11 passed the probe compensation
square, the stock triplet (3, 3, 11) passed it in full, and the image's other stock bits made no difference at that
setting.

**The efuse read and the efuse's safety.** An efuse is permanent where it is programmed. The stock system is
**assumed** never to write the efuse: its efuse read sets the fuse type, selects word and bit, clears 0x2b bit 12 and
0x2a bit 9 before each read, and otherwise only reads register 0. The stock system never sets either of those two bits
in normal use (only a calibration command that writes any word it is given can); its other writes to 0x2a and 0x2b
(range, buffer, outputs, zero comparator, bandwidth fields) touch neither them nor the selects, and the fuse type is
set only for this read. As far as the stock system's behaviour shows there is no path that programs the front ends'
efuse, and the read sends none. That says nothing of the silicon, so OOS sends exactly the stock start's words during
the read (0x2a and 0x2b carry the stock image's fields), in its order, and never sets 0x2b bit 12 or 0x2a bit 9 (both
tested in `afe_init`). The registers the efuse words go to hold the stock placeholders during the read, as at every
stock start.

**What OOS adds** (decision of the build: stop where the stock start carries on): each chip's efuse is read twice, each
time with the whole sequence of steps 1 to 5 (the image again before the second, so that it sends the same words), and
the two must give the same six words, else the chip fails before step 6. Bits 15:1 of register 0 must read the same in
all 85 reads of a pass and in both passes (the stock start saw them unchanged throughout its reads); a change fails the
chip after its pass ran to the fuse type cleared. A write or read the bus reports as failed stops at once (the bus
`afe_init::GpioBus` returns every line operation's error; its read is the 32-clock frame the stock system uses on this
bus). The first chip that fails ends the set-up; the chips after it get no set-up write (their register 0 was read
before), and the step says to power the unit off, as after any failed front-end access (a failed correction write leaves
the corrected words before it written). No efuse validity test exists: an all-zero word is no reason to refuse it, and
plausible words do not show a good transfer. So the second pass and step 6 are the stock start's set-up of the chip; the
first pass is the same without step 6.

`oos-fpgad bringup --hw-code 3 --until afe` runs it after `pcie` (docs/mho.md): register 0 of each chip before and
after (bits 15:1; it shows no set-up, section 8), a line per chip with its counts (648 writes, 170 reads), the efuse
words only with `--values` (they are the unit's). **Verified on the unit** (an MHO984, hardware code 3): 4 of 4
front ends, each efuse read twice and agreeing.

### 1.3 The ADCs' start: OOS's own bootstrap, the corrections, the training, QADC (hardware code 3)

After the front ends the stock start writes the ADCs (step 12; the order below is the stock start's):

1. **the bootstrap**: 110 words, each written to ADC 0, then ADC 1, before the next, raw (without the per-register XOR
   mask the stock system applies elsewhere, section 4; `adc_start::invert`): a prologue of eight (0x63, 0x60, 0x5f,
   0x00, 0x0a, 0x0e, 0x0f, 0x0d), then a sweep up from register 0 to 0x6e that skips 0x5a, 0x5c, 0x5d and 0x68 to 0x6d
   (102 registers);
2. **its tail**: register 0 raw per ADC (they differ in bit 3), register 9 with a selector code per ADC in bits 14:12
   (5 and 4), register 8 with bits 3:0 cleared;
3. **the processing bootstrap and the DDR test**: ten whole-word writes (0x1000's acquisition reset, bit 0: 1, 0, and
   transmit reset, bit 4: 0, 1, 0; the coarse ADC gain 0x105c = 0x55555555, code 1 of the sample packer in lane mode 1;
   0x1010 bit 29, the last-transfer control; 0x1014's bit 0 and lane bit-range flags [23:20]; 0x4004 bit 31 set, then
   bits 31 and 2 cleared: the SCU's initialization), no read or wait between them; then (the stock start sends its
   board notification and the generator MCU's reset request here, which OOS does not: nothing establishes that the
   acquisition needs them) the DDR-skip branch of the series-900 configuration (the five skip codes 0x1498, 0x14a0,
   0x14a4, 0x14ac, 0x14b4 read and logged, not applied; both memory resets, 0x1000 bits 2 and 3, low in one write) and
   the readiness test: 0x1008 bit 29 read once and, while clear, at most 200 more times 50 ms apart; stock selects
   block RAM (0x1008 bit 31) after the last and goes on;
4. **the mode-0 corrections** from `cal_adc.hex`: the references (register 9), the FPGA's fine gains (0x1058), the
   core gains by quarters, the offset bypass (0x1574 bit 0) and 20 ms, the core offsets, the sample clocks (registers
   4 and 5, every intermediate word), the clock delay (register 1) with a read-back each, a synchronization (0x1000 bit
   1: 0, 1, 0, 200 us apart);
5. **the SYNC-delay scan**: per ADC the codes 0 to 7 into register 6 bits 10:8, each with 20 ms, a synchronization
   and a read of register 7 bit 1; ADC 0 takes the code before its first 1-to-0 change, ADC 1 likewise from the code
   after ADC 0's; both codes written, a synchronization;
6. **the data-line scan**: both ADCs to data mode 2 (register 0x0d), output code 0 on every core (bit 15 of 0x16 +
   8k), Gray off (0x1014 bit 3), a synchronization; per ADC its selection in 0x1014 bits 19:12, then per tap 0 to 31
   the tap into every line (0x1018, three writes), the calibration pulse (0x1014 bit 2: 0, 1, 0) and the feedback
   (0x1024, 0x1028, combined by adding the low halfwords, the second shifted by 14); both ADCs to data mode 4;
7. **the taps**: the reference is the first run of ADC 0's feedback bit 2 that has a change at each end and is at
   least 9 taps wide; for each group of 14 lines (two per ADC) every line must hold the reference's level at its
   center, left or right tap, in that order. The left probe is the second tap of the reference. The first matching
   probe selects its contiguous run, and the tap is the lower middle of that run unless a left-only match can keep
   stock's tap inside the run. Stock's right-only search can select a tap outside the run by counting from the
   centre. Per ADC the start writes its selection and each line's tap (three writes), then checks every line at its
   applied tap (below, "What OOS adds"). The selection correction has synthetic coverage only;
8. **the core alignment** (0x1014's configuration byte 0x14, data mode 4, a synchronization; per ADC the alignment
   word 0x1020 disabled; per ADC four observations from 0x1030 at 0x1014 bits 9:8 = 0 to 3; selections from bytes 0
   and 2 of the first, each modulo 4, a 2 that has a larger code than the other ADC's becoming 4 everywhere; per ADC
   the selections, then the enables; one word of 0x1020 serves both ADCs): the steps and the rule of the core alignment
   oos-ui measures (section 11, "ADC core alignment"; `datalines::core_align_with`), on the words as the stock start
   keeps them;
9. **QADC**: bit 14 of 0x13 + 8k on all 16 cores, then per core bit 6 of 0x16 + 8k polled until it reads 1 and the
   enable cleared;
10. data mode 4, the core alignment again, 1 ms.

The stock start checks none of it and carries on whatever happens; failures of the SYNC scan, the training, the
alignment and QADC are ignored, and the taps of a failed training are written anyway.

**OOS's bootstrap** (`hal/src/mho/adc_start.rs`, `BOOTSTRAP`, `TAIL`) is its own source: every word is composed of
fields, each with the meaning known for it or with none, in five classes. These are the 110 words the stock start
writes.

| class | fields | what OOS writes |
|---|---|---|
| named | data modes 1 and 4 of 0x0d's prologue and sweep, the QADC enables off, the core delays 0, the output codes 0, the input mux of ADC channel mode 3 (CH4) in 0x54 and 0x55 | the value with that meaning |
| replaced | core offsets and gains, sample clocks, clock delay, SYNC delay, reference, register 9's selector field | the stock bootstrap's value, a stock value without a meaning of its own, held until a later step of this start writes the field again (the corrections, the SYNC scan, the tail) |
| stock value | words and fields without a known field or meaning (the per-core registers 0x10 to 0x12 and 0x17 + 8k, 0x02, 0x03, 0x0a to 0x0c, 0x0e, 0x0f, 0x50 to 0x53, 0x56 to 0x59, 0x5b, 0x5e, 0x66, 0x67, 0x6e, the rest of registers 0, 6 to 9, 0x0d and 0x16 + 8k) | the stock value: the owner's decision for ADC words that are needed and unexplained (the build's gap G-ACQ-1) |
| OTP control | 0x5f to 0x65: 0x5f's commit-strobe candidate (bit 12) clear and its fuse type set; 0x60's access mode, start-strobe candidate (bit 2) and bit 3 at the levels the stock start writes, its read-select candidates (bits 4, 12) clear and an operating code with no known role; 0x61 (the **assumed** read-only OTP result) and 0x62 written 0; 0x63 with two set-up bits and address 0; 0x64's program enable and data load (bits 13, 14) clear; 0x65 clear | exactly the stock words in the stock order, with the **assumed** bit roles of the ADCs' OTP and fuse registers as their meaning (the owner's decision; the build's G-ACQ-11) |
| code | register 0 bit 3 (set for ADC 0 only), register 9 bits 14:12 (5 and 4), register 8 bits 3:0 cleared | the stock start's values, meaning unknown |

By entries (buckets, not counts of explained values): 29 with named and replaced fields only, 43 with a stock value
set, 28 stock value 0, 10 OTP control. Every entry is written, as stock writes it; leaving one out waits for a
necessity test at the bench.
The sample-clock writes of the corrections keep a byte of starting words of registers 4 and 5 that differ from the
bootstrap's (`SAMPLE_CLOCK_SEEDS`), as in the stock start. 0x1018 bits 31:30 and 11:9, whose value differs
between stock writes, are 1 in the scan's taps 1 to 31 and 0 at its tap 0 and in the taps'
application: each phase as every stock start seen has it, no value of them qualified. The words of
0x1000 (bit 1 only), 0x1014 (bit 0 and the lane flags [23:20] as the stock start's bit-range programming sets them,
then the fields above), 0x1010, 0x1020, 0x105c, 0x1574 and 0x4004 are composed whole from the fields named; one
shadow of 0x1000 serves the resets, the memory resets and every synchronization (one word for all of them, as
in the stock start).

**The OTP group's rules** (the ADCs' OTP may be permanent where it is programmed): programming, committing and
reading the ADCs' OTP and fuses takes sequences of its own (**assumed**); the stock start makes none of them. OOS
implements none of them.
The identified program, commit and read-select bits stay clear in every word OOS sends; the other words of the group
are stock's, carried without a known meaning (0x61, 0x62, 0x63's set-up bits, 0x60's operating codes). Every ADC
transfer of OOS is encoded by `acq::adc_write` and `acq::adc_read`, which refuse 0x5f to 0x65 for every caller (the
bring-up, `mho-start`'s recipes and replay, oos-ui); the bootstrap's ten words go through an encoder only `adc_start`
can call, each checked against stock's word at its place (`adc_start::OTP_WIRE`, written apart from the fields), and
never with 0x64 bit 13 or 14, 0x5f bit 12 or 0x60 bit 4 or 12 set (`check_write`, `check_read`, run before every
bridge transfer and tested). A recipe refuses `adc` and `adcread` to the group and a raw write of 0x3000, and
`tools/mho-check.py` reads none of the group. Written first after power-up, 0x60 bit 2 may be an edge: it may be a
start strobe whose effect is unknown; stock writes it so at every start.

**QADC** is run as stock runs it at every start and every low-power exit: it is **assumed** to be a calibration inside
the ADC (QITRIM); no irreversible step in it is known (it uses no register of the OTP group; re-sending its 32 writes on
a running unit left every register read unchanged and changed the interleave pattern, as a restart does). Whether its
effect is volatile, and what it does inside the ADC, are not known. OOS limits it to 2 s on a monotonic clock from the
first enable, checked after every poll (the stock start's limit is 2 s too).

**What OOS adds** (decision of the build: stop where the stock start carries on): `cal_adc.hex` must pass its checks
(`/rigol/data`, then `/rigol/data/default`, as the stock start) and hold every mode-0 field within its field's range
before anything is switched on; every read of the `adc` step before it must come back valid, else no ADC word is
written; DDR that does not read ready within the readiness test's 201 reads stops the step (stock selects block RAM),
with the time to ready reported otherwise; a bridge read without its valid bit stops at once (the stock start takes it as 0); a SYNC scan without an edge
stops before the codes; a training without a reference, or with a line no window holds, stops after the scan and data
mode 4 with no tap applied; a QADC core not done within 2 s (monotonic) of the first enable stops with the outstanding
enables left set, as stock leaves them. After the taps OOS checks every line at its applied tap, which stock does not:
the scan's own test under the scan's conditions (both ADCs to data mode 2, a synchronization, per ADC its selection,
the calibration pulse and the feedback reads), but with each line at its own tap, then data mode 4 again; only writes
the scan makes. A line passes when its feedback bit holds the reference's level, which is what the window search
requires of every tap it counts; a line that fails stops the step before the core alignment, the lines named. A bridge
write is the command, 100 us, the command without its strobe, with
no wait after it, as the stock start writes it; a read waits 100 us after each of its two words. Nothing is written
to clean up: the step says to
power the unit off. The scan's writes never depend on its reads, so a training that fails has sent exactly the stock
scan's words.

The start's report names, per ADC, the narrowest run at the applied taps and the line(s) that have it, and every
line's run at its tap (lines by index n, 0 to 27: lines 0 to 13 group 0, loaded with 0x1018 bit 28, 14 to 27 group 1,
bit 29, the one-hot line mask bit 12 + (n mod 14); checked in bit n mod 14 of the low halfword of 0x1024 or 0x1028;
which output pair of the ADC a line carries is not established).

**The repeated line check** (OOS's addition, on request: `--line-check-seconds N`): after a line check that passed on
every line, its judgements repeated for N seconds, both ADCs in turn, before data mode 4, with the check's own writes
only (a check that failed goes to data mode 4 at once and stops the start); each judgement is the calibration pulse and
the two reads of 0x1024/0x1028 in the test pattern. Per line it counts the judgements whose low-halfword bit does not
hold the reference's level and those whose high-halfword bit is set. What the high halfwords mean is not known (in the
stock training's scans they read 0 at every tap inside a window and carry bits only at the windows' edges), nor what
one judgement covers, so it counts failed judgements of the training pattern; it is not a bit-error rate of samples.
The stock system reads these registers only in its training, in the test pattern; whether they judge anything in normal data is not established, so OOS reads them nowhere else.

`oos-fpgad bringup --hw-code 3 --until adc-start` runs it after `afe` and `adc` (docs/mho.md), then reads every
register but the OTP group twice (census 3, as the `census` step reads) and compares it with the last word written to
each register (without the status bits and the bits that read otherwise on a running unit: register 9 bits 10:8,
0x0a bits 15 and 7), counts and register names only; the census stops at the first read that is not valid. With
`--repeat N` the ADCs are then restarted N times as the stock low-power exit restarts them (the supply cycle of section
4, the front ends' set-up, the reads of `adc`, the start and its census again); the starts are compared (the SYNC
codes, the taps, the alignments' selections, the narrowest runs and the narrowest line(s) of each start, QADC's time,
as counts and ranges) and one line
names each criterion of the stage met or not: every start completed, both alignments agreeing, every line passing at
its tap, census 3 valid, ten restarts; beside them the margin, OOS's report and no criterion: the narrowest run at the
applied taps per ADC (each line's own run of taps holding the reference's level that contains its tap, which a
left-only match can make narrower than the width its tap was chosen from), with a WARNING naming every line whose run
is under 9 taps. The stock training requires 9 taps of its reference only and accepts every other line by its match
at the reference's centre, left or right tap, so a narrower line is a thin margin, not a rejection. The comparison of
census 3 with the stock system's own
`:CALibration:ADC:REG?` is the owner's, under stock, and named as not checked, so the line ends "S4 passes once the
owner's stock comparison agrees" at best. A start that misses a criterion of its own stops the run before any later
hardware step (a restart, the first acquisition). The comparison with the stock system itself uses census 4 (section
1.4), which reads the ADCs in the first acquisition's channel mode. **Verified on the unit** (an MHO984, hardware code
3, warm): a start and ten restarts completed, every line passing at its tap, both alignments agreeing, census 3 valid;
ADC 1's narrowest run 9 taps. `--line-check-seconds` has not run.

The six pairs CH1+2, CH1+3, CH1+4, CH2+3, CH2+4 and CH3+4 take ADC selectors
4 through 9, respectively. Three or four active inputs take selector 10.
Each ADC gets logical `0x54` then `0x55`, unit 0 first. Pairs use the
first input's mux on unit 0 and the second's on unit 1. Selector 10 uses
the composite mux words `0821/0001` and `1108/0002`.

The reference codes are shared, offsets follow the ADC selector, and all
grouped modes use clock codes and delays from bank 0. Pairs write core-gain
quarters 0, 2, 1, 3 in that order. The first input supplies the banks for
quarters 0 and 2, and the second supplies quarters 1 and 3. Stock uses
bank 4 for CH3+4's last quarter, but its gain calibration only fills banks
0 through 3. OOS uses CH4's calibrated bank 3 for both odd quarters.
Selector 10 writes quarters 0 through 3 in order, from banks 0 through 3.
Each pair input supplies eight successive fine-gain positions at `0x1058`;
selector 10 takes four successive positions from each bank.

At or below 500 MSa/s the preliminary correction call in grouped mode
application clears `0x1574` bit 0 without a reset, slot write or wait. The
final call after the rate write does the same. For one input both calls set that
bit and wait 20 ms. The correction-slot reset and retention on the FPGA are
not established (G-ACQ-25). A failed mode application does not publish an
applied state. These are software sequences; the new grouped modes have not
run on hardware.

Grouped Normal configuration uses two wire slots for a pair and four for
three or four inputs. A pair's payload alternates its two inputs in ascending
channel order. In four-lane mode, the payload has one slot per physical input;
the application skips the unselected slot when publishing traces. The ADC
still gets the four-lane mux and all four timing fields. The disabled input
keeps its front-end and coarse-gain byte; its waveform gain is zero. This is
the software association, not a physical lane identification.

Each active input supplies its own 1 MOhm vertical records and comparator
coordinates. The comparator source is the master of the channel delays.
Pairs use the two-lane residual rule; the four-lane path uses the relative
board vector `[0, −500, −250, −750]` ps. Both grouped paths round waveform
fine codes to the nearest sample, with half-samples away from zero. The
unextended per-lane depth caps are 50M and 25M. Four-lane screen compression
also accounts for the byte limit of one DMA read without changing native
record depth or the requested per-lane window.

### 1.4 The first acquisition without a recording (hardware code 3)

After the ADC start the stock system finishes its start-up and configures the first acquisition; OOS composes the
first one for one setting from the formulas and the unit's calibration, with no recording of the stock system
(`hal/src/mho/first_frame.rs`; the formulas give the words the stock system writes for this setting): **CH4
alone** (mask 0x8, lane mode 1, ADC channel
mode 3), 1 MOhm, DC, probe 1, **50 mV/div**, full bandwidth (effective selector 14: MHO954, MHO984, MHO98; 12 on the
MHO934, with its bank 2 and triplet (3, 2, 9), not run on one), **200
us/div, 10,000 points** (5 MSa/s), Normal, zoom, logic analyzer, mask and band limit off, an **edge trigger on CH4**,
rising, noise rejection off, holdoff 8 ns, NORMAL sweep (AUTO on request). The vertical offset and the trigger level
are the bench's choice (0 and 0 by default, the traced case). In order:

1. **the start's tail**: the hardware-version word 0x401c read; the four AFE offsets 0x1418 to 0x1424 at
   midscale 0x8000; the bit-range programming of 0x1014 again; 0x4008 three times (LA acquisition off, LA processing
   off, analog processing on);
2. **CH4's front end** (the range application at 50 mV/div), from CH4's shadows after section 1.2's set-up: the
   filter triplet of selector 14 at high impedance, (3, 3, 11) in 0x2e bits 7:6, 10:9 and 5:0
   (`afe_init::filter_triplet` gives every selector's), 0x1000 bit 8 set, the 17 range updates of the record's selectors (low impedance released, high impedance selected,
   input gain 0, VGA, ATT, SGA, SGAR, MUX, MUXR, buffer), gear code 0 on CH4's three select lines, the seven zero and
   bandwidth corrections of input 0 (`cal_afe_zero` 0x1fc..., `cal_afe_bandwidth` 0x138, 0x13c), bit 8 cleared; then
   in a bracket of its own the offset DAC 0x28 (the record's zero with the offset over `cal_lsb`'s coefficient,
   clamped);
3. **the edge trigger** (24 writes, as the stock system makes them for CH4): CH4's level pairs (banks A
   and B from the
   level plus the offset, the noise width f32(0.3) x 50 mV/div and the saved effective gain), 0x1004 bit 14 (the
   peak-output selection for a rising edge), the event clears of engines A and B, the processing bypass off, engine A's
   route (CH4's codes 6 and 7) and pattern (2, 1, 2, 1) with a read of 0x201c that is only diagnostic, mode 0, the IIR
   word for DC, holdoff type 4 and 8 ns, 0x2264 bit 16 cleared, AUTO's enable and its timers (5 ms, 200 ms);
4. **the scope configuration**: ADC channel mode 3 (`adc_start::apply_mode3`: the mux words 0x1084 and 0x0002 per ADC,
   then section 1.3's corrections with `cal_adc`'s mode-3 fields, the offset bypass branch); census 4 (OOS's addition,
   below); the acquisition (0x1004:
   ADC ordering, the Average/Sinc rate selection, inversion, filter flags, mode 0; 0x4008 analog processing; the channel
   delays 0x1080/0x1084 with the preprocessing reset; the rate 0x10d0, 0x10d8 = 50, 0x10d4; the Stray bypass again;
   0x1328 delay code 13; 0x10b0, 0x1148, 0x404c = 5; 0x10dc; depth 10,000, pre and post 5000 each, allocation 512); the
   horizontal words (the windows 10721 and 10593, the FIR bypassed for four channels, Sinc factor 1 off for zoom and
   main, linear interpolation off, Intx2 off, Sinc selector 2 off, early control 8 and 8, 0x10a0 = 64, the main coarse
   and fine delays with CH4's fine code 7, compression off, the transmit counts 1000, 10000, 10000, the multiplier
   word); the waveform gain (0x105c and the main and zoom gains and offsets from the record's gain); the mask unit off
   (0x610c, the reset time 0x4068, 0x4020, 0x611c); zoom off, AUTO again, the fine-trigger enable (0x4080 bit 28,
   0x1154 bit 10);
5. **Single**: the status clear, the stop sequence, a capture of one frame from frame 0 (record sequence), the poll
   of the readable-frame gate every 10 ms, the stop sequence, the playback and **one read of 20,016 bytes** from
   `/dev/xdma0_c2h_0`;
6. **Run**: captures of the formula's 9 frames, the banks alternating at the frame cap 30720, each polled, stopped,
   played back and read, until the frames asked for are read.

A frame is a 16-byte prefix (kept, not decoded) and 10,000 unsigned words; volts at the input are `(code - ground) x
increment` with the ground `32768 + offset x 7500 / scale` and the binary32 increment of 50 mV/div, 0x36dfb23b
(the calibration took effect through the front end's and the waveform gain's words; no second gain on the host).

**Another vertical setting of CH4 on the configured board** (`Scope::change`; `set_offset` and `set_level` for the
offset or level alone). The scale is a key of the 1 MOhm grid (`board::scale_ladder`: the 1-2-5 decades with their
fine steps, 1 mV/div to 10 V/div at the input, the Programming Guide's range with probe 1; a probe is the screen's
factor). Its record is the first key at or above it in the bank of the bandwidth class (section 1.1's selection;
selector 2 and bank 0 for the 20 MHz limit), read from the unit's files once (`first_frame::Book`) and checked before
it is used: the key the grid's, the selectors within their fields, a pairing of input gain and VGA that the stock system
writes zero corrections for (input 0 with VGA 0 or 1, inputs 1 to 3 with VGA 2), a usable gain and coefficient, the
offset DAC's codes at the offset limits inside its range. With another scale or bandwidth, step 2's application with
that record (the triplet first only for another bandwidth: the stock system writes none for a scale change; the filter
triplet of selector 2 is (0, 0, 5)):

- the input gain: input 0 as in step 2; inputs 1 to 3 register 7's mode 0, then 0x20 bits 2:0 = 0, 4, 6 (input 1
  also bits 15:13 = 5), then 0x23 bits 13:11 = 2 (18 range writes, one more than input 0);
- the gear code of the input gain: 0, 4, 0, 1 for inputs 0 to 3;
- the zero corrections of the pairing, from CH4's block of `cal_afe_zero` (0x8c bytes a channel): input 0 / VGA 0 at
  0x3c (the first stage in 0x23, the VGA code in 0x35 bits 8:0, the SGA pair in 0x27, the MUX pair in 0x06), input 0 /
  VGA 1 at 0x58 (step 2), inputs 1 to 3 / VGA 2 at 0x74 (the first stage in 0x26, the SGA and MUX pairs);
- the bandwidth corrections of the input gain, from CH4's block of `cal_afe_bandwidth` (0x50 bytes): input 0 at 0x48
  (0x24, 0x25), inputs 1 to 3 five words of their row of six at `(input - 1) x 0x18 + 4` (the LF trim 0x22 bits 15:8,
  the MCC trim 0x20 bits 6:4, then 0x21 three times: the MHF high trim bits 11:7, the MHF low trim bits 6:0, the PK
  trim bits 15:12); the MHF low trim is 0x73, the code the stock start uses in place of the stored word for every
  channel and input gain 1 to 3 at each start, and the row's first word (a DC trim) is not written, as by the stock
  system;
- the offset DAC's code from the record's zero and the coefficient of its input gain (`cal_lsb`).

Then the waveform gain's words when they differ (the record's gain, or GND), 0x1004's lane filter flags 23:20 for
another bandwidth (all four set for CH4's 20 MHz limit with CH4 alone, as the stock system
writes them; no FIR is enabled below 1 GSa/s with or without the limit), and CH4's level pairs from the new scale and
gain. DC and AC are register 7 bit 15 (1, 0), one write, as the stock system writes it; GND writes nothing to
the front end and makes the waveform gain 0 with the offset word at the ground code `i32(f32(f32(offset) / f32(scale)) x
7500 + 32768)`, so the frames read 0 V (while that ground lies within the 16-bit codes; beyond them, an offset of more
than about 4.4 divisions, what the FPGA returns is not established). An offset alone is CH4's 0x28 in a bracket of its own, then the level pairs
(their codes hold the offset); a level alone the two pairs; a coupling alone writes no level pair (their codes do not
change). The limits: the offset within the stock limit of the
record's input gain (±1, ±10, ±20, ±100 V for input gain 0 to 3; ±20 V for input gain 3 above 50 up to 200 mV/div)
and within the data sheet's range of the scale; with the stock records' input gains the two are the same, the data
sheet's ranges (±1 V up to 65 mV/div, ±10 V up to 274 mV/div,
±20 V up to 2.79 V/div, ±100 V above); the level within 4.5 divisions either side of the screen's centre, `-4.5 x
scale - offset` to `4.5 x scale - offset` (the Programming Guide's range of the edge trigger's level); anything else is
refused before a write. Every change is made with no capture armed: the bracket's 0x1000 is also the acquisition's word,
and the stock system's bracket for a vertical change is not serialised with its acquisition's own writes to it. A
front-end write or gear line that fails closes the bracket again and writes nothing more. The start configures DC; the
first target's own words (step 2) are this application at 50 mV/div with the triplet.

**Another horizontal setting of CH4** (`hal/src/mho/horizontal.rs`, `Scope::horizontal`; `start` takes one too): a time
base of the 1-2-5 grid, a depth selector and a horizontal position T (the time at the screen's centre relative to the
trigger), composed as the stock system composes it for CH4 alone (lane mode 1, maximum 4 GSa/s), Normal acquisition:

- the rate `min(4 GSa/s, trunc(trunc(D x 10^15 / S) / 10))` with S in fs/div, then the stock substitutions (20 to 10,
  40 to 25, 100 to 50, 200 to 125, 400 to 250 and 625 to 500 MSa/s, 1.25 to 1 and 2.5 to 2 GSa/s); `0x10d0` bit 15
  and the high-rate divider above 250 MSa/s, else `0x10d8` = 250 MSa/s over the rate; `0x1004` bit 2 below 500 MSa/s;
  the acquisition-delay code of the rate (6 at 500 MSa/s, 8 at 250 MSa/s, 13 at the others covered);
- with Auto depth, compute visible points at the lane maximum and cap at 1,000,000. If the cap binds, derive the rate
  from the capped depth. After a rate substitution, recompute Auto depth from the new rate and the screen span. An
  explicit depth does not change;
- the screen `T - 5 S` to `T + 5 S` and the record from `T0 = T - trunc(D x dt / 2)`: with a whole number q of
  samples per pixel (`S / 100 / dt`), the selected memory range is `1000 q` points from `(D - 1000 q) / 2`
  whatever the position, with no fraction. Sinc is 1 and linear interpolation is 1:1. Select the smallest exact
  divisor c of q that leaves `q/c <= 1000`. The 28-bit factor goes in `0x1170`/`0x1174`; bit 31 is set for `c > 1`.
  The transfer has `1000 q/c` points per lane on a nominal `dt * c` grid, with no further rounding or interpolation.
  `0x11f0`/`0x11f4` take that count rounded up to eight; the windows `0x1100`/`0x1104` take the **memory** length + 721 and + 593
  (K = 0), their starts `0x1108`/`0x110c` its start, the Sinc input lengths its length + 56;
- the post-trigger points `ceil((D x dt + T0) / dt)` (a span of 0 taken as 1), the pre-trigger points the rest of D
  (at least 0), the post-fine delay `D x dt + T0 - post x dt`, which enters CH4's fine code `(7 dt + post-fine) / dt`
  (7 at a position of whole samples, 6 between two); the depth `0x10e4`, the allocation and frame cap from D, the
  frames of a capture from the stock frame-count limits; AUTO's interval and timeout from S.

The application is the scope configuration of a start at that setting from its acquisition words on, with nothing
armed: the acquisition, the horizontal words, the waveform gain, the mask unit off, the system words, AUTO's enable and
timers and the fine-trigger enable (the stock system makes a configuration pass for a horizontal change; the ADC
channel mode is not applied again, the channel mask being unchanged), keeping the lane filter flags of the bandwidth on
the board and the lane inversion flags the start set. The next capture starts at bank 0 (the frame cap changes with the
depth). The nominal trigger index on the transfer grid is `(5 S - T) / (dt * c)`; it can be negative or beyond the
last point. A compressed transfer describes a view, not native sample timing. The physical selection within each
compression bin is not established.

In OOS, only horizontal preparation constructs a `View`; its fields are read-only to callers. Capture, gate
validation and indexed playback use an inclusive range whose count is nonzero and whose end fits in the same bank.
A readable prefix keeps the original base and cannot extend past the armed end. The gate and the two indices are
still separate reads, not an atomic sample or an acknowledgment that DMA has drained.

The selected input or CH1+CH4 pair determines the capture mask and frame layout. Pair words remain in CH1,
CH4 order regardless of which input drives the comparator. The single-input ADC decoder binds its payload to
that input's mux; the pair decoder instead checks the mode-6 banks. These decoders neither supply nor expose OTP
access. Each front-end range update checks that its physical input and calibration agree. A gear request sets
the low lines before the high line, including on the first GPIO claim.

The own session holds the board lock. The copied register snapshot cannot submit settings or acquisition commands.
The session distinguishes a requested stop, an armed range and a playback request; only an unarmed, configured
session may change settings. Neither a requested stop nor successful cleanup proves that the board has drained.
The startup session owes cleanup from the first supply attempt until it publishes the hand-over. A failed
front-end or gear write retires the session. Failure cleanup requests a stop when the configured mapping is
available, attempts both ADC and front-end supply requests and reports failures along with the original error.

**The identity across the hand-over.** The start resolves the unit's analog identity once, before its settings or
the lock ([mho.md](../mho.md), "Model identity"), and reads every input's calibration with that model's
full-bandwidth selector: 12, 14, 17 or 18. The hand-over names the model and carries this selector,
never the setting's effective one: at 1 MΩ an MHO984 or MHO98 acquires with 14, but the 1 GSa/s hold and its
return need the model's own. Reading the hand-over refuses a model the own start does not take, another selector
and inputs the model lacks. The screen's owner resolves the identity again, as the start does, and compares the
model, the selector and the inputs with the hand-over before it reads the calibration or arms anything; a
difference ends it with the failure cleanup. The hand-over (format 8) also carries the hardware code and the
FPGA's version word as the start's first reads after PCIe gave it (`bringup::FPGA_VERSION`, 0x0004, read once).
The screen does not read either from the board. Host tests only.

**The request and its generation.** The screen publishes its request after the settings are held to what the own
path covers and before either display path takes a frame; releasing STOP publishes it under the same lock. A
stored-reference or SIM session takes no live record and keeps the own path held. The screen and the owner derive
the effective request from it with one function: the settings the owner would apply (the edge slope not for a pulse
trigger), the sweep, the Single stamp, the Average clear and the position in whole samples of the requested view. At
2 us/div and 1k points (20 ns a sample), -4.009 us is the same request as -4 us, so a waiting capture keeps waiting,
and -4.02 us is a new one. A settings edit (from the menu or the remote session) during a Single is compared the same
way, against the request published for that Single, after the screen's holds have run on a copy of its settings
(nothing shared changes): one that leaves the effective request as it is (such a position, 20 MHz or Full picked
while the 1 GSa/s hold acquires every input at 20 MHz, or a setting the holds put back: the input switched off,
50 Ohm, a band limit other than 20 MHz, a depth above the memory limit; G-ACQ-67) keeps the Single, its stamp, its
generation and its `*OPC?`, and a capture waiting, in its read or queued completes it; a claimed counted Average
Single keeps its shot. A real change starts the Single again with a new receipt, as does a new trigger source (also
one the step puts back to the own path's input) or a change of the segments or of a zone (below), whatever the owner
is asked; a command's change of these is compared at the command, so an `*OPC?` after it waits for the new Single,
and a change back before the next step leaves the old capture out too. A claimed counted Average Single is cancelled
by a real change. Only the Single the last step armed is kept: a Single given again (also in the same line as the
edit), one left and entered again before the next step (`:RUN` and a setup key that sets Single), and a running Single
the live screen gets back from a reference or SIM session are new Singles with their own receipts. An edit while such
an arm waits for its step, also the step's own correction of a setting the own path does not take, is part of that
arm: no second receipt or stamp.
Each change of the effective request, each release of STOP (also with the settings
unchanged) and CLEAR advance a generation and remove the queued frames of the old one. The owner arms with the
generation of its request and checks it again in the lock that publishes each frame of a capture, including each
frame of a batch and the stopped record behind the last; a frame of an older generation is not published, the rest
of its batch neither, and the owner stops the capture and arms anew. A Single counts as taken only in the generation
of its frame. The rate and depth of the latest frame count only while its generation is current; the frame itself
stays, as does the trace drawn last. In STOP the screen states the record it holds as that record was taken (the top
bar, `:ACQuire:SRATe?`, `:ACQuire:MDEPth?`, the system page and the depth menu), never a frame of the current generation
the screen did not take (one queued at the STOP, a zone miss, a counted result left out), and with no record held the
request's preview. While running the latest frame of the request is stated, but only while the request the screen
would publish now is the one published: after a setting and before the screen's step publishes it, that frame is the
previous request's, and the new request's preview is stated (a query 8 to 34 ms after `:ACQ:MDEP AUTO;:ACQ:TYPE HRES`
answered the previous 5 MSa/s for 500 kSa/s, a unit, 2026-12-14; G-ACQ-73, host test only). An Average
Single selected and cancelled over a held Normal record at 200 us/div and 10k points showed the preview, 4 MSa/s,
for the record taken at 5 MSa/s until the next completed Single (a unit, 2026-12-13; G-ACQ-69); it keeps 5 MSa/s now
(host test only). The
request's preview is the record the owner takes for the request as the screen's holds leave it (also for a setting
edited and not yet held): the owner's view of its time base, depth (Auto's prepared record, or the selector within the
unit's memory limit the screen holds it to), position and acquisition mode in the started layout, as its frames state
it, not the model's stock-system choice, which differs at many settings (CH1 and CH4 at 200 us/div: 4 MSa/s for
5 MSa/s at 10k points, 400 MSa/s and 800k for Auto's 500 MSa/s and 1M; G-ACQ-70, host test only). The Acquire menu's
alias warning takes the same preview, against the layout's ADC rate (4, 2 or 1 GSa/s for one, two or more lanes),
and none in Peak, also Peak as the holds leave it.

A remote SCPI setting takes the screen's holds at once: after each remote SCPI command that was taken (no error queued,
not a query), on the own path once the screen holds the start's settings and outside a stored-reference or SIM session,
the same holds the step runs put back what the own path does not take, with the same message. Keys and knobs, also the
web interface's, take the front panel's path and are held at the step as before. So the next command of the line, the
next line and every query find the settings the own path applies; before, they found the setting as written until the
next step (a unit, MHO984, 2026-12-14, CH1 alone at 20 ms/div and 100M: after `:TIM:MAIN:OFFS 0.2`, `:TIM:MAIN:OFFS?`
answered `2.000000E-01` for 9.7 to 17.6 ms, and always in the same line, for a record that starts at the held
`9.9999994E-02`; G-ACQ-73). Publication stays at the step. The commands of a line are held one at a time, in order, as
separate lines are, so a setting limited by another is held against the values in force when it arrives: send the
limiting setting first. On one input alone, with the step's view of the whole line before: `:CHAN1:OFFS 5;:CHAN1:SCAL 1`
holds the offset to 1.0 V at 50 mV/div (2.0 V before), as does `:CHAN1:OFFS 5;:CHAN1:PROB 10`, where
`:CHAN1:SCAL 1;:CHAN1:OFFS 5` keeps 5 V; `:TRIG:EDGE:LEV 3;:CHAN1:SCAL 1` holds the level to 0.225 V (3 V before); from
2 us/div and 10k, `:TIM:OFFS 0.2;:TIM:SCAL 0.02;:ACQ:MDEP 100M` holds the position to 9.998 us, the edge of the 2 us/div
record (`9.9999994E-02` before, and with the position last); `:TIM:MAIN:SCAL 1e-6;:ACQ:MDEP 1K` takes 1 us/div at 10k (1
GSa/s), then 1k there, which 1 us/div does not cover, so the time base goes to the nearest covered one, 2 us/div, where
the step's view went on downward to 200 ns/div (as `:ACQ:MDEP 1K;:TIM:MAIN:SCAL 1e-6` still does);
`:ACQ:TYPE HRES;:ACQ:MDEP AUTO` keeps Auto, High res's Auto record (1M at 200 us/div), where the mode's entry took 1k
before (as `:ACQ:MDEP AUTO;:ACQ:TYPE HRES` still does). Several holds in one line each show their message in turn, the
last one staying. A Single, its receipt, a counted Average claim, a FORCE, CLEAR, the acknowledgement of STOP, the
generation and the settings after the step move exactly as when the step held the settings (a host test compares both
for edits the holds put back, edits within the same sample, real changes, `:SING` before and after a setting, RUN, STOP,
FORCE and CLEAR, running, in a waiting Single, a claimed counted Average Single and STOP with a record held). Host tests
only.

History keeps the rate and depth of each own-path record alongside the points drawn on the screen. It drops the
native frame. At 200 us/div the screen can show 3600 points from a 10k record. Playback reports 10k. The depth menu
shows the requested depth and adds the held depth when it is smaller. CLEAR, an accepted live RUN or Single, or a
screen step that finds acquisition running ends playback. Even `:RUN;:STOP` in one line returns to the preview
when no new record arrives (G-ACQ-72, host test only).

STOP itself is no new generation: an edge capture read while STOP stays held is published for its final request,
while a pulse or Average capture read across it is not, as before. A held owner answers a final-frame request and
withdraws the request only if the hold and the final request it saw before a stopped page read are still current after
it.

**An explicit STOP with nothing shown.** A screen started in STOP takes its first record. An explicit STOP (the
RUN/STOP key or `:STOP`) given while the own path shows no record is a different case: at the command the screen
holds the owner, raises the final request and advances the generation. A capture waiting for its trigger is stopped.
A capture in its read is not published, and frames already queued are dropped. No stopped record is kept. A FORCE
still queued is withdrawn, also one given from STOP just before (`:TFORce;:STOP`). An auto set-up under way is
cancelled: the set-up from before it comes back, stopped, and its receipt is cancelled. The screen takes no first
record until a live RUN, SINGLE or FORCE; a reference or SIM session played meanwhile does not end it, so the live
screen it returns to is still held. The STOP is complete only when a held pass of the owner has answered that final
request. Unlike the edge capture above, a capture read across this STOP is never published. Without that answer
within 3 s the STOP's `*OPC?` is cancelled, not completed, and a late answer does not complete it. A STOP repeated
while one waits keeps its request and its deadline; a STOP after the wait ended, answered or not, is a new request with
a new receipt. The RUN that ends the STOP raises the final request again, also when the screen took STOP and RUN
between two of its steps, so that the next STOP is never answered by the acknowledgement of this one. A counted
Average Single claimed by the owner keeps its own cancellation. A STOP with a record on the screen is unchanged.

**A Single's candidates.** An ordinary Single (Edge, Pulse, uncounted Average) takes one frame per capture, a
candidate; the screen accepts it, or rejects it on a software zone trigger, or keeps it as one segment of several.
The owner publishes one candidate and then holds. Only when the screen has consumed that candidate and the Single
goes on does the screen ask for the next trial of the same stamp; a trial is no new request, so the generation, the
stamp and the remote receipt stay those of the Single. The Single ends at the accepted candidate (or the last
segment); nothing is captured after it, and the stopped record is the final candidate's. A STOP the screen has seen
withdraws an asked-for trial. The owner checks the hold and the trial again in the lock in which it arms, after its
look at the request: a STOP that came in between arms nothing and leaves the stopped record of the accepted candidate
in place. A new Single (pressed while running or after a STOP the screen did not see) has a new stamp and receipt,
cancels the old receipt, and starts a fresh set of segments: no record of the old Single counts. A change of the
segments or of a zone while the Single runs, also from the panel (the segment picker, a zone drawn or cleared), is a
settings edit of the Single, with the same effect. A counted Average Single is never repeated by a trial; it claims no
zone trigger and takes no segments.

**The owner's lifecycle.** oos-ui knows from its launch with `--mho-own` that the own path drives the board, but the
owner is *starting* until it holds the board lock, has taken and checked the hand-over and has opened its I/O; only
then is it *ready*. A refused lock ends it without board I/O, without removing the hand-over and without a supply
request: those belong to the lock's holder. A failure ends it too, startup or runtime. In both cases one lock of the
shared state withdraws everything the screen could still take: the queued frames, the rate and depth of the latest
frame, the stopped record, a page waiting for it, the Average progress and the request; the generation advances. A
capture or page read in flight is then not published: a page answers that the acquisition has ended. The final-frame
request of a STOP is not answered. The screen checks the owner again where it accepts a frame it took out before:
on the record path before it keeps a record, on the fast path before it draws, so a frame converted while the owner
ended is neither kept nor drawn and completes nothing. The live screen goes to STOP and confirms nothing asked of the
owner: a pending Single, including a counted Average Single, and a STOP waiting for its final frame are reported
cancelled to `*OPC?`, an auto set-up ends cancelled with the set-up from before it, and a later live RUN or Single
arms nothing. The records the screen accepted before stay; a stored-reference or SIM session runs on.

**An orderly exit.** oos-ui takes SIGTERM (as `oos-mho-live off` sends it) and SIGINT before it starts the owner's
thread, and every loop of it ends on them. Before oos-ui exits (such a signal, a quit, the memory recovery's exit, the
end of a script or of `--serve`, a display or GPU error) and before it sends the panel's MCU a power-off or restart,
it ends the owner in order: under the shared lock it withdraws as above and asks the owner to end, which also ends a
wait at the gate. With no shared lock held it joins the owner's thread, and only then reads the owner's
acknowledgement. The owner, still holding the board lock, requests the stop sequence when an acquisition is configured
and replaces the hand-over with the record of its release. It makes no supply request: the ADCs' and front ends'
supplies stay on until `oos-fpgad mho-start --own --power-off --yes` or a power-off, both of which remove the record,
as a new start does. The board lock goes with the thread. The stop is requested; nothing here shows that the board
has drained. The outcome is the RESULT line in `/tmp/oos-mho-start.result`, which System info shows as released, not
failed, and oos-ui's log line. A release is reported, and oos-ui exits with success, only when the stop, the record
and the RESULT line succeeded. An owner that failed before reports that failure; a refused stop, a record or RESULT
line not written, and a thread that ended without acknowledging or that panicked are reported as not confirmed, and
oos-ui then never exits with status 0. A failure the owner meets before it sees the request keeps the failure cleanup
with both supply requests.

**The caller's confirmation.** rcS runs oos-ui under `oos-ui-loop`, its parent, which alone knows which oos-ui it
launched and how that one ended. Under its launch lock (`/tmp/oos-ui.launch.lock`) it reads `/tmp/oos-ui.args`,
launches oos-ui with the launch's generation (a count of the boot) in `OOS_UI_GENERATION`, and publishes
`GENERATION PID ARGS` in `/tmp/oos-ui.launch`; it then lets the lock go and waits. It holds `/tmp/oos-ui.run.lock`
from the launch until it has appended `GENERATION PID STATUS`, the status from its wait, to `/tmp/oos-ui.ended`.
The crash ledger can use `/tmp/oos-ui.exits` when `/oos` is not writable. Its entries cannot confirm a release.
oos-ui inherits neither lock. The release record names the generation as well as the process
(`handover::release`). `oos-mho-live` takes the launch lock (at most 30 s), so nothing launches while it changes the
screen, and reads who runs: a record that is not a small regular file, or an oos-ui process other than the running
launch, is an unknown state, and nothing changes. With the launch of an own screen it first writes
`/tmp/oos-mho-release.unresolved`, then the demo's arguments, sends SIGTERM to that launch's process and waits for
the run lock (at most 30 s). The release is confirmed only when the hand-over is this boot's release record and the
supervisor saw both the launch the record names and the current own screen exit with status 0. Only then is the
marker removed. An oos-ui started again
after an earlier release takes nothing and never confirms anything itself: the record still names the launch that
released. A record and then another status or a kill, no end, a failed wait, a signal that cannot be sent or no
such record leave the marker with the reason; every later `oos-mho-live` refuses with it until the unit starts
again. An oos-ui on the snapshot's start has no orderly release; it only has to end the same way. To put a screen on
the board, `oos-mho-live` writes the arguments under the launch lock and ends only a running launch that is not on
the board. A start by hand checks `/tmp/oos-ui.off` before starting and again under the launch lock before
hand-over. A stop after that check can leave the arguments in place without a launch. A stop after the launch's
last check, just before `exec`, can still let that one screen start.

**Started again after an orderly exit.** rcS starts oos-ui again with the same arguments, also `--mho-own` after a
quit, the memory recovery's exit or a SIGTERM sent to oos-ui itself. That owner takes the board lock, finds the record
of this boot's release and ends at once: nothing taken, no board I/O, the record left as it is, no supply request.
The board is not reused automatically; the live screen stays in STOP. An oos-ui started again after a crash finds the
hand-over taken, not released, and ends with the failure cleanup as before.

What is covered, and why the rest is refused before a write: Auto or stock Normal explicit selectors 1k, 10k, 100k,
1M, 10M, 25M, 50M and 100M (100M only with one lane); rates up to
500 MSa/s (above, the stock configuration replaces the offset bypass with the interleave correction from the unit's
stray files, and from 1 GSa/s it selects FIR profiles; OOS has neither); a positive whole number of samples per pixel
(a substituted rate that leaves a fraction, as 125 MSa/s at 5 us/div with 10k, needs linear interpolation; fewer than
one, Sinc interpolation); the record's span and AUTO's timeout within half the 2 s a capture may wait (so 20 ms/div at
most; the stock Roll and Scan modes start at 50 and 200 ms/div); one read of the stream (4 MiB) for a capture's frames;
the position within `trunc(D/2) * dt - dt` of the record centre. A screen that does not fit the record is refused.
With 10k points that is 2 us/div
to 20 ms/div but 5 us/div, with 1k 200 ns/div and 2 us/div to 20 ms/div but 5 us/div, with 100k 20 us/div and 100 us/div to
20 ms/div, with 1M 200 us/div to 20 ms/div. At 2 us/div and 10k, -4 us gives 7000 pre-trigger and 3000 post-trigger
points, as the stock system writes them for that setting.

The screen holds its position in binary32 seconds, and the owner takes it in whole samples of the view, so the hold of
a position beyond the record and the start's seed judge a binary32 by the position it reads back as. A binary32 does not
reach every sample of a deep record: at 20 ms/div with 100M (2 ns a sample) the limit is ±99999.998 us, and the
binary32 nearest it reads back as ±100000.002 us. The hold therefore takes the binary32 that reads back nearest the
limit and within it (±99999.994 us there), the centre's side where two are as near (99999.990 us is held as
99999.986 us, not 99999.994 us). The seed takes the binary32 that reads back as the start's position, or the nearest
within the record where none does; the start and the hand-over refuse a position other than 0 today, so the seed of
one is covered by host tests with synthetic starts only. `:TIMebase:OFFSet?` answers such a position with the digits
that read back as it (`9.9999994E-02`, where the usual seven, `9.999999E-02`, are 99999.986 us), so its answer written
back is the same request and keeps a pending Single and its `*OPC?` (the build's gap G-ACQ-71). Host tests only.

**The unit's memory limit.** Below those caps a unit's profile can lower the deepest record per input: `mem.1ch`,
`mem.2ch` and `mem.4ch` of [models.md](../models.md) section 4 (the logic analyser's keys play no part: the own path
runs with it off), taken for the layout's wire lanes, so that three inputs take the four-lane limit
(`DepthCeiling`). A higher value adds no depth. The record compared is the prepared one: an explicit depth, or Auto's
record at the time base, after its rate substitution, before its rate and screen are judged (Auto's 80k at 4 GSa/s
at 2 us/div is above a 1k limit, so 1k at 50 MSa/s is judged there). The start (`--check` too) and `bringup --until
first-frame` (one input, 10k) refuse a record above the limit before they take the board, the start's default 10k
included; the owner refuses such a hand-over and every such request, a
Single's too, as not applied. A depth edit during a Single that the limit resolves to the depth the Single has keeps
it (above). The screen holds it before it is published: an explicit depth above the limit, Auto
whose record is above it, the 10k fallback of a depth the lanes do not cover and Average's entry depth take the
deepest selector within the limit (`2.5k` gives 1k, `5M` gives 1M), named in the line of settings not applied; the
time base, the 1 GSa/s band hold, the offsets, the level and the position are then judged at that depth. Auto stays
where its record fits. Average keeps its own depth rules. The standard limits are the caps above, so nothing changes
without a lowered profile (the build's gap G-ACQ-65). Host tests only.

**Stopped deep pages** use the ordinary framed reader, not the stock headerless export with separate delay programming.
A frame is the native record only where the view's main window is the record (`memory_start` 0, `memory_length` the
depth, compression 1) and holds samples, not Peak pairs. Each frame carries its capture scale and offset at the probe
tip, so a whole record stays readable after another arm reuses its slot. For every other Normal view and every Peak
view the owner keeps the accepted slot, view and input settings (G-ACQ-56). Average and HighRes keep no slot:
playback of their windows is not covered. The session checks the capture's view before playback. The owner converts
the codes with the capture's settings and clears the busy flag before replying, so the next page can follow at once.
The acquisition thread replays only the accepted slot and only when it still backs the stopped picture. It sets an
eight-point-aligned main window inside the record, disables compression and requests exactly one framed read with at
most one million aggregate words (2,000,016 bytes including the prefix). It then stops playback and restores the
main screen window, compression and transmit count. An inexact transfer ends acquisition without publishing the page.
The 2 s SCPI reply deadline does not cancel in-flight DMA: the driver has its own per-descriptor-batch timeout.
Native sample registration and repeatability across pages have not been verified on hardware.

**Fields whose meaning is not known** carry the value the stock system writes there (gap G-ACQ-9): 0x1148 = 0xc0
after the stored average count, 0x131c bits 31:16 = 0x0578 beside the early codes, bit 30 of the main view's delay
words (the delay option, 1), bit 30 of the compression words 0x1170/0x1174 and of the mask unit's 0x610c (set in every
write). Only bits whose value differs between stock writes have no stock value (0x10d0 [31:16] and [14:8],
0x10dc [31:16], the Sinc controls' [30:24], 0x610c [29:28]): no bit of them is set in every stock write, so they are
written 0 (G-ACQ-4); read residue is never written back (0x226c bit 1, 0x4080's read bits). K = 0 in the processing
window, as the stock system's starts write it; the disabled zoom view a copy of the main view, the stored average count
2, channel and probe delays 0 (the stock defaults). **Left out** (the setting does not use them; each an unqualified
omission): the logic analyzer's writes (0x7034, 0x1280), 0x1428, CH1's start-up scale, the Sinc preload, the
high-impedance selects of CH1 to CH4, the vertical reset and set-up of CH1 to CH3, the mask reset and configuration,
the generator, Bode, the DVM, utility and hot-plug, the status-decoder reads before the range.

**What OOS adds**: the inputs are checked before anything is switched on (the model's selector must be 14, the record's
key the grid's and its path input 0 with VGA 1, its gain finite and positive, the coefficient nonzero, the mode-3 fields
in range); a capture whose frames do not become readable within 2 s stops the step (the stock Single waits forever);
a poll whose gate comes with indices outside the armed range stops it; the frames come in one read of the stream, and
a read that returns another size (no second read completes a short one) stops it; the Single must hold a two-level signal with
edges at 1 kHz within 1 % (the probe compensation output), and every Run frame must agree with it (frequency within 1
%, levels within 3 % of its swing). Before the first write the 0x1000 word the ADC start left must hold only the bits
its owner sets, and no front-end write may select an efuse read or a fuse type (0x2a bit 9, 0x2b bit 12 and bits 9:8).
Right after the ADC channel-mode writes, before anything is armed, it reads every ADC register of both ADCs but the OTP
group 0x5f to 0x65 twice back to back (census 4, read only, as census 3 reads; a read not valid stops the step), so
that the ADCs' state in channel mode 3 can be compared with the stock system's in the same mode (CH4 alone); its
bridge accesses are not in the step's counts.

`oos-fpgad bringup --hw-code 3 --until first-frame` runs it after `adc-start` (docs/mho.md), saves the raw frames to
a new folder `/tmp/oos-mho-frames-<seconds>-<pid>` (readable by root alone; `single.bin`, `run.bin`), then runs the stop
sequence after the last read, and prints each frame's length, extremes, mean,
levels, frequency and duty cycle. `--afe-words FILE` lays front-end words over the application for a bench A/B of
single fields (docs/mho.md); the overrides pass the same checks before any write, including that 0x2e keeps a filter
path. **Verified on the unit** (an MHO984, hardware code 3, warm, without overrides): the Single at 1000.00 Hz, 10 of
10 Run frames consistent, levels 0.0004 V and 0.3113 V at CH4's input with the offset at -150 mV, with 0x4020
written 0 (its stock word 0x6000 has not run on a unit). `--afe-words` has not run as committed (the A/B that found
the filter path used a scratch build of it).

### CH1+CH4 with the own start

The pair uses physical mask `0x9` and two acquisition lanes. The stock rate
divider uses the pair's lane maximum of 2 GSa/s. OOS admits prepared rates up
to 500 MSa/s and Normal acquisition only. The stock unextended Normal depth
cap is 50M points per lane, subject to the
same view, sample-rate and single-read bounds as the single-input path.
Record depth and transmit counts are per lane; allocation and capture size
account for both lanes. Each frame has one 16-byte header followed by pairs
of little-endian 16-bit words in stock software order: CH1, CH4 at each
sample index. The selected comparator does not change this order.

Each input's range, gear, zero corrections, offset DAC and level words come
from its own record. The two low and two high coarse-gain bytes and the
two low and two high filter flags belong to CH1 and CH4 respectively. Main
and zoom waveform gains and offsets instead repeat in CH1, CH4, CH1, CH4
order. The startup puts the rising-edge comparator on CH1. A source change
updates the selected input's level pairs, comparator route and trigger IIR
source, then reruns the acquisition and horizontal timing pass while stopped.
The timing pass uses the new trigger source and the requested time base, even
when the capture mask stays the same.

The board term is split by signed truncation on a four-point grid (1 ns).
The channel-delay port for two lanes divides the coarse part by two points
(500 ps) and adds 240. The main waveform's separate coarse selectors 1 and 2
both take zero. With no channel or probe deskew the packed channel-delay word
is `0x00f000f0` for either source. Main fine-delay selectors 1 and 2 take
residuals of 0 / −250 ps for CH1 trigger and +250 ps / 0 for CH4 trigger.
OOS rounds `(7*dt + post_fine + residual) / dt` to the nearest sample, with
ties away from zero. At centred 10k, the post-fine delay is zero, so either
source gives codes 7/7 at 500, 50 and 10 MSa/s. Stock truncates, giving 7/6
with CH1 triggering. On unit 2 (2026-12-11), OOS using stock's truncation
showed a one-sample change in live lane alignment at 50 MSa/s when the
trigger source changed. Single-input fine codes retain truncation.

The board honors the same lock, stopped-write and failure cleanup rules as
the single-input start. Synthetic tests exercise the layout and channel
mapping. The rounded codes have not been verified on hardware (G-ACQ-26).

## 2. Register window and read-out stream

The same devices as on the DHO800/DHO900 (acquisition-start.md, section "read rules"):

- registers: `/dev/xdma0_bypass`, mapped whole, **16 MiB** (the blocks reach 0x30000; the DHO's window is 32 KiB);
  32-bit words at byte offsets, one lock around each access;
- read-out: `/dev/xdma0_c2h_0`, a plain blocking `read()` of the requested bytes. Analog and LA traces come over the
  same stream, one after the other.

The stock system also uses a memory copy engine of its kernel to move a single-channel record from the read buffer
into the waveform buffer. That is a copy on the processor's side, not part of the FPGA protocol; OOS does not need it.

## 3. Register blocks

| offsets | block | compared with the DHO800/DHO900 |
|---|---|---|
| 0x0004 | FPGA version | |
| 0x1000 to 0x1574 | SPU: ADC lanes, sample rate, memory, filters, interpolation, read-out window, LA, probes | same offsets, some values wider (below) |
| 0x2000 to 0x2274 | TPU: trigger, serial triggers, auto trigger | same layout; the auto trigger has words at 0x226c to 0x2274 |
| 0x2438 | WAU: mask control | new |
| 0x3000, 0x3004 | ADC SPI bridge (section 4) | the DHO has the generator here |
| 0x4000 to 0x40d0, 0x4100, 0x4104 | SCU: run, record and play, status, time stamps, stop reason | same offsets and bits, plus new words |
| 0x5000 to 0x5040 | Bode analysis | new |
| 0x6058 to 0x6064 | WAU: Bode source | new |
| 0x610c to 0x6158 | WAU: mask and pass/fail | the DHO has this block at 0x1184 to 0x11cc |
| 0x10100, 0x10108 | generator 1 and 2: offset, a PWM code (section 12.5) | new |
| 0x10120 | generators: DAC sync request (section 12.5) | new |
| 0x20004 to 0x20818 | generators: serial DAC link (section 12.5) | new |
| 0x2001c, 0x20020 | generator 1 and 2: amplitude (section 12.5) | new |
| 0x40004, 0x50004 | generator 1 and 2: output (section 12.5) | new |
| 0x100000 to 0x107ffc, 0x200000 to 0x207ffc | generator 1 and 2: waveform memory (section 12.5) | new |
| 0x130000 to 0x1300fc, 0x230000 to 0x2300fc | generator 1 and 2: frequency, shape, modulation (section 12.5) | new |
| 0x30000 | multi-channel sync (assumed: the generator board) | new |

### What is the same

Of the 235 register offsets OOS uses on the DHO800/DHO900, 169 are used by the stock MHO900 system at the same
offset for the same function. Those that matter for a first acquisition:

| register | meaning (acquisition-start.md, record-play.md) |
|---|---|
| 0x4004 | bit 0 FSM start, bit 2 play-last pulse, bit 31 stop |
| 0x4008 | bits 3:0 FSM channel mask, bit 17 roll, bit 22 scan, bits 23/24 analog/LA stream, zoom |
| 0x400c | record and play mode (record sequence bits 25, 28, 29) |
| 0x4010, 0x4014, 0x4018 | frame window: first, current, last |
| 0x4030, 0x4034 | status (0x4034 written to clear) |
| 0x404c | pre-sample compensation |
| 0x4050, 0x4054 | pre- and post-trigger samples |
| 0x10d0 to 0x10d8 | sample rate |
| 0x10e0 | segment size |
| 0x10e4 | record depth (memsel) |
| 0x1100 to 0x1114 | wave range of the read-out |
| 0x11e8, 0x11f0 | TX state and TX length |

The record and play words 0x4068 and 0x406c, the frame time stamps 0x40b0 to 0x40c4, the auto-trigger word 0x4064,
the compression 0x1170 and the TX words 0x11fc and 0x12c0 are written as OOS writes them on the DHO.

### What is new

Registers the stock MHO900 system uses that OOS does not use on the DHO800/DHO900 (apart from the blocks of the
table above that are new as a whole):

| register | what the stock system does |
|---|---|
| 0x101c, 0x102c | ADC bit slip (0x101c) and a capture of the ADCs' parallel samples (0x102c), section 4 |
| 0x1098 to 0x10a0 | a second output filter: control, coefficients, bypass |
| 0x10dc | anti-alias setting of the acquisition |
| 0x1104, 0x110c | wave range: start and end as two words each (assumed: 64-bit values for depths over 4 G) |
| 0x111c | the sinc filter's input length, second word |
| 0x1120 to 0x112c | coarse and fine read-out delay |
| 0x1168 | the interpolation factor |
| 0x11ec, 0x11f4, 0x12c4 | more TX information of the read-out (analog and LA) |
| 0x1208, 0x120c | recorded range, normal and roll |
| 0x12e4 | start offset of a channel in the read-out, and the LA fine offset |
| 0x1328 | acquisition delay |
| 0x1408 to 0x1414, 0x142c, 0x1440 to 0x1454 | probe offset DACs, probe power, the probes' 1-wire bus |
| 0x1518 | maximum output |
| 0x155c to 0x1574 | per-channel gain and two offsets after the ADC, with a bypass and mode word |
| 0x2028 to 0x2080 | trigger A, B and R events, logic operations, delay and holdoff event counts |
| 0x210c to 0x21cc | serial triggers: I2S, LIN, CAN, FlexRay, MIL-STD-1553B |
| 0x2264 | external trigger input and its hysteresis |
| 0x226c to 0x2274 | the auto trigger (on, and its two timeouts; section 12.1) |
| 0x2438 | mask control of the WAU |
| 0x401c | hardware version |
| 0x4044, 0x4048 | FPGA DNA |
| 0x4100 | stop reason (read, written to clear); 0x4104 an AUX output control |

## 4. ADCs and their data lines

Two ADCs, interleaved (the scope's data sheet: 4 GSa/s), named RT8847IQ in the EEVblog forum's MHO98 teardown thread
(forum, not verified here: their markings are not read under OOS). Each sends its samples to the FPGA over 28 data lines, every line
with an input delay of its own (ADC data lines, below); there is no JESD204 link to the ADCs. The block OOS took for
a JESD204 receiver is the generators' serial DAC link (section 12.5), and `sysref_reset`, a line of the clock chip's
(section 1), goes to a place on the board that is not known. The processor reaches the ADCs' registers through an SPI
bridge in the FPGA:

```
0x3000 = strobe | select | addr << 16 | data     ; strobe = bit 26, select = bit 24 (ADC 0) or bit 25 (ADC 1)
wait 100 us
0x3000 = select | addr << 16 | data              ; the same word without the strobe
(read: bit 23 set in addr and data 0; after a further 100 us the 16 data bits are in 0x3004)
```

A read's 16 bits are valid when bit 16 of 0x3004 is set. **Verified on the unit** (an MHO98 and an MHO934, GitHub
issues #4 and #248, the bring-up's `adc` step of docs/mho.md under OOS, after the clock table and the FPGA image): all
32 reads of registers 0x00 to 0x0f of both ADCs came back valid, so both ADCs answer behind the bridge. Before any ADC
register is written the raw words differ from ADC to ADC and from unit to unit; 0x09 (0x0700, once 0x0d00), 0x0a
(0x8080), 0x0b (0) and 0x0e (0x0080) read the same on all four ADCs.

The ADC clock count 0x1210 read **49999** on both units under OOS with their own clock tables, and the stock system
reads 49999 as well in its starts: its start compares the count with the DHO's (62494 to 62506), finds it off, and
goes on. On the MHO900 the register is a meter of two clocks, not a count of the ADC clock (**assumed**): a gate in the
FPGA's main clock f0 stays high for 125000 f0 cycles, a 16-bit counter counts the
FPGA's control clock f_A meanwhile, and when the gate falls a load in the f_A domain copies the count less one, so it
reads 125000 · f_A / f0 − 1, modulo 65536 (the count is 16 bits; what the register's upper 16 bits hold is not known,
and a ratio from a count assumes the counter did not wrap). 49999 is f0/f_A = 2.5: f_A about 100 MHz (the clock chip's SDCLKout5, section 1.1), f0
about 250 MHz (its source is not known; the converters' returned data clock is a lead). Until both clocks run nothing
is loaded, and the register reads 0 (which of the two is missing, the count does not tell): on an MHO984 it read 0
with SDCLKout5 off (section 1.1). The bring-up's `adc` step (docs/mho.md) fails on a word with any of the upper 16
bits set (named as such, without a ratio), on 0 ("never latched") and, on hardware code 3 and up, on a count outside
49999 ± 5 (one part in 10^4, the relative tolerance of the stock start's own check carried over to this count, not a
measured spread; with the ratio the count gives if the counter did not wrap); codes 1 and 2 have other clock tables,
and their count is not known. mho-start reads the meter after its bring-up and stops there, before it sets or arms
anything, with a `RESULT` line naming it (section 10). `tools/mho-check.py` reads the count from version 7.

**The supplies cycled as the stock low-power mode does.** On entering its low-power mode the stock system stops the
acquisition and waits for the stop, waits 100 ms, switches the front ends' supply (gpio 2) off, then the ADCs' (gpio
1), and waits 1 s; on leaving it, it switches the ADCs' supply on, then the front ends', waits 100 ms, writes the clock
table again and waits 100 ms before its driver start runs again (the ADCs' set-up and training included). It touches
neither the FPGA's supply (gpio 32) nor the FPGA, does not load the FPGA again or restart PCIe, and makes no write
known to isolate the FPGA's pins towards the unpowered parts. It refuses the mode on hardware code 1. The rail levels, how fast they fall and whether the ADCs or the clock chip reset with them are not
known. The bring-up's `cycle` step (docs/mho.md) does the same without the driver start, on hardware code 3 only
(given and read from the straps), writing nothing to an ADC. In place of stock's Stop it checks that the acquisition
reads stopped (0x4030 and 0x4034 through the stock status decoder with the run bit clear; the bring-up loads the image
anew and writes no FPGA register but the ADC bridge, so nothing armed one). DONE high says the image is loaded, not
that the FPGA's outputs are idle or that nothing back-powers the ADCs through them; stock rules out neither. While the
supplies are off nothing is read or sent. Whether the cycle reached the ADCs is judged only from reads with the
supplies on, before and after: reads that differ are evidence that it did, not proof that the supplies discharged, and
none differing is inconclusive. A supply that does not switch after another has leaves the board partly powered, a
state stock never makes: the step stops and says to power the whole unit off. The state the ADCs read in after the
cycle is **the state after this supply cycle, not their power-on reset state**: the FPGA stays configured, and nothing
joins the cycle to the ADCs' own reset. **Verified on the unit** (an MHO984, hardware code 3).

**The census of the ADC registers.** The bring-up's `census` step reads every ADC register, 0x00 to 0x7f, of both
ADCs, before anything is written to an ADC, each with the bridge's valid bit: once before that cycle (census 0, the
state after the bring-up's own power-on) and once after it (census 1), and fails unless every read is valid. It reads
each register twice, the second read right after the first: a register whose two reads differ is **live**, it reads
something that changes on its own (a counter, a measurement, a status) and not only a setting, and it is compared with
no other census. Two bits are taken as status (**assumed**) and are not compared between censuses either:
bit 1 of register 0x07, which the stock start's SYNC-delay scan reads as its feedback, and bit 6 of 0x16 + 8k (core k
of eight), which the stock QADC calibration polls as done. Stock reads register 0x0f whole as a status, but uses only
settings in it, so 0x0f is compared whole. One register is left out by a role found at the bench: ADC 0's 0x37, which
on an MHO984 read the same in both reads of each census and another value after each supply cycle (ADC 1's held); it
**settles at each power-up**, for a reason not known. Such roles are
per ADC, in a small table later findings add to. Census 1 against census 0, over the registers live in neither, is evidence
that the cycle reached the ADCs where reads differ, and inconclusive where none does. With `--census-twice` it cycles
the supplies again and fails unless census 2 reads the same as census 1 in every register live in neither, without
the status bits and the registers by role, and when no register is left to compare. A register that holds between its two reads but differs between the censuses fails it: reading twice
finds what changes within a census, not what settles otherwise after each cycle. It leaves out the group 0x5f to 0x65: the ADCs' OTP and fuse registers (**assumed**), where a read needs control
writes first, stock's start reads none of it, and whether a bare read there has a side effect is
not known, so OOS never reads it. A census tells what the registers read in the state after the cycle; it does not
tell their reset values, and it does not tell whether one of the words the stock start writes to the ADCs first (below)
is needed (a register that already reads that word may still need the write's timing or order). It is the input of a
comparison with those words made off the scope by the owner; its words stay on the owner's computer.

The stock system XORs the data with a fixed mask per register before it writes it, as it does for the DHO's ADC
(adc-spu-init.md). The masks and the words its start writes to the ADCs first are fixed,
the same on every unit: they hold nothing of the unit's own. What they mean is not known yet.

The ADCs' start writes nothing in the block 0x20000 to 0x20818, nor 0x2003c or 0x10120: in the stock system's
starts the words of that block and the 1, 0 pairs of 0x10120 come from the generators'
start after the ADCs', and 0x2003c is written (1, 5 ms, 0, then the link and 0x10120 for 50 ms) only when the stock
system leaves its low-power mode. The block is the generators' serial DAC link (section 12.5). OOS took it for a
JESD204 receiver of the ADCs and wrote it with a reset pulse of 0x2003c in its ADC start; `mho-poll` had seen 0x2003c
and 0x10120 change in a mapping it only read, which does not tell who changed them. The ADC bit slip words 0x101c
and 0x102c belong to a bit-slip calibration (**assumed**) that the stock system does not run in its start or in an
ordinary acquisition.

**ADC sync delay.** Each ADC has a sync delay in ADC register 0x06 bits 10:8 (0 to 7). **Assumed** (not traced): the
stock start steps it from 0 to 7 for each ADC before the data lines' calibration: after each step 20 ms, a pulse of
0x1000 bit 1 (0, 1, 0 with 200 us between), then ADC register 0x07 bit 1 read. The delay taken is the last one before
that bit goes from 1 to 0; ADC 1's search starts above ADC 0's delay; a last pulse follows. Under OOS the recording's
0x06 is written back unchanged, and ADC register 0x07 read 0x0000 or 0x0001 after the start where the stock system read
0x0002 (skluehspies' MHO98, mho-dev-74 to -76, issue #491). **Assumed:** a sync delay that does not fit the start puts
the lanes' words a few words apart (the pairs of sample positions out of step at 4 GSa/s, section 11). From
mho-dev-77 on a file `/oos/mho-adc-sync-delay` makes the start search it so (`datalines::sync_delay`) and every setting
keep it; the log shows the bit at each delay and the delay taken. Not yet verified on hardware, so not the default.
**Seen on the unit** (skluehspies' MHO98, mho-dev-77, `tools/mho-test.py --skew --variants sync-delay`, two starts
each): the bit over the delays 0 to 7 read 00110001 and 00110011 on ADC 0 and 11100110 on ADC 1 (no single step from 1
to 0), the search took 3 and 6 both times, and the sample positions at 4 GSa/s were as far apart as without it (9 to 13
crossings of a step's middle against 3 to 9 in the other starts). JimmyPedersen's MHO934 the same (bits 01100011 and
10011000, delays 2 and 4; 11 and 17 crossings against 3 to 19, issue #248). So the search as assumed does not set the
lanes right; it stays off.

**ADC bit slip and sample capture.** **Assumed** (not traced; the settings recording holds 0x101c = 0 and
0x102c = 0 at every setting, so the stock system runs with no slip): 0x101c holds a slip value in bits 3:0, a mask of
16 lanes in bits 19:4 and two flags in bits 20 and 21. With an ADC selected in 0x1014 bits 19:12, clearing and then
setting 0x1014 bit 1 arms a capture of that ADC's parallel samples; 0x1014 bits 7:4 pick a pair of them, which 0x102c
returns (the earlier in bits 31:16). Besides the test pattern of the data lines' calibration (ADC register 0x0d bits
11:8 = 0x5) the ADCs have a second one (0x9). From mho-dev-78 on a file `/oos/mho-adc-capture` makes the start
read the 32 samples of each ADC with the normal data and with both test patterns (0x5 and 0x9) into the log
(`datalines::capture`), after the alignment; the ADC mode register and 0x1014 are written back. If the test pattern
comes in order there while the record at 4 GSa/s does not (section 11), the skew sits after the capture. **Seen on the
unit** (skluehspies' MHO98, mho-dev-78, two starts): every sample of both ADCs read 0 with the normal data and with
both test patterns, so 0x102c does not return a capture this way.

**ADC core calibration.** Each ADC has eight cores, each with a bank of eight ADC registers from 0x10 (core k at
0x10 + 8k). **Assumed** (not traced): the stock start, after the alignment, sets bit 14 of every core's register
0x13 + 8k, then waits for each core in turn until bit 6 of its register 0x16 + 8k is set (at most 2 s) and clears its
bit 14 again: the cores' own calibration, which OOS's start never ran. Two ADCs of eight cores are sixteen sample
positions, as many as the positions modulo 16 that cross a step apart at 4 GSa/s (section 11). From mho-dev-79 on a
file `/oos/mho-adc-core-cal` makes the start run it (`datalines::core_cal`); the log shows how many polls each core took.
Not yet verified on hardware, so not the default. **Seen on the unit** (skluehspies' MHO98, mho-dev-79,
`tools/mho-test.py --skew`, two starts each): every core of both ADCs had bit 6 set at the first poll, and the sample
positions at 4 GSa/s were as far apart as without it (4 to 11 crossings of a step's middle against 5 to 11 in the
default and without the alignment). So it stays off.

**The stock start's alignment, traced.** **Seen on the unit** (hernan2800's MHO934 under the stock system,
`tools/mho-check.py --capture-all --fpga-words`, issue #248): after the data lines' tap walk (0x1018) the start puts
the ADCs back to normal data, reads the preamble codes at the four steps of 0x1014 bits 9:8 and writes 0x1020 of both
ADCs; then it runs the cores' calibration (above), and after it reads the codes and writes 0x1020 a second time, first
the fields, then with the enable bits. The codes were 0x65 upward on ADC 1 and 0x66 upward on ADC 0. Under OOS an
MHO934 and an MHO954 read 0xa1 to 0xa4 and 0xa2 to 0xa5 at every start: modulo 4 the same, so the words written agree
(ADC 0 one code ahead of ADC 1, 0x1414 and 0x1111). Some words read back other values than written: with 0x1014 bits
23:20 = 6, 0x1010 returns a preamble code in bits 7:0 and 23:16 (0x20650065), with 8 a value the stock program reads
about every 3 s (0x21800a76 to 0x21820a7c), with 0 it reads 0x20000000; 0x1000 bits 23:16 follow the step as the codes
do. 0x100c, 0x101c and 0x102c stayed 0 all through the start; 0x1034 bit 26 was pulsed once, about 12 s after the
alignment. **Assumed:** the codes count the link's latency, and OOS's start brings the link up about 60 codes later
than the stock start; what sets that is not known. The second alignment after the cores' calibration is the one step
of this part that OOS's start did not do: from mho-dev-86 on `/oos/mho-adc-core-cal` measures and writes the
alignment again after the calibration (`tools/mho-test.py --skew` runs it as the variant `core-cal`). **Seen on the
unit** (skluehspies' MHO98, mho-dev-86, two starts each, issue #491): every core finished at the first poll, the second
alignment read the same codes and wrote the same words as the first, and the sixteen sample positions stayed in blocks
about 36 samples apart (4 and 5 crossings of a step's middle against 11 to 17 in the default, only because the blocks
lay side by side). So it stays off.

**Alignment words from test pattern 9.** **Seen on the unit** (hernan2800's MHO934 and skluehspies' MHO98,
mho-dev-87, `tools/mho-test.py --restarts`, `--alignsweep` and `--autoalign`, issues #248 and #491): each of the four
fields of 0x1020 (bits 3:0 and 11:8 of each ADC's word) moves one class of the sixteen sample phases modulo 4, and for
each field one value from 0 to 4 puts its class in step (5 to 7 act as 4). With all four right, generator 1's square
made one clean edge in every record (0 or 1 crossing of the step's middle in 60 records each) after a full start, an
oos-ui restart and a start without the bring-up, on both units. The right values change from start to start (the MHO98:
0x1010 0x1110, 0x1110 0x1010, 0x1411 0x1010), and the preamble codes do not tell them: after a full start both units
read 0xa1 and 0xa2 at every start, after the other restarts 0x64 to 0x66 as under the stock system, and the right words
differed from the codes' either way. With the right words the ADCs' test pattern 9 rose at the same places in every
start (`datalines::PATTERN9_LANES`), with every other word fewer phases did (12 to 15 of 16); searching the fields one
after the other for the most phases there found words that gave the clean edge after all three kinds of restart (the
MHO98, `--autoalign`). From mho-dev-88 on a file `/oos/mho-adc-align-search` makes the start do that search
(`datalines::AlignSearch`): before the first frame is shown it records the first channel at 5 ns/div with pattern 9
and the trigger free running, writes the words field by field from the measured ones, keeps the best, and then turns
the pattern off and applies the screen's setting with the words found. The log shows every word tried. Not yet
verified on hardware in OOS, so not the default. **Seen on the unit** (hernan2800's MHO934, mho-dev-88, two starts):
the search ended with the measured words, 6 to 8 phases matching for every word tried: it split the pattern at the
middle of its smallest and largest code, where the tool splits it at the screen's centre (the byte 0x80, the read-out
code 32768); the pattern has more than two codes, so the edges fell elsewhere. From mho-dev-89 on it splits at the
screen's centre too, and the log gives each phase's rising edge. **Seen on the unit** (the same MHO934, mho-dev-89, two
starts): in one, ADC 1's pattern lay half its period (64 samples) away from ADC 0's at every word while its samples did
not, so no word matched more than 8 phases; in the other, words that matched all 16 phases left ADC 1's samples out
of step. **Assumed:** the pattern's counters start anew whenever the pattern is switched on (pattern 9's moves at a mode
write, above), not always as with the clean words; the tool's searches happened to meet the usual start. The search
also wrote the words with their enable bits at once, where the tool and the start's measurement write the fields first.
From mho-dev-90 on the search writes them as the tool did, takes ADC 1's pattern half a period away as matching too,
and once it ends switches the pattern off and on again and requires all 16 phases again with the words found; else it
searches anew from them (three rounds at most). The log says whether the words were checked so. **Seen on the unit** (the same MHO934,
mho-dev-90, two starts): the same words matched 16 of 16 phases before the pattern was switched off and on and 8 to 13
after it, and the search ended with 15 of 16 or a failed check; the step stayed out of step (7 and 19 crossings). So
the pattern's counters start anew at every switch. `tools/mho-test.py --autoalign` switches the pattern on once per
start and waits 1.5 s after each word, minutes after the start; on the same unit it found words that gave one clean
edge in six more starts (two runs, 120 records with one crossing each), so the pattern does tell the words when it is
read that way. Inside the scope the search began a few frames after its setting had written the ADCs' core registers
that differ from the snapshot's (the first setting after the start writes 0x14, 0x15, 0x1c and more of each core).
**Assumed:** the cores settle for some time after those writes. From mho-dev-91 on the search waits 2 s after its
setting and 300 ms after each word, and switches the pattern on once, as the tool does. Not yet verified on hardware,
so not the default. **Seen on the unit** (the same MHO934, mho-dev-91, two starts): no word matched more than 14
phases, and ADC 1's pattern lay half a period off in nearly every record, which it never did in the tool's records;
the search had switched the pattern on right after its setting's ADC register writes and waited only after that. From
mho-dev-92 on it waits 2 s first and switches the pattern on then, and the log gives the setting's 0x1014. **Seen on
the unit** (the same MHO934, mho-dev-92, two starts): 14 and 9 phases at best, and one field changed the pattern's
edges in many phases at once, where in the tool's records it moved one class. The records are the same (10 000
samples at 4 GSa/s either way); what differs is when and in which state the search runs. From mho-dev-93 on a file
`/oos/mho-adc-align-search-now` starts the search at the next trigger change in whatever setting the screen is, from
the words in use (`tools/mho-test.py --searchnow` runs it in the tool's view, then takes the step's records). **Seen on
the unit** (the same MHO934, mho-dev-93, `--searchnow`, three starts): in the tool's view the scope's own search found
words that gave one clean edge after the ui restart, the measured words were already right after the warm one, and
after the full start a match of all 16 phases (with ADC 1 taken half a period off) left 5 crossings. ADC 1's pattern
lay 16 to 112 samples off ADC 0's in the scope's searches, never in the tool's: the tool switches the pattern on with a
setting, and the next setting's ADC sync pulse (0x1000 bit 1, above) follows, which the scope's search never gave.
**Assumed:** the sync starts both ADCs' pattern counters together. From mho-dev-94 on the search pulses the ADC sync
right after it switches the pattern on, and takes only ADC 1's pattern in step with ADC 0's as matching again. **Verified
on the unit** (the same MHO934, mho-dev-94, `--skew`, two starts each): with the search at the start the step was one
clean edge in all 40 records (1 crossing each, words 0x1010 0x1010 and 0x1011 0x1011 found from 0x1414 0x1111), without
it 7 and 11 crossings, without the alignment measured 5 and 11. From mho-dev-95 on the search is the default; a file
`/oos/mho-adc-align-search-off` keeps the measured words. **Verified on the unit** (WilltoBe2's MHO954,
mho-dev-95, `--skew`, two starts each, issue #4): with the search one clean edge in all 40 records, with
`/oos/mho-adc-align-search-off` 7 and 9 crossings, without the alignment measured 13 and 11. The same on JimmyPedersen's
MHO934 (mho-dev-95, issue #248): 40 records clean, 11 and 7 crossings with the search off.

**ADC test pattern in the records.** From mho-dev-80 on a file `/oos/mho-adc-pattern` holding one hex digit puts it
into both ADCs' mode register 0x0d bits 11:8 with every plan (5 and 9: the two test patterns), so the records hold the
ADCs' test pattern in place of the signal; without the file the next plan writes the recording's mode back.
`tools/mho-test.py --pattern` reads records at 4 GSa/s of these patterns and of the FPGA's ramp (0x1004 bit 12,
section 11), which takes the samples' place inside the FPGA. **Assumed:** if the ramp's sixteen phases lie on one line
while the ADCs' patterns come out of step as a step does, the skew sits between the ADCs and the place where the ramp
comes in; if the ramp is out of step too, it sits after.

**Seen on the unit** (skluehspies' MHO98, mho-dev-80, `tools/mho-test.py --pattern`, two starts, four records each;
the bytes at 1 V/div clip the test patterns to 0x00 and 0xff):
- the ramp: each of the sixteen phases within half a sample of one straight line, in both starts;
- pattern 5: each phase holds one value over the whole record, and which phases hold which changed between the starts;
- pattern 9: every phase holds the same sequence, four of its samples high and four low, shifted against phase 0 by
  whole samples of its own (16 samples at 4 GSa/s, 4 ns). The shifts in the two starts (phases 0 to 15):
  `0 -3 0 -3 -1 -2 0 -2 0 -4 -2 -4 -2 -4 -1 -4` and `0 2 0 2 0 2 1 2 1 0 -1 0 -1 1 -1 1`; every record of a start the
  same.

So the even and the odd phases are the two ADCs, and within an ADC groups of neighbouring cores sit one to three of
their own samples (16 to 48 samples at 4 GSa/s) apart, differently at each start: what the step showed (section 11).
The FPGA puts the phases together in step behind the place where the ramp comes in; the shifts come before it, from
the ADCs' cores up to the FPGA's lanes. **Assumed:** 0x101c (bit slip, above) is the knob that moves a lane by one of
its samples. `tools/mho-test.py --slip` writes slip words through `/oos/mho-poke` with pattern 9 on and reads the
shifts after each.

**Seen on the unit** (the same MHO98, mho-dev-80, `--slip`, two starts, fourteen settings each with two records):
0x101c read back 0 after every write. The two records of a setting always showed the same lanes (once the phase a
record starts on is taken into account), but every new setting showed others, the settings without a slip word too,
and only one of the 28 had both ADCs in step. So the lanes do not settle at the start: they settle anew, at random,
whenever a setting is applied, and 0x101c written this way does not move them. **Assumed:** the ADC sync pulse that
OOS gives after every setting (0x1000 bit 1, section 11), which the stock system is not seen to give there, restarts
the cores at a random phase. `tools/mho-test.py --lanes` applies six settings in each of the default, `no-adc-sync`
and `sync-delay` and gives for each the lanes, how many phases of each ADC are out of step, and whether the lanes are
those of the first setting.

**Seen on the unit** (the same MHO98, mho-dev-80, `--lanes`, two starts each): in all three the lanes changed with
every new setting, also without the sync pulse; three of 36 settings had both ADCs in step. So the sync pulse alone does
not draw them. From mho-dev-81 on a file `/oos/mho-apply-skip` leaves parts of applying a setting out: `pre-reset` the
pulses of 0x1000 bit 5 before and after the plan's words, `align` the alignment words into both ADCs, `delays` the
read-out delays into every lane, `adc` the plan's ADC registers (and an ADC pattern that did not change). `--lanes`
runs the default, all of them together with `no-adc-sync`, and each alone. The poke file is read again at every
trigger change too, so a word can be tried at a new trigger level without a new setting.

**Seen on the unit** (JimmyPedersen's MHO934, mho-dev-81, `--lanes`, one start each, issue #248): with everything left
out (`skip-all`) and with only the ADC registers left out (`skip-adc`) the lanes stayed the same over all six settings;
in the default, without the sync pulse alone, and with only the reset pulses, the alignment words or the delays left
out they changed with every setting. So writing the plan's ADC registers again draws the lanes anew; the sync pulse
does not. A setting writes every ADC register of the plan that reads back otherwise than the plan holds, and some
always do (0x07 and from 0x68 on, mho-start's diagnostics), so every setting writes them. In `skip-all` the lanes were
nearly in step from the start, in `skip-adc` not (one start each).

From mho-dev-82 on, the log names the ADC registers each setting writes, and a file `/oos/mho-adc-on-change` makes a
setting write an ADC register only when its value differs from the one OOS wrote last (the snapshot's at first). A
file `/oos/mho-adc-poke` writes ADC registers (`both 0x07`: the snapshot's value into both ADCs) after each setting
and at each trigger change; `tools/mho-test.py --adcreg` writes the registers above one per trigger change, with
`/oos/mho-adc-on-change` and pattern 9, and tells after each whether the lanes moved. Not yet verified on hardware.

**Seen on the unit** (WilltoBe2's MHO954, mho-dev-82, `--lanes`, issue #4): with `/oos/mho-adc-on-change`
(one start) the lanes stayed those of the first setting over all six settings; in the default (two starts) they changed
with every setting. The lanes kept were not in step: both ADCs showed the same places, four of each ADC's
eight phases out of step, so the two ADCs agree with each other and their cores do not. From mho-dev-83 on writing an
ADC register only when its value changes is the default; `/oos/mho-adc-always` writes them with every setting where
they read back otherwise, as before, to compare.

**Seen on the unit** (the same MHO954, mho-dev-83, `--lanes`, two starts each): in the default the lanes stayed those
of the first setting over all six settings in both starts, with `/oos/mho-adc-always` they changed with every setting in
both. The default's lanes were nearly the same at each start, also in the start with mho-dev-82: places 3 or 4, 3, 4,
4, 4, 4, 2, 2, 2, 2, 3, 3, 3, 2 or 3, 2 or 3, 2 for phases 0 to 15, the two ADCs' phases of one core mostly equal.
**Assumed:** the start draws the lanes the same way each time, so one correction could hold for every start.

**Seen on the unit** (the same MHO954, mho-dev-83, `--skew`, generator 1 into CH1, four starts): the square's step
reached the sixteen phases in two or three different groups of sixteen samples (each phase's own samples), the same in
every record of a start and different between starts; the whole stream crossed the step's middle 9 to 13 times. So the
phases' records are shifted by whole samples of their own, 16 or 32 samples at 4 GSa/s, as pattern 9 showed, and the
start draws the shifts. With generator 1 off CH1 read 0 V within 30 mV; generator 1's square at 0 V offset sat 2.1 V
below it (section 12.5).

**Seen on the unit** (the same MHO954, mho-dev-83, `--calib`, three starts): pattern 9's lanes were the same before
and after the square's records, so switching the pattern off and on again does not draw the lanes anew. Starts 1 and 3
showed the same lanes and the same shifts of the step, start 2 other lanes and other shifts: the pattern tells which
lanes a start drew. Worked out from the records (not yet in OOS): moving each phase's samples by a whole number of its
own samples (0 to 2) made the step cross its middle once, as one clean edge, in every record of eight of the nine
starts of `--skew` and `--calib` (rotated by the phase a record starts on, one of two in each start). The shifts read
from pattern 9 directly did not: the pattern tells the lanes apart, but not by how much each one is late.

**Seen on the unit** (the same MHO954, mho-dev-83, `--adcreg`, two starts): none of the registers 0x07, 0x68 to 0x7f,
0x06, 0x01, 0x04 and 0x05, written alone into both ADCs after a setting, moved the lanes. A setting in the old way
(`/oos/mho-adc-always`) writes 0x68 to 0x77 that read back otherwise and, with a test pattern on, the mode register
0x0d, between the two reset pulses, then the sync pulse (its log, the same unit). From mho-dev-84 on the ADC poke file
takes the lines `reset` and `sync` for those pulses, and the pattern is set again after the pokes; `--adcreg` writes
groups of them (`ADC_GROUPS` in `tools/mho-test.py`).

**Seen on the unit** (the same MHO954, mho-dev-84, `--adcreg`, two starts): the registers 0x68 to 0x77 alone, the
reset pulse alone and the sync pulse alone left pattern 9's lanes as they were; writing the mode register 0x0d (the
pattern taken off and set again at once) moved them in both starts, and a sync pulse after it brought back the lanes of
the start. Every group with the mode register moved them. **Assumed:** writing the mode register restarts the ADCs'
pattern counters, which would also explain why the pattern tells the lanes apart but not the samples' shifts.
`tools/mho-test.py --skewreg` writes the same groups with the square's step in place of the pattern.

**Seen on the unit** (the same MHO954, mho-dev-84, `--skewreg`, generator 1 into CH1, two starts): none of the groups,
the mode register, the sync pulse and "as a setting" included, moved the samples' own shifts; every record of a start
showed the same shifts and 13 crossings of the step's middle. So the shifts are set at the start of the board and stay
until the next start, and pattern 9's moves at a mode write are the pattern counters', not the samples'. The stock
start's ADC traffic on the same unit (its capture) steps register 0x06 bits 10:8 through 0 to 7 for each ADC reading
0x07 after each and keeps 3 and 6, then runs the cores' calibration with pattern 5; OOS's search of that delay
(`/oos/mho-adc-sync-delay`, above) chose the same values on an MHO98 without setting the lanes right. The FPGA's side
of the stock start is not in the capture.

**ADC data lines.** Each ADC sends its samples to the FPGA over 28 data lines, and each line has an input delay of 32
taps. 0x1018 sets them: bits 8:0 the tap, bits 27:12 a one-hot line mask, bit 28 for lines 0 to 13, bit 29 for lines
14 to 27 (both bits and mask 0xffff: every line). A write with bit 28 or 29 loads the tap into the masked lines of the
ADC that 0x1014 bits 19:12 select (1: ADC 0, 2: ADC 1), and a second write without them ends the load. A pulse of
0x1014 bit 2 (1, then 0) latches a check of every line against the ADC's test pattern: 0x1024 bits 13:0 hold one bit
per line for lines 0 to 13, 0x1028 bits 13:0 for lines 14 to 27. The test pattern is on while ADC register 0x0d bits
11:8 are 0x5 (0x2 in normal operation), with 0x1014 bit 3 (gray coding) at 0. All **assumed**, except: **seen on the
unit** (the stock start traced with `mho-poll`, an MHO98), 0x1018 walks the taps 0 to 31 on all lines of each ADC,
then loads one tap per line (between 2 and 11 on that unit). The recording keeps only the last of these writes, which
loads nothing, so under OOS the lines keep the delays the FPGA image starts with: **assumed** the cause of single
samples far off the signal, down to the bottom of the screen at a low level and past the top at a high one, at
500 MSa/s and in peak detect (an MHO934, mho-dev-55, issue #248).

From mho-dev-56 on (opt-in until mho-dev-57), OOS can calibrate the lines once at the start of the acquisition
(`hal/src/mho/datalines.rs`): with the test pattern on, it loads each tap 0 to 31 into every line of an ADC, latches the
check and reads the 28 bits. Then the ADC mode register and 0x1014 go back to the recording's values. The log holds
every line's 32 bits and its tap.

**Seen on the unit** (an MHO934, mho-dev-56, issue #248): every line shows bounded runs of 12 to 15 equal bits, the changes of
all lines of an ADC within five taps of each other (ADC 0 at taps 4 to 7 and 17 to 21, ADC 1 at 9 to 12 and 23 to 26).
On ADC 0 the lines 14 to 27 show the opposite bits of lines 0 to 13 at the same taps. With lines 0 to 13 of ADC 0 in
their run of clear bits around tap 12 and lines 14 to 27 at tap 31 (dev-56), the trace broke up at every level, worse
than without the calibration: **assumed**, a run is one sample, and a line in another run than the rest of its ADC
mixes the bits of two samples. Without the calibration the trace broke up only where the signal sat at the middle of
the ADC's range, where every bit of a sample changes at once.

From mho-dev-57 on, the clear bit is taken as passing when it forms most of the runs of at least 9 taps bounded by a
change on both sides. Each ADC gets one window: the median middle and width of those runs. Every line of the ADC takes
its run that holds the window's middle, else its nearest run below, else above; a run cut off by tap 0 or 31 is taken
as wide as the window (so its middle may be tap 0 or 31). Before the lines' own taps, the window's middle is loaded
into all lines. On the MHO934's scan this gives taps 10 to 13 for lines 0 to 13 of ADC 0, tap 0 for its lines 14 to
27, and 16 to 19 for ADC 1.

**Verified on the unit** (the MHO934, mho-dev-57, issue #248): with these taps the far-off samples are gone, in normal
and peak detect, at every vertical position and over six starts; without the calibration they come back. Over the
starts, which half of ADC 0's lines shows the opposite bits changes, and so does the value that forms most windows
(clear at some starts, set at others); the window is found either way. From mho-dev-58 on OOS calibrates at every
start; a file `/oos/mho-adc-lines-off` leaves it out.

**Seen on the unit** (an MHO954 and an MHO98, mho-dev-75 to 84, issues #4 and #491): each group of 14 lines shows
runs of about 13 clear and 12 set bits, so a run repeats every 25 taps; from start to start each group's runs sit at
one of two places half of that apart, and the groups of one ADC independently. So the window that holds an ADC's
median middle is not in every group the same distance from the data: in single starts the groups' taps lay 12 to 25
taps apart (3 against 22 on the same ADC). **Assumed:** a group 12 or 25 taps off takes its samples one or two
samples of its own earlier or later, and that is the per-start shift of the sample phases (`--skew` and `--skewreg`
above).

From mho-dev-85 on a file `/oos/mho-adc-lines-ref` chooses the taps another way (`Rule::Reference`, not yet verified on
hardware). The reference is line 2 of ADC 0: its first run of either value, at least 9 taps long, with a change on both
sides, counted from tap 1. Its value is the passing one for all 56 lines; its middle (the upper of two), its second tap
and its last tap are the three taps every line is tried at. A line with the passing value at the middle takes the
middle of its run there. A line with it only at the second tap takes the end of its run from there on, less half the
reference's width. A line with it only at the last tap takes the middle of the run that starts right after the
reference's middle. A line with it at none of the three fails its group of 14; every line of that group then takes
the middle of its run of the passing value nearest to the reference's middle (the lower of two as near), and the log
names the group. Without a reference run the window is tap 0, clear. Every line thus stays near the same taps, whichever of its
two places a group's runs take. `tools/mho-test.py --eyes` compares the two rules over three starts each.

**Seen on the unit** (WilltoBe2's MHO954, mho-dev-85, `--eyes`, issue #4): the reference rule did not end the shift.
The records' step crossed its middle 5, 7 and 9 times in the three starts with the default and 7, 11 and 13 times
with `lines-ref`. In the start with 5 the default had already put every group of an ADC in one window (taps 10, 10,
17 and 16), and the phases were still shifted by whole samples of their own. So the taps' window is not the cause of
the shift, or not the only one; the default stays.

## 5. Read-out and sample format

A read-out is requested and read as on the DHO800/DHO900 (record-play.md): set the window, request, then one `read()`
of the length the TX registers say. The words are what OOS already decodes:

- 16 bits, little endian;
- **7500 codes per division around 32768**: volts = (code - 32768) / 7500 x V/div - offset. The stock system's vertical
  increment (V/div / 7500) and ground (32768 + offset in codes) are the DHO's;
- channels share the words as on the DHO (horizontal-config.md 2.2): one channel alone, two on even and odd words,
  three or four in groups of four, word 4i + k = CH k+1.

So `seq::decode_volts` of the DHO800/DHO900 is the decode the MHO900 needs; `hal::mho::acq::volts` holds the same
formula and a test keeps the two equal.

### FIR arithmetic in stopped RAW reads

The FIR uses left-justified signed 12-bit input codes and 64 signed 23-bit taps in units of 2^-22.
Each coefficient word has its bank in bits 31:30 and its index in bits 28:23; bit 29 is clear.
Tap `j` multiplies the input at `k + 32 - j` for output index `k`. Model only outputs
whose nonzero inputs lie in the available slice. With nonzero taps at both ends,
31 prior and 32 later samples are needed. For first and last nonzero taps
`a,b`, a page `[s,e)` needs the logical input span `[s+32-b,e+32-a)`.
The host `Support` check reports which page outputs that span permits using
the whole record or only the page. It does not choose what to read or pad
either physical end. Those fetch boundaries and filtered Average's
32-count behavior are not established on the MHO900 own path.
This is the read kernel's registration, not a change to the reported trigger or timestamps.

The stopped RAW model takes the signed low 39 bits `z` of the sum and produces the even code
`q = 2 floor((z + 2^21) / 2^23)`. The acquisition bank's fine waveform gain `G` (Q10) and offset
`O` give `32 G + O + floor(q G / 1024)`, clipped to the unsigned output word. Stopped stock
reads on unit 2 with shift, gain and tie probes support the tap order, wrap, effective rounding
and output saturation. They do not distinguish a separate signed clamp before waveform gain.
OOS's host model has not run on a scope.

The HighRes choices use a windowed sinc with a symmetric 50 dB Dolph-Chebyshev
window. HighRes and the two-tap adjacent mean use a two-stage quantizer:
normalize at DC, round to ten-thousandths (nearest even), then rescale by the
sum of those integers with a final floor. The special-range reference shapes
instead interpolate gains on a 64-knot grid, starting the stopband at a named
zero knot. They use a 1024-point inverse with 31.5 samples of phase, then a
symmetric Hamming window and a single floor after DC normalization. These
constructions reproduce the reference quantization, including a small DC
deficit. A reference is not permission to load a filter with insufficient
accumulator headroom.

#### Single-input Normal acquisition at 1 GSa/s

The own path admits exactly 1 GSa/s above 500 MSa/s, with one active input,
1 MΩ, an edge trigger and the analogue 20 MHz limit. The hardware lane maximum
remains 4 GSa/s for preparing the view. At 1 GSa/s the rate-control word is
`0x10d0 = 0x8004`: bit 15 selects the high-rate path and the divider is 4.
The low-rate divider `0x10d8` is 1, the companion `0x10d4` is zero, and the
Normal acquisition delay code in `0x1328[15:4]` is 6. The 20 MHz range uses
bank 0, triplet `(0, 0, 5)` and all four lane filter flags. The Normal FPGA
FIR is bypassed. The ordinary delay writer rounds the complete fine quotient
to the nearest integer, ties away from zero, at this rate; it applies no
software sample shift.

The single-input configuration reads its interleave calibration stream from
`/rigol/data`, with no default-directory lookup. An absent file selects the
stock no-calibration values for every slot: nominal unity gain `0x4000`
and both offsets zero. Stock still uploads these values with the correction
path selected. Its cleared per-input flag does not gate the upload; its
other effects are unknown. OOS labels the interleave uncorrected; it does
not claim the resulting samples or timing equal bypass. A present but
invalid or unreadable file refuses 1 GSa/s before applying the view.
Stock ignores a checked-stream error, which can leave the coefficients
partially overwritten. The 1 MΩ classes use the first ceiling at or above the scale:
5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000 or 10000 mV/div. The
correction words are the low halfwords of the selected class's 16 gains
and two arrays of 16 offsets.

The ADC mode pass requests Stray correction between ADC core gains and
offsets. The acquisition pass repeats it after rate selection, including
on changes that reuse the ADC mode. Both calls pulse `0x1574` bit 8, wait
20 ms, set bit 4, clear bypass bit 0, wait 20 ms, then upload all 16 slots.
In outer index order `i = 0..3`, each group takes the bit reversal of
`(phase + 4*i) mod 16`, with `phase = ((coarse_fs / 1000 + 120000) / 250) mod 16`.
Within that group, index `j = 0..3` selects slot `(i + 4*j) XOR 3`. For each
slot, the gain, first offset and second offset take the ports
`0x155c/0x1568`, `0x1560/0x156c` and `0x1564/0x1570` respectively. Each
port takes the 16-bit value, a one-hot selection, then a cleared selection.

On return to 500 MSa/s or below, a single input sets bypass and waits 20 ms.
Grouped low-rate settings still clear bypass without an upload. The waits
are the stock CPU sequence, not hardware completion checks. No safe Stray
read-back is established. The host trace cannot establish the reset effect
or the physical slot-to-sample mapping; grouped 1 GSa/s remains held.

#### Normal wideband candidates at 1 GSa/s

The host-only designs below preserve the DC-normalized reference response
without copying a tap table. Their maximum deviations are numerical
comparisons, not RF measurements. In-band comparisons end at the lesser of
the nominal bandwidth and 400 MHz. `J` is the maximum of complex relative
error, relative error slope, and absolute upper-band error, normalized to
their respective limits. Wrap margin applies to the actual taps and the
entire input lattice, not the restored response.

| 1 MΩ path | Purpose | J | Max dB / degrees / delay samples | Wrap margin |
|---|---|---:|---|---:|
| 250 MHz | Restore the missing 0.145 dB at DC without overflowing the centre tap | 0.8794 | 0.04176 / 0.12074 / 0.03148 | 35.07% |
| Ordinary 350 MHz | Preserve the response with 7/8 tap gain | 0.1916 | 0.00935 / 0.01920 / 0.00241 | 9.96% |
| Ordinary 500 MHz | Reproduce the response at exact unity DC | 0.1309 | 0.00573 / 0.02757 / 0.00371 | 2.87% |
| Special 500 MHz | Preserve the symmetric response with 3/4 tap gain | 0.00061 | 0.000014 / 0 / 0 | 10.62% |

The special 350 MHz range uses ordinary 350 MHz compensation instead of
the reference whose knots correspond to the 2 GSa/s shape. This substitution
does not establish the special-range analogue response.

The ordinary designs use frequency-domain gain and phase inputs spaced
62.5 MHz apart. These approximate the corrections for analogue gain and phase
at the digital input to the FIR, relative to DC and the slot-32 time origin.
They are inferred from the digital transfer, not independent path
measurements. The 250 MHz construction separates a putative least-squares
bandwidth stage from the correction and multiplies it back in before rate
conversion. The minimax solve preserves that shape after accounting for the
reference's centre-tap saturation. The ordinary full-bandwidth designs
instead apply a shared bandwidth stage after decimation. See
[`tools/mho-fir-design.py`](../../tools/mho-fir-design.py) for the numerical
inputs and constraints.

On a split-gain path, the post-FIR code `q` needs exact gain restoration
before any consumer interprets it: `32 G + O + floor(8 q G / (1024 p))`,
where the taps sum to `p/8` of unity. Keep the original gain and origin,
and do not round an intermediate code or change the ADC gain or trigger
scale. No clipped neutral read can recover the unclipped code. The host
tests cover the constant lattice; a stopped-record A/B and verified
restoration on each waveform path are required before these choices can be
offered on the scope.

The host `SplitReadout` models one held candidate readout. The bank gain
and offset would be `G = 512`, `O = 16384`, which maps each even code to
`32768 + q / 2` if no clamp acts before waveform gain. The model
restores the code with the input's written gain and signed offset words
and one floor. The words are not replaced by an ideal origin. Codes are
accepted only within the extremes of the design's taps on the input lattice:
`[-59008, 58994]` for ordinary 350 MHz and `[-58576, 58564]` for special
500 MHz. Both lie inside the output word. `NormalPlan::split_readout`
returns this candidate only for a sampled input that uploads a split
design. Nothing writes these words. Clipping before gain, compression,
Average and the record ends are not modelled. A word altered by any of
them cannot be inverted.

The own path's screen frames and stopped RAW pages convert words to volts
through one `first_frame::Conversion` per capture. It is bound to the
capture's shape, including the trigger source, and to its view. A pass
builds it once for its frames and the stopped record behind them. The
record plays back the conversion's own view. A frame is refused for a
conversion of another shape or view. A page is refused when the record's
shape is not the board's. Words that are not whole lane groups are
refused. The present path builds the conversion with `Conversion::direct`:
every input reads its words directly, with its setting and probe ratio at
the capture. This is the existing FIR bypass and HighRes conversion, bit
for bit.

`Conversion::planned` binds a Normal plan's readouts. It refuses:

- a calibration bypass;
- a 50 Ohm input that is sampled or only uploaded;
- an upload whose profile has no OOS design, or whose design has no taps;
- a view that is not the plan shape's Normal view at the plan's rate;
- a split readout on a compressed view;
- a sampled input that is missing, off the grid, or of another scale or
  band than the plan's;
- a probe ratio that is not finite and positive;
- a calibration of another physical input, scale or band, or with a gain
  that the coupling cannot take.

The waveform-gain words come from the input's own checked calibration. A
split input is restored once per sample before the volts. Other inputs,
unity designs and the adjacent mean keep their words. A word outside the
design's reach refuses the whole frame or page; another input's page is
unaffected. No group has a 1 GSa/s view (G-ACQ-49). Simulation and tests
alone bind a group's arithmetic to its trigger input's 1 GSa/s view
(`planned_grouped_sim`, behind `sim`). Nothing builds a planned
conversion outside host tests. No setting, rate or bank write is offered.

#### Normal FIR selection

The host map returns the effective analogue triplet and vertical
calibration bank together with the FIR decision. It first resolves the
input-referred scale. At or below 0.2 mV/div, Full and 250 MHz become
20 MHz; above that and at or below 0.5 mV/div, Full becomes 250 MHz.
Above those overrides, Full uses the model's limit, with 800 or 1000 MHz
demoted to 500 MHz at 1 MΩ. The 1 MΩ range starts at 1 mV/div, so these
small-scale overrides do not normally apply to that path.

The special predicate for 350 and 500 MHz at 1 MΩ requires physical
CH1, at least 2.75 V/div at the input, and a known board code of 3 or
less. It changes the FIR, not the calibration bank. At 1 GSa/s with one
lane, the map marks the unity-gain candidates as meeting the design
gates and holds the split-gain candidates for stopped-record verification.
All 50 Ω choices remain pending separately, including bypass. The
350 MHz 50 Ω reference also fails the wrap bound at 1 GSa/s.

The host `NormalPlan` keeps all four settings, including those for inactive
inputs. It first checks the whole sample mask against the model's inputs from
its identity profile: an MHO982 plans CH1, CH2 and CH1+CH2 only, while its
inactive CH3 and CH4 settings stay kept. Its first pass selects the Normal reference profile for the settled
rate and effective analogue path. The second pass selects the adjacent mean
for a 20 MHz input if another input requested a filter and either belongs
to the sample mask or the layout uses four lanes. The analogue triplet, vertical
bank and nominal fine fraction do not change in the second pass. The
fraction is a reference CPU operand, not a timing correction on the own
acquisition path.

The loader model visits all four inputs in physical order. Bypass
changes the shared enable even for an inactive input. Single- and two-lane
uploads skip inactive inputs; four-lane uploads use each input's physical
bank, including the inactive fourth slot of a three-input capture.
An upload requests load, streams 64 entries per selected bank, then
requests enable. Every control operation requests 64, as does the final
Normal output-count operation. Single-lane banks repeat every fourth tap;
two-lane groups use two banks per sampled input, each repeating every
second tap. Four-lane banks use all taps in order.

Bypass preserves the CPU's pair bank phase. Single- and four-lane writers
reset it, even when the single writer skips an inactive input. A filtered
pair requires the first phase and a complete cycle. The plan refuses a
wrong final enable or a missing bank, including an inactive four-lane bank
when the shared filter is enabled. It assumes no prior bank contents;
on interruption the predicted phase and coverage are not evidence of
accepted state. These are models of stock CPU requests, not verification
of coefficient placement, completion or sample timing on OOS hardware.

Simulation selects either independently constructed stock-compatible
taps or explicitly named OOS candidates. Missing taps refuse the complete
simulation. The 20 MHz companion uses the same adjacent mean for either
basis. The FIR envelope check accepts neither filtered output nor 50 Ω
operation; it allows only current 1 MΩ bypass requests, with all four
explicitly at 20 MHz above 500 MSa/s and only one sampled input at 1 GSa/s.
The acquisition path calls neither the plan nor the envelope check. Its
HighRes and bypass writer runs the plan's loader and request order, one
profile for every input from the first pair phase. Host tests write the
plan's candidate traces through that writer onto a mock bus.

For a prepared post-fine offset in `(−dt, 0]` the plan also gives the
logical main fine-delay code of each wire lane on the native sample grid
(`NormalPlan::fine_codes`). The numerator is `7 dt + post_fine + residual`,
with the lane's board residual against the trigger source as the own
writer computes it. With the plan's final control enabled it adds
`fraction × dt − dt / 2`, using the first-pass fraction of the lane's
physical input: a 20 MHz input on the adjacent mean keeps fraction zero,
and on four lanes the inactive slot uses its own input's. In bypass,
including calibration bypass, neither term applies, whatever the inputs'
profiles or lane filter flags. The fraction keeps its binary32 value; the
numerator is evaluated exactly and rounded once to the nearest code, ties
away from zero, with no FIR sample shift and no export adjustment. A rate
without a whole period in fs, an offset outside the range and a code
outside the delay field are refused. In bypass the codes equal the own
writer's for two and four lanes and for one input at 1 GSa/s. For one
input at or below 500 MSa/s the writer still truncates, one code lower
from `−dt / 2` to just below zero; the plan reports that legacy code
separately. These are CPU codes only: the acquisition path does not use
them, and the delay they produce and the filtered lanes' alignment are
not verified on hardware (G-ACQ-68).

## 6. Measurements

The stock system computes its measurements on the processor, from the decoded read-out, not in the FPGA. It reads two
kinds of data for them:

- the **screen trace**: the compressed read-out the display uses (as on the DHO800/DHO900);
- the **record**: for one measurement mode it sets the wave range and TX information for up to one million points,
  requests a read-out of the memory and splits it by channel as in section 5 (assumed: the "full record" range of
  the measurements).

OOS's measurements already work this way on every board: `oos-dsp` computes them from frames in volts, the screen
gate from the displayed record and the full-record gate from the retained memory (docs/measurement-modules.md). Once
the MHO900 board delivers frames (`Board`, ui/src/board/mho), the whole measurement pipeline carries over unchanged.
What the board must deliver for it: the frames in volts with their sample interval, and the retained deep record for
the full-record gate.

## 7. Checking it on a unit

`tools/mho-check.py <scope-ip>` checks on an MHO900 under its stock system what can be seen without writing to the
hardware, and writes `mho-check-<model>-<date>.txt` to attach to the GitHub issue. It needs Python 3 and adb on the
PC, network adb and SCPI (port 5555) on the scope; like `tools/platform-probe.sh` it restarts adbd as root.

| check | what it looks at | expected |
|---|---|---|
| S1 to S3 | hardware code, `version.txt`, `/rigol/FPGA` | the image table of section 1, this unit's image present |
| S4 | GPIO0_A1, GPIO0_A2, GPIO1_A0, GPIO3_D0 | outputs at 1 (not the supplies on code 1), the probe detect an input |
| S5, S6 | modules and device nodes | the drivers and devices of section 1 and 2; the `/dev/spidev*` there recorded |
| S7, S8 | PCIe | `10ee:7024`, a BAR of 16 MiB |
| S9 | clock tables | 136 TI register words each (only counted, not copied) |
| S10, S11 | open devices, kernel log | recorded; the FPGA configured: its PCIe endpoint enumerates after the load (the DONE the driver logs when it requests the line comes before the load and is 0) |
| R1 to R4 | registers read once | the blocks answer; 0x3000 holds a finished bridge word (strobe 0, one ADC) |
| R5 to R9 | 0x4008 with CH1, CH1+2, CH1 to 4, CH1 to 3 | channel mask 0x1, 0x3, 0xf; roll and scan off at 1 us/div |
| R10 | 0x10e4 at 1k and 1M points | the record depth changes |
| R11 | 0x40b0/0x40b4 while running | the time stamp moves |
| R12 | 0x4008 at 200 ms/div | roll or scan bit set |
| R13 | 0x4004, 0x4034, 0x4100 in STOP | recorded |
| R14 | 0x2438 and 0x6110 with the mask test off, on and running | the mask block follows; unchanged is recorded (the test may need a mask, and the check makes none) |
| R15 | waveform preamble in WORD at 0.1 and 1 V/div | 7500 codes per division, centre 32768 |
| R16 | the settings again | each written back on its own (the memory depth as `10k`, `1M` ...: the number its query answers is refused), then read and compared with before |

Registers are read with the stock tool `/rigol/tools/pcie2dev`, always with exactly one address (it writes when it is
given two), and only at addresses the stock system uses itself: a read of an address the FPGA does not decode could
stop the processor. The settings it changes over SCPI are read first and set back at the end; `--no-scpi` leaves
them alone and skips R5 to R15. Not covered: the read-out stream itself, the interleave of the words and the ADC
bridge's writes in full (they would need the application stopped or writes to the hardware).

`tools/mho-check.py <scope-ip> --map` runs none of the checks but maps what section 8 leaves open about the front ends
and the sample path. It steps through about 55 settings with nothing connected to the inputs: the scale of CH1 from
1 mV/div to 10 V/div, its offset, coupling and bandwidth limit, each other channel on at two scales, the time base
from 2 ns/div to 1 ms/div with one, two and four channels, the bandwidth limit of each channel with all four on (one
channel per ADC lane), and the trigger level (`--fifty` adds each channel at 50 ohm at three scales). After each step
it records what changed against the step before:

- the FPGA's configuration registers that the stock system writes itself (analog gain and offset per ADC lane, the
  gain and offsets after the ADC, the AFE and probe offset DACs, sample rate, interpolation, delays, trigger levels,
  the PWM outputs), read back with `pcie2dev`;
- the GPIO lines of `/sys/kernel/debug/gpio`, among them the front ends' select lines;
- the words seen in the ADC bridge (0x3000) while the setting changed, about 120 reads: some of the ADC register
  writes the change makes, as written (with the stock system's mask applied);
- new lines of the kernel log.

The settings it changes are read first and set back one by one at the end, and compared again. The report,
`mho-map-<model>-<date>.txt`, ends with every register per step as a table. Each channel is switched on before its
own settings are written back: on an MHO98 the stock system did not take the scale of a channel that was off, and
CH2 to CH4 stayed at 10 mV/div.

`tools/mho-check.py <scope-ip> --afe` records what `--map` cannot see: the words the stock system sends to the front
ends (driver `spi2afe_gpio`: chip selects gpio 76, 66, 69, 68 for cs0 to cs3, clock 75, data out 74, data in 73) and
to the clock chip (3-wire bus: chip select 50, clock 49, data 51), and the select lines `a`, `b`, `c`. It switches on
the kernel's trace event `gpio_value`, filtered to these lines, records it around each setting, and switches it off
again with the trace settings as they were; tracefs lives in memory, nothing else is written. The words are decoded on
the PC: one frame per chip-select low, and what the driver reads. A front-end frame of 24 clocks is shown as channel,
register and data (the format of section 8); other frames show the data line at the rising and at the falling clock
edge. The steps are those of `--map`, an idle step first (what the stock system writes by itself), then the offset and
AC coupling of CH1 at 10 mV/div and 1 V/div, and every scale, the offset, coupling and bandwidth limit of CH2 to CH4
(`--fifty`: each channel at 50 ohm). CH1 stays on while CH2 to CH4 are stepped: it changes none of their words.
Each step lists the front-end registers that changed. It needs the event in the
kernel (4.4 has it when tracing is built in; the stock kernel mounts tracefs) and adb root. The report is
`mho-afe-<model>-<date>.txt`; it ends with the front-end registers per step as a table and the raw events.

`tools/mho-check.py <scope-ip> --snapshot` takes one setting of the stock system whole, for the first acquisition
under OOS. It switches each channel that is off on and off again: switching a channel on sends its set of
front-end words (25 frames, section 8), which it records with the trace event of `--afe`. The first channel that got
its set is the snapshot's channel: the owner connects the probe compensation output
to it, and the tool steps it through every scale (28 frames each), then sets it to 1 V/div (0.1 V/div when the signal
is under 1 V peak to peak, behind a 10:1 probe), 1 MOhm, DC, 200 us/div, edge trigger at the signal's mean, and lets
the stock system acquire. Then it reads the select lines, the FPGA's configuration registers (the offsets of section
3 the stock system uses in the SPU, TPU and SCU blocks, the generators' serial DAC link, the PWM words and 0x30000;
not the DNA),
the 128 registers of each ADC through the bridge of section 4, twice (a register counts when both reads are valid and
equal), and the stock system's measurements and trace of the signal as a reference. Everything is set back. The
report `mho-snapshot-<model>-<date>.txt` ends with a part for OOS, after the line `---- oos snapshot ----`:
`key value` lines (`format 1`, `model`, `hwcode`, `channel`, `scale`, `timebase`, `trigger-level`), `afe STEP REG
DATA` in the order the stock system sent them (`on` the whole set, `base`, `scale=V` per scale), `select LINE LEVEL`,
`fpga OFFSET VALUE` and `adc N REG DATA`, all hex, then `end`. The values in it are the unit's own (section 8); OOS
reads them from the file on the unit and ships none (ADR 0013).

`tools/mho-check.py <scope-ip> --capture-all` records the stock system's cold start of the acquisition board, then
takes the snapshot. It stops the stock scope program, unloads xdma and the PCIe host, loads the FPGA again with the
stock tool of the start script (`spi2fpga`, section 1) and the PCIe drivers with the stock script (`load_pcie.sh`), and
starts the program again, as at power-on. Meanwhile the trace event of `--afe` records the board's GPIO lines, and
`mho-poll` (a static program of OOS, pushed over adb) watches the ADC bridge word 0x3000, the link reset 0x2003c and
0x10120 from a read-only mapping. Each ADC transfer leaves its word in 0x3000 for at least 100 us (section 4); the
watcher reads it about once a microsecond, and its file says how fast it read (`loop_us`). It opens the device only
after `load_pcie.sh`, so it never holds it while the drivers are unloaded. At its start it writes a mark into the
kernel's trace buffer, which puts both records on one time line. With `--fpga-words` (mho-check 12) it also reads the acquisition block's set-up
words 0x1000 to 0x1020, 0x102c, 0x1034 and 0x105c on every pass (one pass then takes about 14 reads), and the report
lists their changes in time order with the ADC transfers, outside the part for OOS: which of these words the start
writes, in which order, around which ADC steps. A word written and written back between two reads does not show, and
a word whose read-back differs from what was written shows the read-back. The status words 0x1024, 0x1028 and 0x1030
are left out, because a read might clear what the start is about to read. The report `mho-capture-<model>-<date>.txt` ends,
after the line `---- oos capture ----`, with `format 1`, the steps in the order the stock program made them in the
recipe form of section 10 (`adc`, `adcread`, `afe`, `select`, `wr`, and `wait` for pauses over 2 ms), then `end`.
The ADC words are the ones the stock program wrote, its masks applied.

`tools/mho-settings.py <scope-ip>` (with `mho-check.py` next to it) records what the stock system sets per setting,
for OOS to set the same: at a fixed depth of 10 k points it steps over SCPI, for each channel alone, through the time
bases from 2 ns/div to 100 ms/div and through every scale at 200 us/div, then through the time bases with all four
channels on and every combination of channels at 1 us/div, and sets everything back. The first version (mho-dev-17)
left the depth to the scope: after 50 ms/div the stock system kept 1 M points, so its later settings were taken at
another depth than the first (an MHO934, issue #248). For each setting it records the scope's own report of it (channels, scales,
time base, sample rate, depth), the FPGA's configuration registers of the snapshot's list, the front-end words sent
while it changed and the select lines, and where the sampling changes (the time bases and the channel combinations)
the 128 registers of each ADC. The report `mho-settings-<model>-<date>.txt` ends, after `---- oos settings ----`,
with `format 1`, `model`, `hwcode`, then per setting `setting NAME`, its `scpi` lines, a `state` line, `fpga`, `adc`,
`afe` and `select` lines and `endsetting`, then `end`.

With `--extended` it records, after those settings, what a channel's vertical settings and several channels at once
need: for each channel alone at 200 us/div and 10 k points the offset from -4 to +4 divisions at 10 mV, 100 mV and
1 V/div (set to 0 V before each scale), the coupling (AC, GND, DC), the bandwidth limits 20M and 250M (a limit the
model lacks is answered with an SCPI error, which the report keeps) and, from mho-dev-68, 50 ohm at every scale: 1 Mohm
at the scale (`CHn_impedance=OMEG_at=S`), then the switch to 50 ohm (`CHn_impedance=FIFTy_at=S`), whose words OOS
lays over its setting of that scale (`vertical::fifty`; before, one switch at 100 mV/div, `CHn_impedance=FIFTy`); then every combination of two and
three channels at the time bases of `--quick`, the ADCs read at the first (at a time base between them, OOS takes
the nearest one's rate in a record as long as the screen: from mho-dev-69, after 2 ms/div with CH1 and CH4 took
1 ms/div's 10 ms record and filled half the screen, **seen on the unit**: an MHO934, mho-dev-68, issue #248;
**verified on the unit**: the same MHO934 with mho-dev-69 at 2 ms/div with every number of channels). Their names (`CHn_offset=V_at=S`,
`CHn_coupling=`, `CHn_bwlimit=`, `CHn_impedance=`, `combo=`) are none of the names OOS reads a time base or a scale
from, so time bases and scales read as without `--extended`; from mho-dev-31 on OOS takes the offset, coupling,
bandwidth limit and channel sets from them (section 11). Every `state` line then also holds `offset1..4`,
`coupling1..4`, `bwlimit1..4` and `imp1..4`.
Last, for each channel alone at 200 us/div with the edge trigger on it, it sets the trigger level to +2 divisions at
every scale (`CHn_trig=L_at=S`), at 100 mV/div once more with an offset of -2 divisions and once on the falling slope:
the TPU's level words of those settings give the gain the stock system converts a level with. On an MHO98 that gain
was not the read-out's 7500 codes per division but 6720 at 100 mV/div, 7253 at 1 V/div and 7477 at 10 mV/div, with
a hysteresis of 0.3 division at the same gain, and the level words the same for both slopes (only 0x201c changes);
**verified on the unit** (GitHub issue #4). `--trigger-only` takes only those steps; `--fifty-only` only the 50 ohm
steps, into `mho-fifty-<model>-<date>.txt`, which OOS reads as `/oos/mho-fifty.txt` next to an earlier recording
(its 50 ohm settings join those of `/oos/mho-settings.txt`).

**Verified on the unit** (an MHO934, `--fifty-only` under mho-dev-68, issue #248): at 50 ohm the stock system takes
1 V/div at most. Asked for 2, 5 and 10 V/div it set 1 V/div (the `state` line after each reads `scale1=1`), so the
50 ohm settings named `at=2`, `at=5` and `at=10` are 1 V/div's again. **Seen on the unit** (the same MHO934,
mho-dev-68 with that recording): from 1 mV/div to 1 V/div the trace read a 50 ohm generator's amplitude as the stock
system did. Above 1 V/div mho-dev-68 found no 50 ohm setting and left the input
at 1 Mohm, where a 50 ohm source reads double; from mho-dev-69 OOS takes 1 V/div at most at 50 ohm, as the stock
system (`Board::dc50_max_scale`). **Verified on the unit** (the same MHO934, mho-dev-69): at 50 ohm the scale goes no
further than 1 V/div, and a channel above it switched to 50 ohm goes to 1 V/div.

`tools/mho-check.py <scope-ip> --afe-init` records the front ends' set-up at the start of the stock scope program:
it switches on the trace event of `--afe` (a 16 MiB buffer in memory), restarts the program (`am force-stop`;
Android's launcher starts it again, else `monkey` does), records for about half a minute, and sets the trace back.
The report `mho-afe-init-<model>-<date>.txt` lists the frames of every channel and the select lines' changes in
order and ends, after the line `---- oos afe init ----`, with a part for OOS: `format 1`, `afe CH REG DATA` and
`select NAME LEVEL` in the order they happened, then `end`.

## 8. Seen on units (stock system 00.01.00, hardware code 3)

From `mho-check.py` on an MHO954 (twice) and an MHO98 and `--map` on an MHO98 and the MHO954 (issue #4),
`mho-check.py`, `--map` (twice) and `--afe` with `--fifty` on an MHO934 (issue #248), `--afe` on the MHO954 and on
two MHO98 of different owners (issue #4), and `--map` and `--afe` with 50 ohm on a third MHO98 (issue #491);
**verified on the unit** means read on these units under the stock system,
nothing of it driven by OOS:

- The MHO934 is the same board: its platform probe is the MHO954's but for the licence files, all 25 checks as
  assumed (with `/dev/spidev2.0` and `/dev/spidev5.0`, and the mask block as on the MHO954), and its `--map` changes
  the same registers at the same steps as the MHO98's. Only calibrated values differ (lane gain and offset, 0x1058,
  the trigger level words) and bits that also change at steps that do not touch them (0x4008, bit 4 of 0x1004). The
  platform probe of the second MHO98 shows the same board again.
- All 25 checks of the MHO954 as assumed, with the spidevs `/dev/spidev2.0` and `/dev/spidev5.0`, also as root. The
  MHO98's three differences were the check's own (S6, S11) or are explained by the mask block below (R14).
- Mask block: 0x6110 is 0x00100000 while the mask test runs, 0 when it is off or on and stopped; 0x2438 stays 0
  (verified on the unit, MHO954, twice).
- The analog gain and offset words 0x14c8 to 0x14f4 belong to the four ADC **lanes**, not to the channels: with CH1
  alone all four hold CH1's values, with two channels lanes 1 and 3 hold CH1's and lanes 2 and 4 the other's, with four
  channels each its own (verified on the unit). With GND coupling the lane's gain is 0 and its offset 0x8000.
- AC coupling changes nothing `--map` reads; the offset changes no register but the trigger level words, and moves
  the data line of the front ends' bus (verified on the unit). Both are set over that bus: one word each, in
  registers 0x07 and 0x28 of the channel's front end (verified on the unit, `--afe`, below).
- Bandwidth limit 20 MHz: one bit per ADC lane in 0x1004 and in 0x1014, bit 20 + lane. With all four channels on,
  CH1's limit sets bit 20, CH2's bit 21, CH3's bit 22, CH4's bit 23 (0x1004 0x04004a50 to 0x04104a50 ... 0x04804a50);
  with CH1 alone, which is on all four lanes, bits 23:20 go to 0xf (verified on the unit, MHO934; CH1 alone also
  MHO98). The limit also changes that lane's analog offset word by a few codes.
- The scope has no 500 uV/div step: it takes `:CHANnel<n>:SCALe 0.0005` as 1 mV/div, sends the same front-end words
  and sets the same lane gain on every channel of four units, and the MHO934's menu ends at 1 mV/div (verified on the
  unit). `mho-check.py` steps from 1 mV/div since version 5.
- Select lines: each channel has a group of three, `a`, `b` and `c` (names of the stock driver): CH1 149, 152, 153;
  CH2 129, 130, 131; CH3 125, 126, 127; CH4 122, 123, 124. At 1 MOhm `c` is high at 0.1 and 0.2 V/div and `a` at 5
  and 10 V/div, both low between; at 50 ohm `c` stays low and `a` is high at 1 V/div. `b` changed in no step. The
  same on every channel of four units (verified on the unit).
- Sample rate: one channel 4 GSa/s from 2 to 100 ns/div, with interpolation at 2 and 10 ns/div (0x1154, 0x115c,
  0x1168), 1 GSa/s at 1 us/div; 0x10d0 is 0x8001, 0x8002, 0x8004 or 0x8008 at the higher rates and 0 below them,
  where 0x10d8 divides 250 MSa/s (5, 25, 250 give 50, 10, 1 MSa/s). The segment size 0x10e0 is 0x200, 0x400 and
  0x800 with one, two and three or four channels (verified on the unit).
- The front ends' bus (`--afe`: MHO934, MHO954, two MHO98):
  - A write frame is 24 bits, MSB first: the driver sets the data line, then the clock low and high, so a bit is
    valid at the rising edge. Register address in bits 23:16, data in bits 15:0. The clock rests low (SPI mode 0): it
    is low when the chip select falls and goes low once more after each byte, and each half period is about 7 us (raw
    events of a scale change, an MHO98, `--afe`). That is the bus of the DHO800/DHO900 (`dho::afe::GpioAfe`). OOS
    drove it with the clock resting high and without pauses up to mho-dev-14, and no front end took a word: every
    register and the status read 0x0000ff (two MHO98, mho-dev-13, issues #4 and #491).
  - A read frame is 32 clocks: the driver sends 0x80 (assumed: bit 7 read, register 0) and 24 bits come back on the
    data-in line. The register's value is the first 16 of them, high byte first; the stock system takes those two
    bytes and leaves the third, which is not data. It reads twice, 2 ms apart, every few hundred ms while a channel is
    at 50 ohm, and once more when it goes back to 1 MOhm; nowhere else. The frames read 0x0c40ff at 50 ohm and
    0x0440ff after (MHO934, every channel; the same on every channel of the third MHO98): register 0 is 0x0c40, then
    0x0440. Assumed: bit 11 of the value is a state of the 50 ohm path; what the stock system reads it for is not
    known. Bits 6 and 10 (0x0440) are set already while the stock system reads a front end's efuse through register
    0 at its start, before the front end is set up: they show no set-up. OOS reads the 16 bits and only reports
    them.
  - Chip select per channel: CH1 cs3 (gpio 68), CH2 cs2 (gpio 69), CH3 cs1 (gpio 66), CH4 cs0 (gpio 76).
  - A scale change sends 28 frames in a fixed order (some registers two or three times), the offset one frame
    (0x28), AC or DC coupling one (0x07), the bandwidth limit the scale's 28 frames with 0x2e and 0x28 changed. A
    channel switched on gets 25 frames: 0x2f, 0x2c, 0x2d, 0x23, 0x29, 0x2a, 0x07, 0x2e, 0x2b, 0x35, 0x27, 0x06, 0x24,
    0x25, 0x28, some of them twice or three times (MHO934, `--snapshot`, every channel switched on after a power-on,
    three runs; the 53 frames `--afe` saw at its step "on, 1 V/div" were these and the scale's 28). 0x20 and 0x21 come
    with the scale; 0x22, 0x26 and 0x36 with neither. GND coupling, the time base, the trigger level and switching a
    channel off send nothing, and nothing is sent while the scope runs untouched.
    No frame went over the clock chip's bus in any step.
  - 50 ohm (MHO934 and the third MHO98, every channel): about 70 frames, among them a run of writes to 0x2c and 0x2d
    with the values stepping (assumed: a trim of the 50 ohm path), then 0x07 with bit 13 set (0xe440 at 10 mV/div,
    0xa440 at 1 V/div), 0x29 range 3, 0x2a bits 15:14 set, bit 12 of 0x23 cleared and an own offset zero in 0x28. Back
    at 1 MOhm the scale's words return, but 0x2c and 0x2d keep a changed value, the unit's own per channel (0xcd5d and
    0xc100 on CH1 of the MHO934, 0xcd5d and 0xc200 on the MHO98's; 0xcc0c and 0xc000 before on every unit), and the
    full-bandwidth word of 0x2e comes back as 0x1fcc instead of 0x1fcb (every channel of both units).

  **Which values are the unit's own.** The MHO934 sent the same words in two runs two days apart, with two exceptions:
  the offset zero in 0x28 moved by up to 12 codes, and 0x2e (below). The five units send the same registers at the same
  steps, but most values differ from unit to unit, also between the three MHO98. So they are not the model's but the
  unit's: its calibration (assumed). The same on every unit: 0x07, 0x2a (but at 5 V/div), 0x22, 0x2b, 0x2c and 0x2d (at
  1 MOhm, before 50 ohm), the range field of 0x29 and which bits switch at which scale. The unit's own: 0x06, 0x21, the
  low byte of 0x23, 0x24 to 0x27, the zero of 0x28, bits 15:10 of 0x29, 0x2f and 0x35, and at some scales bits of 0x20,
  bits 7:6 of 0x29 and bits 15:14 of 0x2e. Candidates for where the stock system takes them from are the unit's files
  `cal_afe_zero.hex`, `cal_afe_bandwidth.hex` and `cal_vertical.hex` under `/rigol/data`; `cal_afe_bandwidth.hex` and a
  `cal_tmp_hex.log` are written again at every start (their time is the start's on a second MHO98). OOS cannot ship such
  values (ADR 0013); a port reads them from the unit or measures them.

  The registers and what changed them (CH1's values of the MHO934; the other channels and units change the same
  registers at the same steps):

  | register | changes with | seen |
  |---|---|---|
  | 0x07 | coupling, scale, 50 ohm | bit 15 DC (cleared for AC); bit 14 set from 1 mV/div to 50 mV/div: 0xc440 there, 0x8440 from 0.1 V/div; bit 13 50 ohm. The same on every unit |
  | 0x28 | offset, scale, bandwidth limit, 50 ohm | the offset DAC, about 0x8000 at 0 V with the unit's own zero per scale and channel; +0.3 V at 0.1 V/div is +471 codes on all four channels, +2 V at 1 V/div +2062, +0.05 V at 10 mV/div -981 |
  | 0x29 | scale, 50 ohm | bits 9:8 the range: 0 from 1 to 5 mV/div, 1 from 10 to 50 mV/div, 2 from 0.1 V/div, 3 at 50 ohm; bits 7:6 are 10 or 01 by scale (mostly the same on every unit); bits 15:10 the unit's own per channel |
  | 0x2a | scale, 50 ohm | bits 15:12: 0 at 1 to 2 mV/div and 10 to 20 mV/div, 1 at 5 and 50 mV/div, 3 from 0.1 to 1 V/div and at 10 V/div, 0xb at 2 V/div; bits 15:14 set at 50 ohm. The same on every unit, but at 5 V/div: 2 or 3 per channel and unit (3 on CH2 and CH4 of the MHO934 and MHO954, on CH3 and CH4 of the third MHO98, 2 elsewhere) |
  | 0x2e | scale, bandwidth limit, 50 ohm | full bandwidth: bits 13:0 0x1fcb (MHO954, the three MHO98, the MHO934 since a change of its licences), 0x1dc9 on the MHO934 before; bit 11 cleared at 5 V/div; bits 15:14 01 or 10 at some scales, per unit; 0x1fcc after a channel was at 50 ohm (MHO934, third MHO98). 20 MHz limit 0x1905 on every channel of every unit |
  | 0x20, 0x21 | scale, with the select lines | 0xa038/0x03f3 at 0.1 and 0.2 V/div (`c` high), 0xa04c/0x0073 from 0.5 to 2 V/div, 0xa07e/0x06f3 at 5 and 10 V/div (`a` high; 0xa06e or 0xa05e on the other channels); 0x21 and some bits of 0x20 the unit's own |
  | 0x23 | scale, 50 ohm | bits 15:8 0x2c up to 50 mV/div, 0x14 from 0.1 V/div (bit 10 differs per unit), bit 12 cleared at 50 ohm; the low byte the unit's own |
  | 0x06, 0x27 | scale | one value per range and channel, the unit's own (0x06 of CH1: 0x1e, 0x2e, 0x0c) |
  | 0x2c, 0x2d, 0x36 | 50 ohm | 0x2c 0xcc0c and 0x2d 0xc000 on every unit until a channel was at 50 ohm; 0x36 written only then |
  | 0x22, 0x24 to 0x26, 0x2b, 0x2f, 0x35 | nothing in these steps | 0x22 0, 0x2b 0x4c5f on every unit; the others the unit's own |

  So the front end has three ranges at 1 MOhm, switched at 10 mV/div and 0.1 V/div, and a fourth at 50 ohm; the
  select lines switch at 0.1 and 0.5 V/div (`c`) and at 5 V/div (`a`).

  Assumed from the MHO934: the full-bandwidth bits 9 and 1 of 0x2e follow the licensed bandwidth. Between the two runs
  its owner installed every licence of the model, the bandwidth upgrade among them (reported in issue #248), and since
  then the MHO934 sends the MHO954's and MHO98's value. Which of the upgraded bandwidths 0x1fcb stands for (500 MHz or
  more) is open: the MHO954's licences are not known.
- 0x4008 changes between two values while nothing is changed (0x08805181 and 0xc880b1a1 at 1 us/div): it holds state
  bits besides the channel mask, so `--map` lists it at steps that do not touch it.

### 8.1 The front ends' overload inputs

Four GPIO inputs, GPIO4_D2 to GPIO4_D5 (gpio 154 to 157, offsets 26 to 29 of GPIO4), one per channel: OOS's device
tree names them `afe_overload_ch4`, `afe_overload_ch3`, `afe_overload_ch2` and `afe_overload_ch1` in that order
(`acq::afe::OVERLOAD`). **Assumed**: the channel of each line is the one the stock software associates with it (the
front-end overload inputs of section 1, step 11); the mapping is not verified electrically, no unit has had a line read
while one input was driven into overload. The stock software asks for the lines to be sampled every 100 us and reacts
to a fall from high to low.

Not known: a line's level while its input is at 1 MOhm and not overloaded, the delay from an overload at the input to
the line's fall, whether the 100 us are met, and whether any level shows that an input is safe. So no level of these
lines is taken as protection or as a proof of safety, and no deadline is derived from the 100 us. OOS only reads them,
and only in a developer's observation ([docs/mho.md](../mho.md#observing-the-overload-inputs-developers-opt-in)).

## 9. Open at the bench

- the LMK04826 settings (what each register of the unit's table sets) and the ADC register set and masks (sections 1
  and 4);
- the generators' serial DAC link: what its words set and how to see that it is up;
- the front ends: what the registers of section 8 mean bit by bit; how the unit's own values follow from its
  calibration files (or, failing that, a table of them per unit taken under the stock system with `--afe`); what the
  50 ohm trim of 0x2c and 0x2d does and what the read of register 0 reports; which bandwidth 0x2e's full-bandwidth value stands for;
- whether the run and read-out sequences of acquisition-start.md work unchanged with the new words of section 3 left
  at their power-on values.

## 10. The first acquisition from a snapshot

**Not yet verified on hardware** (ADR 0084). `oos-fpgad mho-start` starts the board from the unit's own snapshot of
the stock system (section 7) and arms one acquisition. The order is assumed from the stock cold start (sections 1
and 4); a step that does not read back as written does not stop the run, it is reported.

1. The bring-up of docs/mho.md: supplies, clock table, FPGA image, PCIe; then the FPGA's clock meter (section 4). A
   meter that never latched or does not read the MHO900's count ends the run with `RESULT: the clock meter: ...;
   nothing set or armed` (exit 1): no step below, no recipe and no diagnostic runs.
2. The ADCs: every register of the snapshot that read valid and the same twice, ADC 0 then ADC 1, in address order,
   written through the bridge (section 4) with the data as read. The stock system's masks are already in that data:
   it is what the ADC holds.
3. Nothing of the generators': their serial DAC link (0x20004 to 0x20818), 0x10120 and 0x2003c are left to their
   own start (section 12.5). Up to mho-dev-70 this step wrote 0x2003c = 1, 5 ms, 0, the snapshot's words of the
   block and 0x10120 with bit 0 set for 50 ms (the phase `link`; a recipe naming it is refused now).
4. The FPGA's configuration: the snapshot's words in address order, the SCU's mode word 0x4008 last; the zoom words
   0x14f8 to 0x1514 are each slot's main gain and offset, not the snapshot's read-back of them (section 12.3). Left
   out: the status and read-back words (0x11e8, 0x1208, 0x120c, 0x1210, 0x1438, 0x401c, 0x4030, 0x4034, 0x40b0, 0x40b4,
   0x40c0, 0x40c4, 0x4100) and the words the arm writes itself (0x1000, 0x4004, 0x400c, 0x4010 to 0x4018, 0x4080).
   The control words 0x4004, 0x400c, 0x1000 and 0x4080 read back with state bits: an MHO934 and an MHO98 read
   different values in the same setting, and 0x4080 with its done bit set (verified on the unit, `--snapshot`,
   issues #248 and #491). So the arm starts them from the DHO800/DHO900's stock values (assumed: the same bits), and
   of 0x4008 takes only the channel mask (bits 3:0) and bit 27, which every MHO900 read had set. The configuration
   reads back as set: the record depth 0x10e4 10000 points and the TX length 0x11f0 the same at 200 us/div, 0x10d8 50
   (250 MSa/s / 50 = 5 MSa/s, 10000 points in 2 ms), 0x4050 and 0x4054 5000 each, and 0x1004, 0x1010 and 0x4020 the
   same on both units.
5. The front ends' set-up of the stock program's start, when the unit's file of `mho-check.py --afe-init` is there
   (`/oos/mho-afe-init.txt`): every channel's frames and the select lines' changes in the order the stock program
   made them when it started. Then the front end of the snapshot's channel: the set of its switch-on, then the words
   of its scale, in the order the stock
   system sent them (section 8); then the twelve select lines at the levels the snapshot read.
6. A read-back of steps 2 and 4: how many words and registers read as in the snapshot, and the first that do not
   (the generators' words and the zoom words left out: this start does not write the first, and the second do not
   read back what was written).
   A write-only register or a status bit may read otherwise and be right.
7. One acquisition with the sequences of the DHO800/DHO900 (acquisition-start.md, record-play.md): the status
   cleared, the arm, up to 2 s for 0x4080 bit 30, the play side's pass-through, the play-last read-out of 4000
   points around the record's middle, then one read of the stream. The FSM's channel mask is the snapshot's (bits
   3:0 of 0x4008). Up to three tries.

8. Diagnostics, each variant with one acquisition read and reported: the front ends' register 0 on all four
   channels (0x80 out, the 16 bits of the value in, section 8; the stock system reads 0x0440 at 1 MOhm, which shows
   no set-up: the word is reported only), and the snapshot
   channel's registers read the same way with 0x80 | register (assumed: the stock system reads register 0 only); the FSM channel
   masks 0x1, 0x2, 0x4, 0x8 and 0xf (all four split into the words 4i+k); 0x1004 written again; and the ADC registers
   that did not read back written once more and read at once. A variant that holds the square wave ends the run with
   `RESULT: IT MEASURES in a diagnostic variant`.

**Seen on the unit** (hp197's MHO98, mho-dev-11, issue #4): every step ran, the first acquisition completed (forced
by the auto trigger after 100 ms) and its 4000 words were read: a flat line at -9 mV whose words step by 18 codes,
real samples of an input without the signal. 237 of 261 FPGA words and 93 and 109 of the ADCs' registers read back
as in the snapshot; in each eight-register block of the ADCs' lanes bit 6 of the seventh register did not (0x0044
read 0x0004), nor bit 15 of 0x0a; 0x1004 read 0x04004084 for 0x04004a84 written.

**Seen on two units** (hp197's and skluehspies' MHO98, mho-dev-12, issues #4 and #491): every channel mask and all
four lanes held flat lines of real samples, and the front ends' register 0 read 0x0000 on all four channels (the
frame 0x0000ff), where the stock system reads 0x0440: the bus answers, but bits 10 and 6 are not set, also on the
channel that got its 53 frames. This was taken then as a sign that the front ends miss the set-up the stock system
gives them at its start (registers 0x22, 0x26 and 0x36 were in none of the recorded steps), and `mho-check.py
--afe-init` records that set-up (section 7). It is no such sign: the stock system reads both bits set already before
its set-up (section 8). Why OOS read them clear is not known.

**Recipes.** With the capture (`/oos/mho-capture.txt`) or a recipe (`/oos/mho-recipe.txt`) on the unit,
`mho-start` runs a recipe after the bring-up instead of the steps above: one line per item, the steps in the form
`wr OFFSET VALUE`, `wait MS`, `adc N REG DATA`, `adcread N REG`, `afe CH REG DATA`, `select NAME LEVEL`, and
`plan PHASE` (a phase of the snapshot's start), `capture` (the capture's steps), `adc-sync` (every ADC register
that reads otherwise than in the snapshot written with the snapshot's value), `acquire [MASK]` (one acquisition,
reported), `status` (the front ends' register 0, reported only), `afe-power-cycle` and `label TEXT`
(hal/src/mho/recipe.rs lists them). Without a recipe but with a capture it runs the capture, then the snapshot's
configuration and channel, `adc-sync`, and one acquisition.

**Verified on the unit** (hp197's MHO98, mho-dev-15, issue #4, 2026-11-22): with the front ends on the bus of
section 8, the capture of the stock cold start, the snapshot's link, configuration and CH2 front end, and then the
ADC registers brought to the snapshot's values, the acquisition held the probe compensation signal: 0.000 V and
0.312 V, mean 0.156 V, as the stock system measured it (0 to 0.32 V, mean 0.156 V). All four front ends' register 0
read 0x0440 as under the stock system (which shows no set-up, section 8), and the input relays clicked. Without the ADC step the frame was flat: the cold
start leaves the ADCs' input selection 0x54/0x55 (0x9460/0x0004 against the snapshot's 0x1803/0x0005) and the lanes'
trims (0x04, 0x05, 0x14, 0x15 ... of each eight-register block) as the program's start had them. The read-back and the diagnostics follow either way. A recipe
changes what is tried without a new build.

The verdict: the words decoded at the snapshot's scale (section 5) hold a square wave when two levels at least half a
division apart each hold a tenth of the points or more, within the screen. `oos-mho-live` then shows the frames on the
screen with oos-ui's live source (`--fpga-live --snapshot FILE`), one acquisition after the other.

## 11. The board set from the unit's recorded settings

**Not yet verified on hardware.** With the unit's recording of `tools/mho-settings.py` on the scope
(`/oos/mho-settings.txt`), the MHO900's acquisition thread of oos-ui (`oos-ui --hw`, started by `oos-mho-live`) sets
the board from the screen's keys, one channel at a time: the first channel on, its scale at the BNC and the time base
go to the nearest recorded step of each (by ratio), and the state is made from two recorded settings
(`hal/src/mho/settings.rs`):

- the channel's setting at that time base (`CHn tdiv=T`, at 1 V/div): its FPGA words, but for the words of section
  10 left out, the SCU's mode word (the arm writes it) and the words that hold live values (0x1024, 0x1028, 0x1030,
  0x1044, 0x1048, 0x1438, 0x40b8, 0x40d0, which read differently from one setting to the next with nothing changed);
- the scale: the bits its setting (`CHn scale=V`, at 200 us/div) changes against the channel at 1 V/div
  (`CHn scale=1`), laid over each word by exclusive or;
- the ADCs' registers of the channel's first time base, written where they read otherwise (their input selection,
  0x54/0x55, follows the channel; they do not change with the time base: an MHO934's recording, issue #248);
- the front end: the channel's switch-on set, then the scale's words, and the scale's select lines.

The front end and its select lines get the whole sequence only the first time a channel is set. After that a new
setting sends, for each register, its last word where the register holds another value, and sets only the select
lines whose level changes. Up to mho-dev-59 the input relays clicked at each change of offset or time base (**seen
on the unit**: an MHO934, mho-dev-58, issue #248); the switch-on set sent again at every setting is **assumed** to be
the cause, and that the front end keeps its registers between settings (not yet verified on hardware). A file
`/oos/mho-afe-every-word` sends the whole sequence at every setting again, as before.

The sample interval is the reciprocal of the sample rate the stock system reported, the trigger at the pre-trigger
count 0x4050, the points read the record's depth (at most 100 000, from the record's middle). The first two
acquisitions after a change are dropped while the board settles. From mho-dev-58 on the horizontal position moves the
trigger in the record as on the DHO800/DHO900 (trigger.md section 4): 0x4050 is the recorded setting's count less the
position's points (s times the sample rate; positive shows more after the trigger), within the record, and 0x4054 the
rest; at position 0 the recorded words stay. Before that the record kept the trigger in its middle and the screen
moved it sideways, leaving part of the screen empty (an MHO934, mho-dev-57, issue #248). **Seen on the unit** (an
MHO934, mho-dev-58, issue #248): the position set after the time base left the record centred at 1 ms, 5 ms and
100 us/div, because only a new time base, channel set, depth or peak detect wrote the words. From mho-dev-59 a change of
the position alone writes 0x4050 and 0x4054, between the two pulses of the pre-processing reset as with a whole
setting, and drops the next two acquisitions. **Seen on the unit** (an MHO934, mho-dev-60, issue #248): within the
record the screen stayed filled and the board triggered; a position past the record's end (no points before or none
after the trigger) left it waiting for a trigger that never came, also for a while after the position came back. From
mho-dev-61 at least a hundredth of the record stays before and after the trigger (on the DHO800/DHO900 at least one
point after it, trigger.md section 4); **assumed** to be enough. **Seen on the unit** (an MHO98, mho-dev-62, issue
#491): at -1.6 ms the board triggered at every time base, but from 100 us/div on the screen stayed empty: the record
at the recorded depth spans about the screen's ten divisions (125 000 points at 125 MSa/s, 1 ms), so with the trigger
kept inside it cannot reach a screen further away than half of it. From mho-dev-63, with depth Auto, a position
further than four divisions from the trigger takes a record of the screen's ten divisions doubled until it spans twice
the position and two divisions (the DHO800/DHO900's `delay_depth`), at the recorded setting's rate as a fixed depth
takes it (at most 1 M points, the rate lower beyond). Its depth changes only at a doubling, so turning the knob sets
the board again at a few places only. **Seen on the unit** (an MHO98, mho-dev-63, issue #491): with depth Auto the
deeper record filled the screen at -1.6 ms, at the recorded Auto setting's rate (its records hold 10 000 points: 40 000
points at 10 MSa/s for 100 us/div); a fixed depth stays as set. At +1.6 ms, at 200 and 100 us/div (2 000 of 20 000 and
4 000 of 40 000 points before the trigger) the board triggered, but in every frame the edge lay far from the trigger
point and the frame was dropped; at 500 and 20 us/div, and with a fixed 100k at 200 us/div, the same position worked.
**Seen on the unit** (an MHO98, mho-dev-64, issue #491, a 1 kHz square wave): in the dropped frames the nearest edge
lay 1 383 points before the trigger point at 20 000 points (5 MSa/s) and 2 767 at 40 000 (10 MSa/s), in every frame.
That is where the signal stands when the first points of the record hold data 16 384 and 32 768 points later: the
segment 0x10e0 (0x200 and 0x400, a quarter of the DHO800/DHO900's) held fewer points than the record, which became a
ring of the segment's points. The stock system's 0x200 at 10 000 points and 0x8000 at 1 000 000 fit a segment in
units of 32 points; from mho-dev-65 it is the power of two of those units that holds the depth and 384 points more
(`settings::segment`; 0x400 at 20 000 points, 0x1000 at 80 000 and 100 000). The same short segment cut the left
part of the 4 GSa/s records of `plan_fast` from 20 000 to 160 000 points (500 ns/div to 5 us/div); **assumed** to
be fixed with it. **Seen on the unit** (the same MHO98, mho-dev-65): with depth Auto the screen filled at +1 ms at
200 us/div, +3 ms at 100 us/div (80 000 points) and -1.6 ms, the edge at the trigger point; generator 1's 100 kHz
square at 1 us/div ran across the whole screen without a jump. At 1, 2 and 5 us/div about half the frames had the
square's falling edge at the trigger point and were dropped: the frames on the other slope with generator 1's square
described below, not the segment. **Seen on the unit** (JimmyPedersen's MHO934, mho-dev-65, issue #248, a video): the
position turned to both sides kept the trace on the screen. The words are **assumed** to mean on the MHO900 what
they mean on the DHO800/DHO900. Frames are volts at the probe tip (the screen's probe ratio).

**Seen on the unit** (hp197's MHO98, mho-dev-21, issue #4): the keys set the board on CH1 (the snapshot was CH2):
every scale from 1 mV/div to 5 V/div showed the probe compensation signal at the same 0 to 0.3 V, and the time bases
from 2 us/div to 10 ms/div at the recorded sample rates. From 1 us/div on (1 GSa/s and above) the read-out was a flat
line. The read-out's pass-through of the DHO800/DHO900 cleared the upper bits of 0x1154 that the stock system sets
(0x4c3); from mho-dev-22 on the MHO900's pass-through keeps them (`snapshot::passthrough_keeping`). That did not help:
on skluehspies' MHO98 (mho-dev-22, issue #491) the read-out from 1 GSa/s on was still a flat line at exactly 0 V
(0 V peak to peak). Besides the rate code 0x10d0 (0x8004 against 0x8008) the stock system's settings of 1 us/div and
2 us/div differ in 0x1128 (0xc0010006 against 0xc0010007) and in the SPU's filter word 0x1098 (0 against 1): from
1 GSa/s on the stock system runs the digital filter (adc-mode.md section 4.2), with coefficients its start loads
through 0x109c and OOS does not. From mho-dev-23 on the plan keeps the filter bypassed at every rate
(`settings::FILTER`, bits 1:0 = 1). **Assumed** that the unloaded filter is why the read-out was flat.

**Seen on the unit** (skluehspies' MHO98, mho-dev-22, issue #491): the keys set scale and time base up to 500 MSa/s;
at 2 us/div the falling edge of the probe compensation signal is there, but at a different place in each frame. The
recorded level words are the stock level, 0 V, the low level of that signal, so the trigger fires on noise. 0x4034 bit
6 was set at the end of every acquisition (0x4c0031e0), so it does not tell the trigger from the auto trigger's
timeout. From mho-dev-23 on the acquisition thread sets the edge trigger on the channel measured at the screen's level
and slope with the DHO800/DHO900's sequence (`tpu::edge`; **assumed** the same TPU: the stock 0x201c is the DHO's
0x00aa4100, an edge on CH1, and the level words have its layout), and the screen's log lists the status words of every
50 acquisitions. `mho-start` counts a square with one level at the end of the range as the square wave, clipped.

**Seen on the unit** (skluehspies' MHO98, mho-dev-23, issue #491): from 1 GSa/s on the read-out holds the signal (1,
2 and 4 GSa/s, 0 to 0.3 V), so the filter was it. The board's trigger fires: with the level above the signal the
acquisitions ended with status 0x4c0031a0, with the level on the signal 0x4c0031e0, so 0x4034 bit 6 is "triggered" as
on the DHO800/DHO900. At 200 us/div and 20 ms/div the edge of the set slope, rising or falling, is at the trigger
point; at 200 us/div the record sometimes lacks its first part (the trigger came before the samples before it were
recorded). From 500 MSa/s on the edge is mostly not at the trigger point and the frames show the signal's high or low
level; where an edge was in a frame, it was not always the set slope's. Not yet known: where the trigger lies in the
record at those rates. The stock system's read-out window ends 0x2d1 points past its length (0x1100 = 10 721 for
10 000 points; the DHO800/DHO900's 0x248). From mho-dev-24 on the screen's log reports, every 50 frames, how far the
edge of the set slope and level nearest the trigger point lies from it, and the screen puts its trigger point on
that edge (a software trigger on the board's frames until the offset is known).

**Seen on the unit** (skluehspies' MHO98, mho-dev-24, issue #491): at 4 GSa/s (100 and 200 ns/div) the edge was
within 2 samples of the trigger point in every frame, for minutes. At every rate below (2 GSa/s down to 5 MSa/s, with
0x10d0 = 0x8002 to 0x8008 or the second divider) it lay anywhere in the record, and from 500 MSa/s to 2 GSa/s mostly
outside it. So the board's trigger and the record meet at the ADCs' own rate only; what the stock system sets besides
for the slower rates is not known. From mho-dev-25 on a setting below 4 GSa/s by a whole ratio k of at most 100
(20 us/div and faster) is recorded at 4 GSa/s with the channel's 4 GSa/s setting, k times as deep (0x10e4, the points
before and after the trigger 0x4050/0x4054, the segment 0x10e0), and every k-th point makes the frame
(`settings::plan_fast`). The segment size counts 32 points (`settings::segment`, the horizontal position above): that
gives the stock system's 0x200 at 10 000 points and 0x8000 at 1 000 000 (assumed between them). Slower settings keep their own rate and
the screen's software trigger.

**Seen on the unit** (skluehspies' MHO98, mho-dev-24 again, issue #491): started at 200 us/div and taken step by step
to 100 ns/div, the edge lay at the trigger point (median 1 to 2 samples) at every rate, 5 MSa/s to 4 GSa/s, with a
few frames off. In the first run, started at 100 ns/div (4 GSa/s) and taken slower, it lay anywhere below 4 GSa/s.
So the slower rates meet the trigger until the board has run at 4 GSa/s. The DHO800/DHO900's horizontal set-up
pulses the pre-processing reset (0x1000 bit 5, horizontal-config.md section 4.1, steps 13 and 14), which the plans
leave out with the rest of 0x1000. From mho-dev-26 on the acquisition thread pulses it before and after the words of
every plan (**assumed** to be what resyncs them); with a file `/oos/mho-native` every time base records at its own
rate instead of at 4 GSa/s, to compare the two.

**Seen on the unit** (skluehspies' MHO98, mho-dev-26, issue #491), both runs started at 100 ns/div (4 GSa/s) and taken
slower to 200 us/div: with every time base at its own rate the edge lay at the trigger point (median 1 to 2 samples)
at every rate, so the pre-processing reset resyncs them after 4 GSa/s. Recorded at 4 GSa/s and thinned, only about
half the frames held an edge, and 200 us/div afterwards lay anywhere again. Every acquisition ended triggered (0x4034
bit 6). At its own rate the share of frames with the set slope's edge was 90 to 100 % at 100 ns/div, 500 ns/div and
200 us/div, 60 to 80 % from 1 us/div to 20 us/div. From mho-dev-27 on each time base records at its own rate (the 4
GSa/s recording with a file `/oos/mho-fast`), and the screen's log counts the frames without the set slope's edge that
have the other slope's at the trigger point (an earlier picture at 1 us/div showed a falling edge there with the slope
set to rising).

**Seen on the unit** (skluehspies' MHO98, mho-dev-27, issue #491), started at 100 ns/div and taken slower: 100 and
200 ns/div held the edge at the trigger point in every frame, but from 500 ns/div on it lay anywhere again, as in the
first mho-dev-24 run, although the code path was mho-dev-26's that held it. So the pre-processing reset does not
resync them every time. No frame had the other slope's edge at the trigger point. The SPU control word 0x1000 reads
0x88 after the FPGA is loaded, and in all 202 recorded settings of that unit with bit 7 set (0x0578xa80 to 0x0586xa80
while it acquires, 0x80 in roll mode); the DHO800/DHO900's shadow of it is 0, so the arm's stop sequence cleared bit 7
on every acquisition. From mho-dev-28 on the MHO900's shadow keeps it (`snapshot::S1000`, **assumed** to be a setting);
with a file `/oos/mho-s1000-zero` the acquisition thread clears it as before, to compare.

**Seen on the unit** (skluehspies' MHO98, mho-dev-28, issue #491), two starts of the board one after the other: in
the first, with bit 7 kept, the slower rates lay anywhere; in the second, with it cleared, the edge lay at the
trigger point in 40 to 50 of 50 frames from 500 ns/div to 20 us/div. Over mho-dev-24 to -28 whether the slower rates
met the trigger changed from one start of the board to the next, whatever the build changed, while 4 GSa/s met it in
every start: a phase that settles at random at the start would do that. The DHO800/DHO900's cold boot fixes the ADCs'
phase with the ADC sync (0x1000 bit 1, cold-boot.md `spu_adc_sync`), which the MHO900's start never pulsed. From
mho-dev-29 on the acquisition thread pulses it after every setting (**assumed** to fix that phase; a file
`/oos/mho-no-adc-sync` leaves it out), and 0x1000 bit 7 is cleared again as on the DHO800/DHO900 (kept with a file
`/oos/mho-s1000-stock`).

**Verified on the unit** (skluehspies' MHO98, mho-dev-29, issue #491): in three starts of the board one after the
other, the edge lay at the trigger point at every time base tried (100 ns, 500 ns, 1, 2, 5, 10, 20 and 200 us/div):
the median of every block of 50 frames within 3 samples of it, nearly every frame with the edge. So the ADC sync after
a setting fixes the phase. Single frames still lie off (in about half the blocks at least one); the record's first
part missing at the slower rates (the trigger before the points before it) is the likely cause, not yet checked.

**Seen on the unit** (skluehspies' MHO98, mho-dev-29, issue #491): with CH2, CH3 or CH4 the only channel on and the
probe on it, the screen stayed flat, and the trigger did not fire (0x4034 0x4c0031a0); CH1 measured. The stock system
records CH2, CH3 or CH4 alone together with CH1: in that unit's recording 0x4008 bits 3:0 are 3, 5 and 9 (1 for CH1),
the segment 0x10e0 is twice CH1's at the same depth (0x400 against 0x200 at 10 k points), 0x1120/0x1128 carry 2 where
CH1's carry 1, the fastest rate is 2 GSa/s instead of 4, and ADC 0 keeps CH1's input mode (0x54 = 0x9460) while ADC 1
takes the channel's (0x1803, 0x3149, 0x00c5). OOS set the FSM's mask to the channel's own bit. From mho-dev-30 on the
plan takes the recorded mask, the read-out takes the points of every channel in it (twice the words for two) and keeps
the channel's: lower channel on the even words, higher on the odd ones, as on the DHO800/DHO900 (**assumed** the same
on the MHO900). After each setting the screen's log shows the levels of both channels once, so a picture of the probe
on one of them tells which words hold it. A 10:1 probe set to 10x read 2.2 V for the 3 V signal at 500 mV/div: at the
BNC that is 50 mV/div, whose range (about 4.3 divisions either side) ends at 0.22 V, so the signal was clipped; the
screen's vertical offset, which the stock system uses to bring it into range, is not yet sent to the board.

**Verified on the unit** (hp197's MHO98, mho-dev-30, issue #4): with CH1 open and the probe on CH2, CH3 or CH4 alone,
the channel's words (the odd ones) held the square and CH1's were flat, and every frame was triggered with the edge
at the trigger point; with the probe on CH1 the other way round. So the DHO800/DHO900's interleave holds here.

**Seen in a recording** (hp197's MHO98, `mho-settings.py --extended`, issue #4), the basis of mho-dev-31:

- The stock system records no set of channels without CH1: CH2+CH3 is recorded with mask 7, CH2+CH4 with 0xb, CH3+CH4
  with 0xd, CH2+CH3+CH4 with 0xf. CH1 with one other channel runs in the two-channel mode (ratio 2, segment 0x400 at
  10 k points, 2 GSa/s at most); every other set in the four-channel mode (ratio 4, segment 0x800, 1 GSa/s at most).
  ADC 0 keeps CH1's input mode (0x9460) with two channels; with four both ADCs change (0x1860 and 0x0149).
- The read path's digital gain and offset (afe-settings.md 4.1: 0x14c8 + 12k and 0x14d0 + 12k, the zoom copies
  0x1508 + 4k and 0x14f8 + 4k, section 12.3) has one slot per k: with one channel all four hold it, with CH1 and another CH1 slots 0
  and 2 and the other 1 and 3, with four channel n slot n - 1. A channel's gain at a scale is the one in its slot
  when it is recorded alone. At 1 V/div the set made from that (CH1+CH2) is word for word the recorded one.
- The offset is the front end's DAC word 0x28 alone, linear in the offset: `zero - offset / lsb`, with the zero of the
  scale (its own 0x28 at 0 V) and one `lsb` per input path (IG 0 at 10 mV/div: +51 uV per code; IG 1 at 100 mV/div:
  -635 uV; IG 2 at 1 V/div: -972 uV; within 1 % between the four channels). IG 3 (from 5 V/div) has no recorded
  offset; OOS takes ten times IG 2's (the DHO800/DHO900's ratio, **assumed**). The stock system rewrites the trigger's
  level words with the offset, as `tpu::edge` does with it.
- AC coupling clears bit 15 of the front end's 0x07, nothing else. GND sends no front-end word; it sets the
  channel's gain slots to 0 and their offset to 0x8000. OOS shows GND as 0 V without changing the board.
- The bandwidth limit (20M and 250M) rewrites the front end's 0x2e (bits 10:0 change, the scale's bits 15:11 stay)
  and the FPGA's 0x1004 (bits 23:20: 0xf for CH1, 0xc for CH2 at 20M; none at 250M), and its zero trim (0x28) and gain
  move by a few codes, which OOS leaves out.
- 50 ohm rewrites most of the front end's words; not done yet.

**Seen in a recording** (JimmyPedersen's MHO934, `mho-settings.py --extended`, issue #248): the same settings as the
MHO98's (504), from which OOS makes every plan the MHO98's gives: each channel alone at every time base and scale,
the eleven sets of channels, offset, AC, the 20 MHz limit, 50 ohm at 100 mV/div and a fixed depth. The offset's
slope per input path is the MHO98's within 1 % (IG 0 +50.9 uV per code, IG 1 -635 to -639 uV, IG 2 -970 to -977 uV),
the channels' digital gains differ by a few percent from unit to unit, as their calibration does.

**Verified on the unit** (hp197's MHO98, mho-dev-31, issue #4): the start at boot, the offset (100 mV/div at -0.3 and
+0.3 V, 1 V/div at -2 and +2 V, per channel with all four on), every set of channels tried (CH1+CH2, CH1+CH3, CH2+CH3,
CH1+CH2+CH3, CH1+CH2+CH4, all four; at 200 us/div and 1 us/div), AC (the square centred on 0 V), GND and the
bandwidth limit (the noise of an open input at 5 mV/div: 0.87 mVpp without, 0.41 mVpp at 20M, 0.59 mVpp at 250M).

**Seen on the unit** (the same MHO98 under the stock system, issue #4): the trigger's level words have OOS's layout
for both slopes, but the stock system converts the level with the channel's digital gain: 6720 codes/div at 100 mV/div
(gain 0x475/1024 = 1.114: 7500/1.114 = 6731), 7253 at 1 V/div (gain 1.023: 7328), 7477 at 10 mV/div (gain 1.001:
7493). With 1.0 OOS's comparator sat 17 mV above a 0.15 V level at 100 mV/div, so the rising edge lay 42 ns after the
trigger point and the falling 46 ns before it. From mho-dev-32 on `tpu::edge` gets the channel's gain from its slot
word (`Plan::gain`): the level codes come within 0.2 % (100 mV/div) and 1 % (1 V/div) of the stock system's.

**Seen on the unit** (hp197's MHO98 under the stock system, issue #4): the SPU's 0x1004 bit 14 follows the trigger's
slope (rising 0x04004a40, falling 0x04000a40); the auto trigger is in the TPU (0x226c bit 0 set with AUTO, the
timeouts in 0x2270 and 0x2274 in 4 ns ticks), and 0x4060/0x4064 never change (the FPGA's
values after its start, not a setting; section 12.1). From mho-dev-33 on the trigger sets bit 14 with the slope, and an
acquisition may take 1 s plus twice the record's span (OOS waited 1 s at every time base: a 10-division record at 50
ms/div alone takes 0.5 s).

**Verified on the unit** (hp197's MHO98, mho-dev-32, issue #4): at 100 mV/div and 0.15 V the edge lies 1 to 2 samples
after the trigger point for both slopes at 100 ns, 1, 2, 5 and 200 us/div (median of three blocks of 50 frames, every
frame with the edge), where mho-dev-31 had -42 ns rising and +46 ns falling. Under the stock system the tester read
the level words at +2 divisions on every scale of all four channels: the same `g`, the stock system rounding the
codes down to a multiple of 16, which OOS leaves out. The stock system's level words hold a window around the level
(0x2004 0x7760/0x8000, 0x2008 0x8000/0x8890 at 0 V and 1 V/div: about 2200 codes either side).

From mho-dev-34 on (**not yet verified on hardware**), from section 12's words and the recording of `--extended`:

- **Peak detect** (the screen's acquisition mode) sets 0x1004 bit 1 below the board's highest rate for the channels
  recorded (4 GSa/s alone, 2 with two, 1 with four), as the stock system does; the record then holds the extremes of
  each interval, and the screen shows the raw points as before (`Plan::peak`). Average and high resolution are
  computed by the screen from the frames, as before. The Average that starts over at a new view (from main, in
  mho-dev-67): **verified on the unit** (an MHO934, mho-dev-69, issue #248), it starts over when the time base or the
  scale changes.
- **A fixed depth** (not Auto) records at the rate the screen computes for it, with the words of the recorded time
  base that ran at that rate, and the depth (0x10e4), segment (0x10e0) and points before and after the trigger
  (0x4050/0x4054) set as for the 4 GSa/s recording of mho-dev-25 (`Settings::plan_deep`), up to 1 M points read.
  From mho-dev-52 on a deeper setting records 1 M points over the same span (up to mho-dev-51 it fell back to the
  recorded depth), and of the recorded rates the nearest one is taken at which the span fits in 1 M points (1 M points
  at 200 us/div, 500 MSa/s asked, took 1 GSa/s on an MHO934 and filled half the screen with a broken record, mho-dev-51,
  issue #248; whether 1 M points of two channels read whole is not yet verified). Auto keeps the recorded depth (10 k at most time bases). The stock system also sets 0x1118 = memory length + 56 (12.3); OOS leaves
  it as recorded.
- **50 ohm** replays the channel's recorded 50 ohm setting (`CHn_impedance=FIFTy`): its front-end words and the
  channel's gain and offset words in each of its slots (`vertical::fifty`). The stock system records it at one scale
  (100 mV/div on an MHO98); at any other scale the input stays at 1 Mohm and the log says so. The offset's DAC slope
  is the 1 Mohm path's (**assumed**).
- The fan follows the SoC's temperature ([mho.md](../mho.md#fan)).

From mho-dev-35 on, also **not yet verified on hardware**:

- **Counter:** the DHO800/DHO900's counter at the same addresses (`oos_hal::mho::counter`), the gate in 4 ns steps
  (12.4); the time stamps' tick **assumed** to be one sample at 4 GSa/s (0.25 ns; a wrong tick moves the result by
  less than two periods over the gate). The screen's log shows every tenth reading raw.
- **Generator 1** (`oos_hal::mho::afg`, `ui/src/board/mho/units.rs`): square, noise and DC from the words of 12.5
  (output bit, frequency word, square, noise, amplitude, offset), in the relays' 1 Vpp gear up to 2 Vpp, offset
  within 1 V. Before the output is switched on the gear relays go off and the output relay on over `/dev/ttyS4`
  (uart4, now in the device tree), whose speed oos-ui finds with the identity query. Sine, ramp, pulse and arbitrary
  go out square here; from mho-dev-38 on every shape comes from the waveform memory (12.5). A Bode plot with the
  built-in generator works on the fundamental (the sweep fits a sine at each frequency to input and output).
- **Roll** (Auto Roll from 200 ms/div), in software (`ui/src/board/mho/roll.rs`): one division per record at the
  slowest recorded sample rate, no points before the trigger, the TPU's auto trigger set to 1 ms (12.1) so a record
  ends without an edge; the records are joined into ten divisions, newest at the right. Between two records the board
  is armed and read, a few milliseconds without points. The TPU's sweep words are put back after roll.
- **Logic analyser:** 0x4008 bit 26 and the deskew 0x128c = 283 (12.4); after each analog read the DHO800/DHO900's
  raw LA window ([la.md](la.md) 4.2) is read as the LA's words, at the analog points' spacing (**assumed**). From
  mho-dev-36 on the screen's thresholds go to 0x12d4 with the zero codes of 12.4 (`oos_hal::mho::la`). **Verified on the unit** (WilltoBe2's MHO954 with
  a PLA2216, mho-dev-98, issue #4): D0 and D8 toggle with the probe compensation square at 1.4 V, at 0.5 V and not at
  3.3 V, their edges within 0.5 us of CH1's at 20 us/div, and a binary counter on D0 to D13 (an ATmega328 at 100 us a
  step) came out on every line in order, both pods with the right polarity, from 200 us/div to 100 ms/div.
- `oos-mho-report` collects the build, the start's report, the screen's log, the fan and temperatures and the lines
  of these units into `/oos/mho-report-<date>.txt` ([mho.md](../mho.md#reporting-back)).

**Seen on the unit** (hp197's MHO98, mho-dev-35, issue #4; generator 1 to CH1, generator 2 to CH2, the probe
compensation signal on CH3 and CH4):

- **Verified:** the fan (`step_wise`, level 0 after the start, 3 of 7 at 42.8 deg C); the counter (1.000000 kHz; the
  single period 4000002 ticks, so the tick is 0.25 ns); peak detect's picture at 1 and 10 ms/div; 50 and 100 ms/div
  triggered with the edge at the trigger point for both slopes; roll at 200 and 500 ms/div; the generator board found
  at 115200 Bd; generator 1's offset (+0.5 V read 0.49 to 0.51 V on CH1), so the output relay and the offset PWM work.
- **Not working:** generator 1's square gave a flat line at 0.5, 1 and 2 Vpp, 1 and 10 kHz; the shape DC crashed
  oos-ui (its frequency clamped to a maximum of 0); the measurements counted twice the frequency on peak detect's
  frames; a fixed depth took no setting (8 MSa/s asked, none recorded at that rate); at 50 ms/div the first 25 ms
  after the trigger point stayed empty.

From mho-dev-37 on: DC has the other shapes' frequency range; peak detect's frames are marked as minimum and maximum
pairs (`Frame::envelope`); a fixed depth takes the recorded rate nearest to the screen's with the depth scaled to
the same span (`Settings::plan_deep`); the log reads every word of generator 1 back after setting it.

**Seen on the unit** (JimmyPedersen's MHO934, mho-dev-39, issue #248): the fan follows the temperature there too
(`step_wise`, level 3 of 7, pwm 153 at 44 deg C), and the generator board answers at 115200 Bd. CH1 measures the probe
compensation signal. The counter on CH1 (the same 1 kHz signal) counted 1.2 to 2.1 kHz in most gates, 1000 edges in
a few, while its single period read 4000002 ticks (1 ms) in most readings: extra edges, as noise at the comparator's
threshold would give. The counter's 0x2200/0x2204 are written 0x8080 as on the DHO800/DHO900, whose meaning is not
known (counter.md); on hp197's MHO98 the same counted exactly 1000. Not yet understood. In peak detect the first part
of the frame flickered on the same unit (a video, time base not known yet).

**Seen on the unit** (hp197's MHO98, mho-dev-40, issue #4; generator 1's 1 kHz square on CH1, 200 mV/div, rising
edge at 0 V, sweep Auto): in some frames at 50, 100 and 200 us/div, in Normal and in peak detect, the first 0.5 ms of
the screen stayed empty (of 12 pictures 3 at 50 us/div, 4 at 100, 5 at 200; none at 20 us/div and from 500 us/div
on). 0.5 ms is half the signal's period: the software trigger had moved the frame onto a rising edge half a period
before the record's trigger point, so the board had triggered elsewhere in those records (**assumed**: on the falling
edge, or before the points before the trigger were recorded). At 50 ms/div (Auto Roll off) the 23.4 ms after the
trigger point read 0 V in every frame (about 47 000 points at 2 MSa/s), the rest of the record normal. From
mho-dev-41 on a frame whose edge lies farther than 1 % of the frame from the trigger point is dropped, and the log
counts them with whether the other slope's edge is at the trigger point; after each setting the log names the longest
run of one word in each channel's record.

**Seen on the unit** (hp197's MHO98, the stock system against mho-dev-41, generator 1's 1 kHz square on CH1, rising
edge at 0 V, sweep Auto): the stock system holds the TPU's 0x2034 at 0 for the edge trigger, both slopes (only 0x201c
changes, 0x00aa4100 / 0x00220041), at 20 us to 50 ms/div, where OOS wrote the DHO800/DHO900's source B, 0x6060. Its
other trigger words there: 0x2004 0x78208000, 0x2008 0x800087d0, 0x200c 0x77708000, 0x2010 0x80008880, 0x204c
0x00220000, 0x2070 = 0x2074 = 1, 0x205c, 0x2014, 0x2018, 0x202c, 0x2030, 0x2044, 0x2048, 0x2060, 0x2068 0. At 50
ms/div (1 M points, 2 MSa/s) the stock system records as at the faster time bases (0x4050 = 0x4054 = 500000, the
window from 0, 0x11fc 1000), where OOS had replayed the recording's settings of 50 and 100 ms/div: `mho-settings.py`
recorded them in roll mode (the stock system's ROLL on: 0x4008 bit 17, 0x11fc 100 / 50 / 25 with 1 / 2 / 4
channels, 0x1154 0xc3, 0x1170 0xc000000a, 0x4050 999999, 0x4054 1), on both an MHO98 and an MHO934. From mho-dev-44
on OOS writes 0x2034 = 0 with the edge trigger, and makes such a setting an ordinary record: the trigger in the middle
and 0x11fc, 0x1154 and 0x1170 from the slowest ordinary setting of the same channels (`settings::unroll`, **assumed**
to hold there).

**Verified on the unit** (hp197's MHO98, mho-dev-44, issue #4): 50 ms/div records whole (0x4050 = 0x4054 = 0x7a120,
0x1108 0, 0x11fc 0x3e8 read back), so the gap came from the rolled setting. 0x2034 = 0 did not end the frames
triggered on the other slope: at 100 us/div 15 to 24 of every 50 frames had the falling edge at the trigger point (all
dropped), at 50 ms/div 23 of 50. Under the stock system 0x4080 reads 0x1c00a101 / 0x5c004134 at 100 us/div (and
0x1c00... at 1 ms and 20 us/div; every recorded setting of that unit has bits 28:26 set), under OOS 0x0c003101: bit 28
clear. OOS's copy of 0x4080, which the arm writes back, started from the DHO800/DHO900's value. From mho-dev-45 on it
takes bits 28:26 from the snapshot (`snapshot::S4080_STOCK`, **assumed** to be what triggers on the other slope).

**Seen on the unit** (hp197's MHO98, mho-dev-45, issue #4): of the set-up words in 0x1000-0x15fc, 0x2000-0x227c and
0x4000-0x410c that the stock system uses, 23 read steadily otherwise under OOS than under the stock system at the same
setting (1 ms/div, CH1 200 mV/div, edge rising at 0 V). Set by hand to the stock values one by one, none of 0x2210 (the
counter), 0x21b8/0x21bc/0x21cc, 0x2244 (the DVM), 0x200c/0x2010, 0x1004, 0x155c/0x1574, 0x1014 and 0x1080 changed the
frames with the falling edge at the trigger point (13 to 28 of 50). With generator 1's square at 0 to +1 V and the
level at +0.5 V every such frame still held the falling edge at the trigger point, none a frame below 0 V: the board
fires on the falling edge, the data are not inverted. Not yet understood. The same test showed a channel's setting
putting generator 1's offset back to 0 V: the plans replayed the recording's 0x10100. From mho-dev-46 on a plan writes
none of the generators' offset and amplitude words (0x10100, 0x10108, 0x2001c, 0x20020).

**Seen on the unit** (hp197's MHO98 under the stock system, issue #4): 50 single shots at 1 ms/div (edge rising at 0
V, generator 1's 1 kHz square on CH1, sweep NORMal) caught the rising edge every time, so the stock system's arm does
not fire on the falling edge. Its SCU words with a single armed and waiting: 0x4004 0x809, 0x4008 0x08801101, 0x400c
0xa2008000, 0x4010/0x4014/0x4018 0, 0x4080 0x1c000001. In every 0x4008 of two units' recordings (940 settings) bits
11:8 hold the record's interleave factor, 1, 2 or 4 for the channels in bits 3:0, never 0; OOS's arm wrote them 0 (the
DHO800/DHO900's mode word). From mho-dev-47 on it writes them (`snapshot::mode_word`, **assumed** to stop the triggers
on the other slope).

**Seen on the unit** (hp197's MHO98, mho-dev-47, issue #4): 0x4008 read 0x18803101 (bits 11:8 = 1) and the frames
triggered on the falling edge stayed (12 to 31 of 50). The SCU and TPU against the stock system, sweep NORMAL: under
OOS 0x226c read 1 (the auto trigger on, from the snapshot's AUTO; stock 0), 0x4020 never had bit 11 (stock 0x6800 with
NORMAL), and a single with nothing to trigger on ended after 2 s where the stock system's waited. 0x4010 to 0x4018 read
0 under OOS (stock 0x7800 running and stopped), 0x4080 0x1c006001 in every state (stock 0x1c00b101 running,
0x1c006800 stopped, 0x1c000001 armed). From mho-dev-48 on the screen's sweep sets 0x226c, 0x2270, 0x2274 and 0x4020's
bits 7 and 11 (`oos_hal::mho::sweep`, the stock system's timeouts): NORMAL turns the auto trigger off. **Assumed:** the
auto trigger, which fires on the next level change after its timeout whatever its direction, caused the frames on the
falling edge.

**Seen on the unit** (hp197's MHO98, mho-dev-48, issue #4): with the sweep NORMAL (0x226c 0) the frames on the other
slope stayed (15 to 27 of 50), and with the slope set to falling as many fired on the rising edge: the board fires on
both edges whatever the slope. 0x1004 follows the slope (rising 0x0400c284, falling 0x04008284) and 0x1000 holds bit 7
under OOS too. `mho-poll --words` around three single shots, stock against OOS: the stock system pulses the stop
sequence's resets of 0x1000 right after a frame and arms about 24 ms later, first with 0x4004 0x0c002809 / 0x4008
0x08803101, 20 us later with the armed words, and sets 0x4010 to 0x4018 from 0x7800 to 0; OOS runs the
DHO800/DHO900's stop sequence (bit 31 pulses of 0x4004 and 0x4080, the SPU and TX reset pulses of 0x1000) about 1.2 ms
before it arms, and 0x4010 to 0x4018 stay 0. From mho-dev-49 on two switches vary OOS's arm, to try on a unit: a
file `/oos/mho-arm-pause-ms` (a pause after the stop sequence) and `/oos/mho-arm-no-reset` (the stop sequence without
the reset pulses), `snapshot::ArmVariant`.

**Seen on the unit** (hp197's MHO98, mho-dev-49, issue #4), the frames on the other slope narrowed down: neither a
20 ms pause after the stop sequence nor a stop sequence without the reset pulses changed them. They come only with
generator 1's **square** looped back to a channel: with its sine or ramp (1 kHz, 1 Vpp) 50 of 50 frames had the edge
at the trigger point, and with the probe compensation square on CH3 as the source as well (1 ms and 100 us/div); with
the square at 100 Hz nearly every frame was on the other edge. The square's falling step under OOS is about 15 ns
with about +-0.1 V of ringing and no spike back across the level; the stock system's square rings about +-0.2 V on
both sides of its step (band-limited, **assumed**), and its single shots took the set slope every time (40 of 40 at
1 us/div, either slope). Every set-up word of the TPU, SCU and SPU that differs was tried at the stock value without
effect. OOS drops such frames, so the picture stays right.

**Seen on the unit** (the same MHO98, raw records at 4 GSa/s, 20 ns/div, of generator 1's square step): under OOS the
two ADCs' samples are 49 to 57 samples (12 to 14 ns) apart, phases 0 and 2 of the index against 1 and 3, by another
amount after every start (`oos-mho-live`); under the stock system the same step falls monotonically over about 3
samples. At 1 us/div the phases lie within a few samples. Around a step faster than that skew the merged stream
alternates high and low for a dozen ns, so the trigger's comparator sees a crossing in both directions at every edge:
that is the frames on the other slope, and OOS's 4 GSa/s pictures of fast edges are wrong while it lasts. 0x1080's low
half at 0 (as the stock system's with one channel) did not change it. **Assumed:** the stock start aligns the two
ADCs at run time, a step OOS's start does not reproduce; not yet found.

**Verified on the unit** (hp197's MHO98, mho-dev-49, issue #4): 0x1020 is written per ADC, to the one that 0x1014
bits 19:12 select (1: ADC 0, 2: ADC 1), and reads back the last value written. A plan replays 0x1020 (0x1111 in the
recording) once, with the recording's 0x1014 (0x14002301), so only ADC 1 got it. The same value written to both ADCs
ended the frames on the other slope (generator 1's square at 100 Hz and 1 kHz: 50 of 50 with the edge at the trigger
point); two different values brought them back. The value sets the ADCs' alignment at 4 GSa/s: the first crossing of
a step's middle level by the four phases of the sample index spread 15 samples with 0x1010, 29 with 0x1111 and 10 with
0x1313 in both, so the best value differs from start to start (fields in bits 3:0 and 11:8, with bits 4 and 12 set;
one step moves a group of samples by about 4 samples). Traced with `mho-poll` over two restarts of the stock program:
for each ADC (0x1014 = 0x14001... then 0x14002...) it writes 0x1020 = 0, steps 0x1014 bits 9:8 through 0 to 3 reading
0x1030 after each (0x00650065, 0x00670067, ...), then writes 0x1020; before that 0x1018 walks the data lines' delays
(0xc0000e04 to 0xc0000e1f per ADC, then 2 to 0xb, settling at 2), with pulses of 0x1000 (0x3e80, 0x00103e80,
0x00801e80). Both restarts ended at 0x1020 0x1111 and 0x1030 0x00680068. From mho-dev-51 on OOS writes the
recording's 0x1020 to both ADCs after every plan (`settings::align_both`); a file `/oos/mho-adc-align` (hex) takes
another value.

**ADC core alignment** (the DHO800/DHO900's in cold-boot.md section 3.5, here for two ADCs). With 0x1014 bits 31:24 =
0x14, the ADCs at normal data and 0x1014 bits 9:8 = 0, 0x1030 holds the selected ADC's preamble codes, one in bits 7:0
and one in bits 23:16. The stock start clears each ADC's 0x1020, reads 0x1030 at the four steps of 0x1014 bits 9:8 for
each ADC, and writes 0x1020 bits 3:0 = (0x1030 bits 7:0 at step 0) mod 4 and bits 11:8 = (bits 23:16) mod 4, then sets
bits 4 and 12. A field of 2 becomes 4 when that ADC's code is the larger of the two (the codes in the other order).
**Assumed**; the trace agrees (0x1030 = 0x00650065 at step 0 gave 0x1111 on both restarts). OOS measures the words
this way once at the start, after the data lines (`datalines::core_align`; the codes and words go to the log), and
writes them to both ADCs after every plan in place of the recording's (`/oos/mho-adc-align` still comes first;
`/oos/mho-adc-core-align-off` keeps the recording's). **Verified on the unit** (mho-dev-70, opt-in there):
- an MHO98 (issue #491), the generator's 1 kHz square on CH1 at 1 us/div (1 GSa/s): without the measurement two of
  three starts put about half of the frames on the other slope's edge (2218 of 4350), the third none; with it two
  starts had none in about 4100 frames;
- an MHO934 (issue #4), the input open: without it single samples dropped to the ADC's lowest code (-6 V at 2 V/div),
  with it the trace stayed clean;
- both read the same codes (0x1030 at step 0: 0x00a200a2 for ADC 1, 0x00a100a1 for ADC 2) and wrote 0x1414 and 0x1111.

On by default from mho-dev-71. **Seen on the unit** (skluehspies' MHO98, mho-dev-71, `tools/mho-test.py`, issue #491;
generator 1's 1 kHz square on CH1, rising edge at the middle, four starts, two with the alignment and two without):
from 5 ns to 1 us/div (4 and 1 GSa/s), with two and four channels at 1 us/div, no frame on the falling edge; at 10 us,
100 us and 2 ms/div (50, 10 and 0.5 MSa/s, the stock system's decimation: 0x10d0 = 0, 0x1004 bit 2 set from 5 us/div)
about half of the frames on the falling edge in every start, with and without the alignment (at 100 us and 2 ms/div
the nearest rising edge then lies half a period away, so the frame is dropped); at 10 ms/div the test cannot tell (a
half period is within the window the screen moves the trigger point by). So the frames on the other slope at these
rates have another cause than the ADCs' alignment; not yet known.

**Seen on the unit** (the same MHO98, mho-dev-71, `tools/mho-test.py`, one start per variant): the frames on the other
slope begin at 2 us/div (500 MSa/s, 0x10d0 = 0x8008), the first rate below 1 GSa/s, in every variant: the default,
without the alignment, the arm without the reset pulses (`/oos/mho-arm-no-reset`) and with a 25 ms pause
(`/oos/mho-arm-pause-ms`). Recorded at 4 GSa/s and thinned (`/oos/mho-fast`) 2 us/div was right (1 frame of 150) but
5 and 10 us/div (records of 320 k and 800 k points at 4 GSa/s) were not. Every frame of these rates had an edge
within one sample of the trigger point, so the board fires on an edge; which one depends on the level: with the
rising slope at the square's middle about half of the frames had the rising edge and half the falling one, at a
quarter of its height none had the rising edge (half the falling one, half no edge near the trigger point), at
three quarters the rising one and nearly never the falling one (7 of 150 to 13 of 150). The falling slope at the
middle gave the same split the other way round. **Assumed:** at these rates the trigger's comparator sees the signal
otherwise than the read-out does. From mho-dev-72 on a file `/oos/mho-poke` holds set-up words written over each
plan and after each trigger setting (`ui/src/board/mho/poke.rs`, the SPU's and the TPU's words only), and
`tools/mho-test.py --pokes` tries a list of them and the trigger level in tenths of the square, at 1, 2 and
10 us/div, in one start.

**Seen on the unit** (the same MHO98, mho-dev-72, `tools/mho-test.py --pokes`, two starts): none of 0x1004 bit 14
or bit 2 flipped, 0x1574 = 0x10, 0x1128 = 0xc0010006, 0x10dc = 1 (reads 0), 0x205c = 0x1000 or 0x208c = 0 changed the
split at 2 and 10 us/div (about half the frames on the other slope); 1 us/div stayed right with each. 0x1004 bit 12
puts a test pattern in place of the samples (codes 0x0000 to 0xffff, a period of 256 ns at every rate), on which the
trigger was right at every rate. The level in tenths of the square: at 1 us/div the rising slope fired on its edge from
three tenths up, at two tenths mostly away from any edge and at one tenth never (the trigger's hysteresis, 0.3
division here, reaches below the square's base); at 10 us/div from three to seven tenths half the frames came on the
falling edge, at eight and nine tenths half on the rising one and half from the auto trigger, never on the falling
edge. **Assumed:** at these rates each acquisition's comparator works with one of the two slopes, about half of them
the other one. From mho-dev-73 on the screen drops a frame without the set slope's edge but with the other one at
the trigger point (`EdgeLog` in `ui/src/board/mho/hw.rs`), so the screen shows the set slope at half the frame rate;
the log still counts these frames.

**Seen on the unit** (JimmyPedersen's MHO934, mho-dev-72 and mho-dev-73, issue #248): the same split from 2 us/div
(500 MSa/s) on, with both slopes and in every start, and the same level sweep. None of mho-dev-73's set-up words
(0x1004 bits 9 and 11, 0x1008 and 0x1010 bit 9, the three together, 0x226c bit 1, 0x1174 = 0x40000000, 0x1328 = 0x18:
the bits that read back otherwise than under the stock system after the start) changed it. He called mho-dev-73's
screen at these rates "a great improvement" over mho-dev-72's (his videos of both on the issue). In one of two starts of mho-dev-73 1 us/div
(1 GSa/s) had the split too, with the same alignment words as the start without it (0x1414 0x1111). **Assumed:** the
slope the board fires on follows the signal's state when it arms (high or low, half the time each with a square);
from mho-dev-74 on `tools/mho-test.py --duty` tries a pulse of 10 to 90 % duty, with which the share on the other
slope would follow the duty.

**Seen on the unit** (the same MHO934, mho-dev-74, `tools/mho-test.py --duty`, two starts): with generator 1's pulse
(its wave from the table, 0x13007c = 0) every frame had the set slope's edge at the trigger point, at 10, 25, 50, 75
and 90 % duty, rising at 2 and 10 us/div and falling at 10 us/div (1950 of 1950; skluehspies' MHO98 the same, 4000 of
4000, issue #491). So the split does not follow the
signal's state when the board arms; it comes with generator 1's square (0x13007c = 1, the generator's own square
with the step of about 15 ns described above) and not with the same 1 kHz, 1 Vpp and 50 % from the table. Not yet
known: whether a fast step from another source (the probe compensation output, another generator) gives it too.

**Seen on the unit** (the same MHO934, mho-dev-73, issue #248, screenshots at 10 ns/div, 4 GSa/s): under OOS the step
of generator 1's square and the step of an external generator's square (rising in about 10 ns under the stock
system, smooth) both come as a burst of samples jumping between the two levels over about 10 ns, under the stock
system as one smooth step. Generator 1's square into a 100 MHz oscilloscope gave the same smooth step under both systems. So the
ADC cores' samples still come together out of step under OOS (the skew described above, smaller since the alignment
but not gone), and a fast step from any source shows it; at 1 GSa/s and below the trigger sees it as crossings both
ways. From mho-dev-75 on `tools/mho-test.py --skew` measures where each sample phase crosses such a step.

**Seen on the unit** (skluehspies' MHO98, mho-dev-74's image, `--skew`, four starts, generator 1's square at 5 ns/div,
4 GSa/s): in each record of 8-phase crossings (sample index modulo 8, against the phases' median) two or more groups
of neighbouring phases crossed the step's middle 17 to 27 samples (4 to 7 ns) apart, and the whole stream crossed the
middle 5 to 13 times near the step. The pattern was the same in every record of a start (turned by the record's first
sample's phase) and another in each start: with the alignment measured (0x1414 0x1111 both times) phases 6 and 7 about
+11 and 2 to 5 about -21 in one start, two phases about +20 and one +27 in the other; without it two phases about +21
and +23 in one start, three about +17 to +20 in the other. Many records triggered on the other slope's step, also at
this rate. The alignment as measured does not make the cores agree.

**Seen on the unit** (the same MHO98, mho-dev-76's `--skew` with the samples, four starts, 80 records): taken modulo 16
instead of 8, the sample positions fall into eight pairs (positions 2k and 2k+1), and each pair crosses the step at its
own place, the same in every record of a start (turned by the record's first sample) and another in each start. In one
start without the alignment the pairs crossed at about 0, +5, -1, +28, 0, -9, +1 and -9 samples (positions 0-1, 2-3,
... 14-15, against the median); in the others one to three pairs lay about +27 to +29 samples behind the rest and the
others within -9 to +5. The data lines' bit calibration of the same starts found every line's window (taps 16 to 25).
In six more starts (mho-dev-77) the groups were not always pairs: runs of one to eight neighbouring positions modulo 16
lay apart, by about +17 to +29 or -7 to -13 samples; one start without the alignment had only three single positions
off and three crossings.
**Assumed:** the pairs are the lanes that carry the samples from the ADCs into the FPGA, and their words are put
together a few words apart at each start: a word alignment between the lanes that the start does not set as the stock
system does, not a delay inside a sample. Not yet found which words set it.

The zoom slots
0x14f8-0x1514 read back in pairs under OOS (0x476 0x476 0xfffff124 0xfffff124 ...) whatever is written.

**Seen on the unit** (JimmyPedersen's MHO934, mho-dev-51, issue #248; the probe compensation signal on all four
channels, 1 V/div, 500 us/div, 2 MSa/s): CH3 lay about 3.3 us (6 to 7 samples) behind CH1, CH2 and CH4 about 0.4 us;
at 5 us/div CH1 and CH3 were only a little apart and CH1 and CH2 on top of each other, so the gap is a number of
samples, not a time. The recording's read-out delays carry a lane field in bits 19:16 that follows the channels on
(0x1128 = 0xc0010007 with CH1 alone, 0xc0020006 with two channels, 0xc0080006 with four), one bit per lane, the last
lane of the ones in use: **assumed** the stock system writes the word once per lane, lowest first. A plan wrote it
once, to that lane alone. From mho-dev-52 on the plan's delays go to every lane up to the recorded one
(`settings::delays_every_lane`); a file `/oos/mho-delay-one-lane` writes the recorded lane only, as before.

**Seen on the unit** (the same MHO934, mho-dev-51): the counter on CH1 counted 25 to 48 kHz for the 1 kHz probe
compensation signal while its 0 V level lay on the screen's centre line (offset 0), and 1 kHz once the trace was moved
so that the centre line crossed the square's edges. The counter's comparator switches at the screen's centre with no
hysteresis that OOS sets (0x2200 = 0x2204 = 0x8080, counter.md); noise on a flat level right there counts as edges.
On hp197's MHO98 the signal crossed the centre at its edges only, and the counter counted 1000.

**Seen on the unit** (the same MHO934 under the stock system): the counter's threshold follows the trigger level. With
offset 0 and the trigger level at 0 V the counter did not count the probe compensation signal; with the trigger
level inside the square it did, and its readings were a little off near the square's top and bottom, as the trigger
is. 0x2200 and 0x2204 read 0 there at every trigger level from -2.5 V to 2.5 V; whether they read back what was
written is not known.

**Seen on the unit** (the same MHO934, mho-dev-54, which wrote the trigger level's comparator code to 0x2200 and
0x2204 instead of 0x8080): the counter counted 3.3 to 96 kHz for the same 1 kHz signal at every trigger level and
offset tried, the level inside the square included. So the two words are not the threshold in that form, and
mho-dev-55 writes 0x8080 again. Whether the counter with 0x8080 follows the trigger level under OOS too (the dev-51
readings were taken with the level not known) is not yet verified on hardware.

**Verified on the unit** (hp197's MHO98 under the stock system, 10 k points, CH1 alone): the LA samples at a quarter of
the analog rate at every time base. Its rate block 0x12a4 / 0x12a8 / 0x12ac read 0 / 0 / 5000 at 5 ms/div (200 kSa/s),
0 / 0 / 1000 at 1 ms/div, 0 / 0 / 200 at 200 us/div, 0 / 0 / 20 at 20 us/div (50 MSa/s), 0x8004 / 0 / 1 at 1 us/div
(1 GSa/s): below the fast range 0x12ac = 250 MHz / LA rate, in it 0x12a4 = 0x8000 | 1 GHz / LA rate and 0x12ac = 1
(where the fast range begins, above 125 MSa/s of LA rate, is **assumed** from the DHO800/DHO900's form). The three
words are written only while the LA is on and keep their values when it goes off. 0x10e0, 0x10e4, 0x4050 and 0x4054
do not change with the LA on (no doubling as on the DHO800/DHO900); with it on 0x1100 goes to 0x3465c and 0x1104 to
0x2e40 (the display window, 20 times), 0x4008 bit 26 and bit 24 set and bit 23 cleared, 0x1280 bit 3, 0x12c0 from
0x3e8 to 0x2710, 0x12c4 from 0x3e8 to 0; `:ACQuire:LASA:SRATe?` answers 1.25 GSa/s at every time base. From
mho-dev-43 on OOS writes the rate block with the LA on and at every time base (`oos_hal::mho::la::rate_block`) and
takes the LA's words at four times the analog spacing.

**Seen on the unit** (skluehspies' MHO98, mho-dev-60, issue #491): with D0 and D1 on the probe compensation signal,
after some changes of the time base the lines jumped between high and low with nothing on them, or D0 stayed high.
The log showed those records with 0x12a4 = 0x8001 (the fast range) where OOS had written 0, and no new LA set-up
before them: a new setting writes the recorded words, the rate block among them (the stock system leaves its last
values there, above), and OOS wrote the LA's words again only when the LA rate or the thresholds changed. From
mho-dev-62 every new setting is followed by the LA's words (deskew, thresholds, rate block). **Assumed** to be the
cause; not yet verified on hardware.

**Verified on the unit** (skluehspies' MHO98, mho-dev-41 and -42, issue #491): generator 1's 1 kHz, 1 Vpp sine on
CH2 at 200 mV/div, about -0.5 to +0.5 V, and the counter on CH2 at 1.0000 kHz: the generator and the counter on a
second unit.

**Seen on the unit** (skluehspies' MHO98, mho-dev-41, issue #491, the LA probe on the probe compensation signal):
with the LA on (thresholds 1.4 V written, 0x13151326) D0 first showed a trace at another time base than the analog
channels, then, after the time base changed, a flat line; the read-out gave no error. OOS sets no LA sample rate:
on the DHO800/DHO900 the block 0x12a4..0x12ac holds it (la.md 3.2), on the MHO900 its values are not known yet. From
mho-dev-42 on the log shows, every 50 frames with the LA on, what its words hold and the board's LA words.

**Seen on the unit** (JimmyPedersen's MHO934, mho-dev-39, issue #248): with all four probes on the probe compensation
signal (1 V/div, 10x) the stock system read the four channels' means alike (1.525 to 1.548 V), OOS CH1 and CH2 alike
(1.54, 1.53 V) but CH3 and CH4 about 0.1 V lower (1.44, 1.45 V), their Vpp about 4 % lower than the stock system's;
with CH3 alone the same, and with one probe moved from channel to channel too. The gain and offset words of every slot
and every front-end register OOS sets are the recording's, word for word. That unit started without a capture of the
stock system's cold start (`mho-check.py --capture-all`): both ADCs then read 14 to 16 registers otherwise than in the
snapshot (0x09, 0x0a, 0x0e, 0x0f, 0x16 to 0x4e in steps of 8 (0x0004 against 0x0044), 0x50), also after they were
written again, while on hp197's MHO98, started with a capture, they read as in the snapshot. **Assumed:** those are
the ADCs' own set-up or calibration, which the capture's replay of the cold start carries out and a write of the
registers does not; without it the channels' gains are off by a few percent. A start without a capture is not
recommended (`mho-setup.py record` takes it).

**Verified on the unit** (hp197's MHO98, mho-dev-37, issue #4): with mho-dev-37's words read back as written, the
output stayed flat; under the stock system switching generator 1's square on and off changes only 0x40004 (and the
status words 0x1300a8..0x1300b0), nothing in the 0x20000 block, also not between square and sine. With the output
off, 8192 words written from 0x100000, the first half 0x7fff7fff and the second 0x80018001 (two signed 16-bit samples
per word), then the output on: a clean 1 kHz square of 1.08 Vpp (-0.54 to +0.54 V) with the amplitude word of 1 Vpp
(0x7b08). 0x40000 and 0x130048, which the stock system holds at 4 and 0x7fff, made no difference without
modulation. The memory reads back 0. So generator 1 needs its waveform memory filled for every shape. From
mho-dev-38 on OOS loads one period of the shape there (16384 samples: sine, square, ramp with its symmetry, pulse
with its duty, the stored arbitrary wave) when the wave changes, with the output off (`afg::table`); bits 15:0 of a
word hold the earlier sample (verified below).

**Verified on the unit** (the same MHO98, mho-dev-38 started by `kexec` from OOS, so the FPGA's generator words were
OOS's start's and not the stock system's): every shape stayed flat again, also with a square written by hand. The
offset still worked. 0x130048 and 0x13004c both read 0, and the output's scale is their sum as signed 16-bit numbers:
0x7fff in either one with 0 in the other gave the full 1 Vpp, 0x3fff in each the same, 0x3fff in one with 0 in the
other half of it (0.52 Vpp), 0x7fff in both (a sum of -2) and 0 in both nothing. So the earlier "no difference" of
0x130048 came from the stock system's 0x7fff left in 0x13004c. From mho-dev-40 on OOS writes 0x7fff and 0
(`afg::Regs::scale`): with both set to 0 by hand first, that build's oos-ui gave the same results as below. With them
set by hand on mho-dev-38, generator 1 into CH1 at 1 MOhm, 1 kHz 1 Vpp:

- sine 1.020 Vpp, 999.8 Hz, rms 0.355 V; square 1.034 Vpp, 1.000 kHz, duty 50.0 %; ramp 1.015 Vpp, rms 0.289 V
  (symmetry 50 % the same, 999 Hz); pulse with 10 % duty 1.035 Vpp, duty 10.0 %. DC 0.3 V read 0.298 V, -0.3 V
  -0.304 V, 0.5 V 0.499 V.
- Bits 15:0 hold the earlier sample: a table high up to sample 8190 and low from sample 8191 (an odd sample, so the
  step lies inside word 4095), played at 100 Hz, fell once from high to low; with the halves the other way round it
  would have dipped for one sample first. The fall took one sample's time (0.61 us) as a straight line: the output
  moves linearly from one sample to the next (**assumed**: the FPGA interpolates).
- Noise (0x13006c = 1) with the square's table gave a random square between the two levels (rms 0.485 V at 1 Vpp):
  noise plays the memory's samples in random order, so the table must hold the values noise takes. With a table of
  sums of four random draws (`afg::table`, from mho-dev-40 on; mho-dev-39's held each value for four samples) it read
  0.98 Vpp, rms 0.135 V, mean 7 mV.
- A Bode sweep with the built-in generator, input and output CH1 (the cable alone), 100 Hz to 1 MHz, 40 points, 1 Vpp:
  0.04 to 0.14 dB up to 28 kHz, -0.05 dB at 1 MHz.
- Before the scale words were found the DAC's alarm registers were read through the board's microcontroller (0x64
  0x70f, 0x6c 0xc00f, 0x6d 0x9f), cleared, and the DAC's JESD204 receiver set back by its register 0x4a (the reset
  bit low and the initial-state bits set, then back to 0x0f21; the DAC's data sheet's sequence); after that the three
  read 0, 0xc007 and 0x90. A start without that gives the output too: **verified on the unit** (the same MHO98,
  mho-dev-40, a fresh start by OOS, the DAC not touched; read only before: the microcontroller's identity, the DAC's
  0x64 0x70b, 0x6c 0xc00f, 0x6d 0x9f, 0x4a 0x0f21, 0x02 0x2082, the scale words already 0x7fff and 0 from oos-ui's
  first write). Generator 1 into CH1, 1 kHz, 1 Vpp: sine 1.017 Vpp, 1.0006 kHz, rms 0.355 V; square 1.034 Vpp,
  999.9995 Hz; ramp 1.014 Vpp, rms 0.290 V; noise 0.94 Vpp, rms 0.131 V; DC 0.3 V 0.299 V. So the DAC's alarm bits
  are left over from the start and do not stop the output.

## 12. Further blocks, seen under the stock system

Read on one MHO98 (issue #4) while the setting was changed over the stock system's remote commands, every word set
back afterwards. **Verified on the unit** where not marked otherwise; one unit, stock system 00.01.00.

### 12.1 Trigger and sweep

- The SPU's 0x1004 bit 14 follows the slope with every analog trigger type: rising edge 0x04004a40, falling
  0x04000a40; pulse positive 0, negative 1 (the negative pulse also sets bit 4). OOS sets it with the edge trigger
  from mho-dev-33 on.
- The auto trigger is in the TPU: 0x226c bit 0 set with sweep AUTO (reads 3; 0 with NORMAL); 0x2270 = t1 and 0x2274 =
  t2 in 4 ns ticks, t1 = clamp(20 x tdiv, 200 ms, 1 s), t2 = max(5 ms, min(20 x tdiv, 1 s) / 2, holdoff). Seen exactly:
  1 us/div 200 ms / 5 ms, 1 ms/div 200 ms / 10 ms, 20 ms/div 400 ms / 200 ms. 0x4020 follows the sweep in bits 7 and
  11 (AUTO 0x6080, NORMAL 0x6800). 0x4060/0x4064 never change (0x4c4b40 / 0x61a8).
- The TPU's time units: holdoff 4 ns (100 ns: 25, 1 us: 250, 8 ns: 2), pulse width 1 ns (100 ns: 100), the idle time
  of the Nth-edge trigger 4 ns (1 us: 250). OOS's DHO800/DHO900 conversion scaled by 1.6 at 2 GHz gives the same.

#### Analog pulse on the own path

The configured session accepts positive and negative pulse width, with greater-than, less-than or within-range
conditions on an acquired analog source at up to 500 MSa/s. Pulse uses the source's DC trigger coordinates even if
Edge kept AC coupling: the level includes the vertical offset, and the level words use directions A=1 and B=0.
Pulse selects IIR code 0 on that source. Positive pulse uses comparator bank B for both event inputs, with
qualifiers 1 and 0 and pattern codes 2/0, 1/0. Negative pulse uses bank A for both inputs, with qualifiers 0 and 1
and patterns 2/1, 1/0. Engine A's selector is 0, 1 or 2 respectively; the analog bypass and mode fields are zero.
Engine B is not written.

The two width arguments run from 1 ns to 10 s. The encoder rounds each up to 250 ps, adds 0.5 ns, then truncates to
whole nanoseconds. It sends both low words followed by their packed high halves. For a single-bound condition,
only its active bound controls the match; the encoder keeps the other bound unless it must move it to keep the
pair ordered, within the accepted interval. Within-range requires two distinct ordered values in the encoded
units. The screen and SCPI share a binary32 time model; at long durations that model cannot distinguish adjacent
nanosecond values. The register unit does not establish physical timing precision.

The session loads the pulse words after the capture's last stop. On return to Edge it restores both level words,
the edge IIR even if the coupling did not change, holdoff and the complete edge engine sequence at that boundary.
It preserves B's source and pattern for rising and falling, and replaces them for either-edge. It does not write
R, the Nth counters, or the shared FSM controls. The stock convention associates the trigger with the terminating
crossing (falling for positive pulse, rising for negative). Actual width-counting origin, equality, retained-field
behavior and trigger-to-sample registration are **not yet verified on hardware**.

### 12.2 Start

**Verified on the unit** (hp197's MHO98, mho-dev-32, under OOS): `mho-start` with a recipe without its `link` phase
(no 0x2003c pulse, no 0x200xx words, no 0x10120 pulse) measured the probe compensation signal on CH2 (0 to 0.32 V) in
all three acquisitions. **Assumed:** the 0x20000 block is not needed for the ADCs' read-out. The stock start's ADC
part does not write it either (section 4): it is the generators' serial DAC link (12.5). So neither `mho-start` nor a
setting of the acquisition thread writes it any longer (up to mho-dev-70 every setting wrote the recorded 0x200xx
words again); the generators' start of oos-ui sets it up once, before the first acquisition. **Not yet verified on
hardware.**

### 12.3 Acquisition

- Roll: with ROLL on the stock system rolls from 50 ms/div on (1 M points): 0x4008 bit 17 set (0x0880d101 to
  0x0882d101); 0x11fc 1000 to 100 with one channel, 50 with two; 0x1154 0x4c3 to 0xc3 (bit 10 cleared) at 50 ms/div,
  0x3 at 100 ms/div; 0x1170 0x40000001 to 0xc000000a (bit 31 and a ratio of 10), 0xc0000014 with two channels. On
  entering Roll the stock system asks for a record of at least 1 M points (its depth rules may limit it), and it
  reads the record out in a framing of its own, not that of an ordinary record; how is not yet described here (OOS rolls in software, section 11). The scan mode (ROLL off) was
  refused over the remote commands, so its words are not seen.
- Peak detect: 0x1004 bit 1 (1 ms/div: 0x04004a84 to 0x04004a86), not set at 4 GSa/s; the stock system also changes
  the acquisition delay code in 0x1328 bits 15:4 from 13 (Normal) to 15 (Peak), which a plan does not do yet
  (`settings::PEAK_1004`). Average: 0x1004 bit 3, 0x10b0 = the number of averages - 1 (16: 0xf, 256: 0xff); the stock
  system writes max(count - 1, 1) with the subtraction wrapping, so a count of 0 gives 0xffffffff and 1 and 2 give 1.
  High resolution sets no bit of 0x1004 but runs the digital filter (0x1098 1 to 0).
- Counted Average Single, on the own path only: stop and pulse 0x10b4 from 1 to 0 before applying the shot's
  configuration. At each arm, retain the normal capture stop, check the existing readable bit (0x4080 bit 30)
  low before dispatch, and require it high with base and current both zero after dispatch. The upper bound is
  programmed to zero. Retain the normal playback stop and read and decode exactly one record. Do not clear the
  accumulator, reapply configuration or play a second time between these cycles. Neither the readable bit nor
  the indices identify the accumulator's update count. The software count is conditional on qualification of
  the exact path; it is not a hardware trigger counter. One cell is enabled, the CH1+CH4 bench fixture of
  G-ACQ-33 on its measured unit ([mho.md](../mho.md)); every other Single stops at its first readable record.
- Depth: 0x10e4 = depth, 0x1118 = depth + 56 (1 k, 10 k, 100 k points). 0x1118 is the selected memory length + 56,
  which is the depth in these settings; where the two differ it is the memory length, not the depth.
- 50 ohm changes, of the FPGA's words, only the channel's gain and offset (0x14c8 0x41d to 0x42f, 0x14d0 0xfffffc52
  to 0xfffffa1f); no SPU word of its own. The front end's words are section 11's.
- Zoom: the stock system writes each lane's zoom offset to 0x14f8 + 4k and its zoom gain to 0x1508 + 4k (k the lane,
  0 to 3), the same layout as on the DHO800/DHO900 (afe-settings.md 4.1): in every pass of the stock system's
  address-labelled writes the eight words are the four offsets, then the four gains, never gain and offset
  alternating, and with zoom off they are the main gain and offset words. With CH1 and CH4 on (run mask 0x9)
  and zoom off it writes the four gains first, then the four offsets; the order of its other paths is not known. Read back under the stock system they look like gain and offset alternating every 8 bytes, the layout
  OOS wrote up to mho-dev-70 (`settings::slot_words`); a read of these words does not show what was written to them.
  A plan now writes the zoom words at the stock system's addresses and sets them to each slot's main words, not to
  the recording's read-back (`settings::zoom_like_main`), in address order (offsets before gains); so does the
  snapshot's start (section 10, step 4), and its read-back leaves the zoom words out. OOS shows no zoom
  view of the board's, so nothing on its screen shows them. **Not yet verified on hardware.**

### 12.4 Measurement and analysis blocks

- Counter: the gate in 4 ns steps (1 s: 0x0ee6b280, 0.25 s: 0x03b9aca0; the DHO800/DHO900 count 6.4 ns). DVM: 0x2244 =
  0x38, as on the DHO800/DHO900.
- Logic analyser: on with 0x4008 bit 26. Thresholds in 0x12d4, low half pod 1, high half pod 2: zero + V x 166 (pod 1)
  or 168 (pod 2) codes per volt (1.4 V: +232 / +235, 5 V: +830 / +840; the DHO800/DHO900: 310). Deskew 0x128c = 283
  with one channel; the read-out window 20 times as long (0x1100 0x29e1 to 0x3465c). 0x1280 gets bit 3. At 0 V on
  both pods 0x12d4 reads 0x122a123e (pod 1 0x123e, pod 2 0x122a; 1.4 V 0x13151326, 5 V 0x1572157c): one unit's
  calibration, another's may differ by a few codes. The stock
  system reports 1.25 GSa/s for the digital channels with the analog ones at 1 GSa/s.
- Mask test: 0x6110 = 0x00100000 for CH1, rule words in 0x6114 with bits 31:28 = 0xf; the frames tested and failed in
  0x6120 and 0x6128 (they follow the stock system's totals and clear on its reset). 0x610c, 0x4020 bit 15 and 0x4068
  not settled.
- Bode plot: 0x5000 = (output - 1) << 4 | (input - 1) (0x10 for CH1 to CH2); the frequency as a phase step
  0x5008[15:0]:0x5004 = f x 2^48 / 250 MHz (9.1 kHz read during a 1 to 10 kHz sweep); 0x503c **assumed** the
  integration length; 0x5018[31:16] counts the points; 0x501c..0x5038 change with every point. 0x6058 bit 0 read 0
  every time.

### 12.5 Generator

Generator 2's words are generator 1's moved by 0x100000 (output 0x50004, amplitude 0x20020, offset 0x10108), its
waveform memory from 0x200000, its relays `:AFG:RELAY:CH2:...` on the same microcontroller. **Verified on the unit**
(hp197's MHO98, generator 2 into CH2 at 1 MOhm, 1 kHz 1 Vpp, this oos-ui over mho-dev-49): sine 1.017 Vpp 1.0004 kHz
rms 0.353 V, square 1.064 Vpp 999.999 Hz, ramp 1.008 Vpp rms 0.288 V, pulse 1.020 Vpp, noise 0.92 Vpp rms 0.130 V,
DC 0.3 V 0.307 V; the offset word 0x10108 = 0x5501000 at +0.5 V. Both together, generator 1 a 1 kHz square into
CH1 and generator 2 a 2.5 kHz sine of 0.6 Vpp into CH2: 1.037 Vpp 999.9995 Hz and 0.615 Vpp 2.4998 kHz; generator 2
off left generator 1 unchanged (1.036 Vpp).

- Output: 0x40004 bit 0. Amplitude: 0x2001c, 16 bits of the full scale, linear within a relay gear (1 Vpp 0x7b0a,
  2 Vpp 0xf60d in the gear with every relay off). Offset: 0x10100 bits 31:16, a PWM code (0 V 0x0481, +0.5 V 0x0550,
  -0.5 V 0x03b3), bits 15:0 kept. **Seen on an MHO954** (issue #4): the stock system's recording holds 0x10100 =
  0x3fff3fff (an MHO98's: 0x047e1000), and OOS's 0x0481 put the output 2.1 V low; its offset's zero and slope there
  are not known yet.
- Frequency: a phase step through the waveform memory, f / 250 MHz x (2^51 - 1), low 32 bits in 0x130028, the rest
  in 0x13002c (1 kHz: 0x2_18def416). Noise: 0x13006c = 1 and the step fixed at 0x20_00000000 (one sample per clock).
  0x13007c = 1 with square, 0 with every other shape; the square's duty cycle changed none of the words of 0x130000.
- Highest frequency per shape. **Verified on the unit** (an MHO954, issue #4, mho-dev-95 with the caps raised in
  `/oos/limits.conf`, 1 Vpp, an inline 50 ohm terminator, CH1 at 100 mV/div): a sine on both generators at 10, 50 and
  100 MHz, each at the frequency set and clean, with 488 to 490 mV peak to peak at 10 MHz, 441 to 448 mV at 50 MHz and
  391 to 399 mV at 100 MHz (the terminator halves the amplitude; the fall is about 20 % at 100 MHz); generator 1's
  sine at 25 MHz 470 mV; its square at 10 and 25 MHz 600 and 581 mV with ringing on the flat parts (rise 3.5 and 4.9
  ns), its ramp 470 and 467 mV and its pulse 597 and 576 mV at the same frequencies, all at the frequency set. Above 25 MHz
  (mho-dev-96 with the caps raised by hand): a square at 50 MHz at the frequency set but with a duty of 34.8 % and no
  flat parts (5 table points per period), a ramp at 100 MHz without a ramp (2.5 points) and a pulse at 100 MHz
  measured as 50.0 MHz with a duty of 22 % (the pattern repeats every second period). Not measured: noise and the
  arbitrary wave above 10 MHz. From mho-dev-96 the caps are 100 MHz for the sine, 25 MHz for square, ramp and pulse, 10 MHz for the rest, for both generators.
- Waveform memory: 0x100000 to 0x107ffc (generator 2: 0x200000), 16384 signed 16-bit samples, two per word (the
  earlier one in bits 15:0), one period at full scale; the amplitude word and the scale words 0x130048 and 0x13004c
  scale it. It reads back 0. **Verified on the unit** (hp197's MHO98, mho-dev-37, generator 1 into CH1 at 1 MOhm): with
  the memory as the start leaves it the output stays at the offset whatever the words above say; after 8192 words of
  a square (first half 0x7fff, second half 0x8001) written with the output off, 1 kHz at an amplitude word of 0x7b08
  read 1.08 Vpp and 1.000001 kHz. With the memory cleared first and oos-ui loading it: square 1 Vpp at 1 kHz 1.034
  Vpp and 1.000000 kHz, 2 Vpp 2.094 Vpp, 0.5 Vpp at 10 kHz 0.528 Vpp and 9.99999 kHz, 1 Vpp at +0.5 V offset -0.04
  to 1.05 V; noise (a pseudo-random table) 0.99 Vpp, rms 0.15 V, mean 4 mV; DC (a table of zeros) at 0.3 V 0.304 V.
- Modulation. **Seen under the stock system** in an earlier recording (one setting each): AM 100 %, 100 Hz: 0x130070 = 0x9, 0x130048 = 0x13004c = 0x3fff,
  the rate 0x13000c = 0xd6bf94d5; FM 100 Hz: 0x130070 = 0x11, 0x130050 = 0x0d6bf94d; PM 90 degrees: 0x130070 = 0x21,
  0x130054 = 0x4000. **Seen on an MHO934 under the stock system** (`tools/mho-modulation.py`, issue #1019, generator 1;
  generator 2 the same at 0x230000), AM over its range:
  - 0x130070: bit 0 modulation on, bit 3 AM (9); bit 4 FM (0x11) and bit 5 PM (0x21) as above. Modulation off:
    0x130070 = 0, 0x130048 = 0x7fff, 0x13004c = 0.
  - Depth m (1 = 100 %): up to 100 % 0x130048 = 0x3fff and 0x13004c = trunc(0x3fff x m) (1 %: 0xa3, 10 %: 0x666, 25 %:
    0xfff, 50 %: 0x1fff, 75 %: 0x2fff, 100 %: 0x3fff). At 120 %: 0x130048 = 0x3a2e (0x7ffe / (1 + m), rounded) and
    0x13004c = 0x45d0 (0x7ffe less 0x130048), and the amplitude word (generator 1: 0x2001c, 0xb324 -> 0xc50e) is
    larger by (1 + m) / 2.
  - Rate: the 64-bit word {0x130010, 0x13000c} = f / 62.5 MHz x (2^51 - 1), seen at 2 mHz (0x11979), 1 Hz, 10 Hz, 100 Hz
    (0xd6bf94d5), 1 kHz (0x8_637bd05a), 10 kHz, 100 kHz and 1 MHz (0x20c4_9ba5e353). Modulating noise: 0x13000c = 0 and
    0x130010 = 0x80, whatever the rate set.
  - The modulating shape (sine, square, triangle) changed no word of the block: it lies in memory outside it, which
    reads back 0, so where it goes is not known. The stock system refused `RAMP` and `NRAMp` as modulating shapes
    (-222) and `PULSe` as a carrier. A noise carrier switched the modulation off.
  - The carrier's frequency changed the amplitude word at the same amplitude setting.
  - `:SOURce1:MOD:TYPe FM` and `PM` were taken without an error and the unit went on answering AM when the modulation
    was off; with the modulation on first the type switched (second recording, tool v2). FM and PM, **seen on the
    same MHO934** (generator 1; generator 2 the same at 0x230000):
  - FM: 0x130070 = 0x11. The deviation is the 64-bit word {0x130054, 0x130050} = trunc(dev x 2^47 / 62.5 MHz): 1 Hz
    0x225c17, 10 Hz 0x15798ee, 100 Hz 0xd6bf94d, 1 kHz 0x8637bd05, 5 kHz 0x2_9f16b11c, 10 kHz 0x5_3e2d6238. The rate
    words are AM's. On generator 2 the unit kept a deviation of 5 kHz and 10 kHz at 2 kHz with a 10 kHz carrier.
  - PM: 0x130070 = 0x21. The deviation is a 48-bit phase {0x130054 bits 15:0, 0x130050} = trunc(deg / 360 x 2^48), so
    360 degrees wraps to 0: 1 degree 0xb6_0b60b60b, 15 degrees 0xaaa_aaaaaaaa, 45 degrees 0x2000_00000000, 90 degrees
    0x4000_00000000, 180 degrees 0x8000_00000000. The rate words are AM's.
  - Modulating shapes (sine, square, triangle) changed no word in FM and PM either; some words of the block (0x13008c,
    0x1300a0, 0x1300a4, 0x1300b0 and the same for generator 2) change by themselves at random steps (status).
  - Amplitude word of generator 1 for 1 Vpp at 1 kHz to 100 MHz (a sine, 10 kHz 0x7c29): 100 kHz 0x7ba5, 1 MHz 0x7ce5,
    5 MHz 0x7d32, 10 MHz 0x7ea4, 20 MHz 0x804c, 30 MHz 0x8193, 50 MHz 0x8652, 70 MHz 0x8d54, 100 MHz 0x8ab2: the stock
    system raises the word with the frequency (by 12 % at 100 MHz) where OOS keeps it.
  - Amplitude and offset: the amplitude word at 10 mVpp to 20 Vpp (0x7dcf, 0x5010, 0xc871, 0x7d96, 0x4f4a, 0xc635,
    0x7c2a, 0xf850, 0xb32b, 0x706f, 0xe172 at 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10, 20 Vpp) steps in each
    gear of the relays (not seen here: they are set over the board's controller). The offset code (0x10100, bits
    31:16) at 1 Vpp: 0 V 0x047a, +0.3 V 0x04f5 (123 codes, as on the MHO98), -10 V 0x0319, -5 V 0x03c2, -1 V 0x02df,
    +1 V 0x0615, +5 V 0x0537, +10 V 0x05df: not monotonic, so the offset also changes gear (the first recording's 11
    codes for 0.3 V were taken with the amplitude gear the unit happened to have).
- At a restart of the stock program the board's microcontroller is asked for its identity (it answers as AFG,
  version 00.01.06) and for the DAC's registers 0x64, 0x6c and 0x6d (1, 0xc007, 0x90); no DAC set-up is sent, only one
  DAC value (0x02, 0x2082). So with the board powered the DAC keeps its set-up; its state right after a cold power-on
  is not yet seen.
- Start: generator 1's and 2's words share a serial DAC link to the DAC, set up in the block 0x20000 to 0x20818
  (with the amplitude words 0x2001c and 0x20020 in it). In each of the stock system's starts the generators' start
  writes its 17 words (0x20008 to 0x2002c without the amplitudes, 0x20400 to 0x2040c,
  0x2080c to 0x20818, then 0x20004 last; with them 0 into generator 2's amplitude 0x20020, which OOS leaves to the
  generator's own words) four times, each followed by 0x10120 = 1, then 0 with no wait between: the DAC sync request.
  The ADCs' start writes none of it (section 4). What the words set is not known; their values are
  the unit's own snapshot's (`afg::LINK`, OOS ships none). OOS's generators' start (`afg::link_start`, run by the
  acquisition thread of oos-ui once when it starts, before its first acquisition and whether an output is ever on)
  writes them once in that order, then the sync request; **assumed** that once is enough, as the four passes write the
  same words. Up to mho-dev-70 `mho-start` wrote them in its ADC start, in address order, after a pulse of 0x2003c
  and with 0x10120 held at 1 for 50 ms (the stock system does that only when it leaves its low-power mode). The
  stock starts that show the four passes inherit a configured FPGA; whether one pass is enough after OOS's load of the
  FPGA is not known. A capture of the stock cold start (section 10, recipes) is replayed as recorded and may itself
  write the block, 0x2003c and 0x10120; `mho-start` says how many of its steps do, so that a run can tell. When the
  window cannot be mapped at the start, the words wait and go out before the first generator's words; a snapshot
  without them is said again whenever an output goes on. **Not yet verified on hardware.**
