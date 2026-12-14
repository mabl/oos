#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Tests an MHO900 test build in one run from a computer (docs/mho.md, "Testing a build").

  mho-test.py HOST [--source gen|comp] [--starts N] [--variants NAME,...] [--pokes | --duty | --skew | --pattern | --slip | --lanes
              | --adcreg | --calib | --skewreg | --eyes | --restarts | --alignsweep | --autoalign | --searchnow]
              [--no-restart]

With a square wave on CH1 (generator 1 through a BNC cable, or the probe compensation signal), it starts the
acquisition N times in each of its variants, in turns: the default, without the ADCs' alignment measured
(`align-off`), and each variant `--variants` names (`VARIANTS`: files in /oos the acquisition reads at its start).
After each start it steps through the time bases, the numbers of channels, the falling slope and two other trigger
levels. With --pokes it runs instead, in the default only unless --variants names more, the experiments of `POKES`
(set-up words written over the plan's through /oos/mho-poke, ui/src/board/mho/poke.rs, each at 1, 2 and 10 us/div)
and a sweep of the trigger level at 1 and 10 us/div. With --duty (generator 1 only) it runs instead generator 1's
pulse at five duty cycles, the rising slope at 2 and 10 us/div and the falling one at 10 us/div. With --skew it
stops single records at 4 GSa/s on the square's rising and falling edge, reads their samples (:WAVeform:DATA?) and
tells for each of the sixteen sample phases where it crosses the middle of the step: the ADC cores' skew. With
--pattern (no cable needed) it stops single records at 4 GSa/s of three known patterns in place of the signal: the
FPGA's ramp (0x1004 bit 12 through /oos/mho-poke) and the ADCs' two test patterns (/oos/mho-adc-pattern), reads their
samples and tells for each of the sixteen phases how far the ramp's samples sit from a straight line and how far
pattern 9's sits from phase 0's. With --slip it keeps pattern 9 on and writes the slip words of `SLIPS` into 0x101c,
and gives the phases' shifts after each. With --lanes it applies six settings with pattern 9 on, in the default
and `adc-always` (others with --variants: `skip-*`, `no-adc-sync`), and tells for each whether the lanes are in
step and the same as at the first. With --adcreg it keeps one setting and writes one group of `ADC_GROUPS` (ADC
registers and 0x1000's pulses) at each trigger change, and tells whether the lanes moved. With --eyes it takes
--skew's records in the default and in `lines-ref` (the data lines' taps at one reference line's window, mho-dev-85 or
later), three starts each unless --starts says otherwise. With --restarts it takes --skew's records after three kinds
of restart in turns (`RESTARTS`): `full` (oos-mho-live: clock chip, FPGA image, ADCs, link, then oos-ui), `warm`
(oos-mho-live --no-bringup, mho-dev-87 or later: the ADCs, the link and the FPGA's configuration again on the running
board) and `ui` (only oos-ui again: the data lines and the alignment), and tells whether the phases' shifts are those
of the start before and of the last full start: which part of the start sets them. With --alignsweep it restarts
`full`, `ui` and `warm` once each and after each writes the ADCs' alignment word 0x1020 through /oos/mho-poke with one
field changed at a time (`ALIGN_FIELDS`, `ALIGN_VALUES`, the best by `align_score` kept before the next field), gives
the phases' spread, score and places for every word, takes --skew's records with the words found, and records the
ADCs' test patterns 5 and 9 with the words found and with the measured ones. With --autoalign it restarts the same
way and finds the words from the ADCs' test pattern 9 alone (`PATTERN9_LANES`, field by field as --alignsweep), then
takes --skew's records with them: whether the start could find them without a signal on an input. With --searchnow
(mho-dev-93 or later) it restarts the same way and, in --skew's view with the square on CH1, has the scope run its
own search of the words (/oos/mho-adc-align-search-now), then takes --skew's records. For each
step it reads the screen's log (the frames on the wrong slope's edge, those dropped) and five
measurements over SCPI, and judges the step. The scope stays in the default at the end (no variant file, the
generator off).

Writes a folder mho-test-<date> with summary.txt (the table and the verdict), raw.txt (the screen's log of every step
and every answer it used) and the scope's oos-mho-report; attach the three to the GitHub issue. Uses ssh and scp as
root (as mho-setup.py install) and SCPI on port 5555; it changes the scope's settings and restarts its acquisition,
and writes nothing in /oos but the variant files, the poke file and the report. Needs oosclient.py next to it (both in the release).
"""

import argparse
import datetime
import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from oosclient import Link, LinkError  # noqa: E402

SSH = ["-o", "ConnectTimeout=10", "-o", "BatchMode=yes"]
LOG = "/tmp/oos-ui.log"
# a variant of the acquisition's start: the files in /oos it reads (ui/src/board/mho/hw.rs), with their content
VARIANTS = {
    "default": {},
    "align-off": {"mho-adc-core-align-off": ""},
    "fast": {"mho-fast": ""},
    "arm-no-reset": {"mho-arm-no-reset": ""},
    "arm-pause": {"mho-arm-pause-ms": "25"},
    "s1000-stock": {"mho-s1000-stock": ""},
    "no-adc-sync": {"mho-no-adc-sync": ""},
    "sync-delay": {"mho-adc-sync-delay": ""},
    "capture": {"mho-adc-capture": ""},
    "core-cal": {"mho-adc-core-cal": ""},
    # the alignment words searched from test pattern 9 at the start: opt-in in mho-dev-88 to -94, the default from
    # mho-dev-95 on, where `search-off` keeps the measured words
    "align-search": {"mho-adc-align-search": ""},
    "search-off": {"mho-adc-align-search-off": ""},
    # parts of applying a setting left out (mho-dev-81 or later, /oos/mho-apply-skip)
    "skip-all": {"mho-apply-skip": "pre-reset align delays adc", "mho-no-adc-sync": ""},
    "skip-pre-reset": {"mho-apply-skip": "pre-reset"},
    "skip-align": {"mho-apply-skip": "align"},
    "skip-delays": {"mho-apply-skip": "delays"},
    "skip-adc": {"mho-apply-skip": "adc"},
    # ADC registers written with every setting where they read back otherwise, as up to mho-dev-82 (mho-dev-83 or
    # later; mho-dev-82 wrote them only when their value changed with /oos/mho-adc-on-change, the default from dev-83)
    "adc-always": {"mho-adc-always": ""},
    "lines-ref": {"mho-adc-lines-ref": ""},
    "adc-on-change": {"mho-adc-on-change": ""},
}
VARIANT_FILES = sorted({f for v in VARIANTS.values() for f in v} | {"mho-poke", "mho-adc-pattern", "mho-adc-poke"})
# set-up words to try at the rates where frames come on the wrong slope (`--pokes`): name, lines of /oos/mho-poke.
# mho-dev-72 tried 0x1004 bits 14, 2 and 12 (12 puts a test pattern in place of the samples), 0x1574, 0x1128, 0x10dc,
# 0x205c and 0x208c without a change (issue #491); these are the bits that read back otherwise than under the stock
# system after the start.
POKES = [
    ("none", ""),
    ("1004|a00", "0x1004 | 0xa00"),
    ("1008|200", "0x1008 | 0x200"),
    ("1010|200", "0x1010 | 0x200"),
    ("100x|200", "0x1004 | 0xa00\n0x1008 | 0x200\n0x1010 | 0x200"),
    ("226c|2", "0x226c | 2"),
    ("1174=40000000", "0x1174 = 0x40000000"),
    ("1328=18", "0x1328 = 0x18"),
]
EDGE = re.compile(
    r"edge against the trigger point, last 50 frames: (\d+) found .*?samples of (\S+) s\), (\d+) without "
    r"\((\d+) of them with the other slope's edge at the trigger point\), (\d+) dropped .*?; (\d+) with the other")
ALIGNED = re.compile(r"ADC core alignment measured: 0x1020 = (\S+ \S+)")
# the time bases (s/div) with CH1 alone
TIMEBASES = [5e-9, 2e-8, 1e-7, 1e-6, 2e-6, 5e-6, 1e-5, 1e-4, 2e-3, 1e-2]
FREQ = 1000.0
# --restarts: the kinds of restart in the order run, and the command each runs over ssh (None: only oos-ui again)
RESTARTS = ["full", "ui", "ui", "warm", "warm", "full", "ui", "warm"]
RESTART_CMD = {"full": "oos-mho-live", "warm": "oos-mho-live --no-bringup", "ui": None}
# --alignsweep: the restarts, and the fields of 0x1020 tried, as (ADC, lowest bit); 0x1010 are the enable bits
ALIGN_SWEEP = ["full", "ui", "warm"]
ALIGN_FIELDS = [(0, 0), (0, 8), (1, 0), (1, 8)]
# the values tried per field: 5 to 7 moved the phases as 4 did (skluehspies' MHO98, issue #491)
ALIGN_VALUES = range(5)
# --autoalign: the rising edges' times of test pattern 9 (`lanes_of`, from phase 0) with the words that gave one
# clean edge, the same after a full, a ui and a warm restart (skluehspies' MHO98, mho-dev-87, issue #491)
PATTERN9_LANES = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 26, 27, 28, 29, 126, 127]
ALIGN_EN = 0x1010


def ssh(host, cmd, timeout=60, stdin=None):
    """Runs `cmd` on the scope as root, with `stdin` as its input (none: an empty one)."""
    r = subprocess.run(["ssh"] + SSH + [f"root@{host}", cmd], input=stdin or "", capture_output=True, text=True,
                       timeout=timeout)
    return r.returncode, r.stdout + r.stderr


def log_length(host):
    rc, out = ssh(host, f"wc -l < {LOG}")
    return int(out.strip()) if rc == 0 and out.strip().isdigit() else 0


def log_since(host, line):
    _, out = ssh(host, f"tail -n +{line + 1} {LOG}")
    return out


class Scope:
    def __init__(self, host, raw):
        self.host, self.raw, self.link = host, raw, None

    def connect(self, tries=60):
        if self.link:
            self.link.close()
        self.link = Link(self.host, 5555, timeout=10, tries=tries, pause=2)

    def w(self, cmd):
        self.raw.write(f"> {cmd}\n")
        self.link.send(cmd)

    def q(self, cmd):
        a = self.link.query(cmd)
        self.raw.write(f"> {cmd}\n< {a}\n")
        return a

    def num(self, cmd):
        try:
            v = float(self.q(cmd))
        except ValueError:
            return None
        return None if abs(v) >= 9e37 else v

    def settled(self, cmd, tries=10, pause=1.0):
        """`num` of `cmd`, asked again each `pause` s until it gives a value, at most `tries` times: the first frames
        after a start come only after the ADCs' alignment search, and a query before them answers 9.9E37."""
        for i in range(tries):
            v = self.num(cmd)
            if v is not None or i == tries - 1:
                return v
            time.sleep(pause)
        return None

    def has_generator(self):
        self.w("*CLS")
        self.q(":SOURce1:OUTPut?")
        return not self.q(":SYSTem:ERRor?").startswith("-241")


