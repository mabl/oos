Changed:

- On the MHO900, an MHO982, MHO994 or MHO984D is identified with its inputs and bandwidth instead of being taken as
  an MHO954; OOS starts no acquisition on them and shows no generator or LA port for them
  ([MHO900](docs/mho.md#model-identity)).
- On the MHO900, a `channels` line in `/etc/oos/limits.conf` or `/oos/limits.conf` only lowers the number of inputs,
  and the image's `/etc/oos/limits.conf` can set `model_limits = model` or `hardware`
  ([models](docs/models.md)).
- On the MHO900, OOS's own start and its check take the model only from the unit's vendor.bin: `--model` or
  `model =` in `/oos/limits.conf` that names another model, an unknown one or the family `MHO900` is refused, as is
  a model that is only forced or assumed, and `--check` then names no input selection; `bringup --until
  first-frame` takes only the unit's own model too. `oos-fpgad mho-start --own --plan --model NAME` checks a start's
  options for a model offline. `--model` and `--limits` given twice or as `--model=NAME` are refused.
  `oos-fpgad model` shows the model a start takes, or why there is none
  ([MHO900](docs/mho.md#ooss-own-start-without-a-recording-opt-in)).
- On the MHO900, an acquisition refuses identity inputs from places other than the unit's own (`OOS_CAL_DIR`,
  `OOS_DNA_LOG`, oos-ui's `--cal`, another `--limits` file), unreadable or malformed ones, and a missing explicit
  `--limits` file, instead of passing over them with a warning ([MHO900](docs/mho.md#model-identity)).
- On the MHO900, the start from the unit's own snapshot and the screen's runs on it take the same identity check
  and replay a snapshot only of the unit's model and inputs; they set up no generator link on a unit without
  generators ([MHO900](docs/mho.md#model-identity)).
- On the MHO900, the screen takes the own start's hand-over only for the model, model selector and inputs it
  resolves for the unit itself; otherwise it stops with the usual cleanup
  ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
- On the MHO900, a start that did not finish no longer sets `/oos/limits.conf` aside because of an `adc.clock_hz`
  line, which the MHO900 cannot use; its channel restrictions stay in force ([models](docs/models.md)).
