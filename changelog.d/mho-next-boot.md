Fixed:

- MHO900: when the saved inputs and trigger source cannot start acquisition, the next boot can use the
  inputs and source of the last successful hand-over, even after a screen restart. An incomplete
  restore or a broken selection stops the automatic start
  ([OOS's own start](docs/mho.md#ooss-own-start-opt-in)).
