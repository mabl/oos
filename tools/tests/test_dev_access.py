# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""Developer access (docs/ssh.md): an image with /etc/oos-ssh/dev-access has the firewall (rootfs/initramfs/bin/
oos-firewall) open TCP port 22 to that file's `net.allow` and to nobody else, ahead of the rear USB port, the settings'
list and this network, while every other port keeps the rules of the settings' list; without the file the ruleset is
the same as before. Offline, `oos-firewall --print` and `--dev-prefixes` on files in a temporary directory
(OOS_CONF_FILES for the settings, OOS_DEV_ACCESS for the image's file, route tables of one network); the banner
(rootfs/initramfs/bin/oos-info) with and without the file."""
import os
import subprocess
import tempfile
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
FIREWALL = os.path.join(ROOT, "rootfs", "initramfs", "bin", "oos-firewall")
INFO = os.path.join(ROOT, "rootfs", "initramfs", "bin", "oos-info")


class DevAccessFirewall(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.settings = self.write("system.conf", "net.allow = 198.51.100.0/24\n")
        self.routes4 = self.write("routes4", "10.0.2.0/24 dev eth0 scope link\n")
        self.routes6 = self.write("routes6", "2001:db8:1::/64 dev eth0 proto kernel\n")

    def write(self, name, text):
        path = os.path.join(self.tmp.name, name)
        with open(path, "w") as f:
            f.write(text)
        return path

    def run_fw(self, arg, settings, dev=None):
        env = dict(os.environ, OOS_CONF_FILES=settings, OOS_ROUTES4=self.routes4, OOS_ROUTES6=self.routes6)
        env["OOS_DEV_ACCESS"] = dev or os.path.join(self.tmp.name, "no-dev-access")
        r = subprocess.run(["sh", FIREWALL, arg], env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout

    def chain(self, settings, dev=None):
        return [line.strip() for line in self.run_fw("--print", settings, dev).splitlines()]

    def test_ssh_from_the_image_list_alone_the_rest_as_the_settings_say(self):
        dev = self.write("dev-access", "net.allow = 192.0.2.0/24 2001:db8:2::/48\n")
        for settings in (self.settings, self.write("empty.conf", ""), self.write("usb.conf", "usb.net = on\n")):
            with_dev = self.chain(settings, dev)
            without = self.chain(settings)
            self.assertFalse([line for line in without if "dport 22" in line], "no SSH rule without the file")
            ssh = [line for line in with_dev if "dport 22" in line]
            self.assertEqual(
                ssh,
                [
                    "tcp dport 22 ip saddr { 192.0.2.0/24 } accept",
                    "tcp dport 22 ip6 saddr { 2001:db8:2::/48 } accept",
                    "tcp dport 22 drop",
                ],
            )
            # every other rule as without the file: the settings' list, the USB port and this network for the other
            # ports
            self.assertEqual([line for line in with_dev if "dport 22" not in line], without)
            # loopback first, then the SSH rules before any other accept
            first_ssh = with_dev.index(ssh[0])
            self.assertEqual(with_dev.index("iif lo accept"), first_ssh - 3)
            later = with_dev[with_dev.index(ssh[-1]) + 1 :]
            self.assertTrue([line for line in later if line.endswith("accept")])

    def test_the_settings_list_does_not_open_ssh(self):
        dev = self.write("dev-access", "net.allow = 192.0.2.7\n")
        chain = self.chain(self.settings, dev)
        self.assertIn("ip saddr { 198.51.100.0/24 } accept", chain)
        self.assertLess(chain.index("tcp dport 22 drop"), chain.index("ip saddr { 198.51.100.0/24 } accept"))
        usb = [line for line in chain if line.startswith('iifname "usb*" ip saddr')]
        self.assertTrue(usb)
        self.assertLess(chain.index("tcp dport 22 drop"), chain.index(usb[0]))

    def test_prefixes_only_and_nothing_usable_closes_ssh(self):
        dev = self.write("dev-access", "net.allow = 192.0.2.7 onlink6 192.0.2.0/ fd00::/8\n")
        self.assertEqual(self.run_fw("--dev-prefixes", self.settings, dev).strip(), "192.0.2.7, fd00::/8")
        none = self.write("none", "net.allow = onlink6 192.0.2.0/\n")
        self.assertEqual(self.run_fw("--dev-prefixes", self.settings, none), "")
        chain = self.chain(self.settings, none)
        self.assertEqual([line for line in chain if "dport 22" in line], ["tcp dport 22 drop"])
        self.assertIn("ip saddr { 198.51.100.0/24 } accept", chain)
        self.assertEqual(self.run_fw("--dev-prefixes", self.settings), "", "no file: no list")


class DevAccessBanner(unittest.TestCase):
    """The banner on the panel and the serial console (rootfs/initramfs/bin/oos-info) names the access the image has."""

    def access(self, dev):
        r = subprocess.run(["sh", INFO], env=dict(os.environ, OOS_DEV_ACCESS=dev), capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        return [line for line in r.stdout.splitlines() if line.startswith("access:")]

    def test_the_banner_says_developer_access(self):
        with tempfile.TemporaryDirectory() as tmp:
            dev = os.path.join(tmp, "dev-access")
            self.assertEqual(len(self.access(dev)), 1)
            self.assertIn("password or key", self.access(dev)[0])
            with open(dev, "w") as f:
                f.write("net.allow = 192.0.2.0/24\n")
            self.assertEqual(
                self.access(dev), ["access:  ssh root@<ip>   (developer access: image keys only, from the image's list)"]
            )


if __name__ == "__main__":
    unittest.main()
