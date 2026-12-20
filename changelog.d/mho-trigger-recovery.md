Fixed:

- **MHO900: trigger level and position recover when the range widens.** An earlier
  scale or record could leave the trigger at its old limit. The own path now uses
  the final input range and record in either command order. It rounds trigger
  endpoints inward when necessary for the comparator to accept them.
  Host-tested only ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
