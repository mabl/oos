# WLAN through a USB stick

The unit has no built-in WLAN. OOS joins a network through a stick in the front USB port (host port 3-1, controller
fe900000, `protocols/frontpanel.md`).

Tested without hardware: wpa_supplicant, `oos-wlan`, `udhcpc.script` and the join code of oos-ui ran against access
points on simulated radios (`tools/wlan-sim.sh`, section 6). **Verified on the unit** (DHO924S, 2026-11-16, development
image started by kexec): the TP-Link Archer TX10UB Nano in the front port with `rtw89`, from loading the driver to an
address by DHCP on a WPA2 network (5 GHz, Wi-Fi 6, 80 MHz, 540 Mbit/s link rate, about 84 Mbit/s sent). **Verified on
the unit** (DHO804, OOS 0.2.2, 2026-11-27): an RTL8188EU stick (0bda:8179) with `rtl8xxxu` joins and works through an
Android phone's access point (WPA2, 0 % loss), but against a TP-Link Deco mesh (Wi-Fi 6, 2.4 GHz) it associates and then
passes almost no data (55 to 100 % loss, with 20 and 40 MHz, with and without PMF, on three of its networks); by the
owner's report the same stick worked against that network under the stock system. **Verified on the unit** (DHO804,
2026-11-27, an image of this tree on OOS 0.2.3, installed by its update package): `oos-wlan` loaded `rtw88` for a
TP-Link Archer T2U Nano (RTL8811AU, 2357:011e) in the front port, firmware 42.4.0, at the kexec start and at a cold
start, and joined that Deco network by itself (DHCP, 0 % loss to the gateway, on 2.4 GHz and on 5 GHz). Before, with the
same modules loaded by hand into OOS 0.2.2: joined from System > Network, 0 % loss on 5 GHz (80 MHz, -60 dBm) and 2.4
GHz (40 MHz, -46 dBm) with 1400-byte packets too, 40 MiB downloaded from a computer at 32 Mbit/s (2.4 GHz) and 19 Mbit/s
(5 GHz, the computer on WLAN as well). **Not yet verified on hardware:** the joining pages of oos-ui with the TX10UB,
long runs.

## 1. What works

| | |
|---|---|
| Sticks | RTL8851BU with `rtw89` (TP-Link Archer TX10UB Nano, USB id 3625:010b, and the other ids of `rtw89_8851bu`); RTL8821AU and RTL8811AU with `rtw88` (TP-Link Archer T2U Nano, USB id 2357:011e, and the other ids of `rtw88_8821au`); RTL8188EU with `rtl8xxxu` (USB id 0bda:8179 and the other ids of `rtl8xxxu` that need `rtl8188eufw.bin`); on the MHO900 image also the RTL8821CU with `rtw88` (USB id 0bda:c820, the stick shipped with the MHO900, and the other ids of `rtw88_8821cu`; not yet verified on hardware) |
| Band | what the stick has: 2.4 and 5 GHz for the RTL8851BU, the RTL8821AU/RTL8811AU and the RTL8821CU, 2.4 GHz for the RTL8188EU |
| Networks | open, WPA and WPA2 personal, WPA2/WPA3 mixed, WPA3 personal only (SAE), hidden names (WPA/WPA2 or open) |
| Not supported | enterprise (802.1X), WEP, OWE, a hidden WPA3-only network. The list says so, a join is refused |
| Address | DHCP only |

The TX10UB first shows up as a driver CD; `oos-usbmode` (started by `oos-bt`, [bluetooth.md](bluetooth.md)) switches it,
then its Bluetooth and its WLAN interface are there. `rtw89` with USB came with Linux 6.17: OOS builds the driver of
6.18.63 as modules beside its 6.12 kernel (`kernel/modules/rtw89/`, ADR 0027); `rtw88` for the RTL8821AU/RTL8811AU the
same way (`kernel/modules/rtw88/`, the driver of the 8821AU came with Linux 6.13). Next to `wlan0` a second interface of the
same radio, `p2p0`, shows up and stays down.

Another chip of `rtl8xxxu` needs its firmware file under `rootfs/initramfs/lib/firmware/rtlwifi/`, and some need the kernel
option `RTL8XXXU_UNTESTED`. Another driver needs its modules in `boot/build-dev-image.sh` and in `oos-wlan`.

