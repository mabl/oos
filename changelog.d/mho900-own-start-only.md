Added:

- MHO900: acquisition starts only through OOS's own path. The screen does not offer the generators,
  the logic analyser, the frequency counter, the self-calibration
  (their `:COUNter` and `:CALibrate` commands are refused as on a model without the hardware), Roll or 50 ohm on the
  MHO900 until each is rebuilt on the own path ([What OOS does not drive](docs/mho.md#what-oos-does-not-drive)).
- MHO900: the bring-up and the own start write OOS's own clock table, composed from the clock chip's data sheet; they
  refuse hardware codes 1 and 2, for which OOS has no table, and straps that read another code than the one given,
  before anything is switched on ([Hardware codes](docs/mho.md#hardware-codes)).