def set_variant(host, name):
    files = VARIANTS[name]
    cmds = [f"rm -f {' '.join('/oos/' + f for f in VARIANT_FILES)}"]
    cmds += [f"printf '{v}' > /oos/{f}" for f, v in files.items()]
    ssh(host, "; ".join(cmds))


def start(host, scope, variant, raw, cmd="oos-mho-live"):
    """Starts the acquisition in `variant` with `cmd` (None: only oos-ui again, which keeps the board as set); returns
    the alignment words it measured, or an error."""
    set_variant(host, variant if variant in VARIANTS else "default")
    since = log_length(host)
    print(f"mho-test: starting the acquisition, {variant} (about a minute)", flush=True)
    if cmd is None:
        # rcS starts oos-ui again 2 s after it ended, with the board's arguments it had (--hw)
        rc, out = ssh(host, "grep -q -- --hw /tmp/oos-ui.args && killall oos-ui")
        raw.write(f"\n==== oos-ui again, {variant}\n{out}\n")
        if rc != 0:
            return None, "oos-ui was not on the board (--hw)"
        time.sleep(15)
    else:
        rc, out = ssh(host, cmd, timeout=600)
        raw.write(f"\n==== {cmd}, variant {variant}\n{out}\n")
        if "RESULT: IT MEASURES" not in out and "RESULT: a frame was read" not in out:
            return None, f"{cmd} read no frame"
        time.sleep(8)
    scope.connect()
    log = log_since(host, since)
    raw.write("".join(f"{line}\n" for line in log.splitlines() if "ADC capture" in line or "ADC sync delay" in line or "ADC core cal" in line
                             or "alignment search" in line or "test pattern 9" in line))
    words = ALIGNED.search(log)
    return (words.group(1) if words else "-"), None


def setup(scope, gen, probe, notes=None):
    """CH1 alone at 1 V/div, the edge trigger in Normal at the middle of the square; returns the square's levels. With
    generator 1, CH1's mean with the output off goes to `notes` first: about 0 V unless CH1 itself sits off."""
    for c in (2, 3, 4):
        scope.w(f":CHANnel{c}:DISPlay OFF")
    # the zoom closed: the measurements are made over the zoom's window when it is open, and at 5 ns/div that held no
    # sample of a 100 us/div record, so every measurement answered 9.9E37 (an MHO954, mho-dev-98, issue #4)
    for cmd in [":TIMebase:DELay:ENABle OFF", ":CHANnel1:DISPlay ON", f":CHANnel1:PROBe {probe}", ":CHANnel1:COUPling DC",
                ":CHANnel1:SCALe 1",
                ":CHANnel1:OFFSet 0", ":ACQuire:TYPE NORMal", ":ACQuire:MDEPth AUTO", ":TIMebase:MAIN:OFFSet 0",
                ":TRIGger:EDGE:SOURce CHAN1", ":TRIGger:EDGE:SLOPe POSitive", ":TRIGger:EDGE:LEVel 0",
                ":TRIGger:SWEep AUTO", ":TIMebase:MAIN:SCALe 0.0001", ":RUN"]:
        scope.w(cmd)
    if gen:
        if notes is not None:
            scope.w(":SOURce1:OUTPut OFF")
            time.sleep(3)
            notes.append(f"CH1 with generator 1 off: mean {scope.settled(':MEASure:ITEM? VAVG,CHAN1')} V")
        for cmd in [":SOURce1:FUNCtion SQUare", f":SOURce1:FREQuency {FREQ}", ":SOURce1:VOLTage 1",
                    ":SOURce1:VOLTage:OFFSet 0", ":SOURce1:OUTPut ON"]:
            scope.w(cmd)
    time.sleep(4)
    top, base = scope.settled(":MEASure:ITEM? VTOP,CHAN1"), scope.settled(":MEASure:ITEM? VBASE,CHAN1")
    if top is None or base is None or top - base < 0.2:
        return None
    mid = (top + base) / 2
    if top - base < 1.5:
        # a small square at about three divisions: at 1 V/div half a division (generator 1 into an inline 50 ohm
        # terminator) is as large as the trigger's hysteresis, and the trigger then missed the edges from 1 us/div on
        # (an MHO954, mho-dev-98, issue #4)
        scale = next(v for v in (0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0) if v * 3 >= top - base)
        scope.w(f":CHANnel1:OFFSet {-mid:.3f}")
        scope.w(f":CHANnel1:SCALe {scale}")
        if notes is not None:
            notes.append(f"the square from {base:.3f} to {top:.3f} V: CH1 at {scale} V/div, offset {-mid:.3f} V")
        time.sleep(2)
        top, base = scope.settled(":MEASure:ITEM? VTOP,CHAN1"), scope.settled(":MEASure:ITEM? VBASE,CHAN1")
        if top is None or base is None or top - base < 0.05:
            return None
        mid = (top + base) / 2
    elif abs(mid) > 0.25:
        # a square that sits off 0 V (generator 1's offset 2.1 V low on an MHO954, issue #4) at the screen's centre:
        # the trigger did not fire on it from 1 us/div on when it sat a division below (mho-dev-98)
        scope.w(f":CHANnel1:OFFSet {-mid:.3f}")
        if notes is not None:
            notes.append(f"the square from {base:.3f} to {top:.3f} V: CH1 offset {-mid:.3f} V for every step")
        time.sleep(2)
    scope.w(f":TRIGger:EDGE:LEVel {mid:.3f}")
    scope.w(":TRIGger:SWEep NORMal")
    return top, base


