Fixed:

- On the MHO900 own path, `:WAVeform` RAW (and MAXimum while stopped) reads the record the scope took, not the part
  of it the screen received: a 10k record at 10 us/div gives 10,000 points from the stopped record instead of the
  5,000 of the screen's window, and four inputs of 1M at 200 us/div 1,000,000 points each instead of the screen's
  3,600. The record is readable as soon as `*OPC?` reports a Single complete, its origin follows the trigger point the
  screen accepted, and a whole record keeps the scale it was taken with when the scale is changed in STOP. With
  Average or High Res such a record cannot be read back and RAW reports 0 points ([SCPI](docs/scpi.md)).
