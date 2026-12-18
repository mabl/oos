Fixed:

- `boot/card-install.py` refuses a card or image that ends before the stock layout does, before anything is written.
  `switch.py oos` selects OOS only when `backup` holds an exact copy of the stock `boot` image
  ([Installation](wiki/Installation.md)).
