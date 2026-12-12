# SSH access and trusted keys

The SSH server, its switches and its page are described in [network.md](network.md) section 7: Dropbear started by
`/bin/oos-ssh`, off by default (`remote.ssh`), listening only with `net.allow` and the firewall loaded, root with the
scope's own password or a trusted key, System > Network > Remote services > SSH settings. SSH is the only shell on
the network: there is no telnet (ADR 0054); the serial console keeps its shell. `net.allow` is set on the same page,
**Allowed** (network.md section 6); it applies at once: with SSH switched on, a list set starts the server, and a list
removed stops it with its sessions.

Over a USB cable to the rear port ([usb-device.md](usb-device.md), not yet verified on hardware) SSH is the same
server at `root@192.168.235.1`; the port has no serial console of its own.

This page is about the first login and about getting trusted keys onto a scope without the password.

## The first login

On a scope whose image does not switch SSH on already (most images):

1. System > Network > Remote services > **Allowed**: pick the network the scope is on (`192.0.2.0/24`), or Other for
   the prefix of your computer. SSH listens only with an address list, so it never opens to a network nobody named.
2. **SSH** on. SSH settings > State shows `on: password and keys`.
3. SSH settings > **Show password**: `ssh root@<address>`, the password and the host key fingerprint. On the computer,
   `ssh root@<address>`, compare the fingerprint it asks about with the one on the scope, answer `yes`, and give the
   password.
4. With a key from then on: `ssh-copy-id root@<address>` (or one of the ways below), and Password login off once
   `ssh -o BatchMode=yes root@<address> true` works without the password.

The password, the host key and the trusted keys stay on the data partition (`/oos/ssh`) over updates and power
cycles. The tools of the tree use the same way in (below).

## Keys built into an image

```
OOS_SSH_AUTHORIZED_KEYS=/path/to/id_ed25519.pub boot/build-dev-image.sh
```

The build checks the file with `tools/ssh-keys.py validate` (bare OpenSSH public keys, one per line; private keys are
refused) and puts it into the image as `/etc/oos-ssh/authorized_keys`. At its first start `oos-ssh` copies it into a
new SSH folder (`/oos/ssh/authorized_keys`). An update never replaces the keys there, and a key removed from the folder
does not come back from the image.

## Developer access

For bringing up a board, where the screen may show nothing and nobody can tap it, an image can carry SSH access of
its own:

```
OOS_SSH_AUTHORIZED_KEYS=/path/to/id_ed25519.pub OOS_SSH_DEV_ALLOW=192.0.2.0/24 boot/build-dev-image.sh
```

The image then has `/etc/oos-ssh/dev-access`, one line `net.allow = <the list>` of address prefixes (the build refuses
anything else, `onlink6` too, and a list of which nothing is left). At every start, whatever the scope's settings say
(`remote.ssh`, `ssh.password`, `net.allow`):

- the firewall opens TCP port 22 to that list and to nobody else (loopback aside), ahead of its other rules, the rear
  USB port and the settings' list included; every other port keeps the rules of the settings' `net.allow` as without
  the file. A file of which no prefix is usable opens SSH to nobody and changes nothing else;
- `oos-ssh` listens for the keys of the image's own `/etc/oos-ssh/authorized_keys` only: Dropbear reads that file, not
  a copy, so a key written into the SSH folder (`ssh-copy-id`) does nothing. No password login. State
  `on: developer access, keys only`; `off: developer access without a trusted key` without the file;
- `oos-ssh stop` leaves it on: the image switches it on, not the settings;
- System > Network > Remote services shows the line `Developer SSH — image keys only` in place of the SSH switch:
  that row is also how to tell an image that keeps this access. Firewall reads `on: this network; SSH: developer list`
  (`on; SSH: developer list` with a list of the settings), and a change of Allowed leaves SSH alone. On the SSH page
  Password login is the line `off: image keys only`; Show password, Import keys from USB and Remove a key change
  nothing and say why; State shows the listener, List keys the image's keys (read-only). System > Network names
  `SSH 22 (image keys only)` under Other access, the banner on the panel and the serial console names developer
  access, and mDNS announces SSH while it listens.

Host keys and the password are made in `/run/oos-ssh` in RAM, also with the data partition there: new host keys at
every start, and nothing of `/oos/ssh` is read or written, so the card's own SSH settings and keys are as they were
when another image starts. Connect without keeping the host key:

```
ssh -o UserKnownHostsFile=/dev/null -o StrictHostKeyChecking=no root@<address> dmesg
```

The image holds a key that opens a root shell to anyone with its private half from the list: a development image,
never passed on. Installed on a scope, it keeps the access until another image replaces it.

## Keys written to a card on a computer

With the scope's data partition mounted on a computer:

```
python3 tools/ssh-keys.py --data-dir /mounted/oos add ~/.ssh/id_ed25519.pub
python3 tools/ssh-keys.py --data-dir /mounted/oos list
python3 tools/ssh-keys.py --data-dir /mounted/oos remove SHA256:EXACT_FINGERPRINT
```

The tool edits `ssh/authorized_keys` in that folder only: it mounts, formats and connects to nothing, keeps lines it
does not know, writes atomically and refuses symbolic links. New imports are bare Ed25519 keys; `list` shows SHA-256
fingerprints, `remove` takes one of them.

The other ways in, on the running scope: Import keys from USB on the SSH settings page, or `ssh-copy-id` with the
password (network.md 7).

## Tools over SSH

`tools/device-deploy.sh` and `tools/device-test.py` reach the scope over SSH only, with a trusted key and strict host
key checking: compare the fingerprint on the SSH settings page with the first `ssh root@<ip>` prompt first.
`OOS_SSH_IDENTITY` names a private key, `OOS_SSH_PORT` another port. The steps for a bench unit are in
[device-testing.md](device-testing.md#ssh-on-a-bench-unit).

Offline tests of the key tool: `python3 -m unittest discover -s tools/tests -p test_ssh_keys.py -v`.
