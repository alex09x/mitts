#!/usr/bin/env python3
# Mitts Build — exercise DuckDB and clang-format from real Git worktrees.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Measure cold, edit, revert and new-worktree builds on Linux.

Pass a local Git clone with the pinned revision, a fresh --out directory and
the executable under test. CMake configuration and executable checks are
outside the build timer. Worktrees and caches stay under --out for inspection.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess as sp

from cmake_resources import measure


PROJECTS = {
    "duck": (
        "19864453f7d0ed095256d848b46e7b8630989bac", "shell", ".",
        ["BUILD_UNITTESTS=OFF", "BUILD_SHELL=ON", "DISABLE_BUILTIN_EXTENSIONS=ON",
         "CCACHE_PROGRAM:STRING=OFF", "CMAKE_POLICY_DEFAULT_CMP0065=NEW"],
    ),
    "llvm": (
        "3b5b5c1ec4a3095ab096dd780e84d7ab81f3d7ff", "clang-format", "llvm",
        ["LLVM_ENABLE_PROJECTS=clang", "LLVM_TARGETS_TO_BUILD=X86",
         "LLVM_INCLUDE_TESTS=OFF", "CLANG_INCLUDE_TESTS=OFF", "LLVM_INCLUDE_EXAMPLES=OFF",
         "LLVM_INCLUDE_BENCHMARKS=OFF", "LLVM_ENABLE_TERMINFO=OFF", "LLVM_ENABLE_ZSTD=OFF",
         "LLVM_ENABLE_ZLIB=OFF", "LLVM_ENABLE_LIBXML2=OFF", "LLVM_ENABLE_BINDINGS=OFF",
         "LLVM_APPEND_VC_REV=OFF"],
    ),
}


def verify(project, build, edited):
    binary = build / ("duckdb" if project == "duck" else "bin/clang-format")
    version = sp.check_output([binary, "--version"], text=True).strip()
    if ("study-" in version) != edited:
        raise ValueError(f"unexpected version after edit={edited}: {version}")
    if project == "duck":
        sql = "select sum(i),count(*) from range(1000000) t(i) where i%2=0;"
        output = sp.check_output([binary, "-csv", "-noheader", ":memory:", "-c", sql],
                                 text=True).strip()
        if "1.1.3" not in version or output != "249999500000,500000":
            raise ValueError((version, output))
    else:
        output = sp.check_output([binary, "--style=LLVM", "--assume-filename=test.cpp"],
                                 input="int f( int x ){return x+1;}\n", text=True).strip()
        if "18.1.8" not in version or output != "int f(int x) { return x + 1; }":
            raise ValueError((version, output))
    return version, output


def edit(project, src):
    if project == "duck":
        file = src / "tools/shell/shell.c"
        needle = b'printf("%s %s\\n", sqlite3_libversion(), sqlite3_sourceid());'
        replacement = needle.replace(b"%s %s", b"study-%s %s")
    else:
        file = src / "clang/tools/clang-format/ClangFormat.cpp"
        needle = b'getClangToolFullVersion("clang-format")'
        replacement = b'getClangToolFullVersion("study-clang-format")'
    original = file.read_bytes()
    if original.count(needle) != 1:
        raise ValueError(f"expected one edit location in {file}")
    file.write_bytes(original.replace(needle, replacement))
    return file, original


