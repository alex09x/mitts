# Mitts Build — resource accounting for Linux CMake benchmarks.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Measure a single command and the children it waits for, without host totals."""

import os
from pathlib import Path
import stat
import subprocess as sp
import sys
import threading
import time


def footprint(build, caches):
    """Count blocks after timing. A shared inode is charged once, to the build first."""
    seen = set()

    def allocated(roots):
        total = 0
        stack = list(roots)
        while stack:
            item = stack.pop()
            try:
                info = os.lstat(item)
                key = (info.st_dev, info.st_ino)
                if key in seen:
                    continue
                seen.add(key)
                total += info.st_blocks * 512
                if stat.S_ISDIR(info.st_mode):
                    with os.scandir(item) as entries:
                        stack.extend(e.path for e in entries)
            except FileNotFoundError:
                continue
        return total

    try:
        outputs = allocated([build])
        cache = allocated(caches)
    except (OSError, AttributeError):
        return {"build_bytes": None, "cache_extra_bytes": None, "total_bytes": None}
    return {"build_bytes": outputs, "cache_extra_bytes": cache, "total_bytes": outputs + cache}


def io_counts(handle):
    # Read after the child exits but BEFORE wait4 reaps it. Linux folds waited
    # descendants into these counts. Summing live /proc/*/io would double-count.
    try:
        lines = handle.read().splitlines() if handle else []
        data = {k: int(v) for k, v in (s.split(":") for s in lines)}
    except (OSError, ValueError):
        data = {}
    return {key: data.get(key) for key in (
        "rchar", "wchar", "syscr", "syscw", "read_bytes", "write_bytes",
        "cancelled_write_bytes")}


def tree_rss(pid):
    # A worker thread can spawn its own compiler. Look at every task's children.
    pending, visited = [str(pid)], set()
    rss, counts = {}, {}
    page_size = os.sysconf("SC_PAGE_SIZE")
    while pending:
        child = pending.pop()
        if child in visited:
            continue
        visited.add(child)
        base = f"/proc/{child}"
        try:
            with open(base + "/stat", errors="replace") as f:
                name, fields = f.read().rsplit(") ", 1)
            group = "driver" if child == str(pid) else name.split("(", 1)[1]
            # After pid and (comm), rss (field 24) is at index 21.
            rss[group] = rss.get(group, 0) + int(fields.split()[21]) * page_size
            counts[group] = counts.get(group, 0) + 1
            for thread in os.listdir(base + "/task"):
                try:
                    with open(f"{base}/task/{thread}/children") as f:
                        pending.extend(f.read().split())
                except OSError:
                    continue
        except (OSError, IndexError, ValueError):
            continue
    return rss, counts


def driver_cpu(pid):
    # Read utime and stime before reaping. Exclude cutime and cstime.
    try:
        with open(f"/proc/{pid}/stat", errors="replace") as f:
            fields = f.read().rsplit(") ", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    except (OSError, ValueError, IndexError):
        return None


def measure(cmd, *, cwd=None, env=None, build=None, caches=(), interval=0.01):
    """Return CompletedProcess (combined output) and a JSON-ready measurement."""
    if not sys.platform.startswith("linux"):
        start = time.perf_counter()
        result = sp.run(cmd, cwd=cwd, env=env, stdout=sp.PIPE, stderr=sp.STDOUT,
                        text=True, errors="replace")
        return result, {"wall_s": time.perf_counter() - start, "accounting": "wall-only"}

    output = bytearray()
    stop = threading.Event()
    peak = samples = driver_peak = 0
    peak_detail = {}

    def read_output():
        while chunk := process.stdout.read(65536):
            output.extend(chunk)

    def sample():
        nonlocal peak, samples, driver_peak, peak_detail
        while not stop.is_set():
            groups, counts = tree_rss(process.pid)
            driver_peak = max(driver_peak, groups.get("driver", 0))
            total = sum(groups.values())
            if total > peak:
                peak = total
                peak_detail = dict(t=round(time.perf_counter() - start, 3), counts=counts, bytes=groups)
            samples += 1
            stop.wait(interval)

    start = time.perf_counter()
    with sp.Popen(cmd, cwd=cwd, env=env, stdout=sp.PIPE, stderr=sp.STDOUT) as process:
        # Opening /proc/<pid>/io after exit can be denied even to the parent.
        # Hold the descriptor while the child runs and read it only at exit.
        try:
            handle = open(f"/proc/{process.pid}/io")
        except OSError:
            handle = None
        reader = threading.Thread(target=read_output)
        sampler = threading.Thread(target=sample)
        reader.start()
        sampler.start()
        try:
            os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
            wall = time.perf_counter() - start
            stop.set()
            io = io_counts(handle)
            own_cpu = driver_cpu(process.pid)
            _, status, usage = os.wait4(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)
        finally:
            stop.set()
            if handle:
                handle.close()
            sampler.join()
            reader.join()
    cpu = usage.ru_utime + usage.ru_stime
    single = usage.ru_maxrss * 1024
    metrics = dict(accounting="linux-wait4-proc", wall_s=round(wall, 6),
                   user_s=round(usage.ru_utime, 6), system_s=round(usage.ru_stime, 6),
                   cpu_s=round(cpu, 6), avg_cores=round(cpu / wall, 3),
                   peak_process_rss_bytes=single, peak_tree_rss_bytes=max(single, peak),
                   sampled_peak=peak_detail, peak_driver_rss_bytes=driver_peak, driver_cpu_s=own_cpu,
                   rss_samples=samples, sample_interval_ms=interval * 1000,
                   major_faults=usage.ru_majflt, minor_faults=usage.ru_minflt,
                   input_blocks=usage.ru_inblock, output_blocks=usage.ru_oublock, **io)
    if build is not None:
        metrics.update(footprint(build, caches))
    return sp.CompletedProcess(cmd, process.returncode, output.decode(errors="replace")), metrics
