# Boot medium and boot chain of the DHO924S

## Medium

- The RK3399 boots from the **SD card** on `dwmmc@fe320000` (Android fstab: `/dev/block/platform/fe320000.dwmmc/by-name/*`).
  `sdhci@fe330000` (eMMC controller) is enabled in the DT but not used for the system.
- Linux sees the card as `/dev/block/mmcblk0`; a tool that works on the card should also handle `mmcblk1`.

Card paths and aliases are checked against the opened object before access. On the scope only its whole SD card
is accepted; regular image files remain available for host tests (HAL builds with `sim` also accept them).
Extra test keys require a regular file.

The host installation and boot selection tools (`boot/card-install.py`, `boot/switch.py`, `boot/bcb.py`) accept
whole removable media and built-in SD readers (Linux device type `SD`, macOS bus protocol `Secure Digital` or `SD`)
of 1 to 128 GiB. An internal fixed disk, eMMC, partition or device outside that range is
refused. Regular image files remain supported. Reader classification is host-tested, not yet verified on hardware.

The installer and boot selector open the target for reading and writing at the start of a card operation with
`--execute`. They keep that card open for layout checks, backups, writes and readback, including the installer's
optional fallback copy and boot selection. Dry runs and `switch.py show` open the target read-only.

## Card layout (Rockchip legacy "parameter" layout)

Partition table: the stock PARM CMDLINE. Offsets there are relative to LBA 0x2000; the table below is absolute. Verified on
the unit against a card image: the IDB, vendor storage, `uboot` through `backup`, `verity_mode`, `baseparamer` and `frp`.

| LBA | Sectors | Size | Partition / content |
|---:|---:|---:|---|
| 0 | | | no MBR signature, no GPT |
| 64 | | | IDB: Rockchip TPL/SPL (DDR init + miniloader) |
| 7168 | 4 x 128 | 4 x 64 KiB | vendor storage: LAN MAC (id 3), BT MAC (id 4), id 26 (8 bytes) |
| 8192 | 0x2000 | 4 MiB | `parameter` (PARM, copies up to LBA 16383) |
| 16384 | 0x2000 | 4 MiB | `uboot` (LOADER, U-Boot 2014.10-RK3399, 2024-08-29) |
| 24576 | 0x2000 | 4 MiB | `trust` (BL3X, TF-A v1.3) |
| 32768 | 0x2000 | 4 MiB | `misc` (BCB, holds `boot-recovery`) |
| 40960 | 0x8000 | 16 MiB | `resource` (RSCE: `rk-kernel.dtb`, `logo.bmp`, `logo_kernel.bmp`) |
| 73728 | 0xC000 | 24 MiB | `kernel` (KRNL + raw arm64 Image, Linux 4.4.126) |
| 122880 | 0x10000 | 32 MiB | `boot` (KRNL + gzip ramdisk) |
| 188416 | 0x20000 | 64 MiB | `recovery` (KRNL + gzip ramdisk) |
| 319488 | 0x38000 | 112 MiB | `backup` (**all zero** on the original card) |
| 548864 | 0x40000 | 128 MiB | `cache` (ext4) |
| 811008 | 0x400000 | 2 GiB | `system` (ext4) |
| 5005312 | 0x8000 | 16 MiB | `metadata` (ext4) |
| 5038080 | 0x40 | 32 KiB | `verity_mode` |
| 5038144 | 0x2000 | 4 MiB | `baseparamer` |
| 5046336 | 0x400 | 512 KiB | `frp` |
| 5047360 | 0xFA000 | 500 MiB | `rigol` (ext4, `/rigol`: app files, FPGA images, calibration in `/rigol/data`) |
| 6299648 | rest | ~26.8 GiB on 32 GB | `userdata` (ext4, `/data`) |

Kernel command line words added by the stock loader: `storagemedia=sd androidboot.oem_unlocked=0
uboot_logo=0x02000000@0xf5c00000 loader.timestamp=<build time> SecureBootCheckOk=0`;
for a `recovery`/`backup` boot it prefixes the partition list with `0x00002000@0x00000000(parameter),`.

## Boot chain

1. BootROM -> IDB at LBA 64 (TPL/SPL) -> `uboot` partition (Rockchip U-Boot 2014.10) + `trust` (BL31).
2. U-Boot reads `parameter`, the reboot flag and boot keys; normally it boots `boot`, falling back to `recovery`, then `backup`.
   It loads the kernel from `kernel` and the DTB from `resource` (it can also load the FDT from the recovery image).
3. Rockchip "KRNL" images are `KRNL` + u32 length + payload (+ CRC). `boot` and `recovery` hold only ramdisks.
4. U-Boot 2014 RK also boots Android boot images (`ANDROID!` header).

### How the stock loader chooses

Verified on the unit: with `boot-recovery` at LBA 32800 plus the OOS image in `recovery`, power-on and `reboot recovery`
both booted Android from `boot` (kernel command line without the `(parameter)` prefix, `androidboot.mode=emmc`).
The `misc` boot request is not on the power-on path.

**Decision logic of the stock loader:**
- A reboot flag in a PMU register (0x5242C3xx: normal, rockusb, fastboot, recover, wipe data, charge) and boot keys
  ("recovery key pressed", "rockusb key pressed"). The stock Android restarts through the front-panel MCU (power
  cycle), so the flag from `reboot recovery` does not survive.
- When an image fails its check (magic and sha): `boot` failed -> "try to start recovery"; `recovery` failed -> "try
  to start backup"; else Rockusb.

**Switch used by OOS:** replace the magic `KRNL` at the start of `boot` (LBA 122880) with `OOSK`. The loader then
boots `recovery`, and if it refuses that image it boots `backup`, which holds a copy of the stock boot image
(`card-install.py --fallback-stock`), in its first 32 MiB. Back to stock: write `KRNL` again. `boot/switch.py` does this
on a card in a host computer; it selects OOS only when `backup` holds that copy (all 32 MiB equal to `boot`). The OOS
initramfs restores `KRNL` at start (one-shot), and `oos-boot-oos-again` sets `OOSK` (on the screen: System > Start OOS
again; both run `oos-update arm`, docs/update.md).

All raw writes require a fresh stock-layout check, including the PARM magic, and a named byte range: the four boot
selector bytes, `recovery`, the rollback slot or the stock fallback copy. `misc` is never written; `boot/bcb.py`
only provides `show`. First installation can still create the stock fallback copy.

Host selector writes (`boot/cardio.py`) read, patch, write and verify a whole sector to support raw readers.
On the scope, `Card::write_checked` reads and writes exactly four selector bytes through Linux's buffered block
device, then syncs, evicts the containing cached pages and reads back those four bytes. `Card` refuses character
devices, including macOS raw readers.

If `oos-update disarm` is missing or exits non-zero, `oos-oneshot` logs the failure and uses its independent shell
fallback. It checks the whole card's controller and the stock PARM layout from `/etc/oos-board`, restores `KRNL`
with whole-sector read-modify-write, syncs and reads the sector back. It refuses unknown selector bytes and leaves
`misc` alone. Both paths log which ran. `oos-oneshot` exits 0 only when `oos-update disarm` succeeded; a selection
the shell fallback restored or found already `KRNL` exits 2, restored but not verified: BusyBox `sync` reports no
error, and its readback may come from the page cache. It exits 1 when the selection was not restored. Host-tested;
these checked write paths are not yet verified on hardware.

