# ADR 0108: A setting states in its row what its change starts over, and the menu and SCPI follow it

- Status: proposed
- Date: 2026-12-07
- Category: code
- Amended by ADR 9002 (2026-12-20) for acquisition requests on the MHO900

## Context

ADR 0043 made a setting one row of a table and left what a change sets off on the screen with the caller. The callers
did the same thing for almost every row: `settings_changed`, which draws the picture anew, re-arms a Single and clears
the measurement statistics. The rows that should not clear the statistics were hand lists in two places: the grid in
the SCPI interpreter's `setting_cmd`, and grid style, strip dock, window layout, the bus rows, the Bode rows, HW
average and HW segments in the menu's `setting_adjust`, each with an early return. The lists did not agree: the Bode
commands cleared the statistics over SCPI and kept them in the menu, HW average and HW segments the other way round.
A change of the lower pane, of the grid brightness or a switch of views cleared statistics that nothing about the
measurement had made wrong, and the owner decided that a change which does not affect the measurement keeps them.

## Decision

Every row of the settings table declares what its change starts over (`Setting::resets`): `Statistics` (what is
measured changes: the picture, an armed Single and the measurement statistics), `picture` (how it is shown changes:
the picture and an armed Single, the statistics stay) or `nothing`; the two that keep the statistics carry the reason.
Each table names its default (`RESETS`, with its reason) and its rows take it explicitly or state their own. The menu
row and the SCPI command of a row both pass the row's scope (`Ui::settings_changed_by`, `Ui::mark_changed_by`);
there are no lists of exceptions beside the table.

### MHO900 acquisition requests (ADR 9002)

On the live MHO900 own path, apply the scope once the edit changes effective settings. Compare the whole
effective setup, including the acquisition plan, trigger source, segments and zones. Leave out request history,
hold notices, receipts and acquisition counters. A menu choice, panel step or SCPI setter can replace a request
while the same limit still applies. Keep the statistics, Average accumulation and any armed Single, including
its receipt, generation and counted claim. A pending `*OPC?` still waits for the same Single or STOP acknowledgement.

For example, picking Full at 1 GSa/s while the input stays at 20 MHz used to clear statistics. It now keeps
them. A time-base change that releases the limit still uses the setting's scope. Choosing a source that the
start holds on the same input used to cancel Single. It now keeps Single if the restored levels and all other
effective settings stay the same. A change between active trigger inputs still starts a new Single.

Compare successive commands separately. Explicit actions such as CLEAR, RUN, STOP, Single and Force retain
their effects. The rule leaves DHO reset behavior unchanged.

## Alternatives

- **Two values, Statistics and Nothing.** Rows that went through `settings_changed` and only change the look
  (persistence, colour grade, the lower pane) would either keep clearing the statistics or also stop redrawing and
  re-arming, which is a change of the picture nobody asked for. The middle value keeps everything but the statistics.
- **Keep the lists and test that the menu and SCPI agree.** The test would have to know every exception in both
  places, which is the information the row now holds.
- **An `Option` with the table default filled in at run time.** A row could then be left without a scope; a required
  field makes a forgotten one a build error that names the file and line.

## Consequences

- A new setting states its scope with its row (CONTRIBUTING, "A new setting"). It does not build without one;
  `ui/model/src/settings/tests.rs::every_row_is_complete` fails on a row that keeps the statistics without a reason,
  `ui/src/ui/setting_items.rs::a_row_resets_alike_in_the_menu_and_over_scpi` on a menu row and a
  command that start over different things, and
  `ui/src/ui/setting_items.rs::a_row_a_measurement_reads_starts_the_statistics_over` on a row that a measurement
  reads (the settings key of its module, `MeasModule::settings`) and that is not `Statistics`.
- The tables of what is measured (acquisition, channel, trigger, time base, math, LA, DVM and counter, mask) default
  to `Statistics`, and so does the eye table, whose fields the jitter measurements of the catalog read (its Place is
  `nothing`); display, histogram and the measure view rows to `picture`; bus, Bode, spectrum and power to `nothing`,
  except the power page's line and switching frequency, which the power measurements of the catalog read
  (`Statistics`).
- A command that sets a row another way than its own command (`:HISTogram:ENABle` beside `:HISTogram:TYPE`) passes
  that row's scope too (`Scpi::set_arg_by`).
- The settings that are not rows yet (V/div, time/div, sources and the like) still call `settings_changed` and use
  the Statistics scope; they get a scope when they become rows. Their SCPI paths in `model_cmd` mark every change as
  `Statistics`, which the agreement test holds true for the rows routed there.
- A view switch is no row: it keeps the statistics when the view shows the same measurements over the same stretch of
  the record, because the statistics rows are by position of the measurements shown, and a view's zoom window is what
  they read while the gate is the screen (`measurement_bounds`).
- Resets of other results (spectrum averaging, the eye pool) stay with the item that does them, beside the scope.
- Worth a second look when a row needs a scope between these three (a setting that changes the statistics of some
  measurements only).

## References

ADR 0043, ADR 0046; `ui/model/src/settings.rs` (`Resets`), the tables in `ui/model/src/settings/`,
`ui/src/ui/menu_actions.rs` (`settings_changed_by`), `ui/src/ui/setting_items.rs`, `ui/src/scpi.rs`
(`setting_cmd`), `ui/src/ui/views.rs`; `wiki/Measurements-and-Analysers.md#statistics`.
