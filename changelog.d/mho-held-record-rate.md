Fixed:

- On the MHO900's own path in STOP the top bar, `:ACQuire:SRATe?`, `:ACQuire:MDEPth?` and the depth menu state the
  record still shown as it was taken: a Single cancelled over it no longer replaces its sample rate and depth with the
  preview of the cancelled request, nor does a capture the screen did not take (one still queued at the STOP, one a
  zone refused) ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
