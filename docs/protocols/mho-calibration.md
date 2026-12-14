# MHO900 calibration files: container, layouts, the record a setting selects

The code is `hal::mho::calfiles` and the command `oos-fpgad calfiles` ([mho.md](../mho.md)). Status: the files of two
MHO984s (hardware code 3) pass these checks under the stock system, and one unit's pass OOS's reader on the unit
(**verified on the unit**); the tests use synthetic files only.
OOS reads the files and never writes them (ADR 0009); their values are
the unit's own and are never in the tree (ADR 0013).

## 1. Where the files are

The stock system keeps a unit's calibration in `/rigol/data/` and reads each file at its start; when a `cal_*.hex`
file is missing or fails a check there, it takes the copy in `/rigol/data/default/`, each file on its own. The default
directory holds only `cal_vertical.hex`, `cal_lsb.hex` and `cal_la.hex` (copied from the update package): there is no
default for `cal_adc.hex`, and for the `AdcStrayN.hex` files there is no fallback. A successful fallback is no check
that the calibration suits the unit.

## 2. The container (a checked stream)

The same container as the DHO800/DHO900's ([self-cal.md](self-cal.md), section 7.1; `hal::dho::calfile`), all
integers little-endian:

| offset | bytes | field | the stock start's check |
|---|---|---|---|
| 0x00 | 4 | CRC32 of the header, bytes 0x08 to 0x1b | must match |
| 0x04 | 4 | header length | must be 20 |
| 0x08 | 4 | version | none |
| 0x0c | 8 | date and time | none |
| 0x14 | 4 | payload length | must be the size it expects for this file |
| 0x18 | 4 | CRC32 of the payload | must match |
| 0x1c | | payload | |

The CRC is the usual reflected CRC32 (polynomial 0xedb88320, start and final XOR 0xffffffff). The stock start checks
in this order: the file size against 28 bytes plus the expected payload, the header length, the header CRC, the
declared payload length, the payload CRC; it accepts bytes after the payload. A passing file shows that the bytes are
those that were saved, not that the coefficients are right for the unit.

## 3. The files

| file | payload bytes | records | on the units seen |
|---|---:|---|---|
| `cal_vertical.hex` | 1,794,240 | 10 banks × 4 channels × 801 records of 56 bytes (section 4) | yes |
| `cal_lsb.hex` | 192 | 24 binary64: volts per offset-DAC count, per channel and input-gain selector (section 5) | yes |
| `cal_adc.hex` | 1,936 | 11 ADC correction banks of 0x70 bytes, then 4 SPU fine-gain banks of 0x40 bytes from 0x4d0; the 448 bytes after them have no known use | yes |
| `cal_afe_zero.hex` | 560 | 4 channel blocks of 0x8c bytes: 35 words of front-end zero corrections | yes |
| `cal_afe_bandwidth.hex` | 320 | 4 channel blocks of 0x50 bytes: 20 words of front-end bandwidth corrections | yes |
| `cal_la.hex` | 8 | 2 logic threshold codes (D0–D7, D8–D15) | yes |
| `cal_clock.hex` | 8 | 2 clock-PWM codes | no |
| `cal_ext.hex` | 160 | 2 EXT level rows of 0x50 bytes | no |
| `cal_ddr.hex` | 48 | a block of six DDR codes | no |
| `AdcStray0.hex` … `AdcStray3.hex` | 3,648 each | 19 scale-class blocks of 0xc0 bytes | no |

The stock start reads all of them; the files marked "no" are written only by calibrations the units seen never
ran, and the stock system goes on without them. `oos-fpgad calfiles` requires the six others. The generators'
calibration files (`cal_ac_chanN.hex` and the like) have another container and are not read here.

## 4. `cal_vertical.hex` and the record of a setting

A record starts at payload offset `bank·0x2bce0 + channel·0xaf38 + index·0x38` (bank 0–9, channel 0–3 for CH1–CH4,
index 0–800):

| offset | type | field |
|---|---|---|
| 0x00 | i64 | scale key, nV/div |
| 0x08 … 0x20 | 7 × i32 | selectors: input gain, VGA, ATT, SGA, SGAR, MUX, MUXR |
| 0x24 | 4 bytes | no known use |
| 0x28 | binary64 | digital gain (an input to the FPGA's processing) |
| 0x30 | i32 | offset-DAC zero code |
| 0x34 | 4 bytes | no known use |

The DHO800/DHO900's records have the same layout (`dho::afe::Rec`).

**Index.** The stock system does not go by the keys in the file: it takes the first key of a fixed grid of 801 scales
at or above the requested scale (input referred), the grid of `dho::afe::scale_ladder` (100 µV/div to 10 V/div, each
decade in steps of 2, 5 and 10 % of its start). The loaded record's key has to be the grid's; above 10 V/div there is
no record.

**Bank.** From the bandwidth selector the vertical setting gets and the impedance:

| selector | stock label | 1 MΩ | 50 Ω |
|---|---|---:|---:|
| 2 | 20 MHz | 0 | 5 |
| 9, 10 | 200, 250 MHz | 1 | 6 |
| 12 | 350 MHz | 2 | 7 |
| 14 | 500 MHz | 3 | 8 |
| 17, 18 and any other | 800, 1000 MHz | 4 | 9 |

For a full-bandwidth request the stock system uses selector 2 up to 0.2 mV/div, 10 up to 0.5 mV/div, and above
that the model's own: 12 for the MHO934 (350 MHz), 14 for the MHO954 (500 MHz), 17 for the MHO984 (800 MHz) and 18
for the MHO98 (1 GHz), except that at 1 MΩ the 800 MHz and 1 GHz models get 14. So an MHO984 at 1 MΩ and full
bandwidth uses bank 3, and at 50 Ω bank 9. The model comes from the unit's `vendor.bin` (`oos_hal::model`).

**The first target.** CH4 alone at 1 MΩ, DC, 50 mV/div, full bandwidth on an MHO984: selector 14, bank 3, channel 3,
index 430 (key 50,000,000 nV/div). At 100 mV/div the index is 480.

## 5. `cal_lsb.hex`

The coefficient of channel `c` (0–3) and input-gain selector `g` starts at `c·32 + g·8` at 1 MΩ (`g` 0–3) and at
`0x80 + c·16 + g·8` at 50 Ω (`g` 0–1). It gives volts at the input per count of the channel's offset DAC, not per
ADC code.

## 6. What `oos-fpgad calfiles` prints

Per file in `/rigol/data` (and the stock defaults that are there): its size, `CRC ok` with its record counts, or
`FAILED` with the first check that failed (in the order above); a required file missing fails the run, an
optional one is reported absent. Then the model and its selector, and the CH4 record of section 4 with whether its
key is the grid's. The record's selectors, gain and zero code, and the LSB coefficient for its input gain, are printed
only with `--values`. `--dir DIR` reads another directory (a copy on a computer), `--model NAME` sets the model. Exit
code 0 when every required file passes and the record's key is the grid's, 1 otherwise.
