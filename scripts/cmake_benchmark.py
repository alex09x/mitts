#!/usr/bin/env python3
# Mitts Build — Rust-first build and package tooling with shared artifact cache
# Copyright (c) 2026 Alexander Panasenko
#
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""
CMake corpus study for the experimental `mitts cmake build` (Linux).

Four arms build every project of scripts/cmake_corpus.json in the same scenarios as the Rust
study (docs/benchmarks-execution-plan.md): CMake + Make, CMake + Ninja, CMake + Ninja + ccache,
and Mitts. Configure time is measured apart from build time. Scenarios, in order, per arm:

  S1 cold        fresh clone at the tag, empty cache
  S2 no-op       the same build again
  S3 replay      check out tag~(N-1), then step forward commit by commit to the tag (summed)
  S4 hop         check out tag~H and back to the tag (the return is reported)
  S5 fresh dir   remove the build directory, configure and build again (same path)
  S6 clone       a second clone at another path, configure and build
  oracle         ctest after S5 for projects with tests

Every measurement is one JSON line in <root>/results/<run>.jsonl; `--summarize` prints tables.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

from cmake_resources import measure

ARMS = ("make", "ninja", "ccache", "mitts")


def sh(cmd, cwd=None, env=None, check=True, capture=True):
    r = subprocess.run(cmd, cwd=cwd, env=env, text=True, stdout=subprocess.PIPE if capture else None,
                       stderr=subprocess.STDOUT if capture else None)
    if check and r.returncode != 0:
        raise RuntimeError(f"{cmd} failed ({r.returncode}): {(r.stdout or '')[-2000:]}")
    return r


def load() -> float:
    return float(Path("/proc/loadavg").read_text().split()[0])


class Arm:
    def __init__(self, name: str, a, root: Path):
        self.name, self.a = name, a
        self.caches = [root / "cache" / name] if name in ("mitts", "ccache") else []
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("MITTS_", "CCACHE_", "MAKEFLAGS"))}
        self.env["PATH"] = f"{a.tools}:{self.env['PATH']}"
        if name == "ccache":
            self.env.update(CCACHE_DIR=str(root / "cache" / "ccache"), CCACHE_BASEDIR=str(root / "w"),
                            CCACHE_NOHASHDIR="1", CCACHE_MAXSIZE="50G")
        if name == "mitts":
            self.env["MITTS_CACHE_DIR"] = str(root / "cache" / "mitts")

    def configure_args(self):
        if self.name == "make":
            return ["-G", "Unix Makefiles"]
        args = ["-G", "Ninja", f"-DCMAKE_MAKE_PROGRAM={self.a.tools}/ninja"]
        if self.name == "ccache":
            cc = f"{self.a.tools}/ccache"
            args += [f"-DCMAKE_C_COMPILER_LAUNCHER={cc}", f"-DCMAKE_CXX_COMPILER_LAUNCHER={cc}"]
        return args

    def build_cmd(self, build: Path):
        j = str(self.a.jobs)
        return {
            "make": ["cmake", "--build", str(build), "-j", j],
            "ninja": [f"{self.a.tools}/ninja", "-C", str(build), "-j", j],
            "ccache": [f"{self.a.tools}/ninja", "-C", str(build), "-j", j],
            "mitts": [self.a.mitts, "cmake", "build", "-B", str(build), "-j", j, *self.a.mitts_args.split()],
        }[self.name]

    def build(self, build: Path) -> dict:
        if self.name == "ccache":
            sh([f"{self.a.tools}/ccache", "-z"], env=self.env)
        before = load()
        r, resources = measure(self.build_cmd(build), env=self.env, build=build, caches=self.caches)
        out = {"ok": r.returncode == 0, "secs": resources["wall_s"], "load": before,
               "resources": resources}
        if not out["ok"]:
            out["tail"] = r.stdout[-1500:]
        if self.name == "mitts":
            m = re.search(r"\((\d+) ran, (\d+) from cache, (\d+) up to date\)", r.stdout)
            if m:
                out.update(ran=int(m[1]), cached=int(m[2]), up_to_date=int(m[3]))
        if self.name == "ccache":
            stats = dict(line.split("\t", 1) for line in
                         sh([f"{self.a.tools}/ccache", "--print-stats"], env=self.env).stdout.splitlines() if "\t" in line)
            out.update(hits=int(stats.get("direct_cache_hit", 0)) + int(stats.get("preprocessed_cache_hit", 0)),
                       misses=int(stats.get("cache_miss", 0)))
        return out