class Build:
    def __init__(self, args, arm, worktree=False):
        self.args = args
        self.arm = arm
        self.rev, self.target, self.subdir, self.options = PROJECTS[args.project]
        base = args.out / f"{args.project}-{arm}"
        self.root = base.with_name(base.name + "-wt") if worktree else base
        self.src = self.root / "src"
        self.build = self.root / "build"
        self.cache = base / "cache"
        self.conf = base / "ccache.conf"
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("CCACHE_", "MITTS_", "MAKEFLAGS"))}
        self.env.update(CC="gcc", CXX="g++", LC_ALL="C", MITTS_CACHE_DIR=str(self.cache),
                        CCACHE_DIR=str(self.cache), CCACHE_NOHASHDIR="1", CCACHE_MAXSIZE="20G",
                        CCACHE_CONFIGPATH=str(self.conf), CCACHE_BASEDIR=str(self.root))
        if arm == "mitts" and args.project == "llvm":
            self.env["MITTS_CMAKE_SOURCE_ROOT"] = str(self.src)

    def configure(self):
        self.root.mkdir(parents=True)
        self.conf.touch(exist_ok=True)
        sp.run(["git", "-C", self.args.repo, "worktree", "add", "--detach", "-q",
                self.src, self.rev], check=True)
        flags = [f"-D{x}" for x in self.options]
        if self.arm == "ninja":
            flags += ["-DCMAKE_CXX_COMPILER_LAUNCHER=ccache", "-DCMAKE_C_COMPILER_LAUNCHER=ccache"]
        with (self.root / "config.log").open("w") as log:
            sp.run(["cmake", "-S", self.src / self.subdir, "-B", self.build, "-G", "Ninja",
                    "-DCMAKE_BUILD_TYPE=Release", "-DCMAKE_CXX_FLAGS=-fPIC",
                    "-DCMAKE_C_FLAGS=-fPIC", *flags], env=self.env, check=True,
                   stdout=log, stderr=sp.STDOUT)

    def run(self, stage):
        jobs = f"-j{self.args.jobs}"
        if self.arm == "ninja":
            cmd = ["ninja", "-C", self.build, jobs, self.target]
            sp.run(["ccache", "-z"], env=self.env, check=True, capture_output=True)
        else:
            cmd = [self.args.mitts, "cmake", "build", "--portable", "-S",
                   self.src / self.subdir, "-B", self.build, jobs, "--target", self.target]
        log = self.root / (stage + ".log")
        if log.exists():
            raise FileExistsError(log)
        print(self.args.project, self.arm, stage, flush=True)
        result, data = measure(cmd, cwd=self.src, env=self.env, build=self.build,
                               caches=[self.cache])
        log.write_text(result.stdout)
        data.update(project=self.args.project, arm=self.arm, stage=stage, revision=self.rev,
                    rc=result.returncode, direct=result.stdout.count("(direct portable)"),
                    portable=result.stdout.count("(portable)"),
                    preprocessed=result.stdout.count("(preprocessed)"))
        if self.arm == "ninja":
            stats = sp.check_output(["ccache", "--print-stats"], env=self.env, text=True)
            values = dict(line.split("\t", 1) for line in stats.splitlines() if "\t" in line)
            data["misses"] = int(values.get("cache_miss", 0))
        metrics = log.with_suffix(".json")
        metrics.write_text(json.dumps(data))
        if result.returncode:
            raise RuntimeError(f"build failed, see {log}")
        data["oracle"] = verify(self.args.project, self.build, stage == "source")
        metrics.write_text(json.dumps(data))
        print(data["wall_s"], data["cpu_s"], data["oracle"], flush=True)

    def cycle(self):
        file, original = edit(self.args.project, self.src)
        try:
            self.run("source")
        finally:
            file.write_bytes(original)
        self.run("revert")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", choices=PROJECTS)
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--mitts", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=20)
    args = parser.parse_args()
    args.mitts = args.mitts.resolve(strict=True)
    args.out = args.out.resolve()
    args.repo = args.repo.resolve(strict=True)
    if args.jobs < 1:
        parser.error("jobs must be positive")
    builds = [Build(args, arm) for arm in ("mitts", "ninja")]
    for build in builds:
        build.configure()
        build.run("cold")
    for build in reversed(builds):
        build.cycle()
    for build in builds:
        other = Build(args, build.arm, worktree=True)
        other.configure()
        other.run("worktree")


if __name__ == "__main__":
    main()
