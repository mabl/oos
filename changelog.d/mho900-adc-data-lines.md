Added:

- MHO900 test build: the ADCs' data lines are calibrated at every start, which ends the single samples far off the
  signal (at the centre line of the screen, at 500 MSa/s and in peak detect); `/oos/mho-adc-lines-off` leaves it out
  ([MHO900](docs/mho.md)).
