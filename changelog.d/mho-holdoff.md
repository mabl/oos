Fixed:

- On the [MHO900 own path](docs/mho.md), a trigger holdoff above 990 ms through 10 s now gives 990 ms
  regardless of the previous setting. The knob steps from the requested value. The menu and
  `:TRIGger:HOLDoff?` show the effective value. Zero selects 8 ns; other numbers outside 8 ns to 10 s
  give `-222` and leave the request unchanged. `:SYST:SET holdoff` follows the same rules. Startup and
  slot recall apply the limit immediately. Saved setups keep the effective value. Host-tested only.
