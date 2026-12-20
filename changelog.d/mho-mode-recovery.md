Fixed:

- **MHO900: Peak, Average and High res return when the record allows them.** A mode
  requested at an incompatible depth could stay in Normal after a depth change.
  The screen keeps the mode, segment count and FPGA Average preference. It accepts
  `:ACQ:AVER:HARD OFF` and still uses the FPGA throughout Average. Host-tested only
  ([SCPI](docs/scpi.md#acquisition-settings)).
