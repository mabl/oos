# ADR 9002: The screen keeps requests and shows effective settings on the MHO900 and DHO800/DHO900

- Status: accepted
- Date: 2026-12-20
- Category: code (amends ADR 0108 on resets; touches ui-ux and hardware)
- Decider: NixOOS owner (policy set 2026-12-19, record accepted 2026-12-20)

This number belongs to the fork's range. ADR 9001 remains proposed.

## Context

An offset set before a scale change can be lost. On unit 2, CH1 at 50 mV/div, `:CHAN1:OFFS 5;:CHAN1:SCAL 1`
gave 1 V and the reverse gave 5 V. Both answers were stable within the line, on the next line and after the
screen's step. The first command overwrote the requested 5 V with the old scale's limit. Waiting cannot fix it.

Two other examples from that run predate OOS 0045 and 0046. On CH1, 1 us/div then 1k gave 2 us/div and the
reverse gave 200 ns/div. On CH1+CH4, starting at 5 ms/div and 10M, 200 us/div then 10k gave 2 ms/div and
the reverse gave 200 us/div. Both orders now keep the time base. The old direction effect at 5 us/div belongs
to earlier builds too. The host test at `hal/src/mho/horizontal.rs:1167-1176` checks every Normal grid point:
only 1k (including Auto at its floor) at 50 ns/div and faster, and all depths from 50 ms/div up, fail.
The first group is refused by default. `OOS_MHO_FAST_1K=1`, not yet verified on hardware, admits it.

Evidence: NixOOS `docs/bringup.md`, Acquisition, unit 2, curated build `d031b24` (2026-12-18, lines 242-255)
and time-base build `96691d2` (2026-12-19, lines 276-300). The following inventory is of the fork at `30a05e16`.
The decision below sets the implementation target. No unit run establishes its results.

### Where a setting changes today

`ui/src/scpi.rs:751` calls `ui/src/ui/acquire.rs:628` after each successful remote setter. The step and Auto
set-up also apply the board's holds (`acquire.rs:671`, `ui/src/ui/autoset.rs:498`). On the own path,
`ui/src/board/mho/mod.rs:248-266,490-520` writes the result back, remembers the time base, mode and holdoff
and names the changes in a toast. The owner can still refuse a request, for example on missing calibration
(`ui/src/board/mho/own.rs:800-815`, `follow_after_boundary`). Its status line reports that failure separately.

Bare line numbers below refer to `ui/src/board/mho/mod.rs`. A three-command loss means set a value, impose
a limit, then remove it: the value stays lost. Moving the write after release gives a different result.
Fixed limits can discard a request even where reordering commands within one start makes no difference.

| Setting | Where and what happens today | Order or loss |
|---|---|---|
| Channels on/off | 956-963: restore the started mask | None within the fixed layout |
| Trigger source | 948-955: reject reference, LA or unacquired input; use an active analog source, falling back to the start's source | Fixed layout; changing the active source can change the level limit |
| Trigger type | 1037-1039: types outside Edge and Pulse become Edge | None for build support |
| Pulse condition | 1040-1045: Off or Out becomes Greater while in Pulse | Yes, lost across entry and exit |
| Layout and mode | 964-966, `hal/src/mho/first_frame/grouped.rs:20`: three or four inputs take Normal only | None within the fixed layout |
| Explicit depth and lanes | 969-976: unsupported selector becomes 10k; lane maxima 100M/50M/25M | None for fixed lanes |
| Explicit depth and unit | 894-902,986-989: deepest selector within the wire-lane ceiling | None for a fixed unit and layout |
| Auto and unit | 906-920,995-1000,1016-1018: replace Auto by a selector if its prepared depth exceeds the ceiling | Yes, lost on a time-base excursion and return |
| Average depth | 977-985,1055-1063: provisional 50M alone or 25M paired; discard the cut if Average fails | Yes, a cut can survive leaving Average |
| Time base | 996-1015: search onward then nearest at the current depth, excluding high-rate fallback | Yes at the fast depth boundary; no interior gap or direction effect on today's Normal grid |
| Rate and Pulse | 992-994,1064-1068, `hal/src/mho/horizontal.rs:144-155,365-385`: only a Stray-ready single Normal Edge can take 1 GSa/s; Pulse leaves that cell, Normal can use 500 MSa/s | Rate is derived again; earlier position and offset cuts can survive |
| Mode at the record | 1029-1036: uncovered Peak, High res or Average becomes Normal | Yes, mode first at an incompatible depth is lost even if the next depth fits |
| Band at 1 GSa/s | 1020-1021,1175-1177: `bw_held` forces 20 MHz on every channel, retaining supported requests | Reversible, including edits during the hold |
| Other bandwidth limits | 1206-1209: active input with a nonzero limit other than 20 MHz goes to Auto (full) | None for build support |
| Scale | 1188-1202: replace a fine scale by the next covering grid key, bounded at the ends | Fixed grid; can affect offset and level |
| Coupling | 1203-1205: active DC50 becomes DC at 1 MOhm | Safety restriction |
| Shared offset clamp | `ui/model/src/model/channels.rs:100-115,229-234`, `ui/src/scpi/dispatch.rs:916`, `ui/src/ui/acquire.rs:609`: both families lose volts to the DHO table (2/12/56/550 V times probe) | Yes, scale or probe first changes the result |
| Own-path offset | 1210-1223: active channel's calibrated limit by gain and band, converted through the probe | Yes, scale, probe or band can discard volts |
| Trigger level | 1159-1173: source scale, probe and offset, within 4.5 divisions of centre (zero for AC trigger coupling) | Yes, level before scale can stick at 0.225 V |
| Position | 779-808,1022-1028: inside the record at the sample period, rounded back to representable seconds | Yes, position before depth and time base can stick at 9.998 us |
| Segments | 1049-1051: zero in High res or Average | Yes, lost across entry and exit |
| FPGA Average | 1052-1054,1106-1109: enable on entry and override disable in Average | Yes, disable lost across entry and exit |
| Holdoff | 516-519,1133-1147: minimum 8 ns, excess restores last value. `hal/src/mho/first_frame/timing.rs:11-24` reserves 1 s for record and AUTO plus a 10 ms poll from the 2 s wait, leaving 990 ms | Yes, depends on last accepted value |
| LA | 1046-1048: off | None for build support |

