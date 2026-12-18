Fixed:

- On the MHO900's own path, without a record of the current request (running before its first record, or in STOP
  with none held), the top bar, `:ACQuire:SRATe?`, `:ACQuire:MDEPth?`, the system page and the depth menu state the
  sample rate and depth the own path takes for the request, also in the remote command line that changed it, no
  longer the model's choice (5 MSa/s, not 4 MSa/s, with CH1 and CH4 at 200 us/div and 10k points; 500 MSa/s and 1M,
  not 400 MSa/s and 800k, for Auto there); the Acquire menu's alias warning follows the same rate, against the
  layout's ADC rate ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
