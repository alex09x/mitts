# Mitts Build — differential checks for CMake project configuration.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Collect unmodified CMakeLists.txt blobs from pinned GitHub source archives."""
import hashlib
import json
from pathlib import Path
import sys
import tarfile
import urllib.request

PINS = """Kitware/CMake 2803b0fd98c2b0e000d36ef834cf5c2d4992e653
zephyrproject-rtos/zephyr 413b789deb391d3a37d06b463288a5fe765ee57e
qt/qtbase 25986746947798e1a22d0830d3bcb11a55fcd3ae
qt/qtdeclarative 47ecb4fa226253c1ac85be8130ba905f95318f36
espressif/esp-idf 8c750b088c7cd857d079c0eeb495da199b359461
llvm/llvm-project 87f0227cb60147a26a1eeb4fb06e3b505e9c7261"""


def collect(root):
    blobs = root / "blobs"
    blobs.mkdir(parents=True, exist_ok=True)
    for pin in PINS.splitlines():
        repo, commit = pin.split()
        index = root / (commit + ".json")
        if index.exists():
            continue
        files = {}
        url = f"https://codeload.github.com/{repo}/tar.gz/{commit}"
        with urllib.request.urlopen(url, timeout=120) as response:
            with tarfile.open(fileobj=response, mode="r|gz") as tar:
                for item in tar:
                    if not item.isfile() or not item.name.endswith("/CMakeLists.txt"):
                        continue
                    if not 0 < item.size <= 2**20:
                        continue
                    data = tar.extractfile(item).read()
                    digest = hashlib.sha256(data).hexdigest()
                    (blobs / digest).write_bytes(data)
                    files[item.name.split("/", 1)[1]] = digest
        index.write_text(json.dumps({"repo": repo, "commit": commit, "files": files}))
        print(repo, len(files), len(set(files.values())), flush=True)


if __name__ == "__main__":
    collect(Path(sys.argv[1]))
