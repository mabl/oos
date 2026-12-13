Fixed:

- On the MHO900 own path at 1 GSa/s, the offset and the trigger level are checked against the limits of the 20 MHz
  band the input acquires with, not those of the full band. Each input's requested bandwidth limit, inactive inputs
  included, applies again below 1 GSa/s instead of staying at 20 MHz, and a saved setup keeps it
  ([MHO900](docs/mho.md)).