## 2. Use

The network box at the top right, or System > Network:

- **Find WLAN networks:** lists every name found with its signal, the strongest first (a long list scrolls), and
  `open` or `WPA3` behind the networks that are so (no mark: WPA/WPA2 or mixed). The list
  of the last scan shows at once; a new scan runs in the background and the list follows it while it is open (every
  8 s). A scan waits for wpa_supplicant's result or failure event, for at most 15 s, then reads the whole
  BSS table (`BSS FIRST`/`BSS NEXT`): `SCAN_RESULTS` ends at 4096 bytes, about 45 lines. Scans merge: a
  network stays until two scans in a row missed it. While the picker is open, existing rows keep their
  positions, even for missing networks; new names go at the end. Tap one and enter the password. A saved network
  joins without one. **Other network** takes a hidden name, then a password (empty: open).
- **Forget WLAN network:** lists the saved networks, a tap removes one.
- **WLAN details:** connection, signal, address, MAC of the stick.

The page also shows the state and speed of Ethernet, its MAC, the address of the web remote and the other ways in, and
the 10 Mbit retry ([network.md](network.md)).

The keyboard takes every password character: Shift for one capital, `#+=` for the symbols, Show for the plain text. Touch
or any knob work (turn to choose, push to press).

A network is saved only after a join worked. A wrong password shows as "wrong password?", usually within seconds; a network that
does not answer after 30 s. Saved networks join by themselves at every start. The top bar shows `WLAN` and the address
when the network runs over the stick. With both, Ethernet stays the default route.

Back on a WLAN password or hidden-name keyboard returns to the previous network list, including an empty scan.

## 3. Parts

| Part | Where | Does |
|---|---|---|
| kernel | `cfg80211`, `mac80211`, `rtl8xxxu`, `libarc4` modules | already in the base kernel, loaded by `oos-wlan` |
| kernel | `rtw89_core`, `rtw89_usb`, `rtw89_8851b`, `rtw89_8851bu` | `kernel/modules/rtw89/` with `rtw89-linux-6.12.patch`, in `updates/` |
| kernel | `rtw88_core`, `rtw88_usb`, `rtw88_88xxa`, `rtw88_8821a`, `rtw88_8821au` | `kernel/modules/rtw88/` with `rtw88-linux-6.12.patch`, in `updates/` |
| kernel | `rtw88_core`, `rtw88_usb`, `rtw88_8821c`, `rtw88_8821cu` | the base kernel's (`CONFIG_RTW88_8821CU`); in the MHO900 image only (`rootfs/board/mho/etc/oos-board`) |
| firmware | `lib/firmware/rtlwifi/rtl8188eufw.bin`, `lib/firmware/rtw89/rtw8851b_fw.bin`, `lib/firmware/rtw88/rtw8821a_fw.bin`, `lib/firmware/rtw88/rtw8821c_fw.bin` (Bluetooth of the RTL8821CU: `lib/firmware/rtl_bt/rtl8821c_fw.bin`, `rtl8821c_config.bin`) | from linux-firmware, unchanged, with its licence beside it |
| `/bin/wpa_supplicant`, `/bin/wpa_cli` | `rootfs/build-wlan-tools.sh`, into `rootfs/out/` | version 2.11, static, with SAE on OpenSSL's libcrypto (built there, trimmed), no EAP, no P2P |
| `/bin/oos-wlan` | started by `rcS` (5c) | driver, wpa_supplicant, DHCP, section 4 |
| `oos_hal::wlan` | `hal/src/wlan.rs` | control socket, parsers, key derivation |
| GUI | `ui/src/ui/wlan.rs` | worker thread, menu, keyboard |

## 4. `oos-wlan`

Waits for `end` or `abort` in the start-up status (at most 60 s), so nothing of this runs beside the acquisition bring-up.
Then every 2 s:

1. A vendor-specific USB interface there and no driver: load the modules. `rtw89` when the interface's id is one of
   its aliases (`modules.alias`), else `rtw88` when it is one of the 8821AU's, or the RTL8821CU's where the image has it, else `rtl8xxxu`. A scope without a stick never loads them.