### Ramdisk length must be a multiple of 4

Verified on the unit: the loader refuses an image whose ramdisk length is not a multiple of 4. It hashes with the RK3399
crypto engine (`init` mode 0xa0), which works on 32-bit words. Images built from stock parts (with `boot` = `OOSK`,
`backup` = `BAKK`, so a refusal shows as Rockusb 2207:330c) gave: stock kernel + stock ramdisk + stock DTB boots (command
line then starts with `0x00002000@0x00000000(parameter)`); the same padded to 29.5 MB boots; the stock kernel padded to
the 6.12 size boots; stock kernel + stock DTB + an initramfs of 1 181 602 bytes is refused. `oos-bootimg.py` pads the
ramdisk to 4 bytes; the padded image boots Linux 6.12.115+ on the unit (panel, SD card as mmcblk0, Ethernet, one-shot).
The switch (`OOSK` in `boot` -> loader boots `recovery`) is verified on the unit.

### Image refusal

With `boot` = `OOSK` and the fallback in `backup` disabled (`BAKK`), a refused image leaves the Rigol logo on screen and
the scope enumerates on USB as Rockchip 2207:330c (Rockusb): the loader refused `recovery` and `backup` and went to "try
to start rockusb". With a stock copy in `backup`, a refusal of `recovery` boots Android instead.

The loader's check:
- secure mode flag set -> needs `ANDROID!` and "SIGN" at +0x400 plus an RSA signature ("signature mismatch!");
- otherwise `ANDROID!` magic, then SHA-1 over kernel, le32 size, ramdisk, size, second, size, header[32:576] compared
  with the id at +0x240 ("boot or recovery image sha mismatch!"). `oos-bootimg.py` computes exactly this.

The loader's messages go to UART2 (115200 8N1).

### Serial console

OOS's kernel uses the same UART2 at 1500000 8N1, so a terminal there switches its speed after the loader's "Starting
kernel" (verified on the unit). At 115200 the console held the start back: the 8250 console waits for every byte, and
the 20 KB the kernel prints before the console shows on the screen took 1.7 s of the 3.0 s from the kernel start to
fbcon (measured on the unit). earlycon is left out: at 1500000 it changes nothing, because ttyS2 replays the early
messages when it starts.

