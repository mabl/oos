Fixed:

- MHO900: saving, recalling or restarting with a setup discards DC50 on every input. The menu cycles
  through DC, AC and GND. Asking for DC50 over SCPI selects DC, 1 MOhm, and the screen says why
  ([MHO900 acquisition](docs/mho.md#ooss-own-start-opt-in)).