2. `wlan0` there: wpa_supplicant runs, started again if it died.
3. Joined a network: `udhcpc` runs in the background and renews the lease. Moving between access points of one network
   keeps the address; a lost link or another network drops it.
4. `wlan0` gone (stick pulled): wpa_supplicant and DHCP stop.

`ignore_routes_with_linkdown` is set, so that a route of eth0 whose cable was pulled does not take the traffic of a WLAN
in that same network. `wlan0` gets route metric 20.

Logs: `/tmp/oos-wlan.log`, `/tmp/wpa_supplicant.log`. By hand: `wpa_cli -p /run/wpa_supplicant -i wlan0 status`.

oos-ui reads wpa_supplicant's events on monitor sockets (`ATTACH`). wpa_supplicant sends them all from its one control
socket, and the kernel charges an unread datagram to the sender: a monitor that is attached but not read fills that
socket's buffer, and then no monitor gets events, and wpa_supplicant detaches them ("Detach monitor that cannot receive
messages"). So a monitor is read from the moment it is attached and closed as soon as it is not needed. A monitor that
stays quiet for 2 s sends `ATTACH` again; without an `OK` it opens a fresh attached connection. Raising
`net.unix.max_dgram_qlen` makes it worse, not better: more unread datagrams fit before the buffer is full.

## 5. Stored data

`/oos/wlan/wpa_supplicant.conf`, mode 0600. It holds the names and the 256-bit key derived from each password, not the
password. That key is enough to join that network, so treat the card as you would the password. A WPA3-only network is
the exception: SAE proves the password itself in every handshake, so the file holds that password (`sae_password`).

**Going back to an older build:** builds before WPA3 support have wpa_supplicant without SAE. Their parser refuses
`key_mgmt=SAE`, and with it the whole file, so WLAN starts there with no saved networks (WPA2 ones too) and the first
join replaces the file on the card. Forget a WPA3-only network before going back, also before an update whose trial
could fail and roll back by itself (wiki, Updates and going back). A separate file for the SAE networks, loaded only
by builds that know SAE, would keep the rest readable; it is not done (oos-ui would need its own writer for that file).

## 5a. WPA3

A network whose scan flags offer SAE or SAE-EXT-KEY and no PSK (`[WPA2-SAE-CCMP]`, `[WPA2-SAE-EXT-KEY-CCMP]`) is
WPA3-only; one that offers SAE only with fast transition (`FT/SAE`) is shown as not supported. oos-ui adds it with
`key_mgmt=SAE SAE-EXT-KEY`, `ieee80211w=2` (protected management frames required, as WPA3 asks) and the password as
`sae_password`, and sets `sae_pwe=2` for the whole file: hash-to-element where the access point offers it (on 6 GHz
always), hunting and pecking otherwise. A mixed WPA2/WPA3 network (`[WPA2-PSK+SAE-CCMP]`) joins as WPA2 with the
derived key, as before. A hidden network does not show its kind and joins as WPA/WPA2. The kind is taken when the
network is tapped, so a scan while the password is typed does not change it.

SAE needs elliptic-curve arithmetic that wpa_supplicant's internal crypto does not have: `rootfs/build-wlan-tools.sh`
builds OpenSSL's libcrypto from `rootfs/deps.lock`, static, without TLS and without the algorithms wpa_supplicant does
not use, and links it in (wpa_supplicant 0.86 MB before, 2.5 MB with it). The kernel side is in the base kernel already:
mac80211 does SAE through wpa_supplicant, `CRYPTO_CMAC` protects the management frames, and `rtw89`, `rtw88` and
`rtl8xxxu` declare protected management frames (`MFP_CAPABLE`). **Tested only in the simulation** (section 6); **not
yet verified on hardware**.

