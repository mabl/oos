Changed:

- On the MHO900, `oos-mho-live` (off, a start by hand and the start at boot) goes on only after a screen on the
  acquisition board has ended, as oos-ui's new supervisor `oos-ui-loop` saw, and after the own acquisition's release
  was confirmed by that supervisor's exit status. A release that is not confirmed is reported, and `oos-mho-live`
  then refuses until the unit starts again. A start by hand no longer waits a fixed 4 s ([MHO900](docs/mho.md)).
