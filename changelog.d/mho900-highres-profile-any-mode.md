Changed:

- MHO900: `:ACQuire:HRESolution:PROFile` is taken on the own path in any acquisition mode and applies while High res is
  in force, so a profile sent before High res and one sent after it end alike. Before, outside High res it answered
  `-221,"Settings conflict"`. Host-tested only ([SCPI](docs/scpi.md)).
