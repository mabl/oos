# OOS technical documentation

How the Rigol DHO800/DHO900 hardware works and how OOS drives it. "Verified on the unit" means seen on a running scope;
"assumed" or "not yet verified on hardware" means it was never run.

These pages are black-box descriptions: they say what goes in and comes out at the scope's interfaces, as behaviour
and in our own words. The code of OOS is written to them
([ADR 0030](adr/process/0030-independent-reimplementation-from-black-box-descriptions.md)).

## System

- [architecture.md](architecture.md): how the SD card, kernel, Rust crates and GUI fit together.
- [adr/](adr/README.md): architecture decision records: why things are the way they are, by category (code, ui-ux,
  hardware, system, process).
- [draw-pipeline-plan.md](draw-pipeline-plan.md): the measured basis and the migration of the draw pipeline (ADR 0088).
- [acquisition-cost-note.md](acquisition-cost-note.md): bytes and work per record from the host link to a codes-only frame.
- [drawpipe-memory-budget.md](drawpipe-memory-budget.md): buffers and bytes moved per frame when Lines and Dots are
  drawn from codes into shared bands.
- [boot.md](boot.md): card layout, boot chain, the image format of the stock loader, OOS start-up order.
- [install-usb.md](install-usb.md): installing OOS from a USB stick, without opening the scope.
- [sdcard-backup.md](sdcard-backup.md): backing up and cloning the SD card on Windows, macOS and Linux (card route).
- [update.md](update.md): signed update packages, trial start and rollback.
- [wlan.md](wlan.md): WLAN through a USB stick.
- [network.md](network.md): Ethernet and a link at 10 Mbit/s, date and time from NTP, time zones, `/oos/system.conf`.
- [ssh.md](ssh.md): SSH access, trusted keys and how to provision them.
- [usb-device.md](usb-device.md): the rear USB port as a network link to one computer (RNDIS and ECM, DHCP).
- [device-testing.md](device-testing.md): testing on a unit: only the tests a change reaches, retries, known failures.
- [board-on-a-host.md](board-on-a-host.md): the board code on a host against a simulated unit (ADR 0053): what it
  touches outside the program, the model, the seam, the stages and how far they are.
- [models.md](models.md): model identity, capabilities, limits, overclocking, `/oos/limits.conf` and unit profiles.
- [scpi.md](scpi.md): the SCPI reference: transports, syntax, every command OOS answers.
- [http.md](http.md): the HTTP reference: every route of the web remote and the MCP tools, with their marks.
- [report.md](report.md): the problem report: how it is made, its file, its sections and what the redaction removes.
- [reference-analysis.md](reference-analysis.md): loaded waveforms, zoom, the measurement page and automatic analysis
  (eye, jitter, serial decoding of references).
- [protocol-modules.md](protocol-modules.md): adding a protocol decoder as a module: one file, one registration.
- [measurement-modules.md](measurement-modules.md): adding measurements as a module: their tiles, sources and computation behind one trait.
- [analyser-modules.md](analyser-modules.md): adding an analyser page: its start menu entry, Features, view bar, SCPI, setups and drawing behind one trait.
- [fork/deps.md](fork/deps.md): the sources the image builds from (`rootfs/deps.lock`), when a part is built again,
  how to update one.
  how to update one; the platform crates of the desktop builds.
- [../wiki/](../wiki/README.md): the guide for people who use a scope; published as the wiki of the repository.
- [porting.md](porting.md): other models (MHO900, DHO1000/4000): what carries over, and how to describe one.
- [bandwidth-test.md](bandwidth-test.md): procedure to measure the analog bandwidth.

## Hardware

- [Hardware overview](https://dekajoule.github.io/oos/hardware/overview.html): **start here.** A picture of the whole scope: components, signal paths,
  how the scope, the logic analyser and the generator work.
- [hardware/README.md](hardware/README.md): buses and on-chip blocks of the RK3399 and what is attached to them.
- [hardware/gpio-map.md](hardware/gpio-map.md): every GPIO with its pin, label and role.
- [hardware/datasheets.md](hardware/datasheets.md): datasheets and manuals of the parts on the board, with how each part is known.

## Protocols

- [acquisition-start.md](protocols/acquisition-start.md): RUN / SINGLE / STOP, auto trigger, frame fetch and re-arm.
- [adc-mode.md](protocols/adc-mode.md): what changes when the set of enabled channels changes.
- [adc-spu-init.md](protocols/adc-spu-init.md): init of the RT8847IQ ADC and the acquisition unit (SPU), data lane alignment.
- [afe-settings.md](protocols/afe-settings.md): AFE writes per setting: V/div, offset, coupling, bandwidth, invert.
- [afe-spi.md](protocols/afe-spi.md): the bus to the four RT1642 front ends.
- [afg.md](protocols/afg.md): built-in generator: DDS registers, relays, calibration, DAC codes.
- [board.md](protocols/board.md): fan, temperatures, voltages, MCU power commands, beeper, probes.
- [counter.md](protocols/counter.md): the hardware frequency counter behind Instruments > DVM / counter.
- [cold-boot.md](protocols/cold-boot.md): full sequence from power-on to the first acquisition.
- [cold-clock.md](protocols/cold-clock.md): the ADC clock counter 0x1210 on a cold start.
- [fpga-boot.md](protocols/fpga-boot.md): FPGA boot and PCIe bring-up.
- [fpga-image.md](protocols/fpga-image.md): `BOOT.bin`: SPI monitor, PS configuration, PL bitstream.
- [frontpanel.md](protocols/frontpanel.md): UART frames, key and knob codes, LEDs.
- [horizontal-config.md](protocols/horizontal-config.md): time base, memory depth, channel set, acquire mode.
- [la.md](protocols/la.md): logic analyzer D0..D15: enable, sample rate, thresholds, read-out.
- [mho-acquisition.md](protocols/mho-acquisition.md): MHO900: start-up of the acquisition board, register blocks,
  ADC bridge, read-out format, measurements (not yet verified on hardware).
- [mho-calibration.md](protocols/mho-calibration.md): MHO900: the calibration files, their checks and the record a
  setting selects (not yet verified on hardware).
- [pll.md](protocols/pll.md): sample clock: LMX2582 and LMK04828.
- [record-play.md](protocols/record-play.md): the record -> play chain and the read-out after an own arm.
- [roll-mode.md](protocols/roll-mode.md): roll and scan mode at slow time bases.
- [self-cal.md](protocols/self-cal.md): self-calibration and the calibration file container.
- [trigger.md](protocols/trigger.md): trigger unit (TPU, BAR1 0x2000 block).
