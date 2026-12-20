# Mitts Build — differential checks for CMake project configuration.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Executed in a disposable networkless Linux container, once per generator."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile


def run(*args):
    proc = subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True, errors="replace")
    if proc.returncode:
        raise RuntimeError((proc.stdout[-900:] + "\n" + proc.stderr[-2200:]).strip())
    return proc.stdout


def graph():
    # Ask the same Ninja to resolve rules, variables, includes and response files.
    run("ninja", "-n")
    targets = {}
    for line in run("ninja", "-t", "targets", "all").splitlines():
        output, rule = line.rsplit(": ", 1)
        targets[output] = rule
    commands = {}
    for item in json.loads(run("ninja", "-t", "compdb", "-x")):
        commands[item["output"]] = item["command"]
    # Preserve explicit input order and distinguish implicit and order-only edges.
    dependencies = {}
    names = list(targets)
    for i in range(0, len(names), 100):
        lines = run("ninja", "-t", "query", *names[i:i + 100]).splitlines()
        inputs = None
        for line in lines:
            if not line.startswith(" ") and line.endswith(":"):
                key = line[:-1]
                dependencies[key] = []
                inputs = None
            elif line.startswith("  input: "):
                inputs = dependencies[key]
            elif line.startswith("    ") and inputs is not None:
                inputs.append(line[4:])
            else:
                inputs = None
    if targets.keys() != dependencies.keys():
        raise ValueError("incomplete Ninja query")
    # Exclude CMake's maintenance rules from the primary comparison. Walk the
    # all target too, so generated files and phony prerequisites stay visible.
    wanted = [name for name, rule in targets.items()
              if "_COMPILER__" in rule or "_LINKER__" in rule or rule in {
                  "COMPILE", "COMPILE_DEPFILE", "STATIC_ARCHIVE", "LINK_EXECUTABLE",
                  "LINK_SHARED_LIBRARY", "LINK_MODULE_LIBRARY", "LINK_DEPFILE"}]
    modeled = set(wanted)
    wanted.append("all")
    edges = {}
    while wanted:
        name = wanted.pop()
        if name in edges or name not in targets:
            continue
        rule = targets[name]
        deps = dependencies[name]
        wanted.extend(re.sub(r"^\|{1,2} ", "", x) for x in deps)
        kind = rule.split("__", 1)[0] if name in modeled else rule
        if name in modeled and not commands.get(name):
            raise ValueError(f"no command for {name}")
        edges[name] = [kind, commands.get(name, ""), deps]
    if not edges:
        raise ValueError("no comparable targets")
    return edges


def main():
    source, *options = sys.argv[1:]
    os.chdir("/tmp")
    Path("src").mkdir()
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        archive.extractall("src", filter="data")
    if Path("/catch2.tar").exists():
        with tarfile.open("/catch2.tar") as archive:
            archive.extractall("catch2", filter="data")
        options.append("-DFETCHCONTENT_SOURCE_DIR_CATCH2=/tmp/catch2")
    cmake = "/opt/tool/bin/cmake"
    info = {"version": run(cmake, "--version").splitlines()[0],
            "ninja": run("ninja", "--version").strip()}
    try:
        run(cmake, "-S", str(Path("/tmp/src") / source), "-B", "/tmp/out",
            "-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release",
            "-DCMAKE_POLICY_VERSION_MINIMUM=3.5", "-DFETCHCONTENT_FULLY_DISCONNECTED=ON",
            *options)
    except RuntimeError as exc:
        return dict(info, stage="configure", error=str(exc))
    os.chdir("/tmp/out")
    try:
        raw = hashlib.sha256(Path("build.ninja").read_bytes()).hexdigest()
        return dict(info, stage="ok", raw=raw, edges=graph(),
                    default_commands=sorted(run("ninja", "-t", "commands").splitlines()))
    except (OSError, RuntimeError, ValueError) as exc:
        return dict(info, stage="ninja", error=str(exc))


if __name__ == "__main__":
    print(json.dumps(main()))
