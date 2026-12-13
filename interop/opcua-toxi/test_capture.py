"""Offline checks for tshark field rows. Run with python3 -B test_capture.py."""

import io
import runpy
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from struct import pack
from unittest.mock import patch

from check_capture import CUT, MAIN, OBSERVER, check

PEER = 14840


def chunk(header, length=32):
    # Synthetic framing only. The opaque bodies are not service payloads.
    return pack("<4sI", header, length) + bytes(length - 8)


REQUEST = chunk(b"HELF") + chunk(b"OPNF") + chunk(b"MSGF")
REPLY = chunk(b"ACKF", 28) + chunk(b"OPNF") + chunk(b"MSGF")
LARGE = chunk(b"MSGC", 8192) + chunk(b"MSGF", 8000)


def row(stream, src, dst, data, seq=1):
    return f"{stream}\t{src}\t{dst}\t{seq}\t{len(data)}\t{data.hex()}\n"


def capture():
    rows = []
    for stream, port in enumerate((MAIN, OBSERVER, PEER)):
        rows.append(row(stream, 40000, port, REQUEST))
        rows.append(row(stream, port, 40000, REPLY))
    # Both the header and the body are split. A retransmission overlaps the
    # first segment and the last two segments arrive in reverse order.
    rows += [
        row(0, MAIN, 40000, LARGE[:3], len(REPLY) + 1),
        row(0, MAIN, 40000, LARGE[12:], len(REPLY) + 13),
        row(0, MAIN, 40000, LARGE[1:12], len(REPLY) + 2),
        row(0, MAIN, 40000, LARGE, len(REPLY) + len(LARGE) + 1),
        row(2, PEER, 40000, LARGE * 3, len(REPLY) + 1),
        row(3, 40001, MAIN, REQUEST),
        row(3, MAIN, 40001, REPLY + LARGE[:CUT]),
        row(3, MAIN, 40001, b"", len(REPLY) + CUT + 1),
    ]
    return rows


class CaptureTests(unittest.TestCase):
    def verify(self, rows):
        with redirect_stdout(io.StringIO()) as output:
            check(rows, PEER)
        return output.getvalue()

    def test_all_six_directions_and_one_expected_cut(self):
        # Readiness probes can stop after HEL/ACK.
        report = self.verify(capture() + [
            row(4, 40002, MAIN, chunk(b"HELF")),
            row(4, MAIN, 40002, chunk(b"ACKF", 28)),
        ])
        self.assertEqual(report.count("TCP "), 6)
        self.assertIn("Complete main multi-chunk replies: 2", report)
        self.assertIn("8500 bytes matching a complete peer reply", report)

    def test_missing_evidence_fails(self):
        with self.assertRaisesRegex(ValueError, "missing bidirectional"):
            self.verify([])
        for port in (MAIN, OBSERVER, PEER):
            with self.assertRaisesRegex(ValueError, f"exchange on port {port}"):
                self.verify([r for r in capture() if f"\t{port}\t" not in r])
        for direction in (2, 3):  # Observer request or response missing.
            rows = capture()
            del rows[direction]
            with self.assertRaisesRegex(ValueError, "missing bidirectional"):
                self.verify(rows)
        with self.assertRaisesRegex(ValueError, "missing downstream cut"):
            self.verify(capture()[:-3])
        rows = capture()
        rows[10] = row(2, PEER, 40000, LARGE * 2, len(REPLY) + 1)
        with self.assertRaisesRegex(ValueError, "missing downstream cut"):
            self.verify(rows)
        rows = capture()
        del rows[9]
        with self.assertRaisesRegex(ValueError, "missing or changed complete multi-chunk"):
            self.verify(rows)
        rows = capture()
        rows[9] = row(0, MAIN, 40000, LARGE[:-1] + b"x", len(REPLY) + len(LARGE) + 1)
        with self.assertRaisesRegex(ValueError, "missing or changed complete multi-chunk"):
            self.verify(rows)

    def test_bad_headers_even_after_valid_chunks_fail(self):
        for bad in (
            b"HE", chunk(b"TLSF"), chunk(b"MSGX"), chunk(b"MSGF", 8),
            chunk(b"MSGC"), chunk(b"ACKF", 28), chunk(b"MSGF")[:-1],
            chunk(b"MSGC") + chunk(b"CLOF"), chunk(b"ERRF") + chunk(b"MSGF"),
        ):
            with self.subTest(header=bad[:8]), self.assertRaises(ValueError):
                self.verify(capture() + [row(4, OBSERVER, 40002, REPLY + bad)])
        for data in (REQUEST, chunk(b"ACKF", 28) + chunk(b"MSGF")):
            with self.assertRaises(ValueError):
                self.verify(capture() + [row(4, OBSERVER, 40002, data)])

    def test_cuts_are_limited_to_the_exact_downstream_prefix(self):
        # The first hosted capture stopped after 9,152 bytes of the sliced
        # response, despite the client completing the read. Keep rejecting it.
        with self.assertRaisesRegex(ValueError, "got 960 of 8000 bytes"):
            self.verify(capture() + [row(4, MAIN, 40002, REPLY + LARGE[:9152])])
        for port, tail in (
            (OBSERVER, LARGE[:CUT]), (PEER, LARGE[:CUT]),
            (MAIN, LARGE[: CUT - 1]), (MAIN, LARGE[: CUT - 1] + b"x"),
        ):
            rows = capture()
            rows[-2] = row(3, port, 40001, REPLY + tail)
            with self.assertRaises(ValueError):
                self.verify(rows)
        with self.assertRaisesRegex(ValueError, "only one"):
            self.verify(capture() + [row(4, MAIN, 40002, REPLY + LARGE[:CUT])])

    def test_tcp_integrity_and_port_filter(self):
        for packet in (
            row(0, 40000, MAIN, b"x"), row(4, MAIN, 40002, REPLY, 2),
            row(4, 40002, 8474, b"HTTP"), row(4, 8474, MAIN, REQUEST),
            row(4, 40002, MAIN, REQUEST)[:-3] + "\n",
        ):
            with self.assertRaises(ValueError):
                self.verify(capture() + [packet])

    def test_cli_fails_on_empty_input(self):
        script = str(Path(__file__).with_name("check_capture.py"))
        with patch.object(sys, "argv", [script, str(PEER)]), redirect_stdout(io.StringIO()):
            with patch.object(sys, "stdin", io.StringIO("".join(capture()))):
                runpy.run_path(script, run_name="__main__")
            with patch.object(sys, "stdin", io.StringIO()), self.assertRaisesRegex(
                SystemExit, "capture check failed"
            ):
                runpy.run_path(script, run_name="__main__")


if __name__ == "__main__":
    unittest.main()
