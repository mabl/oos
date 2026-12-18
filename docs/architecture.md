# OOS architecture

How the pieces of OOS fit together: from the SD card over the kernel to the Rust crates and the GUI. The register-level
details are in `protocols/`.

The diagrams follow the C4 levels: the scope and who uses it, the programs of the image, the parts inside the
programs, and the layers inside `oos-ui`. They are drawn from the code; the files are named under each.

## The scope and who uses it

```mermaid
flowchart LR
    user["Person at the scope<br/>touch screen, keys, knobs"]
    pc["Computer on the network<br/>browser, scripts, VISA, SSH"]
    subgraph scope["Oscilloscope DHO800 / DHO900"]
        oos["OOS<br/>Linux kernel, initramfs, Rust programs"]
        fpga["FPGA with ADC and front ends<br/>its image stays as it is"]
        mcu["Front-panel MCU"]
        stock["Stock system and its data<br/>on the same card, still bootable"]
    end
    user -- "touch, keys, knobs" --> oos
    oos -- "screen, LEDs, beeper" --> user
    pc -- "web remote, SCPI, VXI-11, SSH" --> oos
    oos -- "register writes, sample stream over PCIe" --> fpga
    oos -- "frames over a UART" --> mcu
    oos -- "reads the factory calibration, writes nothing" --> stock
```

Drawn from: [boot.md](boot.md), [network.md](network.md), ADR 0009 and ADR 0011, `ui/src/main.rs`.

What a computer may build on is the remote interface: the SCPI commands, the HTTP routes and the MCP tools, each
marked stable or experimental in its reference and versioned as a whole
([ADR 0055](adr/code/0055-the-remote-interface-is-stable-and-versioned.md)). Add-ons use the same interface from a
process of their own on the scope, not code inside `oos-ui`
([ADR 0056](adr/code/0056-add-ons-run-outside-the-core-and-use-a-stable-extension-interface.md)); both are accepted.

## The programs of the image

```mermaid
flowchart TB
    subgraph img["OOS image: kernel 6.12 and initramfs, in the recovery partition"]
        rcs["Start-up scripts<br/>/etc/rcS, oos-board, oos-oneshot"]
        ui["oos-ui<br/>screen, acquisition, analysis, remote control"]
        gpu["oos-gpu<br/>puts the picture together on the GPU, optional"]
        fpgad["oos-fpgad<br/>cold boot of the FPGA, service commands"]
        update["oos-update<br/>checked card writes, signed candidate, kexec handoff, trial and rollback"]
        net["Network programs<br/>udhcpc, wpa_supplicant, nftables, Dropbear"]
        bt["Bluetooth<br/>oos-bt, dbus-daemon, bluetoothd"]
        kernel["Linux kernel<br/>PCIe and XDMA, DRM, GPIO, UART, input"]
    end
    data[("/oos<br/>settings, calibration by OOS, update state")]
    rigol[("Stock data partition<br/>factory calibration, read only")]
    hw["FPGA, front ends, ADC, panel MCU, display, touch"]
    rcs -- "starts" --> ui
    rcs -- "cold-boot --execute" --> fpgad
    rcs -- "oos-oneshot: disarm before update state" --> update
    rcs -- "finish install, reconcile, count trial" --> update
    update -- "state and slot ownership" --> data
    rcs -- "starts" --> net
    rcs -- "starts" --> bt
    bt -- "pairings" --> data
    ui -- "layers and trace maps: shared memory, a Unix socket" --> gpu
    ui -- "device files" --> kernel
    fpgad -- "device files" --> kernel
    update -- "buffered SD block device" --> kernel
    gpu -- "scan-out buffers" --> kernel
    kernel -- "PCIe, GPIO, UART, DRM" --> hw
    ui -- "reads and writes" --> data
    ui -- "reads" --> rigol
```

Drawn from: `rootfs/initramfs/etc/rcS`, `rootfs/initramfs/bin/`, `ui/src/main.rs`, `ui/src/gpu.rs`, `fpgad/src/main.rs`,
`fpgad/src/bin/oos-update.rs`, `hal/src/update/`, `hal/src/dho/calfile.rs`, [boot.md](boot.md).

## Boot and system

```
SD card (stock layout, boot.md)
 ├─ boot       stock Android kernel; magic "KRNL" -> stock boots, "OOSK" -> the loader falls back to recovery
 ├─ recovery   OOS image (kernel 6.12 + DTB + initramfs), built by boot/build-dev-image.sh
 ├─ backup     copy of the stock boot image (fallback), rollback slot, /oos data partition (update.md)
 └─ rigol      stock data incl. /rigol/data/cal_*.hex; OOS mounts it read only (oos-mount-rigol)

initramfs /etc/rcS:  oos-oneshot (KRNL back, next power-on = stock) + start count ->
                     with boot.watchdog = on: panic restart + oos-watchdog (kicker) -> oos-board early (FPGA BOOT command) ->
                     network in the background -> SSH (when on: password or key) -> oos-board drivers (touch edt-ft5x06, beeper pwm-gpio) ->
                     oos-ui under its supervisor oos-ui-loop (start-up screen) -> in the background oos-mount-stock (read only) +
                     oos-board bring-up (oos-fpgad cold-boot --execute --power-on) (order and status: boot.md)
FPGA:                cold boot by OOS (default); the warm hand-over from the stock system still works
```

