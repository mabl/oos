# Ethernet, date and time, remote services

How OOS brings up Ethernet, what it does about a link that comes up at 10 Mbit/s, how it sets the clock from the
network, and which services it offers on it. WLAN through a USB stick is in [wlan.md](wlan.md).

The settings of this page live in `/oos/system.conf` (section 5), not in the setups: a saved or recalled setup does not
change them.

## 1. Ethernet

| | |
|---|---|
| MAC | GMAC of the RK3399 (`fe300000`), RMII, 50 MHz reference clock into the MAC (`clock_in_out = "input"`) |
| PHY | Motorcomm YT8512 at MDIO address 0, 10/100 Mbit/s, reset line GPIO3_B7 (`snps,reset-gpio`, 10 ms low, then 50 ms) |
| PHY ID | 0x0128, the YT8512B. Verified on the unit (DHO924S, OOS 0.1.12, 2026-11-15): read from the PHY's `phy_id` in sysfs, and the kernel binds its `YT8512B Ethernet` driver, which matches that ID only |
| Kernel | `stmmac` and the PHY driver `motorcomm` built in, the Rockchip glue `dwmac-rockchip` a module that rcS loads with the MAC address (`oos-board ethernet`, section 8); no PHY interrupt: phylib reads the PHY once a second |
| MAC address | fixed per SD card: `02:` and 5 bytes of the MD5 of the card's CID (rcS, step 2, `oos-mac`), given to the driver at probe (section 8); `eth.mac` (section 6) names another |
| Address | none without a cable; with one DHCP (`udhcpc`, 5 tries), else a link-local address 169.254.x.y/16 (RFC 3927: from the MAC, checked with `arping -D`, another one if it is taken; the top bar says `LAN · local`). A computer on the same cable without DHCP takes such an address itself, so it reaches the scope without any set-up (with `net.allow` only if 169.254.0.0/16 is listed, section 6). A server that comes later still gives DHCP |

System > Network shows the address of eth0 and the speed of the link (`192.168.1.20 · 100 Mbit/s`).

## 2. A link at 10 Mbit/s

A user reported that Ethernet came up at 10 Mbit/s after every cold start, and at 100 Mbit/s every time after
unplugging and plugging the cable in again.

**What OOS does (System > Network > 10 Mbit retry, on by default).** oos-ui reads `/sys/class/net/eth0/carrier` and
`speed` once a second. When a link has been up at 10 Mbit/s for 3 s, it restarts the autonegotiation once: the
ethtool request `ETHTOOL_NWAY_RST` (what `ethtool -r eth0` sends), which sets the restart bit of the PHY's control
register. The link drops for about two seconds and comes back with whatever the two sides agree on. It does not take
the interface down (`ip link set eth0 down` would delete the default route, and the DHCP client of rcS is gone by then),
so addresses and routes stay. Nothing goes out to the network: it only concerns the cable to the next switch. A DHCP
request of rcS that falls into the break is answered at one of its next tries, at the latest by the try every 30 s that
follows the fallback address.

Limits, so that a partner that really runs 10 Mbit/s sees no loop:

- one restart per link-up; a link that comes up within 20 s after a restart is its result and gets none,
- at most 3 restarts per start of oos-ui (a cable plugged in again later counts as a new link-up).

The log `/tmp/oos-ui.log` shows each restart with the PHY's registers before it, and the result:

```
oos-ui: eth0 up at 10 Mbit/s full, restarting the autonegotiation (1 of 3; phy 0 bmcr=1100 bmsr=786d anar=01e1 anlpar=0061 aner=0001)
oos-ui: eth0 after the restart: 100 Mbit/s full (phy 0 bmcr=3100 bmsr=786d anar=01e1 anlpar=45e1 aner=0001)
```

(The register values above show the format, they are not a measurement.) `anar` is what the scope offers (`01e1`:
10 and 100, half and full duplex), `anlpar` what the partner offered, `aner` bit 0 whether the partner negotiates at all.
With `anlpar` 0 or only 10 Mbit bits, the partner either did not negotiate (parallel detection) or offered only 10.

**Not verified on hardware:** the restart, and whether it ends at 100 Mbit/s where a replug does. If it does not, the
log lines above are what is needed to find out why.

### 2.1 Possible causes in the kernel (not verified on hardware)

Read from the sources of the OOS kernel (6.12 with Rockchip's tree), not measured:

1. **Auto sleep of the PHY.** The YT8512 driver (`yt8512_config_init`) switches the PHY's auto sleep off (extended
   register 0x2027 bit 15), but only when eth0 is brought up (`ip link set eth0 up` in rcS), seconds after power-on.
   Until then the PHY runs with its power-on defaults. If its link pulses in that state look like plain 10BASE-T link
   pulses to the switch, the switch picks 10 Mbit/s by parallel detection and keeps it while the link stays up. A replug,
   and probably the restart above, makes both sides negotiate from the start. This fits the report (every cold start,
   never after a replug) best. A check: `aner` bit 0 and `anlpar` in the log line of a cold start.
2. **No soft reset with this clock set-up.** `yt8512_clk_init` returns early when the MAC's clock is `"input"`, as in the
   OOS device tree. Then the PHY gets no soft reset after the driver's settings, and the negotiation that started at
   the hardware reset (at boot, when the MDIO bus registers, long before eth0 is up) stays, unless phylib finds the
   advertisement register different from what it wants (pause bits, for example) and restarts it when eth0 comes up.
3. **Speed read before it is resolved.** `yt8512_read_status` takes the link from the standard status register and the
   speed from the PHY-specific status register (0x11, bits 15:14), without looking at that register's "speed and
   duplex resolved" bit (bit 11) or its own link bit (bit 10); the YT8521 code takes link and speed from register 0x11
   together. (That the YT8512 has the same bits as the YT8521 is assumed from the driver.) Read in the moment the link
   comes up, the field may still say 10 Mbit/s. phylink sets the MAC from the speed at link-up and does not change it
   while the link stays up, while `/sys/class/net/eth0/speed` follows the PHY at every read. This would rather show as a
   link that does not work than as a slow one, and the retry of this section would not see it.
4. **A stray register write.** `yt8512_led_init` writes the LED1 value to extended register 0x0010
   (`YT8512_LED1_BT_ON_EN` used as the address) instead of 0x40c3. What register 0x0010 of the YT8512 does is not
   known here.
5. **Reset timing.** The reset pulse comes from the deprecated `snps,reset-gpio` of the MAC node (10 ms low, 50 ms
   wait). Whether the YT8512 needs a longer wait after reset is not known; `reset-gpios` with `reset-assert-us` and
   `reset-deassert-us` in the PHY node would be the current way.

