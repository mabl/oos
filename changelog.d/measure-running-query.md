Fixed:

- While the scope runs with more than 262144 points in a channel's gate, a query over SCPI of a measurement no row
  holds (`:MEASure:ITEM? FREQuency,CHANnel1` with no Frequency row) answers the last value measured with the same
  settings, one measurement late, as a row shows it; it answered `9.9E37` for as long as the scope ran
  ([Measurements and Analysers](wiki/Measurements-and-Analysers.md)).
