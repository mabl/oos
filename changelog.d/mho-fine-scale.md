Fixed:

- **MHO900: fine scale keeps the entered value between gain steps.** The channel card,
  trace and scale query follow the display setting. For example, the own path can
  display 50.65 mV/div while acquiring at 51 mV/div with a 1x probe.
  [Waveform units and bench expectations](docs/protocols/mho-acquisition.md#fine-scale-and-capture-gain).
