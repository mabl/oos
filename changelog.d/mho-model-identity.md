Changed:

- On the MHO900, an MHO982, MHO994 or MHO984D is identified with its inputs and bandwidth instead of being taken as
  an MHO954; OOS starts no acquisition on them and shows no generator or LA port for them
  ([MHO900](docs/mho.md#model-identity)).
- On the MHO900, a `channels` line in `/etc/oos/limits.conf` or `/oos/limits.conf` only lowers the number of inputs,
  and the image's `/etc/oos/limits.conf` can set `model_limits = model` or `hardware`
  ([models](docs/models.md)).