Next steps on a unit with the problem: the two log lines of a cold start; `dmesg | grep -i -e eth0 -e yt85` (driver
name, speed at link-up); what the switch shows for the port before and after the restart. If the restart ends at
10 Mbit/s again where a replug gives 100, the next thing to try is a longer break: the PHY's power-down bit for a second
or two, which the switch sees like a pulled cable. It is not done now because it is not known whether the YT8512 keeps
its clock outputs running in power-down.

## 3. Date and time

The DHO800/DHO900 keeps no time while it is off: without an RTC battery the clock starts in 2013 at every power-on.
System > Date and time sets it from an NTP server or by hand.

| Row | Default | What |
|---|---|---|
| Now | | local date and time, and the zone; "(not set)" until NTP or a hand entry set the clock in this boot |
| Time from NTP | **Off** | On: the clock is set from the server once a network link is up |
| NTP server | **DHCP** | DHCP: the server the DHCP lease names (see below); the picker also lists a few public servers; Other takes a name or an address on the keyboard |
| NTP state | | Off / Waiting for a network link / Asking the server / Synced at 14:30:05 (+0.03 s) / the last failure and the last sync. With DHCP: the server asked and where it came from, `Synced 14:30:05, 192.168.1.1 (DHCP)` or `no answer, pool.ntp.org (no DHCP)` |
| Sync now | | asks the server at once |
| Time zone | UTC | DHCP: the zone the DHCP lease names (see below), shown with its source, `CET (DHCP)` or `CET (no DHCP)`; 22 common zones with their daylight saving rules; Other takes a POSIX time zone string |
| Set the clock | | the local date and time on the keyboard, `2026-11-11 14:30` |

**Off by default.** With Time from NTP off, OOS sends nothing to the outside. On, it sends one UDP packet of 48 bytes to
port 123 of the server per sync (and a DNS request for its name to the server from DHCP), once after a link came up and
then every hour.

**NTP server = DHCP.** The DHCP client asks for option 42 (NTP servers, RFC 2132) on eth0 and wlan0 (`udhcpc -O
ntpsrv`); `udhcpc.script` writes the servers of a lease, space separated, to `/tmp/oos-dhcp-ntp.eth0` or
`/tmp/oos-dhcp-ntp.wlan0` and removes the file when the lease ends or names none. Each request takes the first server of
eth0's file, else of wlan0's, and `pool.ntp.org` when there is neither; the files are read at the request, so a new
lease counts from the next one. This is the default for a new settings file (`ntp.server = dhcp`); a file that names a
server keeps it. Time from NTP stays off by default. In a lab whose DHCP server hands out its own NTP server the scope
then asks that one and nothing outside. (A server whose name is the single word `dhcp` cannot be chosen.)

**Time zone = DHCP** (`tz = dhcp`). The DHCP client also asks for option 100 (a POSIX `TZ` string, RFC 4833; `udhcpc
-O tzstr`); `udhcpc.script` writes it as it came to `/tmp/oos-dhcp-tz.eth0` or `.wlan0`, never runs it. oos-ui takes
eth0's string, else wlan0's, only when it is a valid zone (ASCII, at most 60 characters, the full POSIX grammar of
`clock::Tz::parse`); otherwise `tz.fallback` (default `UTC0`). It looks again once a minute, so a new lease counts within
a minute, and logs a change. Option 101 (a tz database name such as `Europe/Amsterdam`) is not asked for: the image has
no zoneinfo to turn a name into rules. Other on the keyboard starts from the fallback.