wpa_supplicant works on a copy in RAM, `/run/oos-wlan/wpa_supplicant.conf`. The first start of a boot copies the saved
file there; later starts (the stick again, a start that failed) keep the copy, with what was saved since. When oos-ui
joins or forgets a network, SAVE_CONFIG writes the copy. oos-ui rejects malformed LIST_NETWORKS rows before checking
that the copy holds every network, then replaces the file on the card in one step (temporary file, fsync, rename,
the folder synced). A power cut during a save leaves the old list or the new one. A failure before replacement leaves
the old list. If the folder sync fails after
replacement, the new list is present but its durability is not confirmed; the screen reports that state explicitly
("Connected to ..., save: ..."). The copy in RAM is private (mode 0600, the umask of wpa_supplicant).

A start that fails because of the stick or its driver keeps the networks for the next try. Only when wpa_supplicant's
parser refuses the saved file (its log says `Failed to read or parse configuration`), or the file cannot be copied to
RAM, does WLAN start without saved networks. The file stays on the card until the next save replaces it. Without
`/oos` the networks last until power-off. `wpa_cli save_config` by hand only writes the copy in RAM.

oos-ui passes only hexadecimal forms to wpa_supplicant (SSID bytes, the key, a WPA3 password), so a name or password
cannot break a command. SAVE_CONFIG writes a printable value in quotes, and its reader ends a line at a `#` outside a
pair of quotes: a name or WPA3 password with a `"` and a `#` after it would read back short, or the whole file would be
refused. `rootfs/build-wlan-tools.sh` patches the writer to write a value with a `"` in hex, which the reader takes for
every string field, and checks the round trip through wpa_supplicant's own reader on every build
(`rootfs/wpa-config-roundtrip.c`). oos-ui also refuses to put a file on the card that has a line the reader would cut. Names from a scan are untrusted: they are cut, and control characters are replaced on the screen.

**Everything open on Ethernet is open on the WLAN too:** SSH (when on: password or key), SCPI, VXI-11, HiSLIP
(when on), the web remote, the LAN announcement, MCP and the update page. SSH keys do not add authentication to
the other interfaces. Join only networks in which you trust every device. See [SSH provisioning](ssh.md).

## 6. Test

`tools/wlan-sim.sh` (Docker and qemu-system-aarch64) boots Linux 6.12.115 in a virtual machine with seven `mac80211_hwsim`
radios and six access points on hostapd, then runs the test `live_radio` of `ui/src/ui/wlan.rs` with the image's busybox,
wpa_supplicant, `oos-wlan` and `udhcpc.script`:

scan with security types and no hidden name, a wrong password (found, not saved), WPA2 with `"`, `#`, a space and `\` in
the password, DHCP, the file holding the key and not the password, a second network, back without a password, a WPA3-only
network that takes hash-to-element only (a wrong password, then a right one with a `"` before a `#`, the file holding
`key_mgmt=SAE SAE-EXT-KEY`, `ieee80211w=2`, `sae_pwe=2` and the password in hex, wpa_supplicant restarted with only this
network enabled and joining it again from the file, forgotten), one that takes hunting and pecking only, one with
SAE-EXT-KEY only, a hidden network, forgetting the current one and falling back to a saved one, wpa_supplicant killed and rejoining by itself, the stick
pulled.

Not covered: the drivers, the firmware load, the USB port, radio conditions, the on-screen steps on the panel (unit tests only).

## 7. To check on the unit

1. Stick in the front port, start OOS. `/tmp/oos-wlan.log`: "driver loaded", "wpa_supplicant runs". `dmesg`: firmware loaded.
2. Network box > Find WLAN networks, join a WPA2 network; Status shows the address; SCPI and the web remote work over it.
   Then a WPA3-only network (marked `WPA3` in the list, PMF required on the access point): a wrong password is refused
   and not saved; the right one joins, and `wpa_cli status` shows `key_mgmt=SAE`, `pmf=2`, `sae_group=19` and
   `sae_h2e` 1 or 0; it joins again after a stick replug and a power cycle, also with a password that has a `"` before a
   `#`. Name the stick (an `rtl8xxxu` one and an `rtw8x` one).
3. A wrong password; a pulled and replugged stick; a power cycle (joins by itself).
4. Stock had sticks missing after some reboots: count how often it happens here.
5. Acquisition rate with WLAN traffic against without (USB interrupts on the same SoC).

Each control connection uses a distinct local Unix datagram address, including connections in the same process.
Closing or opening a command connection cannot unlink a monitor's reply address.
