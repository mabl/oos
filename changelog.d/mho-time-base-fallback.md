Fixed:

- MHO900: holding Slope to Edge could switch to 1 GSa/s when the screen moved the time base. With one input,
  Stray ready, Normal and 1k points, 50 ns/div now gives 200 ns/div at 500 MSa/s. The screen checks the
  original time base with the effective trigger and mode ([MHO900](docs/mho.md)). Host-tested only.
