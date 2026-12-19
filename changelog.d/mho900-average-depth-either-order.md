Changed:

- MHO900: choosing Average keeps the memory depth as it is, so a depth and Average end alike whether the depth is set
  before or after Average. Auto stays Auto and takes its own record at the time base at the rates the own path takes
  (1M at 500 MSa/s at 200 us/div, 100k at 500 MSa/s at 20 us/div), where it took 10k, and below 200 us/div was held to
  Normal. An explicit depth is kept up to 50M on one input and 25M on a pair while Average is applied; a deeper one
  takes that bound and is shown as a setting not applied, and where Average is not applied the depth asked stays.
  Before, choosing Average capped the depth at 10M on one input and 1M on a pair, as the stock system does: on a unit
  with CH1+CH4 at 200 us/div, 10M and then Average gave Average at 1M; now both orders give Normal at 10M, with
  Average shown as not applied. The 50M and 25M bounds are the stock system's and provisional until the hardware's own
  limit is measured. Host-tested only ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
