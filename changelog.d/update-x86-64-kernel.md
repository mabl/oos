Added:

- Update: an image may carry an x86_64 `bzImage` as its kernel, for a virtual machine laid out like a card of our own
  (`OOS_KERNEL_ARCH=x86_64` in its board file); a running image writes and keeps only images with a kernel of its own
  kind ([Update](docs/update.md)).
