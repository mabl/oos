Added:

- MHO900 test build: OOS's own start of the acquisition board, without any recording of the stock system, for CH4 on
  hardware code 3 (`oos-mho-live --own`, at boot only when `/oos/mho-own-start` is there): the clock chip, the front
  ends from their efuse and the unit's calibration files, the ADCs' start with the data lines trained at every start,
  then the screen follows CH4's scale, offset, coupling, 20 MHz limit, trigger level, time base, depth and position.
  From the NixOOS project; verified on one MHO984, not yet on the testers' units. The start from the unit's own
  snapshot stays the default ([MHO900](docs/mho.md)).
