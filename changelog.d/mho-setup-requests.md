Changed:

- **MHO900 setups keep requested settings across recall and restart.** On the own path,
  `:SYST:GET?` reports the value a setup saves. Use the setting's query for the effective
  value. For example, saving a 5 s holdoff keeps 5 s while the screen shows 990 ms.
  Host-tested only ([SCPI](docs/scpi.md#channels-timebase-and-trigger)).