Host evidence in `ui/src/board/mho/own/tests/remote_holds.rs`: lines 164-188 compare line splits, 410-438
compare offset, probe, level and position, 446 tests preserved time bases, and 561-689 cover both mode orders,
including the mode held against the starting depth. `mod.rs:1539,1605,1778-1876` covers ceilings, dependent
limits and bandwidth recall. On unit 2, CH1 at 1 us/div and 10k, Pulse read back 500 MSa/s without the band
hold and Edge restored 1 GSa/s with it (bringup line 279, answers recorded, only errors asserted). The L4 row
records a refused 1 s holdoff leaving 1.5 ms. The lowered memory ceiling is host evidence.

## Decision

**Keep the last request for each setting separately. One pure function of the requests and current board context
computes the nearest admitted settings for both families. The screen shows what is effective, marks each hold
and restores the request as soon as it fits.** This replaces the per-command policy retained on 2026-12-18.

### Ownership and edits

- `Ui` owns a separate request model with presence per field. `ui.m` stays effective. One edit entry accepts
  typed writes from settings rows (ADR 0043), hand-written setters, `cmd::run`, keys, knobs, touch, Auto set-up,
  defaults and recall. Record every accepted write, even if equal to the effective value: writing 1 V while
  5 V is held at 1 V cancels the 5 V request. A diff against `ui.m` would miss that edit. Invalid commands
  leave requests alone. Run state, receipts, generations and observations stay with the live session.
- Absolute writes to distinct fields commute. Repeated writes take the last value. Relative operations read
  the old **request** and write all their results there. This includes `keep_expand_point`
  (`ui/model/src/model/acquisition.rs:68-80`), Expand GND rescaling (`ui/src/scpi/dispatch.rs:843-859`,
  `ui/src/ui/menu_actions.rs:418`, `ui/src/ui/numpad.rs:153`) and `order_trigger_levels`
  (`ui/model/src/model/trigger.rs:377`). These edits can intentionally depend on sequence. Knobs step the
  request through every time base, including steps shown held. Screen-only `tfine`, zoom and stretch of a
  stopped record follow their requests.
- On the MHO900 take a consistent snapshot of the started mask and source, unit limits, calibration limits by
  channel and band, Stray readiness and seed state. At hand-over `own::seed` (`ui/src/board/mho/own.rs:89-125`)
  supplies start values only for absent requests, as at first boot without a setup. Preserve explicit defaults,
  saved requests and edits across restart. Keep the owner unarmed until seeded. Recompute after each accepted
  edit before the next query, and every step even without edits: readiness, `own::LIMITS` and `own_seeded`
  can change independently. Evaluation reads no atomics, previous holds, clock or knob direction.
