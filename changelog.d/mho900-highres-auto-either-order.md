Changed:

- MHO900: choosing High res keeps Auto memory depth, so High res and Auto end alike whether Auto is set before or after
  High res. Auto takes its own record at the time base at the rates the own path takes (1M at 500 MSa/s at 200 us/div,
  100k at 500 MSa/s at 20 us/div). Before, choosing High res from Auto took 1k (500 kSa/s at 200 us/div), and Auto set
  in High res held it to Normal below 200 us/div. The profile alone selects the filter's taps; no rate or depth selects
  another design. Host-tested only: High res records have run on a unit only at 5 MSa/s and 10k and at 500 kSa/s and
  1k ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
