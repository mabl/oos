Added:

- **MHO900: 1k records at 1 to 50 ns/div, off by default.** With `OOS_MHO_FAST_1K=1` in the environment of
  `oos-ui`, Normal keeps 1k and Auto there at 500 MSa/s instead of taking 10k. The position range at these time bases
  shrinks from ±9.998 us to ±998 ns; a position beyond it returns with 10k or at a slower time base. Host-tested
  only, not yet verified on hardware ([MHO900](docs/mho.md#fast-1k-records)).