- The screen publishes only the effective acquisition plan through `Mho::want`. `own_held_want`, the preview
  and Single edit comparison use that same result. The owner independently checks admission and calibration;
  failure remains a visible refusal. Never arm on missing required data or substitute nominal calibration
  for a refused unit entry. Drawing and measurement keep their effective readers.

### Evaluation order

Return effective settings, a hardware plan and a stable list of differences with reasons. The DHO branch uses
its own front-end offset table with the effective input scale and probe. Remove both destructive calls to
`clamp_offsets`; the MHO branch uses only its own limits. It resolves dependencies in this order:

1. Apply the fixed layout and resolve the trigger source, then trigger type and Pulse condition. Preserve an
   unacquired input or source request until a user restart. With live channel-set changes, offer an explicit
   **Restart on CHx+CHy** from the held message. A setter never restarts acquisition on a different mask.
2. Resolve coupling, the gain grid and supported bandwidth choices. For an in-range fine vertical scale choose
   the nearest covering gain for the hardware and draw at the requested scale. This is a display transform,
   with no hold. Today 50.65 mV/div becomes 51 mV/div in the model (`mod.rs:1360-1363`), so both `Mho::want`
   (157) and drawing (`ui/src/drawpipe.rs:173`, `ui/src/ui/bars.rs:635`) use 51. Split the gain key in the
   plan from the effective display scale and `:CHAN1:SCAL?` (50.65). Use actual gain for calibration and
   hardware limits. Scales outside the range still get a named hold.
3. Filter depths by wire lanes, then unit memory. Prefer the requested selector where admitted; otherwise use
   the admitted depth with the smallest absolute difference in points, choosing the smaller record on a tie.
   Keep Auto distinct. Check mode against layout, then derive candidate rate cells
   from mode, trigger and readiness. Pulse excludes 1 GSa/s. Keep stock's rate where admitted and Normal's
   500 MSa/s fallback. Never enter 1 GSa/s by fallback. Keep existing qualification gates.
4. **Time base wins.** At the requested step try the requested depth or Auto record, then search all allowed
   selectors, larger as well as smaller, before moving time base. Use Normal coverage as the feasibility test.
   At 50 ns/div with 1k, try 10k: where admitted, keep 50 ns/div and mark depth held. The same applies to
   Auto's 1k floor. Only if no depth fits, choose the nearest covered time base by absolute log ratio, faster
   on a tie, repeat depth selection there and name the time-base hold. Today 50 ms/div gives 20 ms/div.
   A ceiling allowing only 1k can still force a slower step at the fast end: 100 ns/div with standard cells,
   or 200 ns/div if 100 ns/div would select 1 GSa/s by fallback. With `OOS_MHO_FAST_1K=1` (off by default,
   ADR 0010) 1k stays at 50 ns/div and faster, in batches shortened to one read. Those reasons go away as the
   capture deadline and batch size limits are removed. If no safe view exists, refuse acquisition.
5. Test the requested mode on that time base, applying Average's provisional bound only to its candidate.
   If unsupported, discard the entire candidate and compute once from the original requests in Normal,
   including cells, depth and time base. Never iterate. Normal covers the same time-base steps with either
   cell set for each admitted depth (pin the grid property above); changing cells can change rate and record
   length. Normal is terminal. Account for Auto's prepared size when testing feasibility, then enforce the
   chosen mode's Auto ceiling on its actual record, using the deepest fitting selector if over. Check the
   resulting view within the ceiling before accepting the candidate. A failed candidate leaves no holds behind.
6. Apply the final 1 GSa/s band to every input, then offset limits, source level and horizontal position using
   the final record. Resolve segments, FPGA Average and holdoff last. On the own path reject holdoff outside
   8 ns through 10 s with `-222`; the internal default zero denotes the minimum. Keep requests above 990 ms
   through 10 s held at 990 ms, including in Normal sweep. Timer tick encoding belongs to the hardware plan.

**Holdoff clarification (2026-12-20).** The zero exception in rule 6 includes public SCPI writes. Earlier
OOS accepted `:TRIG:HOLD 0`, and stock read back 8 ns for zero on unit 2. Keep zero as an alias for the
8 ns minimum in both SCPI and setup files. Reject nonzero requests below 8 ns.

`fit_platform` (`ui/src/platform.rs:31-73`) still handles absent counter, LA, generator and physical inputs,
and its 50 Ohm scale cap (38-44). Board feature checks stay outside evaluation. **Never enable or persist
50 Ohm.** On the own path `:CHAN:IMP FIFT` (also `:CHAN1:IMP FIFT`) has no header (`-113`).
The existing `:CHAN1:COUP DC50` spelling
(`ui/src/scpi/dispatch.rs:868-878`) stays at DC 1 MOhm with a refusal notice until supervised operation exists.
Discard any such intent even for inactive inputs. Save and recall DC, including legacy files and restarts.
Any future supervised entry requires a fresh explicit action.

