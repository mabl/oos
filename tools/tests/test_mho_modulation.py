# SPDX-License-Identifier: GPL-2.0-or-later

"""Offline tests of tools/mho-modulation.py: the steps it takes, what it reads and the part it writes for OOS. No adb,
no scope."""
import importlib.util
from pathlib import Path
from unittest import mock
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("oos_mho_modulation", ROOT / "tools/mho-modulation.py")
mm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mm)


class FakeScpi:
    """Takes only the spellings in `known`; every other command leaves an error."""

    def __init__(self, known):
        self.known, self.sent, self.pending = known, [], []

    def write(self, cmd):
        self.sent.append(cmd)
        self.pending = [] if cmd in self.known else ['-113,"Undefined header"']

    def errors(self):
        out, self.pending = self.pending, []
        return out


class FakeAdb:
    """A generator whose type word follows the last :MOD:TYPe the fake scope took."""

    def __init__(self):
        self.reads = []

    def regs(self, addrs):
        self.reads.append(list(addrs))
        return {a: 0 for a in addrs}


class Recording(unittest.TestCase):
    def test_a_recording_reads_after_every_step_and_sets_the_generator_back(self):
        class Scope(FakeScpi):
            def query(self, cmd):
                self.sent.append(cmd)
                return "AM" if cmd.endswith("MOD:TYPe?") else "1"

        scope, adb, out, part = Scope(set()), FakeAdb(), [], []
        scope.known = None
        scope.write = lambda cmd: scope.sent.append(cmd)
        with mock.patch.object(mm.time, "sleep"):
            self.assertTrue(mm.record_generator(adb, scope, 1, True, False, out, part))
        steps = mm.plan(1, quick=True)
        # the words of each step are read in chunks of one shell line each, in order
        self.assertEqual(sum(adb.reads, []), mm.block_regs(1) * len(steps))
        self.assertTrue(all(len(r) <= mm.MC.SHELL_CHUNK * 4 for r in adb.reads))
        self.assertEqual(part.count("endsetting"), len(steps))
        self.assertEqual(part[0], "gen 1")
        writes = [c for c in scope.sent if not c.endswith("?")]
        self.assertEqual(writes[-2:], [":SOURce1:MOD:STATe 1", ":SOURce1:OUTPut 1"])
        self.assertIn(":SOURce1:MOD:TYPe AM", writes[-6:])
        self.assertTrue(any("set back" in line for line in out))

    def test_a_scope_without_the_command_records_nothing(self):
        class Silent(FakeScpi):
            def query(self, cmd):
                return ""

        adb, out, part = FakeAdb(), [], []
        self.assertFalse(mm.record_generator(adb, Silent(set()), 2, True, False, out, part))
        self.assertEqual((adb.reads, part), ([], []))
        self.assertIn("nothing recorded", out[0])


class TypeScope(FakeScpi):
    """A scope that takes `:MOD:TYPe` only while the modulation is on, without an error, as the MHO934 did."""

    def __init__(self, needs_on=True, never=False):
        super().__init__(None)
        self.on, self.type, self.needs_on, self.never = False, "AM", needs_on, never

    def write(self, cmd):
        self.sent.append(cmd)
        if cmd.endswith("MOD:STATe ON"):
            self.on = True
        elif cmd.endswith("MOD:STATe OFF"):
            self.on = False
        elif ":MOD:TYPe " in cmd and (self.on or not self.needs_on) and not self.never:
            self.type = cmd.split()[-1]

    def query(self, cmd):
        return self.type


