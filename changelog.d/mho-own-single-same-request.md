Fixed:

- On the MHO900 own path, a settings change during a Single that leaves what the acquisition takes as it is (a
  position within the same sample, or 20 MHz or Full picked at 1 GSa/s, where every input acquires at 20 MHz) no
  longer starts the Single again and no longer cancels its `*OPC?`
  ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
- On the MHO900 own path, a change of the segments by command during a Single no longer cancels an `*OPC?` sent
  right after it, and a trigger source the own path does not acquire no longer starts the Single twice.
