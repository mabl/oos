Added:

- Developer access: an image built with `OOS_SSH_DEV_ALLOW` and `OOS_SSH_AUTHORIZED_KEYS` lets in SSH logins with those
  keys only, from that list alone, at every start and whatever the scope's settings say, with its host keys in RAM;
  Remote services shows the line `Developer SSH — image keys only` in place of the SSH switch. For bringing up a board
  without its screen; never for an image passed on ([SSH](docs/ssh.md)).
