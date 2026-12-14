Fixed:

- MHO900 test build: the two ADCs' alignment is measured at every start, as the stock system does, instead of taking
  the recorded value; this ends the frames shown on the wrong slope's edge and the single-sample spikes to the bottom
  of the screen that some starts had. `/oos/mho-adc-core-align-off` keeps the recorded value.
