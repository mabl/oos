# MHO900: the platform, and a first acquisition by hand

An OOS build for the Rigol MHO900 (MHO934, MHO954, MHO984, MHO98): the screen, touch, network, the web remote, SCPI,
storage and updates of OOS on the MHO900's main board, and, as a **preview** (ADR 0082), its acquisition: with the
unit's own recordings of the stock system on the scope ("Setting a unit up" below) the build starts the acquisition
board at every boot and measures; without them it shows the **demo signal**. Of the front panel it reads the keys and sets the LEDs. The decisions are
[ADR 0028](adr/system/0028-mho900-platform-port-without-acquisition.md) (superseded by [ADR 0082](adr/hardware/0082-the-mho900-measures-as-a-preview-from-its-own-recordings.md)) and
[ADR 0084](adr/hardware/0084-mho900-first-acquisition-from-the-units-own-snapshot.md); how a port is built in general
is in [porting.md](porting.md).

**Verified on two units (owners' reports, 2026-11-21, build `mho-dev-1`):** an MHO98 (GitHub issue #4) and an MHO934
(issue #248) started OOS from the ADB install: the screen with the demo signal, touch, System info, Ethernet with DHCP
(100 Mbit/s, MHO934), SSH and the web remote (MHO934), the fan; the next power-on started the stock system with its
calibration and licences. Not working in that build: the front panel (not read), the RTL8821CU WLAN stick (no driver),
the model (vendor.bin could not be opened, MHO954 assumed). The rest of this page says what is known how. What it rests on is the platform probe of one MHO954 (firmware 00.01.00, hardware 3, GitHub issue #4), compared with the
stock survey of a DHO924S. The probe of one MHO98 (the same firmware and hardware code) shows the same board: its device
tree, I2C devices, GPIO use, partitions and drivers are the MHO954's; only the licence files under `/rigol/data`
differ. The probe of one MHO934 (GitHub issue #248) shows the same again.

The work on the MHO900 happens on the branch `oos-mho`, not on main, and its test builds are the pre-releases
`mho-dev-N`. Pull requests for the MHO900 go against `oos-mho` ("Working on the MHO900" below).

## What the MHO900 shares with the DHO800/DHO900

From the probe (reported by one unit, not checked on hardware by us):

| Part | MHO954 (probe) | Same as DHO800/DHO900 |
|---|---|---|
| SoC, memory | RK3399, 4 GB, the same memory map | yes |
| stock system | Android, kernel 4.4.126, started from the SD card | yes |
| card layout | `mtdparts` word for word as on the DHO (misc, boot, recovery, backup ... rigol at the same sectors) | yes |
| PMIC | RK808 with every rail at the same voltages, two SYR82x with the VSEL pins GPIO1_C7 / GPIO1_B6 | yes |
| panel | 1024x600 DSI, ID 93 65 04 (JD9365), the same timings and reset pin | yes |
| touch | FocalTech on i2c2 at 0x38, interrupt GPIO4_A6, reset GPIO4_A7 | yes |
| other I2C | ADC128D818, five TMP421, an MB85RC64 FRAM, RX8010 RTC | yes |
| Ethernet | RK3399 GMAC, Motorcomm PHY, reset GPIO3_B7 | yes |
| keys | `rk29-keypad` (SARADC keys of the reference design, power key) | yes |

## What differs

| Part | MHO954 (probe) | DHO800/DHO900 |
|---|---|---|
| FPGA | a bitstream the SoC loads at every start (`sparrow3_K160T.bit`, `sparrow3_RT688.bit`), over GPIOs (`programb` GPIO1_B5, `initb` GPIO2_C7, `done` GPIO2_C4) | Zynq XC7Z015 from its own flash |
| PCIe | XDMA `10ee:7024`, PERST# on GPIO1_A3 | `10ee:7022`, PERST# on GPIO2_C2 |
| sample clock | a TI LMK04826 on a 3-wire bus on GPIO1_C1..C3, and a `sysref_reset` line (GPIO1_C6) whose destination is not known (the ADCs have no JESD204 link: protocols/mho-acquisition.md, section 4) | LMX2582 on GPIO0_A2/A3/A6 |
| front ends | the same AFE chip selects, plus four sets of select lines (`a`, `b`, `c` on GPIO3_D2..D7, GPIO4_A1..A3, GPIO4_C5, GPIO4_D0, GPIO4_D1) and four `afe_rms` inputs (GPIO4_D2..D5) | four RT1642 on the AFE bus |
| generator | an option on its own board with its own MCU firmware (`afg_uart`) | on the main board |
| fan | PWM1 (GPIO4_C6), 25 kHz, `pwm-fan` | on/off line GPIO4_A5 |
| beeper | not on GPIO4_A3 (that pin is an AFE select line) | `pwm-gpio` on GPIO4_A3 |
| backlight enable | none (GPIO1_C2 is the PLL's chip select) | GPIO1_C2 |
| calibration | other files (`cal_ac_chan*`, `cal_hfflat_chan*`, `cal_lfflat_chan*`, `cal_offset_chan*`, `cal_afe_bandwidth` ...) | `hal/src/dho/calfile.rs` |
| WLAN stick shipped | RTL8821CU (`0bda:c820`) | RTL8188EU |

## What the build does

- **Kernel**: the same kernel as the DHO, with the device tree `kernel/dts/rk3399-rigol-mho900.dts`. It takes the DHO
  tree and changes what is the DHO's: PCIe with the MHO's PERST# (GPIO1_A3), spi5 with a spidev for the FPGA's image,
  the bring-up's lines named as stock names them, no spi1, no beeper on GPIO4_A3, no backlight enable on GPIO1_C2, no
  fan line on GPIO4_A5. The fan runs on PWM1 at full speed from the start (`pwm-fan`, `CONFIG_SENSORS_PWM_FAN`), until
  the CPU's thermal zone takes it over (below, "Fan"). The
  MHO's acquisition pins are named for the bring-up and the first acquisition (the front ends' bus and their select
  lines) and driven only by them.
- **Image**: `rootfs/board/mho`: the PCIe host and xdma modules (loaded only by the bring-up below), the touch driver, `/rigol` mounted read only (vendor.bin
  for the model and the MAC). `oos-board has-hardware` says no, so rcS starts no bring-up and oos-ui starts without
  `--hw`.
- **oos-ui**: `ui/src/board/mho` behind `Board`. It starts no acquisition thread, applies nothing and drives no
  generator. Touch is the input, and a USB mouse or keyboard where the build has them. The **front panel** is listened
  read on UART0 at 1.5 Mbaud with the DHO's frames (`FA cmd data crc7 AF`, protocols/frontpanel.md). **Verified on
  the unit** (an MHO934, GitHub issue #248, from mho-dev-4 on): every key and knob sends the DHO's codes (the seven
  knobs the DHO's pairs 0x8a/0x8b to 0xea/0xeb), and the DHO's LED frames switch all LEDs on and off. Every frame and
  every byte that starts none goes to `/tmp/oos-panel.log`; keys act as keys, and oos-ui sets the LEDs as on the DHO
  (which bit lights which LED on the MHO900 is not yet verified on hardware). The power menu sends the DHO's power-off
  and restart frames; no other command goes to the MCU.
  `oos-panel` (on the image) shows the log and sends, only when the owner asks, the DHO's version query, "UI loaded",
  all LEDs on/off, or the DHO's power-off and restart frames (`power-off`, `restart`, after closing the card as
  oos-ui's power menu does on the DHO). **Verified on the unit** (an MHO934, mho-dev-65, issue #248): `power-off`
  switched the scope off and the power key on again, `restart` restarted it; both came back in the stock system, as every power-on does after a one-shot start of OOS (below). From
  mho-dev-66 the power menu sends them: **verified on the unit** (the same MHO934), Power off and Restart from the
  screen did the same. Scales 1 mV/div to 10 V/div (the stock system takes 500 uV/div as 1 mV/div:
  verified on the unit), couplings DC, AC, GND and 50 ohm, depths to 100 M: from the data sheet, **assumed**; they only
  shape the demo. A notice on the screen says that OOS does not acquire.
- **oos-hal**: `hal/src/mho` describes the board for the neutral code (`Target`): the card layout (the DHO's), the
  models, `acquisition: false`. The model comes from vendor.bin with the keys found in the stock software
  (`hal/src/vendorkeys.rs`). In `mho-dev-1` that search found nothing on both units; it now also looks into the
  libraries the stock package keeps compressed, and when it still finds nothing the warning in System info says what it
  searched. Until then an owner sets the model by hand: `echo "model = MHO98" > /oos/limits.conf` over SSH, then
  restart; that shapes the screen and the diagnostics, not the own start ("Model identity" below).
  `Platform::drives_hardware` is false in this build, so `oos-fpgad` refuses every
  hardware command but the two run by hand (`bringup`, `mho-start`) and oos-ui drops `--hw`, whatever the vendor
  file says; it keeps `--fpga-live` only for the first acquisition (`oos-mho-live`).
- **Updates**: packages of this build are for `mho900-recovery` (the stock card's `recovery`) or, for a card of our
  own with U-Boot, `mho900-uboot`; a DHO package is refused on an MHO and the other way round, and a package for one
  way of starting on the other (docs/update.md). The first install takes no MHO900 model by itself (no variant has
  run OOS): it needs `--any-model` (`oos-any-model.txt` on the stick).

- **WLAN**: the RTL8821CU stick of the MHO900 gets `rtw88` (`rtw88_8821cu` of Linux 6.12, firmware `rtw8821c_fw.bin`
  and its Bluetooth firmware from linux-firmware); `oos-wlan` picks it by the stick's USB id (docs/wlan.md). Not yet
  verified on hardware.

Not in it: power off from the front panel (no power command goes to the panel MCU; switch off at the power key or
the mains), the beeper, the FPGA temperature.

## Fan

The stock system drives the fan's PWM (PWM1, 25 kHz, `pwm-fan`, 0 to 255) between 30 % and 100 % with a regulator
of its own, from the SoC's temperature (`thermal_zone0`): on an MHO98 it kept it at 175 to 186 at 54 to 56 deg C
(**verified on the unit**, GitHub issue #4, read from `/sys/class/hwmon` under the stock system). The five TMP421 on
I2C bus 4 have no driver bound under the stock system, so their temperatures do not take part there.

OOS leaves it to the kernel's thermal framework: the device tree gives `pwm-fan` eight levels from 77 (30 %) to 255
and the CPU's thermal zone five active trips (38, 42, 46, 48 and 50 deg C, 2 deg C hysteresis), each mapped to a range
of levels (1-2, 2-3, 3-5, 5-6, 7). Active trips are handled by the `step_wise` governor, which `oos-board early` gives
the zone (`/sys/class/thermal/thermal_zoneN/policy`; the kernel's default, `power_allocator`, only drives cooling
devices with a power model, so it leaves a fan alone). Above a trip the fan rises one level per second while the
temperature rises, up to the map's highest level; it falls back once the temperature is below the trip by its
hysteresis; below 38 deg C it is at level 0. The fan runs at full speed from the driver's probe until the governor
first acts, and stays so if no thermal zone takes it. The CPU's own passive trips stay (the frequency is lowered from
85 deg C). `cat /sys/class/hwmon/hwmon*/pwm1` and `/sys/class/thermal/cooling_device*/cur_state` show the fan's level.

## Reporting back

An owner who tests a build sends what it saw with one command over SSH, which only reads:

```sh
oos-mho-report
```

It writes `/oos/mho-report-<date>.txt` (and a copy on a USB stick in the front port): the build, the start's report
(`/oos/mho-start.txt`), the screen's log, the fan and temperatures, and the lines of the generator, counter, logic
analyser, roll, depth, peak detect and 50 ohm. Lines with a MAC address, a network address or the word "serial" are
left out, so the file can be attached to the GitHub issue as it is: `scp root@<scope>:/oos/mho-report-*.txt .`.

## Testing a build

From mho-dev-71 on, one command on a computer tests a build, with generator 1 on CH1 through a BNC cable (or
`--source comp`: a probe on the probe compensation output):

```sh
python3 mho-test.py <scope> [--starts N] [--variants fast,arm-no-reset,...]
```

It starts the acquisition N times (default 2) in each variant, in turns: the default, without the ADCs' alignment
measured (`align-off`), and each variant named (`fast`, `arm-no-reset`, `arm-pause`, `s1000-stock`, `no-adc-sync`, `sync-delay`, `capture`, `core-cal`, `align-search`, `search-off`:
the files in `/oos` the acquisition reads at its start, `VARIANTS` in the tool). After each start it steps through ten
time bases from 5 ns to 10 ms/div, two and four channels at 1 us/div, the falling slope at three time bases and the
trigger level at a quarter and three quarters of the square. For each step it counts from the screen's log the frames
on the wrong slope's edge and the frames dropped, reads the frequency, top, base and the extremes over SCPI, and judges
the step: a spike beyond the square's levels, a wrong frequency (from 1 ms/div), a frame on the wrong slope. The folder
`mho-test-<date>` gets `summary.txt` (one row per step, the starts without a fault per variant at the end), `raw.txt`
(the screen's log of every step) and the scope's report; attach the three to the GitHub issue. `--no-restart` tests
the running acquisition once. It uses ssh as root and SCPI (port 5555), takes about six minutes per start, and leaves
the scope in the default: no variant file, the generator off.

From mho-dev-72 on, `--pokes` runs one start of the default instead and tries set-up words at 1, 2 and 10 us/div
(`POKES` in the tool, written over each plan through the file `/oos/mho-poke`), then the trigger level in tenths of
the square at 1 and 10 us/div (about 25 minutes). The summary counts the frames with the right edge at the trigger
point, with the other one and with none. From mho-dev-73 on the screen does not show a frame with the other slope's
edge at the trigger point (below 1 GSa/s about half of them on an MHO98, issue #491); the summary still counts them.
`--duty` (generator 1 only) runs one start of the default with generator 1's 1 kHz pulse at 10, 25, 50, 75 and 90 %
duty, the rising slope at 2 and 10 us/div and the falling one at 10 us/div (about 10 minutes per start): whether the
frames on the other slope follow the time the signal spends high or low. `--skew` (from mho-dev-75 on) stops ten
single records at 5 ns/div (4 GSa/s) on the square's rising edge and ten on its falling edge, reads their samples and
writes for each of the sixteen sample phases (sample index modulo 16, from mho-dev-77 on; modulo 8 before) where it crosses the middle of the step, against
the phases' median, and how often the whole stream crosses it near the step (1 when the cores agree): the skew
between the ADC cores, per start and variant (about 2 minutes per start, default and `align-off`). From mho-dev-76 on it
also writes every record's samples to `samples.txt` (attach it too), and a record on the other slope's step is
measured on that step. From mho-dev-95 on the start searches the ADCs' alignment words from test pattern 9 by default,
and `--skew` also runs the variant `search-off`, which keeps the measured words (`/oos/mho-adc-align-search-off`;
mho-dev-88 to -94 ran the search as the opt-in variant `align-search`, mho-dev-79 to -87 ran `core-cal` there, each ADC
core's own calibration); `raw.txt` holds its log line. The script of the `oos-mho` branch puts the
square's middle at the screen's centre for those records (CH1's offset), and every run with the generator first writes
CH1's mean with generator 1 off. In every run a square smaller than 1.5 V is set to about three divisions and
put at the screen's centre, and a larger one whose middle lies more than 0.25 V off 0 V is centred with CH1's offset
for all steps, and the measurements are asked again until the first frames came; the zoom is closed first (the measurements are made over
its window). `--calib` (the same script, generator 1 on CH1) runs the default only and records
in each start pattern 9's lanes, then `--skew`'s records, then pattern 9 again, so the lanes and the square's steps
of one start can be compared. `--pattern` (from mho-dev-80 on, no cable
needed) stops four records at 4 GSa/s of each of four sources: the normal data, the FPGA's ramp in place of the samples
(0x1004 bit 12 through `/oos/mho-poke`) and the ADCs' two test patterns (`/oos/mho-adc-pattern` with 5 or 9). For the
ramp it gives each of the sixteen phases' distance from a straight line in samples (0 when the phases are in step), for
each record the first 32 bytes and how many values each phase holds, and for pattern 9 each phase's shift against
phase 0 in samples of its own; `samples.txt` holds every record. `--slip` (no cable either) keeps pattern 9 on and
writes a list of slip words into 0x101c through `/oos/mho-poke`, two records each, and gives the shifts after each.
`--lanes` (no cable, one start per variant) applies six settings with pattern 9 on in the default and with each part
of applying a setting left out (`skip-all`, `no-adc-sync`, `skip-pre-reset`, `skip-align`, `skip-delays`, `skip-adc`;
`/oos/mho-apply-skip`, from mho-dev-81 on), and gives for each setting the lanes, how many phases of each ADC are out of step (0 + 0: in step) and whether the lanes
stayed those of the first setting; from mho-dev-83 on it runs the default (ADC registers written only when their value
changes) and `adc-always` (written with every setting, as up to mho-dev-82, `/oos/mho-adc-always`). `--adcreg`
(mho-dev-84 or later, no cable) keeps one setting with pattern 9, writes one group of ADC registers and pulses at each
trigger change (`/oos/mho-adc-poke`, with the lines `reset` and `sync` from mho-dev-84 on) and tells whether the lanes
moved. `--skewreg` (mho-dev-84 or later, generator 1 on CH1) writes groups of `SKEW_GROUPS` the same way and reads the
square's step after each: whether the samples' own shifts moved, and how often the stream crosses the step's middle. `--eyes`
(mho-dev-85 or later, generator 1 on CH1) takes `--skew`'s records in the default and in `lines-ref`
(`/oos/mho-adc-lines-ref`: every data line's tap at one reference line's window), three starts each.
`--restarts` (mho-dev-87 or later, generator 1 on CH1) takes `--skew`'s records after three kinds of restart in turns:
`full` (`oos-mho-live`), `warm` (`oos-mho-live --no-bringup`: the ADCs, the link and the FPGA's configuration again,
clock chip and FPGA image kept) and `ui` (only oos-ui again: the data lines and the alignment), and tells whether the
samples' own shifts are those of the start before and of the last full start, so which part of the start sets them.
`--alignsweep` (mho-dev-87 or later, generator 1 on CH1) restarts `full`, `ui` and `warm` once each and after each
writes the ADCs' alignment word 0x1020 through `/oos/mho-poke` with one field at a time set to 0 to 4 (the best kept
for the next field: each field moves one class of the sixteen phases modulo 4, so the score adds up each class's
spread), gives for every word the phases' spread, the score and each phase's place, then takes `--skew`'s records
with the words found, and records the ADCs' test patterns 5 and 9 with the words found and with the measured ones.
`--autoalign` restarts the same way and finds the words from test pattern 9 alone (the lanes that the clean words gave
on an MHO98, the same after every kind of restart), then takes `--skew`'s records with them: whether the start can
find the words without a signal on an input. `--searchnow` (mho-dev-93 or later) restarts the same way and has the
scope run its own search in `--skew`'s view (`/oos/mho-adc-align-search-now`, read at the next trigger change), then
takes `--skew`'s records.

## Recording the generator's modulation

The generator's modulation (AM, FM, PM) is not driven by OOS yet: the screen's settings are not passed on to the
generator board (issue #1019). Three modulation words of generator 1 are known from one stock setting each (section 12.5
of [protocols/mho-acquisition.md](protocols/mho-acquisition.md)); the depth, the deviation, the modulating frequency and
the modulating shape need a recording of what the stock system sets over their ranges. With the release's
`mho-check.py` and `mho-modulation.py` in one folder, on the computer, under the **stock system** (not under OOS):

```sh
python3 mho-modulation.py <scope-ip> [--gen 1|2|both] [--quick] [--extra]
```

It needs network adb as root and SCPI on port 5555, as `mho-settings.py` does. It steps each generator through AM, FM and
PM over SCPI, one setting at a time (a sine of 10 kHz at 1 Vpp as the carrier; the depth or deviation from 0 to its
largest; the modulating frequency from 2 mHz to 1 MHz; each modulating shape; for FM the carrier at 100 kHz and 1 MHz;
AM on a square, a ramp, a pulse and noise as the carrier, at 0.5 and 2 Vpp and with an offset), reads the generator's
block of FPGA words after each step (reading only) and sets the generator back; about four minutes for each generator
(`--quick`: two). The output may stay unconnected. `--dry-run` prints the steps without touching the scope. A command
the scope refuses is tried in its next spelling, and every refusal is in the file. The modulation type is checked with
the query after it is set, and tried with the modulation on if the plain command does not switch it (an MHO934 under
its stock system took `:MOD:TYPe FM` and went on answering AM). `--extra` also steps the carrier's frequency up to
100 MHz, the amplitude from 10 mVpp to 20 Vpp and the offset from -10 V to +10 V (nothing connected to the output). Attach
`mho-modulation-<model>-<date>.txt` to issue #1019; the first part of it lists, for each step, the words that changed.

## Working on the MHO900

The MHO900 is not part of main and not part of the release builds yet: its code lives on the branch `oos-mho`, which
takes main in by merges, so a change of main reaches it and the MHO900 builds stay on main's state. To work on it:

1. Fork the repository and start a branch from `oos-mho` (not from main).
2. Change, then run `tools/check.sh` (it builds the MHO900 as well) and `tools/privacy-scan.py`. Build an image for
   a unit as in "Build" below.
3. Open the pull request against `oos-mho`. CI runs the same checks as for main. The maintainer reviews and merges;
   it is squashed into one commit, and the next `mho-dev-N` carries it.

The ground rules are main's ([CONTRIBUTING.md](../CONTRIBUTING.md), [AGENTS.md](../AGENTS.md)). Three matter most
here: a hardware fact states how it is known (verified on the unit, assumed, not yet verified on hardware; ADR 0015),
it is written into this page or [protocols/mho-acquisition.md](protocols/mho-acquisition.md) as behaviour at the
scope's interfaces before the code uses it (ADR 0030), and nothing of the stock firmware comes into the tree or the
texts around it: no files, code or data of it, also not as a recording or a table (ADR 0013). A function that has
not run on a unit stays off by default (ADR 0010); a file under `/oos` that switches it on is the usual way. Test
results from units go into GitHub issue #248 or #4, with `oos-mho-report`'s file ("Reporting back").

## Build

```sh
kernel/build-base.sh                         # one kernel for both boards; the build makes every device tree
OOS_BOARD=mho boot/build-dev-image.sh        # boot/out/oos-dev.img for the MHO900, and MHO900_OOS_Install.GEL
```

The Rust crates take the board from `OOS_BOARD` when they are built (`cfg(oos_board = "mho")`, ADR 0067):
`OOS_BOARD=mho cargo build` in `ui/` and `fpgad/`. `tools/check.sh` builds every family for the scope in its `target`
layer; the board's own tests are in `oos-hal`, which holds every family. The UI's tests are those of the DHO800/DHO900
and run with the default `dho`.

## Trying it on a unit

Two owners have (see the top of this page). The risk is smaller now that the kernel has started on two units, but an
install still changes the card. What keeps it small:

- Work on a **copy of the SD card** (docs/sdcard-backup.md) and keep the original card aside. The install writes the
  boot selection and the `recovery` and `backup` partitions of the card it runs on; the original stays untouched.
- The first install starts OOS **once** (one-shot): the next power-on starts the stock system again. An OOS that hangs
  is left by switching off.
- The stock MHO900 update takes `MHO900_OOS_Install.GEL` from a USB stick (Storage > Upgrade): **seen on the unit**
  (an MHO954, mho-dev-80, issue #4), where it ran the installer, which wrote `oos-install.log` on the stick. The first
  install needs an empty `oos-any-model.txt` next to it, as the model cannot be read from vendor.bin yet; without it
  the installer stops before writing anything and the screen says the update failed. Over ADB the same install runs
  without the stock update (`oos-update gel-install ... --any-model`, docs/install-usb.md).
- What to look for: the panel lights up and shows OOS, touch works, Ethernet gets an address, the fan runs, and
  `dmesg` from a shell (SSH) says what did not come up.
- One setting of the stock system whole, for the first acquisition under OOS: `tools/mho-check.py <scope-ip> --snapshot`
  right after a power-on, with the probe compensation signal on the channel it names (protocols/mho-acquisition.md,
  section 7).
- The card route writes OOS into `recovery` but does not select it: `boot/switch.py oos` (wiki/Installation.md,
  step 4) or `card-install.py ... --arm` does. The ADB route (`gel-install ... --execute`) selects it itself.
- The front panel under the stock system, without installing: `tools/mho-check.py <scope-ip> --panel` records the
  stock program's traffic on `ttyS0` in both directions while the owner presses each key and names it.
- The front panel: press keys and turn knobs, then `oos-panel log` over SSH. Frames there with the DHO's codes mean
  the same protocol; bytes only under `skipped` mean another framing or speed. `oos-panel version`, `oos-panel
  ui-loaded`, `oos-panel leds on`, `oos-panel power-off` and `oos-panel restart` are single writes to the MCU, worth
  a try only after that.

## Bring-up, step 1 (by hand, for owners who test it)

`oos-fpgad bringup --hw-code N --yes` over SSH starts the acquisition board the way the stock system does
(protocols/mho-acquisition.md, section 1) and stops at the first step that fails, saying what it saw. Nothing starts it
by itself, and nothing of it outlasts a power-off. **Verified on the unit** (hp197's MHO98, hardware code 3, mho-dev-5,
GitHub issue #4) up to `pcie`: the clock chip reads TI's vendor ID before and after the unit's 136 words (the bring-up
then wrote the unit's table), the FPGA takes the
unit's image in 3.0 s and raises DONE, the PCIe link trains at 5.0 GT/s on four lanes (the DHO800/DHO900: two), xdma
binds the endpoint 10ee:7024 with a 64 KiB and a 16 MiB BAR, and the FPGA version reads 0x20260110, the value
mho-check.py reads under the stock system. The `adc` step is verified on that MHO98 and on an MHO934 (issue #248),
where every step ran the same: both ADCs answer all 32 reads, and the ADC clock count reads 49999
(protocols/mho-acquisition.md, section 4).

| step | what it does | what it reads back |
|---|---|---|
| `power` | `adc_power`, `afe_power` = 1 (GPIO0_A1, GPIO0_A2) | |
| `clock` | reads the clock chip's five ID registers over the 3-wire bus (GPIO1_C1..C3); only when they are an LMK04826's it pulses `sysref_reset` (GPIO1_C6: 1 for 1 ms, then 0, as the stock start does) and writes OOS's own table (hardware code 3 and up; protocols/mho-acquisition.md, section 1.1) or, on codes 1 and 2 and with `--clock-table FILE`, the unit's table `/rigol/resource/conf/init_all_clock_V00_0N.txt` (N from the hardware code) or FILE, register 0 with its bit 4 (`SPI_3WIRE_DIS`) cleared as the stock start sends it | the five ID registers before and after, then the PLL2 lock read-back (0x15f, 0x16e, 0x183); the step fails unless the ID is the LMK04826's both times and the read-back is valid (a status multiplexer on the PLL2 lock detect, the loss latch not held clear) and reads PLL2 locked with no loss latched |
| `fpga` | `fpga_power` = 1 (GPIO1_A0); PROGRAM_B (GPIO1_B5) low, then high; the unit's own image from `/rigol/FPGA` (`acq::fpga_image`) over `/dev/spidev5.0` at 25 MHz (slave serial); startup clocks; 5 s after DONE high | INIT_B (GPIO2_C7) low during reset (including queued falling edges), then high; DONE (GPIO2_C4) low before streaming, then high after the checked transfers. The full gate is host-tested only |
| `pcie` | the PCIe host module and `xdma.ko`, with the DHO's retries | the endpoint's device ID, then the registers of `bringup::FIRST_READS` (the same tools/mho-check.py reads under the stock system) |
| `afe` (only with `--until afe`, after `pcie`, hardware code 3 only) | the four front ends set up as the stock start does (protocols/mho-acquisition.md, section 1.2), CH1 to CH4, each before the next, on the front ends' bus alone (no ADC transaction and no FPGA register in the step; the `pcie` step before it reads its diagnostic registers, among them two of the ADC bridge's, as always): per chip OOS's own image, registers 6 and 7, the offset DAC enabled at midscale, the efuse read through register 0, the image and the read again, then the corrected efuse words to 0x2f to 0x34 | register 0 of each chip before and after (bits 15:1, reported only); per chip `passed` with its counts, the efuse words only with `--values`. The step fails, with no set-up write to the chips after the failing one and the instruction to power the unit off, when a bus access fails (also a read of register 0 before or after), when bits 15:1 of register 0 change during a read, or when the two efuse reads differ (before any corrected word is written) |
| `adc` | nothing is written to an ADC: read transfers through the FPGA's SPI bridge (0x3000, protocols/mho-acquisition.md section 4) for registers 0x00 to 0x0f of ADC 0 and ADC 1 | the ADC clock count 0x1210, a meter of two of the FPGA's clocks (protocols/mho-acquisition.md, section 4), with what it says; then each register's raw word, or `-` with what 0x3004 held when bit 16 (valid) was not set. The step fails when the meter never latched (0), has a bit above its 16-bit count set, or, on hardware code 3 and up, reads outside 49999 ± 5 (the DHO800/DHO900's 62500 is not the MHO900's count), or when no read came back valid; `mho-start` stops on the same verdict before it sets or arms anything |
| `adc-start` (only with `--until adc-start`, after `afe` and `adc`, hardware code 3 only) | the ADCs started as the stock start starts them (protocols/mho-acquisition.md, section 1.3): OOS's own bootstrap (110 words to both ADCs in the stock start's order, raw; the OTP control group 0x5f to 0x65 exactly as stock writes it) and its tail, the processing bootstrap (ten writes to 0x1000, 0x105c, 0x1010, 0x1014 and 0x4004) and the DDR readiness test (0x1008 bit 29, at most 201 reads 50 ms apart, after the DDR-skip codes are read and the memory resets set low), the mode-0 corrections from the unit's `cal_adc.hex` (read and checked before anything is switched on: `/rigol/data`, then `/rigol/data/default`, as the stock system does), the SYNC-delay scan, the data-line scan and its taps, OOS's check of every line at its tap (the scan's test with each line at its own tap), the core alignment, QADC, data mode 4, the core alignment again; no acquisition is armed. Then census 3: every register 0x00 to 0x7f of both ADCs but 0x5f to 0x65 read twice | the counts of the bootstrap's classes, the processing bootstrap, the read at which DDR read ready and the time to it (the skip codes only with `--values`), the clock-delay read-back (as written or not; its words only with `--values`), the SYNC delays, the training's reference and the 56 taps, per ADC the narrowest run at the applied taps with the line(s) that have it and every line's run at its tap (lines 0 to 27 as in protocols/mho-acquisition.md, section 1.3), the line check (lines passing per ADC, the failing ones named), each alignment's selections (observations only with `--values`), QADC's time; census 3's lines as in `census` and how many written registers read as written, the others named. The step fails, with the instruction to power the unit off and no cleanup write, on any read of the `adc` step before it not valid (before any ADC write), on DDR not ready after 201 reads (where stock selects block RAM), on a bridge read not valid, a SYNC scan without an edge, a training without a reference or with a line no window holds (no tap applied), a line that fails at its tap (nothing aligned), a QADC core not done within 2 s, or a census read not valid (the census stops there) |
| `first-frame` (only with `--until first-frame`, after `adc-start`, hardware code 3 only) | the first acquisition without a recording (protocols/mho-acquisition.md, section 1.4): CH4 at 1 MOhm, DC, 50 mV/div (`--offset-mv`, whole mV, default 0, within ±1000), 200 us/div, 10,000 points, Normal; an edge trigger on CH4 (`--level-mv`, whole mV, default 0, within 4.5 divisions of the screen's centre: -225 - offset to 225 - offset; NORMAL, or AUTO with `--auto-sweep`): CH4's front end and gear lines, the trigger and the acquisition registers from OOS's formulas and the unit's `cal_vertical`, `cal_lsb`, `cal_afe_zero`, `cal_afe_bandwidth` and `cal_adc` (read and checked before anything is switched on; the unit's own model from vendor.bin, resolved before the lock, as for the own start, "Model identity"), census 4 right after the ADC channel-mode writes (every register of both ADCs but 0x5f to 0x65 read twice, read only, before anything is armed), one Single, then continuous Run for `--frames` frames (default 10); the raw frames to a new folder `/tmp/oos-mho-frames-<seconds>-<pid>` (root only: `single.bin`, `run.bin`); the stop sequence after the last read | the counts (the ADC gain code and the calibration-derived words only with `--values`), each capture's frames and time to readable; per frame its length, extremes, mean, two levels, frequency and duty cycle in volts at CH4's input; whether the Single's frequency is within 1 % of 1 kHz; how many Run frames agree with the Single; census 4's lines as in `census` and how many written registers read as written, the others named (also when a later part fails). The step fails, with the instruction to power off, when no frame becomes readable within 2 s of an arm, a read returns another size, the Single holds no two-level signal with edges or its frequency is not within 1 % of 1 kHz, a Run frame disagrees with it, a gate comes with indices outside the armed range, a census 4 read is not valid, the frames cannot be saved, or (before any write) a front-end write would select an efuse read or the 0x1000 word holds bits its owner does not set |
| `cycle` (only with `--until cycle`, hardware code 3 only) | the ADCs' and front ends' supplies off and on again as the stock system's low-power mode switches them (protocols/mho-acquisition.md, section 4): both lines taken at 1 (requested once a run and held: a later cycle of the run switches the lines the first took), 100 ms, `afe_power` = 0, `adc_power` = 0, 1 s, `adc_power` = 1, `afe_power` = 1, 100 ms, the `clock` step again (ID, pulse, table, ID, lock), 100 ms; `fpga_power` and the FPGA are left as they are; nothing is written to an ADC, and nothing is read or sent while the supplies are off | before anything is switched: DONE high, registers 0x00 to 0x0f of both ADCs every read valid, and the acquisition stopped (0x4030 and 0x4034 through the stock status decoder with the run bit clear: nothing in the bring-up armed one), else it refuses with the supplies on. A supply that does not switch after another has stops the step with "power the whole unit off now". After it the clock meter as in `adc`, and the same reads, every one valid; reads that differ from those before are evidence that the cycle reached the ADCs (not that their supplies discharged), none differing is reported as inconclusive |
| `census` (only with `--until census`, hardware code 3 only) | nothing is written to an ADC: two read transfers back to back for every register 0x00 to 0x7f of both ADCs but the OTP/fuse group 0x5f to 0x65, which is never read (protocols/mho-acquisition.md, section 4): a census before the cycle (pass 0), then `cycle`, then census 1; with `--census-twice` then `cycle` again and census 2. `--until census` runs no separate `cycle` step: the census runs its own | each register's raw word as in `adc`, 16 a line (`census <pass> ADC <n>: ...`), both words (`rr=vvvv/vvvv`) when its two reads differ, the group named as not read; per census the live registers (their two reads differ) by name and how many are left to compare; the status bits by role (bit 1 of 0x07, bit 6 of 0x16 + 8k, which the stock start polls as status) and the registers by role of one ADC (`bringup::ADC_ROLES`: ADC 0's 0x37, which settles at each power-up) named once. The step fails unless every census read comes back valid (pass 0 before anything is switched), and with `--census-twice` unless census 2 reads the same as census 1 (valid bit and data) in every register live in neither, the status bits and registers by role left out (and with none left to compare it fails); the registers that differ are named. Census 1 against census 0 over the registers live in neither: reads that differ are evidence that the cycle reached the ADCs, none is inconclusive |

`--until power|clock|fpga|pcie|afe|adc|adc-start|first-frame|cycle|census` ends after that step (`adc` without it: `cycle` and
`census` go beyond the stock start and run only when named, `afe` runs only as `--until afe`, which leaves `adc` out, or
with `--until adc-start`, which runs `afe`, `adc` and `adc-start`; `--census-twice` only with `--until census`,
`--values` only with `--until afe`, `adc-start` or `first-frame`; `--offset-mv`, `--level-mv`, `--auto-sweep` and
`--frames` only with `--until first-frame`; `--afe-words FILE` only with `--until first-frame`: front-end words
laid over CH4's range application for a bench A/B, read and checked before anything is switched on (one entry a line,
`pre|post REG MASK VALUE [CHIP]`, hexadecimal, CHIP 0 to 3 with CH4 the default and a whole word on another chip,
registers 6, 7 and 0x20 to 0x37, never the efuse read's fields of 0x2a and 0x2b nor those registers of another chip;
or `gear N`; `pre` is written before the application, `post` in a bracket after it; every override passes the same
checks as OOS's own writes), printed as counts, CH4's shadows after the
application with `--values`, and each frame's code extremes, mean and spread; `--repeat N`, 1 to 50, only with `--until adc-start`: after the
start N restarts, each the `cycle` step's supply cycle, `afe`, `adc` and `adc-start` again, then the starts compared
(SYNC codes, taps, selections, narrowest runs at the applied taps and each start's narrowest line(s), QADC's time) and the line `S4 criteria: ...` naming
each criterion of the stage met or unmet, with exit code 1 when one is unmet, and the margin (the narrowest run at
the applied taps per ADC, OOS's report, no criterion: stock accepts a line by its match at the reference's centre, left
or right tap and requires a run of at least 9 taps of its reference only), with a WARNING naming the lines whose run is
under 9 taps; a single start prints the line too, and a start that misses a criterion of its own (alignments that
disagree, a line failing at its tap, a census not valid) ends the run with exit code 1 before any later step);
`--line-check-seconds N`, 1 to 600, only with `--until adc-start` or `first-frame`: in each ADC start whose line check
passed on every line, the check is repeated for N seconds before data mode 4 and the core alignment (the same writes:
per ADC its selection, the calibration pulse, the two reads of 0x1024/0x1028, in the test pattern of data mode 2), and
per ADC the judgements, the failed ones (a line's
low-halfword bit not at the reference's level) with their rate per line and judgement and the lines with a failure,
and the high-halfword bits set (meaning unknown) are printed. It counts failed judgements of the training pattern
(not a bit-error rate of samples): the stock system reads these registers only in its training, in the test pattern,
and nothing establishes what they hold in normal data; a failure is reported, it does not stop the start; a run
interrupted during the repeated check leaves data mode 2 on: power the unit off; without `--yes` it
only lists the
steps, says what it would do and reads the hardware-code straps. The census's raw words are the unit's: like the `adc` step's,
they stay on the owner's terminal or log. With OOS's own clock table it first compares the unit's table with it, register by register and
without values (as `oos-fpgad clock-table --compare` does), prints the counts, and stops before anything is switched
on when the unit's table is missing, unreadable or malformed, or differs beyond the per-field differences documented
in `lmk04826::DIFFERENCES`; `--clock-table
/rigol/resource/conf/init_all_clock_V00_03.txt` writes the unit's table instead, for a comparison on the bench. The
own table is **verified on the unit** (an MHO984, hardware code 3): PLL2 locks and the clock meter reads 49999.
The hardware code is given by hand (`--hw-code 3`: what mho-check.py reported on every unit so
far); the straps are printed with the code they give (the stock system takes GPIO12, GPIO11, GPIO8 and GPIO4,
`hd_code3` to `hd_code0` in OOS's device tree, as bits 0 to 3; an MHO984 of code 3 read `0 0 1 1`), and only the
`afe`, `adc-start`, `cycle` and `census` steps require them to read the code given. The clock chip's frame is that of its data sheet (TI
SNAS605AS: 24 bits, MSB first, a read bit, 13 address bits, 8 data bits); it has not been recorded on a unit. The
five ID registers, the `sysref_reset` pulse, register 0 sent without bit 4 and the lock read-back are those of the
stock start (protocols/mho-acquisition.md, section 1). **Verified on the unit** (an MHO984, hardware code 3): the
five ID registers read the LMK04826's values before and after the table, and PLL2 locks. The pure parts are in
`hal/src/mho/bringup.rs`, the steps in `fpgad/src/mho/bringup.rs`.

What it answers: whether the board's supplies, clock chip and FPGA come up under OOS, and whether the FPGA's registers
read as under the stock system. The next steps (the ADCs and their data lines, the front ends, a first record) build on
its output.

### The clock chip's table (read only)

`oos-fpgad clock-table` prints OOS's own table of the clock chip in the units' file format; `oos-fpgad clock-table
--compare FILE` compares a unit's table with it: one line per register (equal, differs in the documented fields only
or beyond them, written another number of times, or written by one only, with the documented reason), then the
counts, and exit code 0 when no difference goes beyond the documented ones. It never prints a value
of the unit's table ([protocols/mho-acquisition.md](protocols/mho-acquisition.md), section 1.1).

### The calibration files (read only)

`oos-fpgad calfiles` reads the unit's calibration files in `/rigol/data` (and the stock defaults in
`/rigol/data/default`) and checks each as the stock start does: size, header, both CRCs, the payload length it
expects ([protocols/mho-calibration.md](protocols/mho-calibration.md)). It prints per file its size, `CRC ok` and its
record counts or the check that failed, then the record of `cal_vertical.hex` that CH4 at 1 MΩ, 50 mV/div and full
bandwidth selects (an MHO984: bank 3, channel 3, record 430) and whether its scale key is the one the stock lookup
expects. The record's values are the unit's calibration: they are printed only with `--values`. It needs no board
power and writes nothing. **Verified on the unit** (an MHO984, hardware code 3: 6 of 6 required files pass).

## Next: the acquisition

[protocols/mho-acquisition.md](protocols/mho-acquisition.md) describes the acquisition board as the stock MHO900 system
uses it (**not yet verified on hardware**), and `hal/src/mho/acq.rs` keeps it as data: the start-up order (supplies on
GPIO0_A1, GPIO0_A2 and GPIO1_A0, the LMK04826 clock, the Kintex-7 image per hardware code, PCIe), the register blocks,
the ADCs' SPI bridge at 0x3000 and the read-out format. The main result for a port: the register window, the
read-out stream, the run and read-out registers of the SCU and the sample format (7500 codes per division around
32768, the DHO's interleave) are the DHO800/DHO900's. OOS's decode and its measurements therefore carry over once the
board delivers frames.

An owner can check these assumptions under the stock system with `tools/mho-check.py <scope-ip>` (read-only on the
hardware; over SCPI it changes settings and sets them back) and attach the report to the GitHub issue.

Still to be measured on a unit at the bench: the clock and ADC settings, the generators' serial DAC link, the front ends and their
select lines, the calibration files, the generator board and the front panel. Nothing of it is turned on before it
has run on a unit (ADR 0010); `Target::acquisition` stays false until then.

## Setting a unit up (towards a preview)

The goal of the next weeks is an **MHO900 preview**: a build that an owner sets up in three steps and that measures
with the functions below verified on units. Until then every build is a test build. From the computer, with the
release's `mho-check.py`, `mho-settings.py`, `mho-setup.py` and `mho-poll` in one folder:

1. Under the stock system: `python3 mho-setup.py <scope-ip> record`. It records the board's cold start and one
   setting whole (the probe compensation signal on the channel it names, about 5 minutes), then every setting OOS
   needs (nothing connected, about 40 minutes), into a folder `mho-setup-<date>`. It sets every setting back.
2. Install OOS and start it ("Trying it on a unit" above). SSH is off at first: on the scope, System > Network >
   Remote services > Allowed (the network the scope is on), then SSH on; SSH settings > Show password gives the login
   and the password (`ssh-copy-id root@<scope-ip>` once saves typing it). Then `python3 mho-setup.py <scope-ip>
   install`: the recordings go to `/oos`, and the acquisition starts, from then on at every boot.
3. After testing: `python3 mho-setup.py <scope-ip> report` fetches `oos-mho-report`'s file ("Reporting back").

The preview is reached when:

- the functions of mho-dev-36 (fan, peak detect, depth, 50 ohm, counter, generator, roll, logic analyser) and the ones
  verified before are verified on at least two units, and what fails is fixed or left out;
- the three steps above worked for an owner who had not tested before;
- a decision record describes the acquisition on the MHO900 as a preview (it supersedes the platform-only port of
  ADR 0028 for this board) and the work comes to main by pull requests.

Not in the preview: a generator with sine and arbitrary waves, 50 ohm at every scale. A start of the board without
the unit's own recordings of the stock system is opt-in ("OOS's own start" below).

## Model identity

The model, the inputs and the full-bandwidth selector that picks the calibration records come from one resolution
(`hal/src/mho/identity.rs`). Its profiles:

| Model | Rated | Inputs | Selector | Standing |
|---|---|---|---|---|
| MHO934 | 350 MHz | 4 | 12 | data sheet |
| MHO954 | 500 MHz | 4 | 14 | data sheet |
| MHO984 | 800 MHz | 4 | 17 | data sheet |
| MHO98 | 1 GHz | 4 | 18 | data sheet; the name from one unit's `*IDN?` |
| MHO982 | 800 MHz | 2 | 17 | a label of the stock firmware |
| MHO994 | 1 GHz | 4 | 18 | a label of the stock firmware |
| MHO984D | 1 GHz | 4 | 18 | a label of the stock firmware |

The labels are names the stock firmware gives with these inputs and bandwidths; no unit of them is known, so they are
not shown to ship. OOS identifies them and shows their inputs and bandwidth, but infers no generator, LA port, probe
pods or EXT input for them and starts no acquisition on them. On an MHO982 only CH1, CH2 and CH1+CH2 are planned.
On a unit whose vendor.bin names no known model, and under a label in effect, the LA port, the generators and the
EXT input stay off whatever a limits file or a forced model says. The first install with `--any-model` takes what
it took before: the known models and the family's name, not the labels.

For an acquisition only the unit's own `vendor.bin` is proof of the model. `--model` and `model =` in
`/oos/limits.conf` may repeat it; a start refuses one that names another model, one outside the table, or the
family's name `MHO900`, and refuses a unit whose model is only forced or assumed. This holds for the own start,
its `--check`, the `bringup --until first-frame` diagnostic and the screen on the board. The demo and an offline
plan (`oos-fpgad mho-start --own --plan`, below) still take a forced model, named as forced; a plan authorizes
nothing. `--model` and `--limits` are taken once, each as its own word.

An acquisition also takes the identity's inputs only from the unit's own places and only when they are sound:
vendor.bin from `/rigol/data` with the unit's own DNA log, `/etc/oos/limits.conf` and `/oos/limits.conf`. It is
refused when one comes from elsewhere (`OOS_CAL_DIR`, `OOS_DNA_LOG`, oos-ui's `--cal`, a `--limits` file other than
`/oos/limits.conf`), when a file is there but cannot be read or is not UTF-8, when an explicit `--limits` file is
missing, when a line of the image's `/etc/oos/limits.conf` is malformed or not one of its keys, when a line of
`/oos/limits.conf` lacks `=`, repeats the model or gives an invalid acquisition key or value, and when oos-ui is
given `--model`, `--limits` or `--cal` twice or as `--model=NAME`. Memory limits must be whole numbers of at least
1,000 points. A missing optional file is not a fault. Offline plans allow other paths but reject malformed limits.
The demo still runs with warnings.

The start from the unit's own snapshot (`oos-fpgad mho-start --snapshot`) and the screen's runs on it (`oos-ui --hw`
without `--mho-own`, `--fpga-live`) take the same check before the board's lock, and replay a snapshot only of this
unit's model and of an input it has; a settings file of another model is refused with it. A capture that writes the
generators' words, and the screen's set-up of the generators' link, need generators in the unit's capabilities.

The inputs are the fewest of the vendor's profile, the model in effect and every `channels =` line of the image's
`/etc/oos/limits.conf` and of `/oos/limits.conf`, whatever their order: a restriction narrows, no file widens. The
screen restores a setup onto these inputs.

`model_limits = model|hardware` in the image's `/etc/oos/limits.conf` chooses between the sold model's limits and
the highest the hardware is shown to support ([models.md](models.md), 4.2). Without it the policy is `model`.
No setting beyond a model's limits is qualified yet, so `hardware` gives the same limits; reports name it as no
wider. A start refuses a policy that is misspelt, contradicts itself, or stands in `/oos/limits.conf`. Not yet
verified on hardware: the identity rules ran on the host only.

## OOS's own start (without a recording, opt-in)

From mho-dev-97 on OOS can also start the acquisition board **without any recording of the stock system**:
`oos-fpgad mho-start --own` composes every word itself, the clock chip's table from its data sheet, the front ends
from their own efuse and the unit's calibration files in `/rigol/data` (read only), the ADCs' start with the data
lines trained and the cores aligned at every start, then a first acquisition and a self-test
([protocols/mho-acquisition.md](protocols/mho-acquisition.md), sections 1.1 to 1.4; [protocols/mho-calibration.md](protocols/mho-calibration.md)). It is the work of the NixOOS project (github.com/mabl/NixOOS, MIT), taken into OOS.

**Results on the earlier CH4 start** (`mho-dev-99` and earlier): an MHO984 (by its developer, 60 minutes) and an MHO934
(hernan2800, mho-dev-99, issue #248: every step to the hand-over, the probe compensation square on CH4 at 200 us/div
and 10k points, the scales, the trigger level, AC and GND coupling and the 20 MHz limit; 5 ms/div clean at 2.5k, 10k
and 100k points), and an MHO98 (skluehspies, mho-dev-99, issue #491: every step to the hand-over, the
probe compensation edge at 2 us/div and the square at 200 us/div with the 20 MHz limit). **Seen on the unit** (the same MHO934): at 5 ms/div with 1k points
and at 2 ms/div with 1.25k points (50 kSa/s and less at the smallest depth) the samples were not in time order; not
yet known why. Take 10k points or more meanwhile.

**What it covers:** hardware code 3 only, 1 MOhm Normal acquisition at rates up to 500 MSa/s.
`--channel LIST` accepts one to four comma-separated channels in ascending order, with no
duplicates. Without it, a manual or enabled boot start uses the saved setup's analog
channel set and edge source. The screen publishes them beside the setup in
`/tmp/oos-mho-selection`, with the SHA-256 of the setup it read, whenever it restores or saves the
setup, and at boot before it starts. The start takes them only for the setup as it then is.
`oos-mho-live` starts with the selection its `--check` took (the line `SELECTION: LIST SOURCE`).
Each of these is refused, never replaced by another selection: a source that is off or not analog,
an input's `on`, the source or a non-analog source line the setup does not give validly, an
input the model does not have (CH3 or CH4 on a 2-channel model), and a selection not yet
published or published for another setup. Other setup lines that this build cannot take do not
matter here. No stock cold power-on selection has been established; without a saved setup, OOS
falls back to CH1 alone. With an explicit list, the lowest selected input is the initial source;
the list must name inputs the model has. Any selected input
can trigger after startup. All inputs in the frame share the time base but have their own
scale (1 mV/div to 10 V/div), offset, coupling (DC, AC, GND) and 20 MHz limit. The unextended
Normal depth caps are 100M with one input, 50M per input with two and 25M per input with
three or four. Other [time base and read limits](protocols/mho-acquisition.md) also apply. A lower memory limit
in the unit's profile (`mem.1ch`, `mem.2ch`, `mem.4ch`, taken for the wire lanes: four for three inputs) lowers
them further: the start refuses a deeper record, the screen takes the deepest depth within it and names it, and
Auto stays where its record fits.
Change the mask by starting again: the screen restores live mask changes with a toast.
The screen first takes the hand-over's inputs and settings. The owner waits for that step before arming
any input or group, including for Single.

At 1 GSa/s (one input, Normal, an edge trigger) every input acquires with the 20 MHz limit: the channel cards, the
menu and `:CHANnel<n>:BWLimit?` show 20 MHz. The offset and the trigger level are checked against the 20 MHz limits.
The limit each input asked for, inactive inputs included, stays its setting: a saved setup keeps it, and it applies
again below 1 GSa/s. A limit picked at 1 GSa/s, 20 MHz too, is kept for afterwards. A wider request is named when
1 GSa/s starts, not again after a recall during it; an auto set-up that ends at 1 GSa/s is held before its setting is
published.
Unit 2 has partial signal measurements on CH1 and CH4. CH2, CH3 and grouped layouts other
than CH1+CH4 have only synthetic signal tests.
The own start is not the default (ADR 0010).

Average Single on the own path stops at the first readable result unless the applied acquisition matches a
qualified counted cell. For a qualified cell, Single shows `Average Single: k/A` in the top bar, shortening
the label but keeping `k/A` when space is tight. It publishes only the final frame as
**A updates** of the FPGA's recursive average. This does not imply equal shares or settled noise. After the owner
accepts a counted shot, changing Averages or the live trigger source on the panel or over SCPI cancels it
and leaves the scope in STOP. The cancelled shot cannot complete a pending `*OPC?`. Press Single or send
`:SINGle` to start another shot. STOP, a new Single or a clear also cancels an in-flight shot.
Display-only changes that leave the acquisition request intact do not interrupt it.

The qualified-cell table holds one cell (G-ACQ-33), measured on unit 2: an MHO984 with hardware code 3 and FPGA
version `0x20260110`, as the start's hand-over names them (the screen reads neither again). CH1+CH4 with a real
CH1 Edge, rising or falling, at +150 mV with DC trigger coupling, noise rejection off and the minimum holdoff, in
NORMAL; both inputs at 1 MΩ, DC, full bandwidth, probe ×1, 100 mV/div and −150 mV offset; 200 µs/div, 10k points,
centred, native 5 MSa/s, uncompressed, FIR bypassed; A a power of two from 2 to 65,536. Every part must match,
both in the request and in what the owner applied (NORMAL, the requested slope). Only a Single the screen armed
(Single pressed or `:SINGle`, the scope running) is counted. Every other Single stops at its first readable record:
one outside the cell, one in AUTO, one a software (zone) trigger qualifies, one a FORCE started (from STOP, by the
panel or `:TFORce`) or with a FORCE pending when the owner takes it, and the Single sweep of a stopped screen still
waiting for its first record. RUN averages on as before. A FORCE after the owner took a counted shot is not taken.
The count was measured at A = 2, 16 and 64 on both slopes, with 1024 as support; the other powers of two follow
from the FPGA's single weight counter, within this cell only. It is no claim about noise or weights.

To try it, over SSH on a scope running this build (the snapshot's start can stay set up beside it). The start
picks the calibration records by the model, which it takes from the unit's vendor.bin alone ("Model identity"
above): `oos-fpgad model` shows it on its `analog` line, or why a start would be refused. Its `--check` and the start
resolve it the same way, before anything else; a refusal names the reason and switches nothing on, and `--check` then
names no selection. To plan a start without the board, `oos-fpgad mho-start --own --plan --model MHO984` with the
start's other options checks them for that model offline (no lock, no file of the board, nothing touched) and prints
`SELECTION: LIST SOURCE` and a `PLANNED:` line instead of the check's; `--plan` with `--check`, `--yes`, `--power-off`
or on another command is refused.

```sh
oos-fpgad model                          # the analog line: the model a start takes, or why there is none
oos-mho-live --own                       # saved setup's inputs and source, or CH1 alone
oos-mho-live --own --channel 1           # CH1 only; the screen follows CH1 then
oos-mho-live --own --channel 1,4         # CH1 and CH4; initially triggers on CH1
oos-mho-live --own --channel 2,3,4       # CH2, CH3 and CH4; initially triggers on CH2
oos-mho-live --own --scale-mv 500 --timebase-ns 1000000 --depth 100000   # another first setting
echo "" > /oos/mho-own-start             # the own start at every boot instead of the snapshot's (rm to go back)
```

After an own start dies without a result, `oos-mho-live` calls `oos-fpgad mho-start --own --power-off --yes`.
This command requires the board lock but not a saved input selection. It accepts no acquisition options
and performs no release without `--yes`.

`oos-mho-live off`, like any other orderly exit of oos-ui, stops the own acquisition and releases its hand-over, but
leaves the ADCs' and front ends' supplies on: System info says so under "released". An oos-ui started again after it
with `--mho-own` takes nothing and switches nothing. A power-off or restart from the menu
does the same before the command to the panel's MCU. Switch the supplies off with
`oos-fpgad mho-start --own --power-off --yes` or a power-off
([protocols/mho-acquisition.md](protocols/mho-acquisition.md), "An orderly exit"). Not yet verified on hardware.

A start by hand refuses while `/tmp/oos-ui.off` keeps the screen stopped. Before `oos-mho-live` can switch the
board off or start another acquisition, the screen on the board must let go of it,
through rcS's supervisor of oos-ui, `oos-ui-loop`. An oos-ui with `--mho-own` must leave a confirmed release: the
hand-over holds this boot's release record, and the supervisor saw both the launch that the record names and
the current own screen exit with status 0. An oos-ui on the snapshot's start only has to end. Each step that waits
(the supervisor's launch lock, the end of oos-ui) gives up after 30 s with its reason. A release that is not
confirmed leaves `/tmp/oos-mho-release.unresolved` with the reason, and every later `oos-mho-live` refuses with it
until the unit starts again; nothing in it switches a supply. An oos-ui that the supervisor did not launch, or
records that cannot be read, make the state unknown: `oos-mho-live` then changes nothing
([protocols/mho-acquisition.md](protocols/mho-acquisition.md), "The caller's confirmation"). Not yet verified on
hardware.

The diagnostic `oos-fpgad bringup --until first-frame` tests one input with the probe compensation signal.
Use `--channel N` to select an input the model has; otherwise it uses the saved setup's trigger input, as the own
start takes it, or the CH1 fallback.

The start checks that the fan follows a thermal zone and that it is below its limit: OOS's kernel has no zone for the
FPGA, so it takes the CPU's (`cpu-thermal`), which the fan follows in every start of OOS ("Fan" above). If the
device tree describes an FPGA zone, failure to register it or loss of that zone stops the acquisition instead. Its report goes
to `/oos/mho-start.txt` and its RESULT line (and WARNING lines, a data line with little margin) to
System info. A start that fails switches the ADCs' and front ends' supplies off again and leaves the screen on the
demo signal; power the scope off and on before anything else. What to report back: the RESULT line, the report, a
screenshot of the probe compensation signal on the selected input, and `oos-mho-report` as usual ("Reporting back").

### Observing the overload inputs (developers, opt-in)

With `OOS_MHO_OBSERVE_OVERLOAD=1` in the environment of an oos-ui started with `--mho-own`, the own path reads the
front ends' four overload inputs (`afe_overload_ch1` to `afe_overload_ch4`,
[protocols/mho-acquisition.md](protocols/mho-acquisition.md#81-the-front-ends-overload-inputs)) while it holds the
board: from when the board is prepared, through RUN and STOP, until it ends, before the release or the failure's
clean-up (a failure first takes from the screen what the owner published, so a stalled read cannot leave it shown). Without the variable, or with another value, no line is requested. A thread of its own, at normal priority,
reads the four lines every 100 us (the stock software's request; a late round follows at once) and writes to oos-ui's
log (`/tmp/oos-ui.log`, lines `oos-ui mho: overload inputs: ...`):

- when it starts, which lines it observes, or why it observes nothing (a line not found or not requested); that reason
  is written again when the owner ends;
- after the first round, each line's level at entry: a line low at entry shows a fall only after it was seen high;
- the first fall from high to low and the first failed read of each line, when seen; later ones are only counted. A
  failed read is not a level and does not count as seeing the line;
- at the end, per line: the level at entry and the last, the reads, falls and read errors, and the longest time it was
  unseen, from the start of one good read to the end of the next (or to the end), so a read that stalls, the line's
  own or another's, is in it; and how many of these times were over 0.2, 1 and 10 ms.

It is read only and changes nothing else: it drives no line, switches no input, takes no part in the owner's
readiness, release or failure, and its findings are no error of the acquisition. It is no protection: which input a
line belongs to is assumed, a line's level at 1 MOhm and the delay of a fall are not known, the 100 us are asked of the
scheduler, not guaranteed (the longest unseen time is what was measured), and no level is taken to show an input safe.
It is meant to measure how fresh such a reading can be kept. Not yet run on hardware.

## First acquisition (by hand, for owners who test it)

From mho-dev-14 on, two steps cover what the earlier builds asked for one at a time:

1. Under the stock system: `tools/mho-check.py <scope-ip> --capture-all`, with `mho-poll` of the release next to it.
   It records the stock system's cold start of the acquisition board and then takes the snapshot
   (protocols/mho-acquisition.md, section 7).
2. Under OOS: copy `mho-capture-*.txt` to `/oos/mho-capture.txt` and `mho-snapshot-*.txt` to
   `/oos/mho-snapshot.txt`, then `oos-mho-live`. Later tries need no new build: a recipe copied to
   `/oos/mho-recipe.txt` (section 10), or a newer `oos-fpgad` copied to `/oos/bin/oos-fpgad`, is used by the next
   `oos-mho-live`.

The steps of the earlier builds follow.

**Not yet verified on hardware** (ADR 0084). The board is started from the unit's own snapshot of the stock system and
measures at that one setting: the probe compensation signal on the snapshot's channel.

1. Under the stock system, right after a power-on with at least one channel off: `tools/mho-check.py <scope-ip>
   --snapshot`, with the probe compensation output on the channel it names (protocols/mho-acquisition.md, section 7).
   Then, also under the stock system, `tools/mho-check.py <scope-ip> --afe-init`: it restarts the stock program
   and records how it sets the front ends up (protocols/mho-acquisition.md, section 7).
2. Start OOS (a build from `mho-acq-1` on), copy the files to the scope (the second one from mho-dev-13 on:
   `scp mho-afe-init-*.txt root@<scope>:/oos/mho-afe-init.txt`): `scp mho-snapshot-*.txt
   root@<scope>:/oos/mho-snapshot.txt`. The signal stays connected to the same channel.
3. Over SSH: `oos-mho-live`. From mho-dev-18 on it restarts oos-ui with `--hw`: the MHO900's acquisition thread
   (`ui/src/board/mho/hw.rs`) reads whole records at the snapshot's setting and puts them on the snapshot's channel in
   volts; switch that channel on on the screen. From mho-dev-20 on, with the unit's `mho-settings.py` recording copied
   to `/oos/mho-settings.txt`, the first channel on, its scale and the time base set the board
   (protocols/mho-acquisition.md, section 11). It runs `oos-fpgad mho-start --snapshot /oos/mho-snapshot.txt --yes` (the report goes
   to `/oos/mho-start.txt`, its last line says `RESULT: IT MEASURES` when the square wave came back), then restarts
   oos-ui on the board's frames. `oos-mho-live off` goes back to the demo signal; a power-off undoes all of it.
   When the start reads no frame (the bring-up stopped, at the clock chip for example, or no acquisition was read),
   the screen stays on the demo signal and System info shows the start's `RESULT` line under "Acquisition start"
   (from `/tmp/oos-mho-start.result`, in RAM) until a later start reads a frame. **Not yet verified on hardware.**
   From mho-dev-31 on the scope runs `oos-mho-live` by itself at every start when `/oos/mho-snapshot.txt` is there
   (its output in `/tmp/oos-mho-live.log`); a file `/oos/mho-manual` leaves it to the owner again. With a recording
   of `mho-settings.py --extended` the screen's channels on (several at once), their offset, AC and GND coupling and
   bandwidth limit set the board too. From mho-dev-34 on also peak detect, a fixed memory depth and 50 ohm (at
   the recorded scale only; from mho-dev-68 at every scale `--extended` or `--fifty-only` recorded), from mho-dev-35 on the counter, generator 1 (square, noise, DC), roll and the logic
   analyser (protocols/mho-acquisition.md, section 11), and generator 2 like generator 1 (Gen 2 on the generator
   page, `:SOURce2:...`; section 12.5).

What `mho-start` does, step by step, is in protocols/mho-acquisition.md section 10; `--dry` lists every step without
touching the board. Only that setting is measured: the scale, time base and trigger keys still act on the demo's
terms.
