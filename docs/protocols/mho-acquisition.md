# MHO900 acquisition: start-up, registers, read-out, measurements

Status: OOS's own start (ADR 9001, [mho.md](../mho.md)). Sections 1 to 8 cover the acquisition board,
its start-up sequence and the parts OOS drives. Section 9 describes further blocks. **Assumed** marks
an interpretation. A hardware observation alone does not qualify the corresponding OOS operation.

In one sentence: the main board, the register window, the read-out path and the sample format are the DHO's; the
start-up of the board, the ADCs and their clock, the front ends and the mask block are new.

## 1. Start-up of the acquisition board (required order)

The sequence below describes the board protocol, including paths OOS omits. The OOS checks in each
subsection take precedence: in particular, a failed DDR or training check stops initialization.

The start sequence reads the board's **hardware code** first (a GPIO strap driver, `hdcode`), and several steps
depend on it. Code 1 is an early board; codes 2 and up are later ones.

| # | step | how |
|---|---|---|
| 1 | hardware code | `/sys/class/hdcode/hdcode_dev/hdcode_value` (0 when the driver gives none) |
| 2 | fan | code 1: an on/off line; codes 3 and up: PWM1, `pwm-fan` (as in OOS's device tree) |
| 3 | ADC supply | GPIO0_A1 (gpio 1) = 1 (not on code 1) |
| 4 | front-end supply | GPIO0_A2 (gpio 2) = 1 (not on code 1) |
| 5 | Ethernet PHY | Motorcomm driver, link down and up again |
| 6 | sample clock | a **TI LMK04826** on a GPIO 3-wire bus (`/dev/spi_3wires`), one register table per hardware code (codes 1, 2, 3 and up) |
| 7 | FPGA supply | GPIO1_A0 (gpio 32) = 1 |
| 8 | FPGA image | a Kintex-7 in slave serial mode: PROGRAM_B, INIT_B and DONE on GPIOs (`/dev/spi2k7_ctl`: GPIO1_B5, GPIO2_C7, GPIO2_C4), the bitstream streamed over SPI (`/dev/spidev1.0` or `/dev/spidev5.0`: on code 3 the device tree enables only spi5 with its spidev, and `/dev/spidev1.0` is not there; `/dev/spidev5.0` on code 1); then 5 s |
| 9 | PCIe | `pcie-rockchip`, then `xdma`; when no `/dev/xdma0_*` appears, both are unloaded and loaded again, up to 10 times |
| 10 | front-end bus, generator | the AFE bus on GPIOs (`/dev/spi_simulate`, one chip select per channel, 24-bit frames: section 7); the generator board on `ttyS4` (codes 2 and up) |
| 11 | others | DAC range driver, LA probe detect GPIO3_D0 (gpio 120, input), front-end overload inputs (`afe_rms`) |
| 12 | application | per channel the front-end init, the SCU init, the ADCs and their data lines (section 4), then the generators with their serial DAC link (section 9.5) |

The clock tables are TI register words: 136 lines `R<n> 0x<aaaadd>`, 24 bits = register address (bits 23:8) and data
(bits 7:0), the fields apart by a tab; the first line, a reset of R0, carries a label: `R0 (INIT)` then `0x000090`
(verified on a unit: the bring-up's error on an MHO98, GitHub issue #4). Hardware codes 1, 2 and 3 or higher use
different tables. OOS supplies its own table for codes 3 to 11 (section 1.1) and refuses codes 1 and 2.
The bus: chip select gpio 50
(active low, idle high), clock gpio 49 (idle low), one data line gpio 51, and `sysref_reset` gpio 54, left at 0
after the pulse. The clock bus needs these four lines and no others. gpio 52 (GPIO1_C4), listed
as `reset` beside them, is the DSI panel's reset, as on the DHO: under OOS the panel driver holds
it, and the bring-up's request for it failed with "Resource busy" on an MHO98 (verified on the unit, GitHub issue #4).
The frame is assumed to be the data sheet's (TI SNAS605AS, the LMK0482x family).

The chip is an LMK04826: its ID registers read the family's product ID (0x004, 0x005: 0xd0 0x5b) and vendor ID
(0x00c, 0x00d: 0x51 0x04) and the LMK04826's mask revision (0x006: 37; the LMK04821 reads 36, the LMK04828 32), the
values of the data sheet. Before it writes the table, the clock driver reads these five registers and stops, writing
nothing, unless each holds that value. Then it sets `sysref_reset` to 1 for 1 ms and back to 0 (where the line goes
on the board is not known), and sends the table's words in file order, about 10 us apart. The tables set bit 4 in
the words of register 0 (`R0 (INIT)` 0x000090 with the reset bit 7); bit 4 is `SPI_3WIRE_DIS`, which turns off the
3-wire mode the chip is read back through. The clock driver clears it in every word of register 0, so the first goes out as
0x80, a reset that keeps the 3-wire mode. After the table it reads 0x16e (`PLL2_LD_MUX`, what
the Status_LD2 pin shows) and 0x183 (bit 1 the PLL2 lock detect, bit 2 a latched loss of that lock, bit 0 the clear
bit of the latch) and logs them, 0x02 at every start (PLL2 locked, no loss latched); it goes on whatever they read.
Under OOS:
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

Clock plan for codes 3 and up (assumed where marked):

| part | setting |
|---|---|
| mode | single loop (data sheet 9.4.3, table 8): PLL1 powered down, the reference on OSCin straight into PLL2 |
| PLL2 | reference divider 1, the doubler on, prescaler 2, feedback divider 50: the VCO (VCO0) at 200 × OSCin. The timing fits a 2 GHz VCO and so a 10 MHz OSCin (assumed: neither is measured; 2 GHz is above VCO0's guaranteed 1840 to 1970 MHz) |
| DCLKout2 | ÷8 (250 MHz at 2 GHz), LVDS, with duty cycle correction |
| DCLKout4, SDCLKout5 | ÷20 (100 MHz), LVPECL 1600 mV; the same device clock, LVDS (the FPGA's control clock, which its count at 0x1210 needs: section 4) |
| DCLKout6, SDCLKout7 | the VCO (2 GHz), LVDS; the same device clock, LVDS (consumer not known) |
| DCLKout8, SDCLKout9 | ÷2 (1 GHz), LCPECL; SYSREF, LCPECL |
| DCLKout10, SDCLKout11 | ÷16 (125 MHz), LVDS; SYSREF, LVPECL 1600 mV |
| OSCout | the buffered OSCin, LVCMOS |
| groups 0/1, 12/13 and SDCLKout3 | powered down (SDCLKout3: format off) |
| SYSREF | the pulser, with requests from the SYNC/SYSREF_REQ pin enabled (continuous pulses while it is asserted) and SYNC_MODE 3 (a write of SYSREF_PULSE_CNT starts a pulse train); divider 320 (6.25 MHz); the local SYSREF digital delay two VCO cycles in every group; no divider is reset by SYSREF (every SYNC_DIS bit set) |
| status pins | Status_LD2 the PLL2 lock detect (which makes the lock bit of 0x183 valid), Status_LD1 the PLL1 lock detect (low), both push-pull |

Which device each output feeds is not known (the connections remain uncertain); the code names leads (the ADCs'
sample clock on DCLKout6, the generator DAC's clock and SYSREF on DCLKout8/SDCLKout9, a transceiver reference and
SYSREF for its link on DCLKout10/SDCLKout11, the second ADC's sample clock on SDCLKout7), all assumed. A field the
plan does not set: a value the data sheet requires is written so (the fixed registers 0x145, 0x171, 0x172, the
LMK04826's OPT_REG values, the PLL2 lock window, SYSREF_CLR cleared); a field without effect in this mode (PLL1, its
inputs and holdover, the fields of a powered-down output, delays not used) keeps its power-on default or is turned off;
where the data sheet's own definition calls for a value, that value. Where the data sheet leaves a choice open and
nothing explains one value over another, the table takes the fixed value, named with its field: the local
SYSREF digital delay `SDCLKoutY_DDLY` (two VCO cycles), `SYNC_MODE` 3, DCLKout8's glitchless analog-delay power
`DCLKout8_ADLYg_PD` 0. The ten registers the CPU writes outside the data sheet's register map (0x102 + 4·X
of each group, 0x55; 0x189 to 0x18B, 0) are written in order: their meaning and reset values are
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

The bring-up (`oos-fpgad bringup`, docs/mho.md) and the own start (`mho-start --own`) write OOS's table on hardware
codes 3 to 11; neither reads the unit's table. Codes 1 and 2, whose PLL2 and outputs differ from code 3's and for which
OOS has no table, are refused before anything is switched on, as is any code outside 1 to 11. Only the bring-up takes
`--clock-table FILE`, a bench A/B: it writes FILE instead (a file that reads and parses; a malformed line is named by
its number only), and an option given without its value is refused; every other command refuses `--clock-table`. The
unit's table is compared with OOS's only by `oos-fpgad clock-table --compare FILE`, a bench tool (above).

The FPGA image is chosen by the hardware code; the file is the unit's own under `/rigol/FPGA` (OOS may read it at run
time, it cannot ship it, ADR 0013):

| hardware code | image |
|---|---|
| 1 | `sparrow3_K160T.bit` |
| 2 to 7 | `sparrow3_RT688.bit` |
| 8 to 11 | `sparrow3_K160T_LR.bit` |

### 1.2 The front ends' set-up: OOS's own image and the chips' efuse (hardware code 3)

The start sequence sets the four front ends up in step 12, after the PCIe mapping and before anything of the ADCs, one
chip after the other, CH1 first, each completely before the next. Per chip (the bus of section 7; in the order the
start sequence writes):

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

That is 327 writes and 85 reads of register 0 per chip. These transfers alone cannot confirm a successful
read. What the image's fields, the efuse words and the corrections do in the chip is not known: no data sheet
of the front ends is known.

**OOS's image** (`hal/src/mho/afe_init.rs`, `IMAGE`, `REG6_FIELDS`, `REG7_FIELDS`) is its own source of the words
the start sequence writes, every field with its name and what it does as far as that is known (the range fields, the
zero and bandwidth corrections the calibration files fill, the filter triplet), in four classes:

| class | fields | what OOS writes |
|---|---|---|
| named | the high-impedance path's input bits of 0x23 and VGA code of 0x29 as its path select sets them; the buffer and high-impedance output bits of 0x2b; DC coupling in register 7 | the value the name gives |
| carried | three fields of 0x2a (SGA code, the bandwidth field `HIZSga2`, the zero comparator's input select) | the fixed values: 0x2a and 0x2b select the efuse word and bit, so every word of the efuse read is the start sequence's |
| fixed | bits outside every named field (0x20 bit 3, 0x2c bits 3:2, 0x2e bit 8, register 7 bits 10 and 6), and named fields at a value nothing explains (the bandwidth corrections of inputs 1 to 3 in 0x21 and 0x22, which stay on input 0; the zero-correction fields of 0x26, 0x27 and register 6; the bits of 0x26 the zero calibration sets; the zero calibration's VGA output select in 0x29; the ATT code of 0x29; MUX and the filter triplet of 0x2e, whose third code is never 0; the bandwidth field `HFINv` of 0x37) | the fixed value, each field naming what is known of it and the gap that records what is not |
| efuse | the whole words of 0x2f to 0x34 | the initial placeholders, until the chip's corrected words replace them in step 6 |

A bit in no field is 0, as in the specified words. The filter triplet's third
code, 0x2e bits 5:0, is never 0: with 0 there no filter path is selected and the input does not reach the ADC. On an
MHO984 CH4's first acquisition then read a constant level; each code 1, 2, 8 and 11 passed the probe compensation
square, the triplet (3, 3, 11) passed it in full, and the image's other fixed bits made no difference at that
setting.

**Efuse safety.** Programming may be permanent. The read is **assumed** to leave the efuse unchanged;
the silicon behavior outside this sequence is unknown. Set the fuse type, select the word and bit,
and read register 0. OOS sends exactly the selection words in order, preserving the initial fields of
0x2a and 0x2b. It never sets 0x2b bit 12 or 0x2a bit 9 (tested in `afe_init`). Range, buffer, output,
zero comparator and bandwidth changes leave the selection fields alone. The six destination registers
keep their initial placeholders throughout the read.

**OOS checks**: each chip's efuse is read twice, each
time with the whole sequence of steps 1 to 5 (the image again before the second, so that it sends the same words), and
the two must give the same six words, else the chip fails before step 6. Bits 15:1 of register 0 must read the same in
all 85 reads of a pass and in both passes; a change fails the
chip after its pass ran to the fuse type cleared. A write or read the bus reports as failed stops at once (the bus
`afe_init::GpioBus` returns every line operation's error; its read is the 32-clock frame the CPU uses on this
bus). The first chip that fails ends the set-up; the chips after it get no set-up write (their register 0 was read
before), and the step says to power the unit off, as after any failed front-end access (a failed correction write leaves
the corrected words before it written). No efuse validity test exists: an all-zero word is no reason to refuse it, and
plausible words do not show a good transfer. So the second pass and step 6 are the setup of the chip; the
first pass is the same without step 6.

`oos-fpgad bringup --hw-code 3 --until afe` runs it after `pcie` (docs/mho.md): register 0 of each chip before and
after (bits 15:1; it shows no set-up, section 7), a line per chip with its counts (648 writes, 170 reads), the efuse
words only with `--values` (they are the unit's). **Verified on the unit** (an MHO984, hardware code 3): 4 of 4
front ends, each efuse read twice and agreeing.

### 1.3 The ADCs' start: OOS's own bootstrap, the corrections, the training, QADC (hardware code 3)

After the front ends initialize the ADCs in this order (step 12):

1. **the bootstrap**: 110 words, each written to ADC 0, then ADC 1, before the next, raw (without the per-register XOR
   mask the CPU applies elsewhere, section 4; `adc_start::invert`): a prologue of eight (0x63, 0x60, 0x5f,
   0x00, 0x0a, 0x0e, 0x0f, 0x0d), then a sweep up from register 0 to 0x6e that skips 0x5a, 0x5c, 0x5d and 0x68 to 0x6d
   (102 registers);
2. **its tail**: register 0 raw per ADC (they differ in bit 3), register 9 with a selector code per ADC in bits 14:12
   (5 and 4), register 8 with bits 3:0 cleared;
3. **the processing bootstrap and the DDR test**: ten whole-word writes (0x1000's acquisition reset, bit 0: 1, 0, and
   transmit reset, bit 4: 0, 1, 0; the coarse ADC gain 0x105c = 0x55555555, code 1 of the sample packer in lane mode 1;
   0x1010 bit 29, the last-transfer control; 0x1014's bit 0 and lane bit-range flags [23:20]; 0x4004 bit 31 set, then
   bits 31 and 2 cleared: the SCU's initialization), no read or wait between them; then (the start sequence sends its
   board notification and the generator MCU's reset request here, which OOS does not: nothing establishes that the
   acquisition needs them) the DDR-skip branch of the series-900 configuration (the five skip codes 0x1498, 0x14a0,
   0x14a4, 0x14ac, 0x14b4 read and logged, not applied; both memory resets, 0x1000 bits 2 and 3, low in one write) and
   the readiness test: 0x1008 bit 29 read once and, while clear, at most 200 more times 50 ms apart; bit 31 selects
   block RAM as a fallback. OOS stops on timeout and does not select it;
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
   the tap inside the run. A right-only search can select a tap outside the run by counting from the
   centre. Per ADC the start writes its selection and each line's tap (three writes), then checks every line at its
   applied tap (below, "What OOS adds"). The selection correction has synthetic coverage only;
8. **the core alignment** (0x1014's configuration byte 0x14, data mode 4, a synchronization; per ADC the alignment
   word 0x1020 disabled; per ADC four observations from 0x1030 at 0x1014 bits 9:8 = 0 to 3; selections from bytes 0
   and 2 of the first, each modulo 4, a 2 that has a larger code than the other ADC's becoming 4 everywhere; per ADC
   the selections, then the enables; one word of 0x1020 serves both ADCs): the steps and the rule of the core alignment
   (section 4, "Core alignment"; `datalines::core_align`), using the shared
   register words;
9. **QADC**: bit 14 of 0x13 + 8k on all 16 cores, then per core bit 6 of 0x16 + 8k polled until it reads 1 and the
   enable cleared;
10. data mode 4, the core alignment again, 1 ms.

The transfers alone do not guarantee that the SYNC scan, training, alignment or QADC succeeded.
OOS checks the results before continuing. In particular it never applies taps from a failed scan.

**OOS's bootstrap** (`hal/src/mho/adc_start.rs`, `BOOTSTRAP`, `TAIL`) is its own source: every word is composed of
fields, each with the meaning known for it or with none, in five classes. These are the 110 words the start sequence
writes.

| class | fields | what OOS writes |
|---|---|---|
| named | data modes 1 and 4 of 0x0d's prologue and sweep, the QADC enables off, the core delays 0, the output codes 0, the input mux of ADC channel mode 3 (CH4) in 0x54 and 0x55 | the value with that meaning |
| replaced | core offsets and gains, sample clocks, clock delay, SYNC delay, reference, register 9's selector field | the bootstrap's value, a fixed value without a meaning of its own, held until a later step of this start writes the field again (the corrections, the SYNC scan, the tail) |
| fixed value | words and fields without a known field or meaning (the per-core registers 0x10 to 0x12 and 0x17 + 8k, 0x02, 0x03, 0x0a to 0x0c, 0x0e, 0x0f, 0x50 to 0x53, 0x56 to 0x59, 0x5b, 0x5e, 0x66, 0x67, 0x6e, the rest of registers 0, 6 to 9, 0x0d and 0x16 + 8k) | the fixed value: the owner's decision for ADC words that are needed and unexplained (the build's gap G-ACQ-1) |
| OTP control | 0x5f to 0x65: 0x5f's commit-strobe candidate (bit 12) clear and its fuse type set; 0x60's access mode, start-strobe candidate (bit 2) and bit 3 at the levels the start sequence writes, its read-select candidates (bits 4, 12) clear and an operating code with no known role; 0x61 (the **assumed** read-only OTP result) and 0x62 written 0; 0x63 with two set-up bits and address 0; 0x64's program enable and data load (bits 13, 14) clear; 0x65 clear | exactly the specified words in the required order, with the **assumed** bit roles of the ADCs' OTP and fuse registers as their meaning (the owner's decision; the build's G-ACQ-11) |
| code | register 0 bit 3 (set for ADC 0 only), register 9 bits 14:12 (5 and 4), register 8 bits 3:0 cleared | the start sequence's values, meaning unknown |

By entries (buckets, not counts of explained values): 29 with named and replaced fields only, 43 with a fixed value
set, 28 fixed value 0, 10 OTP control. Every entry is written; leaving one out waits for a
necessity test at the bench.
The sample-clock writes of the corrections keep a byte of starting words of registers 4 and 5 that differ from the
bootstrap's (`SAMPLE_CLOCK_SEEDS`), as in the start sequence. 0x1018 bits 31:30 and 11:9, whose value differs
between initialization writes, are 1 in the scan's taps 1 to 31 and 0 at its tap 0 and in the taps'
application: the purpose of these values is unqualified. The words of
0x1000 (bit 1 only), 0x1014 (bit 0 and the lane flags [23:20] for the bit range,
then the fields above), 0x1010, 0x1020, 0x105c, 0x1574 and 0x4004 are composed whole from the fields named; one
shadow of 0x1000 serves the resets, the memory resets and every synchronization (one word for all of them, as
in the start sequence).

**The OTP group's rules** (the ADCs' OTP may be permanent where it is programmed): programming, committing and
reading the ADCs' OTP and fuses takes sequences of its own (**assumed**); the start sequence makes none of them. OOS
implements none of them.
The identified program, commit and read-select bits stay clear in every word OOS sends; the other words of the group
are fixed, carried without a known meaning (0x61, 0x62, 0x63's set-up bits, 0x60's operating codes). Every ADC
transfer of OOS is encoded by `acq::adc_write` and `acq::adc_read`, which refuse 0x5f to 0x65 for every caller (the
bring-up, the own start, oos-ui); the bootstrap's ten words go through an encoder only `adc_start`
can call, each checked against the required word at its place (`adc_start::OTP_WIRE`, written apart from the fields), and
never with 0x64 bit 13 or 14, 0x5f bit 12 or 0x60 bit 4 or 12 set (`check_write`, `check_read`, run before every
bridge transfer and tested). OOS has no interface that sends a word of its own choosing to the bridge, and none of its tools reads the group. Written first after power-up, 0x60 bit 2 may be
an edge: it may be a
start strobe whose effect is unknown; initialization writes it so at every start.

**QADC** runs at every start and every low-power exit: it is **assumed** to be a calibration inside
the ADC (QITRIM); no irreversible step in it is known (it uses no register of the OTP group; re-sending its 32 writes on
a running unit left every register read unchanged and changed the interleave pattern, as a restart does). Whether its
effect is volatile, and what it does inside the ADC, are not known. OOS limits it to 2 s on a monotonic clock from the
first enable, checked after every poll (the start sequence's limit is 2 s too).

**OOS checks**: `cal_adc.hex` must pass its checks
(`/rigol/data`, then `/rigol/data/default`) and hold every mode-0 field within its field's range
before anything is switched on; every read of the `adc` step before it must come back valid, else no ADC word is
written; DDR that does not read ready within the readiness test's 201 reads stops the step,
with the time to ready reported otherwise; a bridge read without its valid bit stops at once; a SYNC scan without an edge
stops before the codes; a training without a reference, or with a line no window holds, stops after the scan and data
mode 4 with no tap applied; a QADC core not done within 2 s (monotonic) of the first enable stops with the outstanding
enables left set. After the taps OOS checks every line at its applied tap:
the scan's own test under the scan's conditions (both ADCs to data mode 2, a synchronization, per ADC its selection,
the calibration pulse and the feedback reads), but with each line at its own tap, then data mode 4 again; only writes
the scan makes. A line passes when its feedback bit holds the reference's level, which is what the window search
requires of every tap it counts; a line that fails stops the step before the core alignment, the lines named. A bridge
write is the command, 100 us, the command without its strobe, with
no wait after it, in the specified order; a read waits 100 us after each of its two words. Nothing is written
to clean up: the step says to
power the unit off. The scan's writes never depend on its reads, so a training that fails has sent the same words
as one that succeeds.

The start's report names, per ADC, the narrowest run at the applied taps and the line(s) that have it, and every
line's run at its tap (lines by index n, 0 to 27: lines 0 to 13 group 0, loaded with 0x1018 bit 28, 14 to 27 group 1,
bit 29, the one-hot line mask bit 12 + (n mod 14); checked in bit n mod 14 of the low halfword of 0x1024 or 0x1028;
which output pair of the ADC a line carries is not established).

**The repeated line check** (OOS's addition, on request: `--line-check-seconds N`): after a line check that passed on
every line, its judgements repeated for N seconds, both ADCs in turn, before data mode 4, with the check's own writes
only (a check that failed goes to data mode 4 at once and stops the start); each judgement is the calibration pulse and
the two reads of 0x1024/0x1028 in the test pattern. Per line it counts the judgements whose low-halfword bit does not
hold the reference's level and those whose high-halfword bit is set. What the high halfwords mean is not known (in the
training's scans they read 0 at every tap inside a window and carry bits only at the windows' edges), nor what
one judgement covers, so it counts failed judgements of the training pattern; it is not a bit-error rate of samples.
These registers provide feedback during training with the test pattern; whether they judge anything in normal data is not established, so OOS reads them nowhere else.

`oos-fpgad bringup --hw-code 3 --until adc-start` runs it after `afe` and `adc` (docs/mho.md), then reads every
register but the OTP group twice (census 3, as the `census` step reads) and compares it with the last word written to
each register (without the status bits and the bits that read otherwise on a running unit: register 9 bits 10:8,
0x0a bits 15 and 7), counts and register names only; the census stops at the first read that is not valid. With
`--repeat N` the ADCs are then restarted N times as the low-power exit restarts them (the supply cycle of section
4, the front ends' set-up, the reads of `adc`, the start and its census again); the starts are compared (the SYNC
codes, the taps, the alignments' selections, the narrowest runs and the narrowest line(s) of each start, QADC's time,
as counts and ranges) and one line
names each criterion of the stage met or not: every start completed, both alignments agreeing, every line passing at
its tap, census 3 valid, ten restarts; beside them the margin, OOS's report and no criterion: the narrowest run at the
applied taps per ADC (each line's own run of taps holding the reference's level that contains its tap, which a
left-only match can make narrower than the width its tap was chosen from), with a WARNING naming every line whose run
is under 9 taps. The training sequence requires 9 taps of its reference only and accepts every other line by its match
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
quarters 0 and 2, and the second supplies quarters 1 and 3. Bank 4 has no valid gain for
CH3+4's last quarter: gain calibration only fills banks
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

### 1.4 The first acquisition (hardware code 3)

OOS configures the first acquisition after the ADC start using the unit's calibration
and the formulas in `hal/src/mho/first_frame.rs`: **CH4
alone** (mask 0x8, lane mode 1, ADC channel
mode 3), 1 MOhm, DC, probe 1, **50 mV/div**, full bandwidth (effective selector 14: MHO954, MHO984, MHO98; 12 on the
MHO934, with its bank 2 and triplet (3, 2, 9), not run on one), **200
us/div, 10,000 points** (5 MSa/s), Normal, zoom, logic analyzer, mask and band limit off, an **edge trigger on CH4**,
rising, noise rejection off, holdoff 8 ns, NORMAL sweep (AUTO on request). The vertical offset and the trigger level
are the bench's choice (0 and 0 by default, the initial setting). In order:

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
3. **the edge trigger** (24 writes for CH4): CH4's level pairs (banks A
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

#### Fine scale and capture gain

The MHO900 own path draws each input at its display scale. The hardware takes the first gain on the
ladder that covers that scale at the connector. The comparison uses the screen's binary32 precision:
one representable step above a gain selects the next row. Only values outside 1 mV/div to 10 V/div
reach a display limit. The gain and the effective bandwidth select the offset calibration. The trigger
span is 4.5 divisions of the capture gain on either side of the trigger centre. A missing calibration
still leaves the owner unable to apply the setting.

Within one gain row, a fine adjustment changes the display magnification. The capture conversion
uses 7500 output codes per division at the row's scale. Using the display scale there would move
the DAC for a fixed offset, change the comparator code for a fixed level and assign different
voltages to the same samples.
OOS therefore programs the DAC and trigger exactly as for an explicit choice of that row. It converts
the captured codes to volts at that scale and applies the probe factor once. NORM describes the
screen encoding, so its increment follows the display.

The setup keeps the requested connector step and fine factor separately from the probe ratio.
At 1x, a request for 100 V/div saves the last step (10 V/div) and a factor of 10.
Recall restores the 100 V/div request and the screen stays at 10 V/div.
The setup stores the offset and selected trigger level in volts at the probe tip. Recall selects the
gain again and checks the voltages against the current limits. During STOP the setup describes
the next capture. Use `:WAV:PRE?` for the samples on screen.

For a unit check, stop on a 10k record. On a layout limited to 1M points at 200 µs/div,
request 100M. Expect `:SYST:HELD?` to include `:ACQ:MDEP,100000000,1000000` while
`:ACQ:MDEP?` still reports 10k. Repeat the request and check that the notice appears
only once. The depth mark and its reason should remain after the notice disappears.

At 50.65 mV/div with a 1x probe the expected gain is 51 mV/div. The frame conversion uses that gain
once. A saved reference keeps its samples in volts and the display scale at save time. For BYTE data
the expected `:WAV:PRE?` Y increment is 0.0016208 V per code in NORM and 0.001632 V per code in RAW.
RAW keeps the capture's gain, offset and probe factor across STOP edits. These are bench expectations
pending verification.

**Another vertical setting of CH4 on the configured board** (`Scope::change`; `set_offset` and `set_level` for the
offset or level alone). The hardware gain is a key of the 1 MOhm grid (`board::scale_ladder`: the 1-2-5 decades with their
fine steps, 1 mV/div to 10 V/div at the input, the Programming Guide's range with probe 1; a probe is the screen's
factor). Its record is the first key at or above it in the bank of the bandwidth class (section 1.1's selection;
selector 2 and bank 0 for the 20 MHz limit), read from the unit's files once (`first_frame::Book`) and checked before
it is used: the key the grid's, the selectors within their fields, a pairing of input gain and VGA with a defined
zero correction (input 0 with VGA 0 or 1, inputs 1 to 3 with VGA 2), a usable gain and coefficient, the
offset DAC's codes at the offset limits inside its range. With another scale or bandwidth, step 2's application with
that record (the triplet first only for another bandwidth: the CPU writes none for a scale change; the filter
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
  trim bits 15:12); the MHF low trim is 0x73, the code the start sequence uses in place of the stored word for every
  channel and input gain 1 to 3 at each start, and the row's first word (a DC trim) is not written, even at startup;
- the offset DAC's code from the record's zero and the coefficient of its input gain (`cal_lsb`).

Then the waveform gain's words when they differ (the record's gain, or GND), 0x1004's lane filter flags 23:20 for
another bandwidth (all four set for CH4's 20 MHz limit with CH4 alone;
 no FIR is enabled below 1 GSa/s with or without the limit), and CH4's level pairs from the new scale and
gain. DC and AC are register 7 bit 15 (1, 0), one write; GND writes nothing to
the front end and makes the waveform gain 0 with the offset word at the ground code `i32(f32(f32(offset) / f32(scale)) x
7500 + 32768)`, so the frames read 0 V (while that ground lies within the 16-bit codes; beyond them, an offset of more
than about 4.4 divisions, what the FPGA returns is not established). An offset alone is CH4's 0x28 in a bracket of its own, then the level pairs
(their codes hold the offset); a level alone the two pairs; a coupling alone writes no level pair (their codes do not
change). The limits: the offset within the input limit of the
record's input gain (±1, ±10, ±20, ±100 V for input gain 0 to 3; ±20 V for input gain 3 above 50 up to 200 mV/div)
and within the data sheet's range of the scale; with the calibration records' input gains the two are the same, the data
sheet's ranges (±1 V up to 65 mV/div, ±10 V up to 274 mV/div,
±20 V up to 2.79 V/div, ±100 V above); the level within 4.5 divisions either side of the screen's centre, `-4.5 x
scale - offset` to `4.5 x scale - offset` (the Programming Guide's range of the edge trigger's level); anything else is
refused before a write. Every change is made with no capture armed: the bracket's 0x1000 is also the acquisition's word,
and concurrent acquisition writes could interfere with a vertical change. A
front-end write or gear line that fails closes the bracket again and writes nothing more. The start configures DC; the
first target's own words (step 2) are this application at 50 mV/div with the triplet.

**Another horizontal setting of CH4** (`hal/src/mho/horizontal.rs`, `Scope::horizontal`; `start` takes one too): a time
base of the 1-2-5 grid, a depth selector and a horizontal position T (the time at the screen's centre relative to the
trigger), composed for CH4 alone (lane mode 1, maximum 4 GSa/s), Normal acquisition:

- the rate `min(4 GSa/s, trunc(trunc(D x 10^15 / S) / 10))` with S in fs/div, then the substitutions (20 to 10,
  40 to 25, 100 to 50, 200 to 125, 400 to 250 and 625 to 500 MSa/s, 1.25 to 1 and 2.5 to 2 GSa/s); `0x10d0` bit 15
  and the high-rate divider above 250 MSa/s, else `0x10d8` = 250 MSa/s over the rate; `0x1004` bit 2 below 500 MSa/s;
  the acquisition-delay code of the rate (6 at 500 MSa/s, 8 at 250 MSa/s, 13 at the others covered). The own path
  takes this rate where it is admitted (up to 500 MSa/s; 1 GSa/s for one input in Normal with an edge trigger and the
  input's Stray table); in Normal a higher one is taken at 500 MSa/s instead, never at 1 GSa/s, with the same depth: the
  record is then longer than the screen and the time base stays. Peak, High res and Average keep this rate and refuse
  one above 500 MSa/s;
- with Auto depth, compute visible points at the lane maximum and cap at 1,000,000. If the cap binds, derive the rate
  from the capped depth. After a rate substitution, recompute Auto depth from the new rate and the screen span. An
  explicit depth does not change. The own path's Auto in Normal, Average and High res starts from the highest rate
  admitted (500 MSa/s, or 1 GSa/s with the cell in Normal) instead of the lane maximum, which gives the record
  from 200 us/div (100 us/div with the cell) and the screen at that rate below (10k at 2 us/div); where that is fewer
  than 1000 points it takes 1k as an explicit depth, and a record that is not a whole thousand points (2500 at 500
  ns/div, half a sample a pixel) is taken up to the next one (3000, the window its whole record and its transfer a
  multiple of eight): OOS's choices, the stock system's Auto there is not known;
- the screen `T - 5 S` to `T + 5 S` and the record from `T0 = T - trunc(D x dt / 2)`: with q the smallest whole
  number of samples per pixel whose 1000 pixels cover the screen (`ceil(S / 100 / dt)`), the selected memory range is
  `L = min(1000 q, D)` points from `(D - L) / 2` whatever the position, with no fraction. Where `S / 100 / dt` is
  whole, L covers the screen exactly, for a full-screen window. Where it is not (a fraction of a
  sample per pixel, or less than one: 125 MSa/s at 5 us/div with 10k, 50 MSa/s at 1 us/div with 1k), the window is
  wider than the screen (7000 points from 1500; the whole record of 1000) and the host draws the screen from it, where
  FPGA interpolation would otherwise apply (Sinc below one sample per pixel, linear for a fraction), which OOS does not
  drive; Peak, High res and Average keep the windows of a whole number of samples per pixel. Sinc is 1 and linear
  interpolation is 1:1. Select the smallest exact divisor c of q that also divides L and leaves `q/c <= 1000`. The
  28-bit factor goes in `0x1170`/`0x1174`; bit 31 is set for `c > 1`. The transfer has `L/c` points per lane on a
  nominal `dt * c` grid, with no further rounding or interpolation; the trigger is at `(-T0 - start x dt) / (dt x c)`
  of it, which is `(5 S - T) / (dt x c)` where the window is the screen.
  `0x11f0`/`0x11f4` take that count rounded up to eight. The processing lengths include the view's compression
  divisor. OOS uses `L + c + 720` for main (`0x1100`) and `L + c + 592` for
  disabled zoom (`0x1104`), which copies main's L and c. OOS has no retained LA settings and takes the LA
  contribution as zero. The starts `0x1108`/`0x110c` take the memory start and the Sinc input lengths take
  `L + 56`. The compressed lengths remain unverified on hardware;
- the post-trigger points `ceil((D x dt + T0) / dt)` (a span of 0 taken as 1), the pre-trigger points the rest of D
  (at least 0), the post-fine delay `D x dt + T0 - post x dt`, which enters CH4's fine code `(7 dt + post-fine) / dt`
  (7 at a position of whole samples, 6 between two); the depth `0x10e4`, the allocation and frame cap from D, the
  frames of a capture from the frame-count limits; AUTO's interval and timeout from S.

The application is the scope configuration of a start at that setting from its acquisition words on, with nothing
armed: the acquisition, the horizontal words, the waveform gain, the mask unit off, the system words, AUTO's enable and
timers and the fine-trigger enable (the CPU makes a configuration pass for a horizontal change; the ADC
channel mode is not applied again, the channel mask being unchanged), keeping the lane filter flags of the bandwidth on
the board and the lane inversion flags the start set. The next capture starts at bank 0 (the frame cap changes with the
depth). The nominal trigger index on the transfer grid is `(-T0 - start x dt) / (dt x c)`, the trigger's time from
the window's first sample (`(5 S - T) / (dt x c)` where the window is the screen); it can be negative or beyond the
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

The hand-over accepts only DC, AC and GND. When seeding the screen, the owner sets the started
inputs to DC and clears any DC50 selection on inactive inputs. The owner still refuses a request
that carries the 50 Ohm flag. No setup or restart can authorize that termination. Host tests only.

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
`9.9999994E-02`; G-ACQ-73). Publication stays at the step. The commands of a line are held one at a time, in order,
as separate lines are.

The screen keeps each requested offset in probe-tip volts. At 50 mV/div with a 1x probe and a 1 V limit,
`:CHAN1:OFFS 5;:CHAN1:OFFS?` answers 1 V. Either `:CHAN1:SCAL 1` or `:CHAN1:PROB 10` then restores 5 V where
the calibration allows it. Sending the scale or probe first gives the same offset. Writing 1 V while held
replaces the 5 V request. Each active input uses the limit for its gain and acquired band. The owner still
refuses an unavailable calibration record. Inactive inputs keep their requests outside the capture. The demo
uses nominal MHO900 limits. These offset examples have run on the host only.

The final record determines the trigger level and position in either command order. At 1 GSa/s the screen
selects 20 MHz on all channels before looking up the offset limits. It then centres the trigger range on
the source's effective screen centre, or on zero for AC trigger coupling. At either endpoint it chooses a
screen value that reads back inside the comparator range. For example, at 2.9 V/div with a 1x probe,
DC trigger coupling and a -100 V offset, the nearest screen value to 86.95 V falls below the lower limit.
The next higher value passes the [simulated owner's check](../../ui/src/board/mho/own/tests/evaluation.rs).

Bench expectations for CH1 alone in Normal, with a 1x probe, zero offset, DC Edge on CH1 and room for 100M:

- From 50 mV/div, `:TRIG:EDGE:LEV 3;:CHAN1:SCAL 1;:TRIG:EDGE:LEV?` should return `3.000000E+00`.
  The intermediate limit is 0.225 V.
- From 2 us/div and 10k, `:TIM:OFFS 0.2;:TIM:SCAL 0.02;:ACQ:MDEP 100M;:TIM:OFFS?` should return
  `9.9999994E-02` (99,999.994 us). The intermediate limit is 9.998 us.

The [host tests](../../ui/src/board/mho/own/tests/remote_holds.rs) check both orders in one line,
before the next step and after publication. These results still need a unit check. Writing the displayed
limit replaces the request. A relative adjustment starts from the request.

From 2 us/div and 1k, `:TIM:MAIN:SCAL 2e-8;:ACQ:MDEP 10K`
holds 1k to 10k at 20 ns/div and 500 MSa/s, then makes 10k explicit. With [fast 1k records](../mho.md#fast-1k-records)
switched on, the first setting keeps 1k. Time base and depth can arrive in either
order: `:TIM:MAIN:SCAL 1e-6;:ACQ:MDEP 1K` and
`:ACQ:MDEP 1K;:TIM:MAIN:SCAL 1e-6` both take 1 us/div at 1k and 50 MSa/s, as the stock system does, and from CH1+CH4
at 10M and 5 ms/div `:TIM:MAIN:SCAL 0.0002` keeps 200 us/div at 500 MSa/s, where the stock system runs 2 GSa/s (on an
MHO984 on 2026-12-18 the first gave 2 us/div and the second 2 ms/div);
`:ACQ:TYPE HRES;:ACQ:MDEP AUTO` and `:ACQ:MDEP AUTO;:ACQ:TYPE HRES` both keep Auto, High res's Auto record (1M at 200
us/div and 500 MSa/s), where entering High res took 1k before. A depth and Average or High res, Auto included, end
alike in either order (below, Average's depth and High res's depth). Several holds in one line each show their message
in turn, the last one staying. A Single, its receipt, a counted Average claim, a FORCE, CLEAR, the acknowledgement of
STOP, the generation and the settings after the step move exactly as when the step held the settings (a host test
compares both for edits the holds put back, edits within the same sample, real changes, `:SING` before and after a
setting, RUN, STOP, FORCE and CLEAR, running, in a waiting Single, a claimed counted Average Single and STOP with a
record held). Host tests only.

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
again. An oos-ui with `--hw` alone takes no board (it starts no acquisition without `--mho-own`); it only has to end
the same way. To put a screen on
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
500 MSa/s (above, the configuration replaces the offset bypass with the interleave correction from the unit's
stray files, and from 1 GSa/s it selects FIR profiles; OOS has neither but for one input's 1 GSa/s Normal cell), a
higher stock rate taken at 500 MSa/s in Normal (the own path then states 500 MSa/s, a longer record and a wider range of
positions than the stock system at that setting); in Normal a window of whole samples per pixel
that covers the screen, wider than it where the stock rate leaves a fraction of a sample per pixel or less than one
(the FPGA can interpolate there, Sinc or linear; OOS transfers the samples and the host draws them);
in Peak, High res and Average a whole number of samples per pixel over the screen; the record's span and AUTO's timeout
within half the 2 s a capture may wait (so 20 ms/div at most; the Roll and Scan modes start at 50 and 200 ms/div);
one read of the stream (4 MiB) for a capture's frames; the position within `trunc(D/2) * dt - dt` of the record centre.
In Normal that is every depth from 1 ns/div to 20 ms/div, with 1k from 100 ns/div; Auto likewise. At 1k from
50 ns/div down the ordinary frame count does not fit one read: the screen spans only part of the record, but each
frame transfers all 1000 points per lane. The start always refuses these settings, and so do the screen and the
owner by default. With `OOS_MHO_FAST_1K=1` (off by default, not yet verified on hardware) the screen and the owner
take them, and the RUN count is limited before the arm to `floor(4194304 / (16 + 2000 * lanes))` frames, the 16-byte
prefix of each frame included: 2080, 1044 or 523 frames on one, two or four wire lanes. The bank size, and with it
the second bank's base, stays the same. Single still arms one frame. Host-tested only,
and new on the hardware until the unit check: the
windows wider than the screen at the stock rate (1k at 500 ns/div, 10k at 5 us/div, 100k at 50 us/div, all at
125 MSa/s; 1k at 1 us/div and 5 us/div have the plan of 2 us/div and 10 us/div, no new FPGA words) and the 500 MSa/s
windows where the stock rate is higher (every depth from 1 ns/div to the time base where the stock rate falls to
500 MSa/s: 10k to 1 us/div, 10M to 1 ms/div on one input; 1k at 100 ns/div has the plan of 200 ns/div). Before them the
own path held the time base there (10M at 200 us/div on CH1+CH4 went to 2 ms/div). At 2 us/div and 10k, -4 us gives 7000 pre-trigger and 3000 post-trigger
points, for that setting.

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

**Time base and depth.** The [screen](../../ui/src/board/mho/record.rs) tries the requested selector at
the requested time base first. Auto uses its prepared size, including the 1k floor. If the record does
not fit, the screen tries both shorter and longer selectors within the lane and unit limits. It uses
Normal coverage with the candidate mode's rate cells and picks the closest depth in points, smaller
on a tie. At 50 ns/div, 1k and Auto both take 10k at 500 MSa/s where 10k fits; with `OOS_MHO_FAST_1K=1` (off by
default, not yet verified on hardware) both keep 1k. Only when no depth
fits does the screen move to the nearest covered time base by ratio, faster on a tie, and select
depth there. A substitute cannot select 1 GSa/s. The screen keeps both requests for the next edit
or change of limits. An explicit write replaces that request even if it matches the displayed value.

**The unit's memory limit.** Below those caps a unit's profile can lower the deepest record per input: `mem.1ch`,
`mem.2ch` and `mem.4ch` of [models.md](../models.md) section 4 (the logic analyser's keys play no part: the own path
runs with it off), taken for the layout's wire lanes, so that three inputs take the four-lane limit
(`DepthCeiling`). A higher value adds no depth. The record compared is the prepared one: an explicit depth, or Auto's
record at the time base, after its rate substitution, before its rate and screen are judged (Peak's Auto on
one input at 2 us/div prepares 80k at 4 GSa/s; a 10k limit gives 10k at 500 MSa/s). The start (`--check` too) and `bringup --until
first-frame` (one input, 10k) refuse a record above the limit before they take the board, the start's default 10k
included; the owner refuses such a hand-over and every such request, a
Single's too, as not applied. A depth edit during a Single that the limit resolves to the depth the Single has keeps
it (above). For an overlong record the screen takes the deepest safe selector within the limit
(`2.5k` gives 1k, `5M` gives at most 1M). Auto stays where its record fits. The standard limits are
the caps above (the build's gap G-ACQ-65). Host tests only.

**Mode coverage.** The screen retries Peak, Average or High res on each hold. If the layout or
record excludes the mode, `ui/src/board/mho/record.rs` selects Normal once from the original
time base and depth. Normal uses its own rate cells and depth limits. A fallback cannot authorize
1 GSa/s. Only the final mode determines whether segments and FPGA Average are held
([SCPI](../scpi.md#acquisition-settings)). If a change of limits rearms a waiting Single,
the screen publishes the new stamp and Average reset with the new record.

**Average's depth.** Entering Average keeps the depth request. Where it fits, Auto takes Auto's own
record at the time base, by the rule Normal's Auto follows (stock's rate where it is admitted, else 500 MSa/s, never the
1 GSa/s cell; the time base stays): at 2 us/div 10k at 500 MSa/s, at 20 us/div 100k at 500 MSa/s, at 200 us/div 1M at
500 MSa/s, at 2 ms/div 1M at 50 MSa/s, on one input and on a pair (before, Average with Auto below 200 us/div took the
stock rate, which the own path does not take, and was held to Normal). Average's provisional bound is 50M on one input
and 25M on a pair (`average_depth_bound`; three or four inputs keep Normal). While Average is applied, a deeper explicit
depth takes the bound if the unit allows it; where Average is then not covered at the time base and
is held to Normal, the bound does not apply. Normal selects within the lane and unit limits and excludes
1 GSa/s by fallback (one input at 2 ms/div: 25M becomes 10M at 500 MSa/s). On a pair at 20 ms/div
with standard limits, 100M gives 50M in Normal and 25M in Average. A depth and Average end alike in either
order, Auto included. From 10M at 200 us/div, `:ACQ:TYPE AVER;:ACQ:MDEP 10K` gives Average
at 10k and 5 MSa/s on one input or a pair. The stock application has two entry rules here that OOS
copies neither of: it takes 10k on entering Average from Auto, where Auto set in Average keeps Auto, and it caps an
explicit depth harder on entering Average (10M on one input, 1M on a pair) than its setter in Average does (50M, 25M);
the order dependence follows from these two rules and has not been observed on the stock system. The own
path followed both before: on unit 2 on 2026-12-19 with CH1+CH4 at 200 us/div, `:ACQ:MDEP 10M` then `:ACQ:TYPE AVER`
gave Average at 1M; the reverse order was not run there, and on the host it kept 10M in Normal (Average does not cover
10M at 200 us/div). Now both orders give Normal at 10M and 500 MSa/s with Average named as not applied (host tests). The
entry cap is no hardware limit (the setter admits more). The bound itself is also the stock application's, not a known
limit of the FPGA's averaging: it is provisional, and is not raised until the averaging engine's capacity is shown per
layout, a counted Average at the deeper depth agreeing with the integer model on the bench (the build's gap G-ACQ-78).
Host tests only.

**High res's depth.** Entering High res keeps the depth request. Where it fits, Auto takes its record by the
rule Normal's and Average's Auto follow (stock's rate where it is admitted, else 500 MSa/s; at 200 us/div 1M at 500
MSa/s). High res has no depth bound of its own. The stock application takes 1k on entering
High res from Auto, an entry default where Auto set in High res keeps Auto, so its result depends on the order of the
depth and the mode and High res at 200 us/div ran at 500 kSa/s; OOS does not copy it. The profile alone selects the
filter's taps; no rate or depth selects another design. Where High res does not cover a setting (three or four inputs,
a rate above 500 MSa/s, a fraction of a sample per pixel) the screen uses Normal and keeps the requested
profile for High res. Host tests only: High res records have run on a unit only
at 5 MSa/s and 10k and at 500 kSa/s and 1k, so Auto's records at 500 MSa/s are not yet shown on the bench.

**Stopped deep pages** use the ordinary framed reader, not the headerless export with separate delay programming.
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

**Fields whose meaning is not known** carry the value specified here (gap G-ACQ-9): 0x1148 = 0xc0
after the stored average count, 0x131c bits 31:16 = 0x0578 beside the early codes, bit 30 of the main view's delay
words (the delay option, 1), bit 30 of the compression words 0x1170/0x1174 and of the mask unit's 0x610c (set in every
write). Only bits whose value differs between initialization writes have no fixed value (0x10d0 [31:16] and [14:8],
0x10dc [31:16], the Sinc controls' [30:24], 0x610c [29:28]): no bit of them is set in every initialization write, so they are
written 0 (G-ACQ-4); read residue is never written back (0x226c bit 1, 0x4080's read bits). K = 0 in the processing
window, as set at startup; the disabled zoom view a copy of the main view, the stored average count
2, channel and probe delays 0 (the stock defaults). **Left out** (the setting does not use them; each an unqualified
omission): the logic analyzer's writes (0x7034, 0x1280), 0x1428, CH1's start-up scale, the Sinc preload, the
high-impedance selects of CH1 to CH4, the vertical reset and set-up of CH1 to CH3, the mask reset and configuration,
the generator, Bode, the DVM, utility and hot-plug, the status-decoder reads before the range.

**What OOS adds**: the inputs are checked before anything is switched on (the model's selector must be 14, the record's
key the grid's and its path input 0 with VGA 1, its gain finite and positive, the coefficient nonzero, the mode-3 fields
in range); a capture whose frames do not become readable within 2 s stops the step (the Single waits forever);
a poll whose gate comes with indices outside the armed range stops it; the frames come in one read of the stream, and
a read that returns another size (no second read completes a short one) stops it; the Single must hold a two-level signal with
edges at 1 kHz within 1 % (the probe compensation output), and every Run frame must agree with it (frequency within 1
%, levels within 3 % of its swing). Before the first write the 0x1000 word the ADC start left must hold only the bits
its owner sets, and no front-end write may select an efuse read or a fuse type (0x2a bit 9, 0x2b bit 12 and bits 9:8).
Right after the ADC channel-mode writes, before anything is armed, it reads every ADC register of both ADCs but the OTP
group 0x5f to 0x65 twice back to back (census 4, read only, as census 3 reads; a read not valid stops the step), so
that the ADCs' state in channel mode 3 can be compared with the expected values in the same mode (CH4 alone); its
bridge accesses are not in the step's counts.

`oos-fpgad bringup --hw-code 3 --until first-frame` runs it after `adc-start` (docs/mho.md), saves the raw frames to
a new folder `/tmp/oos-mho-frames-<seconds>-<pid>` (readable by root alone; `single.bin`, `run.bin`), then runs the stop
sequence after the last read, and prints each frame's length, extremes, mean,
levels, frequency and duty cycle. `--afe-words FILE` lays front-end words over the application for a bench A/B of
single fields (docs/mho.md); the overrides pass the same checks before any write, including that 0x2e keeps a filter
path. **Verified on the unit** (an MHO984, hardware code 3, warm, without overrides): the Single at 1000.00 Hz, 10 of
10 Run frames consistent, levels 0.0004 V and 0.3113 V at CH4's input with the offset at -150 mV, with 0x4020
written 0 (its specified word 0x6000 has not run on a unit). `--afe-words` has not run as committed (the A/B that found
the filter path used a scratch build of it).

### CH1+CH4 with the own start

The pair uses physical mask `0x9` and two acquisition lanes. The stock rate
divider uses the pair's lane maximum of 2 GSa/s. OOS admits prepared rates up
to 500 MSa/s and Normal acquisition only. The unextended Normal depth
cap is 50M points per lane, subject to the
same view, sample-rate and single-read bounds as the single-input path.
Record depth and transmit counts are per lane; allocation and capture size
account for both lanes. Each frame has one 16-byte header followed by pairs
of little-endian 16-bit words in lane order: CH1, CH4 at each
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
source gives codes 7/7 at 500, 50 and 10 MSa/s. Truncation gives 7/6
with CH1 triggering. On unit 2 (2026-12-11), OOS using the truncation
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

A host-side copy from the read buffer into a waveform buffer is optional for single-channel records.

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
| 0x10100, 0x10108 | generator 1 and 2: offset, a PWM code (section 9.5) | new |
| 0x10120 | generators: DAC sync request (section 9.5) | new |
| 0x20004 to 0x20818 | generators: serial DAC link (section 9.5) | new |
| 0x2001c, 0x20020 | generator 1 and 2: amplitude (section 9.5) | new |
| 0x40004, 0x50004 | generator 1 and 2: output (section 9.5) | new |
| 0x100000 to 0x107ffc, 0x200000 to 0x207ffc | generator 1 and 2: waveform memory (section 9.5) | new |
| 0x130000 to 0x1300fc, 0x230000 to 0x2300fc | generator 1 and 2: frequency, shape, modulation (section 9.5) | new |
| 0x30000 | multi-channel sync (assumed: the generator board) | new |

### What is the same

Of the 235 register offsets OOS uses on the DHO800/DHO900, 169 are used by the MHO900 system at the same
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

Registers the MHO900 system uses that OOS does not use on the DHO800/DHO900 (apart from the blocks of the
table above that are new as a whole):

| register | what the CPU does |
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
| 0x226c to 0x2274 | the auto trigger (on, and its two timeouts; section 9.1) |
| 0x2438 | mask control of the WAU |
| 0x401c | hardware version |
| 0x4044, 0x4048 | FPGA DNA |
| 0x4100 | stop reason (read, written to clear); 0x4104 an AUX output control |

## 4. ADCs and their data lines

Two ADCs, interleaved (the scope's data sheet: 4 GSa/s), named RT8847IQ in the EEVblog forum's MHO98 teardown thread
(forum, not verified here: their markings are not read under OOS). Each sends its samples to the FPGA over 28 data lines, every line
with an input delay of its own (ADC data lines, below); there is no JESD204 link to the ADCs. The block OOS took for
a JESD204 receiver is the generators' serial DAC link (section 9.5), and `sysref_reset`, a line of the clock chip's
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

The ADC clock count 0x1210 read **49999** on both units under OOS with their own clock tables, and also at
startup before OOS. This falls outside the DHO interval (62494 to 62506). On the MHO900 the register is a meter of two clocks, not a count of the ADC clock (**assumed**): a gate in the
FPGA's main clock f0 stays high for 125000 f0 cycles, a 16-bit counter counts the
FPGA's control clock f_A meanwhile, and when the gate falls a load in the f_A domain copies the count less one, so it
reads 125000 · f_A / f0 − 1, modulo 65536 (the count is 16 bits; what the register's upper 16 bits hold is not known,
and a ratio from a count assumes the counter did not wrap). 49999 is f0/f_A = 2.5: f_A about 100 MHz (the clock chip's SDCLKout5, section 1.1), f0
about 250 MHz (its source is not known; the converters' returned data clock is a lead). Until both clocks run nothing
is loaded, and the register reads 0 (which of the two is missing, the count does not tell): on an MHO984 it read 0
with SDCLKout5 off (section 1.1). The bring-up's `adc` step (docs/mho.md) fails on a word with any of the upper 16
bits set (named as such, without a ratio), on 0 ("never latched") and, on hardware code 3 and up, on a count outside
49999 ± 5 (one part in 10^4, the relative tolerance of the start sequence's own check carried over to this count, not a
measured spread; with the ratio the count gives if the counter did not wrap); codes without OOS's clock table are
refused before the meter is read. mho-start reads the meter after its bring-up and stops there, before it sets or arms
anything, with a `RESULT` line naming it.

**The supplies cycled as the low-power mode does.** On entering its low-power mode the CPU stops the
acquisition and waits for the stop, waits 100 ms, switches the front ends' supply (gpio 2) off, then the ADCs' (gpio
1), and waits 1 s; on leaving it, it switches the ADCs' supply on, then the front ends', waits 100 ms, writes the clock
table again and waits 100 ms before its driver start runs again (the ADCs' set-up and training included). It touches
neither the FPGA's supply (gpio 32) nor the FPGA, does not load the FPGA again or restart PCIe, and makes no write
known to isolate the FPGA's pins towards the unpowered parts. It refuses the mode on hardware code 1. The rail levels, how fast they fall and whether the ADCs or the clock chip reset with them are not
known. The bring-up's `cycle` step (docs/mho.md) does the same without the driver start, on hardware code 3 only
(given and read from the straps), writing nothing to an ADC. In place of the Stop it checks that the acquisition
reads stopped (0x4030 and 0x4034 through the status decoder with the run bit clear; the bring-up loads the image
anew and writes no FPGA register but the ADC bridge, so nothing armed one). DONE high says the image is loaded, not
that the FPGA's outputs are idle or that nothing back-powers the ADCs through them; the status check rules out neither. While the
supplies are off nothing is read or sent. Whether the cycle reached the ADCs is judged only from reads with the
supplies on, before and after: reads that differ are evidence that it did, not proof that the supplies discharged, and
none differing is inconclusive. A supply that does not switch after another has leaves the board partly powered, a
state with unknown consequences: the step stops and says to power the whole unit off. The state the ADCs read in after the
cycle is **the state after this supply cycle, not their power-on reset state**: the FPGA stays configured, and nothing
joins the cycle to the ADCs' own reset. **Verified on the unit** (an MHO984, hardware code 3).

**The census of the ADC registers.** The bring-up's `census` step reads every ADC register, 0x00 to 0x7f, of both
ADCs, before anything is written to an ADC, each with the bridge's valid bit: once before that cycle (census 0, the
state after the bring-up's own power-on) and once after it (census 1), and fails unless every read is valid. It reads
each register twice, the second read right after the first: a register whose two reads differ is **live**, it reads
something that changes on its own (a counter, a measurement, a status) and not only a setting, and it is compared with
no other census. Two bits are taken as status (**assumed**) and are not compared between censuses either:
bit 1 of register 0x07, which the start sequence's SYNC-delay scan reads as its feedback, and bit 6 of 0x16 + 8k (core k
of eight), which the QADC calibration polls as done. The CPU reads register 0x0f whole as a status, but uses only
settings in it, so 0x0f is compared whole. One register is left out by a role found at the bench: ADC 0's 0x37, which
on an MHO984 read the same in both reads of each census and another value after each supply cycle (ADC 1's held); it
**settles at each power-up**, for a reason not known. Such roles are
per ADC, in a small table later findings add to. Census 1 against census 0, over the registers live in neither, is evidence
that the cycle reached the ADCs where reads differ, and inconclusive where none does. With `--census-twice` it cycles
the supplies again and fails unless census 2 reads the same as census 1 in every register live in neither, without
the status bits and the registers by role, and when no register is left to compare. A register that holds between its two reads but differs between the censuses fails it: reading twice
finds what changes within a census, not what settles otherwise after each cycle. It leaves out the group 0x5f to 0x65: the ADCs' OTP and fuse registers (**assumed**), where a read needs control
writes first, the start reads none of it, and whether a bare read there has a side effect is
not known, so OOS never reads it. A census tells what the registers read in the state after the cycle; it does not
tell their reset values, and it does not tell whether one of the words the start sequence writes to the ADCs first (below)
is needed (a register that already reads that word may still need the write's timing or order). It is the input of a
comparison with those words made off the scope by the owner; its words stay on the owner's computer.

The CPU XORs the data with a fixed mask per register before it writes it, as it does for the DHO's ADC
(adc-spu-init.md). The masks and the words its start writes to the ADCs first are fixed,
the same on every unit: they hold nothing of the unit's own. What they mean is not known yet.

The ADCs' start writes nothing in the block 0x20000 to 0x20818, nor 0x2003c or 0x10120: during normal
startup the words of that block and the 1, 0 pairs of 0x10120 come from the generators'
start after the ADCs', and 0x2003c is written (1, 5 ms, 0, then the link and 0x10120 for 50 ms) only on exit
from low-power mode. The block is the generators' serial DAC link (section 9.5); OOS's start writes
none of it. The ADC bit slip words 0x101c
and 0x102c belong to a bit-slip calibration (**assumed**) that the CPU does not run in its start or in an
ordinary acquisition.

**Core alignment.** **Seen on the unit** (MHO934): after the data lines' tap walk (0x1018) the start puts the ADCs back to normal data, reads the preamble
codes at
the four steps of 0x1014 bits 9:8 and writes 0x1020 of both ADCs; then it runs the cores' calibration, and after it
reads the codes and writes 0x1020 a second time, first the fields, then with the enable bits. The codes were 0x65
upward on ADC 1 and 0x66 upward on ADC 0. Under OOS an MHO934 and an MHO954 read 0xa1 to 0xa4 and 0xa2 to 0xa5 at
every start: modulo 4 the same, so the words written agree (ADC 0 one code ahead of ADC 1, 0x1414 and 0x1111). Some
words read back other values than written: with 0x1014 bits 23:20 = 6, 0x1010 returns a preamble code in bits 7:0 and
23:16 (0x20650065), with 8 a value the application reads about every 3 s (0x21800a76 to 0x21820a7c), with 0 it reads
0x20000000; 0x1000 bits 23:16 follow the step as the codes do. 0x100c, 0x101c and 0x102c stayed 0 all through the
start; 0x1034 bit 26 was pulsed once, about 12 s after the alignment. **Assumed:** the codes count the link's latency.
OOS's own start computes both ADCs' alignment words, at every start (section 1.3,
`datalines::core_align`).

**ADC data lines.** Each ADC sends its samples to the FPGA over 28 data lines, and each line has an input delay of 32
taps. 0x1018 sets them: bits 8:0 the tap, bits 27:12 a one-hot line mask, bit 28 for lines 0 to 13, bit 29 for lines
14 to 27 (both bits and mask 0xffff: every line). A write with bit 28 or 29 loads the tap into the masked lines of the
ADC that 0x1014 bits 19:12 select (1: ADC 0, 2: ADC 1), and a second write without them ends the load. A pulse of
0x1014 bit 2 (1, then 0) latches a check of every line against the ADC's test pattern: 0x1024 bits 13:0 hold one bit
per line for lines 0 to 13, 0x1028 bits 13:0 for lines 14 to 27. The test pattern is on while ADC register 0x0d bits
11:8 are 0x5 (0x2 in normal operation), with 0x1014 bit 3 (gray coding) at 0. All **assumed**, except: **seen on the
unit** (an MHO98), 0x1018 walks the taps 0 to 31 on all lines of each
ADC, then loads one tap per line (between 2 and 11 on that unit). Without such a load the lines keep the delays the
FPGA image starts with: **seen on the unit** (an MHO934, issue #248) as single samples far off the signal at 500 MSa/s
and in peak detect. Each line shows bounded runs of 12 to 15 equal bits, the changes of all lines of an ADC within five
taps of each other (the MHO934's scan); on an MHO954 and an MHO98 each group of 14 lines showed runs about 25 taps
apart in its period, at one of two places half of that apart from start to start, each group independently
(issues #4 and #491). OOS's own start runs the training sequence on these words (section 1.3, `datalines`).

**Sample phases above 1 GSa/s.** Earlier builds (mho-dev-55 to 99, up to 4 GSa/s) showed the sixteen
sample phases in groups separated by whole samples. The separation between the two interleaved ADCs
varied from start to start and measured 12 to 14 ns (MHO934, MHO954 and two MHO98 units, issues
#4, #248 and #491). Whether this shift occurs when OOS measures alignment on both ADCs remains
**open**. Acquisition above 1 GSa/s is not yet qualified on this path.

## 5. Read-out and sample format

A read-out is requested and read as on the DHO800/DHO900 (record-play.md): set the window, request, then one `read()`
of the length the TX registers say. The words are what OOS already decodes:

- 16 bits, little endian;
- **7500 codes per division around 32768**: volts = (code - 32768) / 7500 x V/div - offset. The CPU's vertical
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

Only a direct Normal Edge request on the acquired input can select this rate. At each edit and step
the screen checks the requested source, trigger type, mode, time base and depth. A repeated depth
write cannot turn a rejected Average into a request for Normal. At 2 ms/div, 25M with Average held
to Normal still takes 10M at 500 MSa/s. The screen checks substitutions with the owner's rate cells.
Where that record would run at 1 GSa/s, it chooses the closest safe depth in points at the same time base,
preferring the shorter record on a tie. With one input at 1 us/div, 10k becomes 1k at 50 MSa/s. If only
1k fits in memory, 100 ns/div moves to 200 ns/div at 500 MSa/s, or with `OOS_MHO_FAST_1K=1` (off by default, not
yet verified on hardware) to 50 ns/div, the faster of two equally near steps.

The published request authorizes 1 GSa/s only when the screen selects that rate. The preview and
owner both check this permission and Stray readiness. A new Stray table cannot promote an earlier
publication. When the next step changes the record, statistics start over and a waiting Single gets
a new receipt. A pending STOP still waits for the owner's original acknowledgement.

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
defaults for every slot: nominal unity gain `0x4000`
and both offsets zero. The CPU still uploads these values with the correction
path selected. Its cleared per-input flag does not gate the upload; its
other effects are unknown. OOS labels the interleave uncorrected; it does
not claim the resulting samples or timing equal bypass. A present but
invalid or unreadable file refuses 1 GSa/s before applying the view.
Ignoring a checked-stream error can leave the coefficients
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
are the CPU sequence, not hardware completion checks. No safe Stray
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
accepted state. These are models of CPU requests, not verification
of coefficient placement, completion or sample timing on OOS hardware.

Simulation selects either independently constructed reference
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

The CPU computes measurements, from the decoded read-out, not in the FPGA. It reads two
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

## 7. Board observations (hardware code 3)

Owners reported these results in issues #4, #248 and #491.
These observations cover MHO954, MHO98 and MHO934 units, including MHO934 and MHO98 units with 50 ohm.
**Verified on the unit** in this section describes board behavior outside OOS:

- The MHO934 and MHO954 share the same board. The MHO934 has `/dev/spidev2.0` and `/dev/spidev5.0`.
  The MHO934 and MHO98 differ in calibrated lane gain, offset, 0x1058 and trigger levels. The values of
  0x4008 and bit 4 of 0x1004 can also change independently of the setting.
- Mask block: 0x6110 is 0x00100000 while the mask test runs, 0 when it is off or on and stopped; 0x2438 stays 0
  (verified on the unit, MHO954, twice).
- The analog gain and offset words 0x14c8 to 0x14f4 belong to the four ADC **lanes**, not to the channels: with CH1
  alone all four hold CH1's values, with two channels lanes 1 and 3 hold CH1's and lanes 2 and 4 the other's, with four
  channels each its own (verified on the unit). With GND coupling the lane's gain is 0 and its offset 0x8000.
- AC coupling changes no mapped register; the offset changes no register but the trigger level words, and moves
  the data line of the front ends' bus (verified on the unit). Both are set over that bus: one word each, in
  registers 0x07 and 0x28 of the channel's front end (verified on the unit, below).
- Bandwidth limit 20 MHz: one bit per ADC lane in 0x1004 and in 0x1014, bit 20 + lane. With all four channels on,
  CH1's limit sets bit 20, CH2's bit 21, CH3's bit 22, CH4's bit 23 (0x1004 0x04004a50 to 0x04104a50 ... 0x04804a50);
  with CH1 alone, which is on all four lanes, bits 23:20 go to 0xf (verified on the unit, MHO934; CH1 alone also
  MHO98). The limit also changes that lane's analog offset word by a few codes.
- The scope has no 500 uV/div step: it takes `:CHANnel<n>:SCALe 0.0005` as 1 mV/div, sends the same front-end words
  and sets the same lane gain on every channel of four units, and the MHO934's menu ends at 1 mV/div (verified on the
  unit).
- Select lines: each channel has a group of three, `a`, `b` and `c`: CH1 149, 152, 153;
  CH2 129, 130, 131; CH3 125, 126, 127; CH4 122, 123, 124. At 1 MOhm `c` is high at 0.1 and 0.2 V/div and `a` at 5
  and 10 V/div, both low between; at 50 ohm `c` stays low and `a` is high at 1 V/div. `b` changed in no step. The
  same on every channel of four units (verified on the unit).
- Sample rate: one channel 4 GSa/s from 2 to 100 ns/div, with interpolation at 2 and 10 ns/div (0x1154, 0x115c,
  0x1168), 1 GSa/s at 1 us/div; 0x10d0 is 0x8001, 0x8002, 0x8004 or 0x8008 at the higher rates and 0 below them,
  where 0x10d8 divides 250 MSa/s (5, 25, 250 give 50, 10, 1 MSa/s). The segment size 0x10e0 is 0x200, 0x400 and
  0x800 with one, two and three or four channels (verified on the unit).
- The front ends' bus (MHO934, MHO954, two MHO98):
  - A write frame is 24 bits, MSB first: the driver sets the data line, then the clock low and high, so a bit is
    valid at the rising edge. Register address in bits 23:16, data in bits 15:0. The clock rests low (SPI mode 0): it
    is low when the chip select falls and goes low once more after each byte, and each half period is about 7 us
    on an MHO98. That is the bus of the DHO800/DHO900 (`dho::afe::GpioAfe`). OOS
    drove it with the clock resting high and without pauses up to mho-dev-14, and no front end took a word: every
    register and the status read 0x0000ff (two MHO98, mho-dev-13, issues #4 and #491).
  - A read frame takes 32 clocks: 0x80 (assumed: bit 7 selects a read of register 0), then 24 bits
    on the data-in line. The first 16 bits hold the value, high byte first. The last byte carries no data.
    Register 0 read 0x0c40 at 50 ohm and 0x0440 after returning to 1 MOhm on every channel of an
    MHO934 and an MHO98. Bit 11 may indicate the state of the 50 ohm path. Its exact function is
    unknown. Bits 6 and 10 can already be set during the efuse read and do not confirm setup.
  - Chip select per channel: CH1 cs3 (gpio 68), CH2 cs2 (gpio 69), CH3 cs1 (gpio 66), CH4 cs0 (gpio 76).
  - A scale change sends 28 frames in a fixed order (some registers two or three times), the offset one frame
    (0x28), AC or DC coupling one (0x07), the bandwidth limit the scale's 28 frames with 0x2e and 0x28 changed. A
    channel switched on gets 25 frames: 0x2f, 0x2c, 0x2d, 0x23, 0x29, 0x2a, 0x07, 0x2e, 0x2b, 0x35, 0x27, 0x06, 0x24,
    0x25, 0x28, some of them twice or three times (MHO934, every channel switched on after a power-on, three runs;
    the 53 frames seen at the step "on, 1 V/div" were these and the scale's 28). 0x20 and 0x21 come
    with the scale; 0x22, 0x26 and 0x36 with neither. GND coupling, the time base, the trigger level and switching a
    channel off send nothing, and nothing is sent while the scope runs untouched.
    No frame went over the clock chip's bus in any step.
  - At 50 ohm on every channel of an MHO934 and an MHO98, the values in 0x2c and 0x2d step through
    a sequence, possibly to trim the path. On return to 1 MOhm these registers retain channel-specific
    values. The full-bandwidth setting in 0x2e changes from 0x1fcb to 0x1fcc.

  **Calibration.** Register addresses and range transitions agreed across five units. Many field values
  differed even between units of the same model. The zero in 0x28 varied by up to 12 codes between
  runs on one MHO934. Use the unit's own calibration or measurements (ADR 0013). The contributions
  of `cal_afe_zero.hex`, `cal_afe_bandwidth.hex` and `cal_vertical.hex` to individual fields are
  only partly established.

  | register | changes with | observed behavior |
  |---|---|---|
  | 0x07 | coupling, scale, 50 ohm | Bit 15 selects DC when set and AC when clear. Bit 14 is set from 1 to 50 mV/div. Bit 13 is set in the 50 ohm configuration. Which bit switches the termination is not established. |
  | 0x28 | offset, scale, bandwidth limit, 50 ohm | Offset DAC with a separate zero per channel and scale, near midscale at 0 V. |
  | 0x29 | scale, 50 ohm | Bits 9:8 select range 0 at 1 to 5 mV/div, 1 at 10 to 50 mV/div, 2 from 0.1 V/div and 3 at 50 ohm. Bits 7:6 vary with scale and bits 15:10 with unit and channel. |
  | 0x2a | scale, 50 ohm | Bits 15:12 depend on scale and can vary by channel and unit at 5 V/div. Bits 15:14 are set at 50 ohm. |
  | 0x2e | scale, bandwidth limit, 50 ohm | At full bandwidth bit 11 clears at 5 V/div. Bits 15:14 can vary by unit. The 20 MHz setting was 0x1905 on all channels. |
  | 0x20, 0x21 | scale and select lines | Parts of 0x20 and the value of 0x21 vary by unit. |
  | 0x23 | scale, 50 ohm | The high byte changes at 0.1 V/div. Bit 10 and the low byte vary by unit. Bit 12 clears at 50 ohm. |
  | 0x06, 0x27 | scale | Values depend on unit, range and channel. |
  | 0x2c, 0x2d, 0x36 | 50 ohm | The first two retain the changed values. Writes to 0x36 occurred only at 50 ohm. |
  | 0x22, 0x24 to 0x26, 0x2b, 0x2f, 0x35 | unchanged in these steps | Values other than 0x22 and 0x2b vary by unit. |

  So the front end has three ranges at 1 MOhm, switched at 10 mV/div and 0.1 V/div, and a fourth at 50 ohm; the
  select lines switch at 0.1 and 0.5 V/div (`c`) and at 5 V/div (`a`).

  Assumed from the MHO934: the full-bandwidth bits 9 and 1 of 0x2e follow the licensed bandwidth. Between the two runs
  its owner installed every licence of the model, the bandwidth upgrade among them (reported in issue #248), and since
  then the MHO934 sends the MHO954's and MHO98's value. Which of the upgraded bandwidths 0x1fcb stands for (500 MHz or
  more) is open: the MHO954's licences are not known.
- 0x4008 changes between two values while nothing is changed (0x08805181 and 0xc880b1a1 at 1 us/div): it holds state
  bits besides the channel mask, so it can change independently of that mask.

### 7.1 The front ends' overload inputs

Four GPIO inputs, GPIO4_D2 to GPIO4_D5 (gpio 154 to 157, offsets 26 to 29 of GPIO4), one per channel: OOS's device
tree names them `afe_overload_ch4`, `afe_overload_ch3`, `afe_overload_ch2` and `afe_overload_ch1` in that order
(`acq::afe::OVERLOAD`). The channel mapping is **assumed** and has not been verified electrically
under overload. The opt-in observer attempts to sample the lines at a nominal interval of 100 us.
It logs the first falling edge on each line and counts later falls. It takes no protective action.

Not known: a line's level while its input is at 1 MOhm and not overloaded, the delay from an overload at the input to
the line's fall, whether the 100 us are met, and whether any level shows that an input is safe. So no level of these
lines is taken as protection or as a proof of safety, and no deadline is derived from the 100 us. OOS only reads them,
and only in a developer's observation ([docs/mho.md](../mho.md#observing-the-overload-inputs-developers-opt-in)).

## 8. Open at the bench

- the LMK04826 settings (what each register of the unit's table sets) and the ADC register set and masks (sections 1
  and 4);
- the generators' serial DAC link: what its words set and how to see that it is up;
- the front ends: what the registers of section 7 mean bit by bit; how the unit's own values follow from its
  calibration files; what the
  50 ohm trim of 0x2c and 0x2d does and what the read of register 0 reports; which bandwidth 0x2e's full-bandwidth value stands for;
- whether the run and read-out sequences of acquisition-start.md work unchanged with the new words of section 3 left
  at their power-on values.

## 9. Further blocks

**Verified on the unit** on one MHO98 outside OOS unless stated otherwise.

### 9.1 Trigger and sweep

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
R, the Nth counters, or the shared FSM controls. The convention associates the trigger with the terminating
crossing (falling for positive pulse, rising for negative). Actual width-counting origin, equality, retained-field
behavior and trigger-to-sample registration are **not yet verified on hardware**.

### 9.2 Start

**Verified on the unit** (hp197's MHO98, mho-dev-32, earlier build): a start without the
generators' link (no 0x2003c pulse, no 0x200xx words, no 0x10120 pulse) measured the probe compensation signal on
CH2 (0 to 0.32 V) in all three acquisitions. The 0x20000 block is not needed for the ADCs' read-out; the start sequence's
ADC part does not write it either (section 4): it is the generators' serial DAC link (9.5). OOS's own start writes
none of it.

### 9.3 Acquisition

- Roll: with ROLL on the display rolls from 50 ms/div on (1 M points): 0x4008 bit 17 set (0x0880d101 to
  0x0882d101); 0x11fc 1000 to 100 with one channel, 50 with two; 0x1154 0x4c3 to 0xc3 (bit 10 cleared) at 50 ms/div,
  0x3 at 100 ms/div; 0x1170 0x40000001 to 0xc000000a (bit 31 and a ratio of 10), 0xc0000014 with two channels. On
  entering Roll the CPU asks for a record of at least 1 M points (its depth rules may limit it), and it
  reads small blocks. OOS does not roll on the MHO900. The scan mode (ROLL off) was
  refused over the remote commands, so its words are not seen.
  The [host model](../../hal/src/mho/first_frame/tests/roll.rs) assumes analog Normal RUN at 1 M points and
  50, 100 or 200 ms/div. Both snapshots must fit 12 bits. That is the field width, not a fill level to expect:
  the RT688 output FIFO is expected to hold at most 2049 units of eight bytes (unverified on hardware), and larger
  counts in the host tests only check the decode. Only the output count (`0x11e8`) sizes the batch:
  each complete block takes 27 units of eight bytes. The display count (`0x11ec`) can differ. Each block has
  its own 16-byte prefix and 100 little-endian 16-bit words in point order across the wire lanes. The relative
  time model assigns one hundredth of a division to each block and puts zero one increment past the last point.
  Physical sample timing and channel alignment remain unverified. Neither the counts nor the prefixes establish
  freshness, continuity or trigger time.
  The [host simulation](../../hal/src/mho/first_frame/tests/roll/owner.rs) starts with Roll already running.
  It requests a snapshot with bit 28 of `0x1010` low, high, then low. A missed pulse can leave both counts
  unchanged. Each complete read yields at most one independent batch. STOP withdraws any pending result.
  A short or failed transfer ends the session even if STOP intervenes. The simulated return to ordinary
  capture checks the arm sequence only. A stop request gives no assurance that DMA has finished.
- Peak detect: 0x1004 bit 1 (1 ms/div: 0x04004a84 to 0x04004a86), not set at 4 GSa/s; the CPU also changes
  the acquisition delay code in 0x1328 bits 15:4 from 13 (Normal) to 15 (Peak), as the own path does (G-ACQ-31).
  Average: 0x1004 bit 3, 0x10b0 = the number of averages - 1 (16: 0xf, 256: 0xff); program
  max(count - 1, 1) with the subtraction wrapping, so a count of 0 gives 0xffffffff and 1 and 2 give 1.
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
  to 0xfffffa1f); no SPU word of its own. The front end's words for it are in section 7 (bit 13 of 0x07, range 3).
  OOS does not take 50 ohm on the MHO900 yet: the own path holds the input at 1 MOhm.
- Zoom: the CPU writes each lane's zoom offset to 0x14f8 + 4k and its zoom gain to 0x1508 + 4k (k the lane,
  0 to 3), the same layout as on the DHO800/DHO900 (afe-settings.md 4.1): in every pass of the CPU's
  address-labelled writes the eight words are the four offsets, then the four gains, never gain and offset
  alternating, and with zoom off they are the main gain and offset words. With CH1 and CH4 on (run mask 0x9)
  and zoom off it writes the four gains first, then the four offsets; the order of its other paths is not known. Read
  back outside OOS they look like gain and offset alternating every 8 bytes: a read of these words does not
  show what was written to them. The own path writes the offsets, then the gains, at the specified addresses.
  OOS shows no zoom view of the board's, so nothing on its screen shows them.

### 9.4 Measurement and analysis blocks

- Frequency counter (`hal/src/mho/counter.rs`, RT688, not yet verified on hardware):
  the selected input uses its own level A. A sample above bits 15:4 sets the comparator. Otherwise a sample at
  or below bits 31:20 clears it. Between those limits it keeps its state. This rule is not checked on every
  sample lane of the counter.
  At 0x2210 put the input number (1 to 4) in bits 9:5 and 14:10, set bit 1 for Totalize and bit 0 to run.
  To stop the service, OOS selects source code 0 in bits 9:5 and leaves bit 0 set. The effect on counting is
  unverified.
  Clear by replacing bit 0 with bit 2 and then restoring the word. Changing the gate (0x2214, nominal 4 ns
  units) also clears the counter. The gate spans one extra clock cycle. The conversion assumes the programmed
  duration and nominal 250 ps ticks. The tick is the unit of the values, not the edge resolution, which may be
  coarser with several inputs active. The resulting timing error needs measurement.
  Write 1 once to 0x2218 for a snapshot of four low/high pairs starting at 0x221c. OOS interprets them as the
  first edge's distance from the gate start, the last edge's distance from the gate end, the edge count and a
  single period. It takes bit 31 of 0x2220 as the validity of the gate result and bit 31 of 0x2238 as a new period
  since the previous accepted request, and keeps both flags out of the values. These meanings are unverified on
  hardware. No gate completion flag or request acknowledgement is known. A missed request can repeat the entire
  snapshot.
  Totalize reads the live count at 0x223c (low) and 0x2240 (high) independently of the snapshot. Not every bit of
  this 64-bit count is verified, in particular the upper bits.
  The same count for one second also occurs at a separate address:
  0x0ee6b280 (1 s in 4 ns steps), once read as the counter's 1 s gate, is the auto trigger's timeout at its 1 s cap
  (0x2270, section 9.1), not a counter word. DVM: 0x2244 = 0x38, as on the DHO800/DHO900.
- Logic analyser: on with 0x4008 bit 26. Thresholds in 0x12d4, low half pod 1 (D0 to D7), high half pod 2 (D8 to
  D15), each a 16-bit code: the threshold in volts (the request in nV taken to a binary32
  number of volts) times 166 (pod 1) or 168 (pod 2) in binary64, plus the pod's zero code, truncated to an unsigned
  integer of which the low 16 bits are kept (1.4 V: zero + 232 / + 235, 5 V: zero + 830 / + 840; the DHO800/DHO900:
  310 per volt). The two zero codes are the unit's own: the two words of its LA calibration file
  (`/rigol/data/cal_la.hex`), pod 1's then pod 2's, so 0x12d4 at 0 V is that file's words and differs from unit to
  unit. Deskew 0x128c = 283 with one channel; the read-out window 20 times as long (0x1100 0x29e1 to 0x3465c). 0x1280
  gets bit 3. The stock system reports 1.25 GSa/s for the digital channels with the analog ones at 1 GSa/s.
  The host tests convert each signed request to binary32 before multiplying by binary32 `1e-9`. They require
  both little-endian 32-bit zero codes and both truncated results in 1 to 16383. The FPGA compares all
  16 bits against a 14-bit count. At the FPGA comparator, zero gives a constant low and codes from 16384
  up give a constant high. The host checks keep requests within ±15 V. The electrical response at the pod,
  including the voltage range and accuracy, remains unverified.

  For one Normal frame without zoom the raw logic read has a 16-byte prefix followed by P little-endian
  16-bit words. The separate display read starts at its first word and has L words. Each word carries
  D0 through D15 in bits 0 through 15, including hidden lines. The host decoder requires exact lengths
  and a raw count divisible by eight. It keeps the prefix opaque and preserves received order.

  Host fixtures exercise each fitted analog input individually and all 16 logic bits. The paired raw
  and display reads for the two settings below used one analog input with a digital stimulus on D0.
  The timing model assumes a fresh Single acquisition at the base scale with zoom off and a centred
  10,000-point Normal frame. Four processed raw words share one nominal logic input period. Each display
  bin spans ten raw steps. The nominal raw position uses the centre of the requested window as zero.
  The display phase, physical trigger position and association with an analog event remain unverified.

  | Time per division | Analog rate | Logic input rate | Raw step | Display bin |
  | --- | --- | --- | --- | --- |
  | 1 ms | 1 MSa/s | 250 kSa/s | 1 µs | 10 µs |
  | 200 µs | 5 MSa/s | 1.25 MSa/s | 200 ns | 2 µs |

  A host test models one owner from the pre-arm stop through restoration. It rejects a high gate before
  arm and requires a high gate with the expected current and base indices after arm. These observations
  can reject inconsistent state. They cannot establish sample freshness or completion of memory writes.
  The owner reads indexed analog data, switches processing to logic, requests the last record and reads
  raw then display data without another arm. It copies each result before reusing the buffer.

  The model requires explicit permission to reuse the buffer and to restore the analog route after
  the final stop. Neither an exact byte count nor a stop request establishes that DMA has finished.
  A failed or ambiguous operation, cancellation, generation change or loss of the probe ends the attempt
  without further operations or a result. A user STOP has the same effect even within the current
  generation, including after the last restoration request. On a read failure the fake owner retains
  its host buffer through a rejected retry. The host test supplies no hardware recovery procedure.

- Mask test: 0x6110 = 0x00100000 for CH1, rule words in 0x6114 with bits 31:28 = 0xf; the frames tested and failed in
  0x6120 and 0x6128 (they follow the CPU's totals and clear on its reset). 0x610c, 0x4020 bit 15 and 0x4068
  not settled.
- Bode plot: 0x5000 = (output - 1) << 4 | (input - 1) (0x10 for CH1 to CH2); the frequency as a phase step
  0x5008[15:0]:0x5004 = f x 2^48 / 250 MHz (9.1 kHz read during a 1 to 10 kHz sweep); 0x503c **assumed** the
  integration length; 0x5018[31:16] counts the points; 0x501c..0x5038 change with every point. 0x6058 bit 0 read 0
  every time.

### 9.5 Generator

Generator 2's words are generator 1's moved by 0x100000 (output 0x50004, amplitude 0x20020, offset 0x10108), its
waveform memory from 0x200000, its relays `:AFG:RELAY:CH2:...` on the same microcontroller. **Verified on the unit**
(hp197's MHO98, generator 2 into CH2 at 1 MOhm, 1 kHz 1 Vpp, this oos-ui over mho-dev-49): sine 1.017 Vpp 1.0004 kHz rms
0.353 V, square 1.064 Vpp 999.999 Hz, ramp 1.008 Vpp rms 0.288 V, pulse 1.020 Vpp, noise 0.92 Vpp rms 0.130 V, DC 0.3 V
0.307 V. Both together, generator 1 a 1 kHz square into CH1 and generator 2 a 2.5 kHz sine of 0.6 Vpp into CH2: 1.037
Vpp 999.9995 Hz and 0.615 Vpp 2.4998 kHz; generator 2 off left generator 1 unchanged (1.036 Vpp).

**Relay-off requests (host tests only).** OOS leaves the generator controller alone. An output connected before
boot may stay connected. Neither a processor restart nor an FPGA reload establishes the relay state.

The tests in `hal/src/mho/afg_off/` model part of application 00.01.06. Each recognised command adds an ID
to a ten-entry queue if space remains. Each LF runs at most one ID, the oldest, with the last unit's arguments
from the line just completed. Even an empty line can dispatch stale work with unpredictable arguments. A partial
line survives silence. The fake accepts full relay state headers and decimal pairs. It models the ordinary
rejection of a missing second argument when a partial command merges with the first line. It omits interrupt
effects on that argument and represents other handlers only by their effects on progress.

`hal/src/mho/afg_off.rs` allows 12 s of silence for outstanding work, then sends 16 bursts to the fake, alternating
`:AFG:RELay:CH1:STATe 0,0` and `:AFG:RELay:CH2:STATe 0,0` with one LF each and at least 200 ms between starts.
It ignores input. The timing assumes handlers block for at most 380 ms (up to 29 blocks during the initial
drain). The controller clock and this bound are **unverified on hardware**. With intact lines after the first,
the controller executes the requests from lines 2 and 3 by the time it processes lines 11 and 12 respectively.
The last burst can start 3.0 s after the first. Ten blocking handlers can delay processing lines 11 and 12
until 3.8 s even when every burst fits in the receive ring. The sender can return with both drives unknown.

The low-drive result requires exclusive access, a running application and continued processing through the
sequence. It excludes queued or partial restart, power-on and update requests, and handlers that can hang on
the first line or on unmatched input. Stale work can cause transient closes. Corruption in the last three lines
can leave a drive high. After processing, up to nine relay IDs can remain queued without arguments. Even a
query could operate a relay. Only further relay-off lines are admissible until an independent check establishes
a fresh session. Completion proves neither delivery nor electrical isolation. Both outputs need independent
checks for transients and contact opening before use on a unit.

**Sine arithmetic (host tests only, not yet verified on hardware).** The
[carrier model](../../hal/src/mho/afg_sine.rs) takes a single continuous sine on G1 or G2. Its provisional
frequency intervals are 0.02 Hz to 50 MHz and 0.002 Hz to 100 MHz. The caller supplies the tier. A positive
request outside its interval stays stored with the nearest endpoint as the effective frequency. Neither
interval qualifies a unit. The model sends nothing to the board.

Divide the effective frequency in microhertz by a million and then by 250 million in binary64 before
multiplying by 2^51 - 1 and truncating. Phase uses 16384 codes per turn, truncated from millidegrees.
Phase leaves the table unchanged. For the 16384 samples of one period, round the angular step (one turn
in radians divided by the count), each index times that step and each sine to binary32. Multiply the
rounded sine by 32767 in binary64 and truncate toward zero. Each word holds the even signed sample in
the low half and its odd neighbor in the high half.

The [level calculation](../../hal/src/mho/afg_sine/level.rs) covers only 200 mVpp into high impedance,
zero offset and phase, from 1 kHz through 200 kHz. The [host tests](../../hal/src/mho/afg_sine/level/streams.rs)
use synthetic AC, low-frequency and offset streams. Each slice has a separate channel and purpose label
supplied by the caller. The bytes cannot authenticate these labels. A signed little-endian 32-bit count
and a state byte precede exactly that many 56-byte records. The tests require state bit 0 and limit each
scan to 128 records as a host budget. Empty streams cannot supply a level.

Record offsets in bytes: signed ID at 0, inclusion at 4, interval at 8 and 16, results at 24 and 32,
and selectors at 40, 44 and 48. Numbers are little-endian, binary64 for interval and results, otherwise
32-bit integers. The last four bytes are unused here. Take the first match in stream order for each
lookup. Results require inclusion equal to 1. An invalid selected value ends the calculation.

- AC: zone 0 and amplitude in the nominal interval in nVpp. Select bounds separately ignoring inclusion.
- Offset: selectors (0, 1, 0) for zone, amplitude category and zone again. Ignore the interval.
- Low frequency: category 1, high impedance (load 0), frequency in microhertz above the lower bound and
  at or below the upper bound. These predicates select both bounds and factor. Interpolate from unity
  for IDs below 2. Otherwise take the first result at zero-based index ID minus 2, ignoring that row's
  selectors. Reject a missing index. The second result is unused. This model requires positive factors
  and intervals wholly within 0 to 200 kHz. A falling interpolation subtracts a fraction of the
  difference from the predecessor. Limit the predecessor to 2^20 times the current factor so that
  cancellation at the upper endpoint leaves headroom for the 17-bit coefficient in binary64.

Invert the line between the measured endpoints, then map the nominal interval linearly to 33000 through
95000. Multiply by the interpolated frequency factor and truncate before scaling to 65535.
The nominal interval excludes its lower endpoint. The measured interval includes both endpoints.
Check coverage before inversion so rounding cannot move an endpoint outside the interval. As a numerical
precaution, the model requires each span to be at least 2^-20 of its upper endpoint. This limits the
ratio of endpoint to span to about a million when subtracting nearly equal values in binary64.

The model rejects coefficients above 100000 and offsets that would hold the PWM high continuously.
It assumes the counter visits 0 through 4096 inclusive and the signal is high while the count is at
or below the offset code. Code 4095 leaves one low tick. These checks establish no voltage accuracy.

**Fixed range (host tests only, not yet verified on hardware).** For zero offset and high impedance the
model distinguishes eight ranges. For ranges 0 through 7, the upper limits in mVpp are
20000, 6000, 2000, 600, 180, 55, 16.5 and 5. Equality belongs to the range with that upper limit.
The low-frequency sine model stops at 2 mVpp on the low side. Calibration categories combine the four
smallest ranges into category 0, with categories 1 through 4 for ranges 3 through 0 respectively.

Only 200 mVpp has a combined range and level calculation here: range 3, category 1, zone 0, THS off and
only relay 1 among the four range relays selected. Two synthetic snapshots must agree on the offset zone
and range of each channel. The requested channel must already be in zone 0, range 3. The peer can stay
in zone 0 (ranges 0 through 7) or zone 1 (ranges 0 through 6). A zone change can change the relay
selection even at the same range number. Both gates and both output relay drives must be low and IQ
disabled. These are assumptions. The comparison cannot detect changes between snapshots. It excludes
range changes, peer repair, other loads and nonzero offsets.

**Synthetic transaction (host tests only, not yet verified on hardware).** The
[transaction model](../../hal/src/mho/afg_sine/level/streams/transaction.rs) checks one attempt on
either channel. It compares four observations: initial state, link status, a full period and the final
words. Both outputs stay inhibited throughout. A missing, extra, late or cancelled step discards the
whole result. The model requires a unique attempt number, continuous writer exclusion,
an independently dated controller session with an idle wire and empty parser and queues, and unchanged
clock and link generations. A reply cannot supply that session evidence. All these conditions are
synthetic inputs. No method for establishing them on the board is assumed available.

The link observation is a read of indirect address 0x038 in subclass 1 through the window control word
0x20000. That word reads back the address (bits 11:2), the start bit 29 and the direction bit 31 (1 for
a read). Bit 30 is taken to mean that the read completed. The model requires 0xe0000038 in bits 31:29 and
11:0. Bit 30 can persist from an earlier read. The model therefore requires initial configuration, at least 60
window clock cycles out of reset before the request and at least 10 after the request reached the window.
These counts are model conditions, not measured margins. In the result, bits 0 and 16 must be set. They are
interpreted as link sync and SYSREF capture, which is not confirmed on hardware. A clock change
invalidates the link. A link restart invalidates both channels' shared state. For the two table paths
(G1 mode 0, G2 mode 1) the shared mode word at 0x20018 and its retained copy must both hold the value 0x10000.

Each channel's frequency, phase, amplitude and offset words must match its own request and calibration, the
peer's in every observation. Each channel must also hold the words of a plain sine: carrier gain 0x7fff
(0x130048, generator 2: 0x230048), modulation gain 0 (+0x4c from the same base 0x130000 or 0x230000) and
0 in the noise (+0x6c), modulation (+0x70) and square (+0x7c) controls. Comparing the whole control words
with 0 is a conservative choice of the model. It does not show that the hardware needs every other bit
clear. Unchanged words alone are not enough: a link set-up before the first observation
can already have cleared generator 2's amplitude word, and an interrupted set-up can leave the carrier
gain at 0 and the modulation gain at 0x7fff. Both channels are therefore limited to the fixed range above.

The model does not check the words at 0x20030 and 0x20034, or +0x40, +0x50, +0x54 and +0x78 from each
base, or any other generator word. A wrong value there can pass. Bit 0 of 0x20030, 0x20034 or +0x78 may
change the output even with the three controls at 0. This is not verified on hardware.

The waveform memory reads back 0. A period is therefore the observer's record of the words requested, not
a readback from the board. The other words are supplied by the observer too. The model does not establish that
they can be read back. At zero phase both channels have the same period, so the samples cannot show
which channel's table was recorded.

A match checks only the supplied observations. It establishes neither table delivery nor playback,
contact position or electrical isolation. The model has no enable step.

- Output: 0x40004 bit 0. Amplitude: 0x2001c, a multiplier of the full scale: the unit's
  AC calibration coefficient for the amplitude, offset and frequency (`cal_ac_chan*.hex`), times its low- and
  high-frequency flatness factors (`cal_lfflat_chan*.hex`, `cal_hfflat_chan*.hex`; noise takes none), capped at
  100000, as a fraction of 100000 scaled to 65535; within a relay gear it is linear in the amplitude. The words
  therefore differ from unit to unit.
- Offset: 0x10100 (generator 2: 0x10108): bits 31:16 the code
  trunc((V + 2.75) / 9.702 x 4096), bits 15:0 0x1000, where V is the offset in volts corrected by the gain and bias
  of the unit's offset calibration (`cal_offset_chan*.hex`, chosen by offset zone: up to 2 V, or above) and divided by
  10 above a 2 V offset or a 2 Vpp amplitude. The generators' set-up first writes 0x3fff3fff to both offset words,
  before any calibrated offset; 0x3fff3fff denotes that state, not an offset. The relays and
  the zone selectors that go with the offset zone are written with it.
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
- Modulation. **Seen on the unit** (one setting each): AM 100 %, 100 Hz: 0x130070 = 0x9, 0x130048 = 0x13004c = 0x3fff,
  the rate 0x13000c = 0xd6bf94d5; FM 100 Hz: 0x130070 = 0x11, 0x130050 = 0x0d6bf94d; PM 90 degrees: 0x130070 = 0x21,
  0x130054 = 0x4000. **Seen on an MHO934 outside OOS** (issue #1019, generator 1;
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
    was off; with the modulation on first the type switched. FM and PM, **seen on the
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
    5 MHz 0x7d32, 10 MHz 0x7ea4, 20 MHz 0x804c, 30 MHz 0x8193, 50 MHz 0x8652, 70 MHz 0x8d54, 100 MHz 0x8ab2: the amplitude word rises with the frequency (by 12 % at 100 MHz) where OOS keeps it.
  - Amplitude and offset: the amplitude word at 10 mVpp to 20 Vpp (0x7dcf, 0x5010, 0xc871, 0x7d96, 0x4f4a, 0xc635,
    0x7c2a, 0xf850, 0xb32b, 0x706f, 0xe172 at 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10, 20 Vpp) steps in each
    gear of the relays (not seen here: they are set over the board's controller). The offset code (0x10100, bits
    31:16) at 1 Vpp: 0 V 0x047a, +0.3 V 0x04f5 (123 codes, as on the MHO98), -10 V 0x0319, -5 V 0x03c2, -1 V 0x02df,
    +1 V 0x0615, +5 V 0x0537, +10 V 0x05df: not monotonic, so the offset also changes gear (the earlier 11
    codes for 0.3 V were taken with the amplitude gear the unit happened to have).
- At a restart of the application the board's microcontroller is asked for its identity (it answers as AFG,
  version 00.01.06) and for the DAC's registers 0x64, 0x6c and 0x6d (1, 0xc007, 0x90); no DAC set-up is sent, only one
  DAC value (0x02, 0x2082). So with the board powered the DAC keeps its set-up; its state right after a cold power-on
  is not yet seen.
- Start: generator 1's and 2's words share a serial DAC link to the DAC, set up in the block 0x20000 to 0x20818
  (with the amplitude words 0x2001c and 0x20020 in it). In each of the CPU's starts the generators' start
  writes its 17 words (0x20008 to 0x2002c without the amplitudes, 0x20400 to 0x2040c,
  0x2080c to 0x20818, then 0x20004 last; with them 0 into generator 2's amplitude 0x20020, which OOS leaves to the
  generator's own words) four times, each followed by 0x10120 = 1, then 0 with no wait between: the DAC sync request.
  The ADCs' start writes none of it (section 4). What the words set is not known. The start sequences that show the
  four passes inherit a configured FPGA; whether one pass is enough after OOS's load of the FPGA is not known. OOS
  writes none of these words.
