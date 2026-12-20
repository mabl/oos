Fixed:

- **MHO900: a substitute trigger can no longer select 1 GSa/s.** A request for an input outside the
  started set uses the starting trigger input. With Stray ready at 1 µs/div and 10k points, the scope
  then takes 1k points at 50 MSa/s. A rejected acquisition mode also stays below 1 GSa/s on fallback
  to Normal. A change in Stray readiness cannot promote an already published record to 1 GSa/s.
  Host-tested only ([rate selection](docs/protocols/mho-acquisition.md#single-input-normal-acquisition-at-1-gsas)).
