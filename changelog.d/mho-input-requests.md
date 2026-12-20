Changed:

- **MHO900: the screen keeps input and trigger choices across hand-over.** Selecting a channel outside
  the started set leaves acquisition on the same inputs. A later start that includes the requested
  source can use it. Editing an inactive channel's coupling or bandwidth leaves a waiting Single
  and statistics intact. Setup files still save effective selections. Host-tested only
  ([SCPI](docs/scpi.md#channels-timebase-and-trigger)).