def steps(top, base):
    """(name, s/div, commands) of one start: the time bases, the channel sets, the slope and the level."""
    amp = top - base
    channels = [f":CHANnel{c}:DISPlay OFF" for c in (2, 3, 4)]
    out = [(f"{t:g} s/div", t, [f":TIMebase:MAIN:SCALe {t}"]) for t in TIMEBASES]
    for cs in [(1, 2), (1, 2, 3, 4)]:
        out.append((f"CH{''.join(map(str, cs))} 1us", 1e-6, [":TIMebase:MAIN:SCALe 1e-6"] +
                    [f":CHANnel{c}:DISPlay {'ON' if c in cs else 'OFF'}" for c in (2, 3, 4)]))
    for t in (1e-6, 1e-5, 1e-4):
        out.append((f"fall {t:g}", t, channels + [f":TIMebase:MAIN:SCALe {t}", ":TRIGger:EDGE:SLOPe NEGative"]))
    for frac in (0.25, 0.75):
        out.append((f"lvl{int(frac * 100)} 1e-05", 1e-5, [":TRIGger:EDGE:SLOPe POSitive", ":TIMebase:MAIN:SCALe 1e-5",
                                                          f":TRIGger:EDGE:LEVel {base + frac * amp:.3f}"]))
    return out


def pokes():
    """(name, s/div, commands, poke file) of one start with --pokes: each of `POKES` at 1, 2 and 10 us/div, then the
    trigger level from a tenth to nine tenths of the square at 1 and 10 us/div."""
    out = []
    for name, text in POKES:
        for t in (1e-6, 2e-6, 1e-5):
            out.append((f"{name} {t:g}", t, [f":TIMebase:MAIN:SCALe {t}"], text))
    return out


def level_sweep(top, base):
    amp = top - base
    out = []
    for t in (1e-6, 1e-5):
        for k in range(1, 10):
            out.append((f"lvl{k * 10} {t:g}", t, [f":TIMebase:MAIN:SCALe {t}",
                                                  f":TRIGger:EDGE:LEVel {base + k / 10 * amp:.3f}"], ""))
    return out


def duty_sweep():
    """(name, s/div, commands, poke file) of one start with --duty: generator 1's 1 kHz pulse at 10 to 90 % duty, the
    trigger at its middle. If the slope the board fires on below 1 GSa/s follows the signal's state when it arms
    (issue #491), the frames on the wrong slope follow the duty; if it is chance, they stay about half."""
    out = []
    for duty in (10, 25, 50, 75, 90):
        for slope, t in (("POSitive", 2e-6), ("POSitive", 1e-5), ("NEGative", 1e-5)):
            out.append((f"duty{duty} {slope[:4].lower()} {t:g}", t,
                        [":SOURce1:FUNCtion PULSe", f":SOURce1:FUNCtion:PULSe:DUTY {duty}", ":TRIGger:EDGE:LEVel 0",
                         f":TRIGger:EDGE:SLOPe {slope}", f":TIMebase:MAIN:SCALe {t}"], None))
    return out


SKEW_PHASES = 16
# the patterns of --pattern: name, poke file text, ADC pattern file text (empty: none)
PATTERNS = [("data", "", ""), ("ramp", "0x1004 | 0x1000", ""), ("adc5", "", "5"), ("adc9", "", "9")]
# the steps of --slip, each with the ADCs' test pattern 9 on: name, poke file text. 0x101c is assumed to hold a slip
# value in bits 3:0, a mask of the sixteen lanes in bits 19:4 and two flags in bits 20 and 21; a pulse writes the
# value and then 0; "adcN" selects one ADC in 0x1014 bits 19:12 first.
SEL = "0x1014 & 0xfff00fff\n0x1014 | {}\n"
SLIPS = [
    ("none", ""),
    ("all 1", "0x101c = 0xffff1"),
    ("all 1 pulse", "0x101c = 0xffff1\n0x101c = 0"),
    ("all 1 b20", "0x101c = 0x10ffff1"),
    ("all 1 b20 pulse", "0x101c = 0x10ffff1\n0x101c = 0"),
    ("all 1 b21", "0x101c = 0x20ffff1"),
    ("all 1 b21 pulse", "0x101c = 0x20ffff1\n0x101c = 0"),
    ("all 1 b20 b21", "0x101c = 0x30ffff1"),
    ("lane0 1 b20 b21", "0x101c = 0x300011"),
    ("adc0 all 1 b20 pulse", SEL.format("0x1000") + "0x101c = 0x10ffff1\n0x101c = 0"),
    ("adc1 all 1 b20 pulse", SEL.format("0x2000") + "0x101c = 0x10ffff1\n0x101c = 0"),
    ("adc0 all 1 b21 pulse", SEL.format("0x1000") + "0x101c = 0x20ffff1\n0x101c = 0"),
    ("adc1 all 1 b21 pulse", SEL.format("0x2000") + "0x101c = 0x20ffff1\n0x101c = 0"),
    ("none again", ""),
]
# the ADC registers a setting wrote again because they read back otherwise (the log of an MHO954, mho-dev-83, issue #4),
# the snapshot's value into both ADCs
ADC_REGS = [0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6e, 0x72, 0x73, 0x77]
# what --adcreg writes at a trigger change, one group per step (mho-dev-84 or later): mho-dev-83's single registers did
# not move the lanes on an MHO954 (issue #4); a setting with the old way writes these registers and the mode register
# 0x0d between the reset pulses, then gives the sync pulse
_REGS = "\n".join(f"both 0x{r:02x}" for r in ADC_REGS)
ADC_GROUPS = [
    ("regs", _REGS),
    ("mode", "both 0x0d"),
    ("regs mode", _REGS + "\nboth 0x0d"),
    ("sync", "sync"),
    ("reset", "reset"),
    ("regs mode sync", _REGS + "\nboth 0x0d\nsync"),
    ("reset regs mode reset", "reset\n" + _REGS + "\nboth 0x0d\nreset"),
    ("as a setting", "reset\n" + _REGS + "\nboth 0x0d\nreset\nsync"),
]
# what --skewreg writes at a trigger change, with the square's step in place of a pattern (mho-dev-84 or later): on the
# MHO954 the mode register alone moved pattern 9's lanes and the sync pulse brought them back (issue #4); whether the
# samples' own shifts follow is what this tells
SKEW_GROUPS = [
    ("none", ""),
    ("regs", _REGS),
    ("mode", "both 0x0d"),
    ("sync", "sync"),
    ("sync again", "sync"),
    ("reset", "reset"),
    ("regs mode", _REGS + "\nboth 0x0d"),
    ("as a setting", "reset\n" + _REGS + "\nboth 0x0d\nreset\nsync"),
    ("sync after", "sync"),
]


def crossings(x, mid, rising):
    """Where the samples `x` cross `mid` in the step's direction, in samples (interpolated): the last crossing before
    the end, or None."""
    sign = 1 if rising else -1
    last = None
    for j in range(1, len(x)):
        a, b = sign * (x[j - 1] - mid), sign * (x[j] - mid)
        if a < 0 <= b:
            last = j - 1 + (-a / (b - a) if b != a else 0)
    return last