def configure(arm: Arm, project: dict, src: Path, build: Path) -> dict:
    cmd = ["cmake", "-S", str(src), "-B", str(build), "-DCMAKE_BUILD_TYPE=Debug", *arm.configure_args(), *project.get("args", [])]
    r, resources = measure(cmd, env=arm.env, build=build, caches=arm.caches)
    out = {"ok": r.returncode == 0, "secs": resources["wall_s"], "resources": resources}
    if not out["ok"]:
        out["tail"] = r.stdout[-1500:]
    return out


def checkout(wt: Path, commit: str):
    sh(["git", "-C", str(wt), "checkout", "-q", "--detach", "-f", commit])


def mirror(a, root: Path, project: dict) -> tuple[Path, list[str]]:
    src = root / "src" / project["name"]
    if not (src / ".git").exists():
        sh(["git", "clone", "-q", "--depth", str(max(a.replay, a.hop) + 6), "--branch", project["tag"], project["url"], str(src)])
    commits = sh(["git", "-C", str(src), "rev-list", "--first-parent", "-n", str(max(a.replay, a.hop + 1)), "HEAD"]).stdout.split()
    return src, commits


def clone(mirror_dir: Path, wt: Path, commit: str):
    if wt.exists():
        shutil.rmtree(wt)
    wt.parent.mkdir(parents=True, exist_ok=True)
    sh(["git", "clone", "-q", "--shared", "--no-checkout", str(mirror_dir), str(wt)])
    checkout(wt, commit)


def ctest(arm: Arm, build: Path) -> dict:
    r = sh(["ctest", "--test-dir", str(build), "-j", str(arm.a.jobs), "--timeout", "300"], env=arm.env, check=False)
    m = re.search(r"(\d+)% tests passed, (\d+) tests failed out of (\d+)", r.stdout)
    return {"failed": int(m[2]), "total": int(m[3])} if m else {"failed": None, "total": 0}


def run_project(a, root: Path, project: dict, arms: list[Arm], emit):
    mirror_dir, commits = mirror(a, root, project)
    head, hop = commits[0], commits[min(a.hop, len(commits) - 1)]
    replay = list(reversed(commits[: a.replay]))
    sub = project.get("source", ".")
    for arm in arms:
        rec = lambda scenario, **kw: emit({"project": project["name"], "arm": arm.name, "scenario": scenario, **kw})
        wt = root / "w" / arm.name / project["name"]
        build = wt / "_build"
        clone(mirror_dir, wt, head)
        cfg = configure(arm, project, wt / sub, build)
        rec("configure", **cfg)
        if not cfg["ok"]:
            continue
        rec("S1_cold", **arm.build(build))
        rec("S2_noop", **arm.build(build))
        for i, commit in enumerate(replay):
            checkout(wt, commit)
            rec("S3_replay_start" if i == 0 else "S3_replay", step=i, commit=commit[:12], **arm.build(build))
        checkout(wt, hop)
        rec("S4_hop_out", commit=hop[:12], **arm.build(build))
        checkout(wt, head)
        rec("S4_hop_back", **arm.build(build))
        shutil.rmtree(build)
        rec("S5_configure", **configure(arm, project, wt / sub, build))
        rec("S5_fresh_dir", **arm.build(build))
        if project.get("tests"):
            rec("oracle_ctest", **ctest(arm, build))
        wt2 = root / "w" / f"{arm.name}-clone2" / project["name"]
        clone(mirror_dir, wt2, head)
        second = configure(arm, project, wt2 / sub, wt2 / "_build")
        rec("S6_configure", **second)
        if second["ok"]:
            rec("S6_clone", **arm.build(wt2 / "_build"))
        if not a.keep:
            shutil.rmtree(wt)
            shutil.rmtree(wt2)
    arms.append(arms.pop(0))  # rotate the arm order between projects


