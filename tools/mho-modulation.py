#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Record what the stock MHO900 system sets in each generator's FPGA words for each modulation setting, for OOS to set
the same (docs/protocols/mho-acquisition.md, section 12.5; issue #1019).

  mho-modulation.py <scope-ip> [--adb-port 55555] [--scpi-port 5555] [--gen 1|2|both] [--yes] [--quick] [--extra]
                       [--dry-run]

Needs tools/mho-check.py next to it (its adb and SCPI helpers) and the same set-up: network adb as root, SCPI on port
5555, the stock system running. The generator's output may stay unconnected.

It steps the stock system's generator through the modulation over SCPI, as a user would at the front panel, and after
each step reads the generator's FPGA block (0x130000 to 0x1300fc for generator 1, 0x230000 to 0x2300fc for
generator 2, with pcie2dev, one address each: reading only) and its output, amplitude and offset words. One setting
changes at a time, so that the words can be told apart:

- the carrier: a sine at 10 kHz, 1 Vpp, no offset, the modulation off (read twice: a word that differs between the
  two reads is a status word and left out of the summary);
- for each of AM, FM and PM: the type switched on; the depth (AM, in %) or the deviation (FM in Hz, PM in degrees)
  stepped from 0 to its largest; the modulating frequency from 2 mHz to 1 MHz; each modulating shape; for FM the
  carrier at 100 kHz and 1 MHz;
- AM at 50 % on a square, a ramp, a pulse and noise as the carrier, at 0.5 and 2 Vpp, and with an offset of 0.3 V.

