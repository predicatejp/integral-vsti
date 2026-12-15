#!/usr/bin/env python3
# Copyright (C) 2026 Yusuke Oda
# SPDX-License-Identifier: AGPL-3.0-only
"""Regression tests for randomized blocks, pairing and statistical reporting."""

from contextlib import redirect_stderr, redirect_stdout
import io
import math
from pathlib import Path
import random
import runpy
import struct
import tempfile
import unittest
from unittest.mock import patch

runner = runpy.run_path(str(Path(__file__).resolve().parent.parent / "scripts/bench-standard.py"))


def blocks():
    result = []
    for i in range(10):
        runs = []
        for case in ["first", "second"]:
            before = 100 + 20 * i
            for side, value in [("before", before), ("after", before + i + 1)]:
                runs.append(dict(case=case, side=side, measurement_ns=value * 10**6,
                                 fingerprint="1234", peak=1, rms=0.5))
        random.Random(i).shuffle(runs)
        result.append(dict(number=i + 1, runs=runs))
    return result


class PairedTests(unittest.TestCase):
    def test_pairing_is_by_block_and_case_not_execution_order(self):
        result = runner["analyze"](blocks(), ["first", "second"], 4)
        for row in result.values():
            self.assertEqual(row["blocks"], 10)
            self.assertEqual(row["df"], 9)
            self.assertEqual(row["differences_mnrt"], [i / 4 for i in range(1, 11)])
            self.assertAlmostEqual(row["difference"]["mean"], 5.5 / 4)
            self.assertAlmostEqual(row["difference"]["sd"], math.sqrt(55 / 6) / 4)
            self.assertAlmostEqual(row["t"], math.sqrt(33), places=12)
            self.assertLess(row["p_holm"], 0.05)
            self.assertAlmostEqual(row["ci95"][0], (5.5 - 2.262157163 * math.sqrt(55 / 60)) / 4)
            self.assertEqual(row["status"], "slower")

    def test_sign_and_nondetection(self):
        before = [100.0] * 10
        symmetric = [100 + i - 4.5 for i in range(10)]
        null = runner["paired_statistics"](before, symmetric, 4000)
        self.assertEqual(null["t"], 0)
        self.assertEqual(null["p"], 1)
        self.assertLess(null["ci95"][0], 0)
        self.assertGreater(null["ci95"][1], 0)
        slower = runner["paired_statistics"](before, list(range(101, 111)), 4000)
        faster = runner["paired_statistics"](list(range(101, 111)), before, 4000)
        self.assertEqual(slower["p"], faster["p"])
        self.assertEqual(slower["t"], -faster["t"])

    def test_degenerate_differences_do_not_claim_equivalence(self):
        before = list(range(100, 110))
        for after in [before, list(range(101, 111))]:
            row = runner["paired_statistics"](before, after, 4 * 10**9)
            self.assertIsNone(row["t"])
            self.assertIsNone(row["p"])
            self.assertIsNone(row["ci95"])

    def test_holm_correction_and_undefined_family_member(self):
        self.assertEqual(runner["holm"]([0.04, 0.01, 0.03]), [0.06, 0.03, 0.06])
        self.assertEqual(runner["holm"]([None, 0.01, 0.04]), [None, 0.03, 0.08])
        # 未補正なら有意でも、比較族を考慮して有意と判定しない例。
        self.assertGreater(runner["holm"]([0.03, 0.04])[0], 0.05)

    def test_rejects_missing_duplicate_and_nonfinite_pairs(self):
        for data in [blocks()[:-1], blocks()]:
            if len(data) == 10:
                data[0]["runs"][0] = data[0]["runs"][1]
            with self.assertRaises(ValueError):
                runner["analyze"](data, ["first", "second"], 4)
        with self.assertRaises(ValueError):
            runner["paired_statistics"]([100.0] * 10, [float("nan")] * 10, 4000)

    def test_mnrt_uses_elapsed_time_and_stereo_frames(self):
        for rate, seconds in [(44100, 4), (48000, 4), (96000, 7)]:
            data = blocks()
            run = data[0]["runs"][0]
            run["measurement_ns"] = 100 * rate * seconds
            runner["analyze"](data, ["first", "second"], seconds)
            self.assertEqual(run["mnrt"], 100 * rate / 10**6)

    def test_nrt_limit_applies_to_each_run_on_either_side(self):
        for side in runner["SIDES"]:
            for over in (0, 1):
                data = blocks()
                run = next(r for r in data[0]["runs"] if r["case"] == "first" and r["side"] == side)
                run["measurement_ns"] = 4 * 10**9 + over
                row = runner["analyze"](data, ["first", "second"], 4)["first"]
                self.assertLess(row[side]["mean"], 1000)
                self.assertEqual(row[side]["max"], 1000 + over / 4_000_000)
                self.assertEqual(row["status"], "not_detected")
                self.assertEqual(row["nrt_pass"], over == 0)
                row.update(relative_rms_error=0, audio_pass=True)
                with redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(runner["report"]({"first": row}), over)
                self.assertIn("1000 mNRT", output.getvalue())

    def test_shuffle_replay_coverage_and_cooldown(self):
        def execute(seed):
            now = [0]
            def sleep(seconds):
                now[0] += int(seconds * 1e9)
            def measure(side, name):
                now[0] += 3 * 10**9
                return dict(ns=100, burn_in_ns=3 * 10**9, fingerprint="1234", peak=1, rms=0.5)
            with redirect_stderr(io.StringIO()):
                return runner["run_blocks"](["first", "second"], measure, 10, 5, seed,
                                             clock=lambda: now[0], sleep=sleep)
        first, replay, other = execute(42), execute(42), execute(43)
        self.assertEqual(first, replay)
        self.assertNotEqual(first, other)
        for a, b in zip(first, first[1:]):
            self.assertEqual(b["started_ns"] - a["finished_ns"], 5 * 10**9)
        orders = set()
        for block in first:
            pairs = [(r["case"], r["side"]) for r in block["runs"]]
            self.assertEqual(set(pairs), {("first", "before"), ("first", "after"),
                                          ("second", "before"), ("second", "after")})
            self.assertEqual(len(pairs), 4)
            orders.add(tuple(pairs))
        self.assertGreater(len(orders), 1)

    def test_worker_burn_in_and_full_pass_are_validated(self):
        header = "case,ns,burn_in_ns,burn_in_cycles,measurement_ns,fingerprint,peak,rms\n"
        measure = runner["measure"]
        for ns, cycles, duration in [(9_999_999, 1, 19200000), (10_000_000, 0, 19200000),
                                      (10_000_000, 1, 0), (10_000_000, 1, 19200000)]:
            row = header + f"first,100,{ns},{cycles},{duration},1234,1,0.5\n"
            with patch.dict(measure.__globals__, capture=lambda *args: row):
                if ns < 10_000_000 or cycles < 1 or duration <= 0:
                    with self.assertRaises(ValueError):
                        measure(Path("unused"), "first", 48000, 256, 4, 10)
                else:
                    result = measure(Path("unused"), "first", 48000, 256, 4, 10)
                    self.assertEqual(result["ns"], 100)
                    self.assertEqual(result["measurement_ns"], 19200000)

    def test_audio_comparison_uses_both_channels_and_requires_exact_silence(self):
        samples = {
            "limit": ((1., 0.), (1., 1e-4)),
            "over": ((1., 0.), (1., math.nextafter(1e-4, 1.))),
            "silence": ((0., 0.), (0., -0.)),
            "leak": ((0., 0.), (0., 1e-200)),
        }
        results = {name: dict(audio_same=False) for name in samples}
        results["same"] = dict(audio_same=True)
        runs = [dict(case=name, side=side, fingerprint=side) for name in samples for side in runner["SIDES"]]

        def measure(side, name, path):
            path.write_bytes(struct.pack("<dd", *samples[name][side == "after"]))
            return dict(fingerprint=side)

        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "audio.f64"
            runner["compare_audio"](results, runs, measure, path, 1)
            self.assertEqual(results["same"]["relative_rms_error"], 0.)
            self.assertEqual(results["limit"]["relative_rms_error"], 1e-4)
            self.assertTrue(results["limit"]["audio_pass"])
            self.assertFalse(results["over"]["audio_pass"])
            self.assertTrue(results["silence"]["audio_pass"])
            self.assertFalse(results["leak"]["audio_pass"])
            self.assertIsNone(results["leak"]["relative_rms_error"])
            with self.assertRaisesRegex(ValueError, "Invalid audio"):
                runner["compare_audio"](results, runs, measure, path, 2)
            runs[0]["fingerprint"] = "different"
            with self.assertRaisesRegex(ValueError, "Non-reproducible audio"):
                runner["compare_audio"](results, runs, measure, path, 1)

    def test_report_does_not_reject_small_nonsignificant_increase(self):
        row = runner["paired_statistics"]([100.0] * 10, [100 + i - 4.4 for i in range(10)], 4000)
        row.update(p_holm=row["p"], status="not_detected", audio_same=False,
                   relative_rms_error=1e-4, audio_pass=True)
        with redirect_stdout(io.StringIO()):
            self.assertEqual(runner["report"]({"case": row}), 0)
            row["audio_pass"] = False
            self.assertEqual(runner["report"]({"case": row}), 1)
            row["audio_pass"] = True
            row["status"] = "slower"
            self.assertEqual(runner["report"]({"case": row}), 1)


if __name__ == "__main__":
    unittest.main()
