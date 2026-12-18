#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Framing regression tests of the SCPI transport (tools/oosclient.py), the report of scpi_validate.py and its counter
step per model; no network or running application."""
import contextlib
import io
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from oosclient import Link, LinkError, NoBlock  # noqa: E402
from scpi_validate import NO_COUNTER, Results, counter_setup, has_counter  # noqa: E402


class Socket:
    def sendall(self, data):
        pass

    def settimeout(self, t):
        pass


class Fragmented(io.BytesIO):
    def read(self, count=-1):
        return super().read(min(count, 2) if count >= 0 else count)


class FramingTests(unittest.TestCase):
    def client(self, data, stream=io.BytesIO):
        client = Link.__new__(Link)
        client.sock, client.stream, client.timeout = Socket(), stream(data), 5
        return client

    def test_empty_reply_does_not_consume_next_line(self):
        client = self.client(b"\n42\n")
        self.assertEqual(client.query(":MEAS:STRIP?"), "")
        self.assertEqual(client.query(":WAV:POINTS?"), "42")

    def test_binary_payload_newline_and_short_reads_preserve_next_reply(self):
        client = self.client(b"#14a\nb\x00\n0\n", Fragmented)
        self.assertEqual(client.query_bytes(":WAV:DATA?"), b"#14a\nb\x00")
        self.assertEqual(client.query(":COUN:ENAB?"), "0")

    def test_block_gives_the_payload_and_a_line_is_no_block(self):
        client = self.client(b"#212hello\nworld!\n-1\n", Fragmented)
        self.assertEqual(client.block(":DISP:DATA?"), b"hello\nworld!")
        with self.assertRaises(NoBlock):
            client.block(":DISP:DATA?")

    def test_a_line_that_starts_with_a_hash_is_a_line(self):
        client = self.client(b"#ffffff\n#\n1\n")
        self.assertEqual(client.query(":DISP:COL?"), "#ffffff")
        self.assertEqual(client.query(":X?"), "#")
        self.assertEqual(client.query(":Y?"), "1")

    def test_binary_assertions_can_be_written_to_the_json_report(self):
        result = Results()
        result.equal("PNG signature", b"\x89PNG", b"\x89PNG")
        self.assertEqual(json.loads(json.dumps(result.checks))[0]["actual"], {"hex": "89504e47"})

    def test_rejects_invalid_oversized_and_truncated_blocks(self):
        for payload in [b"#0", b"#1x", b"#14abc", b"#90067108865", b"#11x!", b""]:
            with self.subTest(payload=payload), self.assertRaises(LinkError):
                self.client(payload, Fragmented).query_bytes(":WAV:DATA?")


class Scope:
    """A server that answers the counter step as a model with or without a counter does (scpi/counter.rs)."""

    def __init__(self, model, refusals=1):
        self.idn = f"OOS,{model},0,oos-ui"
        self.counter = not model.startswith("MHO")
        self.refusals, self.queue, self.settings = refusals, [], {}

    def refuse(self):
        error = f"{NO_COUNTER} on the {self.idn.split(',')[1]}"
        self.queue.extend([error] * self.refusals)
        return error

    def write(self, command):
        if not self.counter:
            self.refuse()
            return
        node, value = command.split()
        self.settings[node] = {"ON": "1", "PERiod": "PER"}.get(value, value)

    def query(self, command):
        if command == ":SYSTem:ERRor?":
            return self.queue.pop(0) if self.queue else '0,"No error"'
        if not self.counter:
            return ";".join(self.refuse() for _ in command.split(";"))
        return ";".join(self.settings[c.rstrip("?")] for c in command.split(";"))


class CounterStepTests(unittest.TestCase):
    def run_step(self, scope):
        result = Results()
        with contextlib.redirect_stdout(io.StringIO()):
            counter_setup(scope, result)
        return {check["name"]: check["passed"] for check in result.checks}

    def test_the_model_tells_whether_it_has_a_counter(self):
        self.assertTrue(has_counter("OOS,DHO924S,0,oos-ui 0.3.0"))
        self.assertFalse(has_counter("OOS,MHO954,0,oos-ui 0.3.0"))
        self.assertFalse(has_counter("OOS,mho984,0,oos-ui"))

    # Break it catches: a DHO800/DHO900 whose counter is refused or loses a setting passing the step
    def test_a_model_with_a_counter_sets_it_up(self):
        self.assertEqual(self.run_step(Scope("DHO924S")), {"counter setup": True})

    # Break it catches: on the MHO900, a refusal queued more than once (or not at all) left for the final queue check,
    # or the counter accepted where the board has none
    def test_a_model_without_a_counter_refuses_one_query_once_and_leaves_the_queue_clean(self):
        scope = Scope("MHO954")
        self.assertEqual(self.run_step(scope), {"counter setup": True, "counter refusal queued once": True})
        self.assertEqual(scope.queue, [])
        self.assertEqual(self.run_step(Scope("MHO954", refusals=2))["counter refusal queued once"], False)
        self.assertEqual(self.run_step(Scope("MHO954", refusals=0))["counter refusal queued once"], False)
        accepting = Scope("MHO954")
        accepting.counter = True
        accepting.settings = {":COUNter:ENABle": "1"}
        self.assertEqual(self.run_step(accepting), {"counter setup": False, "counter refusal queued once": False})


if __name__ == "__main__":
    unittest.main()
