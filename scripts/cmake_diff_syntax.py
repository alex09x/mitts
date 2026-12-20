# Mitts Build — differential checks for CMake project configuration.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Run inside the offline test image. Only compare parsing, never evaluate the input."""
import collections
import hashlib
import json
import os
from pathlib import Path
import subprocess


def probe(label, data):
    path = Path("/tmp/probe.cmake")
    # Keep a UTF-8 BOM at the start. Only the private probe has an early return.
    bom = b"\xef\xbb\xbf" if data.startswith(b"\xef\xbb\xbf") else b""
    path.write_bytes(bom + b"return()\n" + data[len(bom):])
    try:
        result = subprocess.run([f"/opt/{label}/bin/cmake", "-P", path],
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
    except subprocess.TimeoutExpired:
        return "error", "timeout"
    if result.returncode == 0:
        return "ok", ""
    return ("reject" if result.returncode == 1 else "error",
            result.stderr.decode(errors="replace")[:480])


def main():
    os.chdir("/tmp")
    engines = ("reference", "candidate")
    for tool in engines:
        if (probe(tool, b"message(FATAL_ERROR unreachable)")[0] != "ok"
                or probe(tool, b"message(")[0] != "reject"):
            raise SystemExit("parser control failed: " + tool)
    files = collections.defaultdict(list)
    for index in sorted(Path("/corpus").glob("*.json")):
        meta = json.loads(index.read_text())
        for name, digest in meta["files"].items():
            files[digest].append([meta["repo"], meta["commit"], name])
    if not files:
        raise SystemExit("empty corpus")
    counts = collections.Counter()
    for digest, locations in files.items():
        data = (Path("/corpus/blobs") / digest).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit("corrupt corpus")
        (a, left), (b, right) = [probe(tool, data) for tool in engines]
        status = "error" if "error" in (a, b) else a if a == b else "different"
        counts[status] += 1
        if status != "ok":
            print(json.dumps(dict(status=status, digest=digest, locations=locations,
                                  reference=[a, left], candidate=[b, right])), flush=True)
    print(json.dumps(dict(totals=counts, paths=sum(map(len, files.values())))))
    return 2 if counts["error"] else int(bool(counts["different"]))


if __name__ == "__main__":
    raise SystemExit(main())