def skew_of(x, rising):
    """(each phase's crossing against their median, in samples; crossings of the middle in the whole stream within 200
    samples of the step) of a record `x` with one step, or None when it holds no step."""
    n = len(x)
    if n < 40 * SKEW_PHASES:
        return None
    before, after = sorted(x[: n // 3])[n // 6], sorted(x[-n // 3:])[n // 6]
    if (after - before if rising else before - after) < 10:
        return None
    mid = (before + after) / 2
    at = []
    for p in range(SKEW_PHASES):
        c = crossings(x[p::SKEW_PHASES], mid, rising)
        if c is None:
            return None
        at.append(c * SKEW_PHASES + p)
    med = sorted(at)[len(at) // 2]
    centre = int(med)
    w = x[max(0, centre - 200): centre + 200]
    both = sum(1 for j in range(1, len(w)) if (w[j - 1] - mid) * (w[j] - mid) < 0)
    return [a - med for a in at], both


def skew(scope, raw, rising, samples, label, records=10, keys=None):
    """Rows of --skew: `records` single records at 5 ns/div on the rising or falling edge, each phase's place; each
    record's samples go to `samples` (one line `label k`, one line of hex bytes); each record's `skew_key` to
    `keys` when given."""
    rows = []
    scope.w(f":TRIGger:EDGE:SLOPe {'POSitive' if rising else 'NEGative'}")
    for _ in range(records):
        scope.w(":RUN")
        time.sleep(0.6)
        scope.w(":STOP")
        time.sleep(0.4)
        try:
            data = scope.link.block(":WAVeform:DATA?", timeout=20)
        except Exception as e:  # noqa: BLE001 -- the reason goes to the summary
            rows.append(f"no data: {e}")
            continue
        raw.write(f"> :WAVeform:DATA? ({len(data)} bytes)\n")
        samples.write(f"{label} {len(rows)}\n{bytes(data).hex()}\n")
        r, other = skew_of(list(data), rising), ""
        if r is None:
            r, other = skew_of(list(data), not rising), "   (the other slope's step)"
        if r is None:
            rows.append(f"no step in {len(data)} samples")
            continue
        at, both = r
        if keys is not None:
            keys.append(skew_key(at))
        rows.append(" ".join(f"{a:+6.1f}" for a in at) + f"   crossings {both}{other}")
    scope.w(":RUN")
    return rows


def skew_key(at):
    """The phases' shifts of `skew_of` in a form that two records of the same lanes share whatever phase each starts on:
    rounded to quarters of a phase's own sample, in the rotation that sorts first."""
    r = [round(v / 4) for v in at]
    return min(tuple(r[d:] + r[:d]) for d in range(len(r)))


def same_shifts(a, b):
    """Whether two `skew_key`s are the same lanes: in some rotation and up to one offset for all, each within a
    quarter (the rounding and the median move by a little with the phase a record starts on)."""
    n = len(a)
    return any(all(abs(a[(p + d) % n] - b[p] - c) <= 1 for p in range(n)) for d in range(n) for c in range(-2, 3))


def align_poke(words):
    """The lines of /oos/mho-poke that write both ADCs' alignment words `words` as the start does (each ADC selected
    in 0x1014 bits 19:12, the fields first, then with the enable bits); ADC 1 stays selected, as after a plan."""
    lines = []
    for n, w in enumerate(words):
        lines += ["0x1014 & 0xfff00fff", f"0x1014 | {(n + 1) << 12:#x}", f"0x1020 = {w & ~ALIGN_EN & 0xffff:#x}",
                  f"0x1020 = {w:#x}"]
    return "\n".join(lines)


def align_score(at):
    """How far a record's sixteen phases (`skew_of`) are from lying together, in samples: each field of 0x1020 moves
    one class of phases modulo 4 (skluehspies' MHO98, issue #491), so the sum of each class's spread plus the spread of
    the classes' medians. It does not depend on the phase a record starts on, and a field set right lowers it even
    while other fields are still wrong."""
    cls = [sorted(at[c::4]) for c in range(4)]
    meds = [c[len(c) // 2] for c in cls]
    return sum(c[-1] - c[0] for c in cls) + max(meds) - min(meds)


def alignsweep(scope, host, raw, samples, label, mid, words, records=2):
    """Rows of --alignsweep, and the words found: from the alignment words `words` the start measured, each field of
    `ALIGN_FIELDS` set to each of `ALIGN_VALUES` in turn (the others as they stand) through /oos/mho-poke, written by
    moving the trigger level by a few mV around `mid`; per word the spread of the phases' crossings (largest minus
    smallest, in samples), `align_score` and each phase's place in the first record of the rising step. The value
    with the lowest score stays for the next field. The poke file keeps the words found."""
    rows, k = [], [0]
    scope.w(":TRIGger:EDGE:SLOPe POSitive")

    def measure(ws, name):
        poke(host, align_poke(ws))
        since = log_length(host)
        scope.w(":RUN")
        k[0] += 1
        scope.w(f":TRIGger:EDGE:LEVel {mid + 0.002 * (k[0] % 2 * 2 - 1) * (k[0] % 5 + 1):.4f}")
        time.sleep(1.5)
        raw.write(f"\n==== alignsweep {name}\n" + "".join(f"{line}\n" for line in log_since(host, since).splitlines()
                                                       if "poke" in line))
        ats = []
        for j in range(records):
            scope.w(":RUN")
            time.sleep(0.6)
            scope.w(":STOP")
            time.sleep(0.4)
            try:
                data = list(scope.link.block(":WAVeform:DATA?", timeout=20))
            except Exception as e:  # noqa: BLE001 -- the reason goes to the summary
                rows.append(f"{name:<24}no data: {e}")
                continue
            samples.write(f"{label} {name} {j}\n{bytes(data).hex()}\n")
            r = skew_of(data, True) or skew_of(data, False)
            if r is not None:
                ats.append(r[0])
        if not ats:
            rows.append(f"{name:<24}no step")
            return None
        spread = max(max(a) - min(a) for a in ats)
        score = max(align_score(a) for a in ats)
        rows.append(f"{name:<24}spread {spread:6.1f}  score {score:6.1f}   " + " ".join(f"{v:+6.1f}" for v in ats[0]))
        return score

    ws = list(words)
    measure(ws, "measured " + " ".join(f"{w:#06x}" for w in ws))
    for n, bit in ALIGN_FIELDS:
        best = None
        for v in ALIGN_VALUES:
            t = list(ws)
            t[n] = (t[n] & ~(0xf << bit)) | v << bit | ALIGN_EN
            sp = measure(t, f"ADC {n} bits {bit + 3}:{bit} = {v}")
            if sp is not None and (best is None or sp < best[0]):
                best = (sp, t)
        if best:
            ws = best[1]
    measure(ws, "best " + " ".join(f"{w:#06x}" for w in ws))
    scope.w(":RUN")
    return rows, ws


def lanes_match(times):
    """How many of the sixteen phases of test pattern 9's rising edges' `times` (`lanes_of`) lie as in
    `PATTERN9_LANES`, the record starting on any phase."""
    return max(sum((times[p] + d) % 128 == PATTERN9_LANES[(p + d) % SKEW_PHASES] for p in range(SKEW_PHASES))
               for d in range(128))


def autoalign(scope, host, raw, samples, label, words):
    """Rows of --autoalign, and the words found: with the ADCs' test pattern 9 in the records and the trigger free
    running, each field of `ALIGN_FIELDS` set to each of `ALIGN_VALUES` in turn from the measured `words` (through
    /oos/mho-poke, written by moving the trigger level); the value whose record's lanes match `PATTERN9_LANES` best
    stays. Ends with the pattern off; the poke file keeps the words found."""
    rows, k = [], [0]
    scope.w(":TRIGger:SWEep AUTO")
    ssh(host, "printf 9 > /oos/mho-adc-pattern")
    poke(host, align_poke(words))
    for c in [":RUN", ":TIMebase:MAIN:SCALe 1e-8", ":TIMebase:MAIN:SCALe 5e-9"]:
        scope.w(c)
        time.sleep(1.5)

    def measure(ws, name):
        poke(host, align_poke(ws))
        since = log_length(host)
        scope.w(":RUN")
        k[0] += 1
        scope.w(f":TRIGger:EDGE:LEVel {0.002 * (k[0] % 2 * 2 - 1) * (k[0] % 5 + 1):.4f}")
        time.sleep(1.5)
        raw.write(f"\n==== autoalign {name}\n" + "".join(f"{line}\n" for line in log_since(host, since).splitlines()
                                                       if "poke" in line))
        scope.w(":STOP")
        time.sleep(0.4)
        try:
            data = list(scope.link.block(":WAVeform:DATA?", timeout=20))
        except Exception as e:  # noqa: BLE001 -- the reason goes to the summary
            rows.append(f"{name:<24}no data: {e}")
            return -1
        samples.write(f"{label} {name}\n{bytes(data).hex()}\n")
        lanes = lanes_of(data)
        if lanes is None:
            rows.append(f"{name:<24}no pattern")
            return -1
        hit = lanes_match(lanes[1])
        rows.append(f"{name:<24}pattern 9 lanes {' '.join(map(str, lanes[0]))}   as the clean ones {hit}/16")
        return hit

    ws = list(words)
    best = measure(ws, "measured " + " ".join(f"{w:#06x}" for w in ws))
    for n, bit in ALIGN_FIELDS:
        if best == SKEW_PHASES:
            break
        for v in ALIGN_VALUES:
            t = list(ws)
            t[n] = (t[n] & ~(0xf << bit)) | v << bit | ALIGN_EN
            if t == ws:
                continue
            hit = measure(t, f"ADC {n} bits {bit + 3}:{bit} = {v}")
            if hit > best:
                best, ws = hit, t
    rows.append(f"{'found ' + ' '.join(f'{w:#06x}' for w in ws):<24}pattern 9 as the clean ones {best}/16")
    poke(host, align_poke(ws))
    ssh(host, "rm -f /oos/mho-adc-pattern")
    for c in [":RUN", ":TIMebase:MAIN:SCALe 1e-8", ":TIMebase:MAIN:SCALe 5e-9"]:
        scope.w(c)
        time.sleep(1.5)
    scope.w(":TRIGger:SWEep NORMal")
    return rows, ws


def skewreg(scope, host, raw, samples, label, mid, records=4):
    """Rows of --skewreg: for each of `SKEW_GROUPS`, the ADC poke file written and the trigger level moved by a few mV
    around `mid` (so the pokes are written without a new setting), then `records` records of the rising step; whether
    their shifts are those of the first group and of the group before, and the stream's crossings of the middle."""
    rows, first, before = [], None, None
    scope.w(":TRIGger:EDGE:SLOPe POSitive")
    for k, (name, text) in enumerate(SKEW_GROUPS):
        ssh(host, f"printf '%s\\n' '{text}' > /oos/mho-adc-poke" if text else "rm -f /oos/mho-adc-poke")
        since = log_length(host)
        scope.w(":RUN")
        scope.w(f":TRIGger:EDGE:LEVel {mid + 0.002 * (k % 2 * 2 - 1) * (k + 1):.4f}")
        time.sleep(1.5)
        raw.write(f"\n==== skewreg {name}\n" + "".join(f"{line}\n" for line in log_since(host, since).splitlines()
                                                      if "poke" in line))
        keys = []
        for j in range(records):
            scope.w(":RUN")
            time.sleep(0.6)
            scope.w(":STOP")
            time.sleep(0.4)
            try:
                data = list(scope.link.block(":WAVeform:DATA?", timeout=20))
            except Exception as e:  # noqa: BLE001 -- the reason goes to the summary
                rows.append(f"{name:<22}no data: {e}")
                continue
            samples.write(f"{label} {name} {j}\n{bytes(data).hex()}\n")
            r = skew_of(data, True) or skew_of(data, False)
            if r is None:
                rows.append(f"{name:<22}no step in {len(data)} samples")
                continue
            keys.append((skew_key(r[0]), r[1]))
        if not keys:
            continue
        key = keys[0][0]
        first = first or key
        rows.append(f"{name:<22}shifts " + " ".join(f"{v:+d}" for v in key)
                    + f"   crossings {'/'.join(str(c) for _, c in keys)}"
                    + f"   records alike {'yes' if all(same_shifts(k2, key) for k2, _ in keys) else 'no'}"
                    + f"   same as the first {'yes' if same_shifts(key, first) else 'no'}"
                    + (f", as before {'yes' if same_shifts(key, before) else 'no'}" if before else ""))
        before = key
    ssh(host, "rm -f /oos/mho-adc-poke")
    scope.w(":RUN")
    return rows


def ramp_of(x):
    """Each phase's median distance from a straight rising line through the record `x` (bytes of a ramp that wraps from
    255 to 0), in samples of the line's slope, and the slope in codes per sample; None when `x` does not rise."""
    if len(x) < 4 * SKEW_PHASES:
        return None
    u, k = [x[0]], 0
    for j in range(1, len(x)):
        d = x[j] - x[j - 1]
        k += 256 if d < -128 else -256 if d > 128 else 0
        u.append(x[j] + k)
    slope = (u[-1] - u[0]) / (len(u) - 1)
    # a ramp rises by at least a code every 20 samples; noise on a flat signal does not
    if slope < 0.05:
        return None
    off = sorted(u[j] - slope * j for j in range(len(u)))[len(u) // 2]
    dev = []
    for p in range(SKEW_PHASES):
        d = sorted((u[j] - slope * j - off) / slope for j in range(p, len(u), SKEW_PHASES))
        dev.append(d[len(d) // 2])
    return dev, slope


def lags_of(x):
    """Each phase's lag against phase 0 in whole samples of its own (16 samples at 4 GSa/s, from -4 to 3) in a record
    `x` of the ADCs' test pattern 9, whose every phase repeats after eight of its samples; with the share of samples
    that agree at that lag (1.00: the same sequence). None when the record is too short."""
    b = [1 if v > 0x80 else 0 for v in x]
    s = [b[p::SKEW_PHASES] for p in range(SKEW_PHASES)]
    n = min(len(q) for q in s) - 8
    if n < 32:
        return None
    out = []
    for p in range(SKEW_PHASES):
        agree = {lag: sum(s[0][i] == s[p][i + lag] for i in range(4, n)) / (n - 4) for lag in (0, 1, -1, 2, -2, 3, -3, -4)}
        best = max(agree, key=agree.get)
        out.append((best, agree[best]))
    return out


def lanes_of(x):
    """(each phase's place, 0 to 7: where its sequence of the ADCs' test pattern 9 first rises, in samples of its own
    modulo the pattern's eight; the rising edges' times in the record modulo 128) of a record `x`, or None. Phases of one
    ADC in step share one place; the times compare two records whatever phase each starts on (`same_lanes`)."""
    b = [1 if v > 0x80 else 0 for v in x]
    place, times = [], []
    for p in range(SKEW_PHASES):
        s = b[p::SKEW_PHASES]
        i = next((i for i in range(1, len(s)) if s[i - 1] == 0 and s[i] == 1), None)
        if i is None:
            return None
        place.append(i % 8)
        times.append((SKEW_PHASES * i + p) % 128)
    return place, times


def same_lanes(a, b):
    """Whether the rising edges' times `a` and `b` of two records (`lanes_of`) are the same lanes, the records starting
    on any phase."""
    return any(all((b[p] + d) % 128 == a[(p + d) % SKEW_PHASES] for p in range(SKEW_PHASES)) for d in range(128))


def off_lanes(place):
    """For each ADC (even and odd phases), how many of its eight phases are out of step. In step, the pattern's count
    rises through the ADC's cores in turn, so their places are one value up to some core and one less after it."""
    out = []
    for half in (place[0::2], place[1::2]):
        out.append(min(sum(1 for c, v in enumerate(half) if v != (top - (c >= j)) % 8)
                       for top in range(8) for j in range(1, 9)))
    return out


def pattern(scope, host, raw, samples, label, records=4, steps=None):
    """Rows of --pattern: for each of `steps` (name, poke text, ADC pattern, and optionally ADC poke text; `PATTERNS`
    by default), `records` single records at 5 ns/div; each record's samples go to `samples` (one line `label pattern
    k`, one line of hex bytes). A step with an ADC poke text changes the trigger level instead of the setting, so only
    the ADC poke is written."""
    rows, first, before = [], None, None
    for k_step, (name, poke_text, adc, *adc_poke) in enumerate(steps or PATTERNS):
        by_level = bool(adc_poke)
        poke(host, poke_text)
        ssh(host, f"printf '{adc}' > /oos/mho-adc-pattern" if adc else "rm -f /oos/mho-adc-pattern")
        text = adc_poke[0] if adc_poke else ""
        ssh(host, f"printf '%s\\n' '{text}' > /oos/mho-adc-poke" if text else "rm -f /oos/mho-adc-poke")
        # a new plan reads the files; a stopped scope takes no new plan, so RUN comes first. A new trigger level
        # writes the pokes again without a new plan.
        since = log_length(host)
        cmds = ([":RUN", f":TRIGger:EDGE:LEVel {0.01 * (k_step + 1):.3f}"] if by_level else
                [":RUN", ":TIMebase:MAIN:SCALe 1e-8", ":TIMebase:MAIN:SCALe 5e-9"])
        for c in cmds:
            scope.w(c)
            time.sleep(1.5)
        log = log_since(host, since)
        raw.write(f"\n==== pattern {name}\n" + "".join(f"{line}\n" for line in log.splitlines()
                                                     if "poke" in line or "ADC pattern" in line or "s/div" in line
                                                     or "applied without" in line or "ADC registers" in line))
        for k in range(records):
            scope.w(":RUN")
            time.sleep(0.6)
            scope.w(":STOP")
            time.sleep(0.4)
            try:
                data = list(scope.link.block(":WAVeform:DATA?", timeout=20))
            except Exception as e:  # noqa: BLE001 -- the reason goes to the summary
                rows.append(f"{name:<22}no data: {e}")
                continue
            raw.write(f"> :WAVeform:DATA? ({len(data)} bytes)\n")
            samples.write(f"{label} {name} {k}\n{bytes(data).hex()}\n")
            head = " ".join(f"{v:02x}" for v in data[:32])
            r = ramp_of(data) if name == "ramp" else None
            if r:
                dev, slope = r
                rows.append(f"{name:<22}" + " ".join(f"{d:+6.1f}" for d in dev) + f"   slope {slope:.3f}")
            lanes = lanes_of(data) if adc == "9" and steps else None
            if lanes:
                place, times = lanes
                first = first or times
                rows.append(f"{name:<22}lanes " + " ".join(map(str, place))
                            + f"   off {'+'.join(map(str, off_lanes(place)))}"
                            + f"   same as the first {'yes' if same_lanes(first, times) else 'no'}"
                            + (f", as before {'yes' if same_lanes(before, times) else 'no'}" if before else ""))
                if k == records - 1:
                    before = times
            lags = lags_of(data) if adc == "9" and not steps else None
            if lags:
                rows.append(f"{name:<22}lags " + " ".join(f"{g:+d}" for g, _ in lags)
                            + f"   agree min {min(a for _, a in lags):.2f}")
            per = [len(set(data[p::SKEW_PHASES])) for p in range(SKEW_PHASES)]
            rows.append(f"{name:<22}first 32: {head}   values per phase: {' '.join(map(str, per))}")
    poke(host, "")
    ssh(host, "rm -f /oos/mho-adc-pattern /oos/mho-adc-poke")
    for c in [":RUN", ":TIMebase:MAIN:SCALe 1e-8", ":TIMebase:MAIN:SCALe 5e-9"]:
        scope.w(c)
        time.sleep(1.5)
    return rows


def poke(host, text):
    """Writes the poke file (removes it for none); the next plan reads it."""
    if text:
        # through stdin: a command line with line breaks does not get through every ssh client (Windows)
        ssh(host, "cat > /oos/mho-poke", stdin=text + "\n")
    else:
        ssh(host, "rm -f /oos/mho-poke")


def step(scope, host, raw, name, cmds, blocks=2, timeout=90):
    """Applies `cmds`, waits for `blocks` blocks of 50 frames after the first one that may hold the change, and reads
    the measurements; the screen's log of the step goes to `raw`."""
    raw.write(f"\n==== step {name}\n")
    for cmd in cmds:
        scope.w(cmd)
    time.sleep(1.5)
    since = log_length(host)
    found, text = [], ""
    end = time.time() + timeout
    while time.time() < end:
        text = log_since(host, since)
        found = EDGE.findall(text)
        if len(found) > blocks:
            break
        time.sleep(3)
    raw.write(text)
    kept = found[1:] if len(found) > 1 else found
    row = {
        "frames": 50 * len(kept),
        "found": sum(int(f[0]) for f in kept),
        "none": sum(int(f[2]) - int(f[3]) for f in kept),
        "wrong": sum(int(f[3]) + int(f[5]) for f in kept),
        "dropped": sum(int(f[4]) for f in kept),
        "dt": kept[-1][1] if kept else "-",
        "status": scope.q(":TRIGger:STATus?"),
    }
    for k, item in [("freq", "FREQUENCY"), ("top", "VTOP"), ("base", "VBASE"), ("min", "VMIN"), ("max", "VMAX")]:
        row[k] = scope.num(f":MEASure:ITEM? {item},CHAN1")
    return row


def judge(row, tdiv, amp):
    """What is wrong with a step, as a list of words (empty: right)."""
    bad = []
    if row["frames"] == 0:
        bad.append(f"no frames ({row['status']})")
    if row["wrong"]:
        bad.append(f"{row['wrong']} wrong slope (not shown)")
    if row["dropped"] > row["frames"] // 10:
        bad.append(f"{row['dropped']} dropped")
    if row["base"] is not None and row["min"] is not None and row["base"] - row["min"] > 0.3 * amp:
        bad.append(f"spikes to {row['min']:.2f} V")
    if row["top"] is not None and row["max"] is not None and row["max"] - row["top"] > 0.3 * amp:
        bad.append(f"spikes to {row['max']:.2f} V")
    if tdiv >= 1e-3 and (row["freq"] is None or abs(row["freq"] / FREQ - 1) > 0.03):
        bad.append(f"frequency {row['freq']}")
    return bad


def fmt(v, spec=".3f"):
    return "-" if v is None else f"{v:{spec}}"


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("host")
    p.add_argument("--source", choices=["gen", "comp"], default="gen",
                   help="gen: generator 1 into CH1 through a BNC cable (default); comp: the probe compensation signal")
    p.add_argument("--probe", type=float, help="CH1's probe factor (default 1 with gen, 10 with comp)")
    p.add_argument("--starts", type=int, help="starts of each variant (default 2, with --eyes 3)")
    p.add_argument("--variants", default="",
                   help="more variants after default and align-off, comma-separated: " +
                   ", ".join(v for v in VARIANTS if v not in ("default", "align-off")))
    p.add_argument("--pokes", action="store_true",
                   help="try set-up words and trigger levels at the rates with frames on the wrong slope")
    p.add_argument("--duty", action="store_true",
                   help="generator 1's pulse at five duty cycles at the rates with frames on the wrong slope")
    p.add_argument("--skew", action="store_true",
                   help="where each sample phase crosses the square's step at 4 GSa/s: the ADC cores' skew")
    p.add_argument("--pattern", action="store_true",
                   help="records of the FPGA's ramp and the ADCs' test patterns at 4 GSa/s, no cable needed")
    p.add_argument("--lanes", action="store_true",
                   help="the lanes of the ADCs' test pattern 9 after six new settings, in the default and with each "
                   "part of applying a setting left out (mho-dev-81 or later); no cable needed")
    p.add_argument("--adcreg", action="store_true",
                   help="which ADC writes and pulses move the lanes: one group per trigger change, with pattern 9 "
                   "(mho-dev-84 or later); no cable needed")
    p.add_argument("--calib", action="store_true",
                   help="in one start: records of the ADCs' test pattern 9, then --skew's records of the square, then "
                   "pattern 9 again (mho-dev-83 or later; generator 1 to CH1)")
    p.add_argument("--skewreg", action="store_true",
                   help="which ADC writes and pulses move the samples' own shifts: one group per trigger change, the "
                   "square's step in 4 GSa/s records (mho-dev-84 or later; generator 1 to CH1)")
    p.add_argument("--eyes", action="store_true",
                   help="--skew's records in the default and with the data lines' taps at one reference line's window "
                   "(lines-ref), three starts each (mho-dev-85 or later; generator 1 to CH1)")
    p.add_argument("--restarts", action="store_true",
                   help="--skew's records after full, warm (no bring-up) and oos-ui-only restarts in turns: which part "
                   "of the start sets the phases' shifts (mho-dev-87 or later; generator 1 to CH1)")
    p.add_argument("--alignsweep", action="store_true",
                   help="after a full, a ui and a warm restart: the ADCs' alignment word written with each field at 0 "
                   "to 7 through /oos/mho-poke, and the phases' spread for each (mho-dev-87 or later; generator 1 to "
                   "CH1)")
    p.add_argument("--autoalign", action="store_true",
                   help="after a full, a ui and a warm restart: the alignment words found from the ADCs' test pattern "
                   "9 alone, then --skew's records with them (mho-dev-87 or later; generator 1 to CH1)")
    p.add_argument("--searchnow", action="store_true",
                   help="after a full, a ui and a warm restart: the scope's own search of the alignment words, run in "
                   "--skew's view, then --skew's records (mho-dev-93 or later; generator 1 to CH1)")
    p.add_argument("--slip", action="store_true",
                   help="the lanes' lags in the ADCs' test pattern 9 under slip words in 0x101c, no cable needed")
    p.add_argument("--no-restart", action="store_true", help="test the running acquisition once, without restarts")
    a = p.parse_args()
    if a.duty and (a.pokes or a.source != "gen"):
        p.error("--duty needs generator 1 (--source gen) and goes without --pokes")
    modes = (a.pokes, a.duty, a.skew, a.pattern, a.slip, a.lanes, a.adcreg, a.calib, a.skewreg, a.eyes, a.restarts,
             a.alignsweep, a.autoalign, a.searchnow)
    if sum(map(bool, modes)) > 1:
        p.error("--pokes, --duty, --skew, --pattern, --slip, --lanes, --adcreg, --calib, --skewreg, --eyes, "
                "--restarts, --alignsweep, --autoalign and --searchnow go one at a time")
    if (a.restarts or a.alignsweep or a.autoalign or a.searchnow) and (a.variants or a.no_restart or a.starts):
        p.error("--restarts, --alignsweep, --autoalign and --searchnow go without --variants, --starts and "
                "--no-restart")
    calib, skewreg_only, sweep_only = a.calib, a.skewreg, a.alignsweep or a.autoalign
    if a.calib or a.skewreg or a.eyes or a.restarts or a.alignsweep or a.autoalign or a.searchnow:
        a.skew = True
    nocable = a.pattern or a.slip or a.lanes or a.adcreg
    extra = [v for v in a.variants.split(",") if v]
    unknown = [v for v in extra if v not in VARIANTS]
    if unknown:
        p.error(f"unknown variants {', '.join(unknown)}; known: {', '.join(VARIANTS)}")
    probe = a.probe or (1 if a.source == "gen" else 10)
    folder = os.path.abspath(f"mho-test-{datetime.datetime.now():%Y%m%d-%H%M%S}")
    os.makedirs(folder)
    raw = open(os.path.join(folder, "raw.txt"), "w")
    samples = open(os.path.join(folder, "samples.txt"), "w") if a.skew or nocable else None
    rc, build = ssh(a.host, "cat /etc/oos-build")
    if rc != 0:
        print(f"mho-test: no ssh to root@{a.host}: {build.strip()}", file=sys.stderr)
        return 2
    first = (["default", "lines-ref"] if a.eyes else ["default", "adc-always"] if a.lanes else ["default"] if a.adcreg else ["default"] if a.pokes or a.duty or nocable
             else ["default"] if a.calib or a.skewreg else ["default", "align-off"] + (["search-off"] if a.skew else []))
    kinds = first + [v for v in extra if v not in first]
    starts = a.starts or (3 if a.eyes else 2)
    by_kind = a.alignsweep or a.autoalign or a.searchnow
    runs = ([None] if a.no_restart else RESTARTS if a.restarts else ALIGN_SWEEP if by_kind else
            [k for _ in range(starts) for k in kinds])
    if nocable:
        print("Nothing needs to be connected for --pattern, --slip, --lanes and --adcreg.")
    else:
        print("Connect " + ("generator 1's output to CH1 with a BNC cable" if a.source == "gen" else
                            "a probe from CH1 to the probe compensation output") + ", nothing else.")
    input(f"Then press Enter ({len(runs)} starts, about {(3 if a.searchnow else 4 if a.autoalign else 6 if a.alignsweep else 25 if a.pokes else 10 if a.duty else 2 if a.skew or a.pattern or a.lanes else 3 if a.slip or a.adcreg else 6) * len(runs)} minutes) ")
    scope = Scope(a.host, raw)
    lines = [f"mho-test {datetime.datetime.now(datetime.timezone.utc):%Y-%m-%dT%H:%MZ}", build.strip(),
             f"source {a.source}, probe {probe}x, {FREQ:.0f} Hz square on CH1", ""]
    lines.append(f"{'start':<6}{'variant':<14}{'align':<16}{'step':<22}{'rate':<10}{'frames':>7}{'right':>7}"
                 f"{'wrong':>7}{'none':>6}{'drop':>6}  {'freq':<10}{'top':<8}{'base':<8}verdict")
    tally = {}
    shifts_before = shifts_full = None
    for n, variant in enumerate(runs, 1):
        name = variant or "running"
        if variant is None:
            scope.connect(tries=3)
            words = "-"
        else:
            restart = a.restarts or a.alignsweep or a.autoalign or a.searchnow
            words, err = (start(a.host, scope, variant, raw, RESTART_CMD[variant]) if restart else
                          start(a.host, scope, variant, raw))
            if err:
                lines.append(f"{n:<6}{name:<14}{err}")
                tally.setdefault(name, []).append(False)
                continue
        if nocable:
            for c in [":CHANnel2:DISPlay OFF", ":CHANnel3:DISPlay OFF", ":CHANnel4:DISPlay OFF", ":CHANnel1:DISPlay ON",
                      ":ACQuire:TYPE NORMal", ":TRIGger:SWEep AUTO", ":TIMebase:MAIN:OFFSet 0",
                      ":WAVeform:SOURce CHAN1", ":WAVeform:MODE RAW", ":WAVeform:FORMat BYTE"]:
                scope.w(c)
            lines.append(f"{n:<6}{name:<14}{words:<16}ramp: each phase's distance from a straight line, in samples; "
                         "first 32 bytes and distinct values per phase of each pattern")
            pokes_ = ([(s, text, "9") for s, text in SLIPS] if a.slip else
                      [(f"setting {k}", "", "9") for k in range(1, 7)] if a.lanes else
                      [("setting", "", "9"), ("none", "", "9", ""), ("none again", "", "9", "")]
                      + [(name, "", "9", text) for name, text in ADC_GROUPS] if a.adcreg else None)
            for r in pattern(scope, a.host, raw, samples, f"{n} {name}", records=4 if a.pattern else 2, steps=pokes_):
                lines.append(f"{n:<6}{name:<14}{words:<16}{r}")
            tally.setdefault(name, []).append(True)
            raw.flush()
            continue
        gen = a.source == "gen" and scope.has_generator()
        if a.source == "gen" and not gen:
            print("mho-test: this unit has no generator; use --source comp", file=sys.stderr)
            return 2
        notes = []
        levels = setup(scope, gen, probe, notes)
        lines.extend(f"{n:<6}{name:<14}{words:<16}{t}" for t in notes)
        if levels is None:
            lines.append(f"{n:<6}{name:<14}{words:<16}no square wave on CH1 (check the cable)")
            tally.setdefault(name, []).append(False)
            continue
        amp = levels[0] - levels[1]
        ok = True
        # every step of --pokes changes the time base from the one before, so the plan reads the poke file again
        if a.skew:
            # the square's middle at the screen's centre: at 0.2 V/div the screen spans 1.6 V, and a square that sits
            # off 0 V (2.1 V below it on an MHO954, mho-dev-83, issue #4) would leave every sample at the screen's edge
            mid = (levels[0] + levels[1]) / 2
            lines.append(f"{n:<6}{name:<14}{words:<16}the square from {levels[1]:.3f} to {levels[0]:.3f} V; CH1 "
                         f"offset {-mid:.3f} V for the records")
            for c in [":CHANnel1:SCALe 0.2", f":CHANnel1:OFFSet {-mid:.3f}", ":TIMebase:MAIN:SCALe 5e-9",
                      ":WAVeform:SOURce CHAN1", ":WAVeform:MODE RAW", ":WAVeform:FORMat BYTE"]:
                scope.w(c)
            time.sleep(2)
            xinc = scope.q(":WAVeform:PREamble?").split(",")[4:5]
            lines.append(f"{n:<6}{name:<14}{words:<16}phases 0..{SKEW_PHASES - 1}: crossing of the step's middle "
                         f"against their median, in samples of {xinc[0] if xinc else '?'} s")
            def lanes(step):
                # pattern 9 in place of the samples, with the trigger free running; pattern() takes it off again
                scope.w(":TRIGger:SWEep AUTO")
                for r in pattern(scope, a.host, raw, samples, f"{n} {name}", records=4, steps=[(step, "", "9")]):
                    lines.append(f"{n:<6}{name:<14}{words:<16}{r}")
                scope.w(":TRIGger:SWEep NORMal")
            if calib:
                lanes("pattern 9 before")
            if skewreg_only:
                for r in skewreg(scope, a.host, raw, samples, f"{n} {name}", mid):
                    lines.append(f"{n:<6}{name:<14}{words:<16}{r}")
            if sweep_only:
                measured = [int(w, 16) for w in words.split()] if re.fullmatch(r"0x\S+ 0x\S+", words) else None
                if measured is None:
                    lines.append(f"{n:<6}{name:<14}{words:<16}no alignment words measured at this start")
                else:
                    rows, best = (autoalign(scope, a.host, raw, samples, f"{n} {name}", measured) if a.autoalign else
                                  alignsweep(scope, a.host, raw, samples, f"{n} {name}", mid, measured))
                    for r in rows:
                        lines.append(f"{n:<6}{name:<14}{words:<16}{r}")
                    # --skew's records with the words found (the poke file keeps them), then the measured words back
                    for rising in (True, False):
                        for r in skew(scope, raw, rising, samples, f"{n} {name} best {'rise' if rising else 'fall'}"):
                            lines.append(f"{n:<6}{name:<14}{words:<16}best {'rise' if rising else 'fall':<6}{r}")
                    # the ADCs' test patterns with the words found and with the measured ones: whether a pattern tells
                    # the right words apart, so that the start could find them without a signal on an input
                    pokes_ = [] if a.autoalign else [(f"adc{d} {k}", align_poke(w), d) for k, w in
                                                     (("best", best), ("measured", measured)) for d in ("5", "9")]
                    rows = pattern(scope, a.host, raw, samples, f"{n} {name}", records=2, steps=pokes_) if pokes_ else []
                    for r in rows:
                        lines.append(f"{n:<6}{name:<14}{words:<16}{r}")
                    poke(a.host, "")
            if a.searchnow:
                # the scope's own search at the next trigger change, in this view; its frames are not shown meanwhile
                since = log_length(a.host)
                ssh(a.host, "touch /oos/mho-adc-align-search-now")
                scope.w(":RUN")
                scope.w(f":TRIGger:EDGE:LEVel {mid + 0.003:.4f}")
                time.sleep(20)
                log = log_since(a.host, since)
                raw.write("".join(f"{line}\n" for line in log.splitlines() if "alignment search" in line))
                found = [line for line in log.splitlines() if "test pattern 9:" in line]
                lines.append(f"{n:<6}{name:<14}{words:<16}search: " + (found[-1].split("MHO900: ")[-1] if found
                                                                       else "no result in the log"))
                scope.w(f":TRIGger:EDGE:LEVel {mid:.4f}")
                time.sleep(2)
            keys = []
            for rising in (() if skewreg_only or sweep_only else (True, False)):
                for r in skew(scope, raw, rising, samples, f"{n} {name} {'rise' if rising else 'fall'}", keys=keys):
                    lines.append(f"{n:<6}{name:<14}{words:<16}{'rise' if rising else 'fall':<6}{r}")
            if a.restarts and keys:
                key = keys[0]
                alike = all(same_shifts(k, key) for k in keys)
                verdicts = [f"records alike {'yes' if alike else 'no'}"]
                if shifts_before is not None:
                    verdicts.append(f"as the start before {'yes' if same_shifts(key, shifts_before) else 'no'}")
                if shifts_full is not None:
                    verdicts.append(f"as the last full start {'yes' if same_shifts(key, shifts_full) else 'no'}")
                lines.append(f"{n:<6}{name:<14}{words:<16}shifts " + " ".join(f"{v:+d}" for v in key) + "   "
                             + ", ".join(verdicts))
                shifts_before = key
                if name == "full":
                    shifts_full = key
            if calib:
                lanes("pattern 9 after")
            scope.w(":CHANnel1:SCALe 1")
            scope.w(":CHANnel1:OFFSet 0")
            plan = []
        elif a.pokes:
            plan = pokes() + level_sweep(*levels)
        elif a.duty:
            plan = duty_sweep()
        else:
            plan = [s + (None,) for s in steps(*levels)]
        for label, tdiv, cmds, text in plan:
            if text is not None:
                poke(a.host, text)
            print(f"mho-test: start {n} of {len(runs)} ({name}), {label}", flush=True)
            try:
                row = step(scope, a.host, raw, f"{n} {name} {label}", cmds)
            except LinkError as e:
                lines.append(f"{n:<6}{name:<14}{words:<16}{label:<22}SCPI: {e}")
                ok = False
                break
            bad = judge(row, tdiv, amp)
            ok &= not bad
            rate = "-" if row["dt"] == "-" else f"{1 / float(row['dt']) / 1e6:g}M"
            freq = fmt(row["freq"], ".1f") if tdiv >= 1e-3 else "-"
            lines.append(f"{n:<6}{name:<14}{words:<16}{label:<22}{rate:<10}{row['frames']:>7}{row['found']:>7}"
                         f"{row['wrong']:>7}{row['none']:>6}{row['dropped']:>6}  {freq:<10}{fmt(row['top']):<8}{fmt(row['base']):<8}"
                         + ("ok" if not bad else "; ".join(bad)))
        try:
            if a.pokes:
                poke(a.host, "")
            if a.pokes or a.duty:
                scope.w(":TIMebase:MAIN:SCALe 1e-6")
            if a.duty:
                scope.w(":SOURce1:FUNCtion SQUare")
            for c in (2, 3, 4):
                scope.w(f":CHANnel{c}:DISPlay OFF")
            scope.w(":TRIGger:EDGE:SLOPe POSitive")
            if gen:
                scope.w(":SOURce1:OUTPut OFF")
        except LinkError:
            pass
        tally.setdefault(name, []).append(ok)
        raw.flush()
    lines.append("")
    for name, oks in tally.items():
        lines.append(f"{name}: {sum(oks)} of {len(oks)} starts without a fault")
    if not a.no_restart:
        set_variant(a.host, "default")
        lines.append("the variant files are removed; the next start is the default")
    raw.close()
    summary = "\n".join(lines) + "\n"
    open(os.path.join(folder, "summary.txt"), "w").write(summary)
    print("\n" + summary)
    _, out = ssh(a.host, "oos-mho-report", timeout=120)
    path = out.strip().splitlines()[-1] if out.strip() else ""
    if path.startswith("/oos/"):
        subprocess.run(["scp"] + SSH + [f"root@{a.host}:{path}", folder])
    if samples:
        samples.close()
        print(f"mho-test: {folder} holds summary.txt, raw.txt, samples.txt and the report; attach the four to your "
              "GitHub issue")
    else:
        print(f"mho-test: {folder} holds summary.txt, raw.txt and the report; attach the three to your GitHub issue")
    return 0


if __name__ == "__main__":
    sys.exit(main())
