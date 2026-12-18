Fixed:

- Update: the trial start by kexec on an x86_64 build (a virtual machine) loads the kernel with x86_64's own
  kexec_file_load system call instead of arm64's number, which is another call there ([Update](docs/update.md)).
