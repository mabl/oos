Changed:

- MHO900: where the stock system's rate for a time base and depth is above the rates the own path takes (2 or 4 GSa/s,
  and 1 GSa/s with two or more inputs or with the input's Stray file present but refused), the own path keeps the time
  base and depth and runs at 500 MSa/s, a record longer than the screen, where it moved the time base; a time base and
  a depth sent in one line now take the same setting in either order. The time base is held only at 1k from 50 ns/div
  down and from 50 ms/div up; Auto takes the screen at 500 MSa/s (at least 1k) below 200 us/div. `:ACQuire:SRATe?` and
  the top bar say 500 MSa/s there. Host-tested only ([the 1 GSa/s cell and the rest](docs/mho.md)).
