Fixed:

- MHO900 test build: 50 ohm takes 1 V/div at most, as the stock system; at 2 V/div and above the input stayed at
  1 Mohm, and a 50 ohm source read double.
- MHO900 test build: two or three channels at a time base the recording does not hold (2 ms/div) fill the screen;
  the record of the nearest recorded time base covered half of it.
