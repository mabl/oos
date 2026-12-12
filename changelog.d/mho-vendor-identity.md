Added:

- The MHO900's model, serial and MAC from its own `vendor.bin`, whose keys come from the FPGA DNA the stock software
  keeps in `/rigol/data/cal_tmp_hex.log`: the assumed MHO954 gives way to the unit's own model and its caps. The file
  is taken only whole: a damaged record, a repeated one or wrong padding refuses all of it.