The modulation type is switched with `:MOD:TYPe` and checked with the query: an MHO934 took the command without an
error and went on answering AM (issue #1019), so the tool tries the type with the modulation on first, and says in the
file when none of its ways switched it. The names of the other SCPI commands are the stock system's as far as they are
known (the Rigol generator style, `:SOURce1:MOD:...`); where a spelling is refused the next one is tried, and every
refusal is in the file. The generator is set back to what it was. Generator 2 only if the unit has one. About 4 minutes
for each generator (--quick: about 2). --extra adds the carrier's frequency up to 100 MHz with the amplitude word read at
each, and the amplitude from 10 mVpp to 20 Vpp and the offset from -10 V to +10 V (about 2 minutes more; nothing may be
connected to the generator's output then). It writes mho-modulation-<model>-<date>.txt; its last part, after
`---- oos modulation ----`, is what OOS reads.
--dry-run only prints the steps.
"""
import argparse
import datetime
import importlib.util
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
MODULATION_MARK = "---- oos modulation ----"
# the carrier of the recording: a sine, its frequency, amplitude (Vpp) and offset (V)
CARRIER_HZ = "10000"
CARRIER_VPP = "1"
# the depth (%), deviation (FM in Hz, PM in degrees) and modulating frequencies (Hz) stepped; the last of each list is
# the value the setting stays at afterwards
AM_DEPTHS = ("0", "1", "10", "25", "50", "75", "120", "100")
FM_DEVS = ("1", "10", "100", "1000", "5000", "10000", "1000")
PM_DEVS = ("0", "1", "15", "45", "180", "360", "90")
RATES = ("0.002", "1", "10", "1000", "10000", "100000", "1000000", "100")
RATES_QUICK = ("1", "1000", "100000", "100")
SHAPES = ("SQU", "TRI", "UPR", "DNR", "NOIS", "SIN")
FM_CARRIERS = ("100000", "1000000", CARRIER_HZ)
CARRIER_SHAPES = ("SQU", "RAMP", "PULS", "NOIS", "SIN")
CARRIER_VPPS = ("0.5", "2", CARRIER_VPP)
# spellings of a modulating or carrier shape, tried in this order (the first the scope takes stays)
SHAPE_NAMES = {"SIN": ("SINusoid", "SIN", "SINE"), "SQU": ("SQUare", "SQU"), "TRI": ("TRIangle", "TRI"),
               "UPR": ("RAMP", "UPRamp", "UPR"), "DNR": ("NRAMp", "DNRamp", "DNR"), "NOIS": ("NOISe", "NOIS"),
               "RAMP": ("RAMP",), "PULS": ("PULSe", "PULS")}
CARRIER_NAMES = {"SIN": ("SINusoid", "SIN", "SINE"), "SQU": ("SQUare", "SQU"), "RAMP": ("RAMP",),
                 "PULS": ("PULSe", "PULS"), "NOIS": ("NOISe", "NOIS")}
TYPES = ("AM", "FM", "PM")
# what is read back after each step: (the SCPI nodes to try in order, key); the type's own parameters are in the list for
# every type. The first node a unit answers stays (an MHO934 answered neither `OUTPut` nor `VOLTage`, issue #1019)
STATE_QUERIES = ((("OUTPut", "OUTPut:STATe"), "out"), (("FUNCtion",), "func"), (("FREQuency",), "freq"),
                 (("VOLTage:AMPLitude", "VOLTage", "VOLTage:LEVel:IMMediate:AMPLitude"), "volt"),
                 (("VOLTage:OFFSet",), "offs"), (("MOD:STATe",), "mod"), (("MOD:TYPe",), "type"),
                 (("MOD:AM:DEPTh",), "am_depth"), (("MOD:AM:INTernal:FREQuency",), "am_rate"),
                 (("MOD:AM:INTernal:FUNCtion",), "am_func"), (("MOD:FM:DEViation",), "fm_dev"),
                 (("MOD:FM:INTernal:FREQuency",), "fm_rate"), (("MOD:FM:INTernal:FUNCtion",), "fm_func"),
                 (("MOD:PM:DEViation",), "pm_dev"), (("MOD:PM:INTernal:FREQuency",), "pm_rate"),
                 (("MOD:PM:INTernal:FUNCtion",), "pm_func"))
# the keys of each type's parameters
TYPE_KEYS = {"AM": ("am_depth", "am_rate", "am_func"), "FM": ("fm_dev", "fm_rate", "fm_func"),
             "PM": ("pm_dev", "pm_rate", "pm_func")}
# --extra: the carrier's frequency (Hz) with the amplitude word read at each, the amplitude (Vpp) and the offset (V)
FLATNESS_HZ = ("1000", "10000", "100000", "1000000", "5000000", "10000000", "20000000", "30000000", "50000000",
               "70000000", "100000000")
LEVELS_VPP = ("0.01", "0.02", "0.05", "0.1", "0.2", "0.5", "1", "2", "5", "10", "20")
LEVELS_OFFSET = ("-10", "-5", "-1", "1", "5", "10")


def load_check():
    path = os.path.join(HERE, "mho-check.py")
    if not os.path.exists(path):
        sys.exit("mho-modulation.py needs mho-check.py next to it (from the same release); nothing done")
    spec = importlib.util.spec_from_file_location("mho_check", path)
    mc = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mc)
    return mc


def block_regs(n):
    """The addresses read for generator `n` (1 or 2): its block of 64 words, then its output, amplitude and offset
    words (generator 1: 0x40004, 0x2001c, 0x10100; generator 2: 0x50004, 0x20020, 0x10108)."""
    base, extra = (0x23_0000, (0x5_0004, 0x2_0020, 0x1_0108)) if n == 2 else (0x13_0000, (0x4_0004, 0x2_001c, 0x1_0100))
    return [base + 4 * k for k in range(64)] + list(extra)


def alternatives(p, node, values):
    """One command that takes `node` set to a shape, as a tuple of spellings (`values`) to try in order."""
    return tuple(f"{p}:{node} {v}" for v in values)


def volt(p, node, v):
    """The spellings of the amplitude (`node` VOLTage) or the offset command, tried in order."""
    if node == "VOLTage:OFFSet":
        return f"{p}:VOLTage:OFFSet {v}"
    return tuple(f"{p}:{n} {v}" for n in STATE_QUERIES[3][0])


def plan(n, quick=False, extra=False):
    """[(name, [command])] in order for generator `n`; a command is a string, or a tuple of spellings of it tried in
    order (the first the scope takes stays), or `@type N TYPE` (the modulation type, switched and checked, see
    `select_type`). One setting changes at a time. Starts with the carrier (`base`, then `base again`, which sets
    nothing: a word that differs between the two reads is a status word). `extra` adds the carrier's frequency up to
    100 MHz and the amplitude and the offset over their ranges."""
    p = f":SOURce{n}"
    rates = RATES_QUICK if quick else RATES
    mod = lambda on: (f"{p}:MOD:STATe {on}", f"{p}:MOD {on}")
    out = lambda on: (f"{p}:OUTPut {on}", f"{p}:OUTPut:STATe {on}")
    steps = [("base", [out("ON"), alternatives(p, "FUNCtion", CARRIER_NAMES["SIN"]),
                       f"{p}:FREQuency {CARRIER_HZ}", volt(p, "VOLTage", CARRIER_VPP), volt(p, "VOLTage:OFFSet", 0),
                       mod("OFF")]),
             ("base again", [])]
    for t in TYPES:
        param = f"{p}:MOD:{t}:DEPTh" if t == "AM" else f"{p}:MOD:{t}:DEViation"
        values = {"AM": AM_DEPTHS, "FM": FM_DEVS, "PM": PM_DEVS}[t]
        if quick:
            values = tuple(v for v in values if v in {"AM": ("0", "50", "120", "100"), "FM": ("1", "1000", "10000"),
                                                      "PM": ("0", "45", "360", "90")}[t])
        start = {"AM": "100", "FM": "1000", "PM": "90"}[t]
        steps.append((f"{t} on", [f"@type {n} {t}", f"{param} {start}", f"{p}:MOD:{t}:INTernal:FREQuency 100",
                                  alternatives(p, f"MOD:{t}:INTernal:FUNCtion", SHAPE_NAMES["SIN"]), mod("ON")]))
        steps += [(f"{t} {'depth' if t == 'AM' else 'dev'}={v}", [f"{param} {v}"]) for v in values]
        steps += [(f"{t} rate={r}", [f"{p}:MOD:{t}:INTernal:FREQuency {r}"]) for r in rates]
        steps += [(f"{t} shape={s}", [alternatives(p, f"MOD:{t}:INTernal:FUNCtion", SHAPE_NAMES[s])])
                  for s in (SHAPES[:3] if quick else SHAPES)]
        if t == "FM":
            steps += [(f"FM carrier={c}", [f"{p}:FREQuency {c}"]) for c in FM_CARRIERS]
        steps.append((f"{t} off", [mod("OFF")]))
    steps.append(("AM for the carriers", [f"@type {n} AM", f"{p}:MOD:AM:DEPTh 50",
                                           f"{p}:MOD:AM:INTernal:FREQuency 100", mod("ON")]))
    steps += [(f"AM carrier={s}", [alternatives(p, "FUNCtion", CARRIER_NAMES[s])])
              for s in (("SQU", "RAMP", "SIN") if quick else CARRIER_SHAPES)]
    steps += [(f"AM vpp={v}", [volt(p, "VOLTage", v)]) for v in CARRIER_VPPS]
    steps += [("AM offset=0.3", [volt(p, "VOLTage:OFFSet", "0.3")]), ("AM offset=0", [volt(p, "VOLTage:OFFSet", "0")]),
              ("modulation off", [mod("OFF")])]
    if extra:
        steps.append(("levels", [alternatives(p, "FUNCtion", CARRIER_NAMES["SIN"]), f"{p}:FREQuency 1000",
                                 volt(p, "VOLTage", "1"), volt(p, "VOLTage:OFFSet", "0")]))
        steps += [(f"flatness freq={f}", [f"{p}:FREQuency {f}"]) for f in FLATNESS_HZ]
        steps.append(("flatness back", [f"{p}:FREQuency 1000"]))
        steps += [(f"level vpp={v}", [volt(p, "VOLTage", v)]) for v in LEVELS_VPP]
        steps.append(("level vpp=1 again", [volt(p, "VOLTage", "1")]))
        steps += [(f"level offset={o}", [volt(p, "VOLTage:OFFSet", o)]) for o in LEVELS_OFFSET]
        steps.append(("level offset=0", [volt(p, "VOLTage:OFFSet", "0")]))
    seen, unique = set(), []
    for name, commands in steps:
        # a value the setting returns to (the last of each list) is a step of its own
        while name in seen:
            name += " again"
        seen.add(name)
        unique.append((name, commands))
    return unique


def run_command(scpi, cmd):
    """Send `cmd` (a string, or a tuple of spellings): the first the scope takes without an error stays. Returns
    (the command sent last, [the refusals]). `@type N TYPE` is `select_type`."""
    if isinstance(cmd, str) and cmd.startswith("@type "):
        _, n, t = cmd.split()
        return select_type(scpi, int(n), t)
    refused = []
    spellings = cmd if isinstance(cmd, tuple) else (cmd,)
    sent = spellings[0]
    for sent in spellings:
        scpi.write(sent)
        err = scpi.errors()
        if not err:
            return sent, refused
        refused.append(f"{sent}: {'; '.join(err)}")
    return sent, refused


def select_type(scpi, n, t):
    """Switch generator `n`'s modulation to `t` (AM, FM or PM) and check it with `:MOD:TYPe?`. An MHO934 under its
    stock system took `:MOD:TYPe FM` without an error and went on answering AM (issue #1019), so the ways are tried in
    turn until the answer is `t`: the type alone; with the modulation on first; with the modulation switched off and on
    again after it. Returns (what was sent, in order, joined by `; `, [the refusals and the tries that did not
    switch]); the last of them is `type NOT SWITCHED` when no way worked."""
    p = f":SOURce{n}"
    ways = ([f"{p}:MOD:TYPe {t}"], [f"{p}:MOD:STATe ON", f"{p}:MOD:TYPe {t}"],
            [f"{p}:MOD:STATe ON", f"{p}:MOD:TYPe {t}", f"{p}:MOD:STATe OFF", f"{p}:MOD:STATe ON"])
    sent, notes = [], []
    for way in ways:
        for c in way:
            scpi.write(c)
            sent.append(c)
            notes += [f"{c}: {e}" for e in scpi.errors()]
        answer = scpi.query(f"{p}:MOD:TYPe?")
        if answer.upper().startswith(t):
            return "; ".join(sent), notes
        notes.append(f"tried, not switched: {'; '.join(way)}: still answered {answer or 'nothing'}")
    return "; ".join(sent), notes + ["type NOT SWITCHED"]


def state_line(values):
    """`state KEY=VALUE ...` of {key: answer} in the order of STATE_QUERIES; a query the scope does not answer is
    left out."""
    return "state " + " ".join(f"{k}={values[k].replace(' ', '')}" for _, k in STATE_QUERIES if values.get(k))


def changed(before, after, volatile=()):
    """[(address, old, new)] of the words that differ between two reads, in address order, without the `volatile`
    addresses."""
    return [(a, before.get(a), v) for a, v in sorted(after.items())
            if v != before.get(a) and a not in volatile and a in before]


def summary_line(name, diff):
    """One line of the human part: the step and the words it changed."""
    words = ", ".join(f"0x{a:x} 0x{o:08x}->0x{v:08x}" for a, o, v in diff) or "no word changed"
    return f"{name}: {words}"


def setting_lines(name, sent, refused, state, regs):
    """One step of the part for OOS: `setting NAME`, the commands as sent (`scpi`), the refusals (`refused`), the
    state, the words (`fpga`), `endsetting`."""
    out = [f"setting {name.replace(' ', '_')}"] + [f"scpi {c}" for c in sent] + [f"refused {r}" for r in refused]
    out.append(state)
    out += [f"fpga 0x{a:x} 0x{v:08x}" for a, v in sorted(regs.items())]
    return out + ["endsetting"]


def read_regs(adb, addrs):
    """All of `addrs`, in chunks of one shell line each (pcie2dev, one address per call)."""
    regs = {}
    step = MC.SHELL_CHUNK * 4
    for k in range(0, len(addrs), step):
        regs.update(adb.regs(addrs[k:k + step]))
    return regs


def probe(scpi, n):
    """({key: answer}, {key: the node that answered}, [the nodes not answered]) for generator `n`: the first node of
    each entry of STATE_QUERIES the scope answers; the others are left out (and listed), so that none costs a timeout
    at every step."""
    got, nodes, missing = {}, {}, []
    scpi.errors()
    for tries, key in STATE_QUERIES:
        for node in tries:
            v = scpi.query(f":SOURce{n}:{node}?")
            scpi.errors()
            if v:
                got[key], nodes[key] = v, node
                break
        else:
            missing.append(tries[0])
    return got, nodes, missing


def restore_commands(n, keep, nodes):
    """The commands that set generator `n` back to `keep` ({key: answer}, `nodes` {key: node} from `probe`): the
    modulation off, the carrier, each type's parameters (the type switched to first), then the type, the modulation
    and the output as they were."""
    p = f":SOURce{n}"
    cmds = [f"{p}:MOD:STATe OFF"]
    cmds += [f"{p}:{nodes[k]} {keep[k]}" for k in ("func", "freq", "volt", "offs") if k in keep]
    for t in TYPES:
        own = [k for k in TYPE_KEYS[t] if k in keep]
        if own:
            cmds += [f"@type {n} {t}"] + [f"{p}:{nodes[k]} {keep[k]}" for k in own]
    if "type" in keep:
        cmds.append(f"@type {n} {keep['type'][:2].upper()}")
    cmds += [f"{p}:{nodes[k]} {keep[k]}" for k in ("mod", "out") if k in keep]
    return cmds


def record_generator(adb, scpi, n, quick, extra, out, part):
    """Step generator `n` through the plan, then set it back; appends to the human part `out` and the part for OOS."""
    keep, nodes, missing = probe(scpi, n)
    if "type" not in keep:
        out.append(f"generator {n}: :SOURce{n}:MOD:TYPe? is not answered (no generator, or another command name); "
                   "nothing recorded")
        print(out[-1])
        return False
    if missing:
        out.append(f"generator {n}: not answered, left out: {', '.join(missing)}")
    addrs = block_regs(n)
    part += [f"gen {n}", f"keep {state_line(keep)[6:]}"]
    steps = plan(n, quick, extra)
    prev, volatile = None, set()
    try:
        for i, (name, commands) in enumerate(steps):
            print(f"  G{n} {i + 1:3}/{len(steps)} {name}")
            sent, refused = [], []
            for c in commands:
                s, r = run_command(scpi, c)
                sent.append(s)
                refused += r
            time.sleep(0.3)
            state = {k: scpi.query(f":SOURce{n}:{nodes[k]}?") for k in nodes}
            regs = read_regs(adb, addrs)
            if name == "base again" and prev is not None:
                volatile = {a for a, _, _ in changed(prev, regs)}
            diff = changed(prev, regs, volatile) if prev is not None else []
            out.append(f"G{n} " + summary_line(name, diff) + (f"; refused: {'; '.join(refused)}" if refused else ""))
            part += setting_lines(name, sent, refused, state_line(state), regs)
            prev = regs
    finally:
        back = restore_commands(n, keep, nodes)
        refused, differ = [], []
        # a second pass: a parameter written while another type was selected is not always taken (a unit under its
        # stock system kept an AM depth of 50 % after the first pass), the type and the state are right by then
        for _ in range(2):
            refused = []
            for c in back:
                refused += [r for r in run_command(scpi, c)[1] if "tried, not switched" not in r]
            time.sleep(0.5)
            differ = []
            for k in nodes:
                now = scpi.query(f":SOURce{n}:{nodes[k]}?")
                if not MC.same_setting(now, keep[k]):
                    differ.append(f"{k} {now} (was {keep[k]})")
            if not differ:
                break
        ok = not refused and not differ
        out.append(f"generator {n} set back: " + ("all as before" if ok else "; ".join(refused + differ)
                                                   + " - please set these back by hand"))
        print(out[-1])
    out.append(f"volatile words (read differently twice, left out above): "
               + (", ".join(f"0x{a:x}" for a in sorted(volatile)) or "none"))
    part.append(f"volatile {' '.join(f'0x{a:x}' for a in sorted(volatile))}".rstrip())
    return True


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("host")
    ap.add_argument("--adb-port", type=int, default=55555)
    ap.add_argument("--scpi-port", type=int, default=5555)
    ap.add_argument("--gen", choices=("1", "2", "both"), default="both")
    ap.add_argument("--yes", action="store_true")
    ap.add_argument("--quick", action="store_true", help="fewer values (about 2 minutes per generator)")
    ap.add_argument("--extra", action="store_true",
                    help="also the carrier's frequency up to 100 MHz and the amplitude and offset over their ranges "
                    "(about 2 minutes more per generator)")
    ap.add_argument("--dry-run", action="store_true", help="only print the steps")
    a = ap.parse_args()
    gens = (1, 2) if a.gen == "both" else (int(a.gen),)
    if a.dry_run:
        for n in gens:
            for name, commands in plan(n, a.quick, a.extra):
                print(f"G{n} {name}: " + "; ".join(c[0] + " ..." if isinstance(c, tuple) else c for c in commands))
        return
    adb = MC.Adb(f"{a.host}:{a.adb_port}")
    adb.connect()
    if "sparrow3_" not in adb.sh("ls /rigol/FPGA"):
        sys.exit("this is not an MHO900 under its stock system. Under OOS? Power the scope off and on: OOS starts "
                 "once after an install, the next start is the stock system. Nothing done")
    if not adb.is_root():
        sys.exit("mho-modulation.py needs adb root; nothing done")
    if "pcie2dev" not in adb.sh(f"ls {MC.PCIE2DEV}"):
        sys.exit(f"{MC.PCIE2DEV} is missing; nothing done")
    if not a.yes:
        ans = input("mho-modulation.py steps the stock system's generator through its modulation settings over SCPI "
                    "and reads the generator's FPGA words (reading only), then sets the generator back "
                    f"(about {len(gens) * ((2 if a.quick else 4) + (2 if a.extra else 0))} minutes). Go on? [y/N] ")
        if ans.strip().lower() not in ("y", "yes", "j", "ja"):
            sys.exit("declined; nothing done")
    scpi = MC.Scpi(a.host, a.scpi_port)
    idn = MC.idn_without_serial(scpi.query("*IDN?"))
    model = (idn.split(",")[1].strip() if idn.count(",") >= 3 else "MHO900").replace(" ", "")
    code = adb.sh("cat /sys/class/hdcode/hdcode_dev/hdcode_value").strip()
    now = f"{datetime.datetime.now():%Y-%m-%d %H:%M}"
    out = [f"mho-modulation (OOS tools/mho-modulation.py, mho-check {MC.VERSION}), {now}", f"instrument: {idn}",
           f"hardware code: {code}"]
    part = [MODULATION_MARK, "format 1", f"model {model}", f"hwcode {code}"]
    t_start = time.time()
    done = [record_generator(adb, scpi, n, a.quick, a.extra, out, part) for n in gens]
    out.append(f"took {time.time() - t_start:.0f} s")
    if not any(done):
        sys.exit("\n".join(out))
    out += ["", "The part below is for OOS (copy the file to the scope as /oos/mho-modulation.txt); please leave it as "
            "it is.", *part, "end"]
    fname = f"mho-modulation-{model}-{datetime.datetime.now():%Y%m%d-%H%M%S}.txt"
    with open(fname, "w") as f:
        f.write("\n".join(out) + "\n")
    print(f"written: {fname} - please attach it to the GitHub issue")


MC = load_check()

if __name__ == "__main__":
    main()
