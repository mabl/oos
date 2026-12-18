Fixed:

- On the MHO900 own path, a Single with a zone trigger that the first capture missed, or with two or more segments,
  no longer stays waiting forever after one capture: it takes the next capture, one at a time, until the zone is hit
  or every segment is recorded ([MHO900 acquisition](docs/protocols/mho-acquisition.md)).
- On the MHO900 own path, a Single pressed again, or a change of the segments or a zone while a Single runs (also from
  the panel), starts a new set of segments instead of completing with the segments recorded before it.
