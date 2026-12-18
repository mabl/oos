Changed:

- MHO900: the own path keeps a time base whose rate gives a fraction of a sample per pixel, or less than one, at the
  stock system's rate, where it moved the time base: 1k at 500 ns/div, 1 us/div and 5 us/div, 10k at 5 us/div and 100k
  at 50 us/div. It transfers the smallest whole number of samples per pixel that covers the screen, a window wider
  than the screen, and draws it on the host, where FPGA interpolation would otherwise apply. Host-tested only
  ([what is covered](docs/protocols/mho-acquisition.md)).
