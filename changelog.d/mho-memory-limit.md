Fixed:

- On the MHO900's own path a memory limit lowered in the unit's profile (`mem.1ch`, `mem.2ch`, `mem.4ch`) now holds:
  the start and the first-frame bring-up refuse a deeper record, and the screen takes the deepest depth within it,
  Auto's too, at the same time base where that depth is covered, and names it ([MHO900](docs/mho.md)).
- On the MHO900's own path a settings change during a Single that the screen puts back at once (the input switched
  off, 50 Ohm, a band limit other than 20 MHz, a depth above the memory limit) no longer starts the Single again and
  no longer cancels its `*OPC?` ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
