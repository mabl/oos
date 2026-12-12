# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""DHCP DNS lease lifecycle with fake network commands; no network or privileged paths are used."""
import os
import shlex
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class DhcpDns(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.resolv = self.dir / "resolv.conf"
        self.resolv.write_text("nameserver 2001:db8::53\n")
        self.script = self.dir / "udhcpc.script"
        text = (ROOT / "rootfs/initramfs/etc/udhcpc.script").read_text()
        # One pass: a replacement path may itself be under /tmp on Linux.
        text = text.replace("/etc/resolv.conf", str(self.resolv)).replace("/tmp/oos-dhcp-", str(self.dir / "lease-"))
        self.script.write_text(text)
        self.command("ip", 'echo "$*" >> "$TEST_DIR/ip.log"\n'
                     '[ "$1 $2 $3" != "-4 addr show" ] || echo "inet 192.0.2.10/24"\n')

    def command(self, name, body):
        p = self.dir / name
        p.write_text("#!/bin/sh\n" + body)
        p.chmod(0o755)

    def start(self, event, interface="eth0", dns="192.0.2.53"):
        env = dict(os.environ, PATH=f"{self.dir}{os.pathsep}{os.environ['PATH']}", TEST_DIR=str(self.dir),
                   interface=interface, dns=dns, ip="192.0.2.10", router="", ntpsrv="", tzstr="")
        return subprocess.Popen(["sh", str(self.script), event], env=env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def run_event(self, event, interface="eth0", dns="192.0.2.53"):
        p = self.start(event, interface, dns)
        out, err = p.communicate()
        self.assertEqual(p.returncode, 0, (out, err))
        self.assertEqual(err, "")

    def test_deconfig_removes_only_its_lease_and_keeps_ipv6(self):
        self.run_event("bound")
        self.run_event("bound", "wlan0", "192.0.2.54")
        self.run_event("deconfig", "wlan0")
        self.assertFalse((self.dir / "lease-dns.wlan0").exists())
        self.assertEqual(self.resolv.read_text(), "nameserver 192.0.2.53\nnameserver 2001:db8::53\n")
        self.run_event("deconfig")
        self.assertFalse((self.dir / "lease-dns.eth0").exists())
        self.assertEqual(self.resolv.read_text(), "nameserver 2001:db8::53\n")

    def test_same_address_renew_updates_or_removes_dns_without_address_changes(self):
        self.run_event("bound")
        (self.dir / "ip.log").write_text("")
        for dns in ("192.0.2.54", ""):
            self.run_event("renew", dns=dns)
            want = f"nameserver {dns}\n" if dns else ""
            self.assertEqual((self.dir / "lease-dns.eth0").read_text(), want)
            self.assertEqual(self.resolv.read_text(), want + "nameserver 2001:db8::53\n")
        self.assertEqual((self.dir / "ip.log").read_text(), "-4 addr show dev eth0\n" * 2)

    def test_renew_with_a_new_address_still_configures_the_address(self):
        self.command("ip", 'echo "$*" >> "$TEST_DIR/ip.log"\n'
                     '[ "$1 $2 $3" != "-4 addr show" ] || echo "inet 192.0.2.9/24"\n')
        self.run_event("renew")
        self.assertEqual((self.dir / "ip.log").read_text(),
                         "-4 addr show dev eth0\n-4 addr flush dev eth0\naddr add 192.0.2.10/24 dev eth0\n")
        self.assertEqual(self.resolv.read_text(), "nameserver 192.0.2.53\nnameserver 2001:db8::53\n")

    def test_concurrent_interfaces_publish_separate_atomic_leases(self):
        # the real mv, wherever the system has it (PATH as the test started, before the fakes)
        mv = shlex.quote(shutil.which("mv"))
        self.command("mv", f'echo ready\nread -r proceed\nexec {mv} "$@"\n')
        processes = [self.start("bound", iface, dns) for iface, dns in
                     (("eth0", "192.0.2.53"), ("wlan0", "192.0.2.54"))]
        try:
            for p in processes:
                self.assertEqual(p.stdout.readline(), "ready\n")
            # Both callbacks are paused at rename: neither can consume the other's temporary file.
            for iface, dns in (("eth0", "192.0.2.53"), ("wlan0", "192.0.2.54")):
                self.assertEqual((self.dir / f"lease-dns.{iface}.new").read_text(), f"nameserver {dns}\n")
            for i, p in enumerate(processes):
                out, err = p.communicate("go\n")
                self.assertEqual((p.returncode, out, err), (0, "", ""))
                if i == 0:
                    self.assertEqual(self.resolv.read_text(), "nameserver 192.0.2.53\nnameserver 2001:db8::53\n")
            self.assertEqual(self.resolv.read_text(),
                             "nameserver 192.0.2.53\nnameserver 192.0.2.54\nnameserver 2001:db8::53\n")
        finally:
            for p in processes:
                if p.poll() is None:
                    p.kill()
                p.communicate()


if __name__ == "__main__":
    unittest.main()
