# Mitts Build — resource accounting tests.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

import os
from pathlib import Path
import sys
import tempfile
import unittest

from cmake_resources import footprint, measure


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux /proc and wait4")
class Resources(unittest.TestCase):
    def test_hard_links_and_external_symlinks(self):
        with tempfile.TemporaryDirectory() as root:
            build, cache = Path(root) / "build", Path(root) / "cache"
            build.mkdir()
            cache.mkdir()
            blob = cache / "blob"
            blob.write_bytes(b"data" * 8192)
            os.link(blob, build / "artifact")
            (cache / "parent").symlink_to(root)
            sizes = footprint(build, [cache])
            expected = sum(f.lstat().st_blocks * 512 for f in (build, blob, cache, cache / "parent"))
            self.assertEqual(sizes["total_bytes"], expected)
            self.assertEqual(sizes["build_bytes"] + sizes["cache_extra_bytes"], expected)

    def test_grandchildren_cpu_memory_and_io(self):
        with tempfile.TemporaryDirectory() as tmp:
            program = """import time
data = b'x' * (16 * 1024**2)
with open('output', 'wb') as f:
    f.write(data)
with open('output', 'rb') as f:
    f.read()
start = time.process_time()
while time.process_time() - start < .06:
    pass
time.sleep(.08)
"""
            parent = ("import sys, subprocess as sp; "
                      f"sp.run([sys.executable, '-c', {program!r}], check=True); "
                      "print('completed'); sys.exit(7)")
            result, metrics = measure([sys.executable, "-c", parent], cwd=tmp, build=tmp)
            self.assertEqual(result.returncode, 7)
            self.assertEqual(result.stdout.strip(), "completed")
            self.assertGreaterEqual(metrics["cpu_s"], .05)
            self.assertGreater(metrics["peak_tree_rss_bytes"], 16 * 1024**2)
            self.assertGreater(metrics["rss_samples"], 1)
            self.assertGreaterEqual(metrics["rchar"], 16 * 1024**2)
            self.assertGreaterEqual(metrics["wchar"], 16 * 1024**2)
            self.assertIsNotNone(metrics["write_bytes"])
            self.assertGreater(metrics["build_bytes"], 0)

    def test_large_output_cannot_block_wait(self):
        p, m = measure([sys.executable, "-c", "print('a'*2000000)"])
        self.assertEqual(p.returncode, 0)
        self.assertEqual(len(p.stdout), 2000001)
        self.assertGreater(m["wall_s"], 0)


if __name__ == "__main__":
    unittest.main()
