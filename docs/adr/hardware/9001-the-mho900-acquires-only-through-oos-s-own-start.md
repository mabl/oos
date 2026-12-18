# ADR 9001: The MHO900 acquires only through OOS's own start, from OOS's own source

- Status: proposed
- Date: 2026-12-14
- Category: hardware (touches ADR 0010, ADR 0013, ADR 0015, ADR 0028, ADR 0030)

This record carries a number of the NixOOS fork's own range, from 9001 up, so it never collides with upstream's
sequence; upstream gives it its next number when it takes it.

Once accepted, this record supersedes ADR 0028, the platform port without acquisition.

## Context

The MHO900 needs board initialization, ADC alignment and calibration before the screen can use a frame.
An earlier build reaching a given rate does not qualify another start sequence at that rate.

## Decision

Use one acquisition path. OOS initializes the board, trains the data lines and computes the settings
for each acquisition from the requested setup and the unit's calibration. Only enable functions whose
implementation has been verified on a unit (ADR 0010). At boot, require `/oos/mho-own-start`.
Use the unit's calibration, vendor.bin and FPGA image (ADR 0009). Refuse hardware codes 1 and 2
before switching on the board because OOS has no clock table for them.

Owners reported measurements in issues #4, #248 and #491. The OOS start ran on an MHO984
([MHO900](../../mho.md)).

## Alternatives

Supporting a second start sequence would require separate checks for alignment, calibration and
every transition between settings. A successful check on one path would say little about the other.

## Consequences

At this stage the generators, counter, logic analyser, Roll, self-calibration, 50 ohm and rates above 1 GSa/s remain
unavailable. The screen must refuse unsupported settings. Retain the earlier measurements as historical
observations and qualify each new feature on the path that will drive it.

## References

- docs/mho.md ("OOS's own start", "What OOS does not drive", "Hardware codes"); docs/protocols/mho-acquisition.md
- `fpgad/src/mho/own.rs`, `ui/src/board/mho/own.rs`, `hal/src/mho/first_frame.rs`, `hal/src/mho/bringup.rs`
  (`check_clock_code`), `hal/src/mho/identity.rs` (`settle`), `rootfs/board/mho/bin/oos-mho-live`
- ADR 0028 (the platform port, superseded by this record once it is accepted), ADR 0010, ADR 0013, ADR 0030.