### Display, SCPI and operations

Show effective values with the request and a held mark, including the reason in the settings detail. For modes
show the selection first, for example **High res (held: Normal)**. Keep the `not applied:` line for newly
held settings, once per transition. Persistent marks survive toast expiry. Keep owner errors separate.

Setting queries answer effective values immediately, including `:CHAN1:OFFS?` and `:ACQ:TYPE?` (`NORM` in
the example). A valid held write queues no error. A read-modify-write program that writes back the effective
answer makes it the new request. The existing setup interfaces, including `:SYSTem:GET?`, save, restore and
report requests only, preserving session-only exclusions. Treat legacy stored values as requests. A separate
topic will define `*SAV` and `*RCL` handlers, slots, storage and errors.

`:SYSTem:HELD?` returns one quoted ASCII string. Use `""` for none. Sort by canonical uppercase short absolute
SCPI header with channel number and no `?`. Separate rows with semicolons and fields with commas:
`":ACQ:TYPE,HRES,NORM;:CHAN1:OFFS,5,1"`. Each row is header, request, effective. Use scalar SCPI tokens,
base units and the usual numeric precision, `AUTO` for the selector. For settings without a header use
`@` plus the setup key. Restrict fields to delimiter-free tokens. List each differing setting once, even
when several limits apply. This query reads the next capture's settings.

In STOP distinguish the request, the effective settings for the next capture and the record on screen.
`:ACQ:SRAT?` and `:ACQ:MDEP?` state the retained record where present (G-ACQ-69). Use `:WAV:PRE?` to scale
its samples. In RUN use the current frame for the effective request, or `own::preview` before its frame arrives
(`ui/src/ui/offline.rs:195-247`, `ui/src/board/mho/own/tests/stop.rs:639,734,815,890`).

Amend ADR 0108: compare the whole effective model, including Single qualifiers and effective acquisition plan,
excluding request metadata and hold notices. If unchanged, repaint marks only. Keep statistics, Average
accumulation, an armed Single, its receipt, counted claim and generation. Today `apply_settings_edit`
(`ui/src/ui/menu_actions.rs:774-786`) clears statistics for a Statistics edit regardless. On effective change
use the row's reset scope and existing Single rules. Explicit actions retain their effects. `*OPC?` fences the
current finite operation, including an existing Single or STOP acknowledgement. A held-only edit neither
completes that fence nor creates another. Intermediate effective changes can start work; order independence
concerns final settings, not the capture history between commands.

### Next boot

Publish a validated boot selection separately from the request setup. Use the requested mask and source if
the start accepts both; otherwise publish the validated started layout and source. Today an off source can
make `ui/src/ui/startup_store/selection.rs:22-36` return no selection. A refused request must never prevent
the next boot. Publish under the existing lock with the digest of the setup actually written
(`hal/src/mho/start_inputs.rs:4-11`). Never reuse a stale record. Retain normal first-boot defaults without a
setup. Keep malformed input and hardware checks strict.

## Alternatives

- Keeping requests in `ui.m` simplifies writers but makes existing consumers silently read unavailable settings.
  At the baseline there are 333 `.tscale`, 285 `.offset` and 269 `.trig_level` references across the UI and
  model, including tests. Routing writes through one entry leaves the default readers safe.
- Per-command clamping gives prompt answers but destroys intent. Deferring it to the next step introduces stale
  answers and leaves the same loss between lines. A separate DHO policy would isolate the port but keep two
  offset rules on the MHO path.

## Consequences

The cost is a second set of settings, explicit write routing and evaluation every step. Keep records and session
state out of the request copy. Budget roughly 100-300 changed production lines per implementation commit plus
tests and documentation, splitting writer migrations by setting group where needed. This is a planning estimate.

### Compatibility and bench expectations

- In `next-main.py` `remote()`, CH1 offset before scale changes from 1.0 to 5.0 V, level before
  scale from 0.225 to 3.0 V, and position before 20 ms/div and 100M from 9.998 to 99,999.994 us. Repeat in
  reverse order, within the line, before the next step and after it. Stock gave 20 V (offset carried in
  divisions) and 0.225 V respectively on unit 2 (G-ACQ-76). OOS defaults to keeping volts. At the lane's
  maximum rate the stock system keeps Peak selected. OOS answers the effective mode.
