Changed:

- SIGTERM and SIGINT end `oos-ui --serve` and command scripts in order, through the same bounded close as the
  scope's screen, and an error of a script after its start ends oos-ui with an exit status instead of a panic
  ([Architecture](docs/architecture.md)).
