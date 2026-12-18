# Signed updates with rollback

Built and tested on the host (unit tests, a real image on a card-shaped file, the start-up watcher in an arm64 Linux
container: stable start, crash loop, install during the watch, hand-installed image). Run on the unit (DHO924S,
2026-11-07/08): installs from the web page and the shell, the kexec trial start, the trial start at the next power-on
and its confirmation. **Not yet verified on hardware: the automatic rollback of a bad update.**

The kexec trial start (below) ran on the unit (2026-11-08): from `install --execute` to the installed build about 20 s,
then the power-on as trial start, confirmed. After the install the scope restarts warm into the trial start by itself
(on by default since 2026-12-15, [ADR 0123](adr/system/0123-an-update-restarts-by-itself-after-its-kexec-install.md)):
verified on the unit on a DHO924S only, 3 of 3 kexec installs on 2026-12-15 and 6 of 6 on a contributor's DHO924S;
not yet verified on hardware on a DHO800. `update.warm_restart = off` in `/oos/system.conf` is the way back: the
install start then ends at a message to power-cycle. Only the value `off` stops the restart: `OFF`, `0`, `false`, `no`
and an empty value restart (unlike the on/off keys of oos-ui, which also take `false` and `0`). Acquisition stays off
in the install kernel. The first kexec run
had shown that the network links and the display must stop first (step 3): the package arrived damaged and the display
stayed dark. In the kexec start the kernel warns twice
while the PCIe driver loads (`its_build_mapti_cmd`, `its_build_inv_cmd`: the interrupt translation tables of the
previous kernel are still there), and every CPU reports "GICv3: CPUn: Booted with LPIs enabled, memory probably
corrupted" for the same reason (the LPI tables are kept across kexec, see below); the display and the acquisition
work, and the power-on after it has none of these. Unbinding the display in step 3 leaves no warning: since kernel
patch 0013 the boot logo's memory is given back at start, when no display shows the logo (#645). Before it, the logo's
reservation was still in the display driver's memory manager, and every install printed a WARNING in
`drm_mm_takedown`. The kernel that runs does the unbind, so an install started from a build before 0013 still prints it
once (verified on the unit 2026-11-29: the warning from the build before, none from a build with it, and "Freeing
drm_logo memory" at every start, 432K on a DHO804, 212K on a DHO924S also after a kexec start).
Later DHO804 measurements (2026-11-30) found acquisition failures after kexec:
before board teardown, PCIe enumeration failed in 2 of about 8 installs with a custom FPGA image. With teardown,
10 of 10 installs with that image acquired normally, but 10 of 10 with the stock image had DMA timeouts and no
records despite a working link. A warm reboot restored acquisition. Stale interrupt mappings are a suspected cause
of the remaining DMA failure, not a verified diagnosis. With MSI completion (`xdma.params = poll_mode=0`) every C2H
read in a kexec start timed out (a DHO804 in a contributor's fork): the completion interrupts did not arrive, and
the kept tables are the suspected cause, not a verified one. A kernel started by kexec therefore loads xdma with
`poll_mode=1` whatever the setting says
([fpga-boot.md](protocols/fpga-boot.md#dma-completion-polling-msi-never-intx)).

Code: `hal/src/update/` (hashes, Ed25519, package, card, state, kexec, restart), `fpgad/src/bin/oos-update.rs`
(command line), `ui/src/ui/update.rs` and `ui/remote/src/http.rs` (GUI, web upload), `rootfs/initramfs/etc/rcS` (start
count, watcher).

## What it protects against

Raw writes check the stock layout and a named byte range at the write boundary; `misc` and the protected areas
are never written. Boot selection changes only four bytes. Host tools preserve their containing sector for raw
readers; the Rust scope writer uses buffered four-byte I/O. Early one-shot disarm also has an independent shell
fallback when the updater fails or is missing. See [boot selection](boot.md#how-the-stock-loader-chooses) for the
write guarantees and hardware verification status.

| Failure | What happens |
|---|---|
| package damaged in transfer, or not signed by a trusted key (the community key is public, so this stops mistakes, not an attacker: see "Keys") | refused before anything is written |
| image the stock loader would refuse (wrong SHA-1 id, section length not a multiple of 4) | refused before anything is written |
| power lost while `recovery` is written | the boot magic is set to `KRNL` before the write and back to `OOSK` only after the read-back, so the next power-on starts the intact stock image in `boot`; the previous OOS image is still in the rollback slot. The stock copy in `backup` is not needed for this |
| new kernel or initramfs hangs **before** rcS (panics, cannot find the card) | the new image is first started by kexec, with `recovery` untouched (below): power-cycle, and the previous OOS build starts again (stock in one-shot mode). The next OOS start reports it. A new device tree is tried too, from 0.1.7 on (below). Not covered for `--new-dt`, packages without `trial kexec` (older builds) and `--no-kexec` |
| new build hangs in rcS after `oos-oneshot` and the start count (the first three commands of rcS) | `KRNL` is back, so the next power-on boots stock; when OOS is started again, the trial image's second start rolls back |
| new oos-ui crashes in a loop (3 restarts) or never runs 20 s stable within 180 s | the watcher writes the previous image back right away; the notice is shown on the panel; power-cycle starts the previous build |
| cold boot ends in `abort` or hangs while oos-ui runs stable (hardware trouble) | counts as a good start (no automatic rollback); the screen names the stage, System > Roll back update is available |

## Trial start by kexec

OOS has no loader of its own, so nothing counts the starts before rcS. An image written to `recovery` and selected with
`OOSK` that hangs in the kernel would start again at every power-on. So `install --execute` does not write it:

1. All checks of the install, nothing written. The package must say `trial kexec` (a signed header line that
   `oos-update pack` writes: its image knows how to finish such a start), and the image must bring the same device
   tree (`second`) as the one the scope started with. Every start saves that tree to `/tmp/oos-booted.dt`
   (`oos-update boot`, before anything writes `recovery`).
2. The state names the build (`kexec <build>`). The boot selection stays as it is: `recovery` still holds the running
   build.
3. Its kernel and initramfs are loaded with `kexec_load` through kexec-tools (`/bin/kexec -c -i --dtb`, see "Another
   device tree" below; `-i`: [no purgatory digest](#purgatory-digest)), with the new image's tree or, when it is the
   same, the running one; only a build without kexec-tools uses `kexec_file_load`. That one puts the initramfs right
   behind the new kernel, low in memory, over the loader's reserved ramdisk area and the GIC's tables: on the unit
   (2026-11-18) a 68 MB initramfs (a 48 MB package) was dropped there and the started kernel found no root
   ("unknown-block(0,0)"); through kexec-tools the same package installed. A second, uncompressed
   archive in the initramfs carries the package (`/oos-kexec.oosupd`), the key that verified it (`/oos-kexec.key`:
   the new build may trust other keys) and the device tree section the start runs with (`/oos-kexec.dt`); the command line gets `oos.kexec=install` and `initramfs_async=0`
   (the archive is unpacked before any driver probes). Under the update lock the start-up watcher and oos-ui are
   stopped. Then what writes to memory on its own stops: every network link goes down (the Ethernet controller has
   no shutdown hook, its receive DMA would write packets into memory of the next kernel) and the display subsystem is
   unbound (it lets go of the VOPs and their IOMMUs, which the next kernel cannot take over otherwise).
   Before staging, a read-only `oos-board has-kexec-quiesce` probe checks the running image's teardown support.
   Older or missing board scripts select the direct-install path and require a power-cycle after installation;
   no teardown is attempted and no kexec handoff is left pending. This fallback is host-tested, not yet verified
   on hardware.
   The board then takes its own hardware down (`oos-board kexec-quiesce`): on the DHO the FPGA's drivers and the PCIe
   host driver are unloaded and PERST is held low, because the next start's BOOT command reloads the FPGA, which must
   not happen behind a bound endpoint and a root port this kernel trained (seen: "FPGA did not appear on PCIe" with an
   own image, xdma C2H timeouts with the stock one, both gone after a warm reboot). A driver that stays loaded refuses
   the kexec start, and so does a kexec start that fails after that point: nothing is installed and the scope restarts
   warm, retrying a failed `reboot` once as `reboot -f`. In one-shot mode `KRNL` is selected while OOS runs, so that
   restart starts stock, not OOS, and the notice in `/tmp` is lost; the state file keeps the event
   (`oos-update status`, last event).
   `oos-data-close close` unmounts a USB stick, syncs and remounts `/oos` read only (a plain sync when `/oos` is
   busy), then the kernel starts; a failed start makes `/oos` writable again (`reopen`) before the mark is cleared,
   so the next start does not report a hang. After an unclean close (a stick only detached, `/tmp/oos-data.unclean`,
   [Closing the card](boot.md#closing-the-card)) `/oos` stays read only: the mark stays in the state, and the next
   start reports both the close and the start that did not finish.
4. The new image's rcS: `oos-oneshot`, `/oos` mounted, then `oos-update boot` finds the install word and handoff and
   runs the ordinary install from there: rollback slot, `recovery`, read back, `OOSK`. This start is no trial start:
   its device tree and loader path are the old build's, and the display comes up from another state. The watcher
   judges nothing in it. After a successful write with `OOSK` verified, `boot` exits with status 10. Then rcS writes
   a line to the kernel log, which the panel and the serial console show (`oos: update installed, restarting into it.
   Still here after two minutes: switch off at the mains, ...`; a restart that hangs after rcS can show nothing
   else), closes the data partition and requests a warm restart (a failed `reboot` is retried once as `reboot -f`). With
   `update.warm_restart = off`, or when both restarts fail, it closes the data partition (`oos-data-close close`, as
   before the restart), ends rcS and waits for a power cycle; an install that did not finish closes it too before its
   message. The message then says whether the close worked: "OOS storage is closed: switching off now is safe", or,
   when `/oos` stayed writable, to wait one minute before switching off (after the close's sync, nothing in the
   install start writes to `/oos` any more, and the kernel writes back what it still holds within about 35 s). Before
   this close, a mains cut right after the message could find the install's last writes still in RAM, and on an area
   without a journal leave a file without its directory entry ([boot.md](boot.md), "Repair after a cut"; seen on a
   DHO924S with `update.warm_restart = off`, reported 2026-12-17; host-tested, not yet verified on hardware). Both paths end
   before starting the board, UI or watcher. The restart cannot loop: it starts from the loader, whose command line
   has no install word, so that start is the trial start and runs the ordinary rcS. An install start that ends
   rcS (installed, failed, or a warm restart that failed) leaves `/tmp/oos-install.end`, and the panel's console
   (`oos-console`, the `tty1` line of `etc/inittab`) clears the screen and shows it: installed or not finished, and
   to switch the scope off and on, in place of a shell prompt, which looked like an update that hung or failed. Enter
   gives the shell; the serial console has its shell at once. Kernel lines that come later print below the message:
   the console log level is one for all consoles, and lowering it would take them from the serial log too.
   The installed message ran on the unit (DHO924S, 2026-12-15, warm restart off); the message after a failed install
   or a failed warm restart is host-tested only. The DHO board also skips FPGA boot and acquisition whenever the
   kernel command line carries an accepted [install word](#install-word), including a failed install.
   The next ordinary start is the first trial start, confirmed or rolled back as for any trial. If
   the install fails in its write of `recovery`, the previous build is written back at once. If recovery was written
   and read back whole and only the state save after it failed, nothing is written back: the receiver settles the
   install as the next ordinary start does (`kexec::staged::settle_failed_install`, which runs `reconcile`), keeps the complete image and the rollback
   slot, and stock stays selected until an OOS start. The settlement goes by the build the handoff's signed header
   names (the running build when it does not verify): the install the state records is settled when the kexec mark
   names its build, as before, and also when that is the failed build while the mark names another build or none.
   Only the failed build's handoff is cleared. Another update that staged its own handoff after the install's error
   (the install lets the update lock go when it returns) keeps it, and the message names it. Host-tested only, not
   yet verified on hardware. A package that
   fails its check stays at `/oos-kexec.oosupd` (RAM) until the next start, for a look at what damaged it. Failed
   installs and
   installs without a verified `OOSK` selection do not request the automatic restart. rcS ends every install start
   before the experimental ADC clock check, so neither a successful nor a failed install can leave a clock-trial
   marker. Acquisition stays off. The update log stays in RAM for diagnosis on the console. A restart that fails is
   tried once more as `reboot -f`; if that fails too, rcS has ended before the network, so the log in `/tmp` cannot be
   reached: power-cycle the scope.

If the kernel hangs in step 4, the scope is power-cycled and the previous OOS build starts (stock in one-shot mode,
as after every OOS start). The next OOS start finds the mark in the state and says that the update did not finish; so
does a power cut during the install in step 4 (then stock starts, `KRNL` was set before the write). A failed load or
start (step 3) puts everything back and starts oos-ui again.

The way back from a start that did not jump has these steps, in this order: the loaded kernel is forgotten, `/oos` is
made writable again (`reopen`, a remount when that fails for another reason, which then removes `/tmp/oos-closing` as
the reopen does; only once it may have been closed; after an unclean close the step fails, is reported and `/oos` stays
read only until the next start, so clearing the handoff fails too), the handoff is
cleared from the state with the failure as its last event, then, with the FPGA link still up, what was stopped comes
back: the display subsystem is bound, every link that went down goes up, every route is put back, and oos-ui comes
back as it ran before: `/tmp/oos-ui.off` is removed unless it was there before the start (oos-ui kept off by hand),
and `oos-ui-loop` starts again only when it ran then and the marker is removed. The start-up watcher stays stopped, and the update lock is held through
the way back. With the FPGA link down (or one the board could not stop) the way back ends after the state and the
scope restarts warm. The watchdog went back to its kicker before the first step (below). Every step is tried, also
after one before it failed: each failure is written as it happens to the output of `oos-update` (the update job's
log, `/tmp/oos-update.job`, from the GUI or the web) and to the kernel log as `oos-update: undo <step>: <error>`, and
the notice ends with `undo failed in N of its steps: #<place> <step>: <error>; ...`, one entry for each failed step, in
order (the first failure first), with its place in the list of steps from 1 (`kexec::undo` in
`hal/src/update/kexec/undo.rs`, the steps in `back` of `fpgad/src/bin/oos-update.rs`; host-tested with every
combination of failing steps, not yet verified on hardware). `oos-update` then exits with status 1, or restarts warm
as above. When the warm restart fails too (`reboot`, then `reboot -f`), the notice keeps all this and ends with
`warm restart failed: power-cycle the scope, acquisition stays off` (`restart_notice`, host-tested).

What it does not cover:

- A device tree change before 0.1.7: those builds have no kexec-tools and refuse an image with another tree for this
  path (`--new-dt` writes it directly, without a safety net before rcS). Install 0.1.7 first.
- A kernel that runs from kexec but hangs before rcS from a cold start (the kexec start runs on warm hardware) starts
  again at every power-on, as with a direct install.
- The install from 0.1.0 to a later build: 0.1.0 has no kexec start and writes the package directly.
- The command line of the first power-on comes from the device tree's `bootargs`, as the kexec start's did; a
  different command line in the image header is not used by this loader.
- A start whose device tree is unknown (`/tmp/oos-booted.dt` missing: started before a build with this, or
  recovery unreadable at start-up) takes the tree from `recovery` only while the state names the running build
  there; otherwise power-cycle once or use `--new-dt`.

### Install word

The kernel command line names an install start only when it has exactly one word that begins with `oos.kexec=`, and
that word is `oos.kexec=install`, optionally followed by comma-separated flags. The known flags are `downgrade`,
`force` and `staged`. Each may appear once, in any order. `oos-update boot` (`kexec::receive`), rcS and the DHO board
script (both through `/bin/oos-kexec-install`) apply this rule.

Any other command line is rejected as a whole: a second `oos.kexec=` word, another value, an unknown or repeated
flag, or an empty flag (a trailing or doubled comma). It is then an ordinary start. `oos-update boot` runs no install
from it, rcS goes on to the board and UI start-up, and the DHO board runs FPGA boot and acquisition where it would
on any ordinary start. The FPGA driver load still treats any `oos.kexec=` word as a start by kexec and polls for
completions ([DMA completion](protocols/fpga-boot.md#dma-completion-polling-msi-never-intx)). The rejection
and the fallback are host-tested, not yet verified on hardware.

### Another device tree

`kexec_file_load` gives the new kernel the running tree, so it cannot try an image with another one. From 0.1.7 the
image has kexec-tools (`rootfs/build-kexec.sh`, static), and `oos-update` loads such an image with `kexec_load`, which
takes a tree. Not the image's tree as it is: the stock loader adds to it at every power-on (reserved memory for the
ramdisk and the boot logo, `bootargs`, the display mode it set up for the logo, the logo's memory). The new tree gets
those changes: the difference between the tree in the image that started (`/tmp/oos-booted.dt`) and the tree the
kernel got (`/sys/firmware/fdt`), applied by node path (`hal/src/update/fdt.rs`). So the kexec start runs with the
tree a power-on of the new image would give it. The loader writes plain values; a change in a `phandle` (dtc numbers
them anew in every tree) or to a node the new tree does not have refuses the kexec start, and the install then needs
`--new-dt`. Left out on purpose: the running kernel's ramdisk (`linux,initrd-*` in `/chosen` and its reservation):
kexec-tools names the new one, and the kernel drops a ramdisk that lies in reserved memory (seen on the unit: the
55 MB of the kexec start fell into the 13 MB the loader had reserved for its own, and the kernel found no root; the
power-cycle brought the running build back, as it should). On the unit 33 changes of the loader carry over. A
seed for the kernel's address randomisation (`kaslr-seed` in `/chosen`) is carried over as 0: kexec-tools refuses a
tree whose seed is not 0 and puts a fresh one into it (issue #193, found in a fork on a DHO924S whose loader wrote a
seed; the developer's unit writes none, verified on the unit 2026-11-18: its running tree has no `kaslr-seed`).

Where the segments go: above 1 GiB (`kexec --mem-min`), and above every GIC table the running kernel's log names. The
GICv3 keeps its LPI and ITS tables across kexec (it cannot be given new ones); the started kernel takes them over and
writes to them, and `/proc/iomem` does not show them. On the unit they lie at 0x2400000 and 0xa320000..0xa400000,
where kexec-tools put the 55 MB initramfs at first: the new kernel found it damaged ("rootfs image is not initramfs
(uncompression error)", read from pstore after a start with `panic=5`), with every other bus master stopped as well.

`oos-update kexec-check FILE` loads a package's kernel and initramfs and unloads them again, nothing written, no
restart: it shows that the running kernel takes the image for a kexec start.

## Card layout used

| LBA | size | content | written by the update |
|---:|---:|---|---|
| 122880 | 1 sector | `boot` magic `KRNL` / `OOSK` | yes (to `KRNL` before `recovery` is written, to `OOSK` after) |
| 188416 | 64 MiB | `recovery`: running OOS image | yes |
| 319488 | 32 MiB | `backup` start: stock boot copy (the loader's last fallback) | never |
| 385024 | 64 MiB | `backup` + 32 MiB: **rollback slot**, the previous OOS image | yes |
| 516096 | 16 MiB | `backup` end: /oos data partition | never (state file through the file system) |

The slot is all zero on an original card (the whole `backup` is, see `boot.md`). Before the first write the tool
checks that the slot is either empty or holds an Android boot image; anything else stops the install. Every image
write is padded to whole sectors, synced, the cached pages dropped, and the region read back from the card.

The state is written before the `recovery` write, after a write test of the state file before any card write. The slot
entry is cleared while the slot is written. A rollback changes the state only after its write, and "already holds" reads
the card, so an interrupted rollback does not look finished.

## Package `.oosupd`

```
OOS-UPDATE 1
target dho900-recovery
build 20260101-120000 kernel 6.12.115+
kernel 6.12.115+
size 31141888
sha256 <image>
key <key id, 16 hex digits>
sig <Ed25519 over every byte above this line>

<image>
```

`head -9 file.oosupd` shows it. The signature covers the header, the header names the image's SHA-256. The `sig`
line itself is not signed, so it is taken only as `oos-update pack` writes it: `sig`, one space, 128 lowercase hex
digits and the newline; in any other spelling the same header would be another file. The `build`
starts with the UTC build time; an older build than the installed one is refused unless `--downgrade`. Further
`name value` lines stand between `sha256` and `key` (`trial kexec`, the kexec lines, a
[release statement](#release-statement)); a build keeps the ones it does not know and ignores them.

The `target` names the board family and how its image is started: `<family>-recovery` (`dho900-recovery`) for `recovery`
of the stock card, started by the stock loader (the target of every package so far), `<family>-uboot` for a card of our
own with U-Boot (`OOS_BOOT_BACKEND=uboot` in the image's board file). `oos-update pack --backend stock-recovery|uboot`
chooses it (stock-recovery without it; with `--release` too, whose statement signs the target) and refuses an image of
the other kind: U-Boot takes the device tree only raw in `second`, the stock loader only from an RSCE container. A
running image takes only packages for its own way of starting, and checks the image's `second` as well; the web page,
`install` (before the kexec start and before a direct write) and the first install from the stock system (stock packages
only) refuse the other kind before anything is written. `oos-update verify` says which kind a package is. The images
already on the card are held to the same rule: an image in `recovery` the card cannot start is not kept as the rollback
image, a rollback image of the other kind is not written back (by hand or by the start that rolls back), neither is
selected by `arm` or persist mode, and the first install from the stock system counts one in `recovery` or the slot as
damaged. `kexec-check` checks the image's kind before it loads the kernel, as does every install: a full-card package
packed before targets named the way of starting carries the stock target with a raw device tree.

The kernel of an image is an arm64 `Image`, or an x86_64 `bzImage` for a virtual machine laid out like a card of our
own (its board file says `OOS_KERNEL_ARCH=x86_64`). A running image writes, keeps and selects only images whose
kernel is of its own kind (arm64 when its board file names none), by the same rule as the way of starting. The host
tools (`pack`, `verify`) take either kind: a build computer has no running image to compare a kernel with.

## Keys

- Community key: `keys/community-signing.key` is in the repository **on purpose**, and every build trusts it, so that
  anyone can build an update that installs on any OOS scope. `boot/build-dev-image.sh` uses it when there is no own key.
  It proves nothing about who built a package.
- Own keys: `oos-update keygen` creates one, mode 0600, outside the repository. Back it up (password manager or an
  offline copy) and never publish it. Whoever wants only their own builds on a scope adds the public line of their key
  to `keys/update.pub`, removes the community line and the other lines they do not want, and installs that build. From
  then on that scope refuses community packages. If the own key is lost, a scope that trusts only this key needs an
  image installed by hand (`card-install.py` on a host, or `dd` over an authenticated SSH session).
- Public keys: `keys/update.pub`, compiled into every build (`oos_hal::update::TRUSTED_KEYS`). A second key (e.g. a CI
  key) is added as another line; a key is retired by an update that no longer lists it.
- Ed25519 is the crate `ed25519-dalek` with `verify_strict`, SHA-256 and SHA-512 the crate `sha2`, the image's ramdisk
  is unpacked by `miniz_oxide`
  ([ADR 0105](adr/process/0105-the-update-checks-signatures-and-inflates-with-vetted-crates.md)). A signature is taken only when the key is the canonical encoding of a curve point, neither the key nor R is of
  small order, S is below the group order, R is canonical, and [S]B = R + [k]A. Tests: RFC 8032 vectors (TEST 1, 2,
  3, 1024, SHA(abc)), FIPS examples, a case for each refusal, hostile input; a cross-check against Python
  `cryptography` in both directions (Rust signs / Python verifies and the reverse).
- The signature guards the install path only. The root shell over SSH takes the scope's password or a trusted key
  ([network.md](network.md) 7); SCPI and the web remote retain their existing unauthenticated bench-LAN interfaces.
  With the community key trusted, anyone on the LAN can also sign and install a package. What the signature buys then:
  a damaged package, or one not made for OOS, is never installed by the web page or the GUI. Keeping foreign packages
  out takes a build without the community key.

## Where a release comes from

The signature above says that a package is meant for OOS; with the community key it does not say who built it. A release
on GitHub says that too, with a build-provenance attestation (ADR 0103): the job `draft-release` of the workflow
`.github/workflows/image.yml`, started by the release tag, signs one with GitHub's `actions/attest-build-provenance` for
every file it puts into the draft (`oos-<version>.img`, `oos-<version>.oosupd`, `DHO800_DHO900_OOS_Install.GEL`,
`SHA256SUMS`) and for the source archives the build read (`tools/release-sources.sh sums`: the kernel base and the
archives of `rootfs/deps.lock`, each checked against its pinned SHA-256, which the maintainer attaches byte for byte; a
missing or different archive fails the build). Only a push of the tag runs that job, not a workflow that calls
`image.yml`. The certificate is short-lived and issued by Sigstore to that workflow run; there is no key of our own to
keep or to lose. The attestation is stored on GitHub, and its bundle is attached as `oos-<version>.sigstore.json` (the
image's own, which the [release statement](#release-statement) names, as `oos-<version>.img.sigstore.json`); the
bundle itself is not a subject. The Ubuntu source packages (`*.dsc`, `*.orig.tar.*`, `*.debian.tar.*`) are not built or
read by that job and carry none; their `.dsc` is signed by Ubuntu.

One identity counts, and nothing else: the workflow `image.yml` of `dekajoule/oos` at the release's tag
`refs/tags/v<version>`, on GitHub's own runners. With the GitHub CLI, logged in:

```sh
gh attestation verify oos-<version>.oosupd --repo dekajoule/oos \
  --cert-identity https://github.com/dekajoule/oos/.github/workflows/image.yml@refs/tags/v<version> \
  --source-ref refs/tags/v<version> --deny-self-hosted-runners
tools/release-verify.py --tag v<version> oos-<version>.oosupd SHA256SUMS   # the same, and the checks below
```

`gh` checks the signature, the transparency log, the certificate's identity and that the attestation names the file's
SHA-256. Do not shorten the identity to `--signer-workflow dekajoule/oos/.github/workflows/image.yml`: that also accepts
a run of `image.yml` on a branch, which anyone who can push a branch can start. `tools/release-verify.py` also checks
that the workflow that was started is `image.yml` itself, not one that called it, in `dekajoule/oos` (a fork's own
release workflow fails), and without `--tag` it accepts any release tag. `--bundle oos-<version>.sigstore.json` verifies
with the attached bundle instead of GitHub's list. A failed check says that the file could not be verified: a missing
`gh auth login`, no network or an old `gh` give an error too; only an answer about the identity or the digest says that
the file is not the release's. The attestation is checked on a computer, before the file goes to the scope; the scope
checks the Ed25519 signature, which stays as it is, and the release statement below. Releases before the first one
built with ADR 0103 have no attestation.

## Release statement

The scope cannot check a Sigstore attestation itself: it has no network, and the checker would bring hundreds of
crates and a trust root that changes ([ADR 0106](adr/system/0106-the-scope-checks-a-release-statement-the-release-job-signs-after-attesting.md)).
Instead the release job adds three signed lines to the package header, the last further lines before `key`:

```
release v0.3.0
attestation <SHA-256 of the Sigstore bundle that attests oos-<version>.img>
rsig <release key id, 16 hex digits> <Ed25519 by the release key, 128 hex digits>
```

The hex digits are lowercase and `rsig` has exactly one space between its two values, with none before or after: the
release key does not sign its own `rsig` line and anyone can sign a header again with the community key, so a
statement in any other spelling is refused as malformed.

The release key signs `OOS-RELEASE 1`, a newline, and the header from `target` to the line before `rsig`: build,
kernel, size, the image's SHA-256, the other further lines, the tag and the attestation. The package signature (`sig`)
covers these lines too. Its public part is in `keys/release.pub`, apart from the keys a scope installs with
(`keys/update.pub`); its secret part only in the GitHub environment of the release job. `oos-update install`,
`oos-update verify` and the web page `/update` say what a package is (`oos_hal::update::release`):

| The package | They say | Install |
|---|---|---|
| statement checks against `keys/release.pub` | `provenance: release v0.3.0 of dekajoule/oos (release key ..., attestation ...)` | goes on |
| no statement | `provenance: not a release of dekajoule/oos (no release signature); install it only if you know who built it` | goes on, unless only releases are taken |
| statement by a release key this build does not know | `provenance: NOT CHECKED: a release statement by release key ..., which this build does not know (its release is not shown)` | as no statement |
| statement changed, malformed, or not signed by the known key it names | `RELEASE SIGNATURE INVALID ...`, `RELEASE STATEMENT INVALID (...)` | refused, always |

`oos-update install` and `verify` also print `package sha256 <hex>`, to compare with the release's `SHA256SUMS`.
`verify` says what a package is and refuses a false statement, but does not apply `update.releases_only`; the dry run of
`install` says whether this scope would take it. A release an unknown key claims is not repeated. The web
page answers with the provenance on its second line, or 409 `REFUSED: <reason>`. From a USB stick, the dry run
`oos-update install /mnt/usb/FILE` shows both lines before `--execute` writes anything.

`update.releases_only = on` in the system settings takes only releases whose statement checks, from the web page and
the shell; `oos-update install FILE --any-build` installs another signed package in spite of it. The switch is off by
default and set by hand in a root shell (SSH): no menu, SCPI command or web page writes it. A settings file that is
there but cannot be read refuses the install (it may hold the switch); a missing one counts as off. The files, in
this order, the last line of the key winning: `/etc/oos/system.conf` (the image's defaults), `/oos/system.conf` whenever
it is there, and, only without the data partition (`/oos/setups` is no directory, [network.md](network.md) 5), the
settings in RAM, `/tmp/oos-system.conf`. `/oos/system.conf` counts also without `/oos/setups`, so the switch fails
closed: with `/oos` mounted but `/oos/setups` missing (it could not be made on a full or read-only file system) a
switch set there is not lost. `oos-conf`, for the scripts, reads `/oos/system.conf` only with the data partition, as
oos-ui shows the settings.

Host-tested (the statement's tests in `hal/src/update/release.rs`, `pack` and `verify` in
`fpgad/tests/update_output.rs`); not yet run on a unit. A package built before the release job signs reads as "not a
release".

How the release job makes it (`draft-release` of `.github/workflows/image.yml`, ADR 0106):

1. The release key (id `23cf1546103e31fe`, created by the maintainer on 2026-12-07) has its public line in
   `keys/release.pub`; its secret is only `OOS_RELEASE_KEY` of the GitHub environment `release`, which only tags `v*`
   may use and the maintainer approves for each run. The key file never goes into the tree.
2. The job runs in that environment on an arm64 runner. It attests `oos-<version>.img` alone first, then packs
   `oos-<version>.oosupd` again from that image, with the build id and kernel of the package the image job made, the
   community key and `oos-update pack --release v<version> --attestation <SHA-256 of that bundle> --release-key ...`
   (the `oos-update` the image job built from the tag), and fails unless that build's `oos-update verify` names the
   release as checked. Then it attests every file as before, the new package among them. The image's bundle is
   attached as `oos-<version>.img.sigstore.json`, beside `oos-<version>.sigstore.json`. The install file `.GEL` keeps
   the package the image job made, without a statement; `gel-install` refuses a false statement like `install` does,
   and has no switch for releases only.
3. `tools/release-verify.py` holds a package with a statement to it: its `attestation` line has to be the SHA-256 of
   `oos-<version>.img.sigstore.json` beside it (or `--image-bundle`), its image the one its header names, and that
   bundle has to attest that image for the statement's tag, with the identity above. A statement made with a stolen
   key fails there: there is no such attestation, or it is of another image.
4. The update state keeps the release of a checked statement with the image (`current.release v0.3.0`); System >
   Update shows "Release v0.3.0 of dekajoule/oos" or "Not a checked release" under Recovery, and `oos-update status`
   a line `release`, and the release keys.

Not yet run: the first tag after this is the first release with a statement.

## Release candidates

A release is the tag `vX.Y.Z`; a release candidate of it is `vX.Y.Z-rc.N`, N from 1 (a SemVer pre-release,
[ADR 0119](adr/system/0119-a-release-candidate-is-a-prerelease-and-a-release-becomes-latest-only-on-purpose.md)).
`tools/release.py kind TAG` names the two. The first step of the release job, `tools/release.py tree TAG`, refuses
any other tag, and a tree that cannot be that release, before anything is signed. A candidate is built and attested
as a release, and drafted as a GitHub prerelease that is never latest. As in every release, its update package
`oos-<version>.oosupd` carries the release statement (`release v0.3.0-rc.1`); the USB install file `.GEL` keeps the
package the image job made, without one, and is checked on a computer (`SHA256SUMS`, `tools/release-verify.py`).

- The crates (`hal`, `dsp`, `ui`, `fpgad`) are at `X.Y.Z` for a final release. For a candidate they are at
  `X.Y.Z-rc.N` or at `X.Y.Z`, so the version pull request may come before the first candidate, and the final release
  may be tagged on the tree of its last one. The tag and the statement's `release` line say which candidate a package
  is; the scope shows the crates' version as it is (`OOS 0.3.0` or `OOS 0.3.0-rc.1`).
- `CHANGELOG.md` has no sections of candidates: `tools/changelog.py --release` takes only `X.Y.Z`. A candidate's notes
  (`tools/release.py notes TAG`) are the section `## X.Y.Z` when the version pull request has written it, with the
  changes still in `changelog.d/` added; without that section, the changes in `changelog.d/`. A candidate with no
  change in either is refused (a tag on the wrong commit). Before the final release, `tools/changelog.py --release
  X.Y.Z` adds those later changes to the section `## X.Y.Z` instead of writing a second one.

GitHub's latest release, which `/releases/latest`, the wiki and the image build in CI (the kernel base, also in the
weekly run) read, is never a draft or a prerelease: a candidate changes none of them. On the scope the update compares
builds, not tags (`build ... is older than the installed ...`): the final release, built after its candidates, goes
over them without a question, and a candidate after its final release is a downgrade (`--downgrade`, or the stick's
`oos-reinstall.txt`). The release a scope runs is shown, not compared.

After the job has drafted a release, the maintainer publishes it with `tools/release.py`, which only prints the
`gh release edit` it would run until `--execute` is given, and changes nothing while a check fails:

```sh
tools/release.py status v0.3.0-rc.1               # draft, prerelease, latest; SHA256SUMS, the sources, the notes
tools/release.py publish v0.3.0-rc.1 --execute    # a candidate: published as a prerelease, --latest=false
tools/release.py publish v0.3.0 --latest --execute   # a final release, latest; without --latest it is not
tools/release.py latest v0.2.3 --execute          # back to an older final release as latest
tools/release.py latest v0.3.0-rc.2 --execute     # a candidate as latest, on purpose: it stops being a prerelease
tools/release.py public v0.3.0                    # the .GEL downloaded without a login against SHA256SUMS
```

Every edit sets latest explicitly (`--latest` or `--latest=false`), so GitHub's own choice by date and version never
decides. `latest` on a candidate warns first that `/releases/latest`, the wiki's install pages and the kernel source of
CI then point to it. Before `publish`, the source files the release carries are added as before
(`tools/release-sources.sh check`), and the draft's line "Still to add before this draft is published" goes from
the notes. `publish` and `latest` check both again, and that `SHA256SUMS` lists every file with the SHA-256 GitHub
reports. A candidate made latest stays a normal release, also after the final one. Announce a release only after
`public` passed. `gh` acts with the maintainer's login, or as the App:
`tools/as-agent.sh tools/release.py publish ... --execute`.

Host-tested (`tools/tests/test_release_steps.py`, the order of builds in `hal/src/update/tests.rs`); no candidate has
been tagged yet.

## Use

Build (host): `boot/build-dev-image.sh` writes `boot/out/oos-dev.img` and, when the key exists,
`boot/out/oos-dev.oosupd`.

Install on a running OOS:

- browser: `http://<scope>:8080/update`, choose the file, Install; or
  `curl --data-binary @boot/out/oos-dev.oosupd http://<scope>:8080/update`
- shell: `oos-update install FILE` (dry run), then `oos-update install FILE --execute`. FILE is the package uploaded
  to /tmp (SCP or SFTP, for example `/tmp/oos-dev.oosupd`), or on a USB stick in the front port, which OOS mounts at
  `/mnt/usb` (for example `/mnt/usb/oos-dev.oosupd`).
- From 0.1.13 or older to a package larger than its kexec restart carries (0.1.14: 47 MB), the web page's install
  ends in a kernel panic, with nothing written (#327). There: `oos-update install FILE --no-kexec` (dry run, which
  names the direct write it would do), then `oos-update install FILE --no-kexec --execute`, a direct install without
  the safety net of the kexec start (below). A dry run without `--execute` never starts the kexec restart, with or
  without `--no-kexec` (`kexec_stage` returns before it)

The scope restarts into the new build by kexec, which installs itself (about a minute), then restarts by itself into
its trial start; System > Update shows the result. On the DHO924S the restart came about 45 s after the install
command and the trial start confirmed itself about 85 s after the restart's start-up: about two to two and a half
minutes in all. Leave the scope on until then: a power cycle before the confirmation leaves the trial start
unconfirmed, so stock starts next (in persist mode too: only a confirmed start arms OOS again), and the next OOS start
rolls the update back. With `update.warm_restart = off`, or when the restart fails, the install stops
instead: the screen says "The update is installed", that OOS storage is closed, and to switch the scope off and on;
power-cycle into its trial start. If it says the storage could not be closed, wait one minute before switching off. The install start runs the new build's own rcS, so an older build keeps its own rule: a downgrade to 0.3.0-rc.1
stops at a shell prompt and waits for the power cycle unless `update.warm_restart = on`. If the screen stays dark
after the restart, power-cycle: the previous build starts if the install did not finish. A package without
`trial kexec`, `--no-kexec` and `--new-dt` write the image directly: then power-cycle to start it on trial.

| command | |
|---|---|
| `oos-update status` | boot magic, recovery and slot (build, SHA-256, loader id), trial, mode, last event |
| `oos-update install FILE [--execute] [--downgrade] [--force] [--no-kexec \| --new-dt] [--any-build]` | see above; `--any-build`: also when only releases are taken ([release statement](#release-statement)) |
| `oos-update kexec-check FILE` | load and unload the package's kernel for a kexec start; nothing written |
| `oos-update rollback [--execute]` | slot -> recovery (checked against its SHA-256 first), arm OOS |
| `oos-update disarm` | early boot: restore stock selection without reading or changing update state; used by `oos-oneshot` after waiting up to ten seconds for the card node; on a card of our own (U-Boot), which has no stock system, it changes nothing and says so |
| `oos-update confirm` | end a trial by hand (after stopping oos-ui for development, `/tmp/oos-ui.off`) |
| `oos-update leave` | before another system takes over the card: the state forgets the installed build and the rollback image ([recovery check at start](#recovery-check-at-start)); nothing on the card changes, the boot selection and mode stay; refused while an update is on trial, under way by kexec or cut |
| `oos-update mode persist` / `oneshot` | persist: OOS arms itself again after each confirmed start, and is selected for the next power-on at once; oneshot: stock is selected at once. The GUI has this as System > Boot mode. A card of our own (U-Boot) has no mode: OOS starts at every power-on, `mode` says so and refuses a change, `status` shows `mode none` and what starts instead of a boot magic, and the GUI leaves out Boot mode, Start OOS again and Back to stock |
| `oos-update maskrom [--execute]` | restart into the boot ROM's USB download (see "Restart into the mask ROM" below); dry run without `--execute` |
| `oos-update verify FILE` | signature, release statement and image check, anywhere (`--keys` only here and for card-file tests) |
| `oos-update pack ...`, `keygen` | host side; `pack --release vX.Y.Z --attestation SHA256 --release-key FILE` adds the release statement |

Logs: `/tmp/oos-update.log` (start count, watcher), `/tmp/oos-update.job` (GUI / web job), state `/oos/update/state`.

## Trial rules (`oos_hal::update::judge`)

A process memory (RSS) exit restarts into STOP through a durable RUN latch. The update watcher keeps its existing
trial rules. See [process memory containment](memory.md).

- good: oos-ui has run 20 s without a restart and the start-up wrote `end` or `abort` (no acquisition hardware in the
  image: oos-ui alone); at 180 s also with a start-up still running, if oos-ui runs stable.
- bad: oos-ui restarted 3 times, or no oos-ui that ran 20 s stable by 180 s. The oos-ui process is followed by pid, so a
  forked child does not count as a restart.
- The trial is about the running image: the watcher only judges when `/etc/oos-build` equals the build on trial
  (`pack --build` must get the image's own build id, as build-dev-image.sh does), and applies its verdict only if the
  state still names the same image (an install from the web page during the watch stays on trial).
- Powering off before "confirmed" (about 20 s after the start-up) counts as an unconfirmed start: the next OOS start
  rolls back. System > Update shows "on trial" until then.
- `/tmp/oos-ui.off` (oos-ui stopped by hand): no verdict, the trial stays open.
- While a trial is pending, `oos-ui-loop` restarts oos-ui 2 s after every exit. It does not apply its slower restarts
  after repeated crashes ([exit ledger](memory.md#exit-ledger)), so the watcher sees the same restarts as before.
- rcS `oos-update boot`: a trial image that starts a second time without confirmation is rolled back at that start, with
  a notice on the panel first; a running image that is not the one on trial (recovery written by hand) drops the trial
  instead.
- All state changes take a lock (`/oos/update/state.lock`), so rcS, the watcher, the GUI job and a shell call never
  interleave.
- The boot card's SDR104 trial ([boot.md](boot.md#the-sdr104-trial-receipt), opt-in with `boot.card_bus = sdr104`,
  not yet verified on hardware) never mixes with an update: it starts only while no update is on trial, under way by
  kexec or staged, only with the image the state names in `recovery`, and an install is refused in its start
  (`oos.card=sdr104` on the command line). Its receipt (`/oos/update/cardmode`) is written under the same lock, and the
  watcher judges its start by the card's timing as well.
- Power off, restart and a rollback tap are refused while an update job runs. The panel's own power key cannot be refused.

Install keeps the image in `recovery` as the rollback image only when it is confirmed or was put there by hand
(`untracked-<sha>`); over an image still on trial the slot keeps the last good one. `--force` with the image already in
`recovery` does not overwrite the rollback image.

## Boot mode

Default stays **one-shot**: every OOS start puts `KRNL` back. `persist` makes OOS the normal system: after every
confirmed start the watcher sets `OOSK` again, checked and under the lock. An unconfirmed start leaves `KRNL`, so the
next power-on boots stock: a boot counter with one try, without an own U-Boot.

On an ordinary start, `oos-oneshot` selects stock first. If a kexec install wrote the complete recovery image and
stopped before it selected OOS, the next power-on starts stock. Starting OOS by hand reconciles the complete image
and counts its trial with stock still selected. The next unconfirmed OOS start rolls back. On the automatic path, a
hang leaves stock selected, one-shot mode leaves it selected after confirmation, and only a successful watcher verdict
in persist mode selects OOS for the trial image, through `arm_checked`. `oos-update arm` (`oos-boot-oos-again`) still
selects a trial image by hand. Host-tested only, not yet verified on hardware.

## Recovery check at start

More than an update writes `recovery`: the install from the stock system (`gel-install`, which runs where /oos is
not mounted and so cannot write the state), a card in a reader, another system. The state on /oos then still names
the build it saw last. An ordinary start (no kexec word on the command line) checks it in `oos-update boot`, after the
[reconciliation of a kexec install](#staged-handoff) and before the start is counted
(`oos_hal::update::reconcile::recovery`). Only the state is written, never the card or the boot selection.

- It does nothing while a kexec install or a staged candidate is pending (their reconciliation decides), while a
  trial is open (`boot_started` compares the running build with it and drops a trial whose image was replaced), or
  when the state tracks nothing.
- The state records the loader id of the image an install or a rollback wrote, with that image's SHA-256
  (`recovery-id`). When the header of `recovery` carries that id and the SHA-256 is still the installed build's, the
  header is all it reads. The id covers the kernel, the initramfs with its build stamp (`/etc/oos-build`) and the
  device tree: an installer that wrote the tracked build again finds it still tracked. A power-on that started this
  image also had the loader check the id against the image ([its check](boot.md#image-refusal)); a kexec start
  without an install word (the SDR104 card trial, a start from RAM) did not pass the loader, and then the header only
  says what `recovery` begins with: a body damaged since is found by the loader at the next power-on, which then
  starts stock.
  Bytes outside the id (the load addresses in the first 32 header bytes, the rest of the header page, the padding) are
  not compared; the state keeps the SHA-256 of the install, so a full `oos-update status` would then show the image
  as untracked. OOS's own installers write a build's image unchanged: the `.GEL` carries the same signed package
  (`boot/build-gel.py`).
- Otherwise it hashes `recovery` once: the installed build records its id for the next starts; the rollback image
  becomes the installed build (a rollback cut between its write and its state save, or a stick install that put the
  rollback image back; with a trial open, a stick install that restored the rollback image is not checked here:
  `boot_started` drops the trial and `recovery` stays untracked, also in `oos-update status`, which names `recovery`
  by the installed build only); anything else, or no valid image, drops the installed build: `recovery` is untracked,
  the last event says what was found (`oos-update status`, the log). The rollback image stays tracked, since a
  rollback checks the slot's SHA-256 before it writes.
- A rollback cut before it wrote `recovery` is reported and stays to be repeated (and open: `leave` refuses until
  then); one cut over another image keeps its entries, and then every start hashes `recovery` again until the rollback
  is repeated or another update runs.
- A state from before `recovery-id` existed is hashed at its first start; the same build written again with other
  bytes before that start is untracked.

With no state at all (a first install from the stock system), `recovery` is untracked and the mode is one-shot until
the first update over OOS: nothing here changes that. An untracked image has no build for the downgrade check, and an
install keeps it in the rollback slot as `untracked-<sha>`.

`oos-update leave` is for the way out: before another system that shares this card layout takes over, it drops the
installed build and the rollback image from the state, so that neither the downgrade check nor a rollback acts on
them when OOS starts again. It refuses while an update is on trial, under way by kexec or cut, changes nothing on the
card, and keeps the mode and the boot selection; the next power-on starts what is selected. It also gives up the
claim on the rollback slot that a cut staging leaves: data there without an image header is then refused by the next
install, as any data OOS did not write. A rollback repeated after a cut between its write and its state save
(`oos-update rollback --execute`, finding `recovery` already holding the rollback image) records the id and ends the
cut event.

Host-tested only, not yet verified on hardware. Learned from the behaviour of the fork's start-up reconciliation
(yottabytesolutions/oos, v0.2.2); there the same check also follows a device tree its installer changes.

## Restart into the mask ROM

`oos-update maskrom --execute` restarts the scope into the RK3399 boot ROM's USB download ("maskrom"), where a computer
on the rear USB device port starts an image from RAM (a development build, a recovery tool) without the card being
changed. It asks the kernel for the reboot mode `maskrom` (`reboot(2)` with `LINUX_REBOOT_CMD_RESTART2`,
`hal/src/update/restart.rs`): the kernel's reboot-mode driver writes the mode's number from the device tree into the
register the boot chain reads after the reset. The kernel takes a name it does not know as an ordinary restart, so the
command refuses unless the running kernel lists `maskrom` in `/sys/class/reboot-mode/*/reboot_modes`; OOS's own kernel
and device trees name no such mode, so it is for kernels that do (a mainline kernel whose board device tree has
`mode-maskrom`). It refuses as well while the start-up watcher still judges this start (at most 180 s after it: stopping
oos-ui would count as a failed start). Before the restart it waits for the update lock when `/oos` is mounted (no
install, rollback or confirmation writes the card into it), stops oos-ui with rcS's loop and closes `/oos`
(`oos-data-close close`). A close that fails stops it there, without a restart, and a restart the kernel refuses; both
reopen `/oos` the way a failed kexec start does (`oos-data-close reopen`, else a remount, either removing the closing
marks so that oos-usb mounts sticks again), except after an unclean close (a stick only detached), where `/oos` and the
marks stay as they are until the next start, which reports the close, and the command says so. Either way oos-ui comes
back as it ran before (rcS's loop again only if it ran, an oos-ui kept off by hand stays off) and this build keeps
running. Whether the ROM's download is reached depends on the first stage on the card: the boot ROM does not read the
register itself, a first stage that takes the request returns to the ROM. A power cycle leaves the download. Not yet
verified on hardware: nothing of this has run on a unit; there is no entry in the GUI.

## Not covered

- Rolling forward after a rollback: the failed image is not kept; install the package again.
- Updating the stock loader, `trust`, the FPGA flash or the partition table: never part of an update.
- A power cut during the slot write before `recovery` is written leaves the old image in `recovery`: harmless, run
  the install again.
- The downgrade check only knows the state's `current`: with no state, an untracked image (also one the
  [start found](#recovery-check-at-start) written outside an update) or after a rollback, any signed build can be
  installed from the LAN without authentication. It still runs on trial.
- **`--new-dt` has no safety net**, and neither has a direct install (`--no-kexec`, packages without `trial kexec`, the
  USB stick): a kernel that panics, hangs or cannot reach the SD card before rcS starts again with OOS selected on
  every power-on, and the card has to come out. Test such a change on a card you can take out first.
- The watcher judges a start by oos-ui staying up and the start-up checklist finishing. A build that runs but measures
  wrongly is confirmed and becomes the rollback image at the next install.
- A full `/oos` stops the trial bookkeeping: an update then neither confirms nor rolls back. The next power-on in one-shot
  mode starts stock.
- Recovery when OOS itself cannot be reached (no screen, no network): a decision table from what is visible without OOS
  to the route, what it needs and what confirms it, in
  [wiki/Updates-and-Going-Back.md](../wiki/Updates-and-Going-Back.md#when-oos-cannot-be-reached).

Selecting OOS by hand (`oos-boot-oos-again`, `oos-update arm`, on the screen System > Start OOS again: two taps
within 5 s, the job's output in a dialog) checks that `recovery` holds an image the loader takes and
that no install or rollback runs; after a cut job the next start stays stock. `oos-update confirm` ends a trial only when
the image on trial is the one running. Images whose load addresses or sizes are outside what the loader handles
(docs/boot.md) are refused at install.

## Web upload limits (ui/remote/src/http.rs)

At most 8 connections; bodies up to 70 MiB only for `POST /update` (128 MiB for `POST /waveform`, 1 MiB elsewhere),
an announced larger `Content-Length` gets 413 at once; 10 s idle and 120 s per request. A body over 1 MiB is taken one
at a time: while one is being read, the next gets 503 when its head is in. `POST /update` and `/mcp` from outside
`net.allow` get 403 when the head is in, before the body is read. A `POST /waveform` is parsed on a thread of its own
and put into its slot by the frame loop, which answers then; while one is parsed, another gets 503. The page runs
`oos-update status --quick` (headers only, no hashing of 2 x 31 MB).

## To check on the unit

1. Install `boot/out/oos-dev.img` once by hand (it brings `oos-update`), power-cycle.
2. `oos-update status`: layout ok, recovery untracked, slot empty, trusted key listed.
3. Build again, install the `.oosupd` from the web page, power-cycle: trial, then "confirmed" in
   `/tmp/oos-update.log` after ~20 s past the start-up.
4. Rollback test: `oos-update rollback --execute`, power-cycle, check the build in About.
5. Time of `install` (two 31 MB writes plus read-back on the SD card) and of the upload over 100 Mbit.
6. [Recovery check at start](#recovery-check-at-start): after a confirmed update, two more power-cycles add no
   `update state:` line to `/tmp/oos-update.log` and keep `recovery-id` in `/oos/update/state` (no hashing). From the
   stock system, `gel-install` another build with `--reinstall`; the next OOS start logs `update state: recovery no
   longer holds build ...: untracked`, `oos-update status` shows recovery untracked and the rollback image kept. With
   the same build, nothing is logged and the build stays tracked. `oos-update leave` on a confirmed build, then
   `oos-update status`: both images untracked, boot magic and mode unchanged.

## Progress output

Closing the command's stdout reader does not interrupt an install, rollback, boot selection or cleanup.
After the first output error the updater drops further stdout; errors other than a broken pipe are reported
once on stderr, also without panicking if that reader has closed. The exit status remains the command's result.
This protects reporting only. Storage failures still follow the existing update error and rollback paths.
This behaviour is host-tested with closed sockets and injected partial writes, not yet verified on hardware.

## Kexec payload and watchdog margin

Both loaders count the kernel file, complete initrd and supplied DTB before loading and refuse an arithmetic
overflow; the install report names the component sizes. Against the ceiling of **90 MiB (94,371,840 bytes)**: the
staged handoff (below) is refused above it, the whole-package handoff only reports a warning. A full image's package
makes about 94 MB that way today (v0.2.3: 47,010,137 bytes), so the warning covers every install that carries the
whole package: from a running build without the staged handoff, to an image without `etc/oos-staged-keys` (every
downgrade to a build before it), and with a signing key the new image does not trust yet. Refusing those would
refuse installs that work. The ceiling bounds relocation work; it does not prove a deadline on every build.
`hal/src/update/kexec/budget.rs` tests the boundary and the evidence equation.

Measured in a contributor's fork on a DHO924S (2026-11-24, reported there, not verified here) with a supervised
watchdog, without a UART: payload 89.1 MB, jump to first kernel message at most 7.7 s, watchdog userspace open another
5.13 s later, hardware period 21.5 s. That fork had loaded with purgatory's digest skipped since 2026-11-15
([below](#purgatory-digest)), so the measurement is inferred to be of such a load: its text does not name the option.
The invariant is `last ping age + jump to first message + first message to takeover + 5 s <= watchdog period`.
Allowing a 1 s last-ping age gives `1 + 7.7 + 5.13 + 5 = 18.83 s <= 21.5 s`, leaving 7.67 s before expiry.
The 90 MiB ceiling is a growth guard just above that 89.1 MB, not a validated maximum.
The kicker's own period does not fit: a last ping 5 s old gives `5 + 7.7 + 5.13 + 5 = 22.83 s`; the largest age that
keeps the margin is 3.67 s. So a kexec start pings the watchdog itself, as its last step before the jump: after the
jump's own sync, right before `reboot(KEXEC)` (`kexec::jump` in `hal/src/update/kexec.rs`).

The handoff (`hal/src/update/kexec/watchdog.rs`), only while the kicker `oos-watchdog` runs (`boot.watchdog = on`,
[boot.md](boot.md#watchdog-and-panic-restart)); without it a kexec start does what it did before:

1. Once the new kernel is loaded and before anything is stopped, `oos-update` sends the kicker SIGUSR1 and waits up
   to 3 s for `/tmp/oos-watchdog.paused`: the kicker closed the device without the magic close, so the counter runs
   on. Then it opens `/dev/watchdog` and pings it. A kicker that does not answer, a device that does not open, or a
   first ping that fails refuses the start with nothing stopped, and the kicker is told to go on (SIGUSR2).
2. Nothing pings the device in the background while `oos-update` holds it: it pings only at these checkpoints, and
   the steps between them have these limits:

   | Ping | After | Time since the ping before |
   |---|---|---|
   | 1 | the device was opened (step 1) | |
   | 2 | the watcher, oos-ui and its loop, the network links and the display stopped | oos-ui: TERM, then KILL, at most 5 s; the rest has no time limit of its own |
   | 3 | `oos-board kexec-quiesce` (the FPGA link down) and the jump marker of the [kexec evidence](#kexec-evidence) (two fsyncs) | no time limit of its own |
   | 4 | `oos-data-close close` and the jump's own sync; right before `reboot(KEXEC)`, nothing in between | at most 7 s (stick 1 s, sync 3 s, remount 3 s), then the jump's sync, which has no limit of its own and after the close finds nothing to write |

   The longest gap with a time limit is the 7 s of the close, well below the kicker's 30 s timeout (`-T 30`), which
   the device keeps: the kernel pings the hardware's shorter period on its own, up to 30 s after the last ping
   (reported, not yet verified on hardware here: [boot.md](boot.md#watchdog-and-panic-restart);
   `hal/tests/data_close.rs` keeps the order and the close's limits). A step that hangs longer than 30 s between
   two checkpoints lets the watchdog expire and reset the scope; that is the intended safety net, not a keepalive
   that is missing. A ping that fails at checkpoint 2 or 3 ends the start there, like a jump that returned: nothing
   after it runs, nothing is installed; with the FPGA link still up what was stopped comes back, with it down the
   scope restarts warm (`kexec::watchdog::run`, its unit tests).
3. When the start returns, a checkpoint ping fails, or the FPGA link cannot be stopped, it closes the device without
   the magic close and sends SIGUSR2; the kicker takes the device again at once, also out of a backoff sleep (after
   60 s by itself, should the signal not come, and then it retries a failed open every second while `oos-update` may
   still hold the device).
   The signal goes only to the kicker that gave the device away: its pid must still name `oos-watchdog` with the
   start time recorded at the hand-over (`/proc/<pid>/stat` field 22), else nothing is signalled. Should `oos-update`
   die while it holds the device, the device is closed without the magic close and nothing pings it: the watchdog
   resets the scope 30 s after the last ping, before the kicker's own 60 s are up.

Whether the hardware watchdog runs under OOS without the key is not verified yet. What the build shows: the kernel has
the DesignWare watchdog driver with `CONFIG_DW_WATCHDOG=y`, `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y` and
`CONFIG_WATCHDOG_OPEN_TIMEOUT=0` (`kernel/config`), so a watchdog found running at start-up is pinged by the kernel
for as long as nothing opens it. Without the key nothing in `rootfs/` opens `/dev/watchdog`, so the "watchdog
userspace open" step of the measurement above does not exist; a running watchdog is taken over by the next kernel's
driver. With `boot.watchdog = on` userspace does open it: the kicker on an ordinary start, and `oos-update` from the
hand-over to the jump of a kexec start (above). The kexec install start does not start the kicker
([boot.md](boot.md#watchdog-and-panic-restart)), so there too the next kernel's driver pings the counter it finds
running until the install restarts the scope. Whether the loader starts the watchdog is read on a unit from
`/sys/class/watchdog/watchdog0/state` and `timeout`. Reading on a DHO804 running OOS build 20261130-073252
(kernel 6.12.115), reported on 2026-11-30, from sysfs: `identity` Synopsys DesignWare Watchdog, `state` inactive,
`timeout` 30, `min_timeout` 1, `max_timeout` 0, `timeleft` 0, `bootstatus` 0, `nowayout` 0. The kernel log has
`dw_wdt ff848000.watchdog: No valid TOPs array specified`: the device tree gives no timeout table, so the driver
uses its default one and reports `max_timeout` 0. The loader does not leave the watchdog running on this unit, so
nothing is taken over at a kexec start here. The exact reading time is unverified: the source note records no
time zone and its time conflicts with the commit time.

Not yet verified on hardware here: watchdog continuity, last-ping age and takeover timing across either loader.
Before release, measure both same-tree and changed-tree starts, including shutdown, purgatory and segment padding.
Kernel, initramfs, DTB, CPU clock or shutdown changes require checking the 5 s margin again even below the ceiling.
Do not raise the ceiling without that evidence. A watchdog reset requires recording its payload and lowering the
ceiling below the failed size. `--no-kexec` skips the protective trial and is not an equivalent fallback.

### Purgatory digest

Every load through kexec-tools passes `-i` (`--no-checks`, `kexec::tool_args` in `hal/src/update/kexec.rs`): the kexec
start of an update and the start of the boot card's SDR104 trial (`oos-update card`,
[boot.md](boot.md#the-sdr104-trial-receipt)), which loads the running build from `recovery`. Without it, kexec-tools
computes a SHA-256 over every segment at load time and its purgatory, the small program that runs between the jump and
the new kernel, hashes them all again and loops forever on a mismatch; with `-i` it starts the kernel without that check
(kexec-tools 2.0.32, the version `rootfs/deps.lock` pins: its manual names `-i` "no memory integrity checks", and its
source skips the digest in purgatory; read from the source, not observed on a unit here). Purgatory runs with the MMU
and the data cache off, so the hash of a payload near the ceiling is slow. The owner of a contributor's fork (published
as release v0.2.2 on 2026-11-25) reported from 2026-11-15: four changed-tree kexec starts with the digest, at a payload
of about 85 MB and with the watchdog running, were reset by the watchdog about 26 s after the jump, and the previous
build came back; the same kernel with one harmless tree difference started with `-i`, and the fork has passed `-i` on
every such load since. Reported by that fork, not verified here; how long the digest takes was not measured.

The loads also pass `-d`, which makes kexec-tools print what it does; that output is kept, see [Kexec
evidence](#kexec-evidence).

What the digest would add is little: the package's signature and image hash are checked before the load, the kernel
copies the segments into its own memory, and the started build of an update checks the signature again before it writes
`recovery` (the whole package, or the header and the image it reads back from the rollback slot). The SDR104 trial has
no such check after the jump: it loads the running build after checking the SHA-256 of `recovery` against the update
state (`cardmode::running_image`), and that is all. A segment damaged between the load and the jump is no longer caught
before the new kernel runs: such a start fails or hangs, or the receiver refuses the package; a kernel that does run may
still mount /oos, and a staged handoff has written the rollback slot before the jump. `recovery` and the boot selection
are untouched then, so a power-cycle (or the watchdog, when it runs) brings the running build back, as after any hang (a
failed SDR104 trial: its receipt, [boot.md](boot.md#the-sdr104-trial-receipt)). The devices that write to memory on
their own are stopped before the jump so that nothing damages them (step 3 of [Trial start by
kexec](#trial-start-by-kexec)). The `kexec_file_load` path of a build without kexec-tools is not changed.

### Kexec evidence

A start that the watchdog resets, or that hangs between the jump and rcS, leaves no console to read. So the kexec start
of an update keeps a small note on /oos for the next start (`hal/src/update/kexec/evidence.rs`; the idea is from the
contributor's fork that kept such markers, the code is our own). `oos-update` writes it in four places:

1. `begin`, once the package is checked and before the load: a new file `kexec-evidence.0`, with the build, the payload
   (kernel, initrd and tree bytes) and the time. The older files move on (`.0` to `.1` to `.2`), the oldest goes.
2. The load: the flags kexec-tools got (`-c -i -d` and `--mem-min`, not the paths and not the kernel command line), its
   exit status and the tail of its output (`-d` makes it say what it does), then `load=ok` or `load=failed: ...`. The
   lines of the output that carry the kernel command line (`command_line:`) or the paths of the loaded files (`dtb:`,
   `initrd:`) are not kept: the command line can identify a scope, and people post these files.
3. The jump marker, at the end of the board step (after the FPGA link is down), while /oos is still writable (it is
   read only from the close on): the time, and the state of the watchdog handoff: `handed over` (the kicker paused,
   `oos-update` pings), `kicker running, not handed over`, or `no kicker running`. The checkpoint ping 3, the close,
   the last ping, the sync and the jump come after it, so the marker says "the start got this far", not "the jump
   happened", and the close keeps its 7 s between the last two pings. The marker's own two fsyncs have no time limit,
   like the teardown before them: they count in the time before ping 3, which has no limit of its own either.
4. The line `arrived`, added by the started build in `oos-update boot` once its kernel reached rcS and found /oos
   (only a build with this record writes it).

A time is `unix=<s> up=<s since the kernel started> boot=<first 8 characters of the boot id>`; the scope has no battery
clock, so `unix` can be 1970 and `up` and `boot` are what to read. `oos-update status` prints one line, `last kexec`,
from the newest file, and System > Update a short form of it:

| The file has | Read in | It says |
|---|---|---|
| `load=failed` | any | the load failed, nothing started |
| no `jump` | any | loaded, the start ended before the jump; this build kept running |
| `jump` and `arrived` | any | the new kernel reached rcS |
| `jump`, no `arrived` | the boot that wrote it | the jump did not happen (or returned) |
| `jump`, no `arrived` | a later boot | nothing was heard after the jump: a reset or hang, or a restart after a failed jump, or a build that does not write `arrived` |

The note is bounded and never in the way. It is three files of at most 16 KiB, 48 KiB of files (the header cut to 24
lines of 160 characters, the tool's output to what is left, from its end), each replaced in one step (temporary file,
fsync, rename): with the one temporary file being written, 64 KiB are on the partition at most, and a cut in power
leaves the old file or the new one. A reader (`oos-update status`, System > Update) takes only a regular file, never a
link, and no more than twice the size of a file. Nothing is written when the update state is on /oos and /oos is not the mounted data partition (that
directory is the initramfs' memory), and no directory is made for it. A write that fails is told on the console and
nothing else: it does not refuse the start, does not stop the jump, and nothing is retried or waited for. It is a few
small writes before the checkpoint ping 3, so the close keeps its 7 s limit.
The SDR104 trial's start is not recorded. Known limit: the line `arrived` goes into the newest file that has a jump
marker and no `arrived` yet; when a build without this record sits between the start that wrote the marker and the next
build with it, that next build answers the older start's file.

How this is known: the format, the bound, the rotation, the refusal without /oos and the failed write are host-tested
(`hal/src/update/kexec/evidence.rs`, the order of marker and close in `hal/tests/data_close.rs`). `-d` only
prints: in kexec-tools 2.0.32 (the version `rootfs/deps.lock` pins) it sets `kexec_debug`, which makes the tool print its
steps, and `KEXEC_FILE_DEBUG` only for the `kexec_file_load` syscall, which these loads (`-c`, `kexec_load`) do not use;
read from the source, not observed on a unit. Not verified on hardware: what the output contains, and that the marker and
the `arrived` line are written in a real kexec start and a real reset.

## Staged handoff

Host-tested only, not yet verified on hardware. A new image publishes its receiver's built-in keys in
`etc/oos-staged-keys` (`oos-update staged-keys` during the image build; release images are built the same way, by
`boot/build-dev-image.sh` in `.github/workflows/image.yml`). The packer advertises `handoff slot-v1` and
`staged-key <public key>` in the signed header only when that image trusts the signing key. Older images, and a
key transition the receiver cannot verify independently, keep the legacy package handoff (with the warning above
the payload ceiling).
A newer packer alone cannot opt an older image into staging. An already installed older sender still carries the
whole package for its first update to this receiver; that bridge path also needs its own unit timing measurement.

For capable images, step 3 stages the fully verified signed image in the existing rollback slot and reads it back.
Recovery and boot selection stay intact. Any older rollback image is displaced, so staging requires a different,
valid image in recovery that is confirmed or hand-installed, and no trial pending; otherwise the whole package rides
along instead, as for an older image.
The ramdisk carries only `/oos-kexec.hdr`, the key and the image's tree section. The command line adds `,staged`.
Kernel and ramdisk cross the jump once. A separate DTB supplied to kexec-tools is also counted.

In step 4, the staged receiver bounds the header and image size, checks the signature with its own built-in keys,
checks the target and running build, then hashes and validates the image read from the slot. It does not import the
carried key. It buffers that verified candidate and uses the ordinary install transaction: save recovery as rollback,
write recovery, read back, record trial zero and arm OOS. The next card start begins the first trial: a warm
restart by default, or a power-cycle with `update.warm_restart = off`.

The state retains `kexec-payload` for diagnosis and records `staged` separately from `previous`. Slot ownership is
saved before the first stage write; a cut write can be retried even if its image header is torn. A failed stage or
load never promotes the candidate to rollback. After an interrupted completion, an ordinary start checks actual
recovery bytes before counting the trial: a complete image keeps its trial or confirmation and the selection as
`oos-oneshot` left it ([boot mode](#boot-mode)). For an incomplete write, if an ordinary OOS start reaches
reconciliation, rollback verifies the previous image, selects stock before rewriting recovery, and can select OOS
after verified read-back. If recovery already holds the previous image, rollback leaves the selection alone.
A failed reconciliation is retried on the next ordinary start, even if the
trial was counted or confirmed in between; an installed build is not reported as a missed install. Host-tested only,
not yet verified on hardware. A recovery cut in the middle of its write cannot start OOS, so the loader starts stock
(`KRNL` was set before the write) and nothing here runs. A cut while saving rollback leaves recovery untouched. Stock
remains bootable throughout.
See [ADR 0094](adr/system/0094-stage-kexec-candidates-in-the-rollback-slot.md).

The staging transaction retains its update lock through kernel loading and the kexec start. Its descriptor is
read-only, so taking the data partition read-only does not release exclusion. A competing update cannot replace the
slot or handoff state during this interval. This lock lifetime is host-tested, not yet verified on hardware.

`kexec-check` holds the update lock and reads the card state to select the same staged or whole-package handoff as
an install. A pending trial, absent valid recovery or identical recovery image selects the whole package. It
applies the same payload ceiling before loading: staged payloads above 90 MiB are refused, while whole-package
payloads above it produce a warning. It loads and unloads that payload without writing an image; a later state
change can still change install eligibility. Full `status` identifies a staged candidate by its hash; `status --quick`
reports only a size match and labels it as a staged candidate rather than a rollback image.

Preserving the running device tree is best-effort at startup. An unavailable card reports the failure and leaves
reconciliation and trial-start counting active; it cannot end startup before those operations.

### Startup setup stability

See [automatic startup setup storage](architecture.md#automatic-startup-setup-storage) for the stability window,
worker lifetime and shutdown ordering. This policy is host-tested, not yet verified on hardware.
