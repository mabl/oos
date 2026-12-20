Changed:

- **Channel offsets return when the scale or probe allows them.** A smaller range used to discard the requested
  volts. On the DHO800/DHO900 a 3 V request held at 2 V at 50 mV/div returns to 3 V at 100 mV/div with a 1x probe.
  The MHO900 uses its own gain and bandwidth limits. Writing the displayed limit keeps that value when the range
  widens. Setup files still save the effective offset. Host-tested only ([SCPI](docs/scpi.md)).