class TypeSelection(unittest.TestCase):
    def test_the_type_is_tried_with_the_modulation_on_when_the_plain_command_does_not_switch(self):
        scope = TypeScope()
        sent, notes = mm.select_type(scope, 1, "FM")
        self.assertEqual(scope.type, "FM")
        self.assertEqual(sent, ":SOURce1:MOD:TYPe FM; :SOURce1:MOD:STATe ON; :SOURce1:MOD:TYPe FM")
        self.assertEqual(len(notes), 1)
        self.assertIn("still answered AM", notes[0])

    def test_the_plain_command_is_enough_when_it_switches(self):
        sent, notes = mm.select_type(TypeScope(needs_on=False), 2, "PM")
        self.assertEqual((sent, notes), (":SOURce2:MOD:TYPe PM", []))

    def test_a_type_that_never_switches_is_said_so(self):
        sent, notes = mm.select_type(TypeScope(never=True), 1, "PM")
        self.assertEqual(notes[-1], "type NOT SWITCHED")
        self.assertEqual(mm.run_command(TypeScope(never=True), "@type 1 PM")[1][-1], "type NOT SWITCHED")


class Reads(unittest.TestCase):
    def test_only_the_generators_block_and_its_three_words_are_read(self):
        for n, base, extra in ((1, 0x130000, (0x40004, 0x2001c, 0x10100)), (2, 0x230000, (0x50004, 0x20020, 0x10108))):
            regs = mm.block_regs(n)
            self.assertEqual(regs[:64], [base + 4 * k for k in range(64)])
            self.assertEqual(regs[64:], list(extra))
            self.assertTrue(all(a % 4 == 0 and 0 <= a < 1 << 24 for a in regs))
        self.assertTrue(set(mm.block_regs(1)).isdisjoint(mm.block_regs(2)))

    def test_every_read_is_a_single_address(self):
        # the same command line as mho-check.py's: pcie2dev writes when it gets two arguments
        self.assertEqual(mm.MC.remote_read_command(mm.block_regs(1)[:2]).count("pcie2dev"), 1)


class Steps(unittest.TestCase):
    def test_the_plan_starts_with_the_carrier_read_twice_and_ends_with_the_modulation_off(self):
        steps = mm.plan(1)
        self.assertEqual([n for n, _ in steps[:2]], ["base", "base again"])
        self.assertEqual(steps[1][1], [])
        self.assertEqual(steps[-1][0], "modulation off")
        names = [n for n, _ in steps]
        self.assertEqual(len(names), len(set(names)))
        self.assertLess(len(mm.plan(1, quick=True)), len(steps))
        extra = mm.plan(1, extra=True)
        self.assertEqual(extra[:len(steps)], steps)
        self.assertIn("level offset=-10", [n for n, _ in extra])
        self.assertIn("flatness freq=100000000", [n for n, _ in extra])
        self.assertEqual(len([n for n, _ in extra]), len({n for n, _ in extra}))

    def test_each_type_is_switched_on_before_its_own_settings_and_one_setting_changes_per_step(self):
        steps = mm.plan(2)
        for t, node in (("AM", "DEPTh"), ("FM", "DEViation"), ("PM", "DEViation")):
            names = [n for n, _ in steps]
            on = names.index(f"{t} on")
            self.assertEqual(steps[on][1][0], f"@type 2 {t}")
            later = [c for n, cs in steps[on + 1:names.index(f"{t} off")] for c in cs]
            self.assertTrue(all(len(cs) == 1 for n, cs in steps[on + 1:names.index(f"{t} off")]))
            self.assertIn(f":SOURce2:MOD:{t}:{node} 0" if t != "FM" else ":SOURce2:MOD:FM:DEViation 1", later)
            # every spelling of a command names generator 2
            for c in later:
                for s in c if isinstance(c, tuple) else (c,):
                    self.assertTrue(s.startswith(":SOURce2:"), s)

    def test_the_ranges_reach_the_ends_of_the_menus(self):
        flat = [s for _, cs in mm.plan(1) for c in cs for s in (c if isinstance(c, tuple) else (c,))]
        for want in (":SOURce1:MOD:AM:DEPTh 120", ":SOURce1:MOD:PM:DEViation 360", ":SOURce1:MOD:FM:DEViation 10000",
                     ":SOURce1:MOD:AM:INTernal:FREQuency 0.002", ":SOURce1:MOD:PM:INTernal:FREQuency 1000000",
                     ":SOURce1:FREQuency 1000000", ":SOURce1:VOLTage 2", ":SOURce1:VOLTage:OFFSet 0.3"):
            self.assertIn(want, flat)

    def test_a_refused_spelling_is_followed_by_the_next(self):
        scpi = FakeScpi({":SOURce1:MOD:AM:INTernal:FUNCtion SQU"})
        sent, refused = mm.run_command(scpi, mm.alternatives(":SOURce1", "MOD:AM:INTernal:FUNCtion", ("SQUare", "SQU")))
        self.assertEqual(sent, ":SOURce1:MOD:AM:INTernal:FUNCtion SQU")
        self.assertEqual(len(refused), 1)
        self.assertIn("SQUare", refused[0])
        sent, refused = mm.run_command(FakeScpi(set()), ":SOURce1:MOD:STATe ON")
        self.assertEqual((sent, len(refused)), (":SOURce1:MOD:STATe ON", 1))


