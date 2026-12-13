Fixed:

- On the MHO900 own path, a record queued before the acquisition stopped with a failure is no longer drawn or taken
  as a Single's result, the top bar no longer shows its rate and depth, and a pending Single or STOP is reported
  cancelled instead of complete or pending for ever; an auto set-up under way ends with the set-up from before it.
  Stored references and SIM keep running. A refused board lock no longer leaves the screen waiting for an
  owner that never started ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
