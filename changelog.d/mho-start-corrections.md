Changed:

- MHO900 test build: the start from a snapshot reads the clock chip's lock and pulses its SYSREF reset before the
  table, the generators' serial DAC link is set up by the generators' start, the zoom offsets and gains go to the
  addresses the stock system writes, and the front ends' status read is 16 bits; one program drives the acquisition
  board at a time, and System info shows the start's warnings beside its result
  ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
