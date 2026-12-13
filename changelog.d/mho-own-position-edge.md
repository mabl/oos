Fixed:

- On the MHO900's own path a horizontal position beyond a deep record (20 ms/div with 100M, `:TIMebase:OFFSet 0.2`)
  is held to the nearest position inside it the acquisition takes, instead of to one a sample outside that it then
  refused, and `:TIMebase:OFFSet?` answers it with the digits that read back as it, so writing the answer back keeps
  a pending Single ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