class Part(unittest.TestCase):
    def test_a_step_of_the_part_for_oos(self):
        state = mm.state_line({"out": "1", "func": "SIN", "mod": "1", "type": "AM", "am_depth": "100"})
        self.assertEqual(state, "state out=1 func=SIN mod=1 type=AM am_depth=100")
        lines = mm.setting_lines("AM depth=100", [":SOURce1:MOD:AM:DEPTh 100"], ['x: -113'], state, {0x130070: 9})
        self.assertEqual(lines, ["setting AM_depth=100", "scpi :SOURce1:MOD:AM:DEPTh 100", "refused x: -113", state,
                                 "fpga 0x130070 0x00000009", "endsetting"])

    def test_the_summary_names_the_changed_words_and_leaves_the_status_words_out(self):
        before = {0x130070: 0, 0x13000c: 0, 0x1300a8: 5}
        after = {0x130070: 9, 0x13000c: 0xd6bf94d5, 0x1300a8: 6}
        diff = mm.changed(before, after, volatile={0x1300a8})
        self.assertEqual(diff, [(0x13000c, 0, 0xd6bf94d5), (0x130070, 0, 9)])
        self.assertEqual(mm.summary_line("AM on", diff),
                         "AM on: 0x13000c 0x00000000->0xd6bf94d5, 0x130070 0x00000000->0x00000009")
        self.assertEqual(mm.summary_line("x", []), "x: no word changed")

    def test_the_generator_is_set_back_type_by_type_and_the_output_last(self):
        keep = {"func": "SIN", "freq": "1.0E3", "volt": "2.0E0", "offs": "0", "mod": "0", "type": "FM", "out": "1",
                "am_depth": "50", "fm_dev": "100"}
        nodes = {"func": "FUNCtion", "freq": "FREQuency", "volt": "VOLTage:AMPLitude", "offs": "VOLTage:OFFSet",
                 "mod": "MOD:STATe", "type": "MOD:TYPe", "out": "OUTPut", "am_depth": "MOD:AM:DEPTh",
                 "fm_dev": "MOD:FM:DEViation"}
        cmds = mm.restore_commands(1, keep, nodes)
        self.assertEqual(cmds[0], ":SOURce1:MOD:STATe OFF")
        self.assertIn(":SOURce1:VOLTage:AMPLitude 2.0E0", cmds)
        self.assertLess(cmds.index("@type 1 AM"), cmds.index(":SOURce1:MOD:AM:DEPTh 50"))
        self.assertLess(cmds.index(":SOURce1:MOD:AM:DEPTh 50"), cmds.index("@type 1 FM"))
        self.assertNotIn("@type 1 PM", cmds)
        self.assertEqual(cmds[-3:], ["@type 1 FM", ":SOURce1:MOD:STATe 0", ":SOURce1:OUTPut 1"])


if __name__ == "__main__":
    unittest.main()
