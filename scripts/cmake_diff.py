# Mitts Build — differential checks for CMake project configuration.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Compare pinned CMake project configurations. See docs/cmake-diff.md."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import secrets
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
WORKER = HERE / "cmake_diff_worker.py"


def snapshot(project, root, stream):
    repo = (root / project["name"]).resolve()
    if repo.parent != root or not (repo / ".git").exists():
        raise ValueError("expected a local git checkout")
    ref = "refs/tags/" + project["tag"] + "^{commit}"
    cmd = ["git", "-C", str(repo)]
    commit = sp.check_output(cmd + ["rev-parse", "--verify", ref], text=True).strip()
    sp.run(cmd + ["archive", "--format=tar", commit], stdout=stream, check=True)
    return commit


def configure(tool, project, stream, args):
    container = "mitts-diff-" + secrets.token_hex(10)
    cmd = [
        "docker", "run", "--pull=never", "--rm", "-i", "--name", container,
        "--hostname", "builder", "--network", "none", "--read-only",
        "--user", "65534:65534", "--cap-drop", "ALL",
        "--security-opt", "no-new-privileges", "--pids-limit", "96",
        "--memory", "1200m", "--ulimit", "cpu=60:65",
        "--tmpfs", "/tmp:rw,exec,nosuid,size=512m", "-e", "HOME=/tmp",
        "-v", f"{tool}:/opt/tool:ro", "-v", f"{WORKER}:/worker.py:ro",
        args.image, "python3", "-I", "/worker.py", project.get("source", "."),
        *project.get("args", []),
    ]
    if args.catch2 and project["name"] == "spdlog":
        cmd[2:2] = ["-v", f"{args.catch2}:/catch2.tar:ro"]
    stream.seek(0)
    try:
        with tempfile.TemporaryFile() as output:
            result = sp.run(cmd, stdin=stream, stdout=output, stderr=sp.PIPE,
                            timeout=args.timeout, check=False)
            if result.returncode:
                return {"stage": "runner", "error": result.stderr[-1500:].decode(errors="replace")}
            if output.tell() > 32 * 1024 * 1024:
                return {"stage": "runner", "error": "graph exceeds 32 MiB"}
            output.seek(0)
            return json.load(output)
    except (sp.TimeoutExpired, KeyboardInterrupt):
        sp.run(["docker", "rm", "-f", container], capture_output=True, timeout=15)
        raise


def category(rule):
    if rule in {"COMPILE", "COMPILE_DEPFILE"} or rule.endswith("_COMPILER"):
        return "compile"
    if rule == "STATIC_ARCHIVE" or rule.endswith("_STATIC_LIBRARY_LINKER"):
        return "archive"
    if rule in {"LINK_DEPFILE", "LINK_EXECUTABLE", "LINK_SHARED_LIBRARY",
                "LINK_MODULE_LIBRARY"} or rule.endswith("_LINKER"):
        return "link"
    return rule


def compare(left, right):
    stages = [left["stage"], right["stage"]]
    if "runner" in stages:
        return {"status": "runner-error"}
    if stages[0] != "ok":
        return {"status": "both-failed" if stages[1] != "ok" else "reference-failed"}
    if stages[1] != "ok":
        return {"status": "candidate-failed"}
    a, b = left["edges"], right["edges"]
    delta = {}
    renamed = 0
    for name in sorted(a.keys() | b.keys()):
        if name not in a:
            delta[name] = ["extra"]
        elif name not in b:
            delta[name] = ["missing"]
        else:
            changes = []
            if category(a[name][0]) != category(b[name][0]):
                changes.append("kind")
            elif a[name][0] != b[name][0]:
                renamed += 1
            for idx, field in ((1, "command"), (2, "inputs")):
                if a[name][idx] != b[name][idx]:
                    changes.append(field)
            if changes:
                delta[name] = changes
    defaults = left["default_commands"] == right["default_commands"]
    return {"status": "match" if not delta and defaults else "different",
            "differences": delta, "same_default_commands": defaults, "renamed_rules": renamed,
            "edge_counts": [len(a), len(b)], "same_bytes": left["raw"] == right["raw"]}


def check(project, args):
    folder = args.out / project["name"]
    folder.mkdir(exist_ok=False)
    with tempfile.TemporaryFile() as stream:
        commit = snapshot(project, args.sources, stream)
        pair = []
        for label, tool in [("reference", args.cmake), ("candidate", args.wefti)]:
            try:
                data = configure(tool, project, stream, args)
            except (sp.TimeoutExpired, ValueError) as error:
                data = {"stage": "runner", "error": str(error)[:300]}
            (folder / f"{label}.json").write_text(json.dumps(data, indent=2, sort_keys=True))
            pair.append(data)
    result = compare(*pair)
    result.update(commit=commit, project=project, stages=[d["stage"] for d in pair])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("cmake", "wefti", "sources", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--image", default="mitts-cmake-diff:043")
    parser.add_argument("--manifest", type=Path, default=HERE / "cmake_corpus.json")
    parser.add_argument("--timeout", type=int, default=90)
    parser.add_argument("--project", action="append", default=[])
    parser.add_argument("--catch2", type=Path, help="Local git archive of spdlog's Catch2")
    args = parser.parse_args()
    if args.catch2:
        args.catch2 = args.catch2.resolve(strict=True)
        with args.catch2.open("rb") as archive:
            revision = sp.check_output(["git", "get-tar-commit-id"], stdin=archive, text=True)
        if revision.strip() != "53d0d913a422d356b23dd927547febdf69ee9081":
            parser.error("expected the Catch2 commit requested by spdlog 1.15.1")
    for attr in ("cmake", "wefti", "sources"):
        setattr(args, attr, getattr(args, attr).resolve(strict=True))
    for tool in (args.cmake, args.wefti):
        if not (tool / "bin/cmake").is_file():
            parser.error(f"missing {tool}/bin/cmake")
    if args.cmake.samefile(args.wefti):
        parser.error("choose distinct tool roots")
    projects = json.loads(args.manifest.read_text())["projects"]
    names = [p["name"] for p in projects]
    if not names or len(names) != len(set(names)) or any(
        not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]*", n) for n in names
    ):
        parser.error("project names must be unique and safe")
    if set(args.project) - set(names):
        parser.error("unknown project")
    args.out.mkdir(parents=True, exist_ok=False)
    totals = Counter()
    with (args.out / "summary.jsonl").open("w") as log:
        for project in projects:
            name = project["name"]
            if args.project and name not in args.project:
                continue
            try:
                row = check(project, args)
            except (OSError, ValueError, sp.SubprocessError) as error:
                row = {"project": project, "status": "runner-error", "error": str(error)}
            totals[row["status"]] += 1
            print(json.dumps(row), file=log, flush=True)
            print(name, row["status"], row.get("edge_counts", []),
                  len(row.get("differences", {})), flush=True)
    print(dict(totals))
    return 2 if any(k.endswith(("error", "failed")) for k in totals) else int(bool(totals["different"]))


if __name__ == "__main__":
    sys.exit(main())
