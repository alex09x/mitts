# Mitts Build — temporary CI rlib diagnostic
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
import json
import pathlib
import shutil
import sys

root = pathlib.Path(sys.argv[1])
out = pathlib.Path(sys.argv[2])
for path in (root / "cas" / "tmp").glob("deps-*/libmitts-*.rlib"):
    if path.is_file():
        shutil.copyfile(path, out / (path.parent.name + "-" + path.name))
for path in (root / "ac").rglob("*.json"):
    try:
        entry = json.loads(path.read_text())
    except (ValueError, OSError):
        continue
    if not isinstance(entry, dict):
        continue
    outputs = entry.get("outputs", [])
    selected = [item for item in outputs if isinstance(item, dict) and "libmitts-" in item.get("relative_path", "") and item.get("relative_path", "").endswith(".rlib")]
    for item in selected:
        digest = item.get("cas_hash", "")
        if len(digest) != 64 or any(ch not in "0123456789abcdef" for ch in digest):
            continue
        obj = root / "cas" / "objects" / digest
        if obj.is_file():
            shutil.copyfile(obj, out / (digest + ".rlib"))
            shutil.copyfile(path, out / (digest + ".json"))
