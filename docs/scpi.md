# OOS SCPI reference

OOS implements a **subset of Rigol DHO800/DHO900 SCPI**, including commands used by DHO924S scripts, plus OOS analysis extensions. A script works when its commands, parameters and transfer assumptions are in this reference. OOS does not implement the complete stock firmware command set, impersonate Rigol, or speak TekScope's command dialect. `*IDN?` identifies OOS.

This reference describes the repository implementation. Primary Rigol syntax was checked against the [DHO800/DHO900 Programming Guide](https://download.rigol.com/en/Manual/Digital%20Oscilloscope/DHO800/DHO800900_ProgrammingGuide_EN.pdf), including trigger MODE and waveform preamble definitions. Host tests against the interpreter establish the implemented behavior; they do not establish physical instrument or VISA-driver certification.

RUN and Single also release a memory-recovery stop after RSS stabilizes; a refused request shows a toast.
See [process memory containment](memory.md).

## Connection and syntax

| Interface | Default | Implementation |
| --- | --- | --- |
| Raw TCP SCPI | TCP 5555 | Recommended for scripts. Newline-terminated program messages; newline-terminated replies. |
| HiSLIP | TCP 4880 | Same interpreter, with HiSLIP framing. On the scope only with `remote.hislip = on` (System > Network > Remote services > HiSLIP, off by default, [network.md](network.md) 4); always on a computer. Basic sessions; full locking/overlap semantics are not implemented. A reply is split into messages of the client's maximum message size, but of at least 4 KiB of data. |
| VXI-11 | Linux scope service | Same interpreter, partial RPC transport. Pending operation reads have the limitation described below. Not offered on a computer (`--serve`). |
| HTTP/MCP adapter | HTTP web port | `POST /mcp`, JSON-RPC `tools/call` with tool name `scpi`. This is not a VISA interface. `/cmd` uses a separate front-panel command language. |

Raw TCP, HiSLIP and VXI-11 each take at most 8 connections, 6 of them from one client; one more is closed (HiSLIP sends FatalError 4 first), and VXI-11 makes at most 16 links, 12 for one client (more: error 9). A HiSLIP session takes two connections, so that is 4 sessions, 3 from one client. Their replies share the scope's reply memory with the web remote, at most 64 MiB per client and about 145 MiB in all ([network.md](network.md) 4). While other clients hold long replies they have not read yet, a program whose answer does not fit waits, as behind `*OPC?`, and goes on once they have read; a short answer is kept meanwhile, a long one (`:WAVeform:DATA?`, `:DISPlay:DATA?`) is made again then, from the record of that time. While the scope runs, `:WAVeform:PREamble?` and `:WAVeform:DATA?` in one message (joined by `;`) can therefore pair the preamble of one record with the data of a newer one when the data had to wait for room; after `:STOP` or `:SINGle` they belong together. A program that already holds room for answers it made and finds no room for the next one for 2 s gives up, so that two such programs cannot wait for each other for good: it answers what it has and queues -363. A message with several long answers behind a slow reader (`:WAV:SOUR CHAN1;:WAVeform:DATA?;:WAV:SOUR CHAN2;:WAVeform:DATA?`) can therefore end with -363; send them as separate messages. A single long answer waits as long as the readers ahead of it take. A program whose client closes the connection while it waits is dropped. An answer larger than a client may hold gives -363 (below).

On a computer, `oos-ui --serve` offers the same interpreter without a scope, and can use other ports. For example:

```sh
(cd ui && cargo run --release -- --serve --offline --web-port 18080 --scpi-port 5555 --hislip-port 14880)
```

For that, use `TCPIP0::127.0.0.1::5555::SOCKET`, or HiSLIP resource `TCPIP0::127.0.0.1::hislip0,14880::INSTR`. On another computer, substitute the PC's LAN address. These services are unauthenticated bench interfaces. A host build does not require or start an SSH server; [scope-image SSH](ssh.md) is separate.

Keywords are case-insensitive. The capitalized part in a mixed-case spelling is the short form: `:TRIG:EDGE:SOUR?` and `:TRIGger:EDGE:SOURce?` are equivalent. Use either the complete long form or its documented short form. Intermediate abbreviations are not generally accepted.

Use an absolute header for every semicolon-separated command. The parser splits literal semicolons; SCPI relative-header inheritance and quoted strings containing semicolons are unsupported. Prefer one query per message when replies themselves contain semicolon-separated rows.

Numerical setters normally accept finite decimal/scientific notation in base units: volts, seconds and hertz. Use `2e-1`, not `200mV`. Memory depth additionally accepts K/M suffixes. Boolean parameters use `ON|OFF|1|0`. A table's `[?]` means set and query; `?` alone means query only.

Waveform names are `CHAN1` through `CHAN4` as available on the model, and `R1` through `R10` (`REF1` through `REF10` are aliases). Use `CHAN1`, rather than the UI label `CH1`, in scripts. Reference sources are an OOS extension. An absent reference is not a physical input.

## Common commands and acquisition

| Command | Meaning |
| --- | --- |
| `*IDN?` | `OOS,<model>,<serial>,oos-ui <version> build <build>` ([ADR 0099](adr/code/0099-idn-names-the-build-in-its-fourth-field-after-a-release-of-notice.md)). The fourth field names the version and the image's build (the first word of its build file, in letters, digits and `-._`, for example `oos-ui 0.2.5 build 20261201-100152`), so two builds of one release can be told apart; the answer keeps four comma-separated fields. A client that reads the version takes the second word of the fourth field, not the whole field. Without a build file (on a computer, in a test) the fourth field is `oos-ui <version>`. On a computer the serial can be `0`. |
| `*RST` | Restore the app's default configuration. This changes the acquisition workspace. The waveform transfer starts again too: `:WAV:SOURce CHAN1`, `:MODE NORMal`, `:FORMat BYTE`, `:STARt 1`, `:STOP` through the last point. |
| `*CLS` | Clear the SCPI error/status state and pending operation-complete event registrations. Does not clear waveform memory. |
| `*OPC?` | Wait for the defined finite operations below, then return `1`. |
| `*OPC` | Register completion of those finite operations in standard-event bit 0. |
| `*ESR?` | Read and clear implemented event bits: OPC 0, query error 2, device error 3, execution error 4, command error 5. Starts clear; no power-on bit or complete status/SRQ subsystem. |
| `:RUN` / `:STOP` | Idempotent acquisition assignments, also used for stored replay and SIM. On the acquisition, `:RUN` after a Single goes back to the sweep before it, Auto or Normal. |
| `:SINGle` | Arm once; wait for a qualified capture and then stop. |
| `:TFORce` or `:TRIGger:FORCe` | Explicitly accept a capture without requiring a trigger match. |
| `:AUToscale` / `:AUToscale?` | Start ADC Autoset / query whether it is running. Autoset does not fit a reference. |
| `:CLEar` | Clear display persistence and measurement statistics through the normal Clear action. |

On a device restart after a process memory (RSS) exit, `:RUN` or `:SINGle` clears the durable acquisition latch once RSS has
recovered. Setup recall alone cannot clear it. See [process memory containment](memory.md).

There is one acquisition context. A loaded reference alongside live channels is a passive overlay. Selecting it as the primary trigger source enters stored-record acquisition. Changing a primary source preserves Run/Stop, preserves an armed Single, discards the previous source's trigger result, and re-arms a running acquisition in WAIT. Changing focus or a secondary source does not take over acquisition.

Stored Run searches successive qualifying windows through the immutable record and wraps at its end. It does not create new ADC samples. SIM produces fresh candidates; a candidate replaces accepted data only when its trigger qualifies, Auto permits fallback, or Force is requested. Normal/Single misses remain WAIT and retain the accepted picture. Stopped panning updates Screen analysis without adding captures or statistics observations. Full-record values on an immutable reference can legitimately remain constant during replay.

### Operation completion

`*OPC?` fences the finite operation current at the barrier: Autoset, a submitted SIM generation, an armed Single, and a STOP of the hardware until its record is in place (the thread holds and its last record is taken; at most 3 s). After `:STOP` and `*OPC?` the preamble and the data describe the same record (#24). On the MHO900 own path a STOP with nothing on the screen takes no record: `*OPC?` answers once the acquisition thread has confirmed that it holds, and is cancelled (-410) when it has not within 3 s. Such a STOP also cancels an Autoset under way (its own `*OPC?` is cancelled), and a STOP after the 3 s is a new operation. On the same path a settings command during a Single that leaves what the acquisition thread takes as it is (a position within the same sample, a bandwidth limit the 1 GSa/s hold keeps at 20 MHz, a setting the screen puts back for the own path such as 50 Ohm, another band limit than 20 MHz, the input switched off or a depth above the memory limit) keeps the Single and its `*OPC?`; a real change arms it again and cancels the `*OPC?` taken before ([MHO900 acquisition](protocols/mho-acquisition.md)). Continuous Run and background measurement/Math/decode/Eye calculations are not drained by OPC. Use their readiness/value interfaces separately. Operation completion is not a statement that a result is valid; inspect the error queue and trigger status.

Raw TCP and HiSLIP retain a bounded per-client continuation while waiting, allowing UI progress and other clients. Commands after the barrier execute after it completes; earlier writes are not repeated. A Single with no matching event can wait indefinitely, so choose a client timeout appropriate to the test. Cancellation/rearming invalidates the old operation rather than silently waiting on a newer arm. See the interpreter's cancellation errors in `:SYST:ERR?`.

Cancellation or rearming interrupts a waiting query with error -410, emits no `1`, and discards its remaining commands. A cancelled `*OPC` event registration does not set the completion bit.

The synchronous command/HTTP adapter cannot retain a pending `*OPC?` and reports error -221 instead of returning a false `1` or `ok`. Commands preceding the rejected barrier have already executed; its remaining commands are discarded. VXI-11's legacy read path can return timeout error 15 immediately while output is pending, without honoring the requested read timeout. A VXI client must retry reads after completion; prefer raw TCP or HiSLIP for a waiting `*OPC?`. Full VISA synchronization equivalence is not claimed.

## Channels, timebase and trigger

On the MHO900 own path, `:CHANnel<n>:DISPlay` and trigger source writes leave the started input set
unchanged. The screen keeps the requested selections in memory and checks them again at hand-over.
For example, with CH1 alone, `:TRIG:EDGE:SOUR CHAN2;:TRIG:SOUR?` answers `CHAN1`. Selecting CH1
explicitly replaces the pending CH2 choice. `:SYST:GET? trig_src` returns the requested channel
index, starting at zero. Setup files keep that index and the level requested for that source.
On a grouped start, if the requested source is unavailable, recall keeps the substitute
input's live level when known. The source and level queries report that input immediately.
The setup keys `trig_ref` and `trig_la` select alternative sources. Set one to `none` before
selecting the other. A conflicting `:SYST:SET` queues `-224` and keeps the first choice.

An accepted trigger type outside Edge and Pulse uses Edge. Pulse uses DC trigger coupling and takes
`GRE` for a stored Off or Outside condition. Switching back to Edge restores its coupling. Edits to
inactive input bands or coupling and unused Pulse controls leave a waiting Single and statistics intact.
During Pulse, `:TRIGger:COUPling?` answers `DC` and `:SYST:GET? trig_coup` reports the Edge choice.
A substitution that changes the [record](protocols/mho-acquisition.md#single-input-normal-acquisition-at-1-gsas)
rearms Single and clears statistics.

| Command | Parameters / reply |
| --- | --- |
| `:CHANnel<n>:SCALe[?]` | Volts/div at the probe tip. The coarse setting chooses the nearest step. With `:VERNier ON` the MHO900 own path keeps the entered display scale within 1 mV/div to 10 V/div at the connector. The query returns the display scale with up to 9 significant digits for write-back. See [fine scale and capture gain](protocols/mho-acquisition.md#fine-scale-and-capture-gain). |
| `:CHANnel<n>:OFFSet[?]` | Volts at the probe tip. The query returns the effective offset. The requested volts return when the scale or probe allows them. Writing the displayed limit replaces the request. DHO800/DHO900 limits at the BNC are 2, 12, 56 or 550 V by gain. The [MHO900](protocols/mho-acquisition.md) uses the active input's gain and bandwidth calibration. |
| `:CHANnel<n>:COUPling[?]` | `DC|AC|GND`. On MHO900 `DC50` displays a refusal and selects DC at 1 MOhm, even on an inactive input. The next query returns `DC`. `:SYST:SET ch1.coupling=Dc50` does the same. A misspelled key such as `ch01.coupling` gives -224 and leaves the coupling unchanged. `:CHAN:IMP FIFT` and `:CHAN1:IMP FIFT` give -113. |
| `:CHANnel<n>:PROBe[?]` | Positive attenuation factor. The tip scale must stay positive and the offset range finite across gains. The MHO900 minimum factor is `1e-9`. |
| `:CHANnel<n>:CLIPping?` | OOS extension, query only: `1` while channel n is on and its record reaches an end of the range its samples can read (the clipping that spoils measurements, under `:MEASure`), else `0`. `0` without such a range (demo, replay) and in record mode. The plot names the channel in red while it answers `1`. |
| `:TIMebase[:MAIN]:SCALe[?]` | Seconds/div; nearest supported timebase. As the knob, the delay moves so the expand point of `:TIMebase:HREFerence:MODE` keeps its place, and the zoom stays inside the new time base. On the MHO900's own path the time base takes priority over depth. In Normal at 50 ns/div, 1k or Auto takes 10k at 500 MSa/s where 10k fits. With `OOS_MHO_FAST_1K=1` (off by default, not yet verified on hardware) both keep 1k there. The requested depth returns when it fits again. Writing the displayed depth replaces that request. See [MHO900 acquisition](protocols/mho-acquisition.md). |
| `:TIMebase[:MAIN]:OFFSet[?]` | Horizontal delay in seconds; `POSition` is an alias. The MHO900 own path keeps the requested position as the record changes. The query gives the effective position with up to 9 significant digits where the usual 7 would change it on write-back. |
| `:ACQuire:SRATe?` | ADC/model sample rate, not a loaded reference's native rate; on the MHO900's own path in STOP, the rate of the record held, not of a frame the screen did not take, and without a record the rate the own path takes for the request after the screen's holds. |
| `:ACQuire:MDEPth[?]` | Set `AUTO` or a supported menu depth, e.g. `1000000`, `1M`. Query returns the numeric configured/effective acquisition depth; on the MHO900's own path in STOP, the depth of the record held, and without a record the depth it takes for the request. On the DHO800/DHO900 the latest record supplies the depth, or the model before the first record. With Auto and `:ACQuire:MDEPth:AUTO SCReen` the shorter depth applies once the Screen record arrives. On the DHO800/DHO900, in Average a depth above 1 M is taken as 1 M (the average folds samples, and deeper records come as min/max pairs); the stock firmware limits it to 10 M with one channel and 1 M with two or four (measured on a DHO804, stock 00.01.05). On the MHO900's own path, if the requested depth or Auto record cannot run at the requested time base, the screen chooses the closest safe depth in points, smaller on a tie. While Average runs, its provisional bound also applies: 50 M on one input and 25 M on a pair (the stock application's, not a known hardware limit). If Average falls back to Normal, its bound no longer applies. A depth that would select 1 GSa/s by fallback changes to a [safe record](protocols/mho-acquisition.md#single-input-normal-acquisition-at-1-gsas): on one input at 2 ms/div, 25M becomes 10M at 500 MSa/s. |
| `:TRIGger:MODE[?]` | Actual trigger type. Same OOS handler as `:TRIGger:TYPe[?]`. As in the menu, the source stays. On the MHO900 own path, edits to dormant Edge or Pulse controls take effect when that type returns. Elsewhere a type chosen again gets back the values it was left with. |
| `:TRIGger:STATus?` | `STOP|TD|AUTO|WAIT`. A completed Single reports STOP. The screen's run state: STOP also while the hardware has not confirmed the stop; `:SYSTem:STATe?`'s `acq stop` tells. |
| `:TRIGger:EDGE:SOURce[?]` | `CHANn|Rn`; available LA inputs can use `D0` through `D15`. As in the menu, a channel chosen again gets back the level it was left with. When an MHO900 group substitutes an acquired input, it uses that input's saved level if available. The requested source keeps its own level. |
| `:TRIGger:EDGE:LEVel[?]` | Volts. The [MHO900 own path](protocols/mho-acquisition.md) returns the effective level and restores the requested volts when the source range allows them. Writing the displayed limit replaces the request. Edge and Pulse replies use up to 9 significant digits when 7 would change the level on write-back. |
| `:TRIGger:PULSe:SOURce[?]` | Same analog source as `:TRIGger:EDGE:SOURce`. |
| `:TRIGger:PULSe:LEVel[?]` | Volts. On the MHO900 own path, Pulse shares the requested level with Edge and uses DC trigger coupling. |
| `:TRIGger:PULSe:POLarity[?]` | `POSitive` or `NEGative`. |
| `:TRIGger:PULSe:WHEN[?]` | `GREater`, `LESS` or `GLESs` (within the two limits). |
| `:TRIGger:PULSe:WIDTh[?]` | Width in seconds, 1 ns to 10 s; the single bound for `GREater` or `LESS`. |
| `:TRIGger:PULSe:WLOWer[?]` | Lower width limit in seconds, 1 ns to 10 s. |
| `:TRIGger:PULSe:WUPPer[?]` | Upper width limit in seconds, 1 ns to 10 s. |
| `:TRIGger:RUNT:UPPer[?]` / `:LOWer[?]` | Absolute high/low thresholds; aliases `:TRIGger:RUNT:ALEVel` / `:BLEVel`. A threshold past the other one is refused with `-224`, as `:MEASure:SETup:MAX` / `MIN`. |
| `:TRIGger:SOURce2[?]` | Secondary CH/ref source for applicable OOS trigger types. |

Trigger type names are `EDGE`, `PULSE`, `SLOPE`, `VIDEO`, `PATTERN`, `DURATION`, `TIMEOUT`, `RUNT`, `WINDOW`, `DELAY`, `SETUPHOLD`, `NTHEDGE`, `BUS`. MODE replies use canonical short tokens: `EDGE`, `PULS`, `SLOP`, `VID`, `PATT`, `DUR`, `TIM`, `RUNT`, `WIND`, `DEL`, `SET`, `NEDG`, `BUS`; TYPE retains the UI's descriptive names. This list does not imply that every stock type-specific subtree exists. Additional settings use the UI/setup schema; unsupported headers report an error.

Reference triggering is software search over the native stored samples and is independent of ADC bandwidth. It is not a stock DHO reference-trigger promise. SIM cannot qualify LA/Pattern/Duration inputs and reports an explicit unavailable condition. Bus uses the configured decoder protocol/roles/match settings; auxiliary sources must have real overlapping data.

Example: arm an edge on a loaded reference, without changing its samples:

```text
:STOP
:TRIG:EDGE:SOUR R1
:TRIG:MODE EDGE
:TRIG:EDGE:LEV 0
:TRIG:EDGE:SLOP POS
:SING
:TRIG:STAT?
```

Choose a level inside the actual waveform range. Use `*OPC?` only when willing to wait for this arm. Return to live inputs with a primary `CHANn` trigger selection or the UI's Live action.

### Channel settings

The settings of the Channel menu, their `:CHANnel<n>` commands and their keys in a setup file. They are declared once,
in `ui/model/src/settings/channel.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A command sets
channel `<n>`, a key `ch<n>.*` channel n; `fine_v` and `v_expand_gnd` hold for every channel. A value a command
does not take is refused with `-224`. The scale, offset, coupling, probe, bias, deskew and label (above and below) are
written by hand.

<!-- settings:channel:begin -->
| Command | Takes | Setup key | Channel menu | What it does |
| --- | --- | --- | --- | --- |
| `:CHANnel<n>:DISPlay[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `ch<n>.on` | Display | Shows the channel. The menu switches on only the inputs the model has. |
| `:CHANnel<n>:BWLimit[?]` | `OFF|20M|AUTO` or a supported filter name | `ch<n>.bw` | Bandwidth | The channel's bandwidth limit. OOS filtering extends stock choices. While the board holds every input at 20 MHz (MHO900 at 1 GSa/s) the query answers 20M and a setting is kept for afterwards. |
| `:CHANnel<n>:INVert[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `ch<n>.invert` | Invert | Inverts the channel. |
| `:CHANnel<n>:VERNier[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `fine_v` | Fine scale | Fine vertical control, one switch for every channel: the scale steps through the rows of the calibration instead of 1-2-5. Off keeps a fine scale until the next coarse step. |
| `:CHANnel<n>:UNITs[?]` | `VOLTage`, `AMPere`, `WATT`, `UNKNown` | `ch<n>.unit` | Unit | Supported channel unit. Use the configured unit when interpreting cursor/readout values. |
| `:CHANnel<n>:EXPand[?]` | `GND`, `CENTer`; the query answers `GND` or `CENT` | `v_expand_gnd` | Expand around | Vertical expansion reference supported by the model, one switch for every channel: a change of scale keeps the ground line or the screen centre in place. |
<!-- settings:channel:end -->

### Time base settings

The time base settings of one value each, their `:TIMebase` commands and their keys in a setup file. They are declared
once, in `ui/model/src/settings/timebase.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value a
command does not take is refused with `-224`. The scale, the delay, the fine switch and the zoom are written by hand
(above and below).

<!-- settings:timebase:begin -->
| Command | Takes | Setup key | Horizontal menu | What it does |
| --- | --- | --- | --- | --- |
| `:TIMebase:HREFerence:MODE[?]` | `CENTer`, `LB` or `LEFT`, `RB` or `RIGHt`, `TRIGger`; the query answers `CENT`, `LB`, `RB` or `TRIG` | `h_expand` | Expand around | The point a change of the time scale keeps in place: the centre of the screen, its left or right edge, or the trigger. |
| `:TIMebase:ROLL[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `auto_roll` | Auto Roll | Rolls the trace at slow time scales while this is on; the acquisition source can still keep it from rolling. |
<!-- settings:timebase:end -->

### Trigger settings

The values of the Trigger menu, their `:TRIGger` commands and their keys in a setup file. They are declared once, in
`ui/model/src/settings/trigger.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value a
command does not take is refused with `-224`, except for the range error below.

On the [MHO900 own path](mho.md), `:TRIGger:HOLDoff` accepts 8 ns through 10 s in seconds. Zero selects
the 8 ns minimum. A number outside that range other than zero queues `-222`; a missing, malformed or
nonfinite argument queues `-224`. Both leave the request unchanged. The query answers the effective
holdoff immediately: `:TRIG:HOLD 1;:TRIG:HOLD?` returns `9.900000E-01` without an error, and
`:TRIG:HOLD 0;:TRIG:HOLD?` returns `8.000000E-09`.

The case-sensitive setup key `holdoff` has no aliases. The separate key `hold` sets the data hold time for
the setup/hold trigger. On this path `:SYST:SET holdoff = 5` applies the same
checks and wait limit as `:TRIG:HOLD 5`. The setup file and `:SYST:GET? holdoff` keep `5`.
Use `:TRIGger:HOLDoff?` for the effective seconds (`9.900000E-01`).

<!-- settings:trigger:begin -->
| Command | Takes | Setup key | Trigger menu | What it does |
| --- | --- | --- | --- | --- |
| `:TRIGger:EDGE:SLOPe[?]` | `POSitive`, `NEGative`, `RFALl`, or any word that starts with a short form | `slope` | Slope | The edge that triggers; also of the slope, timeout and Nth edge triggers, and A of the delay trigger. |
| `:TRIGger:SWEep[?]` | `AUTO`, `NORMal`, `SINGle`, or any word that starts with a short form | `trig_mode` | Sweep | Auto draws without a trigger after a while, Normal only on a trigger, Single once; the menu's Single also starts the acquisition. |
| `:TRIGger:HOLDoff[?]` | seconds from 0 to 10 | `holdoff` | Holdoff | The time after a trigger in which no other one is taken. Zero selects 8 ns on the MHO900 own path and Off elsewhere. The menu steps 1-2-5 from 100 ns. |
| `:TRIGger:NREJect[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `trig_nrej` | Noise reject | A wider hysteresis of the trigger comparator (the values by scale: docs/protocols/trigger.md 2.3). |
| none | a choice of the auto set-up, not of the trigger | `auto_nrej` | Auto noise rej. | The auto set-up sets noise reject from the noise on the flat levels of the trigger signal. |
| `:TRIGger:COUPling[?]` | `DC`, `AC`, `LFReject`, `HFReject` | `trig_coup` | Coupling | A filter in the trigger path of the edge trigger; the trace keeps the channel's coupling (docs/protocols/trigger.md 2.5). |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `trig_slope2` | Slope B | The edge of B (delay trigger) or of the clock (setup/hold trigger). |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `trig_pol` | Polarity | The polarity of the pulse (pulse and runt triggers). |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `trig_t1` | Time | The time the condition compares with, the lower limit of Inside and Outside; the timeout of the timeout trigger. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `trig_t2` | Upper limit | The upper time limit of Inside and Outside. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `video_std` | Standard | The video standard of the video trigger. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `video_sync` | Sync | What the video trigger fires on: every line, line n, odd or even fields, every field. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `video_line` | Line | The line Line n fires on; the menu keeps it from 1 to 10 below half the lines of the standard. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `win_mode` | Trigger on | When the window trigger fires: the signal enters the window, leaves it, or stays inside. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `nth_idle` | Idle time | The quiet time before the edges the Nth edge trigger counts. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `nth_n` | Edge no. | The edge after the idle time that fires the Nth edge trigger; the menu keeps it from 1 to 65535. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `setup` | Setup | The setup time the setup/hold trigger checks the data against the clock edge. |
| none | OOS has no `:TRIGger` subtree of this trigger type yet | `hold` | Hold | The hold time the setup/hold trigger checks the data against after the clock edge. |
<!-- settings:trigger:end -->

### Acquisition settings

The settings of the Acquire menu, their `:ACQuire` commands and their keys in a setup file. They are declared once,
in `ui/model/src/settings/acquisition.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value
a command does not take is refused with `-224`. The memory depth
(`:ACQuire:MDEPth`, above; its record with Auto is `:ACQuire:MDEPth:AUTO`, below) and the segment count (`:ACQuire:ULTRa:MAXFrame`, below) are written by hand.

<!-- settings:acquisition:begin -->
| Command | Takes | Setup key | Acquire menu | What it does |
| --- | --- | --- | --- | --- |
| `:ACQuire:TYPE[?]` | `NORMal`, `PEAK`, `AVERages`, `HRESolution` | `acq` | Mode | How a record is made: Normal, Peak, Average (over the count of `avg_count`) or High res (in software, from more samples than screen points). |
| `:ACQuire:CORes[?]` | any word that starts with `MATC` or `RAW`, or `ON`, `OFF`, `1`, `0`; the query answers `MATC` or `RAW` | `cores` | ADC cores | Matched takes the offsets of the interleaved ADC cores off in software (docs/protocols/adc-mode.md 6); Raw leaves the words as they come. |
| `:ACQuire:AVERages[?]` | a whole number from 2, set to the step at or below it: 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024 | `avg_count` | Averages | How many records the Average mode averages. A Clear, a new time base, delay, zoom, vertical scale, offset or channel, or another mode (also one chosen in STOP) starts the average over, as a plain mean of the records up to this count; a new trigger level does not. The measurements and `:WAVeform:DATA?` read the average of the records' samples, which a new memory depth also starts over. After the count only the records the screen takes one by one feed it, so after a change of the signal the measurements settle in about the count divided by the screen's frame rate (estimated: tens of seconds at 1024), later than the picture. |
| `:ACQuire:AVERages:HARDware[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `avg_hw` | HW average | Average mode: the FPGA averages where the board can, else the software does; experimental, not verified on the unit (docs/fork/upstream-audit.md). The menu offers it in Average mode with a hardware source. |
| `:ACQuire:SEGMents:HARDware[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `seg_hw` | HW segments | Segments recorded by the FPGA instead of the software history; experimental, not verified on the unit (docs/fork/upstream-audit.md). The menu offers it while segments are on. |
| `:ACQuire:MDEPth:AUTO[?]` | `EXTended`, `SCReen` | `auto_depth` | Auto memory | The record of Auto memory depth on the hardware (docs/adr/code/0104). Extended (the default): the record the time base gives, up to 100 k points, more with a trigger delay. Screen: the screen and an eighth at the sample rate Extended takes, where that is shorter and the dividers allow it, so more records a second at slow time bases; not with the LA on, nor in roll and scan. A fixed depth keeps the setting. The menu offers it with a hardware source while Memory is Auto, on a board whose Auto record takes it (the MHO900's does not). Not yet verified on the unit. |
<!-- settings:acquisition:end -->

On the [MHO900 own path](mho.md), `:ACQuire:TYPE?` returns the effective mode. When Peak,
Average or High res cannot run, the query returns `NORM`. The requested mode returns as
soon as the layout and record allow it. Sending `:ACQ:TYPE NORM` while the query answers
`NORM` replaces the pending request.

The following MHO900 own-path rules apply to the table above:

- `:ACQuire:AVERages` accepts powers of two from 2 through 65536. Other counts queue `-224`.
- `:ACQuire:AVERages:HARDware OFF` sets a preference. During Average the FPGA always averages and
  `:ACQuire:AVERages:HARDware?` answers `1`. Outside Average the query answers the stored preference.
- `:ACQuire:SEGMents?` answers `0` during Average and High res. Normal and Peak restore the
  requested segment count. Sending `:ACQ:SEGM OFF` during a hold keeps segments off
  when the mode changes.

On the MHO900 own acquisition path only, `:ACQuire:HRESolution:PROFile[?]` selects or queries filter profile
6 or 8. It is taken in any acquisition mode and applies while High res is in force, so a profile sent before
`:ACQuire:TYPE HRESolution` and one sent after it end alike (the stock application takes it only in High res). The
choice is session-only and defaults to 6. These numbers select filter designs, not ADC bit counts. Off the own path
(the demo, a replay) the command and its query answer `-221,"Settings conflict"`; a profile other than 6 or 8 is
`-224`. The DHO800/DHO900 has no such command (`-113`).

## Waveform transfer

| Command | Meaning |
| --- | --- |
| `:WAVeform:SOURce[?]` | Select `CHANn|Rn` for transfer; does not select the acquisition trigger. |
| `:WAVeform:MODE[?]` | `NORMal|MAXimum|RAW`. MAX uses the CH screen while running and native memory while stopped. |
| `:WAVeform:FORMat[?]` | `BYTE|WORD|ASCii`. Invalid formats are rejected without changing the selection. |
| `:WAVeform:STARt[?]` / `:STOP[?]` | One-based inclusive transfer page; default start 1, stop through the last available point. Setting either keeps start <= stop. |
| `:WAVeform:POINts[?]` | Query actual points in the page; set the requested count starting at STARt. Pages clip at the available data boundary. |
| `:WAVeform:PREamble?` | Ten comma-separated fields listed below. |
| `:WAVeform:DATA?` | IEEE definite-length binary block; ASCII format also uses a block. |
| `:DISPlay:DATA? [BMP|PNG]` | IEEE block containing a screenshot; default 24-bit BMP. |

For CH inputs, NORM reads the interpolated display record, after a STOP also when the view of a deep record is drawn from the stored record read again while the raw frame of the STOP stays the record measured; RAW uses retained native acquisition memory when available, including points outside the screen. If no native record exists, it falls back to the available processed record. References use their native arrays in all three modes, restricted by the chosen transfer page. Do not assume `:ACQ:SRAT?` describes a reference: read its preamble. RAW is permitted while running in OOS; stock Rigol stop-only transfer assumptions differ. Multiple queries while running can observe different accepted captures; Stop first when metadata and data must match.

Preamble fields:

```text
format,type,points,count,xincrement,xorigin,xreference,yincrement,yorigin,yreference
```

`format` is 0 BYTE, 1 WORD, 2 ASCII. `type` is the selected mode: 0 NORM, 1 MAX, 2 RAW. MAX still switches its CH backing record according to Run/Stop. `count` is 1. Native times are seconds. Native transfer origins preserve the recorded metadata; analysis can additionally apply deskew corrections. Integer data converts as:

```text
time[k] = (k - xreference) * xincrement + xorigin
volts[k] = (code[k] - yorigin - yreference) * yincrement
```

BYTE uses unsigned 8-bit samples. WORD uses unsigned **little-endian** 16-bit samples as the explicit OOS wire policy, preserved for existing clients. Rigol section 3.28.3 specifies two bytes per point without specifying their order, so this is not a verified physical Rigol byte-order claim. These are quantized to the reported scale and can clip if the source lies outside that scale. ASCII contains comma-separated volt values in seven-significant-digit scientific notation; do not apply integer scaling again. Neither transfer is a promise of bit-identical original vendor file bytes.

A block is `#<N><N decimal length digits><payload>`, followed by the response newline. Read the announced byte length; never use newline splitting inside a binary payload. Use `:WAV:STARt`/`:WAV:STOP` for smaller pages; preamble origin is the time of the page's first point. Metadata borrows the record without copying samples. Before copying DATA, the server rejects pages whose worst-case encoded size exceeds 64 MiB with -223; ASCII uses a conservative 14 bytes per sample bound. Long pages still encode on the main-loop path and slow receivers can stall it within existing send timeouts. WORD generally uses less memory than ASCII.

On the MHO900 own path, RAW (and MAX while stopped) of a channel reads the native record behind the record shown,
decided by what the acquisition transferred, not by the depth or the current menu. A frame that is the whole record
(its window starts at the first sample, spans the depth and is uncompressed, Normal, Average or HighRes) is read as it
is, also while running. Its preamble and BYTE or WORD codes use the capture's scale, probe ratio and offset even
after a setting changes in STOP or another arm reuses the slot. Any other Normal frame (a centred
window, as 5k of a 10k record at 10 us/div, or a compressed transfer, as four inputs of 1M at 200 us/div) and every
Peak frame is read from the stopped capture's retained record: this requires STOP and a still-retained frame matching
the stopped picture, and the preamble gives the record's depth, sample interval and the capture's scale, also after a
setting is changed in STOP. Its origin places the trigger where the screen accepted it in the frame shown (the software
trigger's sub-sample position, carried from the window's start to the record's), else at the capture's nominal
position. After `:SINGle`, wait for `*OPC?` to answer `1`. You can then query `:WAVeform:POINts?` for the
page length immediately. Average and HighRes have no native playback of a window or a compressed transfer,
so RAW reports 0 points and `DATA?` is refused with -230.
Send explicit page bounds; use up to 1,000,000 points for one channel, 500,000 per source for two inputs or 250,000
for four when the page is already eight-point-aligned. The page origin includes the requested start. An unavailable,
stale (dropped, of another frame, the acquisition stopped, RUN) or out-of-record page is refused instead of returning
part of the screen trace. Keep the scope stopped between pages.

Minimal standard-library Python reader for a host build started as above:

```python
import socket
import struct

with socket.create_connection(('127.0.0.1', 5555), timeout=10) as scope:
    scope.settimeout(120)

    def send(command):
        scope.sendall((command + '\n').encode('ascii'))

    def exact(n):
        data = bytearray()
        while len(data) < n:
            part = scope.recv(min(65536, n - len(data)))
            if not part:
                raise EOFError('scope disconnected')
            data.extend(part)
        return data

    def query(command):
        send(command)
        line = bytearray()
        while True:
            ch = exact(1)
            if ch == b'\n':
                return line.decode('ascii').strip()
            line.extend(ch)

    print(query('*IDN?'))
    send(':STOP')
    send(':WAV:SOUR R1')  # Load R1 first, or use CHAN1.
    send(':WAV:MODE RAW')
    send(':WAV:FORM WORD')
    pre = [float(x) for x in query(':WAV:PRE?').split(',')]
    send(':WAV:DATA?')
    assert exact(1) == b'#'
    digits = int(exact(1))
    payload = exact(int(exact(digits)))
    assert exact(1) == b'\n'
    assert len(payload) == 2 * int(pre[2])
    if payload:
        code = struct.unpack_from('<H', payload)[0]
        print('points:', int(pre[2]), 'dt:', pre[4],
              'first volts:', (code - pre[8] - pre[9]) * pre[7])
    print(query(':SYST:ERR?'))
```

The example deliberately stops acquisition and retains that state. It reads one payload rather than constructing millions of Python float objects.

## Measurements and analysis

| Command | Reply / parameters |
| --- | --- |
| `:MEASure:ITEM? <item>[,<source>]` | Standard scalar; default source is the current Measure selection. Valid items are listed below. A channel's value is only of a capture taken under the current settings: in RUN on the scope, after a setting change (also one earlier in the same message, before the screen applied it), after a `:RUN` from STOP (also with the settings unchanged: a record of the run before is no capture of the new one) and while a `:SINGle` is armed, the query waits up to 3 s for a capture of the new settings like `*OPC?`, without holding the other clients or the screen, and answers `9.9E37` when none comes in time (Normal or Single without a trigger). In STOP the record shown is measured, as for Bandwidth. A value still computed on the measurement worker (a record of more than 262144 points, a ref slot, a row with its own levels while stopped) is waited for the same way, within the same 3 s; in RUN the value of the last record of the same settings answers as soon as there is one, while a running roll or scan record and a row with its own levels in RUN answer at once as before. Set the client's timeout above 3 s; the query waits only when nothing was answered before it in its message, and the MCP tool does not wait (ADR 0109). |
| `:MEASure:ITEM? <pair>,<A>,<B>` | Pair scalar, with native physical-time alignment; omitted roles use the Measure selections. Of a channel only of a capture of the current settings, waited for as for a standard scalar; a value still on the pair worker answers `9.9E37` at once. |
| `:MEASure:ITEM <item>[,<A>[,<B>]]` | Add a standard/pair readout. Duplicates preserve statistics and Single. |
| `:MEASure:SOURce[?] <A>[,<B>]` | Default Measure source(s); query returns A. Sources are `CHANn|Rn`. |
| `:MEASure:CLEar [ALL\|ITEM<n>]` | Clear all selections without an argument or with `ALL` (case-insensitive), or one one-based row in standard, pair, then catalog order. Invalid indices leave selections unchanged and return -224. Statistics reset through the shared removal path. |
| `:MEASure:GATing[?]` | `SCREEN` follows the viewport; `NONE` means Full record. This gate is an OOS extension. |
| `:MEASure:REFS[?]` | `10/90|20/80` edge thresholds. |
| `:MEASure:TSETup[?]` / `:THOLd[?]` | Nonnegative seconds: `SETHOLD` counts the clock edges whose setup or hold is shorter. |
| `:MEASure:STRip?` | Configured standard/pair/catalog rows, then enabled DVM/counter rows. |
| `:MEASure:READout?` | Strip rows plus Eye figures when that analysis page is active. |
| `:EYE:ITEM? <figure>` | Current configured Eye result; does not itself run one-click Auto Eye. |
| `:VIEW[?]` | `SCOPE|SPECTRUM|EYE|POWER|BODE|MAGNETIC|INVERTER|DPT`. |

Values use base units, phase in degrees from -180 to 180 and duty/overshoot in percent. Unavailable or pending numeric values use `9.9E37`, not a real measurement. A measurement of a channel whose record reached the end of the range its samples can read (4.37 divisions above or under the offset, [afe-settings.md](protocols/afe-settings.md) 4.1) is `9.9E37` when the clipping spoils it, as on the stock firmware: a clip at the top spoils what reads the top (Max, Top), at the bottom what reads the bottom (Min, Base), at either end what reads both levels or the references between them (Pk-pk, Amplitude, Overshoot, Preshoot, Rise, Fall, slew, widths, duty, the 10/50/90 % levels), at both ends what reads every sample (Mean, RMS, StdDev, Area); a trace off the screen spoils every measurement, also Freq and Period. Pk-pk, Max, Min, Mean, RMS and Freq were verified against the stock firmware on a DHO804 (00.01.05); the others are assumed by what they read (`oos_dsp::measure::Meas::clip_reads`). Only the standard measurements of one channel, rows with their own reference levels too. The demo and replayed records have no such range. Under High Res the record is filtered before it is measured, so a clipped trace may not reach the end words and a clip can go undetected. Poll pending analysis without counting it as another capture. While the scope runs (not in roll and scan), a query of a measurement that needs the record's analysis (frequency, period, widths, duty, top, base and the others with edges or levels, but not the times of Max and Min) of a channel whose gate holds more than 262144 points reads the last analysis finished with the same settings, one worker run old. The first such query that no row asks for is `9.9E37` until its first answer; from then on the channel's records are measured in full while the scope runs and the settings stay the same. `*OPC?` does not wait for these calculations. Long standard/reference analysis uses bounded workers; some one-off advanced fact queries remain synchronous and should not be polled at high frequency.

For the pair items `SETUP`, `HOLD`, `SETHOLD`, `FSETUP` and `FHOLD`, A is the data and B the clock, as on the
measurement page. They are OOS items: the stock DHO800/DHO900 programming guide has no setup or hold measurement under
`:MEASure:ITEM` (its pair items are the delays and phases). The order follows the stock setup/hold trigger, which
names the data source (`:TRIGger:SHOLd:DSRC`) before the clock source (`CSRC`).

Readout rows are separated by semicolons. Standard rows are `ITEM,SOURCE,value`; pairs are `ITEM,A,B,value`. Catalog rows are `CAT<id>,A,B,C,D,value`, including unused stored role columns. DVM/counter rows use `DVM,mode,SOURCE,value` and `COUNTER,mode,SOURCE,value`; Eye rows use `FIGURE,value`. The six-tab catalog's selected rows are exported here; `:MEAS:ITEM? CAT<id>` is not a direct-query command. Select/configure catalog rows through the UI or the explicit setup schema.

Examples:

```text
:MEAS:GAT NONE
:MEAS:ITEM? VPP,R1
:MEAS:ITEM? VRMS,R1
:MEAS:ITEM? RRDELAY,R1,R2
:MEAS:STRIP?
```

Additional OOS families accept item names defined by their analysis page/source implementation:

| Family | Form / examples |
| --- | --- |
| Power | `:POWer:ITEM? <item>[,V,I]`: `VRMS`, `IRMS`, `REAL`, `APP`, `REAC`, `PF`, `PHAS`, `FREQ`, `EON`, `EOFF`, `ECOND`, `RDSON`. Single-source ripple items also exist. |
| Harmonics | `:POWer:HARMonics? [source]`: semicolon-separated harmonic-index/amplitude pairs. |
| Spectrum | `:SPECtrum:ITEM? <item>[,source]`: `F1`, `THD`, `THDPCT`, `THDN`, `SNR`, `SINAD`, `SFDR`, `ENOB`, `ACPR`, `ACPRLO`, `ACPRHI`, `FLOOR`; `F1` to `ENOB` are `9.9E37` without a fundamental (noise alone: no line stands 20 dB above the median of the bins around it). |
| Magnetic | `:MAGnetic:ITEM? <item>[,V,I]`: `L`, `B`, `H`, `MUR`, `LOSS`. Requires the configured geometry/calibration. |
| Inverter | `:INVerter:ITEM? <item>[,sources...]`: configured inverter result, numeric or text. |
| Double pulse | `:DPT:ITEM? <item>[,V,I[,G]]`: e.g. `VPEAK`, `IPEAK`, `EON`, `EOFF`, `TDON`, `TR`, `TDOFF`, `TF`, `QRR`. |
| Bandwidth | `:BANDwidth:ITEM? <item>[,source]`: `RISE`, `BW`, `OVER`. Estimator limits apply. A record of up to 65536 samples is measured at once. A longer one (a channel's record, a ref slot) is measured on the Bandwidth worker, also when the page is closed: the query waits for that result up to 3 s like `*OPC?`, without holding the other clients or the screen, and answers `9.9E37` when it does not come in time; its measurement goes before the page's. It answers the record it asked about, also when newer captures came meanwhile (RUN); if the relevant settings change or the samples disappear before the fold starts, it moves to the newest record in the time left. In STOP an eligible retained raw channel capture keeps its samples and timing across acquisition setting changes such as time base or delay. Changing the test's bins or hint requests a new fold. Retention ends on RUN, clearing the capture, an ineligible replay (roll or scan time base, logic analyser on or segmented recording), or showing a history record. Bandwidth then measures the record shown. Set the client's timeout above 3 s (VISA's default is often 2 s), or a late answer is read as the reply to the next query. The query waits only when nothing was answered before it in its message, and the MCP tool does not wait (ADR 0109). |
| Bode | `:BODE:MODE[?] LOOP|PSRR|IMPedance`, `:BODE:UNIT[?] DB|RATio`, `:BODE:AMPLitude[?] <Vpp>`, `:BODE:RUN ON|OFF`, `:BODE:DATA?`, `:BODE:GENerator[?] "ip:port"`. RUN can control the configured generator/acquisition. |

See [reference analysis](reference-analysis.md) for sampling, model-derived jitter, physical alignment and C-PHY limits. These extensions are not stock Rigol/DPOJET compatibility claims.

The settings of the Bode page, the command of the mode and their keys in a setup file. They are declared once, in
`ui/model/src/settings/bode.rs`; this table is written from there (`OOS_BLESS=1 cargo test --locked -q settings::tests` in
`ui/model/`), and a test fails when the two differ. A value the command does not take is refused with `-224`. A key of two
words names a field of a setup line of several values (`bode` (start) is the start field of the `bode` line). The
input, the output, the generator with its address and `:BODE:GENerator`, and the sync channel are written by hand.

<!-- settings:bode:begin -->
| Command | Takes | Setup key | Bode menu | What it does |
| --- | --- | --- | --- | --- |
| `:BODE:MODE[?]` | `LOOP`, `PSRR`, `IMPedance` | `bode_mode` | Mode | What a sweep stores in the middle field of each point: the gain of a control loop in dB, the power-supply rejection (the negated gain) in dB, or for an impedance the linear ratio of output to input, not ohms. A free sweep always measures the gain. A new mode clears the points of the last sweep. |
| `:BODE:UNIT[?]` | `DB`, `RATio` | `bode_unit` | Gain unit | How the plot, the cursor and the title show the gain: in dB, 20 log10(Vout/Vin), or as the linear ratio Vout/Vin (for PSRR Vin/Vout), whatever the mode measures. The CSV file and `:BODE:DATA?` keep what the mode stores. The menu changes it on an odd step. |
| none | a choice of the menu: `:BODE:AMPLitude` is always Vpp | `bode_amp_unit` | Amp unit | Whether the menu shows and the number pad takes the amplitude peak to peak or as RMS, Vrms = Vpp / (2 sqrt 2) for the sine of the sweep. The generator gets Vpp either way. The menu changes it on an odd step. |
| none | none yet: the page is set in its menu and by a setup file | `bode` (start) | Start freq | The first frequency of the sweep. The menu steps 1-2-5 and keeps it at or below half the stop. |
| none | none yet: the page is set in its menu and by a setup file | `bode` (stop) | Stop freq | The last frequency of the sweep. The menu steps 1-2-5 and keeps it at or above twice the start. |
| none | none yet: the page is set in its menu and by a setup file | `bode` (points) | Points | The number of frequencies of the sweep, spaced as Sweep sets: logarithmically or linearly. The menu steps by 5 from 5 to 200; a setup line keeps 2 to 1000. |
| `:BODE:AMPLitude[?]` | a number from 0.01 to 20 | `bode` (amp) | Amplitude | The amplitude the generator puts out, peak to peak, 10 mVpp to 20 Vpp. The menu shows it in Vpp or Vrms (Amp unit) and steps by 10 mV up to 100 mV and by 50 mV above; a tap on the value opens the number pad for any value in that range. The command takes and answers Vpp. |
| none | set with the address by `:BODE:GENerator` | `bode_link` | Connection | How an external generator is reached: on the network at its address, or on the USB-A port. The menu changes it on an odd step. |
| none | none yet: the page is set in its menu and by a setup file | `bode_sweep` (time) | Sweep time | How long the generator takes for one sweep. The menu steps 1-2-5 from 1 ms to 500 s. |
| none | none yet: the page is set in its menu and by a setup file | `bode_sweep` (log) | Sweep | Whether the frequencies of the sweep are spaced linearly (equal steps) or logarithmically (equal ratio), and the frequency axis of the plot with them; with the free sweep also how the generator sweeps over the sweep time. The menu changes it on an odd step. |
| none | none yet: the page is set in its menu and by a setup file | `bode_sweep` (edge) | Sync edge | The edge of the sync channel that marks the start of a sweep. The menu changes it on an odd step. |
| none | none yet: the page is set in its menu and by a setup file | `bode_sweep` (level) | Sync level | The level of the sync edge. The menu steps by 0.1 V from -20 V to 20 V. |
| none | none yet: the page is set in its menu and by a setup file | `bode_sweep` (ref) | Ref level | The level the gain is measured against when the free sweep has no input channel, in dBV. The menu steps by 1 dB from -80 to 40 dBV. |
<!-- settings:bode:end -->

The settings of the spectrum page and their keys in a setup file. No command sets them yet. They are declared once,
in `ui/model/src/settings/spectrum.rs`, and this table is written from there like the one above. The source, the span, the
RBW and the harmonics of the pane are written by hand.

<!-- settings:spectrum:begin -->
| Command | Takes | Setup key | Spectrum menu | What it does |
| --- | --- | --- | --- | --- |
| none | none yet: the page is set in its menu and by a setup file | `spec` (center) | Centre | The centre of the band the page shows (with a span), and the frequency Centre on peak sets. The menu steps 1-2-5. |
| none | none yet: the page is set in its menu and by a setup file | `spec` (win) | Window | The window the record is multiplied with before the transform. |
| none | none yet: the page is set in its menu and by a setup file | `spec` (trace) | Trace | What the trace shows of the spectra one after the other: the last one, their average, or the largest or smallest value of each frequency. |
| none | none yet: the page is set in its menu and by a setup file | `spec` (ref) | Ref level | The level at the top of the plot, in dBV. The menu steps by 5 dB. |
| none | none yet: the page is set in its menu and by a setup file | `spec` (wf) | Waterfall | The spectra one after the other as a waterfall under the trace. |
| none | none yet: the page is set in its menu and by a setup file | `spec` (dist) | THD / SNR | The distortion figures of the largest component (THD, THD+N, SNR, SINAD, SFDR, ENOB) on the page. |
| none | none yet: the page is set in its menu and by a setup file | `spec_acpr` (width) | Ch width | The width of the main channel and of its neighbours for the adjacent channel power ratio. The menu steps 1-2-5 from 1 Hz. |
| none | none yet: the page is set in its menu and by a setup file | `spec_acpr` (spacing) | Ch space | The distance from the centre of the main channel to the centres of its neighbours. The menu steps 1-2-5 from 1 Hz. |
| none | none yet: the page is set in its menu and by a setup file | `spec_margin` | Limit margin | How far above the trace (its highest level nearby) Limit from trace puts the limit line, 0 to 60 dB. |
<!-- settings:spectrum:end -->

The settings of the eye and jitter page and their keys in a setup file, declared in `ui/model/src/settings/eye.rs`. No command
sets them yet. The source, the bit rate, the rail and the clock are written by hand.

<!-- settings:eye:begin -->
| Command | Takes | Setup key | Eye menu | What it does |
| --- | --- | --- | --- | --- |
| none | none yet: the page is set in its menu and by a setup file | `eye_place` | Place | Where the eye is drawn: over the whole plot, beside the trace, or under it (beside it when there is no room under it). A choice also brings a floated eye back into its place. |
| none | none yet: the page is set in its menu and by a setup file | `eye_more` (ber) | BER | The bit error ratio the total jitter is given for. The menu offers 1e-3 to 1e-15, a factor of 1000 a step; a value on none starts from 1e-12. |
| none | none yet: the page is set in its menu and by a setup file | `eye_more` (pn_lo) | Pn low | The lower end of the band of the phase noise. The menu steps 1-2-5 from 1 Hz. |
| none | none yet: the page is set in its menu and by a setup file | `eye_more` (pn_hi) | Pn high | The upper end of the band of the phase noise. The menu steps 1-2-5 from 1 Hz. |
| none | none yet: the page is set in its menu and by a setup file | `eye_more` (npj) | NPJ | The figure NPJ of the jitter model on the page; off leaves it out. |
| none | none yet: the page is set in its menu and by a setup file | `eye_more` (notch) | Notch | A frequency that is fitted as a sine and taken out of the TIE trend before the eye is measured again (power-supply-induced jitter), off at 0. The menu steps 1-2-5 from 0. |
| none | none yet: the page is set in its menu and by a setup file | `eye_more` (hp) | Highpass | The 30 kHz high-pass on the common mode before its peak-to-peak is measured. |
<!-- settings:eye:end -->

The settings of the power analysis and their keys in a setup file, declared in `ui/model/src/settings/power.rs`. No command
sets them yet. The voltage, the current, the input, the clock and the reference of the rail are written by hand.

<!-- settings:power:begin -->
| Command | Takes | Setup key | Power menu | What it does |
| --- | --- | --- | --- | --- |
| none | none yet: the page is set in its menu and by a setup file | `power` (mode) | Page | What the page analyses: the power quality, the harmonics, the switching losses, the ripple, the input capacitance or a supply rail. |
| none | none yet: the page is set in its menu and by a setup file | `power_more` (fline) | Line f | The line frequency of the pages that need one, measured from the record when 0 (auto). The menu steps 1-2-5 from 0. |
| none | none yet: the page is set in its menu and by a setup file | `power_more` (fsw) | Switch f | The switching frequency of the ripple page, measured from the record when 0 (auto). The menu steps 1-2-5 from 0. |
<!-- settings:power:end -->

## Cursors, DVM and counter

| Command | Meaning |
| --- | --- |
| `:CURSor:MODE[?]` | `OFF|MANual|TRACk|XY`; MAN keeps the selected time/amplitude type. |
| `:CURSor:MANual:TYPE[?]` | `TIME|AMPLitude`. |
| `:CURSor:{MANual|TRACk}:SOURce[?]` | Selected `CHANn|Rn`, without changing acquisition. SOURce1 aliases it; a different SOURce2 is unsupported. |
| `:CURSor:{MANual|TRACk}:CAX[?]` / `:CBX[?]` | A/B physical time in seconds; clips to the current visible span. |
| `:CURSor:{MANual|TRACk}:CAY[?]` / `:CBY[?]` | A/B volts in the selected source's displayed lane, including display zoom. |
| `:CURSor:XY:{AX|BX|AY|BY}[?]` | Independent X/Y coordinates on one selected waveform, not independent input sources. |
| `:CURSor:{MANual|TRACk|XY}:{AXValue|BXValue|AYValue|BYValue|XDELta|IXDelta|YDELta}?` | Values/deltas; IXDelta is 1/abs(time delta). Missing is `9.9E37`. |
| `:DVM:SOURce[?]`, `:COUNter:SOURce[?]` | Acquired CHANn. |
| `:DVM:CURRent?` | Reads volts. |
| `:COUNter:CURRent?` / `:COUNter:TOTalize:CLEar` | Current result / reset accumulated counter statistics. |
| `:COUNter:STATus?` | MHO900 [bench option](mho.md#frequency-counter-on-the-bench) only. Returns `status,value` from one poll, with the same value as `:COUNter:CURRent?`. |

On the MHO900 bench, `:COUNter:SOURce?` keeps the selected input. Outside the started inputs,
`:COUNter:ENABle?` reads `0` and `:SYSTem:HELD?` includes `:COUN:ENAB,1,0` for an enabled request.
Selecting an acquired input releases the hold. Clear discards the reading and requests a hardware clear.

`PERIOD` means a changed snapshot with the flag that OOS interprets as a new period. The value is Hz in
Frequency or seconds in Period. The FPGA can miss a request and gives no confirmation that the gate
advanced. `LIVE` gives the unsigned decimal edge count in Totalize, whose upper bits are unverified. Other
statuses give `9.9E37`: `OFF` (disabled), `HELD` (input unavailable), `PAUSED` (outside continuous
acquisition), `WAIT` (settings pending or no poll yet), `INVALID` (no usable period), `REPEAT` (identical
snapshot, freshness unknown), `UNSTABLE` (split reads disagreed) or `STALE` (two polling intervals elapsed).
After a split snapshot, the next stable snapshot sets a new baseline (`WAIT`). Only a subsequent change can
yield `PERIOD`. Identical snapshots can occur even with a steady input.

Cursor changes preserve capture statistics and an armed Single. Track values use the selected native/reference waveform and physical origin; positions remain viewport fractions. On a channel whose points are minimum and maximum in turn (Peak detect, or a screen record of min/max pairs), the Track values and the Manual Y values in time mode read the mean of each point and its neighbour, as the decoders do. DVM/counter sources are acquired channels, not references; physical meter/counter parity is not established.

### DVM and counter settings

The switches and modes of the DVM and the counter, their commands and their place in a setup file. They are declared
once, in `ui/model/src/settings/meters.rs`; these tables are written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value a
command does not take is refused with `-224`. Each meter keeps its settings in one setup line,
`dvm = <on> <source> <mode>` and `counter = <on> <source> <mode> <digits>` (the modes by their place in the list);
the sources (above) are written by hand.

<!-- settings:dvm:begin -->
| Command | Takes | Setup key | DVM and counter menu | What it does |
| --- | --- | --- | --- | --- |
| `:DVM:ENABle[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `dvm` (on) | DVM | The voltmeter's reading of its source in the readouts; from the DVM block where it is switched on and the board has one (docs/fork/dvm.md), else from the measurements of the records. |
| `:DVM:MODE[?]` | `DC`, `ACRMs`, `ACDCrms` (also `ACDC`); the query answers `DC`, `ACRMS` or `ACDC` | `dvm` (mode) | DVM mode | What the voltmeter reads: the mean (DC), the rms without the mean (AC rms) or the whole rms (AC+DC rms). |
<!-- settings:dvm:end -->

<!-- settings:counter:begin -->
| Command | Takes | Setup key | DVM and counter menu | What it does |
| --- | --- | --- | --- | --- |
| `:COUNter:ENABle[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `counter` (on) | Counter | The counter's reading of its source in the readouts (docs/protocols/counter.md). |
| `:COUNter:MODE[?]` | `FREQuency`, `PERiod`, `TOTalize` | `counter` (mode) | Count mode | What the counter shows: the frequency, the period, or the edges counted since `:COUNter:TOTalize:CLEar`. |
| `:COUNter:NDIGits[?]` | a whole number from 3 to 7 | `counter` (digits) | Digits | The digits of the counter's reading. |
<!-- settings:counter:end -->

## Reference storage, SIM and decoding

| Command | Meaning |
| --- | --- |
| `:REFerence:SLOT[?] R1..R10` | Choose the destination/working slot. |
| `:REFerence:LOAD "path"` | Load into that slot. Absolute paths refer to the server PC/scope; relative paths are beside setups. A file under `/proc`, `/sys` or `/dev` (where the path resolves to) and a file over 128 MiB are refused (-224) before it is read. |
| `:REFerence:IMPort ["path"]` | Load named file (as LOAD), or the selected `refN` file beside setups. |
| `:REFerence:SAVE` | Copy the selected acquired channel record into the selected reference slot. Does not write a waveform file. |
| `:REFerence:SHOW[?] [<slot>,]ON|OFF` | Visibility of one slot; DISPlay aliases SHOW. Query accepts a slot number. |
| `:REFerence:CURRent[?] 1..10` | Working slot, returned as a number; SLOT returns `Rn`. |
| `:REFerence:SOURce[?] [<slot>,]CHANn` | Acquired-channel source used when saving a reference. |
| `:REFerence:VSCale[?] [<slot>,]<V/div>` / `:VOFFset[?] [<slot>,]<V>` | Loaded-reference display scale/offset; stored samples are unchanged. |
| `:REFerence:LABel:CONTent[?] [<slot>,]<text>` | Reference display label. |
| `:REFerence:CLEar` | Clear all loaded reference slots. |
| `:SIM:PRESet[?] <name>` | Select a supported preset by its UI name. |
| `:SIM:SLOT[?] R1..R10` | Generated waveform destination. |
| `:SIM:PATTern[?] PRBS7` | Supported orders: 7, 9, 13, 15, 23, 31. |
| `:SIM:PLAY[?] ON|OFF` | Start/apply the configured simulation or stop/cancel it. |
| `:SIM:BUSY?` | Whether generation is pending. |
| `:SIM:SHOW[?] ON|OFF` | Visibility of the generated reference slot. |
| `:SIM:SSC:MODE[?]` | `OFF|DOWN|CENTER`. |
| `:SIM:SSC:DEViation[?]` | Fraction, 0 through 0.05. |
| `:SIM:SSC:FREQuency[?]` | Hz, 1e3 through 1e6. |
| `:SIM:JITTer:DCD[?]` | Peak-to-peak seconds, 0 through 100e-12. |
| `:SIM:JITTer:CORRelated[?]` | RMS seconds, 0 through 50e-12. |
| `:SIM:JITTer:CORNer[?]` | Hz, 1e3 through 100e6. |
| `:DECode:SELect[?]` | One-based decoder slot. |
| `:DECode:PROTocol[?] <name>` | Protocol UI name; comparison ignores case/punctuation, e.g. I2C, SPI, C-PHY. |
| `:DECode:STATe[?]` | Boolean. |
| `:DECode:INPut[?]` | `WAVEFORM|LA`; `ANALOG` aliases waveform. LA requires available/enabled logic inputs. |
| `:DECode:SOURce[?]` / `:SOURce2[?]` | Main data/clock roles; CHANn or Rn. |
| `:DECode:CS[?]` / `:SOURce4[?]` / `:DIFFerential[?]` | Additional roles; optional roles can use NONE. Roles depend on protocol. |
| `:DECode:THReshold[?]` | Configured threshold. For C-PHY this is minimum adjacent-wire level separation. |
| `:DECode:CPHY:RATE[?]` | `AUTO` or known symbols/second; aliases CPHY:SRATe and DECode:SRATe. |
| `:DECode:BUSY?` | Worker readiness, without changing acquisition. |
| `:DECode:EVENts?` | Physical-time event rows, `BUSY` while pending, or an error if unavailable. |

A file load is not an ADC acquisition. Multi-trace imports validate capacity before replacing slots; a CSV line with more data columns than there are reference slots (10) ends the import while the file is read. Protocol roles may mix references and acquired records; their native intervals/origins must overlap. Decoder events, Search and Bus qualification share the decoded timing.

```text
:REF:SLOT R1
:REF:LOAD "D:/Gen7_65GB_CP_Q6_n_Ch2.wfm"
:WAV:SOUR R1
:WAV:PRE?
```

The exact path is an example; it is not valid on a scope unless that file exists there. Load paths are not file uploads. For remote files use the UI/browser's explicit-slot upload workflow.

## Generator, logic and diagnostic extensions

Built-in generator commands use `:SOURce[<n>]:...` for a generator available on the model: `OUTPut[:STATe]`, `FUNCtion`, `FREQuency`, `VOLTage[:AMPLitude]`, `VOLTage:OFFSet`, `FUNCtion:SQUare:DUTY`, `FUNCtion:RAMP:SYMMetry`, `ARB:DATA`, `ARB:CAPTure`, `MOD[:STATe]`, `MOD:TYPe`, `MOD:AM:DEPTh`, `MOD:FM:DEViation`, `MOD:PM:DEViation`, and `MOD:<type>:INTernal:FREQuency|FUNCtion`. These configure the actual generator when hardware operation is enabled. Unsupported models report hardware missing.

Logic commands are `:LA:STATe[?]`, `:LA:DIGital<n>:DISPlay[?]`, `:LA:POD<n>:THReshold[?]`, `:LA:POINts?`, `:LA:PREamble?`, `:LA:DATA?`. DATA is an IEEE block of little-endian u16 words, bit n representing Dn. LA availability is model-dependent.

The switch of the logic analyser, its command and its place in a setup file. It is declared once, in
`ui/model/src/settings/la.rs`; this table is written from there (`OOS_BLESS=1 cargo test --locked -q settings::tests` in
`ui/model/`), and a test fails when the two differ. On a model without the LA port every `:LA` command is refused with
`-241`; a value the command does not take is refused with `-224`. The LA keeps its settings in one setup line,
`la = <on> <lines> <preset D0-7> <preset D8-15> <user D0-7> <user D8-15> <height>`; the lines and the thresholds
(above) are written by hand.

<!-- settings:la:begin -->
| Command | Takes | Setup key | Logic analyser menu | What it does |
| --- | --- | --- | --- | --- |
| `:LA:STATe[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `la` (on) | LA | The logic analyser, where the model has the LA port: its 16 lines are recorded with the channels. `ENABle` is another name of `STATe`. |
<!-- settings:la:end -->

`:IDENtify?` returns the app's signal identification. Calibration commands `:CALibrate:STARt 0..n[,ZERO]` (0 = all channels of the model, n = its number of channels; a larger number means channel n; anything that is not a whole number from 0 up, such as `CH2`, `-1`, `2.0` or no argument, is `-224,"Illegal parameter value"` and starts nothing; `ZERO`, in any letter case, adds the AFE zero, and a second parameter other than `ZERO` or a third parameter is the same error and starts nothing), `:CALibrate:STATus?`, `:CALibrate:CANCel` operate the self-calibration workflow; start requires the appropriate disconnected-input setup. They are not passive diagnostic reads.

`:SYSTem:STATe?`'s `dma timeouts` counts C2H transfers that fail with a timeout: mandatory analog reads,
raw replays, STOP views and final reads, roll/scan chunks, segment stamps and waveforms, and optional LA,
live-compression and deep-window raw re-reads. Optional-read timeouts retain the analog batch; mandatory-read
timeouts enter recovery. Other I/O errors do not increment this counter.

`:SYSTem:STATe?`'s `play` is there unless `acq.play_window = off` (on by default since 2026-12-09, ADR 0113): `play lo
<first point> n <points> k <factor> refused <count>` is the crop of the last compressed batch (record-play.md 3.4),
`play whole refused <count>` before the first one; `refused` counts the crops `seq::crop_ok` turned down since the
start, each read as the whole record.

`:SYSTem:HELD?` lists the settings held for the next capture. The answer is one quoted ASCII
string, `""` when none differ. For example, `":ACQ:TYPE,HRES,NORM;:CHAN1:OFFS,5,1"` means
the screen kept High res and 5 V but the next capture uses Normal and 1 V. The MHO900 own
path reports acquisition, trigger, counter and input limits. DHO and demo report input offsets.

Split the text inside the quotes at semicolons. Each row has three comma-separated fields:
short absolute header without `?`, request, effective value. Rows sort by header and each
setting occurs once. A setting without a header uses `@` followed by its setup key. Values
are scalar tokens in base units. `AUTO` identifies the depth selector. A held request alone
queues no error. In STOP the sample rate and depth queries still describe the retained record.

`:SYSTem:STATe?`'s `acq stop` is what the hardware confirmed of a STOP the screen holds: `running` (no STOP held),
`observed` (the stop pulse went out and the FSM's STOPPED status was seen), `unarmed` (nothing was armed, so nothing
was stopped or polled; always so in roll, scan and hardware segments, which the thread does not track as armed, and
for a STOP while a RUN still waits for the stopped run), `unconfirmed` (the stop pulse went out and STOPPED was not seen: asked, not confirmed). Its
`single takeover` is the screen taking the record of a completed SINGLE: `none`, `waiting`, `taken`, `missed` (not
within 3 s; the record stays queued and nothing is armed). Both end at the next RUN or SINGLE, in every mode
([acquisition-start.md](protocols/acquisition-start.md#retained-slots-and-stop-confirmation)). Demo and replay answer
`running` and `none`.

`:SYSTem:STATe?` returns app diagnostic state. `:SYSTem:GET? <key>` and `:SYSTem:SET <key> = <value>` access the explicit setup schema, including Math configuration that has no dedicated stock-compatible command subtree here. Key names and internal indices are implementation-specific: see [setup serialization](../ui/store/src/lib.rs), rather than assuming a Rigol syntax. `:SYSTem:LOG ON|OFF` controls the measurement logger.

| Command | Meaning |
| --- | --- |
| `:SYSTem:PIPeline[?]` | The draw path of earlier versions, kept for scripts that set or ask it: Batch is the only one ([ADR 0059](adr/code/0059-batch-is-the-only-draw-path.md)). The query answers `BATC`; `BATCh` (any word that starts with `BATC`, in any case) is taken and changes nothing; `FRAMes` and `STANdard`, the removed frames path, are refused with `-224`. Not in a setup file. |
| `:SYSTem:PIPeline:STAGes?` | Experimental (ADR 0055): the stage clocks of the draw pipeline since the start ([ADR 0088](adr/code/0088-acquisition-and-drawing-follow-one-plan-per-screen-step-and-draw-a-record-from-one-pass-over-its-codes.md), decision 7). Per stage `<name>,<count>,<p50>,<p99>,<cpu p50>,<cpu p99>`: the median and 99th percentile of its wall time, then of its CPU time (the time its thread ran, from the thread's CPU clock), in seconds, the stages separated by `;`: `STEP` (the screen's step), `REND` (the picture drawn on the CPU; with the GPU, the last frame taken back and flipped when it was still waiting, and the new one handed to the helper), `PRES` (the CPU's picture put on the panel, and the monitor's picture) and `SHOW` (on the panel's vblank clock with the GPU, the helper's finished frame taken back and flipped between two steps), each timed once per frame on the scope; then, on the acquisition thread and timed once per batch it read, `READ` (from the call that arms the batch, or waits for one armed ahead, to its bytes in the read buffer: the wait for the trigger and the ring's fill are in its wall time, the frames the thread draws for the deposit workers meanwhile in its CPU time; only reads that delivered a batch) and `INTK` (the batch's intake after its read: the LA and raw reads of its record, the units' readings, arming ahead, decoding, the frames handed to the deposit workers and queued to the screen). A time is the top of its bucket (four a power of two), so at most a quarter above the true percentile. A stage nothing timed answers `9.9E37`. Last comes the payload of those batch reads, `PAYL,<reads>,<frames>,<bytes>`: the reads, the frames and the bytes they delivered since the start, exact and always of the same whole reads; two answers some time apart give the read cadence (reads per second), the frames per read and the payload served (bytes per second and per read). Roll and scan, hardware segments and STOP's reads are in neither `READ`, `INTK` nor `PAYL`. On a computer (`--serve`, scripts) nothing is timed and the payload is `PAYL,0,0,0`. The stages of the workers and the helper join later (docs/draw-pipeline-plan.md, step 0). |
| `:SYSTem:PIPeline:COUNt?` | Experimental (ADR 0055): the frame counters of the draw pipeline since the start ([ADR 0088](adr/code/0088-acquisition-and-drawing-follow-one-plan-per-screen-step-and-draw-a-record-from-one-pass-over-its-codes.md), decision 7): `<acquired>,<used>,<dropped>,<no buffer>,<not taken>,<filtered>,<queue full>,<obsolete view>,<unclaimed>,<in flight>,<unknown>`. Every frame the pipeline leaves out is counted under one cause: a batch the deposit workers take found no read-out buffer to swap in for the next read, so their share of it (its frames but the newest) was not drawn and its newest record went to the screen (rare: each batch of more than one frame they take is admitted and funded before its read, a buffer reserved for it; batches they do not take, without the fast path, of one frame or in the hardware average, go to the screen's queue, every record kept), or their maps or the software Average's runs the screen had not taken were at their bound; the screen takes fewer of a batch's frames and the older ones were left out; left out by the acquisition's own checks (frame 0 held across the arm, a frame whose edge is not at the trigger point, the first frame after a change of settings); the queue to the screen was full; recorded, drawn or to be drawn under settings or a mapping the screen no longer shows (at STOP the whole batches of the view stopped at that the screen has not merged count as used, not drawn, as the stopped picture is the newest record's; a batch not whole by then is left out here); left in a batch that ended before a worker claimed it. `<dropped>` is the sum of the causes in the same reply. `<acquired>` counts every frame read of a batch, every roll or scan picture published and every hardware segment read back; a frame read once more from a record already acquired (STOP's raw read of the newest frame) counts neither as acquired, nor as used, nor as dropped, whether the screen saw that record before or not: the record has its own outcome, counted where it happened (used, or left out under its cause), and one STOP read again without the number of its record adds nothing either; the deposit workers count the newest record of a batch they draw with it (a dense record of channel 1 alone), the screen's copy of it counts nowhere. `:SYSTem:STATe?` keeps its own `acquired`, `used` and `dropped`, read at another moment; its `dropped` counts the same frames, the obsolete-view ones included. `<in flight>` counts the frames acquired and neither used nor dropped yet, each read from the place that holds it: a batch the acquisition thread has counted and not handed on, the queue to the screen, the frames of batches fed to the deposit workers that nobody has claimed, the frames a worker or the acquisition thread claimed and the screen has not merged (being drawn, in their pictures or the mailbox, in runs of the software Average), and the protocol trigger's candidate record while its decode runs. The places are read in the order frames pass them, `<acquired>` before them and `<used>` and the causes after them, so `<acquired>` is at most `<used>` + `<dropped>` + `<in flight>`, equal when nothing moved while the answer was read, and `<in flight>` is 0 once the pipeline is quiet. `<unknown>` counts acquisitions whose read failed (a batch, a roll or scan read, hardware segments; not STOP's read of the record it holds): the FPGA recorded frames that were never read, how many is unknown, so they are counted per failed read, never as frames, and are not in `<acquired>`. Not yet counted, and so outside the balance: a hardware record the zone or protocol trigger refuses in software, and a protocol trigger candidate that its decode refuses, that is cancelled, or that is older than the arm (docs/draw-pipeline-plan.md, step 0). |
| `:SYSTem:PIPeline:PICTures?` | Experimental (ADR 0055): what the pictures of the screen's steps showed since the start ([ADR 0088](adr/code/0088-acquisition-and-drawing-follow-one-plan-per-screen-step-and-draw-a-record-from-one-pass-over-its-codes.md), decision 7): `<new>,<late>,<no batch>,<blank>,<unknown>,<latency count>,<latency p50>,<latency p99>,<pictures>,<records>,<records squared>,<min>,<median>,<max>,<held short>,<on-time pictures>,<on-time records>,<on-time records squared>`. Every step of the screen is counted once, under one of the first five: `<new>`, at least one newly acquired frame was drawn into its picture (a frame STOP reads again, or one only folded into the software Average, does not count); `<late>`, it kept the last picture while the deposit workers held a batch fed before the step's merge that they had not drawn and handed on yet (a picture shows a batch whole: one whose last share is drawn after the merge shows with the next step), or while newly acquired frames were only folded into the Average and wait for the next record to show; `<no batch>`, it kept the last picture with nothing waiting to be drawn, which every step while stopped does, and a step whose records the zone or protocol trigger refused; `<blank>`, it drew nothing and has no waveform to show (no channel and no logic analyser on, or no record held: the start, after Clear); `<unknown>`, a step of a recording session (Offline waveforms, SIM, take-over), whose player does not say whether it drew. `<late>` and `<no batch>` are the kept pictures, with disjoint causes. A step that draws the held record again under a new view (a time base, scale or offset changed while no record came) counts as kept. The latency is a tail of the batches the deposit workers drew: from handing a batch to them, right after it is counted acquired, to the step that merges it into the picture, one value per merge, for its oldest batch; in seconds, the top of its bucket (four a power of two), `9.9E37` while none was merged. The newest frame of a batch the screen draws itself (all but a dense record of channel 1 alone, which the workers draw with its batch), the record path and the software Average's runs carry no time stamp yet and add none (docs/draw-pipeline-plan.md, step 0). Then the records of the new pictures under minimum persistence (each the records it grades its brightness with: those of the set its step's merge took and those the screen drew itself): `<pictures>` how many, `<records>` and `<records squared>` the sums of their records, all since the start, so two answers some time apart give the mean and the spread of the pictures between them; `<min>`, `<median>` and `<max>` the records of the last 256 of them (0 before the first; the median of an even number is the upper of the two middle ones). `<held short>` is kept for scripts that read it and is always 0: no step holds a set back for having too few records. `<on-time pictures>`, `<on-time records>` and `<on-time records squared>` are the number and the two sums of those of these pictures that were on time, since the start: a picture is late when the set its step's merge took holds a batch meant for an earlier step (the earliest target step of its batches is before the step that merges it; the same rule by which the merge counts a batch late), shown a step or more after its own together with the next one and so holding the records of both; every other new picture is on time: one whose merge took a batch in its step or meant for a later one, or a set without a target, a record the screen drew itself, and the stand-in of a batch still drawn (its merge took nothing). Two answers some time apart give the mean and the spread of the pictures on time between them, without the late ones; fields 9-15 still count every new picture. On a computer (`--serve`, scripts) there are no workers: no step is late and the latency stays empty. |
| `:SYSTem:CARD?` | OOS's own: the bus timing of the boot card, `<timing>,<clock>,<max>,<source>`: the timing the SD host and the card agreed on (`DS`, `HS`, `SDR12`, `SDR25`, `SDR50`, `DDR50`, `SDR104`), the card clock in Hz, the fastest timing the device tree offers, and the evidence. A timing is named only with the source `IOS` (the host's `ios` file in debugfs, the card powered and clocked, with the clock) or `LOG` (the kernel log, clock 0: the default, debugfs is not mounted). Every other source comes with `UNKN` and says why there is no timing: `NONE` nothing to read (no `ios`, no line of an SD card in the kernel log, or the log could not be read; on a computer all of it is unknown), `OFF` `ios` shows the card powered off or without a clock, `REMOVED` the kernel log's last event on the card's host is a removal, `CONFLICT` the kernel log names a timing the device tree does not allow (compared by the device tree's capability order, not by speed: `SDR25` under a tree with only `cap-sd-highspeed` is one, although it runs as fast as `HS`), `PENDING` no timing agreed yet: the kernel log is still being read (just after the start, clock 0) or `ios` shows the card being identified (a clock below 1 MHz, given). `UNKN` with `IOS` is a powered card whose timing number is no SD one, with its clock. What is not known is `UNKN`, a clock 0. How the values are known: [boot.md](boot.md#the-boot-cards-bus-timing). |
| `:SYSTem:REPort?` | OOS's own: the problem report ([report.md](report.md), [ADR 0120](adr/system/0120-a-problem-report-is-a-redacted-bundle-the-scope-never-sends.md)) as its `report.json`, schema `oos-report` version 1, in a definite-length block (`#9` and nine digits): the version, build and release, the unit without its serial number, the state and the counters, the settings and the setup, the end of the log, the newest crash archive, every line through the one redaction (no serial numbers, addresses, names on the network or keys). No screenshot (`GET /report.tar` of the web remote has it). Within a second of the last report gathered for a remote request (this query or `GET /report.tar`) the answer is that report again, so a client asking again and again costs the frame loop one gather a second at most. Read only; answers on SCPI, VXI-11 and HiSLIP, which `net.allow` limits. Not in `ui/tests/scpi.txt`: its answer holds the hour, the uptime and times measured on the computer. |
| `:SYSTem:GRAPhics[?] CPU|GPU` | System > Graphics, the choice; `:SYSTem:STATe?` shows the GPU's times (`gpu layers ...`) only while it really draws. |
| `:SYSTem:AOUTput[?] TOUT|PFAil|OFF` | The rear AUX OUT: trigger out (the default), pass/fail where the board has the mask or the zone unit, or constant low (`OFF`, an OOS choice); all three verified on the unit (DHO924S, 2026-11-16, [auxout.md](fork/auxout.md)). The query answers `TOUT`, `PFA` or `OFF`; the interpreter refuses a choice the board does not offer with `-224`. |

The development commands below read the raw state of the scope's FPGA units next to what the software computes, for
sessions on a unit. Their answers are no stable interface. On a computer, without the units, they answer `off,...`,
`no hardware` or `AUTO` (seen on the host). How each unit's behaviour is known is on its page, and in short below.

| Command | Meaning |
| --- | --- |
| `:DEBug:SLOTs?` | Asks for one raw run of the measure unit and answers the previous request: `<request>`, then for each slot 0..7 `;<min>,<max>,<mean>` (min and max 12-bit, the mean on the 16-bit scale); `<request>;none` when the unit gave nothing, `pending` before the first answer, `no hardware` on a source without the unit. Ask twice, about 0.3 s apart. The slot map is assumed; on a DHO924S (2026-11-15) the unit answered with the levels of an earlier signal ([trigger-lockin.md](fork/trigger-lockin.md)). |
| `:SYSTem:DEBug:{UART|SERial}?` | The words of the trigger unit's UART receiver for the current settings; `off,enabled=0` without it. Its register facts are assumed, not yet verified on hardware ([hwuart.md](fork/hwuart.md)). |
| `:SYSTem:DEBug:ZONE?` | The zone unit's raw status and counters next to the software's zone filter and the frame counters; `off,...` without the unit. What the unit does with a frame is verified on the unit (DHO924S, 2026-11-16), its register facts are assumed ([hwzone.md](fork/hwzone.md)). |
| `:SYSTem:DEBug:MASK?` | The mask unit's raw counters and slot next to the software's mask test and the frame counters; `off,...` without the unit. Slot, frame count and verdicts verified on the unit (DHO924S, 2026-11-16), one time base still open ([hwmask.md](fork/hwmask.md)). |
| `:SYSTem:DEBug:MASK:MAP[?] <key>=<value>` | The comparator mapping of the mask test and the zone trigger, as `key=value` pairs separated by spaces (`domain`, `cpd`, `mid`, `shift`, `offs`, `invert`, `cols`, `range`, `skew`); the setter changes one pair, the interpreter refuses a bad one with `-224`. The checks on the unit (DHO924S, 2026-11-16) used the default mapping of then, without `skew`; `skew` defaults to 6.5, verified on a DHO804 in the fork at four time base and depth pairs and on the DHO924S at 10k from 20 us/div to 1 ms/div, one channel ([hwmask.md](fork/hwmask.md)). |
| `:SYSTem:DEBug:MASK:COLumns? [<a>[,<b>]]` | For each column a..b (default 0..9) of the loaded mask table its limits, and the lowest and highest code of the newest record in that column, as the software computes them, not read from the unit; `off` without the mask unit, `no table` without a table. |
| `:SYSTem:DEBug:DVM?` | The DVM block's latest raw reading next to the software DVM; `off,sw=<V>` without one. Result layout and units verified on the unit (DHO804, 2026-11-13; fields and lanes again on a DHO924S, 2026-11-16), the latch assumed ([dvm.md](fork/dvm.md)). |
| `:SYSTem:DEBug:DVM:LANE[?] 0..3|AUTO` | Makes the DVM block read one lane (a pair of ADC cores) while one channel is acquired; `AUTO`, the default, leaves the choice to it. That every lane carries the channel is verified on the unit (DHO924S, 2026-11-16, [dvm.md](fork/dvm.md)). The interpreter refuses another value with `-224`. |
| `:SYSTem:DEBug:CORes? [<ch>[,<cores>[,<Hz>...]]]` | The error budget of the interleaved ADC cores on channel `ch`'s native record (default 1; its first 32768 samples; never the screen record) for `cores` cores (default 8; 4 with two channels, 2 with three or four, adc-mode.md 6), from a sine on that channel (`oos_dsp::interleave::budget`, issue #335): `f=<Hz>,amp=<V>,cores=<m>,sinad=<dB>,matched=<dB>,offset=<dBc>,gain=<dBc>,timing=<dBc>,harmonics=<dBc>,noise=<dBc>`, `,extra=<Hz>:<dBc>` for each frequency given (the generator's image at 156.25 MHz - f; `NaN` when it aliases onto the fundamental), then for each core `;<offset V>,<gain>,<time s>`. `matched` is SINAD with the cores' patterns taken off. `none` without a native record or a sine. With `:ACQuire:CORes MATC` the offsets are already matched; `RAW` shows them as they come. Verified on the unit (DHO924S, 2026-11-21; the results in [adc-mode.md](protocols/adc-mode.md) 6.1); `tools/adc-budget.py` runs it over frequencies and V/div. |

## Errors and compatibility limits

Read `:SYSTem:ERRor?` until `0,"No error"`. Each read removes one queued error. The queue holds at most 20 bounded messages; overflow is -350. Errors latch their event bit once; draining old errors does not relatch it. Unsupported or failed queries reply with specific error text as well as queuing it, even when full. Legitimate pending `*OPC?` keeps its deferred response. Typical errors include -113 undefined header (the header is not known), -224 invalid parameter (a known header with a value it does not take, the value in the message), -230 unavailable analysis, -241 missing hardware, -256 missing file, -350 queue overflow, and -363 for a program message too large, an answer longer than 64 MiB or than the reply memory a client may hold, or an answer that found no room in the reply memory for 2 s beside the answers before it in its message (the rest of the message is dropped). Action queries such as `:RUN?`, `:STOP?`, `:SING?`, `*CLS?` and `*RST?` are unsupported and do not execute the action.

A Rigol script commonly needs adjustments when it assumes stock `*IDN?`, big-endian WORD assumptions, vendor-specific setup files, a full status/SRQ system, arbitrary trigger-specific subtrees, or references as physical ADC inputs. Check errors and actual readbacks after configuration. TekScope's `REMOTE:RUNStop`, `REMOTE:ACQMethod`, DATA/WFMOutpre/CURVe dialect is not implemented by these Rigol-style headers.

The canonical implementation is [scpi.rs](../ui/src/scpi.rs) and its folder [scpi/](../ui/src/scpi/), one file per subsystem, with transport details in [hislip.rs](../ui/remote/src/hislip.rs) and [vxi11.rs](../ui/remote/src/vxi11.rs) (the crate `oos-remote`). This manual records the supported subset rather than treating a matching vendor header as proof of equivalent behavior.

## Scalar identifiers

These canonical long spellings are accepted case-insensitively. Some additionally have aliases in the source.

### Standard measurement items

`VPP`, `VMAX`, `VMIN`, `VAVG`, `VRMS`, `VAMP`, `FREQUENCY`, `PERIOD`, `RTIME`, `FTIME`, `PWIDTH`, `PDUTY`, `NDUTY`, `NWIDTH`, `VTOP`, `VBASE`, `OVERSHOOT`, `PRESHOOT`, `HTIME`, `LTIME`, `BWIDTH`, `TOUTSIDE`, `NPERIODS`, `CAMP`, `CTOP`, `CBASE`, `CPP`, `CMAX`, `CMIN`, `VUPPER`, `VMID`, `VLOWER`, `CAVG`, `CRMS`, `ACRMS`, `SDEVIATION`, `AREA`, `CAREA`, `PPULSES`, `NPULSES`, `PEDGES`, `NEDGES`, `TVMAX`, `TVMIN`, `PSLEW`, `NSLEW`, `ESTUI`, `MEDIAN`, `MODE`, `LSLO`, `LINT`, `PAM0`, `PAM1`, `PAM2`, `PAM3`, `PSEP`, `BITS`, `PLLUI`, `UIWTD`, `FOLD`.

### Pair items

`RRDELAY`, `FFDELAY`, `RFDELAY`, `FRDELAY`, `RRPHASE`, `FFPHASE`, `RFPHASE`, `FRPHASE`, `RRSKEW`, `FFSKEW`, `RFSKEW`, `FRSKEW`, `SETUP`, `HOLD`, `SETHOLD`, `FSETUP`, `FHOLD`.

### Eye figures

`ONE`, `ZERO`, `AMPLITUDE`, `CROSSING`, `RISE`, `FALL`, `HEIGHT`, `WIDTH`, `Q`, `HBER`, `RECORDS`, `EDGES`, `UI`, `SAMPLING`, `TPP`, `TRMS`, `DCD`, `DDJ`, `PJRMS`, `PRMS`, `C2C`, `F2`, `F4`, `F8`, `SRJ`, `PN`, `TPRE`, `TPOST`, `PPRE`, `PPOST`, `DCCM`, `ACCM`, `XOVER`, `TNT`, `SSCPPM`, `SSCRATE`, `TJ`, `RJ`, `DJ`, `OPENING`, `SEEN`, `TJBER`, `EWBER`, `J2`, `J9`, `NPJ`.



## Additional controller commands

These commands are implemented by the same model and acquisition router above. They extend the documented subset; their presence does not imply support for every sibling command in the Rigol guide. Reference tokens in Math, decoder roles and Track cursors are OOS extensions. The primary Rigol guide covers the corresponding command families in sections 3.4, 3.6, 3.8, 3.13, 3.15–3.17 and 3.26. Explicit unsupported states return an error or the existing invalid numeric sentinel rather than a fabricated measurement.

### Channels, acquisition and display

| Command | Parameters / behavior |
| --- | --- |
| `:CHANnel<n>:POSition[?]` | Vertical position in divisions, converted through that channel's current scale. |
| `:CHANnel<n>:TCALibrate[?]` | Channel deskew in seconds; native transfer metadata remains unchanged. |
| `:CHANnel<n>:BIAS[?]` | Software channel zero-bias correction. This is not a calibration procedure. |
| `:CHANnel<n>:LABel:SHOW[?]`, `:LABel:CONTent[?]` | Label visibility and text. |
| `:ACQuire:ULTRa:MAXFrame[?]` | Supported segmented frame count. This does not claim the stock UltraAcquire capture rate. |
| `:ACQuire:SEGMents[?] <n>|OFF` | Segmented recording (OOS): the segment count, without the menu's steps; the interpreter sets a larger one than 100000 to 100000, `OFF` or `0` switches it off, another value is refused with `-224`. The query answers the count, `0` when off. Where segments are recorded is `:ACQuire:SEGMents:HARDware` (acquisition settings above). |
| `:ACQuire:SEGMents:INTerval[?] <s>` | Hardware segments: the pause after each segment in seconds; the interpreter keeps it within 0 to 10. Not yet verified on hardware ([upstream-audit.md](fork/upstream-audit.md)). |
| `:ACQuire:SEGMents:TIMes?` | Hardware segments: the trigger time of each recorded segment since the first one, comma-separated seconds, `9.9E37` for a segment without a time stamp; empty before segments are recorded. Not yet verified on hardware ([upstream-audit.md](fork/upstream-audit.md)). |
| `:DISPlay:VIEW[?] <n>` | Display > Views (OOS): show view n, 1 through the view count; the query answers the view shown. |
| `:DISPlay:VIEW:COUNt[?] 1..4` | How many views there are. |
| `:DISPlay:VIEW:MONitor[?] <n>` | The view an HDMI monitor shows in the Layout, 0 the panel's own; another than 0 needs at least two views. A value past the view count is refused with `-224`. |
| `:TIMebase:DELay:ENABle[?]`, `:SCALe[?]`, `:OFFSet[?]` | Zoom enable, seconds/div and physical center time. |
| `:TIMebase:VERNier[?]` | Boolean fine horizontal control. |
| `:TIMebase:MODE[?]` | Main/zoom/XY mode supported by the model. |
| `:TIMebase:XY:ENABle[?]`, `:X[?]`, `:Y[?]`, `:Z[?]` | XY display and channel roles; `NONE` disables the optional Z input. |
| `:REFerence:COLor[?]`, `:RESet` | Selected/explicit slot color and reference display-scale reset. Recorded samples and native timing are retained. |

Display configuration is not proof of hardware acquisition capability. Force aliases route through the active context: stored/SIM acquisition receives a software force; live acquisition requests one hardware pulse. Local mock tests verify routing/counting, not a physical FPGA outcome.

### Display settings

The settings of the Display menu, their `:DISPlay` commands and their keys in a setup file. They are declared once,
in `ui/model/src/settings/display.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ.

<!-- settings:display:begin -->
| Command | Takes | Setup key | Display menu | What it does |
| --- | --- | --- | --- | --- |
| `:DISPlay:GRADing:TIME[?]` | `MIN`, `INFinite`, or seconds, set to the nearest time of the persistence ladder; the query answers `MIN`, the seconds or `INF` | `persist` | Persistence | How long a drawn waveform stays on the screen. |
| `:DISPlay:WBRightness[?]` | a whole number from 1 to 100, set within 10 to 100 % | `intensity` | Intensity | Brightness of the waveforms; 0 is refused, a value below 10 sets 10. |
| `:DISPlay:GRID[?]` | `FULL`, `HALF`, `NONE` | `grid` | Grid | Selects the graticule and preserves accumulated measurement statistics and an armed Single capture. |
| `:DISPlay:GBRightness[?]` | a whole number from 0 to 100, set within 10 to 100 % | `grid_bright` | Grid bright. | Brightness of the graticule; a value below 10 sets 10. |
| `:DISPlay:RULers[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `grid_frame` | Grid frame | A frame around the graticule with ticks every fifth of a division; none with the grid off. |
| none | a choice of the screen's layout, not of the measurement | `density` | Density | On the Windows page: what the screen shows around the plot, the bars and cards, the plot alone, the plot over a lower pane or two stacked traces, or four panes; a change sets the windows and the lower pane up again. A setup without it takes it from its windows and pane. |
| none | a choice of the screen's layout, not of the measurement | `pane` | Lower | On the Windows page with Split: what shows under the plot, two stacked traces or a pane of the spectrum, the results, the events, the trend or the bus view. |
| `:DISPlay:COLor[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `color_grade` | Colour grade | Colours the persistence by how often a point was hit. |
| `:DISPlay:TYPE[?]` | `DOTS`, `VECTors`, `AUTO`; the query answers `DOTS`, `VECT` or `AUTO` | `dots` | Dots | Off joins the samples with lines, On draws every sample as a dot, Auto (the default) draws lines with the samples marked once they lie 8 pixels apart, and dots in XY. |
| none | a choice of the screen's layout, not of the measurement | `bar` | Bottom bar | The bottom bar as cards or as one compact line. |
| none | a choice of the screen's layout, not of the measurement | `hdmi` | HDMI | What a monitor on the HDMI port shows: the panel, the waveform alone, or a layout of its own; the menu steps to the end of the list and stops. |
| none | a choice of the screen's layout, not of the measurement | `text_size` | Text size | The size of the text on the screen; the menu steps to the end of the list and stops. |
<!-- settings:display:end -->

### The bus on the plot

The bus drawn on the plot (the Bus menu) has no remote commands. Its settings and their keys in a setup file are
declared once, in `ui/model/src/settings/bus.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ.

<!-- settings:bus:begin -->
| Command | Takes | Setup key | Bus menu | What it does |
| --- | --- | --- | --- | --- |
| none | a trace of the screen, not of the decoders | `bus_on` | Bus | Draws the bus on the plot: the words of I2C from a clock and a data line, in hex. |
| none | a trace of the screen, not of the decoders | `bus_pos` | Position | Where the bus is drawn, in divisions above the centre; the menu steps by a tenth of a division. |
| none | a trace of the screen, not of the decoders | `bus_rw` | R/W bit | Whether the address byte shows the read/write bit or only the seven bits of the address. |
<!-- settings:bus:end -->

### Measurement settings and statistics

| Command | Parameters / behavior |
| --- | --- |
| `:MEASure:STATistic:DISPlay[?]` | Statistics summary visibility. Toggling it retains accumulated observations. |
| `:MEASure:STATistic:ITEM <item>[,source[,source]]` | Add the specified standard/pair readout and show statistics. |
| `:MEASure:STATistic:ITEM? <field>,<item>[,source[,source]]` | `MAXimum|MINimum|CURRent|AVERages|DEViation|CNT` (`COUNt` alias). Current uses the configured row's own settings where applicable. |
| `:MEASure:STATistic:RESet` | Central statistics reset, including catalog/deferred accounting. It does not create an acquisition. |
| `:MEASure:SETup:MIN[?]`, `:MAX[?]` | Global default low/high thresholds in percent. Existing per-row overrides remain a separate UI feature. |
| `:MEASure:SETup:PSA[?]`, `:PSB[?]`, `:DSA[?]`, `:DSB[?]` | Phase/delay source A/B. CH/ref waveforms are supported; stock digital/Math measurement roles are not implied. |
| `:MEASure:BURSt:IDLE[?]` | Burst idle interval in seconds. |
| `:MEASure:OUTSide[?]` | `ABOVe|BELow|BOTH` outside-level measurement selection. |
| `:MEASure:NPERiods[?]` | Configured period count for relevant measurements. |
| `:MEASure:EDGes[?]` | `CLOCk|DATA` edge measurement mode. |

How the measurements show, their `:MEASure` commands and their keys in a setup file. They are declared once, in
`ui/model/src/settings/measure.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value a
command does not take is refused with `-224`.

<!-- settings:measure:begin -->
| Command | Takes | Setup key | Measure settings menu | What it does |
| --- | --- | --- | --- | --- |
| `:MEASure:INDicator[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `meas_labels` | Labels on trace | Draws the labels of the measurements on the trace; `:CURSor:MEASure:INDicator[?]` is the same switch. |
| none | a choice of the screen's layout, not of the measurement | `strip_dock` | Dock | Where the strip of results docks to the plot; the menu steps to the end of the list and stops. |
<!-- settings:measure:end -->

A command that sets something starts the statistics over when it changes what is measured: the channels, the time
base, the trigger, the acquisition, math, the DVM and the counter, the mask test and the LA. A row of the settings
tables in this file says itself what its change starts over (`Setting::resets`, `ui/model/src/settings.rs`), the same
for its command as for its menu row: the `:DISPlay` rows, `:HISTogram:TYPE`, `:MEASure:INDicator` and the `:BODE` rows
keep the statistics, and so does `:HISTogram:ENABle`, a switch on the row of `:HISTogram:TYPE`; `:HISTogram:SOURce`
sets the measurement source and starts them over. A row whose value a measurement of the catalog reads (the eye
page's BER, phase noise band, NPJ, notch and high-pass, the power page's line and switching frequency) starts them
over too. `:DISPlay:VIEW <n>` keeps them when view n shows the same measurements as the view before, over
the same window (the zoom, while the measurements read the screen).

Statistics count accepted observations. A stopped reference can have a valid current value with count0 after reset. Worker completion, polling and panning do not by themselves add observations. The existing SCREEN/NONE gate and per-row settings still determine each result; OPC does not wait for background analysis.

### Math and decoder slots

`<n>` selects an implemented Math/decoder slot; read back the configuration rather than assuming the model has the stock slot count. Math source names are `CHANn`, loaded `Rn`, and an **earlier** `MATHn`. Self/forward dependencies are rejected; an FFT/frequency-domain result cannot be used as a time-domain source. Empty references and unsupported formulas report an unavailable/conflict state.

| Command | Parameters / behavior |
| --- | --- |
| `:MATH<n>:DISPlay[?]`, `:OPERator[?]` | Enable/disable and select an implemented Math operator. |
| `:MATH<n>:SOURce1[?]`, `:SOURce2[?]` | CH/ref/earlier-Math identity, preserving native physical timing. |
| `:MATH<n>:SCALe[?]`, `:OFFSet[?]` | Math display scale and offset. An FFT's scale is in dB/div on its dB ladder in `DB`, in V/div on the volt ladder in `VRMS` (`:FFT:UNIT`). |
| `:MATH<n>:EXPRession[?]` | Root formula parser, including loaded reference names such as `R1 - R2`. |
| `:MATH<n>:FFT:SOURce[?]`, `:SCALe[?]` | FFT input and display scale, in the steps of the unit (`:FFT:UNIT`, below): dB/div, or Vrms per division; the window is below. |
| `:MATH<n>:FFT:HSCale[?]`, `:HCENter[?]` | The band the FFT shows: span and centre in Hz, or start and stop with the next row. A span keeps the centre, moved only as far as the band needs; a centre keeps itself and narrows the span; a start stays at least 10 Hz under the stop, a stop 10 Hz over the start. The band stays within 0 and 625 MHz, and a value outside is clamped without an error, as on the stock firmware of a DHO804 (verified on the unit). Until one is set the FFT shows 0 to half the sample rate and the queries answer that band (9.9E37 before the FFT has a record); a band once set stays when the time base changes. |
| `:MATH<n>:FFT:FREQuency:STARt[?]`, `:END[?]` | The same band by its start and stop in Hz (row above). |
| `:MATH<n>:FILTer:TYPE[?]`, `:W1[?]`, `:W2[?]` | Supported low/high/band-pass/stop filter and valid corner frequencies. |
| `:BUS<n>:MODE[?]`, `:DISPlay[?]`, `:FORMat[?]` | Decoder protocol, visibility, `HEX|ASCii` formatting. |
| `:BUS<n>:EVENt[?]` | Shared decode event-table visibility. |
| `:BUS<n>:THReshold[?]` | Decoder threshold in source units. |
| `:BUS<n>:DATA?` | Ready event rows in an IEEE block. `BUSY` while required decoding is pending; unavailable sources return an error. |
| `:BUS<n>:RS232:TX[?]`, `:RX[?]` | CH/ref role identities. UART decoding uses the configured primary input. |
| `:BUS<n>:RS232:BAUD[?]`, `:PARity[?]`, `:DBITs[?]` | Supported baud ladder, parity and data-bit count. |
| `:BUS<n>:IIC:SCLK:SOURce[?]`, `:SDA:SOURce[?]` | I2C clock/data CH/ref roles. |
| `:BUS<n>:SPI:SCLK:SOURce[?]`, `:MOSI:SOURce[?]`, `:SS:SOURce[?]` | SPI CH/ref roles; `OFF`/`NONE` disables optional select. |
| `:BUS<n>:SPI:DBITs[?]` | Supported SPI word length. |

Decoder headers preserve the existing `DECode` source schema, including references. Configuring an inactive decoder does not select it as the acquisition trigger. For an active Bus trigger, the decoder's actual primary input owns qualification. Required inputs must overlap in physical time; no synthetic hardware/LA input is invented for a reference. Other protocol-specific Rigol BUS subtrees remain unsupported unless listed.

### Math settings

The settings of the selected math channel that are one value each, their `:MATH<n>` commands and their keys in a
setup file. They are declared once, in `ui/model/src/settings/math.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A command sets
math channel `<n>`, the setup key the selected one (the others are `m<N>.win`, `m<N>.fc`, `m<N>.bw`). A value a
command does not take is refused with `-224`.

<!-- settings:math:begin -->
| Command | Takes | Setup key | Math menu | What it does |
| --- | --- | --- | --- | --- |
| `:MATH<n>:FFT:UNIT[?]` | `DB`, `VRMS` | `fft_unit` | Unit | The FFT's vertical unit: dBV (1 Vrms is 0 dBV, the scale in dB/div) or Vrms (linear, the scale in V/div, 0 Vrms on the bottom line). A new unit starts the FFT's scale and offset over: 10 dB/div with +20 dBV on top, or the source's V/div. |
| `:MATH<n>:FFT:WINDow[?]` | `RECTangle`, `HANNing`, `HAMMing`, `BLACkman`, `FLATtop` | `fft_win` | Window | The window the FFT multiplies the record with before the transform. |
| none | set through `:MATH<n>:FILTer:W1` and `:W2`, the corner frequencies (below) | `math_bw` | Bandwidth | The width of the band of the band-pass and band-stop filters. The menu steps 1-2-5 in periods. |
| none | set through `:MATH<n>:FFT:HCENter`, `:HSCale`, `:FREQuency:STARt` and `:END`, each of which moves the others (below) | `fft_center` | Centre | The frequency at the middle of the FFT's screen, while a span is set. The menu steps 1-2-5. |
| none | set through `:MATH<n>:FFT:HCENter`, `:HSCale`, `:FREQuency:STARt` and `:END`, each of which moves the others (below) | `fft_span` | Span | The band the FFT's screen spans around the centre; Full (0) shows 0 to half the sample rate. The menu steps 1-2-5 from 10 Hz after Full, as the stock's commands do not go below 10 Hz. |
| none | set through `:MATH<n>:FILTer:W1` and `:W2`, the corner frequencies (below) | `math_fc` | Frequency | The cut-off frequency of the low- and high-pass filters, the centre of the band filters. The menu steps 1-2-5 in periods. |
<!-- settings:math:end -->

### Track cursors, mask and histogram

Track cursor B now has its own CH/ref source: `:CURSor:TRACk:SOURce1[?]` and `:SOURce2[?]`. An unset B follows A. Sampling uses each source's native dt/t0 plus deskew and the current detail view. On points that are minimum and maximum in turn (Peak detect, min/max pair records), the cursor reads the mean of each point and its neighbour, as the decoders do. A/B readback is display-only and does not arm acquisition or enable an ADC. `YDELta` is unavailable when the two source units differ. Manual cursors still have one common source; independent manual B is not a second acquisition channel. Setting both time and voltage positions promotes the UI to XY cursors instead of discarding the other axis.

Mask commands are `:MASK:ENABle[?]`, `:SOURce[?]`, `:X[?]`, `:Y[?]`, `:CREate`, `:RESet`, `:OPERate[?]`, `:FAILed?`, `:PASSed?`, `:TOTal?`. Mask sources are physical CH roles, not reference or Math inputs. A mask needs accepted channel data; enabling a page or querying a counter does not prove a valid mask or physical pass/fail result.

The switches of the mask test, their command and their keys in a setup file. They are declared once, in
`ui/model/src/settings/mask.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value the
command does not take is refused with `-224`. The source and the tolerances are written by hand.

<!-- settings:mask:begin -->
| Command | Takes | Setup key | Mask menu | What it does |
| --- | --- | --- | --- | --- |
| `:MASK:ENABle[?]` | `ON`, `OFF`, `1`, `0`; the query answers `1` or `0` | `mask_on` | Mask test | The pass/fail test of the source against the mask. A mask needs accepted channel data; enabling it does not prove a valid mask or a physical pass/fail result. |
| none | a choice of the Mask menu that no remote command sets | `mask_stop` | On fail | What a failed waveform does: None goes on, Stop stops the acquisition. |
| none | a choice of the Mask menu that no remote command sets | `mask_inv` | Invert | Turns the mask round: the band becomes the forbidden region, and a waveform passes where it stays outside it. |
<!-- settings:mask:end -->

Histogram commands are `:HISTogram:ENABle[?]`, `:TYPE[?]`, `:SOURce[?]`, `:HISTogram:STATistics:RESult?`. Supported sources are CH roles; histogram results describe the rendered display-density distribution and current view/zoom, not an exact full-native-record population. Empty results carry invalid sentinels where no figure exists. This is the same histogram shown in the UI.

The histogram's direction, its command and its key in a setup file. It is declared once, in
`ui/model/src/settings/histogram.rs`; this table is written from there
(`OOS_BLESS=1 cargo test --locked -q settings::tests` in `ui/model/`), and a test fails when the two differ. A value the
command does not take is refused with `-224`. `:HISTogram:ENABle` and the source are written by hand.

<!-- settings:histogram:begin -->
| Command | Takes | Setup key | Display menu | What it does |
| --- | --- | --- | --- | --- |
| `:HISTogram:TYPE[?]` | `HORizontal`, `VERTical`; the query answers `HOR` or `VERT` (`VERT` while it is off) | `hist` | Histogram | The waveform histogram of the Display menu: off, vertical or horizontal. |
<!-- settings:histogram:end -->
