Added:

- The MHO900's model, serial and MAC from its own `vendor.bin`, using the unit's FPGA DNA log
  at `/rigol/data/cal_tmp_hex.log`: the assumed MHO954 gives way to the unit's own model and its caps. The file
  is taken only whole: a damaged record, a repeated one or wrong padding refuses all of it.
