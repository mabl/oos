Fixed:

- `:SINGle`, and `:TRIGger:SWEep SINGle` while the scope runs, open one operation for `*OPC?` once the command is
  accepted; they opened two, and a refused command opened one ([SCPI](docs/scpi.md)).
