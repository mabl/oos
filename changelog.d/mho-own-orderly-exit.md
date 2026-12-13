Changed:

- On the MHO900 own path, `oos-mho-live off` and every other orderly exit of oos-ui, and a power-off or restart from
  the menu before the command to the panel's MCU, stop the acquisition, release its hand-over and wait for the
  acquisition thread to confirm it; oos-ui exits with an error status when it could not. The supplies stay on until
  `oos-fpgad mho-start --own --power-off --yes` or a power-off, and System info shows the release, not a failure. An
  oos-ui started again after it takes nothing and switches nothing off ([MHO900](docs/mho.md)).
