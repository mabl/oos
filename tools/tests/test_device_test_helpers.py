# SPDX-License-Identifier: GPL-2.0-or-later

"""Offline tests of the signal helpers of tools/device-test.py. No sockets or hardware."""
import importlib.util
import math
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("oos_device_test_helpers", ROOT / "tools/device-test.py")
device_test = importlib.util.module_from_spec(spec)
spec.loader.exec_module(device_test)


def sine(n=200_000, mid=128, amp=100, period=1000):
    return bytearray(round(mid + amp * math.sin(2 * math.pi * k / period)) for k in range(n))


class Quantile(unittest.TestCase):
    def test_noise_peaks_do_not_move_the_levels_of_a_sine(self):
        b = sine()
        for k in range(0, len(b), 5000):
            b[k] = 255 if k % 10000 else 0
        self.assertEqual((min(b), max(b)), (0, 255))
        lo, hi = device_test.quantile(b, 0.001), device_test.quantile(b, 0.999)
        self.assertEqual((lo, hi), (28, 228))

    def test_the_ends_are_the_lowest_and_highest_values(self):
        b = bytes([3, 7, 7, 9, 200])
        self.assertEqual(device_test.quantile(b, 0.0), 3)
        self.assertEqual(device_test.quantile(b, 1.0), 200)
        self.assertEqual(device_test.quantile(b, 0.999), 200)

    def test_the_value_below_which_the_fraction_lies(self):
        b = bytes(range(100))
        self.assertEqual(device_test.quantile(b, 0.5), 50)
        self.assertEqual(device_test.quantile(b, 0.25), 25)


class GeneratorOfTheModel(unittest.TestCase):
    """Only a model with a generator gets the generator's commands: a DHO804 answers them with -241, which fails
    every test on the error check."""

    def tearDown(self):
        device_test.use_profile("dho")

    def generator(self, model):
        device_test.use_profile("dho", f"RIGOL TECHNOLOGIES,{model},X,00.01.00")
        return device_test.PROFILE["generator"]

    def test_a_model_whose_name_ends_in_s_has_one(self):
        for model in ("DHO914S", "DHO924S"):
            self.assertTrue(self.generator(model), model)

    def test_the_other_models_have_none(self):
        for model in ("DHO802", "DHO804", "DHO812", "DHO814", "DHO914", "DHO924"):
            self.assertFalse(self.generator(model), model)

    def test_without_an_answer_the_first_model_of_the_family_stands_for_it(self):
        device_test.use_profile("dho")
        self.assertTrue(device_test.PROFILE["generator"])

    # Break it catches: an MHO900 run with the DHO800/DHO900's facts (its models, its 1.25 GSa/s) or with a generator
    # OOS does not drive there; another model taken for an MHO900
    def test_the_family_follows_the_model_of_the_identity(self):
        for model, family in (("MHO954", "mho"), ("MHO98", "mho"), ("MHO900", "mho"), ("DHO924S", "dho"), ("X1", "dho")):
            self.assertEqual(device_test.family_of(f"OOS,{model},0,oos-ui"), family, model)
        for model in ("MHO934", "MHO954", "MHO984", "MHO98"):
            device_test.use_profile("mho", f"OOS,{model},0,oos-ui")
            self.assertFalse(device_test.PROFILE["generator"], model)
            self.assertEqual(device_test.PROFILE["max_rate"], 4e9)
        device_test.use_profile("mho")
        self.assertFalse(device_test.PROFILE["generator"])

    def test_the_rule_of_the_family_stays_unchanged(self):
        rule = device_test.profile("dho")["generator"]
        self.assertIsInstance(rule, str)
        for model in ("DHO804", "DHO924S"):
            self.generator(model)
            self.assertEqual(device_test.profile("dho")["generator"], rule)


class GeneratorOfTheUnit(unittest.TestCase):
    """A DHO924S may have its generator left out (`afg = no`): the unit's answer to `:SOURce` decides, not the name."""

    class Link:
        """The scope's side: `:SYST:ERR?` gives what the commands before it queued, then 0."""

        def __init__(self, fitted):
            self.fitted, self.queue, self.sent = fitted, [], []

        def send(self, cmd):
            self.sent.append(cmd)
            if cmd.startswith(":SOUR") and not self.fitted:
                self.queue.append('-241,"Hardware missing" no generator on the DHO924S')

        def text_reply(self, timeout):
            return self.queue.pop(0) if self.queue else '0,"No error"'

    def scope(self, fitted):
        s = object.__new__(device_test.Scope)
        s.s = self.Link(fitted)
        return s

    def test_a_fitted_generator_is_found_and_left_off(self):
        s = self.scope(True)
        self.assertTrue(s.has_generator())
        self.assertIn(":SOUR:OUTP OFF", s.s.sent)

    def test_a_missing_one_is_found_and_leaves_no_error_behind(self):
        s = self.scope(False)
        self.assertFalse(s.has_generator())
        self.assertEqual(s.errors(), [])


if __name__ == "__main__":
    unittest.main()
