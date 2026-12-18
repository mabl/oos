Fixed:

- `boot/card-install.py` no longer overwrites a saved copy of `recovery` when it runs twice in the same second (an
  install and a restore by script, say): the second copy gets its own name (`recovery-<date>-2.bin`), so the stock
  recovery saved first stays ([Installation](wiki/Installation.md)).