**How a sync works.** oos-ui has its own SNTP client (`ui/system/src/sntp.rs`, RFC 4330: version 4, client mode, one
request and one answer, the originate time checked, kiss-o'-death and unsynchronised servers refused); the busybox of
the image has no `ntpd`. A worker thread does the exchange, so the screen never waits on the network. The clock is
stepped (`clock_settime`) when it is off by 50 ms or more. When a link comes up (Ethernet with a cable and an address,
or WLAN with an address), the first request goes out 3 s later, after DHCP set the route and the name server. A failure
is tried again after 15 s, 30 s, 1 min and so on up to every 15 min; a success again after an hour. The log
`/tmp/oos-ui.log` has a line per sync with the server's address, its stratum, the offset and the delay.

**Time zone.** A POSIX `TZ` string: `std offset [dst [offset] [,start[/time],end[/time]]]`, the offset counted west of
Greenwich as in POSIX. Examples: `CET-1CEST,M3.5.0,M10.5.0/3` (Berlin), `EST5EDT,M3.2.0,M11.1.0` (New York),
`IST-5:30` (India), `<+04>-4` (4 hours east, no daylight saving time). `Mm.w.d` is day d (0 = Sunday) of week w (5 = the
last) of month m; the start time is in standard time, the end time in daylight saving time, 02:00 if left out. Without
rules, daylight saving time follows the US rules. The zone applies to everything the screen shows and to file names.
oos-ui also gives the current offset to the kernel (`settimeofday` with a zone only), which uses it for the time stamps
on a FAT stick: those are local time, so a computer shows them right. exFAT and ext4 keep UTC.

**File names.** Once the clock was set in this boot (by NTP or by hand), new files carry the local date and time:
`shot-20261111-143005.png`, `wave-20261111-143005.csv`, `la-...`, `log-...`, `events-...`, with `-2`, `-3` for a second
file in the same second. Before that they are numbered as before (`shot-001.png`). A file `/tmp/oos-clock.set` tells a
restarted oos-ui that the clock is right. The web page names its downloads the same way (`oos-20261111-143005.png`):
it asks the scope for its local time (`/stamp`), and takes the computer's own time while the scope's clock is not set.

**Not verified on hardware:** setting the clock, the sync over Ethernet and WLAN, DNS through the name server of DHCP,
the zone for FAT time stamps. Verified on the host: the SNTP packets, an exchange with a local server, the time zone
rules, the schedule, the settings file, the page.

## 4. Remote services

System > Network > Remote services has a switch for each service, next to where it is reached:

| service | port | what goes with it |
|---|---|---|
| Web remote | 8080 | live picture, keys and touch, downloads, LXI identification, MCP, **the update page** |
| SCPI | 5555 (TCP) | the SCPI commands |
| VXI-11 | 111 (portmapper, TCP and UDP) and 9009 | SCPI through VISA (LXI instruments) |
| HiSLIP | 4880 (TCP) | SCPI through VISA, `TCPIP::<name>.local::hislip0::INSTR`; **off by default** |
| SSH | 22 | a root shell with the scope's own password or a trusted key (section 7); **SSH settings** next to it |
| USB network | the rear USB port | a network link to the computer on the cable: the services above at the scope's address on it ([usb-device.md](usb-device.md)); **USB address** next to it |

Every route of the web remote, with what it answers and its mark, is in [http.md](http.md).

The replies of the remote services hold their memory in one account of oos-ui (`oos_system::replies`,
[ADR 0107](adr/code/0107-the-remote-transports-share-one-reply-budget-per-link-and-in-all.md)): at most 64 MiB and
320 KiB per client (a web connection, an SCPI connection, a VXI-11 connection with the links it made, a HiSLIP session
with both its channels; the 320 KiB hold what a transport puts around the longest answer, up to HiSLIP's headers on
messages of 4 KiB) and about 145 MiB for all clients together, apart from the memory of the acquisition
([memory.md](memory.md)). A reply holds its room at its length, from when it is made until its last byte is written
or its client is given up; the protocol's own small answers around it (an RPC reply header, a HiSLIP control message)
take none, so a call that hands an answer out or clears it always runs. The web remote refuses a reply that does not
fit now as busy (503), one larger than a client may hold at all as too large (409). SCPI, VXI-11 and HiSLIP wait
instead: a program whose answer has no room now waits, as behind a `*OPC?`, and goes on once the clients that hold
long replies have taken them; the programs that wait get the room oldest first. Its answers so far stay; a short
answer (up to 64 KiB, such as `*ESR?`) is kept while it waits, a long one (a waveform, a picture) is made again then,
from the state at that time, so no long answer is held outside the account (`ui/remote/src/room.rs`). What the client
sends meanwhile waits behind it; a VXI-11 device_read finds nothing yet (error 15). A program that holds room for
answers it has made and finds no room for the next one for 2 s (the time a client that takes no reply is given) gives
up: it answers what it has, the short answer it kept included, and queues -363; so two programs that each hold part
of the account and wait for the rest do not wait for each other for good. A program with several long answers behind
a slow reader (`:WAVeform:DATA?` of two channels in one message) can therefore end so. One that holds no room (a
single long answer) keeps nobody from room and waits as long as it takes: the replies ahead of it are written, or
given up by their own limits. A program whose client closes its side while it waits is dropped with its room at
once. An answer larger than a client
may hold ends its program with -363 ([scpi.md](scpi.md#errors-and-compatibility-limits)). Every service has it from
0.2.4 on.

Each of these services takes at most 8 connections at once, and 6 of them from one client (an IPv4 address, an IPv6
/64), so two places stay for the others. A HiSLIP session takes two of them, its synchronous and its asynchronous
channel: that is 4 sessions, 3 from one client. The web remote answers one more with 503 ([http.md](http.md)); SCPI
and VXI-11 close it at once; HiSLIP sends FatalError 4 ("maximum number of clients exceeded") and closes it. VXI-11
keeps at most 16 links, 12 of one client: create_link answers more with error 9 ("out of resources"). Each refusal is
logged in one log of the process (`net::log_refusal_of`), its line naming the service: at most one line a second per
service and status, with the number left out since. Each service takes at most 32 new connections from its listener in
one pass of the frame loop, the refused ones among them (`net::MAX_ACCEPTS`); a flood beyond that waits in the
kernel's backlog for the next passes, so one pass stays short for the screen and the clients held.

Web remote, SCPI and VXI-11 are on by default, SSH is off unless the image or the user switches it on, HiSLIP is off
until it has run on a unit ([ADR 0102](adr/system/0102-hislip-on-the-scope-is-a-switch-of-its-own-off-by-default.md)),
and USB network is off until it has run on more units (ADR 0010). A service
switched off closes its port at once, with the connections on it. Switching off the web remote also takes away the
update page: an update then comes from a USB stick. SSH is the only shell on the network: `rcS` starts it at power-on
(`/bin/oos-ssh`, which reads `remote.ssh` from the system settings, section 6), and oos-ui starts or stops it when its
switch changes. There is no telnet (ADR 0054): an image of this version starts no `telnetd`, nothing listens on port 23,
and the image's busybox has no `telnetd` (ADR 0078); a `remote.telnet` line that an earlier version wrote is read
without a complaint and left out when the file is written again. The serial console (UART2) keeps its shell without a login.

The last row: **Allowed**, the addresses that may reach the scope (`net.allow`, section 6), and **Firewall** beside it,
which shows the state in force: `on`, `on: this network` (no list), `applying` while a change is being put in force,
`failed: see the log` when the firewall or SSH could not follow it.

HiSLIP (`remote.hislip`) is a switch of its own, independent of SCPI and VXI-11: switched on, the scope listens on
TCP 4880, announces `_hislip._tcp` and names the `hislip0` resource in its LXI identification; switched off (the
default, and every value but `on`, `true` or `1`, also over an image default of `on`), the port closes with its
connections and sessions and both entries go. A port still held at the start (the oos-ui before, ending) is tried again
once a second while the switch is on, as for the web remote and SCPI. The firewall has no port rule for it, as for the
other services: a switch that is off is a closed port.
A computer (`--serve`, or oos-ui without the scope) always serves HiSLIP, on 4880 or `--hislip-port`, and no VXI-11
([ADR 0024](adr/system/0024-vxi11-on-the-scope-hislip-on-a-computer-own-discovery.md)); its Remote services page
shows both rows as they listen there (HiSLIP with its port, or off while the port is held; VXI-11 off), and the two
switches change nothing but say why. The switch is tested on the host; HiSLIP on a scope is not yet verified on
hardware. When the synchronous connection finishes closing, the server releases its session and closes the paired
asynchronous connection in the same pass. If the client closes only its write side, accepted replies drain in order
before the synchronous connection closes. Closing the asynchronous connection first leaves the synchronous connection
usable.

### 4.1 The scope by name: mDNS and DNS-SD

The sixth row of the page: **mDNS** (on by default) and **Name**, which shows where the scope is reached,
`dho924s-123456.local`. A computer on the same network opens the web remote at `http://dho924s-123456.local:8080`,
also when the scope only has a link-local address (169.254.x.y, a cable straight to a computer without DHCP), and
VISA reaches it at `TCPIP::dho924s-123456.local::INSTR`. macOS, iOS, Linux with Avahi and Windows 10 and newer resolve
`.local` names by themselves.

**The name.** At the first start oos-ui makes it from the model and the last six digits of the serial number
(`dho924s-123456`) and writes it to `/oos/system.conf` (`net.name`). The Name picker offers it, the name set, and
Other: the keyboard takes 1 to 63 letters, digits and hyphens (one DNS label, not starting or ending with a hyphen;
upper case is taken as lower case). The name is also the kernel's host name: rcS sets it at power-on and the DHCP
client sends it (`udhcpc -x hostname:`), so a router lists the scope by it. A new name counts for mDNS at once, for the
router from the next lease (the next start, or the next WLAN connection). Without `net.name` (the very first start)
rcS uses `oos`. An SD card moved to another scope keeps its name: choose the one from model and serial in the picker.

**What it answers.** oos-ui has its own responder (`ui/system/src/mdns.rs`, RFC 6762 and RFC 6763), in a thread of its
own that uses `poll` to wait for packets, timers, settings changes or shutdown while on, and blocks on the control
channel while off. There is no avahi on the image. It listens on UDP port 5353 at 224.0.0.251 and, with
`net.ipv6 = on` (section 8), at ff02::fb, on every interface that is up, has an address and takes
multicast (eth0, wlan0), and looks at the interfaces every 2 s: a cable plugged in later, DHCP after the link-local
address, a WLAN stick. With each packet it reads the interface it came in on and whether it was sent to the group or
to the scope itself: on Linux (the scope) and macOS from one IP_PKTINFO message, on FreeBSD, DragonFly, OpenBSD and
NetBSD (oos-ui on such a computer) from IP_RECVDSTADDR and IP_RECVIF, which those systems send instead
(`ui/system/src/mdns/net.rs`).

| name | type | data |
|---|---|---|
| `<name>.local` | A | the address of the interface the question came in on (no AAAA unless `net.ipv6 = on`: off, the scope has no IPv6 address, section 8) |
| `y.x.254.169.in-addr.arpa` (the IPv4 address reversed) | PTR | `<name>.local` |
| `_services._dns-sd._udp.local` | PTR | each service type below that is switched on |
| `_http._tcp.local` | PTR, SRV, TXT | web remote: port 8080, `path=/` |
| `_scpi-raw._tcp.local` | PTR, SRV, TXT | SCPI: port 5555 |
| `_vxi-11._tcp.local` | PTR, SRV, TXT | VXI-11: port 111 |
| `_ssh._tcp.local` | PTR, SRV, TXT | SSH (section 7): port 22, only while oos-ssh listens (`remote.ssh = on`, `net.allow` set, firewall loaded; looked at once a second, so it follows a change of Allowed) |

The instance name a computer lists is `Rigol DHO924S OOS (123456)` (with a name of its own: `Rigol DHO924S OOS
(lab-scope-3)`). A service switched off is not announced; its records get a goodbye. A name of the scope without the
type asked for is answered with an NSEC record of the types it has (A, so a question for AAAA gets a quick "none").

Before it answers, the responder probes for the name three times 250 ms apart and announces its records twice, a second
apart (RFC 6762 §8). It does that again after each change of the name, the services or the interfaces. When another
host already has the name, the scope takes `<name>-2`, `<name>-3` and so on, and the Name row shows the one in use
(the setting stays; a conflict over the instance name gives `... (2)`). The log `/tmp/oos-ui.log` has a line when the
records are announced and one for each conflict:

```
oos-ui: mDNS: dho924s-123456.local on eth0 wlan0, services _http._tcp _scpi-raw._tcp _vxi-11._tcp
oos-ui: mDNS: dho924s-123456.local is taken (dho924s-123456.local type 1), now dho924s-123456-2.local
```

Questions with the unicast-response bit get a unicast answer; a question from a port other than 5353 (a plain DNS
resolver) gets a legacy unicast answer with its id and question and a TTL of at most 10 s, so these work as well:

```
dig @224.0.0.251 -p 5353 dho924s-123456.local
dig @224.0.0.251 -p 5353 -x 169.254.7.9
dns-sd -B _scpi-raw._tcp            (macOS: browse; avahi-browse -r _scpi-raw._tcp on Linux)
dns-sd -G v4v6 dho924s-123456.local
```

**Switching it off.** mDNS = Off (`remote.mdns = off`) sends a goodbye (TTL 0) for every record and closes port 5353;
the scope then answers nothing on it. It is on by default because it only works on the local link: routers do not
forward 224.0.0.251 and ff02::fb, and it sends nothing but the answers, the probes and the announcements. oos-ui also
sends the goodbye when it ends.

**With the firewall** (section 6): mDNS questions come in from the asking computer's own address, so a
computer inside `net.allow` reaches the responder and one outside does not, like every other service. With
`net.ipv6 = on`, questions over IPv6 (from fe80:: addresses) are dropped unless `fe80::/10` is listed; computers ask
over IPv4 as well. With mDNS the web remote is at `http://<name>.local:8080` (the web server's
rebinding guard takes `.local` host names); the unit's name is `dho924s-<last six digits of the serial>`.

**Verified on the host only** (macOS): the packets, compression, probing, conflicts, the answers (unit tests), and the
responder on en0 with mDNSResponder (`dns-sd -G` and `-B` found the test name and its services), and both forms of
reading a packet's interface and destination against the macOS kernel, which sends both (unit tests in
`mdns/net.rs`). FreeBSD and NetBSD: built only (`cargo check`), not run. **Not verified on hardware:** the responder
on the scope, the host name in the DHCP request.

## 5. `/oos/system.conf`

`key = value` lines, written by oos-ui when a setting changes (one step, then a sync: the scope is switched off at the
mains). Without `/oos` (no data partition, or one `oos-mount-data` left unmounted because `e2fsck` failed, e.g. after
a power cut during a write) the file is `/tmp/oos-system.conf` and is lost at power-off; the scripts of the image read
that file then (`oos-conf`, section 6), so SSH and the firewall follow what is set on the screen. A start without
`/oos` begins with the image defaults: `/tmp` is empty at power-on. A value that does not parse keeps
its default and is named in `/tmp/oos-ui.log`; lines of other keys stay in the file. In the lists `features.off` and
`decoders.off` a word that starts with `#` is no id: it is left out and named in the log, the other words stand
(written out after its space it would start a comment).

```
# OOS system settings: key = value (oos-ui, System menu)
ntp = off
ntp.server = dhcp             # or a server name or address
tz = UTC0                     # or dhcp (section 3)
tz.fallback = UTC0            # with tz = dhcp, while no lease names a valid zone; written when not UTC0
eth.retry_10m = on
net.show_addr = off           # System > Network > Show address: the LAN and WLAN boxes show the address
                              # (off by default: their name beside a green dot, or "-" without a link, only as
                              # wide as that; pictures of the screen are passed on)
remote.web = on
remote.scpi = on
remote.vxi11 = on
remote.hislip = off           # HiSLIP on TCP 4880 (section 4); off by default
remote.ssh = off
ssh.password = on
remote.mdns = on              # mDNS and DNS-SD (4.1)
net.name = dho924s-123456     # the name on the network, written at the first start
graphics = gpu                # System > Graphics: gpu or cpu (gpu/README.md)
usb.net = off                 # the rear USB port as a network link (usb-device.md); off by default
```

## 6. Firewall, remote access and the MAC address

Three keys of the system settings that rcS reads before the network comes up (`oos-conf`). Each one is looked up in
`/etc/oos/system.conf` first (the defaults of an image built for one unit: `OOS_UNIT`, docs/models.md 4.2), then in
the file oos-ui writes: `/oos/system.conf` when the data partition is mounted (`/oos/setups` is a directory, the test
of the scripts and of oos-ui), else the settings in RAM, `/tmp/oos-system.conf` (section 5). The last line wins, also
one with an empty value. oos-ui keeps these lines when it writes the file. Every script of the image reads the system
settings through `oos-conf`; the update reads `update.releases_only` by the same rule, but keeps `/oos/system.conf`
without the data partition too, so that the switch fails closed ([update.md](update.md#release-statement)).
Without `/etc/oos/system.conf` and without the keys everything is as before. The same image default applies to the keys
of section 5 (oos-ui and rcS read it first), so a unit image can ship `remote.ssh = on`: SSH at power-on without a
setting on the scope.

| Key | Default | What |
|---|---|---|
| `net.allow` | (none): this network only | address prefixes, `192.0.2.0/24 fd00::/8`, and the word `onlink6` for the IPv6 prefixes on the link (section 8). Firewall: inbound only from them; oos-ui: `POST /update`, `/mcp`, SCPI, VXI-11 and HiSLIP only from them. Without a list the firewall lets in link-local and the IPv4 and IPv6 prefixes on the link; `0.0.0.0/0 ::/0` lets in every address |
| `net.ipv6` | `off` | `on`: stable IPv6 addresses, the services and mDNS on IPv6 too; any other value: no IPv6 on any interface but `lo` (section 8) |
| `eth.mac` | `cid` | `cid`: from the card's CID as before; `vendor`: the LAN MAC in vendor.bin, as the stock system uses it; or an address `02:00:00:00:00:01` |

**Firewall** (`oos-firewall`, nftables, table `inet oos_fw`, before SSH and oos-ui start). Inbound passes: loopback,
answers to what the scope sent (DHCP, DNS, NTP; connection tracking), IPv6 neighbour discovery, DHCP replies, and
anything from a listed prefix. The rest is dropped, on Ethernet and WLAN alike. Outbound is not limited. An entry that
does not parse is left out and logged (`/tmp/oos-net.log`, kernel log): an IPv4 address of four numbers up to 255, an
IPv6 address of up to eight groups of 1 to 4 hex digits with at most one `::`, each with an optional `/length`. A
list of which nothing parses closes everything but loopback rather than opening it, and so does a ruleset nft refuses
anyway.

**Without a list** (no `net.allow`, or an empty one) the firewall admits this network only, not every address:
link-local (`169.254.0.0/16`, `fe80::/10`) and the prefixes on the link, which the scope learns from its networks.
IPv6: the set `onlink6` (section 8). IPv4: the set `onlink4`, the routes without a gateway that `ip -4 route show`
lists (the networks of the addresses DHCP gave, Ethernet and WLAN), not those on `lo` or the USB cable (its prefix
passes on the gadget's interfaces only, [usb-device.md](usb-device.md)). A rogue DHCP server could hand out a huge
netmask, so an IPv4 prefix counts only when it is /16 or longer, or lies inside a private range of RFC 1918 with at
least that range's length (`10.0.0.0/8` from /8, `172.16.0.0/12` from /12; `192.168.0.0/16` is /16 anyway):
`0.0.0.0/1` or `1.0.0.0/8` on the link is left out. Up to 0.2.3 an empty list loaded no firewall; with
`net.ipv6 = on` the scope's global IPv6 addresses then answered on the web server (8080, `/update` included), SCPI and
VXI-11 from wherever the prefix is routed. Every address, as before, takes an explicit `net.allow = 0.0.0.0/0 ::/0`.
Link-local is the only address range fixed in the ruleset; the watcher (`oos-firewall watch`, rcS) runs without a list
too and keeps both sets up to date every 10 s, so until it first looks after a DHCP lease (at most 10 s) only
link-local and the USB cable pass. SSH still needs a list (section 7).

`oos-firewall reload` (oos-ui, after a change of Allowed) stops the watcher of the old list, applies the new one in one
step (nft replaces the table whole) and starts a watcher as rcS does; it ends at once for a list without `onlink6`.
Without a list it applies the ruleset of this network, which leaves the scope as a start without the key.
A connection that is open already keeps passing (connection tracking): a list without its address refuses only new
ones; an SSH session from there stays until it ends, unless the list is removed, which ends SSH (section 7).
`nft` is a static build in the image (`rootfs/build-nft.sh`, nftables 1.1.3).
The link-local fallback address (169.254.x.y) is reachable without a list; with one, add `169.254.0.0/16` to
`net.allow` for a computer on a direct cable.

**oos-ui** reads `net.allow` at the start; its servers share that list with Allowed, which sets it after a change
(`netacl::Shared`). They apply it a second time per connection: `POST /update` and `/mcp` answer 403 to others as soon
as the request head is in (the body is not read; each request is checked, so a change counts from the next one), SCPI,
VXI-11 and HiSLIP close the connection. After a change they also close the connections they hold from
an address the new list leaves out. The page, the live picture, `/cmd`, the downloads and `POST /waveform` (a
reference upload, nothing written to storage) stay open to the firewall's prefixes. Loopback is always allowed, and so
is the computer on the USB cable. Without a list oos-ui's own check admits this network only, as the firewall, so the
services that change the scope stay closed to other addresses when the firewall failed to load: link-local
(`169.254.0.0/16`, `fe80::/10`), the IPv4 networks of the addresses of the interfaces that are up (address and netmask,
by the length rule above; the USB cable's interfaces have the scope's address alone) and the IPv6 prefixes in
`/tmp/oos-net6.prefixes` (section 8; the firewall writes it, so without that file IPv6 is link-local only). Both
are read at each check that needs them, no cache. Up to 0.2.3 oos-ui's own check let every
address in without a list.

**On the scope**: System > Network > Remote services > **Allowed** shows the list in use (`this network` without
one). Its picker offers that list, every network the scope is on (each IPv4 address with its netmask, e.g.
`192.168.1.0/24` for Ethernet and one for the WLAN; the link-local `169.254.0.0/16` only when there is no other) and
Other on the keyboard, which starts with the list or, without one, with the first network. An entry is checked as
oos-ui reads the key (`netacl`): every word must be an address prefix as above or `onlink6`, IPv6 without dotted IPv4. Anything else
is refused with a message on the keyboard and nothing is written. What is taken goes to `/oos/system.conf` in its
plain form (`192.168.1.7/24` becomes `192.168.1.0/24`, a single address `/32` or `/128`); an empty entry removes the
line, so the image default applies again (none on most images: this network only, SSH stays off).

A change takes effect at once. When it is saved, oos-ui's own list changes (connections from outside it are closed, as
above); then a thread of its own runs `oos-firewall reload`, and with the SSH switch on `oos-ssh restart` (a list) or
`oos-ssh stop` and `start` (no list: SSH ends with its sessions and shows `off: needs net.allow`), so the scope is as a
start with the new list would leave it. The toast says `Allowed: <list>, in force` (`No address list: this network
only, in force`), or names what failed, with the log (`/tmp/oos-net.log`, `/tmp/oos-ssh.log`, and oos-ui's own); the
**Firewall** row says `applying` until then, `failed: see the log` after a failure, else `on` or `on: this network`. A
save that fails changes nothing. On a computer (`--serve`) there is no firewall: only oos-ui's list
changes, and without a list it admits the computer's own networks: a browser or SCPI client on the computer itself
(loopback, or one of its own addresses) and the computers of its LAN, IPv6 only link-local (no prefix file there). Leave the computer that should reach the scope inside the list: a change that leaves it out closes its SCPI
connection at once and refuses its next update. There is no SCPI command for it: SCPI has no login.

**MAC**: the address is the permanent one of eth0 (section 8). `oos-mac` only reads the setting; nothing writes it but
the user. A unit image (`OOS_UNIT`) may set `eth.mac` in `/etc/oos/system.conf`, and a line in `/oos/system.conf` wins
over it: on a bench unit, keep the address in one of the two. An address that is not unicast or not six colon-separated bytes falls back to `cid` (logged). `vendor` asks the board
(`oos-board mac`; on the DHO800/DHO900 `oos-fpgad model`, which needs the keys of vendor.bin, docs/models.md 1); without
them it falls back to `cid` as well.

Verified on the unit (DHO924S, 2026-11-29, the script run from `/tmp` with an empty list): the ruleset of this
network loaded, `onlink4` and `onlink6` holding exactly the unit's networks, on-link addresses members and outside
ones not, the web remote and SCPI answering from the LAN, `watch` following a route added and removed, and the
unit's explicit list giving the ruleset it gave before. Not verified on hardware otherwise. Verified on the host:
the ruleset loads into a Linux kernel with the
static `nft` (arm64 container), `oos-conf` and `oos-mac` under busybox, the files `oos-conf` reads with and without
the data partition (`tools/tests/test_oos_conf.py`), the address lists of oos-ui and its check
without a list against a list of interfaces given by the test (`netacl` tests),
the Allowed row: shown, refused, written and read back (`ui::remote::tests`, `sysconf::tests`); a change followed by
the web server and SCPI without a restart, an SCPI connection from outside the new list closed (`http::tests`,
`scpi::tests`); the steps a change runs, the toast and the row (`ui::remote::tests`, with a stand-in for the scripts);
`oos-firewall reload` with and without `onlink6` and without a list; without a list: the ruleset of this network, the
IPv4 prefixes taken from a route list (a private /24, `10.0.0.0/8` and `172.16.0.0/12` taken; `1.0.0.0/8`,
`0.0.0.0/1`, a route through a gateway and `lo` left out), the set `onlink4` loaded and followed by `watch`; an explicit
list giving the ruleset it gave before, and `0.0.0.0/0 ::/0` loaded (`tools/fw-sim.sh`).

## 7. SSH

Dropbear (`rootfs/build-dropbear.sh`: static, arm64, built in Docker; no X11 or agent forwarding) with OpenSSH's
`sftp-server` for the SFTP subsystem (`rootfs/build-sftp-server.sh`: that program alone, static, without OpenSSL and
zlib, installed as `/bin/sftp-server`, the path Dropbear is built with). Versions and checksums: `rootfs/deps.lock`
(docs/fork/deps.md). `/bin/oos-ssh` starts it from rcS
after the firewall, in the background, and oos-ui restarts or stops it when a setting changes. Log: `/tmp/oos-ssh.log`.

**When it listens.** Only with `remote.ssh = on`, a non-empty `net.allow` (section 6) and the firewall table loaded.
The keys are read through `oos-conf` (section 6): without the data partition from the settings in RAM, so the switch
and Allowed set on the screen count there too, until power-off (verified on the host only, not yet on hardware).
Without `net.allow`, or when `nft` refused the ruleset, port 22 stays closed (state `off: needs net.allow`,
`off: firewall not loaded`), so SSH never opens to a network that was not named. Remote services > Allowed sets the
list (section 6) and SSH follows it at once when its switch is on: a list set starts the listener after the firewall
is loaded, a changed one restarts it (sessions stay; the firewall refuses new connections from outside the list, an
open session stays until it ends), a list removed ends the listener and every session. Built-in default: off. The
DHO804 unit image sets `remote.ssh = on` together with its `net.allow`, so that unit has SSH from its first start: on
a LAN that is already limited to one prefix, a random password is an acceptable first login, and it is what lets
`ssh-copy-id` add the first key.

**Developer access.** An image built with `/etc/oos-ssh/dev-access` (a `net.allow` line of address prefixes) listens at
every start for the keys of its own `/etc/oos-ssh/authorized_keys` only, whatever `remote.ssh`, `ssh.password` and
`net.allow` say; the firewall opens port 22 to the file's list alone, ahead of its other rules, and keeps the settings'
list for every other port; host keys and password are made in `/run/oos-ssh` in RAM ([ssh.md](ssh.md), Developer
access).

**First start.** The scope makes, once, in `/oos/ssh` on the data partition (kept over updates and power-offs; without
the partition in `/run/oos-ssh`, made again at every start; not under `/tmp`, which everyone may write to, as
Dropbear takes no key below such a folder):

| file | what |
|---|---|
| `password` | the root password: 16 characters from 31 that cannot be mixed up (no i, l, o, 0, 1), about 79 bits, from `/dev/random`, in four groups: `k7m2-p9xq-4tnv-hc8w` |
| `dropbear_ed25519_host_key`, `dropbear_ecdsa_host_key` (and `.pub`) | the host keys |
| `authorized_keys` | the trusted keys, empty at first |

The folder is `0700`, the files `0600`. At every start oos-ssh writes `/etc/passwd`, `/etc/shadow` (SHA-512 crypt of the
password) and `/etc/shells` into the RAM root, and links `/root/.ssh` to the SSH folder. Root is the only user: the
image has no other accounts, and every OOS program runs as root.

**System > Network > Remote services.** The SSH switch stands with the other services; **SSH settings** next to it
opens:

| row | what |
|---|---|
| State | what oos-ssh did: `on: password and keys`, `on: keys only`, `on: password kept, no key`, `off: ...` |
| Password login | On: password or key. Off: keys only. **Refused while no trusted key is there** ("Import a trusted key first: password login off without one locks root out"). oos-ssh checks the same at every start: with `ssh.password = off` and no key line in the file it keeps password login on |
| Show password | a dialog with `ssh root@<address>`, the password and the host key fingerprint; closed by a tap. The password is never on the page itself. The web remote mirrors the screen, so a viewer of the web remote sees the dialog while it is open |
| Host key | the start of the ed25519 host key's SHA-256 fingerprint, the same that `ssh` shows at the first connection |
| Trusted keys | how many |
| List keys | comment and fingerprint of each key |
| Import keys from USB | every `*.pub` file and `authorized_keys` in the stick's top folder and in `OOS/`: plain keys (ed25519, ECDSA, RSA from 2048 bits, FIDO `sk-` keys), each once, at most 100. Lines with options (`from=`, `command=`) and private keys are not taken; the toast says how many were added, already trusted, or refused and why |
| Remove a key | a picker of the keys. **The last key cannot go while password login is off** |

Changes to the keys apply to the next login; Dropbear reads the file at every one. Password login on or off restarts the
listener: sessions stay. SSH off ends the listener and every session.

**From a computer**, with the password from Show password:

```sh
ssh root@192.0.2.10
ssh-copy-id root@192.0.2.10            # adds ~/.ssh/id_*.pub to /oos/ssh/authorized_keys (through /root/.ssh)
ssh root@192.0.2.10 sync               # ext2 without a journal: flush before the scope is switched off
scp file root@192.0.2.10:/tmp/         # over SFTP (OpenSSH 9.0 and later); scp -O still works
sftp root@192.0.2.10                     # interactive file transfer
```

Then Password login > Off, if keys only is wanted.

**Not over the web remote.** Key management stays on the scope's screen and the stick. The web remote has no login: a
key page on port 8080 would let anyone in `net.allow` add a key and get a root shell without the password.

**A new password**: `rm /oos/ssh/password` and power-cycle. New host keys: remove `/oos/ssh/dropbear_*` the same way;
clients then warn about a changed host key.

Not verified on hardware: all of this section. Verified on the host (`tools/ssh-sim.sh`, arm64 container with the
image's busybox, `nft` and Dropbear, an OpenSSH client): the guards (off, no `net.allow`, no firewall), the files and
their modes, password and key login, a wrong or empty password refused, `ssh-copy-id`, `scp -O`, `scp` over SFTP
both ways and an `sftp` put and get (300 kB, compared byte for byte), keys only, the
lockout guard of the script, password and host key unchanged after a restart, restart keeping sessions and stop ending
them. The rules and the page in `ui` tests (`ssh::tests`, `ui::ssh::tests`).

## 8. IPv6

Off by default (`net.ipv6`, section 6; only the value `on` switches it on). Off means off: `oos-net6 off`, run by rcS
before eth0 comes up, writes `disable_ipv6 = 1` to `default` and to every interface there but `lo`, so neither eth0 nor
an interface that comes later (wlan0 when its module loads, usb0 of the USB network) gets an IPv6 address, link-local
included, and the scope sends no IPv6 at all. `lo` keeps `::1`. Not `all`: the kernel writes that one to every
interface, `lo` too, and `::1` goes with it. Up to 0.2.3 off only kept the services on IPv4, and the kernel still made
its usual link-local and SLAAC addresses with the MAC in them (EUI-64); the default MAC comes from the SD card's CID
(section 1), so every global address carried an identifier of the card. The services listen on IPv4 only, as
upstream, and mDNS opens no IPv6 socket. SSH too: `oos-ssh` starts Dropbear on `0.0.0.0:22`, and on port 22 of both
families only with `net.ipv6 = on` (up to 0.1.14 it listened on both whatever the setting, #330). Nothing in the
image needs IPv6 with off: the USB network and DHCP are IPv4, the name servers and NTP servers come from the IPv4
lease (an NTP server's IPv4 addresses are asked first), and the firewall's `onlink6` stays empty. The setting is read
at the start, by rcS, oos-ui and `oos-ssh`, and has no menu row: a change in `/oos/system.conf` counts from the next
start. Whatever listens, the firewall
(`inet oos_fw`, section 6) filters IPv6 by the same `net.allow` as IPv4: a list of IPv4 prefixes only lets no new IPv6
connection in, to no port; without a list only link-local and the prefixes on the link come in (`onlink6`, below), so
the scope's global address is not reachable from outside the LAN. The DHO804 unit image sets `net.ipv6 = on` and
`net.allow = 192.0.2.0/24 169.254.0.0/16 fe80::/10 onlink6`.

**Addresses.** The kernel takes them from the router's advertisements (SLAAC; the firewall lets router advertisements
in). With `net.ipv6 = on`, `oos-net6` sets before eth0 comes up: stable-privacy interface identifiers (RFC 7217,
`addr_gen_mode = 2`) from a 128-bit secret made once and kept in `/oos/net/ipv6.secret`, no temporary addresses
(`use_tempaddr = 0`), and `bindv6only = 0`. The address for a prefix is the same at every start and does not carry the
MAC, so it can go into DNS. A new card or `rm /oos/net/ipv6.secret` gives a new one. The secret is synced to the card
as soon as it is made, the file and the folders whose entries changed: `/oos` is ext2 without a journal, and the first
version left it in the page cache, so a reboot soon after the first start lost it and every start made new addresses.
Nothing is written while `/oos` is read only (`oos-data-close`); that start uses a secret of its own. `/tmp/oos-net.log`
says `secret made`, `secret kept` or `secret not kept`.
The other input of the hash is the interface's permanent MAC address (`dev->perm_addr` in the kernel's addrconf), which
`ip link set address` does not change. The RK3399 GMAC driver makes a random one at probe when neither the device tree
nor the vendor storage has one, and a generic image carries no unit's address. So `dwmac-rockchip` is a module with
the parameter `macaddr` (kernel patch 0014): rcS loads it through `oos-board ethernet` with the address `oos-mac` gives
(`eth.mac`, section 6), the driver hands it to stmmac before the device is registered, and the board script checks
that eth0 has it. The addresses stay the same across starts and updates on any image, and are not made from the MAC
(never EUI-64). The driver logs a `macaddr` that is not a unicast address and ignores it. Where the board cannot give
the address at probe (a board script without `ethernet`, a kernel with the driver built in), rcS logs it and sets the
address with `ip link`: the IPv4 side keeps its address, only the IPv6 addresses change per start. A WLAN stick gets
the same mode.

**A copy of the card.** A card copied byte for byte has its own CID, so its own MAC address and IPv6 addresses, but it
carries the secret, and a fixed `eth.mac` if one is set. On the copy, delete `/oos/net/ipv6.secret` and such an
`eth.mac` line and restart it; with a fixed `eth.mac`, do it while the first scope is off the network.
There is no DHCPv6. `udhcpc.script` flushes only the IPv4 addresses of an interface: it used to flush all, which took
the IPv6 link-local address with it (the kernel makes that one only when the link comes up), so the scope had no IPv6
at all after its first DHCP lease.

**DNS.** The name servers of the IPv4 lease come first in `/etc/resolv.conf`; after them oos-ui adds those of the
router advertisements (RDNSS, RFC 8106; `rdnss.rs`), so names resolve on a network without IPv4. The kernel checks an
advertisement and passes its RDNSS option to oos-ui over netlink; oos-ui keeps each server for its lifetime (0 ends it
at once), at most 8, and a link-local one with its interface (`fe80::1%eth0`). The resolver reads the first three
lines. At its start oos-ui sends one router solicitation on each interface with IPv6, because it does not see an
advertisement that came before it. `udhcpc.script` keeps the IPv6 lines when a lease writes the file, and writes the
lease's lines atomically to `/tmp/oos-dhcp-dns.<interface>` as well, including on a renewal with the same address.
Lease loss removes that interface's file and rebuilds the resolver. Both readers aggregate committed lease files in
name order (Ethernet before WLAN), ignoring temporary `.new` files. oos-ui builds from those and its own servers,
so when the two writes cross, its next poll (a second later) puts it right. A server whose lifetime ended frees
its place before new ones are taken. There is no
DHCPv6 and no static IPv6 address: a network that hands out addresses only by DHCPv6 leaves the scope with its
link-local address.

**Services.** The web remote (8080), SCPI (5555), VXI-11 (111, 9009) and HiSLIP (4880, when on) listen on `[::]`, which takes IPv4 too
(`net6.rs`; an IPv4 peer appears as `::ffff:a.b.c.d`, which `net.allow` maps back). Dropbear (22) listens on both
too (`oos-ssh`). mDNS publishes an AAAA record for each IPv6 address of the interface asked on, link-local included, and
answers questions over IPv6. Without `net.ipv6 = on` it has no IPv6 socket and no AAAA record. The web
remote's guard against DNS rebinding takes an IPv6 literal, `http://[2001:db8::5]:8080`.

**Firewall.** IPv6 follows the IPv4 policy: with `fe80::/10 onlink6` in the list, or without a list, inbound only from
link-local (`fe80::/10`) and from the prefixes the router announces on the LAN (`onlink6`), plus neighbour discovery,
router advertisements and the answers to what the scope sent (connection tracking, which also passes ICMPv6 errors
such as packet too big). A global address of the scope is not reachable from the internet, whatever the router lets
through. `onlink6` is the routes without a gateway that the
kernel made from router advertisements, /48 to /128, without `fe80::/64`: a shorter on-link prefix (`2000::/3` from a
rogue router) is ignored. They live in the nft set `onlink6` of table `inet oos_fw`; `oos-firewall watch` (started by
rcS, busybox `ip` has no monitor) checks them every 10 s, replaces the set when they changed, logs it
(`/tmp/oos-net.log`) and writes them to `/tmp/oos-net6.prefixes`, from which oos-ui's second check (section 6) reads them
per connection. Until the first advertisement only link-local is allowed.

**The router** must send router advertisements with the LAN prefix (on-link and autonomous flags set) for addresses,
and RDNSS for names on a network without IPv4. For the time zone the DHCPv4 server sends option 100 with a POSIX string, on Kea option
`pcode`:

```json
"option-data": [ { "name": "pcode", "data": "CET-1CEST,M3.5.0,M10.5.0/3" } ]
```

Verified on the unit (DHO924S, 2026-11-29, `oos-net6 off` run on a running unit with eth0 and wlan0 up):
`disable_ipv6` set on `default` and every interface but `lo`, the link-local addresses, the two global SLAAC
addresses of wlan0 and the IPv6 routes gone, `::1` kept, IPv4 and the services unaffected. Not verified on hardware
otherwise. Verified on the host: the prefixes taken from a route list, the ruleset, the set loaded into
a Linux kernel and kept up to date by `watch`, membership of on-link, routed and internet addresses, the lease's time
zone file, a DHCP lease that keeps the IPv6 addresses and the IPv6 name servers, a hostile option string that runs
nothing, the secret written once and not while `/oos` is read only, `oos-mac` called as rcS and `oos-gadget` call it
leaving `/oos/system.conf` as it was, `oos-net6 off`
(`disable_ipv6` on `default` and the interfaces there, none on `lo`, no address on an interface that was there or
came later, `::1` kept) and `oos-net6` leaving IPv6 on (`tools/fw-sim.sh`, arm64 container with the image's busybox
and `nft`); the probe parameter of patch 0014 compiled around the patch's own code, and `oos-board ethernet` with a
stand-in for modprobe, rcS's fallback to `ip link` (`tools/tests/test_permanent_mac.py`); the kernel and `dwmac-rockchip.ko` built with the patch;
the RDNSS options, their lifetimes and `/etc/resolv.conf` (`rdnss::tests`, with hostile input); the zone's validation
and source on the page, `onlink6` in oos-ui, AAAA records, dual-stack sockets and the web guard in `ui` tests. Not yet
verified on hardware: the driver loaded with `macaddr`, the addresses after a restart, the router solicitation and the
RDNSS servers on a unit.