`oos-oneshot` waits for the card node and calls `oos-update disarm` through the shared checked writer, without
reading update state. If that command fails or is missing, its independent shell fallback checks the controller
and PARM layout and restores stock selection (see [boot selection](boot.md#how-the-stock-loader-chooses)).
Data mounting waits for its partition node. Both waits are bounded to ten seconds
([boot.md](boot.md#oos-start-up-after-the-kernel-rcs)).

Kernel: a 6.12 GPL kernel rebuilt in Docker (`kernel/`; sources and licences in `kernel/README.md`), with the DHO900 DTS (fan hog, pwm-gpio beeper,
AFE/PLL GPIO line names). PCIe host and XDMA are modules, loaded only when the FPGA is up.

## Rust crates

```mermaid
flowchart TB
    subgraph uiP["oos-ui (ui/)"]
        remote["Remote control<br/>SCPI interpreter, its socket, web remote"]
        mainloop["Main loop<br/>events, analysis, render"]
        mods["Modules<br/>protocols, measurements, analysers"]
        draw["Renderer<br/>gfx, font, drm, GPU helper"]
        board["board::Board<br/>the one door to the hardware"]
        acq["Acquisition thread<br/>board/dho/hw.rs"]
    end
    subgraph remP["oos-remote (ui/remote/), a crate of the workspace ui/"]
        transports["Transports<br/>VXI-11, HiSLIP, the web server, LXI and DNS-SD announcement"]
    end
    subgraph stoP["oos-store (ui/store/), a crate of the workspace ui/"]
        files["Setup and waveform files<br/>setups, OOS's waveform files, other instruments' files, file names"]
    end
    subgraph modP["oos-model (ui/model/), a crate of the workspace ui/"]
        modelc["Model and settings table<br/>what the user has set, its ladders and number formats, one row per setting"]
    end
    subgraph sysP["oos-system (ui/system/), a crate of the workspace ui/"]
        sys["System services<br/>mDNS, SNTP, SSH, USBTMC, net.allow, reply budget, clock, system.conf, thread placement"]
    end
    subgraph fpgadP["oos-fpgad (fpgad/)"]
        cli["Command line<br/>plan, run, cold-boot, status"]
    end
    dsp["oos-dsp (dsp/)<br/>signal processing on slices of f32 and of codes, no hardware"]
    hal["oos-hal (hal/)<br/>register sequences as step lists, buses, cold boot"]
    dev["Device files<br/>xdma0_bypass, xdma0_c2h_0, gpiochipN, ttyS0, sysfs"]
    remote -- "commands, read without waiting" --> mainloop
    remote -- "sockets, net.allow" --> sys
    transports -- "program messages, ADR 0022" --> remote
    transports -- "sockets, mDNS, net.allow" --> sys
    mainloop -- "switches, settings" --> sys
    mainloop -- "reads and changes" --> modelc
    mainloop -- "saves and recalls, through Registries and Samples" --> files
    files -- "writes and reads" --> modelc
    modelc -- "what a decoder is, trigger types" --> dsp
    modelc -- "the unit's limits" --> hal
    mods -- "menu rows, tiles, pages, through traits" --> mainloop
    mainloop -- "picture" --> draw
    mainloop -- "settings" --> board
    board -- "what to apply" --> acq
    acq -- "frames in volts" --> mainloop
    mainloop -- "samples" --> dsp
    mods -- "decoding, measuring" --> dsp
    acq -- "plans and runs step lists" --> hal
    cli -- "plans and runs step lists" --> hal
    hal -- "Bus trait, GPIO lines, sysfs" --> dev
```

Drawn from: `ui/src/main.rs`, `ui/system/src/lib.rs`, `ui/remote/src/lib.rs`, `ui/model/src/lib.rs`, `ui/store/src/lib.rs`,
`ui/src/store.rs`, `ui/src/board/mod.rs`, `ui/src/board/dho/hw.rs`, `ui/src/protocols/mod.rs`,
`ui/src/measures/mod.rs`, `fpgad/src/main.rs`, `hal/src/dho/`. `oos-ui` also offers the control FIFO
`/tmp/oos-ui.ctl`, and takes its signal from one of four sources: Demo, Replay, Live or Hw (below).

Rule for all crates: no vendor code is in the tree. Dependencies of the four crates: `libc`, and for the update's
signature check and inflate the crates of `tools/crates.txt` (ADR 0013, ADR 0105, [fork/deps.md](fork/deps.md)).
`ui/` is a Cargo workspace: a layer of `oos-ui` that names nothing above it leaves it as a crate of its own below
`ui/`, with one lock file and one target folder for all of them
([ADR 0064](adr/code/0064-a-layer-of-oos-ui-without-crossings-becomes-a-crate-of-its-own.md)). The first is
`oos-system` (`ui/system/`): the system services, on `libc` and `oos-hal`; the second `oos-remote`
(`ui/remote/`): VXI-11, HiSLIP, the web server and their announcement, generic over the program they hand to the
interpreter (`oos_remote::Program`, which `scpi::Program` implements) and, for the web server, over what the screen
answers (`oos_remote::http::Site`, which `site::Ctx` implements; the live picture stays in `oos-ui`, `shots.rs`); the
third `oos-model` (`ui/model/`): the model and the settings table, on `oos-hal` and `oos-dsp`. What the layers above
add to the model's types are traits of theirs (`platform::Platform`, `protocols::Decoder`, `protocols::Module`). The
fourth is `oos-store` (`ui/store/`): the setup and waveform files, on `oos-model`, `oos-dsp` and `libc`. What its
readers ask of `oos-ui` they take as an argument: the registries of the measurements and the decoders
(`oos_store::Registries`) and the record of the screen (`oos_store::Samples`), which `ui/src/store/modules.rs` passes
in. `oos-ui` brings their modules into its crate root (`main.rs`; the store through its module `store`,
`ui/src/store.rs`), so they are named `crate::sysconf`, `crate::model` and `crate::store` there as before, and the
compiler refuses a path from these crates back into `oos-ui`.

### oos-hal: hardware layer

Pure functions build lists of `(offset, value)` writes and update software shadows of write-only registers, so the
host tests check them against fixtures from the Python models (`tools/*model.py`) and the device logs. Applying a list
is a separate step through `dho::bus::Bus` (`Bar1` on the unit, `Recorder` in tests).

The crate root holds what does not depend on the board: `model`, `update`, `wlan`, `dbus`, `bluez`, `bootstatus`,
`vendorkeys`. Everything of the DHO800/DHO900 board is in `oos_hal::dho` (`hal/src/dho/`); a port to another board
family adds a module next to it ([porting.md](porting.md)).

| Module (in `dho` unless noted) | Role |
|---|---|
| `bus`, `gpio` | BAR1 access (mmap of /dev/xdma0_bypass), GPIO character device by DT line name |
| `scu`, `spu`, `hz`, `acq`, `tpu`, `wpu` | FPGA blocks: run/stop/arm/read-out, sample rate, time base, acquisition configuration, trigger unit (12 types), read-path gain |
| `afe`, `adc` | RT1642 front ends (bit-banged SPI, efuse trim, V/div, offset, bandwidth), ADC modes and calibration |
| `seq` | settings -> complete step list (ADC mode, AFE, trigger, acquire, arm, read-out) with a persistent shadow state; execution and channel de-interleaving |
| `boot` | cold boot steps 1-21 (FPGA boot command, PLL, AFE, ADC, SPU/SCU, checks, calibrations) against a `Hw` bundle, plus a unit model for dry runs |
| `panel` | front-panel MCU frames: LEDs, power commands |
| `board` | XADC (FPGA temperature, VCCINT), thermal zones, over-temperature guard, beeper |
| `afg` | built-in generator (`protocols/afg.md`) |
| `clock` | ADC clock domain (`models.md`) |
| `model` (root) | model identity, capabilities and limits (`models.md`) |
| `update` (root) | signed updates with rollback (`update.md`) |
| `wlan` (root) | control socket of wpa_supplicant, its answers, key derivation (`wlan.md`) |
| `dbus` (root) | a D-Bus client of its own: the wire format, SASL EXTERNAL, calls and the calls that come in |
| `bluez` (root) | bluetoothd's objects and calls for mice and keyboards, the pairing agent |

### oos-dsp: signal processing

Platform independent, no hardware. Software trigger for all 12 types, 35 measurements, math and FFT, the protocol
decoders as modules (`protocols`: key, name, lines, the call of the decoder, bit time and protocol trigger rule of
each), mask test, signal generators for tests and the demo source. Waveforms are `&[f32]` volts with a fixed `dt`; a
loop over every sample of a frame may instead take the codes in their layout, as a kernel whose portable reference is
here (ADR 0083).

### oos-ui: the scope screen

One process, software renderer on DRM dumb buffers (`drm`, `gfx`, `font`), layout in `ui`, state in `model`.

Hardware frames already include channel coupling (AC, DC, GND) and bandwidth conditioning: the front end applies
them before the ADC ([AFE settings](protocols/afe-settings.md); verified on the unit, DHO924S, 2026-11-30). These
channel settings do not disable the fast display path or its deposit workers. Software sources still apply
their channel conditioning in the record path (`ui/src/ui/acquire.rs`, `ui/src/wave.rs`).

Protocol decoders that come as modules (`ui/src/protocols`, [protocol-modules.md](protocol-modules.md)) bring their
menu rows, labels, demo traffic and an optional view of their own through one trait, `Protocol`; what each one is,
the call of its decoder, its timing and its protocol trigger rule come from its `ModuleInfo` in `oos-dsp`.
Measurements come the same way (`ui/src/measures`, [measurement-modules.md](measurement-modules.md)): a
`MeasModule` gives its tiles on the measurement page and computes its values on the catalog worker thread.
Analyser pages implement `Analyser` (`ui/src/ui/analysers.rs`, [analyser-modules.md](analyser-modules.md)): the start
menu, System > Features, the view bar, SCPI `:VIEW`, setups, the record and the drawing ask that registry.

Everything the UI asks of the hardware goes through the trait `board::Board` (`ui/src/board/mod.rs`): what the
acquisition thread is to apply, the generator, the front-end steps, the front panel, the board readings. The UI speaks
in the model's terms and gets frames in volts back (`board::Frame`; `wave::to_record` makes a screen record of one, in
the signal layer). `board::dho` implements it for the DHO800/DHO900 and is the only part of the UI that uses
`oos_hal::dho`; a lint test (`board::boundary`) keeps it that way. The board is chosen when OOS is built
(`board::Active`).

Threads:

| Thread | Job |
|---|---|
| main | input events -> model, acquisition step of the active source, analysis (dsp), render, page flip (a scan-out buffer is charged before a picture is made in it and released once the flip after it completed, `scanout.rs`; with every buffer in use the picture holds); reads the web, SCPI, VXI-11 and HiSLIP connections without waiting (`net::read_now`) and writes their answers as the sockets take them (`net::Outbox`, #192): nothing in the loop may block on the network. Once a second it also reads the name servers of IPv6 router advertisements from a netlink socket without waiting (`ui/system/src/rdnss.rs`, `net.ipv6 = on`). The wait for the next frame also ends when one of the SCPI, VXI-11 or HiSLIP sockets has input (`Inputs::poll`), so a command is answered at once, not after the frame. When a step starts is the frame clock's (`pacing.rs`): with `pacing.clock = flip` in system.conf (the default; verified on the unit, DHO924S 2026-11-25) at every third vblank of the panel, which the display's DRM file reports as sequence events (`drm::Display::ask_vblank`, also in the wait); a step due while the panel's last flip is in work is held and starts once it is done (the GPU helper's last frame is waited for inside the step, after the new frame's layers, so the two overlap). The helper's start does not hold the loop: the CPU draws until the helper answers, the loop looks for the answer once a frame (`gpu::Starting::poll`, not in the wait, so a ready answer cannot end every wait at once) and ends a helper that is silent after 10 s; not yet verified on hardware. Without a vblank event for 50 ms, with `pacing.clock = timer` and while a monitor is on HDMI: a step 1/30 s after the last one began, as before |
| input | front-panel UART (keys, knobs, LED frames), touch, and USB or Bluetooth mice and keyboards (evdev, taken for oos-ui alone; `hid.rs` says what an event means, `ui/src/ui/pointer.rs` acts on it) |
| hw (`--hw`) | the board's acquisition thread (`Board::spawn`; on the DHO800/DHO900 `board/dho/hw.rs`: `hal::dho::seq` plan/execute in a loop); hands frames over through `board::HwShared`. It runs at `SCHED_FIFO` 1 (`placement::realtime`, `perf.fifo = off` turns it off; the threads it starts run at normal priority), and while it acquires the A72 and GPU clocks have a floor (`clockfloor`, `perf.clocks = off`); both verified on the unit (DHO924S, 2026-11-25). Placement is on by default (`placement::place`, ADR 0111; verified on the unit, DHO924S, 2026-12-08): the frame loop and the GPU helper on the first big core (cpu4), this thread on the second (cpu5), the xdma interrupts on the little cores (`oos-irq-place`). `perf.place = off` goes back to the old shared-big-core placement, not to unrestricted affinity: `main.rs` and `start_gpu` still call `placement::pin_to_big_cores`, so the frame loop and this thread share both big cores and the GPU helper goes to every core. A `/tmp/oos-clockfloor` receipt holds the previous minima for restoration after a process restart; restart recovery is not yet verified on hardware |
| mho-overload (MHO900, opt-in) | with `OOS_MHO_OBSERVE_OVERLOAD=1`, the own path's read-only observation of the front ends' overload inputs (`board/mho/own/overload.rs`): started by the acquisition thread once the board is prepared and joined before its release or failure; it only logs ([docs/mho.md](mho.md#observing-the-overload-inputs-developers-opt-in)). Not yet run on hardware |
| live (`--fpga-live`) | experimental, DHO800/DHO900: repeats the verified read-out (no arming) |
| scpi, http, hislip, announce | SCPI on 5555, web remote on 8080 (polled by the main thread), HiSLIP on 4880 (a computer), mDNS announcement on 5353 |
| web-png, web-send | the web remote's PNG of the screen (`shots.rs`; made only of a changed screen, at most 20 a second and half a core) and the large answers (`net::send_in_background`); SCHED_IDLE on the slow cores (A53), so the frame loop and the acquisition never wait for them. On the scope the MCP tool `screenshot` reserves one of `net::MAX_SENDERS` panel capture slots (`shots::panel`, none free: `panel capture busy`) and queues a reader. The frame loop takes the queued readers at the next panel submission, GPU or CPU, and that submission owns them until it completes with one shared copy of its pixels or is dropped (GPU off, GPU failure), which cancels them. The sender waits for those pixels at most 5 s (`Request::wait`); after a cancel or that timeout it answers `panel capture unavailable`. The slot stays taken until the sender has made its answer; a submission that still holds an abandoned reader skips it. The frame loop never waits for the sender. Not yet verified on hardware |
| control FIFO | `/tmp/oos-ui.ctl` text commands (`cmd`), used by remote tests |
| bt | System > Network > Bluetooth's client of bluetoothd (`ui/src/ui/bt.rs` over `hal::bluez`): the state every 2 s, scan, pair, connect, forget, and the pairing agent's answers; started with the first look at the page, so the frame loop never waits on the radio |
| analysis (opt-in) | not yet verified on hardware; enabled by `analysis.background = on` in `/oos/system.conf`. The live spectrum on the unit (`ui/src/ui/analysis/background.rs`, started next to `measure`): the FFTs of the newest record and the optional distortion, one job out and one record waiting, at most one result a frame and half of one core (`docs/reference-analysis.md`, live spectrum cadence); the frame loop folds the result into the trace and shows it; the live power rows use the same thread and job slot (`ui/src/ui/analysis/update.rs`). Slower cores (`placement::to_little_cores`) |
| bandwidth | Analysers > Bandwidth and `:BANDwidth:ITEM?` (`ui/src/ui/bwtest_fold.rs`, a `Worker`, started with the first fold): measures a whole record through the cancellable entry point `oos_dsp::bandwidth::measure`, one job out. The page sends its record at most every 0.5 s (also after a result without an edge); its newest record waits with its samples and goes out when the thread is free, also when no record follows (STOP, end of Single), and a newer record takes its place. A query of a record longer than 65536 samples asks for its fold and waits for it parked like `*OPC?` (`QueryFence`, ADR 0109, at most 3 s, on the record it asked about; at most 8 folds asked and 8 finished ones are kept); its fold goes first: the page's fold of another record stops and goes out again after it, unless a query waits for that fold too, and the page then shows a query's fold of its source and settings. The job holds the hardware frame's or the ref slot's `Arc` (only a screen record is copied) and a stop flag the entry point reads at least once per 4096 sample visits; a job whose key is no longer current is stopped. In STOP, acquisition setting changes leave a whole retained raw channel capture eligible with its original samples and timing. A matching fold keeps its key across those changes. Min/max pairs and drawing windows cannot stand in for that capture. Changing bins or hint requires a new fold. Retention ends on RUN, clearing the capture, an ineligible replay (roll or scan time base, logic analyser on or segmented recording), or showing a history record. Bandwidth then measures the record shown. A result is keyed by source, `hw_stamp`, the samples by identity (held weakly), bins and hint, kept among the last 8 and read only for the same key; the page shows its own, marked `updating` while a newer record's fold is out or waits. On the frame loop the facts measure at most 65536 samples within 192 checkpoints (`docs/scpi.md`). Host-tested only |
| ntp | SNTP exchange and clock step when Time from NTP is on (`ui/system/src/sntp.rs`, the page in `ui/src/ui/time.rs`; `network.md`) |
| bootcard-log | once at the start, on the scope only: runs `dmesg` and keeps the newest lines of SD cards added and removed for System info and `:SYSTem:CARD?` (`ui/system/src/bootcard.rs`, [boot.md](boot.md#the-boot-cards-bus-timing)); ends with that read. After a failed one it is started again when the page or the query asks, at most once every 10 s; it moves itself to the slower cores (A53) first, since the frame loop or the SCPI thread that starts it again keeps the A72 |

A thread of `Worker` or `Service` (`ui/src/ui/worker.rs`, `ui/src/ui/service.rs`), the measurement thread, the live
picture's encoder, the Bode generator, the USB gadget's job and the held save of the control FIFO hold a
`shutdown::Running` while they run: the end of oos-ui asks them to stop and waits for them within its deadline, and
names the ones it leaves running ([closing oos-ui](boot.md#closing-oos-ui)). A new long-lived thread does the same.

The device loop also polls the process memory (RSS) policy in `ui/system/src/memory.rs` before acquisition. High RSS
requests STOP; only continued growth above the hard limit during STOP can cause a clean exit. A durable RUN latch
in `/oos/memory-stop` prevents acquisition after restart until RUN. Host-tested wiring in `ui/src/main.rs` applies it
after settings restore ([process memory containment](memory.md)). It starts no thread.

Sources (`wave::Source`): `Demo` (dsp generators, triggers checked by the software trigger), `Replay` (a saved frame),
`Live` (read-out loop), `Hw` (real acquisitions of the board; on the DHO800/DHO900 the TPU trigger is set to the
selected type, the software trigger finds the point again in the data). Only `Demo` gives a trigger type starting
values when it is chosen, values that trigger on its signals; with every other source a new type keeps what the user
set (width, pattern, levels), and the lower level of Slope, Runt and Window stays at or below the upper one.

The DHO acquisition lifecycle, request identity and retained-capture policies are described in
[acquisition-start.md](protocols/acquisition-start.md#retained-slots-and-stop-confirmation), including their
verification limits. `hw::plan::Armed` owns the programmed write range and retained ring slot; `Ui::stop.raw` owns
the accepted capture separately from view windows.

### Layers inside oos-ui

Every module of `oos-ui` is in one layer, and a layer names only the layers below it that its row allows
([ADR 0049](adr/code/0049-the-layers-inside-oos-ui.md), which has the table with every module). An arrow reads "may
name" and carries on down the arrows, with two limits: a transport names only the interpreters and base, and the
store does not name the board.

```mermaid
flowchart TB
    subgraph uiL["oos-ui (ui/src/)"]
        main["main<br/>main.rs, input, gpu<br/>the wiring: frame loop, inputs, GPU helper"]
        transport["transport<br/>in the crate oos-remote (ui/remote/): vxi11, hislip, http, announce<br/>frame the messages of a computer"]
        command["command<br/>scpi, cmd, site<br/>the interpreters: SCPI, control commands, the web remote's answers"]
        screen["screen<br/>ui<br/>view and control: menus, pages, drawing, input"]
        store["store<br/>store; the files in the crate oos-store (ui/store/)<br/>setup and waveform files"]
        signal["signal<br/>wave, trig, protocols, measures, platform, drawpipe, fastdraw and five more<br/>acquisition and analysis"]
        settings["settings<br/>in the crate oos-model (ui/model/): settings<br/>one row per setting"]
        board["board<br/>board<br/>the one door to the hardware"]
        model["model<br/>in the crate oos-model (ui/model/): model, math, zone, decode, words, logic<br/>what the user has set"]
        base["base<br/>gfx, font, layout, drm, vpu, hid; in the crate oos-system (ui/system/): clock, sysconf, system, net, netacl, mdns, ssh and nine more<br/>no state of the scope"]
    end
    hal["oos_hal::dho (hal/src/dho/)<br/>the registers of the DHO800/DHO900 board"]
    main -- "wires up" --> transport
    transport -- "programs, ADR 0022" --> command
    transport --> base
    command -- "Ui, handed over by the frame loop" --> screen
    screen --> store
    store --> signal
    store --> settings
    signal -- "Board, Frame, pipe::Workers" --> board
    settings --> model
    board --> model
    model --> base
    board -- "board/dho/ only" --> hal
```

Drawn from: `tools/layers.py` (`UI_LAYERS`, which places every module and is what `tools/layers.py --list` checks
the paths against), `ui/src/main.rs` (the modules and the frame loop), `ui/src/board/mod.rs`. The code does not hold
the arrows everywhere yet: the paths against them are counted in `tools/layers.txt` and may only become fewer
(ADR 0037, ADR 0049). A new module gets its row in `UI_LAYERS` before the checks pass. The part of base in
`oos-system`, the model and the settings table in `oos-model` and the files of the store in `oos-store` are held by the
compiler instead: they are crates of their own and cannot name `oos-ui` (ADR 0064).

### oos-fpgad: bring-up and service tool

A thin CLI over `hal`: prints any plan without hardware (`plan`, dry runs everywhere), runs it only with `--execute`,
checks the FPGA version before writing, refuses 0x1008 and the excluded FPGA slot. Board commands (`temp`, `beep`,
`guard`). Meant to become the daemon that owns the FPGA once oos-ui and SCPI share one acquisition engine.
`fpgad/src/main.rs` is the neutral part: it reads the unit, answers `model` and refuses another board; every other
command goes to the module of the board family, `fpgad/src/dho/` (ADR 0067), whose header lists the commands.

## Where the structure is going

The sections above describe the tree as it is. This one shows where the decision records take it, and in which order
the steps come. A step is a pull request, or a few of them. A refactoring proves `Behaviour: unchanged` with
`tools/compare-base.sh`. The numbers that measure each step are in issue #120 and in the files of `tools/*.txt`, and
they only go down (ADR 0037).

```mermaid
flowchart TB
    subgraph outside["Outside the core"]
        addons["Add-ons<br/>own processes, a manifest on the card<br/>ADR 0056"]
        clients["GUIs, scripts, integrations<br/>on a computer"]
    end
    subgraph uiW["Workspace ui/"]
        ui["oos-ui (ui/src/)<br/>frame loop, screen, interpreters (SCPI, cmd, web site),<br/>signal and analysis, the board door and its acquisition"]
        remote["oos-remote (ui/remote/)<br/>transports: VXI-11, HiSLIP, HTTP, announce"]
        store["oos-store (ui/store/)<br/>setup and waveform files"]
        model["oos-model (ui/model/)<br/>model and settings table"]
        system["oos-system (ui/system/)<br/>system services"]
    end
    subgraph fpgadW["fpgad/"]
        cli["oos-fpgad: neutral command line"]
        cliboard["one module per board family<br/>dho first (ADR 0067)"]
    end
    dsp["oos-dsp (dsp/)<br/>signal processing, decoders, measurements; no hardware"]
    subgraph halW["hal/"]
        halcore["oos-hal: neutral part<br/>model, target, update, wlan, bluez"]
        halboard["one module per board family<br/>hal/src/dho/, its simulated unit (ADR 0053)"]
    end
    rootfs["rootfs/board/name/, kernel/dts/<br/>one image per board family"]
    clients -- "SCPI, HTTP: stable, versioned (ADR 0055)" --> remote
    addons -- "the same interface" --> remote
    ui --> remote
    ui --> store
    ui --> dsp
    ui -- "board/dho/ only" --> halboard
    remote --> system
    store --> model
    model --> dsp
    model --> halcore
    system --> halcore
    cli --> cliboard
    cliboard --> halboard
    halboard --> halcore
```

Drawn from: ADR 0001, 0049, 0053, 0055, 0056, 0064 and 0067. An arrow reads "may depend on" and carries on down the arrows. `oos-ui` may name every crate below it.

| Crate or folder | Its job | Today |
|---|---|---|
| `oos-hal` (`hal/`) | step lists, buses, cold boot, update; the board's part in `hal/src/<family>/` | `dho` only; `FAMILIES` lists it |
| `oos-dsp` (`dsp/`) | signal processing on `f32` slices, kernels on codes (ADR 0083), decoders, measurements | as targeted |
| `oos-system` (`ui/system/`) | mDNS, SNTP, SSH, `net.allow`, clock, `system.conf` | done (ADR 0064) |
| `oos-remote` (`ui/remote/`) | the transports, which only frame messages for the interpreters (ADR 0022) | done |
| `oos-model` (`ui/model/`) | what the user has set: the model and the settings table | done |
| `oos-store` (`ui/store/`) | setup and waveform files | done |
| `oos-ui` (`ui/src/`) | frame loop, screen, interpreters, signal, the board door and its acquisition | the rest stays here |
| `oos-fpgad` (`fpgad/`) | a neutral command line, the board's commands in `fpgad/src/<family>/` | split; `dho` only |
| add-ons | own processes over the remote interface | not started (#206) |

The steps, in order. A later step waits for the earlier ones it names.

| # | Step | Waits for | Record | Issue, measure |
|---|---|---|---|---|
| 1 | The layers of `oos-ui` without crossings: transport-skip, screen-up and model-up to 0, then board-up (the paths where the board code, the acquisition thread, names signal modules such as `drawpipe`, `compress` and `deepmeas`, above the base and the model it may name: 39 at the start of this step, 0 now. The record of a frame and its software trigger went to the signal layer as `wave::to_record`, the rules the thread decides by to `board::policy`, the thread reaches the draw pipeline through `board::pipe::Workers`, which `drawpipe` registers, the edge search near the trigger point is `oos_dsp::edges::edge_near`, and the start role of a protocol is asked of the model's `Proto`, as its roles are). Done | | ADR 0049, ADR 0074 | `tools/layers.txt` |
| 2 | The state of the screen in its parts: the loose fields of `Ui` | | ADR 0060–0063 | ui-fields in `tools/code-metrics.txt` |
| 3 | HTTP moves to `oos-remote`; the screenshot encoder stays in `oos-ui` | 1 (transport-skip 0) | ADR 0064 | |
| 4 | `oos-model`, then `oos-store`, each as a crate. Done | 1 (their layers at 0) | ADR 0064 | |
| 5 | The simulated unit in hal and the acquisition loop on a host; then `spawn` (1234 lines) is split, and the files the host run reaches leave the `live` list | | ADR 0053 | goal T1 of #120 |
| 6 | The remaining long functions: `Scpi::exec_cmd` (1005 lines) as a table of subsystems, `Ui::adjust` and `Ui::activate` through the parts (after 2), the cold boot's `Ctx::run` (needs a unit). `Model::default` and `Ui::new` may stay as tables, with their reason | 2, 5 | | long-fns in `tools/code-metrics.txt` |
| 7 | Preparing for more board families: a build switch for `target::ACTIVE` and `board::Active`, `oos-fpgad` split into a neutral part and a module `dho`, a family argument for the host tools, CI per family, the same partition marks in scripts and update (#288). Done: `OOS_BOARD` picks the family for the build (`hal/board_cfg.rs`, #302), oos-fpgad follows it through `oos_hal::if_board!` (#466), the host tools and the image scripts take the family (#445, #450), `tools/check.sh` in CI builds and tests every family a change reaches (#448), and so do CI's comparison with the base and its check of the scope programs (the jobs `compare` and `scope` run `tools/compare-base.sh` and `tools/scope-binaries.sh` once for each family), `tools/device-test.py` takes its facts from the family's profile (`--board`), the marks are the same (#324). Done | | ADR 0067 | `hal/tests/board_families.rs` |
| 8 | A stable, versioned remote interface: SCPI and HTTP marked stable, experimental or internal, and versioned | 3 | ADR 0055 | #205, `tools/http-coverage.py` |
| 9 | Add-ons as their own processes with a manifest, using the interface of step 8 | 8 | ADR 0056 | #206 |

The steps 1, 2, 5 and 7 do not depend on each other and can run side by side, in different files. A port to a new
board family (ADR 0067) can start any time as a module in development; it becomes ready, with a release image,
after step 7 and once the maintainer marks it so (ADR 0067, 2). A file that grows back over 1500 lines is split
along the way (goal S1 of #120).

## Where a change goes

Each kind of change has its place. The first seven are the kinds of extension: each has one place where it is
declared, a recipe in [CONTRIBUTING.md](../CONTRIBUTING.md#adding-something) and a test that names what is missing
([ADR 0046](adr/process/0046-every-kind-of-extension-has-a-recipe-and-a-check.md)).

| A change of | Goes into | Kept complete by |
|---|---|---|
| a setting | a row of its group's table in `ui/model/src/settings/`; the setup file, SCPI, the menu row and the docs table follow | `ui/model/src/settings/tests.rs::every_row_is_complete` |
| a measurement | a measurement module in `ui/src/measures/`, its numbers in `dsp/src/` | `ui/src/measures/mod.rs::every_measurement_is_complete` |
| a protocol decoder | the decoder and its `ModuleInfo` in its family file of `dsp/src/decode/` (C-PHY in `dsp/src/cphy.rs`, the line codes in `dsp/src/linecode.rs`), a protocol module in `ui/src/protocols/` | `ui/src/protocols/mod.rs::every_decoder_is_complete` |
| a trigger type | `ui/model/src/model/trigger.rs`, the software trigger in `dsp/src/trigger.rs`, the hardware trigger in `hal/src/dho/tpu.rs` | `ui/src/scpi/tests/trigger_types.rs::every_trigger_type_is_complete` |
| an analyser page | its file in `ui/src/ui/`, registered in `ui/src/ui/analysers.rs` | `ui/src/ui/analysers.rs::every_page_is_complete` |
| a remote command | the interpreter, `ui/src/scpi.rs` and its subsystem's file in `ui/src/scpi/`; never a transport | `tools/scpi-coverage.py` |
| a register sequence, a hardware fact | first `docs/protocols/`, then the block's module in `hal/src/dho/` | `hal/tests/register_modules.rs::every_module_names_its_page_and_has_a_test`, `tools/compare-base.sh` |
| a menu, a row, a dialog | `ui/src/ui/`: `item.rs` (the items and their parts), `menu_items.rs`, `menu_text.rs`, `menu_actions.rs`, `menu_dialog.rs` | `ui/src/ui/lint/menu_layout.rs::every_menu_fits`, `ui/src/ui/item.rs::no_menu_item_has_two_parts` |
| the state of the scope, a default | `ui/model/src/model.rs` and `ui/model/src/model/` | the tests of `ui/model/src/model.rs` |
| what a setup or a file stores | the crate `oos-store`, `ui/store/src/`; what it asks of `oos-ui`: `ui/src/store/modules.rs` | `ui/src/store/settings_snapshot.rs` with `ui/tests/golden/settings.txt` |
| signal processing | `dsp/src/`, on slices of `f32` (a kernel: of codes, ADR 0083), no hardware | the tests in `dsp/tests/`, `tools/layers.py` |
| what the UI asks of the hardware | the trait `Board` in `ui/src/board/mod.rs`, for this board `ui/src/board/dho/` | `tools/layers.py` |
| a remote transport | its file in `ui/remote/src/`, the crate `oos-remote` (`vxi11.rs`, `hislip.rs`, `http.rs`, `announce.rs`; ADR 0064); what the screen answers on the web: `ui/src/site.rs`; a transport only frames messages for the interpreter (ADR 0022); its replies hold their room in `oos_system::replies` (ADR 0107), an interpreter's answer per command through `room.rs` | the tests in its file; its switch under Remote services (ADR 0025) |
| a network or system service (mDNS, SNTP, SSH, `net.allow`, the clock, `system.conf`) | its module in `ui/system/src/`, the crate `oos-system`, which names nothing of `oos-ui` (ADR 0064) | the tests in its file, `cargo test --workspace` in `ui/`; its switch under Remote services (ADR 0025) |
| the start, the image, an update | `boot/`, `kernel/`, `rootfs/`, `hal/src/update/` | the simulations of `tools/check.sh` (`sim`), a run on a unit |
| a host tool, a check | `tools/`, with its line in `tools/README.md` | `tools/tests/`, the layers of `tools/check.sh` |
| a decision others build on | a record in `docs/adr/` and its row in `docs/adr/README.md` | the pull request (ADR 0031) |

The texts a change brings along are listed in [AGENTS.md](../AGENTS.md#keeping-the-texts-true).

## Data path of one acquisition (`hal::dho::seq`)

```
Settings (model) ── plan ──> steps: ADC mode words (0x1034) -> AFE (GPIO SPI) -> read-path gain (WPU) ->
                             trigger (TPU) -> acquisition configuration (SPU/SCU) -> auto trigger -> arm ->
                             wait 0x4080 bit30 -> read-out (play window, TX size) -> c2h read
c2h bytes ── deinterleave ──> per-channel u16 codes ── volts (scale, offset, cal) ──> f32 -> dsp -> screen
```

## Tests

| Crate | Host tests | What they pin down |
|---|---|---|
| hal | `cargo test` in hal/ | write sequences against fixtures and device logs, cold boot against the unit model, panel CRCs, board logic, the acquisition sequences against the simulated unit (ADR 0053) |
| dsp | `cargo test` in dsp/ | every trigger, measurement, decoder and math function against signals with known answers |
| ui | `cargo test` in ui/ | menus, rendering (screenshots), every trigger type triggers on the demo, storage; the acquisition loop against the simulated unit for a matrix of settings (`board::dho::hw::liverun`), which `tools/compare-base.sh` also compares with the base (ADR 0053) |
| fpgad | `cargo test` in fpgad/ | option parsing, status interpretation |

Every parser of outside input (files, the network, remote commands, the samples of a record) also has a hostile-input
test: `cargo test hostile` in hal/, dsp/ and ui/ feeds it mutated valid inputs from a fixed seed, and it must return,
not panic, and accept only what its contract allows; `OOS_HOSTILE_ITERS` raises the number of inputs
([ADR 0047](adr/process/0047-parsers-of-outside-input-have-hostile-input-tests.md)).

Builds for the unit: `--target aarch64-unknown-linux-musl` (static, rust-lld).

## Lessons from the first device tests

- Read-out after an own arm needs the play-side chain in pass-through (`scu::passthrough`), else the live compression
  starves the TX and the c2h read times out (`protocols/record-play.md`).
- The read-path gain/offset (WPU) must be OOS's own: values left by the stock system shift the codes.
- 0x1210 counts the ADC data clock, which runs only after the ADC sync and eye scan: check it after step 12.
- UI state: settings survive oos-ui restarts within a boot (`/tmp/oos-ui.setup`); the settings of the scope itself
  (NTP, time zone, Ethernet) are in `/oos/system.conf` (`sysconf`, `network.md`), apart from the setups; the power key
  talks to the panel MCU (`FA 05 02`, dialog, `FA 05 01/03`; `protocols/board.md` 4).

### Automatic startup setup storage

The device loop samples setup text every two seconds on its own monotonic clock. `ui::startup_store` uses the
shared `Worker` for one storage operation at a time and keeps only the newest candidate, bounded to 64 KiB. Each
observed edit restarts a 10-second stability window; no candidate is promoted until acquisition startup records
a successful finish, or no startup screen was requested. Dismissing a failed or stalled startup does not qualify.
An unchanged restored setup needs no first write. A crash or mains switch-off before promotion leaves the previous
startup setup in place.

The `startup-store` thread performs one input-to-result job per publication, so it is a `Worker`, as ADR 0061
specifies for jobs. The device loop owns and polls it because it also owns setup persistence and shutdown;
it is outside `Ui::step` and its `POLLS` list. Card replacement uses the existing durable setup helper, followed
by the RAM copy. Failed publication stays dirty and retries with bounded backoff. Ordinary promotion never
waits for storage in the frame loop.

Clean quit and the power key flush the current setup, close worker admission and join the writer before storage closes.
The power key drains the other storage owners first (the WLAN save, self-calibration, oos-usb's stick), for at most 5 s
of real time ([closing the card](boot.md#closing-the-card)), and refuses new writes from the tap on: from then the
worker promotes nothing, and the flush waits for it only until the same 5 s after the tap. A write not finished by then
is left behind, reported in `/oos/oos-close.report` and marked unclean, so `oos-data-close` does not reopen the card.
The end of oos-ui (quit, SIGTERM, the memory exit) waits for it until 1.5 s at most, within the one deadline of its
close ([closing oos-ui](boot.md#closing-oos-ui)); a job not finished by then writes nothing more. If the worker is
unavailable, the diagnostic beginning with `oos-ui: startup flush:` goes to stderr when the skipped setup differs from
the saved copy and is at most 64 KiB. If the MCU does not cut power, `power` reopens storage before a new persistence
worker is started. A failed close leaves it writable, and RAM-only storage needs no reopen; after a close that was not
clean, or one that failed, the new worker writes nothing until the next start. Only a failed reopen of mounted storage
keeps writes disabled. A toast explains that changes cannot be saved. This policy is host-tested with injected time and
event-controlled writes, not yet verified on hardware.

`oos-ui --safe` starts with the default setup: neither `/tmp/oos-ui.setup` nor the card's copy is restored, and the
toast "Safe start: defaults" says so (it may pass while the start-up screen shows; the line on stderr is the record).
The RAM copy is removed, so a later restart without `--safe` in the same boot does not load it again; when it cannot
be removed, it is emptied instead (an empty setup restores the defaults), and stderr says which happened. When `/oos`
is mounted read-write by `/proc/mounts`, the card's copy is renamed to `oos-ui.setup.bad`; earlier ones move on to
`.bad.1` and `.bad.2`, and the oldest is dropped, so at most three are kept. Once that rename is done the copy counts
as set aside, also when the directory sync after it fails (stderr says so). The defaults then take the card's place
as any setup does: after the stability window, or earlier when a clean quit or the power key flushes them. The window
guards against promoting a setup that crashes oos-ui while it runs; the crashing setup is already kept as `.bad`, and
the defaults are safe to write. The trial check and the renames run under the update lock, taken without waiting, so
no install can begin a trial between them. Without `/oos`, with `/oos` read-only, while another holds the update lock
(an install, a rollback, the start-up watcher) or it cannot be taken, while the update state names an image on trial
(or cannot be read: the start-up watcher judges a trial), or when moving the older copies on or renaming it fails, the
card's copy is not renamed (older `.bad` copies may have moved on already), and the rest of the process keeps setups
in RAM only, so the card's copy stays as it was. When the card may be written but holds no copy (a later safe start
of the same crash series, after the first set it aside), there is nothing to keep, and the defaults reach the card
after the window as usual. The system settings (`/oos/system.conf`) and the RUN latch of [memory.md](memory.md) are
read as on every start. This is host-tested with temporary directories, injected mount tables, a held update lock
and an injected sync failure, not yet verified on hardware.
