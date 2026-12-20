Changed:

- **MHO900: the time base takes priority over memory depth.** At 50 ns/div in Normal, 1k or
  Auto takes 10k at 500 MSa/s where 10k fits. The screen keeps the requested depth and restores
  it when possible. A pair with standard limits takes 50M for a 100M request in Normal at
  20 ms/div. Host-tested only ([SCPI](docs/scpi.md#channels-timebase-and-trigger)).
