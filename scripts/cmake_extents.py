# Mitts Build — measure shared extents after a CMake benchmark.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Run after all timed builds on Linux XFS. Pass build and cache directories.

Count allocated blocks once per inode, then subtract overlapping physical
ranges on the same device. FIEMAP_FLAG_SYNC can change subsequent timings.
Only use on quiescent benchmark trees. This measures filesystem allocation,
not lower-layer deduplication or the amount freed by deleting the trees.
"""

import json
import os
import stat
import struct
import sys


def overlap(ranges):
    previous = None
    end = shared = 0
    for device, start, stop in sorted(ranges):
        if previous != device:
            previous, end = device, 0
        shared += max(0, min(end, stop) - start)
        end = max(end, stop)
    return shared


def mapped(file, device):
    import fcntl

    # linux/fiemap.h, FS_IOC_FIEMAP on x86-64. Iterate fragmented files.
    header = struct.Struct("=QQIIII")
    extent = struct.Struct("=QQQQQIIII")
    count = 64
    offset = 0
    while True:
        buf = bytearray(header.size + count * extent.size)
        header.pack_into(buf, 0, offset, (1 << 64) - 1 - offset, 1, 0, count, 0)
        fcntl.ioctl(file, 0xC020660B, buf)
        n = header.unpack_from(buf)[3]
        if not n:
            return
        for i in range(n):
            logical, physical, length, _, _, flags, *_ = extent.unpack_from(
                buf, header.size + i * extent.size)
            # LAST, UNWRITTEN, MERGED and SHARED have usable physical ranges.
            if flags & ~0x3801 or not physical or logical + length <= offset:
                raise ValueError(f"unusable file mapping for {file.name}")
            yield device, physical, physical + length
            offset = logical + length
        if flags & 1:
            return


def allocation(roots):
    if sys.platform != "linux" or os.uname().machine != "x86_64":
        raise ValueError("requires Linux x86-64 FIEMAP")
    seen = set()
    ranges = []
    allocated = 0
    stack = list(roots)
    while stack:
        path = stack.pop()
        meta = os.lstat(path)
        identity = (meta.st_dev, meta.st_ino)
        if identity in seen:
            continue
        seen.add(identity)
        if stat.S_ISDIR(meta.st_mode):
            with os.scandir(path) as entries:
                stack.extend(entry.path for entry in entries)
        elif stat.S_ISREG(meta.st_mode) and meta.st_size:
            with open(path, "rb") as file:
                ranges.extend(mapped(file, meta.st_dev))
                meta = os.fstat(file.fileno())
        allocated += meta.st_blocks * 512
    repeated = overlap(ranges)
    if repeated > allocated:
        raise ValueError("mapped ranges exceed allocated space")
    return dict(allocated_bytes=allocated, repeated_bytes=repeated,
                unique_bytes=allocated - repeated)


if __name__ == "__main__":
    if not sys.argv[1:]:
        sys.exit("usage: cmake_extents.py BUILD [BUILD ...] CACHE")
    print(json.dumps(allocation(sys.argv[1:])))