def summarize(path: Path):
    rows = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    by = {}
    for r in rows:
        by.setdefault((r["project"], r["arm"]), []).append(r)
    projects = list(dict.fromkeys(r["project"] for r in rows))
    cols = ["configure", "S1_cold", "S2_noop", "S3_replay", "S4_hop_back", "S5_fresh_dir", "S6_clone"]
    print("| project | arm | " + " | ".join(cols) + " | mitts ran/cached in S3, S4, S5, S6 | ctest |")
    print("|" + "---|" * (len(cols) + 4))
    for p in projects:
        for arm in ARMS:
            rs = by.get((p, arm))
            if not rs:
                continue
            cell = []
            for c in cols:
                hit = [r for r in rs if r["scenario"] == c]
                if not hit:
                    cell.append("–")
                elif any(not r.get("ok", True) for r in hit):
                    cell.append("FAIL")
                else:
                    cell.append(f"{sum(r['secs'] for r in hit):.2f}")
            counts = ""
            if arm == "mitts":
                part = lambda sc: [r for r in rs if r["scenario"] == sc]
                counts = ", ".join(f"{sum(r.get('ran', 0) for r in part(sc))}/{sum(r.get('cached', 0) for r in part(sc))}"
                                   for sc in ("S3_replay", "S4_hop_back", "S5_fresh_dir", "S6_clone"))
            if arm == "ccache":
                part = lambda sc: [r for r in rs if r["scenario"] == sc]
                counts = "ccache miss/hit " + ", ".join(f"{sum(r.get('misses', 0) for r in part(sc))}/{sum(r.get('hits', 0) for r in part(sc))}"
                                                        for sc in ("S3_replay", "S4_hop_back", "S5_fresh_dir", "S6_clone"))
            t = [r for r in rs if r["scenario"] == "oracle_ctest"]
            tests = f"{t[0]['total'] - (t[0]['failed'] or 0)}/{t[0]['total']}" if t else ""
            print(f"| {p} | {arm} | " + " | ".join(cell) + f" | {counts} | {tests} |")

    if any("resources" in r for r in rows):
        print("\n| project | arm | scenario | wall s | CPU s | cores | peak RSS MiB | read MiB | write MiB | build + cache MiB |")
        print("|---|---|---|---:|---:|---:|---:|---:|---:|---:|")
        for row in rows:
            if not row.get("ok") or "resources" not in row:
                continue
            res = row["resources"]
            cells = []
            for key in ("wall_s", "cpu_s", "avg_cores", "peak_tree_rss_bytes", "read_bytes",
                        "write_bytes", "total_bytes"):
                value = res.get(key)
                scale = 2**20 if key.endswith("_bytes") else 1
                cells.append("–" if value is None else f"{value / scale:.3f}")
            print(f"| {row['project']} | {row['arm']} | {row['scenario']} | " + " | ".join(cells) + " |")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", type=Path, default=Path("/tmp/mitts-cmake-study"))
    ap.add_argument("--corpus", type=Path, default=Path(__file__).with_name("cmake_corpus.json"))
    ap.add_argument("--mitts", default="mitts")
    ap.add_argument("--tools", required=False, default="", help="directory with ninja and ccache")
    # ccache runs with CCACHE_BASEDIR, so Mitts gets its cross-checkout mode too.
    ap.add_argument("--mitts-args", default="--portable", help="extra `mitts cmake build` arguments")
    ap.add_argument("--jobs", type=int, default=16)
    ap.add_argument("--replay", type=int, default=10)
    ap.add_argument("--hop", type=int, default=14)
    ap.add_argument("--only", nargs="*")
    ap.add_argument("--arms", nargs="*", default=list(ARMS))
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--summarize", type=Path)
    a = ap.parse_args()
    if a.summarize:
        return summarize(a.summarize)
    a.mitts = shutil.which(a.mitts) or a.mitts
    root = a.root
    run = time.strftime("%Y%m%d-%H%M%S")
    (root / "results").mkdir(parents=True, exist_ok=True)
    for d in ("cache", "w"):
        if (root / d).exists():
            shutil.rmtree(root / d)
    out = (root / "results" / f"{run}.jsonl").open("a")

    def emit(row):
        out.write(json.dumps(row) + "\n")
        out.flush()
        print(f"{row['project']:<18} {row['arm']:<7} {row['scenario']:<16} "
              + " ".join(f"{k}={v}" for k, v in row.items() if k not in ("project", "arm", "scenario", "tail", "resources")), flush=True)

    emit({"project": "_run", "arm": "", "scenario": "provenance", "mitts": sh([a.mitts, "--version"]).stdout.strip(), "mitts_args": a.mitts_args,
          "jobs": a.jobs, "replay": a.replay, "hop": a.hop, "nproc": os.cpu_count(),
          "cmake": sh(["cmake", "--version"]).stdout.split("\n")[0], "cc": sh(["cc", "--version"]).stdout.split("\n")[0]})
    projects = json.loads(a.corpus.read_text())["projects"]
    arms = [Arm(n, a, root) for n in a.arms]
    for project in projects:
        if a.only and project["name"] not in a.only:
            continue
        try:
            run_project(a, root, project, arms, emit)
        except Exception as e:  # a broken project must not stop the corpus
            emit({"project": project["name"], "arm": "", "scenario": "error", "error": str(e)[-1500:]})
    print(f"results: {root / 'results' / f'{run}.jsonl'}")


if __name__ == "__main__":
    sys.exit(main())
