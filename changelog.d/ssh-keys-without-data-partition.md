Fixed:

- SSH: a scope without its data partition takes trusted keys too; its SSH folder in RAM is `/run/oos-ssh`, as Dropbear
  refused every key below `/tmp/oos-ssh` (`/tmp` may be written by everyone) and only the password logged in
  ([Network](docs/network.md)).
