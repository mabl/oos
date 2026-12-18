Added:

- MHO900 own acquisition prepares 1 GSa/s Normal for one 1 MΩ input, with the analogue 20 MHz limit and the FPGA
  FIR bypassed. It reports uncorrected interleave when the unit has no calibration file for the input and refuses
  a present but invalid file. This path is not yet verified on a scope.
