Fixed:

- On the MHO900's own path a record of the history played back in STOP is stated, in the top bar, `:ACQuire:SRATe?`
  and `:ACQuire:MDEPth?`, at the sample rate and depth it was taken at, not at the preview of the current request; the
  depth menu marks its depth when below the request. RUN or Single leaves the playback as it is accepted, also with a
  STOP in the same command line ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
