#!/usr/bin/env python3
# Copyright (C) 2026 Yusuke Oda
# SPDX-License-Identifier: AGPL-3.0-only
"""Randomized blocked before/after DSP measurements with paired t-tests."""

import argparse
import csv
import hashlib
import io
import json
import math
import os
from pathlib import Path
import platform
import random
import secrets
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

import numpy as np
import scipy
from scipy import stats

ROOT = Path(__file__).resolve().parent.parent
FLAGS = ["--edition=2024", "-D", "warnings", "-C", "opt-level=3",
         "-C", "panic=abort", "-C", "codegen-units=16",
         "-C", "target-feature=+avx2,+fma"]
SIDES = ("before", "after")
ALPHA = 0.05
RELATIVE_RMS_LIMIT = 1e-4


def capture(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def build(tree, destination, harness):
    # 同一ハーネスと、計測開始前に固定した各実装のソースを使う。
    shutil.copytree(tree / "src", destination / "src")
    (destination / "benchmarks").mkdir()
    for name, source in harness.items():
        (destination / "benchmarks" / name).write_bytes(source)
    digest = hashlib.sha256()
    for path in sorted((destination / "src").rglob("*")):
        if path.is_file():
            digest.update(path.relative_to(destination).as_posix().encode() + b"\0")
            digest.update(path.read_bytes())
    metadata = {"commit": capture("git", "rev-parse", "HEAD", cwd=tree),
                "dirty": bool(capture("git", "status", "--porcelain", "--", "src", cwd=tree)),
                "source_sha256": digest.hexdigest()}
    binary = destination / ("standard.exe" if os.name == "nt" else "standard")
    # 同じハーネスを旧Rust APIへ接続するため、呼出し型だけを適応する。
    owned = "pub fn set_parameters(&mut self, values: [f64; parameters::COUNT])" in (
        destination / "src/synth.rs").read_text()
    cfg = ["owned_parameter_api"] if owned else []
    cfg_flags = [arg for name in cfg for arg in ("--cfg", name)]
    command = ["rustc", *FLAGS, *cfg_flags, "benchmarks/standard.rs", "-o", str(binary)]
    subprocess.run(command, cwd=destination, check=True)
    metadata.update(cfg=cfg, command=command)
    metadata["binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
    return binary, metadata


def measure(binary, case, rate, buffer, audio_seconds, burn_in_ms, output=None):
    raw = capture(str(binary), str(rate), str(buffer), str(audio_seconds), case, str(burn_in_ms),
                  *([] if output is None else [str(output)]))
    rows = list(csv.DictReader(io.StringIO(raw)))
    if len(rows) != 1 or rows[0]["case"] != case:
        raise ValueError("Unexpected benchmark case")
    row = rows[0]
    result = {k: float(row[k]) for k in ["ns", "peak", "rms"]}
    result.update({k: int(row[k]) for k in ["burn_in_ns", "burn_in_cycles", "measurement_ns"]})
    result["fingerprint"] = row["fingerprint"]
    if (not all(math.isfinite(result[k]) for k in ["ns", "peak", "rms"])
            or result["ns"] <= 0 or not 0 <= result["rms"] <= result["peak"]
            or result["burn_in_ns"] < burn_in_ms * 10**6
            or result["burn_in_cycles"] < 1 or result["measurement_ns"] <= 0):
        raise ValueError("Invalid measurement or insufficient burn-in")
    return result


def run_blocks(names, measure_case, count, cooldown, seed, *, clock=time.perf_counter_ns, sleep=time.sleep):
    rng = random.Random(seed)
    origin = clock()
    blocks = []
    audio = {}
    for number in range(count):
        if blocks:
            sleep(cooldown)
        started = clock() - origin
        if blocks and started - blocks[-1]["finished_ns"] < cooldown * 10**9:
            raise ValueError("Insufficient block cooldown")
        jobs = [(name, side) for name in names for side in SIDES]
        rng.shuffle(jobs)
        print(f"Block {number + 1}/{count}: {len(jobs)} randomized runs", file=sys.stderr)
        runs = []
        for name, side in jobs:
            run_start = clock() - origin
            result = measure_case(side, name)
            run_end = clock() - origin
            check = tuple(result[k] for k in ["fingerprint", "peak", "rms"])
            key = (name, side)
            if key in audio and audio[key] != check:
                raise ValueError("Non-reproducible audio: " + name + "/" + side)
            audio[key] = check
            runs.append(dict(case=name, side=side, started_ns=run_start, finished_ns=run_end, **result))
        blocks.append(dict(number=number + 1, started_ns=started, finished_ns=clock() - origin, runs=runs))
    return blocks


def mnrt(elapsed_ns, audio_ns):
    # 1ステレオサンプル当たりの処理秒数 × Hz = 実測時間 / 生成した音声の長さ。
    return 1000 * elapsed_ns / audio_ns


def summary(values):
    return dict(mean=statistics.mean(values), sd=statistics.stdev(values),
                median=statistics.median(values), min=min(values), max=max(values))


def paired_statistics(before, after, audio_ns):
    if len(before) != len(after) or len(before) < 10:
        raise ValueError("At least 10 complete block pairs are required")
    if not all(math.isfinite(x) and x > 0 for x in [*before, *after]):
        raise ValueError("Invalid measurement time")
    # 正規化前の整数nsで差を取り、一定の差に丸め誤差で分散が生じるのを防ぐ。
    differences = [a - b for b, a in zip(before, after)]
    differences_mnrt = [mnrt(d, audio_ns) for d in differences]
    result = dict(blocks=len(before), before=summary([mnrt(x, audio_ns) for x in before]),
                  after=summary([mnrt(x, audio_ns) for x in after]), difference=summary(differences_mnrt),
                  differences_mnrt=differences_mnrt, df=len(before) - 1,
                  nrt_pass=max(max(before), max(after)) <= audio_ns,
                  t=None, p=None, ci95=None, shapiro_p=None, lag1=None)
    # 差の分散が0のときはt検定を定義できない。p=1で同等と扱わない。
    if result["difference"]["sd"] == 0:
        return result
    test = stats.ttest_rel(after, before, alternative="two-sided", nan_policy="raise")
    ci = test.confidence_interval(0.95)
    result.update(t=float(test.statistic), p=float(test.pvalue), ci95=[mnrt(float(x), audio_ns) for x in ci],
                  shapiro_p=float(stats.shapiro(differences).pvalue))
    if statistics.pstdev(differences[:-1]) and statistics.pstdev(differences[1:]):
        result["lag1"] = statistics.correlation(differences[:-1], differences[1:])
    return result


def holm(pvalues):
    # 全ケースを1つの比較族とする。未定義の検定もケース数から除外しない。
    ordered = sorted(range(len(pvalues)), key=lambda i: 1.0 if pvalues[i] is None else pvalues[i])
    adjusted = [None] * len(pvalues)
    previous = 0.0
    for rank, index in enumerate(ordered):
        if pvalues[index] is not None:
            previous = min(1.0, max(previous, (len(pvalues) - rank) * pvalues[index]))
            adjusted[index] = previous
    return adjusted


def analyze(blocks, names, audio_seconds):
    audio_ns = audio_seconds * 10**9
    samples = {name: {side: [] for side in SIDES} for name in names}
    expected = {(name, side) for name in names for side in SIDES}
    audio = {}
    for number, block in enumerate(blocks, 1):
        runs = block["runs"]
        if (block["number"] != number or len(runs) != len(expected)
                or {(r["case"], r["side"]) for r in runs} != expected):
            raise ValueError("Missing or duplicate block pairs")
        for run in runs:
            key = (run["case"], run["side"])
            check = tuple(run[k] for k in ["fingerprint", "peak", "rms"])
            if key in audio and audio[key] != check:
                raise ValueError("Non-reproducible audio")
            audio[key] = check
            run["mnrt"] = mnrt(run["measurement_ns"], audio_ns)
            samples[run["case"]][run["side"]].append(run["measurement_ns"])
    results = {name: paired_statistics(**values, audio_ns=audio_ns) for name, values in samples.items()}
    for (name, result), p in zip(results.items(), holm([r["p"] for r in results.values()])):
        result["p_holm"] = p
        result["audio_same"] = audio[(name, "before")] == audio[(name, "after")]
        result["status"] = ("undefined" if p is None else
                            "not_detected" if p >= ALPHA else
                            "slower" if result["difference"]["mean"] > 0 else "faster")
    return results


def compare_audio(results, runs, measure_case, path, frames):
    # 計測済み波形が異なるケースだけを再生成し、同じ演奏区間の左右をまとめて比較する。
    fingerprints = {(run["case"], run["side"]): run["fingerprint"] for run in runs}

    def render(name, side):
        check = measure_case(side, name, path)
        if check["fingerprint"] != fingerprints[name, side]:
            raise ValueError(f"Non-reproducible audio: {name}/{side}")
        samples = np.fromfile(path, dtype="<f8")
        if samples.size != frames * 2 or not np.isfinite(samples).all():
            raise ValueError(f"Invalid audio: {name}/{side}")
        return samples

    for name, result in results.items():
        error = 0.0
        if not result["audio_same"]:
            before, after = (render(name, side) for side in SIDES)
            peak = np.max(np.abs(before))
            if peak == 0:
                # 基準無音では比を定義せず、非ゼロの出力をすべて不合格にする。
                error = None if after.any() else 0.0
            else:
                # 小振幅でも二乗でアンダーフローしないよう両方を同じ倍率で正規化する。
                error = float(np.linalg.norm((after - before) / peak) / np.linalg.norm(before / peak))
        result["relative_rms_error"] = error
        result["audio_pass"] = error is not None and error <= RELATIVE_RMS_LIMIT


def report(results):
    print("Normalized response time in mNRT (1000 × mean seconds per stereo frame × sample rate in Hz)")
    for name, r in results.items():
        print(f"{name}: blocks={r['blocks']}, df={r['df']}, {r['status']}, audio={'same' if r['audio_same'] else 'changed'}")
        print(f"  limit=1000 mNRT per run, pass={r['nrt_pass']}")
        print(f"  relative RMS error={r['relative_rms_error']} limit={RELATIVE_RMS_LIMIT} pass={r['audio_pass']}")
        for key in ["before", "after", "difference"]:
            x = r[key]
            print(f"  {key:10} mean={x['mean']:.12g} sd={x['sd']:.12g} median={x['median']:.12g} "
                  f"min={x['min']:.12g} max={x['max']:.12g} mNRT")
        print(f"  t={r['t']} p(two-sided)={r['p']} p(Holm)={r['p_holm']} CI95(per case, mNRT)={r['ci95']}")
        print(f"  diagnostics: Shapiro p={r['shapiro_p']}, difference lag-1 r={r['lag1']}")
    print("not_detected means no detected difference, not equivalence or approval.")
    return int(any(not r["nrt_pass"] or not r["audio_pass"] or r["status"] in ["slower", "undefined"]
                   for r in results.values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, help="Git worktree for the implementation before the change")
    parser.add_argument("--after", type=Path, default=ROOT, help="Git worktree after the change")
    parser.add_argument("--output", type=Path, default=ROOT / "target/performance/paired.json")
    parser.add_argument("--blocks", type=int, default=10)
    parser.add_argument("--burn-in-ms", type=int, default=10,
                        help="Wall-clock minimum, including at least one full scenario pass")
    parser.add_argument("--cooldown-seconds", type=int, default=5)
    parser.add_argument("--rate", type=int, choices=[44100, 48000, 96000], default=48000)
    parser.add_argument("--block", type=int, default=256, help="Host audio buffer size, not experiment blocks")
    parser.add_argument("--audio-seconds", type=int, choices=range(4, 61), default=4,
                        help="Generated audio duration, not wall-clock measurement time")
    parser.add_argument("--case", action="append", default=[], help="Case-name prefix (repeatable)")
    parser.add_argument("--seed", type=int, help="Replay an execution order; default is a fresh random seed")
    parser.add_argument("--cpu", type=int, help="Pin both implementations to this logical CPU (Linux)")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()
    if not args.list and args.before is None:
        parser.error("--before is required")
    if args.blocks < 10 or args.burn_in_ms < 10 or args.cooldown_seconds < 3:
        parser.error("Require >=10 blocks, >=10ms burn-in per run and >=3s cooldown")
    if not 1 <= args.block <= 2048:
        parser.error("--block must be 1..2048")
    if args.cpu is not None:
        if not hasattr(os, "sched_setaffinity") or args.cpu not in os.sched_getaffinity(0):
            parser.error("--cpu requires an allowed Linux logical CPU")
        os.sched_setaffinity(0, {args.cpu})
    seed = args.seed if args.seed is not None else secrets.randbits(64)
    cpu = platform.processor()
    if Path("/proc/cpuinfo").is_file():
        cpu = next((line.split(":", 1)[1].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
                    if line.startswith("model name")), cpu)
    harness = {name: (ROOT / "benchmarks" / name).read_bytes() for name in ("standard.rs", "vst3.rs")}
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="paired-bench-", dir=ROOT / "target") as temp:
        binaries, implementations = {}, {}
        for side in (["after"] if args.list else SIDES):
            tree = getattr(args, side).resolve()
            binaries[side], implementations[side] = build(tree, Path(temp) / side, harness)
        names = capture(str(binaries["after"]), "--list").splitlines()
        if args.list:
            print("\n".join(names))
            return 0
        if capture(str(binaries["before"]), "--list").splitlines() != names:
            raise ValueError("Different case lists")
        names = [name for name in names if not args.case or any(name.startswith(p) for p in args.case)]
        if not names:
            parser.error("No matching cases")
        conditions = dict(schema=6, metric="mNRT", mnrt_limit=1000,
                          suite_sha256=hashlib.sha256(b"".join(harness.values())).hexdigest(),
                          rustc=capture("rustc", "--version", "--verbose"), flags=FLAGS,
                          platform=platform.platform(), cpu=cpu,
                          affinity=sorted(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else None,
                          python=platform.python_version(), numpy=np.__version__, scipy=scipy.__version__,
                          rate=args.rate, buffer=args.block, audio_seconds=args.audio_seconds, preparation_audio_seconds=2,
                          blocks=args.blocks, burn_in_ms=args.burn_in_ms, minimum_burn_in_cycles=1,
                          cooldown_seconds=args.cooldown_seconds, seed=seed, cases=names,
                          alternative="two-sided", alpha=ALPHA, correction="holm",
                          relative_rms_limit=RELATIVE_RMS_LIMIT)

        def measure_case(side, name, output=None):
            return measure(binaries[side], name, args.rate, args.block, args.audio_seconds, args.burn_in_ms, output)

        blocks = run_blocks(names, measure_case, args.blocks, args.cooldown_seconds, seed)
        results = analyze(blocks, names, args.audio_seconds)
        compare_audio(results, blocks[0]["runs"], measure_case, Path(temp) / "audio.f64",
                      args.rate * args.audio_seconds)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(dict(conditions=conditions, implementations=implementations,
                                          blocks=blocks, cases=results), indent=2, allow_nan=False) + "\n")
    print(f"Result: {args.output}")
    return report(results)


if __name__ == "__main__":
    sys.exit(main())