- Replace the old 1k/50 ns expectation where 10k fits. Check restoration on returning to a covered step,
  holdoff saturation instead of the last holdoff, and automatic mode and depth recovery. Keep the validator's
  covered High res case (`tools/scpi_validate.py:426-427`); add a separate uncovered `NORM` and release case.
- DHO `tools/device-test.py:989-1004`, `offset_stays_in_the_scale_range`, must still read 2.0 V at 50 mV/div
  after requesting 3 V at 100 mV/div. Return to 100 mV/div before clearing offset: expect 3 V where the old
  clamp left 2 V. Check both orders, probe changes and explicit write-back of 2 V.

### Test contract

Use the seeded xorshift64* in `hal/src/hostile/gen.rs:24-58`, already included by `ui/src/hostile.rs:16`
(ADR 0047, no added crates, ADR 0013). Generate below, at and above each boundary, including adjacent floats,
grid gaps, caps and ties. Cover all 15 masks and each active source, inactive requests, Stray ready and absent,
standard and lowered memory, absent, nominal and synthetic unit offset tables, and DHO channel counts, sources,
probe ratios and gain thresholds. Include readiness changes with no edits.

For each assignment set, permute independent writes and vary grouping, one SCPI line or several, steps between
commands or none, and `cmd::run` equivalents. Compare with an independent last-write-per-field map. Model
relative edits sequentially in separate tests. Assert equal effective settings, plans and ordered holds for
equal final requests. Re-evaluating the effective model yields the same effective values. The held set equals
exactly the differing setting fields after canonicalization. Removing a limit restores the request unless another
limit still binds. For every admitted seeded MHO result the simulated owner accepts the plan and `own::preview`
is `Some` with matching rate and depth. Test unavailable contexts as refusals separately.

Print the seed, context and smallest reproducer found by dropping commands. Replay fixed witnesses for a `const`
table of known differences between legacy paths and the oracle. Fail on any unlisted divergence and on a listed
witness that stops diverging. Remove entries with their fixes. The pure function itself has no exemptions.

### Staging

Each numbered change is independently green, with focused tests across layouts and sources in both orders.
Include the affected protocol, SCPI, wiki, changelog and bench expectations with each visible change.

1. Remove `held().tscale` and use nearest time base at fixed depth. Pin today's unchanged grid, equality of
   Normal coverage across cell sets and the future tie rule with a synthetic gap.
2. Replace `held().holdoff` with a retained session holdoff request, range errors and deterministic wait-budget
   cap. Keep the screen showing the effective value until the held marks land.
3. Extract the shared pure evaluator and property tests alongside the old path. Derive Average enable from
   effective mode, eliminating the need for `held().acq` in the evaluator.
4. Protect next-boot selection and sanitize DC50 across setup, recall and hand-over before retaining requests.
5. Introduce request storage, presence and one edit entry. Seed only missing fields. Keep `ui.m` effective,
   initially showing effective values until marks land. Migrate writers in small groups with legacy comparisons.
6. Amend ADR 0108 reset handling in menu and SCPI; test unchanged effective settings, Single, Average and fences.
7. Route DHO offsets through the evaluator and remove the DHO clamp from MHO writes and steps.
8. Resolve MHO mask, source, trigger type, Pulse, coupling and supported bands. Keep feature checks separate.
9. Give time base priority over depth, including lane and unit ceilings, Auto, rate cells and the 1k batch limit.
10. Resolve mode coverage, Average bound, segments and FPGA Average; recompute Normal from original requests.
11. Derive the 1 GSa/s band, calibrated offsets, level and position from the final view. Retire destructive holds
    and route owner, preview and Single comparison through the same plan.
12. Separate covering hardware gain from fine display scale; compare rendering, labels, queries and waveform units.
13. Save, recall and query requests through existing setup interfaces; test changed context and legacy setups.
14. Add held marks, transition notices and `:SYSTem:HELD?` with `ui/tests/scpi.txt` coverage. Require zero
    remaining legacy differences. The explicit restart action follows with live channel-set changes.

## References

- ADR 0013, ADR 0043, ADR 0047, ADR 0108, ADR 9001; `docs/scpi.md`, `docs/protocols/mho-acquisition.md`.
- NixOOS `docs/bringup.md`, Acquisition; `docs/mainline-gaps.md`, G-ACQ-69, G-ACQ-73, G-ACQ-75, G-ACQ-76
  and G-ACQ-78. Code and host test references above use `30a05e16`.
