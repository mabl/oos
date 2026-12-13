Fixed:

- On the MHO900 own path, STOP pressed or sent while the screen is still empty stops the acquisition at once: a
  capture that was waiting for its trigger, being read or queued no longer appears as the first record after the
  STOP. `:STOP;*OPC?` answers only once the acquisition has confirmed that it stopped, and is cancelled (-410) when
  that confirmation does not come within 3 s. Such a STOP also cancels an auto set-up under way, withdraws a queued
  FORCE, and stays in force through a reference or SIM session played meanwhile
  ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