After a power-on the RK3399's PMU IO domain (PMUIO2, `pmu1830-supply`) is in its 1.8 V reset mode (PMUGRF_SOC_CON0
bit 9, RK3399 datasheet), although its supply is the 3.0 V rail `vcc_3v0` (RK808 LDO8). Until rockchip-iodomain switches
it to 3.0 V, UART2 is not readable at 1500000 (verified on the unit; why this domain affects UART2, whose pins lie in
another domain, is not known). The driver switches it once its supply regulator exists. `vcc_3v0` is always on at a
fixed 3.0 V (`regulator-always-on` and `regulator-boot-on` of LDO8 in both device trees; that it is at 3.0 V before the
kernel starts is assumed from them, and the domain works after a power-on on the unit), so the device tree names the
same rail as a fixed regulator, `pmu1830_early`, for this domain alone; it has no enable line and switches no supply.
With it the domain is set 0.7 s after the kernel starts, before ttyS2 starts at 0.8 s, instead of at 1.8 s after the
PMIC (verified on the unit). PMUGRF_SOC_CON0 reads 0x100 afterwards (3.0 V mode, set by register), as before, and both
times lie before `/init`. Since the switch comes earlier, the backlight comes on while the loader's logo is still on the
panel, and the logo shows for a moment before the kernel takes the panel over (seen on the unit at power-on; the cause
is assumed: the backlight's enable line is GPIO1_C2, and the TRM names the GPIO1 pads after this domain). The kernel
shows no logo of its own: the loader gives it the panel's mode without a pixel clock, so no mode matches ("can't find
any logo display"). About 1 s later it gives the logo's area back (kernel patch 0013). Its size is what the loader
reserved for its logo and differs from unit to unit: 0x6b208 bytes, "Freeing drm_logo memory: 432K" on a DHO804;
0x342ea bytes, "212K" on a DHO924S (both verified on the unit).

## Image format the stock loader accepts in `recovery`

- Android boot image, header version 0, page size 2048: `ANDROID!`, sizes and load addresses of kernel, ramdisk and
  `second`, `name[16]`, `cmdline[512]`, `id[32]`.
- kernel = uncompressed arm64 `Image`, loaded and entered at 0x00280000 (limit 0x00200000 + 0x3800000).
- ramdisk = gzip newc cpio, loaded at 0x04BF0000 (ramdisk + second together < 0x3000000).
- second = Rockchip RSCE container with `rk-kernel.dtb`.
- id = SHA-1 over kernel + le32 size, ramdisk + le32 size, second + le32 size, then header bytes 32..575; the loader
  refuses an image whose id does not match.
- The kernel command line is built by the loader: DTB `/chosen/bootargs` + the PARM CMDLINE + the loader's own words.
- Whole image must fit `recovery` (64 MiB).

## Consequences for OOS

- `boot/oos-bootimg.py` is OOS's own packer for this format (from scratch, no base image needed).
- The stock `kernel` partition stays untouched; OOS carries its kernel in the `recovery` boot image.
- The switch between stock and OOS is the magic of `boot`: `OOSK` = OOS (via the fallback to `recovery`), `KRNL` = stock.
- The PARM table stays as it is. Assumed, not yet verified on hardware: U-Boot checks a CRC over the first 942 bytes of
  the PARM copy, and a changed table drops into Rockusb.
- The card runs at 3.3 V high speed (`cap-sd-highspeed`). `kernel/dts/rk3399-rigol-dho900-uhs.dts` is an opt-in variant
  with UHS-I (SDR104, SDR50) and a 30 ms settling time on `vccio_sd`; the image takes it with
  `OOS_KERNEL_DTB=rk3399-rigol-dho900-uhs.dtb` (or a unit's `build.env`). Why each setting: the comment in that file.
  Not yet verified under the OOS kernel. A warm restart from a stock system that left the card at 1.8 V into an OOS
  image without the variant is not verified either: use a power cycle.

## The boot card's bus timing

System > System info (`Card bus`, `Card bus max`) and `:SYSTem:CARD?` ([scpi.md](scpi.md)) report the timing the SD
host and the boot card agreed on, its clock, and the fastest timing the device tree lets the host offer. Below high
speed (`DS`, `SDR12`) the line is amber: the card or the host fell back. `CONFLICT` (`log above max`) is amber too: the
kernel log names a timing the device tree does not allow. `HS` below a UHS-I maximum is not amber: HS is the timing the
card is meant to run at, also with a device tree that lists `sd-uhs-sdr104`. `oos-ui` reads `ios` and the device tree
when the page or the query asks (`ui/system/src/bootcard.rs`, parsed by `hal/src/bootcard.rs`); the kernel log it reads
once, on a helper thread it starts at its start, so the frame loop never waits for it. Nothing is mounted, not even
once: without a mounted debugfs the kernel log is the only source.

- **The host**: the entry of `/sys/class/mmc_host/` whose device lies on the board's card controller
  (`OOS_CARD_CONTROLLER` of `/etc/oos-board`, `fe320000` on the DHO800/DHO900; the same test as the update's check of
  the card, `oos_hal::target::on_card_controller`). It is `mmc0`, at `/sys/devices/platform/fe320000.mmc` (verified on
  the unit, DHO924S, 2026-12-07).
- **The timing and the clock**: `/sys/kernel/debug/mmc0/ios`, read only when debugfs is already mounted on
  `/sys/kernel/debug` (the kernel has `CONFIG_DEBUG_FS=y`, but the start does not mount it, and `oos-ui` does not
  either). Lines `name:<tabs>value`: `clock:` the requested card clock in Hz (`50000000 Hz`), `actual clock:` the
  clock the host driver set, where it reports one (the one shown when it is there), `power mode:` `0 (off)`, `1 (up)`
  or `2 (on)`, and `timing spec:` a number with a name, `2 (sd high-speed)`. The numbers: 0 default speed (`DS`), 2
  high speed (`HS`), 3 SDR12, 4 SDR25, 5 SDR50, 6 SDR104, 7 DDR50; 1 and 8 to 12 are eMMC timings and SD Express, which
  an SD card on this host does not take, and count as unknown. A timing counts only with `power mode` on and a clock
  above 0: a host that powered the card off resets its bus state to `timing spec: 0 (legacy)` and a clock of 0, which
  is no timing the card agreed on, and the answer is `OFF`. A clock below 1 MHz is the card being identified: the
  kernel identifies an SD card at 400 kHz (down to 100 kHz, `mmc_rescan_try_freq` in `drivers/mmc/core/core.c`) with
  `timing spec: 0 (legacy)` and sets the agreed timing's clock, 25 MHz and more, only afterwards; the answer is
  `UNKN,<clock>,<max>,PENDING` (`identifying card`), not `DS`. A readable `ios` is the state now: the card off, being
  identified or a number it does not name is unknown, and the kernel log is not asked. Assumed: read from the source of the kernel OOS builds
  (6.12.115, `drivers/mmc/core/debugfs.c`, `drivers/mmc/core/core.c`, `include/linux/mmc/host.h`); not yet verified on
  hardware.
- **When `ios` cannot be read** (debugfs not mounted, the default): the kernel log's last line of a card on the host,
  `mmc0: new high speed SDHC card at address 0001` or `mmc0: new ultra high speed SDR104 SDHC card at address 0001`
  (`DS` when no speed is named). The clock is then 0 (not known). When the last one is `mmc0: card 0001 removed`, the
  answer is `REMOVED`; a timing the device tree does not allow cannot be this host's and the answer is `CONFLICT`.
  Allowed is compared by the order of the properties below, not by speed: the maximum is the first property the node
  has, so it lacks every one before it, and the kernel offers no timing whose property it lacks (`mmc_sd_switch_hs`
  needs `cap-sd-highspeed`, `sd_update_bus_speed_mode` in `drivers/mmc/core/sd.c` a UHS-I mode's own property or a
  faster one's, DDR50 its own). So `SDR25` under a tree with only `cap-sd-highspeed` and `SDR12` under one with none
  are `CONFLICT`, although they run as fast as `HS` and `DS`; a timing at or below the maximum in that order (`DDR50`
  under `sd-uhs-sdr50`) counts as allowed, the maximum does not tell. The log is read with `dmesg` on the helper
  thread, keeping only the newest 64 lines of cards added and removed; until that read ends the answer is `PENDING`. A
  read counts only when it reaches the end of `dmesg`'s output and `dmesg` ends with success; a read that broke off,
  or a `dmesg` that failed or was ended by a signal (SIGPIPE), is a failed read and keeps nothing. A failed read is
  tried again at the next ask, at most once every 10 s, on a new helper thread that first moves to the A53 (a thread
  started by the frame loop or the SCPI thread would otherwise run on their A72). Read
  once per run, so a card removed or added later is not seen, and after a long run the line may have left the log
  (assumed from the same source, `drivers/mmc/core/bus.c`). The line `mmc0: new high speed SDHC card at address ...`
  is verified on the unit (DHO924S, 2026-12-07).
- **The device tree's maximum**: the properties of the host's node (`/sys/class/mmc_host/mmc0/device/of_node`), the
  first of `sd-uhs-sdr104`, `sd-uhs-sdr50`, `sd-uhs-ddr50`, `sd-uhs-sdr25`, `sd-uhs-sdr12`, `cap-sd-highspeed`, else
  `DS`. `rk3399-rigol-dho900.dts` has `cap-sd-highspeed` (`HS`), the UHS variant `sd-uhs-sdr104` (`SDR104`).

Verified on a DHO924S (2026-12-07) with the standard device tree and debugfs not mounted: `HS,0,HS,LOG`. Expected with
the UHS variant: `SDR104` from the kernel log; with debugfs mounted, `ios` adds the clock (50 MHz, up to 150 MHz). Not
yet verified on hardware.

### The SDR104 trial receipt

Not yet verified on hardware: the host logic is in `hal/src/cardmode.rs` and its tests, the start calls it, and no
unit has run it. High speed stays the installed default: the image in `recovery` keeps its device tree, and nothing
of this runs unless the owner sets `boot.card_bus = sdr104` in `/oos/system.conf` (without that line, and without a
receipt left from an earlier trial, rcS does not even call it). SDR104 is only ever a trial of one start, never a
latched mode: the image in `recovery` is the high-speed one, and a trial is a second start of the same image by kexec,
in RAM only. It runs only when the owner chose it, its device tree offers SDR104 and no
update is under way (on trial, a kexec start or a staged candidate).

- **The trial start** (`oos-update card`, rcS step 0b1, after `oos-update boot`, before the watchdog and the board
  start-up): the running build's image is read from `recovery`, only when the update state names it there with the
  same SHA-256 (an image written by hand is refused), and loaded by kexec with the tree the running kernel got
  (`/sys/firmware/fdt` with the loader's changes, as an update's kexec start takes it) plus what
  `kernel/dts/rk3399-rigol-dho900-uhs.dts` changes: `sd-uhs-sdr50`, `sd-uhs-sdr104` and `max-frequency` 150 MHz on the
  card host, no `regulator-init-microvolt` and a 30 ms `regulator-settling-time-down-us` on its `vqmmc-supply`
  (`cardmode::trial_tree`). Its command line carries `oos.card=sdr104`. Then the receipt is written, `/oos` closed,
  and the start jumps; a failed jump opens `/oos` again and marks the trial failed. That start runs rcS like any
  other but skips this step; an update install is refused in it (power-cycle first). It costs the start a read of
  the image and a second kernel start.
- **The receipt**: `/oos/update/cardmode`, next to the update state, in its line format (`key value`, `#` lines
  ignored): `build` (the running build), `sha256` (64 hex digits, the image's), `attempt` (1 for the first trial of a
  build, counting on while the receipt stays), `phase` (`pending` while the trial runs, `failed` once judged bad) and,
  when set, `event` (why). A receipt missing one of the four keys or with a malformed value is unusable and is not
  guessed at.
- **After a hung trial** (the card or the start-up hangs, the watchdog restarts or the power is cycled): stock Android
  starts first, not OOS. Every OOS start, the trial start included, puts `KRNL` back in `oos-oneshot` before the card
  step runs, and a hung trial never reaches a verdict that could select OOS again (not even in persist mode), so the
  loader starts stock. OOS runs again, at high speed, only once the owner starts it from stock (`oos-boot-oos-again`,
  [boot selection](#boot-chain)); that start finds the pending receipt and counts the failed
  trial. How this is known: assumed, from the one-shot rule of this page and `update.md` (a hang leaves stock
  selected); the host tests cover the receipt's counting, not what the loader starts; not yet verified on hardware
  (ADR 0015).
- **At every start the loader made**, first: a pending receipt means the previous trial did not finish (hang, panic,
  or power cut), the notice says so once, and the receipt is marked `failed` and kept, so the attempt counts. With
  `boot.card_bus` at high speed (any value but `sdr104`) the receipt is removed: the owner's change starts the count
  over. An unusable receipt is removed (`Miss::Fresh`) or kept (`Miss::Latch`).
- **Whether this start tries**: a receipt of the running build counts the next attempt (`Miss::Fresh`, the default)
  or keeps the start at high speed (`Miss::Latch`). The default policy caps `Fresh` at 2 attempts of a build
  (`cardmode::ATTEMPTS`): a card that hangs in SDR104 at every start would otherwise never give the owner a start to
  change the setting in. After 2 failed trials the build stays at high speed until `boot.card_bus` changes, a trial
  succeeds or another build runs (which starts at attempt 1). A receipt of another build, or none, starts at attempt
  1; an unusable receipt means high speed.
- **The judgement**: `oos-update watch` judges a trial start like an update's (`update::judge`) and by the card's
  timing (`cardmode::judge_trial`, read as for System info): only SDR104 negotiated with a stable start is good. A
  good verdict removes the receipt, a bad one marks it `failed` and leaves a notice. The update's own verdict
  (persist arm) is taken as on any start.
- **Locking and order**: the update state's lock is held around `on_next_hs_start`, `begin` and `finish`; the
  functions do not lock themselves. The kexec image is loaded before the receipt is written, and the receipt is
  replaced atomically and its directory synced before the jump. A failed load, write or directory sync means NO
  switch (the start stays at high speed). A receipt that stays after a failed directory sync reads at the next start
  as an unfinished trial, which is the safe side.
- **Seen in System info**: `Card bus asked` is the owner's choice and what this start made of it (`HS`,
  `SDR104 trial 1`, `SDR104: HS`, amber `SDR104: HS (2 failed)` once the attempts are used up); `Card bus` is what
  the card negotiated.
- **To check on a unit**: that the kexec start with the changed tree brings the card up in SDR104 (kernel log, `ios`
  with debugfs), a cold power-on after a trial and a warm restart (panic restart with `boot.watchdog = on`) from a card
  left at 1.8 V both start stock Android first (and the stock start copes with the card), and OOS started again from
  it runs at high speed, a hanging trial is counted and stops after 2 attempts,
  and `boot.card_bus` back at high speed clears the receipt.

## OOS start-up after the kernel (rcS)

After a process memory (RSS) exit, the durable RUN latch keeps acquisition stopped after settings restore. See
[process memory containment](memory.md) for the exit and restart contract.

Not yet verified on hardware in this order.

Order in `rootfs/initramfs/etc/rcS`, each step logged to `/tmp/oos-boot.status` (`oos_hal::bootstatus`: uptime,
state, stage, detail; the boot-time profile of every start). What needs the hardware rcS asks of the board
(`rootfs/board/dho/bin/oos-board`); the commands named below are what that script runs on the DHO800/DHO900. Addresses come
from `/etc/oos-board` ([porting.md](porting.md)):

1. `Linux` (uptime at the start of rcS).
2. `oos-oneshot` (boot magic back to `KRNL` through `oos-update disarm`, without update state), as the very first
   program, with the guarded shell fallback above if disarm fails, so a hanging new build on trial is followed by stock
   at the next power-on (`update.md`), then the start count of 4c. A successful kexec install ends rcS before the clock
   trial and board start-up: it closes the data partition and restarts warm, and that warm start is the first trial
   ([updates](update.md); verified on the unit on a DHO924S, not yet on a DHO800). With `update.warm_restart = off`,
   or when the restart fails, it waits for a power cycle, and the panel shows what to do in place of a shell prompt
   (`oos-console`, [updates](update.md#trial-start-by-kexec)). A failed install also ends rcS before the experimental
   ADC clock check or board start-up.
   Only an accepted [install word](update.md#install-word) makes an install start; with a rejected one rcS continues as
   an ordinary start. With `boot.card_bus = sdr104` (or a receipt left) `oos-update card` comes next: a card trial
   restarts by kexec here ([the SDR104 trial](#the-sdr104-trial-receipt)).
   On an ordinary start with `boot.watchdog = on`, the hardware watchdog and panic restart come next
   ([below](#watchdog-and-panic-restart)).
   An ordinary start continues with **`oos-fpgad fpga-boot`**: only the
   BOOT command (spidev1.0, slot 0x400000), its uptime to `/tmp/oos-fpga-booted`. The bitstream loads while the rest of
   rcS runs; the fixed 3 s FPGA wait is counted from this command.
3. Network in the background (`udhcpc -t 5` would block the start-up up to 15 s without a DHCP answer), SSH when
   switched on (password or key, [network.md](network.md) 7), the network over the rear USB port when switched on
   (`oos-gadget`, [usb-device.md](usb-device.md)), banner, `/oos`, touch and beeper modules.
   On MHO900, a failed [startup setup restore](mho.md#ooss-own-start-opt-in)
   leaves `/tmp/oos-ui.setup.failed` in place and skips the automatic acquisition start.
4. **oos-ui** with `--hw --afe --start-up /tmp/oos-boot.status`: the start-up screen (`ui/src/ui/startup.rs`; logo or
   `/oos/splash.ppm`, checklist with times) while its hardware thread waits for the `end` line. No demo signals, and
   no restart between the start-up screen and the hardware. rcS starts it through `/bin/oos-ui-loop`, which starts
   oos-ui again 2 s after it exits; after the third abnormal exit since the last run of 600 s it waits 10 s, then
   30 s, and starts oos-ui with `--safe`, outside an update's trial ([exit ledger](memory.md#exit-ledger)): default
   settings, and the saved setup set aside when `/oos` is mounted writable, the update state can be read and no trial
   is pending; otherwise the card's copy stays and that run keeps its setups in RAM only. The trial check and the
   renames run under the update lock (`/oos/update/state.lock`), taken without waiting, so no install begins a trial
   in between; while an install, a rollback or the watcher holds it, the card's copy stays as well.
   `touch /tmp/oos-ui.off` before stopping oos-ui keeps it off.
4c. `oos-update boot` ([update.md](update.md)), early in rcS: finishes a staged kexec install from the rollback
   region or reconciles an interrupted completion before counting a trial. A complete image keeps the stock selection
   from the early disarm. If recovery needs rewriting, rollback selects stock before writing and can select OOS after
   verified read-back of the previous image. Staged candidates are never rollback images.
   Outside a kexec install it checks the update state against what `recovery` holds (from the header when the state
   recorded its loader id) and marks an image written outside an update untracked; it writes only the state
   ([recovery check at start](update.md#recovery-check-at-start)).
   Otherwise counts the start of an image on trial; one that already started once
   without confirmation is rolled back here. After oos-ui: `oos-update watch` in the background confirms the trial
   (oos-ui 20 s stable + start-up finished) or writes the previous image back.
4d. `oos-wlan` in the background: waits for the end of the start-up, then WLAN through a USB stick (`wlan.md`).
   `oos-bt` beside it: Bluetooth through a USB stick, the system bus and bluetoothd while one is there
   (`bluetooth.md`).
5. In the background: `oos-mount-rigol`, then **`oos-fpgad cold-boot --execute --power-on --booted --progress`**:
   calibration files check (warn if one is missing or damaged), sample clock and AFEs during the FPGA wait (GPIO
   only, no FPGA needed), the rest of the wait, PCIe polled every 20 ms, the cold-boot steps grouped into the screen's stages (`boot::stage`: FPGA image, sample clock, analog front ends,
   ADC and memory set-up, ADC data lanes, signal path; line-open errors as "GPIO lines", cold-boot warnings as
   "Cold-boot checks"), then the temperatures (SoC, FPGA XADC; warn above the guard limits). rcS writes `end` or `abort`
   only after oos-fpgad exited, so its GPIO lines are free for oos-ui.

One-shot disarm and data mounting each wait up to ten seconds for their card node. A missing node stops that step
with an error. The bounded waits are host-tested, not yet verified on hardware.

**First format.** `oos-mount-data` first checks the geometry: a partition or a board description with fewer than the
32768 sectors (16 MiB) of the layout is refused before anything is read or written, and the message names the missing
sectors first. It formats the data partition only when all of its 16 MiB read back as zero, and it
finishes a first format that a power loss interrupted. Any other content is left alone, unmounted. e2fsprogs' `mke2fs`
(`/bin/mke2fs-e2fsprogs`, built with `e2fsck` by `rootfs/build-fsck.sh`) makes the filesystem in RAM from a random UUID,
a random hash seed and the current time: ext2, with the options of the builds before the journal, so that an older
build finishes a first format this one began and the other way round (an update's trial start and its rollback); the
journal follows right after it ("Journal" below). Given the same three values and the same `mke2fs`, it makes the same
bytes again; BusyBox's `mke2fs` takes none of them. The card then gets, each step
written with `dd conv=fsync` before the next (an fsync of the block device also asks the card to flush its write
cache, which `sync` does not):

1. Sector 0 of the partition, which ext2 with 1 KiB blocks never uses: the intent. This is the text
   `OOSDATA:first-format:v1`, the three values and the SHA-256 of the whole new filesystem, padded with zeros.
2. The filesystem from sector 4 to the end, including the backup superblock.
3. Sectors 1 to 3, the primary superblock.
4. A zero sector over the intent.

A start that finds exactly such an intent (text, values and padding as this script writes them) reads the whole
partition and makes the filesystem again from the values. It finishes steps 2 to 4 only when the SHA-256 matches and
every byte from sector 1 on is either zero or already the new filesystem's byte. If another build of `mke2fs` makes
different bytes, or any other byte is there, it refuses and leaves the partition unmounted. A cut while step 4 is
written can leave part of the intent beside a complete filesystem. That part is not an exact intent, and the superblock
leads to the ordinary check. A cut while step 1 itself is written leaves part of an intent without a filesystem, which
is refused as foreign data on every start until the area is cleared by hand. Every read must return every byte asked
for. After step 4, the kernel's buffers of the partition are dropped (`blockdev --flushbufs`; if that fails, a warning
says the read-back may come from RAM), and the whole partition must then read back as the new filesystem before it is
checked and mounted.
Host-tested with cuts at every write (`tools/tests/test_data_first_format.py`, with a stand-in for `mke2fs`;
`tools/tests/test_data_journal.py` with e2fsprogs itself); not yet verified on hardware.

**Journal.** The kernel mounts `/oos` with its ext4 driver (`CONFIG_EXT4_FS`, `CONFIG_JBD2`), which keeps a journal when
the filesystem has one (the feature `has_journal` only, which every ext3 or ext4 driver and every e2fsck read): a cut
while oos-ui replaces a file then leaves a transaction that the check below replays, instead of a half-done change.
Without a journal such a cut can leave a file's inode written but not its directory entry, which `e2fsck -p` refuses to
repair by itself (seen on a DHO924S, 2026-12-10); the start then repairs it as in "Repair after a cut" below, and the
file is found in `lost+found`. A
partition gets its journal after the ordinary check and mount when it has none and either holds no owner data (no start
has finished on it, so no `/oos/setups`, and no file on it outside `lost+found`: a first format, or one a cut stopped
before its journal) or the owner asked for it with `data.journal = on` in `/oos/system.conf` (ADR 0010: off by default
for a partition with owner data; ADR 0117). A check that fails counts as owner data. `oos-mount-data` then unmounts the
partition, reads it whole, and has e2fsprogs' `tune2fs` (`/bin/tune2fs-e2fsprogs`) add a journal of 1024 blocks (1 MiB)
to the copy in RAM. That copy must pass `e2fsck -fn` before and after, and keep at least 1 MiB free beyond the reserved
blocks; otherwise nothing is written. The card then gets the sectors that differ, each run of them written with `dd
conv=fsync`, and the primary superblock (sectors 2 and 3, the one that names the journal) last; then the kernel's
buffers of the partition are dropped and the whole partition must read back as the copy. Whatever fails (a read, a check
of the copy, a write, dropping the buffers, the read-back), the partition is checked and mounted as it is then, so
`/oos` stays available, and the next start tries again as long as the partition holds no owner data or the key is set.
The first start that finishes makes `/oos/setups` and so ends the journal without asking: a partition whose first try
failed then gets it only with the key, which the log says. A cut before the superblock is written leaves the old ext2
with a journal inode and bitmap bits it does not use; `e2fsck -p` clears them. A cut in the superblock leaves either
state, and `e2fsck -p` takes both. `tune2fs` itself never writes to the card. If the journal fails on every start, take
the line `data.journal = on` out of `/oos/system.conf` (over SSH, [network.md](network.md) 7), and the start leaves the
partition as it is. Host-tested with e2fsprogs 1.47 on a 16 MiB file: the cut replace refused on ext2 and replayed with
a journal, a cut in every write of the conversion, a failed read, check, write or read-back, and a first format cut
under this build and finished by the build before and the other way round (`tools/tests/test_data_journal.py`, skipped
by name where e2fsprogs is not installed); not yet verified on hardware.

Each ordinary boot forces a full check of the data partition with `e2fsck -fp`. This checks for inconsistencies
even if preen marked the filesystem clean before read-only verification failed on an earlier boot, and replays a
journal the last power-off left. Status 0 permits a writable mount at `/oos`. Status 1 can mean preen only marked the
filesystem clean after an unclean shutdown.
After status 1, a separate forced read-only check (`e2fsck -fn`) must return 0 before mounting. Status 4 is repaired
only for the leftovers of a cut ("Repair after a cut" below). Any other preen
status, including a request to reboot, or any verification failure leaves the partition unmounted. If mounting fails,
boot continues with persistent OOS storage unavailable and reports a **Data storage** warning on the start-up screen
and in **System > About**. The mount log, including any failed check and its status, is in `/tmp/oos-data.log`.
Without `/oos`, saved OOS calibration is unavailable and stock calibration is used; saving self-calibration results
to `/oos` is refused. With the default save directory, manual setup saves go to `/tmp/oos` in RAM and do not survive
power-off. Screenshots and CSV still go to the configured path or USB/RAM as before.

One-shot selects stock for the next power-on. On an ordinary boot with the default update state directory missing,
`oos-update boot` skips trial processing: the start is not counted or confirmed, and persist cannot re-arm OOS.
Mode changes, arm and confirm with standard state paths are refused.

Before turning the scope off, connect over SSH ([network.md](network.md) 7) and copy `/tmp/oos-data.log` to another
computer. SSH needs its switch on, Allowed set and the firewall loaded. Without `/oos` the UI keeps the settings in
`/tmp/oos-system.conf`, and the scripts of the image read that file then (`oos-conf`, [network.md](network.md) 6), so
switching SSH on and setting Allowed under Settings in this boot enables it, until power-off; an image that configures
SSH and `net.allow` itself needs nothing. Verified on the host only, not yet on a unit. If SSH is unavailable, record
the **Data storage** warning instead. Follow
[the SD card backup guide](sdcard-backup.md) to image the card before powering the scope on again with that card.
Each boot runs forced preen, which can modify the filesystem.
Keep the original card and its verified whole-card image intact, and use a separate verified clone for any repair.
Locate the OOS data filesystem on the clone using `OOS_OOSDATA_LBA` and `OOS_OOSDATA_SECTORS` in `/etc/oos-board`.
If you need repair guidance, [open an issue](https://github.com/dekajoule/oos/issues/new) and attach the saved log
or include the recorded warning.
After repairing the clone, boot it and confirm a successful mount in the log.

The mount decision is host-tested with synthetic results. Writable mounting and check time after both an orderly
shutdown and an unclean shutdown still need verification on hardware.

**Repair after a cut.** A power cut while the kernel still holds writes of an ext2 partition (no journal) can leave a
file whose inode was written but not its directory entry: an unattached inode, with the block and inode bitmap bits
and free counts of the same cut. `e2fsck -p` repairs the bitmaps and counts but stops at the inode (status 4), and
until this repair the partition then stayed unmounted, so OOS ran without its settings, SSH keys and calibration
(seen on a DHO924S after a mains cut in the stop after an install, reported 2026-12-17; the area had no journal). After status
4, `oos-mount-data` runs the read-only check `e2fsck -fn` and repairs by itself only when that returns 4 and reports
nothing but these problems, each line in the exact form e2fsprogs 1.47 prints, each with its question declined
(ADR 0126):

- `Unattached inode N` with `Connect to /lost+found? no`, and `Unattached zero-length inode N.  Clear? no`
- `Block bitmap differences:` and `Inode bitmap differences:` with `Fix? no`
- `Free blocks count wrong` and `Free inodes count wrong`, for a group or the whole filesystem, with `Fix? no`

beside the version line, the five pass headings, empty lines and the summary. Any other line (a directory, an entry, a
data block outside the area, blocks two files claim, the superblock or the journal, a count of directories, an extra
pass) or another status leaves the partition unmounted, as before. A repair is `e2fsck -fy`, which must return 0 or
1, then `e2fsck -fn`, which must return 0; otherwise the partition stays unmounted. `e2fsck -fy` connects each file
to `/oos/lost+found` as `#<inode>`, with its data untouched, and corrects the bitmaps and counts; problems `e2fsck -p`
repairs itself before it stops (an entry of a deleted inode, a link count) it repaired before this rule as well. The
output of both checks and the repair is in `/tmp/oos-data.log`; the first two are also appended to
`/oos/oos-data-repair.log`, and the start-up screen warns **Data storage: Repaired after a power cut**. No copy of the
partition is made before the repair: the only spare place is RAM, which the next power-off clears, and the repair
writes no byte of a file's data or of another directory than `lost+found`, so the copy would keep nothing the repair
loses; the logged read-only check records the state it found. Host-tested with e2fsprogs 1.47.2 under BusyBox and
GNU tools: the state of the unit made with `debugfs`, repaired and mounted with every file kept, and three kinds of
damage beside it refused; the classification of each output line with scripted e2fsck output
(`tools/tests/test_data_repair.py`). Not yet verified on hardware.

The start-up screen goes away 2 s after a clean start (5 s with warnings); a failed start stays until a tap and names
the stage; System > About shows the last result. After 60 s without a new status line a tap leaves the screen (hung
mount or driver load). The power key and its dialog work over the start-up screen. The first status read happens at once.

The FPGA self-checks (0x1008 bit 29, 0x1210) are part of the cold boot; the ADC self-test stays out (never-do list in
`protocols/cold-boot.md`, not needed).

Time until acquisition, measured with the status file on a DHO924S: 8.1 s from the kernel's clock (Linux 3 s, calibration
files 0.9 s, sample clock 0.4 s, AFEs 2.7 s, the rest 1.1 s). Sample clock and AFEs run during the 3 s FPGA wait; `/oos/fpga-wait`
overrides it for trials.

An update uses a kexec restart only when the running board script advertises safe teardown with
`has-kexec-quiesce`. Otherwise it installs directly and requires a power-cycle. See [the update procedure](update.md).

### Watchdog and panic restart

Off by default (ADR 0010): `boot.watchdog = on` in `/oos/system.conf` switches it on, from the next start. Without the
key rcS and `oos-update` do what they did before. With it, rcS (step 2, after `/oos` is mounted, so the key can be
read; not in a kexec install start) does this only when `oos-oneshot` returned 0, that is when `oos-update disarm`
verified the stock boot selection: `KRNL` written, flushed with its error checked and read back past the page cache
([above](#how-the-stock-loader-chooses)):

- `oos-panic-count` ([below](#panic-counter)) is asked whether this start may restart by itself;
- if yes: `kernel.panic` 10 (a panic restarts the scope after 10 s, where today it halts: the image's command line has
  no `panic=` and the kernel's default is 0) and `kernel.softlockup_panic` 1 (a soft lockup panics), then the kicker
  `oos-watchdog` in the background (log `/tmp/oos-watchdog.log`). It runs BusyBox `watchdog -F -T 30 -t 5
  /dev/watchdog`, starts it again when it exits (after 1 s, doubling up to 60 s, back to 1 s after a run of 600 s),
  and is the OOM killer's last choice. A system that hangs so that nothing pings any more is reset by the watchdog;
- if not, or when `oos-oneshot` failed: neither, and a **Watchdog** warning on the start-up screen says why. Without
  a restored boot selection a restart could start the same OOS again and again. The same holds when only the shell
  fallback restored it (exit 2, warning "the boot selection was not verified"): `kernel.panic` stays 0 and the kicker
  is not started;
- when one of the two settings cannot be written (no `/proc/sys`, a kernel without the soft lockup detector): no
  kicker, `kernel.panic` back to 0, and the same warning (the write's error in `/tmp/oos-watchdog.log`).

A restart, by a panic or by the watchdog, is a warm reset into the loader, which starts what the boot magic selects:
stock Android after a one-shot start, OOS again once persist mode armed it ([updates](update.md)). With the
watchdog started, oos-ui's own restarts ([exit ledger](memory.md#exit-ledger)) are not affected: the kicker does not
follow oos-ui.

The kicker can hand the device to another program for a while: SIGUSR1 makes it kill BusyBox `watchdog`, so the
device is closed without the magic close (the counter runs on from the last ping), and write
`/tmp/oos-watchdog.paused`; SIGUSR2 starts it again at once, also out of a backoff sleep, and without one it takes the
device again after 60 s. For 60 s after a pause a start that fails (the other program may still hold the device) is
tried again every second, not after a growing delay. SIGTERM (init at shutdown) ends it with the magic close.
A kexec start of an update uses it: `oos-update` takes the device before it stops anything, pings it at its
checkpoints and last of all right before the jump, because the kicker's last ping can be 5 s old at the jump, more
than the margin allows ([update.md](update.md#kexec-payload-and-watchdog-margin)).

What the kernel does with the device, from the build (`kernel/config`): `CONFIG_DW_WATCHDOG=y`, without
`CONFIG_WATCHDOG_NOWAYOUT`, so the magic close is honoured. Reported for a DHO804 in the public fork
yottabytesolutions/oos (release v0.2.2), not yet verified on hardware here: the hardware's longest period is 21.5 s,
and the kernel pings in between for the 30 s that the kicker asks for; the watchdog's device tree node has no reset
line, so once started the counter cannot be stopped: after the magic close the kernel goes on pinging it until the
next restart; a warm restart clears it, so stock Android does not inherit it; a killed kicker reset the unit after
41 s, and a panic came back after about 40 s. This step is host-tested only (`tools/tests/test_watchdog.py`,
`tools/tests/test_card_wait.py`, `tools/tests/test_kexec_install_start.py`).

### Panic counter

Owner's rule: three panic restarts within 10 minutes switch panic restart and the kicker off for the start after the
third: the next panic halts and stays on the screen, no endless restart loop. `oos-panic-count`
(`rootfs/initramfs/bin/`) decides it once per start with the key on, and mounts pstore at `/sys/fs/pstore` if it is
not mounted.

- Evidence of a panic is a dmesg record in pstore whose first line says `Panic` (the device tree's `ramoops` area); its
  MD5 sum tells a new record from one counted already, because pstore keeps a record until something clears it.
  There is no wall clock: the time from the first of three panics to the third is the uptime at the second and third
  panic (the last kernel time stamp of each record) plus 10 s each for the restart.
- The file is `/oos/panic-restarts`: `seen SUM` per counted record (the newest eight), and `chain UPTIME BOOT_ID` per
  panic restart in a row. A start without a new record ends the chain; so does the start that says no, so that the
  count begins again after the owner's power cycle.
- It is written only when it changes, as a new file renamed over the old one and synced, and only while
  `/proc/mounts` shows `/oos` writable. Without a writable `/oos`, or when the write fails, the answer is no: a
  restart that cannot be counted is not allowed.

### Crash archive

A kernel panic or oops leaves its record in ramoops (`ramoops@110000` in the device tree: one 128 KiB kernel-log
record, 512 KiB of console), which survives a warm restart (`panic=`, the hardware watchdog) but not a power cut.
`oos-crash-save` (`rootfs/initramfs/bin/`) keeps such a record on the card. It runs only with `boot.watchdog = on` in
`/oos/system.conf` (default off, read with `oos-conf`); with the key off it does nothing and leaves pstore alone.
Host-tested only; **not yet verified on hardware**.

- `oos-ui-loop` runs it once, before the first start of oos-ui, under `timeout 20`, with its lines in
  `/tmp/oos-ui.log`. Whatever it ends with, oos-ui starts after it; a status other than 0 is one `oos-ui-loop:` line
  in the log (124 from GNU `timeout`, 143 from BusyBox's, which reports the stopped program's TERM: "stopped after
  20 s"). A SIGTERM to the loop ends it too.
- It mounts pstore at `/sys/fs/pstore` when nothing has. Only a `dmesg-ramoops-*` record whose first line says
  `Panic` or `Oops` starts an archive; then every `dmesg-ramoops-*` record goes into it with the console, and all of
  them leave pstore together. Without such a record pstore is left as it is.
- It writes only while `/proc/mounts` shows `/oos` writable. Otherwise it logs "not archived" and pstore keeps the
  record for the next start. It never mounts, checks or remounts `/oos`.
- An archive is the folder `/oos/crash/<n>-<record time>-<checksum>`: the dmesg records whole, the console's last
  64 KiB, and `info` (reason, the saving start's boot id, uptime and build). The checksum (MD5 of the dmesg records,
  12 digits) identifies the crash, so a start that finds its archive (the same dmesg records and reason) does not make
  a second one. The console is not part of that: after a restart pstore holds the console of the start before, not
  the crash's, so a retry never compares or replaces the archived console. A record that could not be archived at the
  first start after the crash (no writable `/oos`, no room) is archived later with the console pstore holds then.
- An archive whose dmesg records no longer match pstore's (damaged after its rename) is made again beside it, with
  the old archive's console and count, and the old one is removed only once the new one is in place; when the new one
  does not fit, both the old archive and the record stay.
- `/oos/crash` holds at most 1 MiB, and 4 MiB of `/oos` stay free (`df`). An archive that does not fit is not made,
  and nothing is removed for it.
- Order: copy into `/oos/crash/.new`, sync, read back and compare, rename into place, sync the folder; count the
  panic once in the [exit ledger](memory.md#exit-ledger) (`oos-ui-exits panic <checksum>`) and mark the archive
  `counted`; remove the copied records from pstore; remove the oldest archives beyond 1 MiB, never the new one.
  pstore is cleared only after the archive is in place and counted, so a cut at any step leaves the record there and
  the next start finishes the job, with one archive and one count. A `.new` left by a cut is removed and made again.
- A `Panic` record is cleared only once the [panic counter](#panic-counter) has seen it (its `seen SUM` in
  `/oos/panic-restarts`). rcS runs `oos-panic-count` in step 0b2, before it starts `oos-ui-loop`, so on a start with
  the key on it normally has; when it did not run (`oos-oneshot` failed), pstore keeps the record and a later start
  clears it, without a second archive or count.
- Each archived (or not archived) record adds a **Crash record** warning to the start-up screen and System > About,
  naming the archive or the reason.
- Known limitation: a crash can be counted twice. When the ledger took the count but the start was cut (or the 20 s
  ran out) before the `counted` mark, and an oos-ui run of 600 s on that same start cleared the ledger, the next
  start counts the record again. The extra count is one abnormal exit in a fresh window: restarts slow down one exit
  earlier, nothing is lost.

`tools/tests/test_crash_save.py` runs it against a fake pstore and a 16 MiB fake `/oos` with a fake `df`, cut before
every command it runs; `tools/tests/test_ui_loop.py` covers the start of the loop.

### Startup setup promotion

See [automatic startup setup storage](architecture.md#automatic-startup-setup-storage) for the stability window,
worker lifetime and shutdown ordering. This policy is host-tested, not yet verified on hardware.

### Closing the card

Power off and Restart in the power dialog do not go to the front-panel MCU at once. From the tap on, the storage owners
of the screen refuse new writes: a WLAN join or forget, a self-calibration start, an update job (an uploaded package is
not even written to `/tmp`), the held save of the control FIFO, a screenshot (also one asked for by the control FIFO or
the web page), the Save actions of the menus, a log start, the overclock and an import or removal of SSH keys answer
"Shutting down"; a running log ends and writes no further row. A settings change (backlight, time, remote services, a
setting from SCPI or the web page) and the greeting's mark stay in RAM and are not written to the card; the log says so
once. The automatic startup setup writer promotes nothing from the tap on. A self-calibration the acquisition thread has
not taken yet is dropped; one still measuring is cancelled as its Cancel does, and writes nothing; one that writes its
files finishes them. oos-ui creates `/tmp/oos-closing`: `oos-usb` mounts nothing new from then on (it looks every 2 s),
unmounts its stick and answers in `/tmp/oos-usb.closed` (`unmounted`, `idle` without a stick, `busy` when the unmount
failed). An unmount that has not ended after 2 s (a stick that hangs: a dead device, I/O that does not end) is given up:
oos-usb detaches the stick (`umount -l`, not waited for either) and answers `detached`, so the answer comes within about
4 s of the mark. The umount runs in the background and only its result is waited for: a umount waiting for the device in
the kernel can be ended by no signal, and `timeout` would wait with it. The answer stays until the close ends. The
action goes to the main loop when every admitted write has its result and oos-usb has answered, or after 5 s of real
time, whichever comes first, however slow the frames are. The main loop then flushes the startup setup, the last setup
write admitted, and runs `oos-data-close close`. The flush waits for the setup writer only until the same 5 s after the
tap: a write not finished by then is left behind, the close goes ahead, and the flush adds `not finished: startup setup`
to the report and creates `/tmp/oos-data.unclean`.

Owners still out when the action is handed on at the bound (the held save, a WLAN join or forget, the setup write the
flush left behind) are told so and write nothing from their next access to the card on (`... not written: the card is
closing` in the log); a self-calibration whose measurements end after the tap writes nothing either. A write already
begun cannot be stopped: it finishes or is cut by the close. The startup setup and the saved WLAN networks are
replaced in one step (a temporary file and a rename), so each keeps its old or its new content, never a part of both;
a self-calibration is published as one set whose selection record is renamed last, so a cut keeps the set before it
selected ([self-cal.md](protocols/self-cal.md)). The report names the owners that did not finish, and the next start
shows it.

While the drain runs, `/oos/oos-close.report` holds `begun`; a clean drain removes it. A drain that gave up replaces it
with the owners that did not finish (`not finished: WLAN save, self-cal`, or `USB stick (no answer from oos-usb)`) and
creates `/tmp/oos-data.unclean`. `oos-data-close close` creates `/tmp/oos-closing` itself as well (the kexec start, the end
of an install start and init's shutdown), and a stick it can only detach, or one oos-usb answered `detached` for, adds `stick: not unmounted,
detached` to the report and creates the same mark. After an unclean close `oos-data-close reopen` refuses: when the
power does not go, `/oos` stays as it is until the next start, oos-ui keeps refusing writes and keeps its startup setup
in RAM, and a failed kexec start does not remount `/oos` read-write either ([update.md](update.md)). A clean reopen
removes `/tmp/oos-closing`, so a stick is mounted again. A close that failed and left `/oos` writable (no reopen runs,
`/tmp/oos-closing` stays) is not clean either for oos-ui: when the power does not go, it keeps refusing writes and
oos-usb stays blocked until the next start. In that state a new Power off or Restart goes to the main loop at once. The
next start of oos-ui reads the report once, logs `oos-ui: last shutdown: ...`, shows it as a toast (`Last power-off:
...`) and removes the file. A report still saying `begun` means the drain never ended (the power was cut, or oos-ui
stopped during it).

`/tmp` survives a restart of oos-ui by oos-ui-loop, not a new start of the scope. When oos-ui stops between the tap and
the close (a crash, a kill), the oos-ui that oos-ui-loop starts next finds `/tmp/oos-closing` at its first frame. With
no close behind it (no `/tmp/oos-data.unclean`, `/oos` mounted writable, and the report says `begun`; without a card
the first two), it removes the mark and oos-usb's answer, so a stick is mounted again, and logs `oos-ui: closing mark of
an earlier run removed: no close ran; USB sticks are mounted again`. When a close is behind it that did not bring the
card back (unclean, `/oos` read only, or writable with no `begun` report: a close that failed), it keeps the mark and
starts as the run before ended: it refuses writes as after a power action that did not come, a new Power off or Restart
goes to the main loop at once (also a tap before the first frame), and it logs `oos-ui: closing mark kept: <why>; card
writes refused, USB sticks unmounted until the next start` and adds the last part to the toast. A run that stopped
after a clean drain but before `oos-data-close close` ran looks like a failed close here and is treated as one: writes
stay refused and sticks unmounted until the next start, and the log says why.

For a check on a unit, `holdsave S` on the control FIFO (`echo 'holdsave 3' > /tmp/oos-ui.ctl`) admits a save that waits
`S` seconds and then writes `/oos/oos-holdsave.txt`; `holdsetup S` makes the startup setup writer's next write wait `S`
seconds first, so the flush of a power action can be held past the bound. Nothing else uses them. The kexec start of
`oos-update` and init's shutdown stop oos-ui without this drain (the startup setup is flushed as before). The drain, the
report and oos-usb's answer are host-tested (`ui/src/ui/drain.rs`, `tools/tests/test_data_close.py`), not yet verified
on hardware.

### Closing oos-ui

When oos-ui itself ends (the `quit` command, SIGTERM from `oos-update` before a kexec start, from init's shutdown or
from `oos-ui-loop`'s stop, and the memory exit), its close has one deadline of 2.5 s from its start, below the 3 s of
SIGTERM that `oos-update` gives oos-ui before SIGKILL (`ui/system/src/shutdown.rs`). The count starts once the loop has
ended: the loop's last pass after the signal and the setup's text taken for the flush come before it, out of the
0.5 s left below the 3 s. The startup setup is flushed first, waiting for the setup writer until 1.5 s at most: a write
not finished by then is left behind as at the drain's bound and writes nothing from its next card access on (`oos-ui:
startup flush: not finished within the bound, the close goes ahead`). During a power action the drain's bound ends
that wait sooner, as before. The writer's thread is joined only until the same time, and is let go with its flush,
so an idle one is not waited for. Then every worker is asked to stop: mDNS sends its goodbyes and ends, the job
workers and services of the screen (`Worker`, `Service`),
the measurement thread, the live picture's encoder and the Bode generator find their channels closed, the USB gadget's
job and the held save of the control FIFO finish what they have in hand, and the GPU helper is killed. They are waited
for until 2.2 s; one that has not stopped by then is left running, and the log names it (`oos-ui: shutdown in 2.21 s;
not stopped, left running: startup-store`). A worker owns what it works on, so nothing it may still use is freed under
it; the process exit ends it. The monitor is closed and the panel's mode restored only once the GPU helper has been
reaped: while it may still draw into their scan-out buffers, both DRM files stay open and both displays are left as
they are to the process exit (`oos-ui: shutdown: the displays are left to the process exit, their buffers may still
be in use`). The last line says how long the close took (`oos-ui: shutdown in 0.08 s`). The acquisition thread and the
draw pipeline's workers are not asked: the process exit ends them, as before. Power off and Restart do not end oos-ui
(the MCU cuts the power after [closing the card](#closing-the-card)), so this close does not run for them. Verified
on the unit (DHO924S, 2026-12-07) on f2fd2444e: `quit` in 0.05 s, and a held setup write and a held save (`holdsave`)
each named `left running` at 2.21 s; the monitor with the GPU helper was not run. The bounded last join of the setup
writer came after that run and is host-tested (`ui/system/src/shutdown.rs`, `ui/src/ui/startup_store.rs`).
