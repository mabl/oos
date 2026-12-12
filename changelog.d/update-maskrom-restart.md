Added:

- `oos-update maskrom --execute` restarts the scope into the boot ROM's USB download, for starting an image from a
  computer over USB, on kernels whose device tree has the reboot mode `maskrom`; elsewhere it refuses instead of
  restarting as usual ([Update](docs/update.md)).
