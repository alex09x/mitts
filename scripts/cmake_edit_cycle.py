# Mitts Build — C++ edit-to-executable study.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Time real C++ library rebuilds and verify a linked consumer after each edit."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
from cmake_resources import measure as measure_resources

ARMS = ["ninja", "ccache", "mitts", "link", "make", "link-ccache", "portable"]
PROJECTS = {
    "pugixml": ("v1.14", "src/pugixml.cpp", "src/pugixml.hpp",
                "MITTS_HEADER_REVISION 1", "MITTS_HEADER_REVISION 2",
                "MITTS_HEADER_REVISION", "pugixml", ["-DPUGIXML_BUILD_TESTS=ON"]),
    "tinyxml2": ("10.0.0", "tinyxml2.cpp", "tinyxml2.h",
                 "TIXML2_PATCH_VERSION = 0", "TIXML2_PATCH_VERSION = 1",
                 "TIXML2_PATCH_VERSION", "tinyxml2", ["-Dtinyxml2_BUILD_TESTING=ON"]),
    "fmt": ("11.1.4", "src/format.cc", "include/fmt/base.h",
            "FMT_VERSION 110104", "FMT_VERSION 110105",
            "FMT_VERSION", "fmt", ["-DFMT_TEST=ON", "-DFMT_DOC=OFF"]),
}


def prepare(repo, dst, name):
    tag, unit, header, old, new, version, lib, flags = PROJECTS[name]
    revision = sp.check_output(["git", "-C", repo, "rev-parse", f"refs/tags/{tag}^{{commit}}"],
                               text=True).strip()
    dst.mkdir()
    with sp.Popen(["git", "-C", repo, "archive", revision], stdout=sp.PIPE) as archive:
        sp.run(["tar", "-xf", "-", "-C", dst], stdin=archive.stdout, check=True)
        if archive.wait():
            raise RuntimeError("git archive failed")
    # A consumer makes both the library implementation and the public header observable.
    with (dst / "CMakeLists.txt").open("a") as out:
        out.write("\nadd_executable(edit_probe edit_probe.cpp)\n"
                  f"target_link_libraries(edit_probe PRIVATE {lib})\n"
                  'set_target_properties(edit_probe PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}")\n')
    include = header.removeprefix("include/").removeprefix("src/")
    (dst / "edit_probe.cpp").write_text(
        f'#include <{include}>\n#include <cstdio>\nextern "C" int revision();\n'
        f'int main() {{ std::printf("%d:%d\\n", revision(), {version}); }}\n')
    cpp = dst / unit
    definition = b'\nextern "C" int revision() { return 1; }\n'
    if name == "pugixml":
        # Upstream test_version.cpp enforces the actual release version.
        with (dst / header).open("a") as out:
            out.write(f"\n#define {old}\n")
        # Two header-only tests include the implementation as well.
        definition = b"\n#ifndef PUGIXML_HEADER_ONLY\n" + definition + b"#endif\n"
    cpp.write_bytes(cpp.read_bytes() + definition)
    return revision, cpp, dst / header, old, new, flags


def study(args, arm, trial):
    name = args.project
    root = args.out / f"{name}-{trial}-{arm}"
    root.mkdir(parents=True)
    src, build = root / "src", root / "build"
    revision, cpp, header, old, new, flags = prepare(args.sources / name, src, name)
    env = dict(os.environ, CC="gcc", CXX="g++", LC_ALL="C",
               CCACHE_DIR=str(root / "ccache"), MITTS_CACHE_DIR=str(root / "cache"),
               CCACHE_CONFIGPATH=str(root / "ccache.conf"))
    (root / "ccache.conf").touch()
    generator = "Unix Makefiles" if arm == "make" else "Ninja"
    if arm in ("ccache", "link-ccache"):
        flags = flags + ["-DCMAKE_CXX_COMPILER_LAUNCHER=ccache",
                         "-DCMAKE_C_COMPILER_LAUNCHER=ccache"]
    common = ["-DCMAKE_BUILD_TYPE=Release", "-DBUILD_SHARED_LIBS=OFF",
              "-DCMAKE_C_FLAGS=-fPIC", "-DCMAKE_CXX_FLAGS=-fPIC", *flags]
    jobs = f"-j{args.jobs}"

    def timed(stage, argv):
        log = root / (stage + ".log")
        result, resources = measure_resources(argv, cwd=src, env=env, build=build,
                                              caches=[root / "cache", root / "ccache"])
        log.write_text(result.stdout)
        record["resources"][stage] = resources
        if result.returncode:
            raise RuntimeError(f"{stage} failed, see {log}")
        return resources["wall_s"]

    record = {"project": name, "commit": revision, "arm": arm, "trial": trial,
              "jobs": args.jobs, "seconds": {}, "output": {}, "resources": {}}

    def measure(stage, code, ver):
        if arm in ("mitts", "link", "link-ccache", "portable"):
            cmd = [args.mitts, "cmake", "build", "-S", src, "-B", build, jobs]
            if arm in ("link", "link-ccache", "portable"):
                cmd.append("--linker=mitts")
            if arm == "portable":
                cmd.append("--portable")
        else:
            cmd = ["make" if arm == "make" else "ninja", "-C", build, jobs]
        record["seconds"][stage] = timed(stage, cmd)
        value = sp.check_output([build / "edit_probe"], cwd=build, env=env, text=True).strip()
        expected = f"{code}:{ver.split()[-1]}"
        if value != expected:
            raise RuntimeError(f"{stage} returned {value}, expected {expected}")
        record["output"][stage] = value

    def configure(stage):
        record["seconds"][stage] = timed(stage, ["cmake", "-S", src, "-B", build,
                                                  "-G", generator, *common])

    configure("configure")
    measure("cold", 1, old)
    orig, public = cpp.read_bytes(), header.read_bytes()
    cpp.write_bytes(orig.replace(b"int revision() { return 1;", b"int revision() { return 2;"))
    measure("cpp", 2, old)
    header.write_bytes(public.replace(old.encode(), new.encode()))
    measure("header", 2, new)
    cpp.write_bytes(orig)
    header.write_bytes(public)
    measure("revert", 1, old)
    shutil.copytree(src, root / "other")
    src, build = root / "other", root / "other-build"
    configure("configure_other")
    measure("other_checkout", 1, old)
    timed("ctest", ["ctest", "--test-dir", build, jobs, "--output-on-failure", "--no-tests=error"])
    (root / "result.json").write_text(json.dumps(record, indent=2))
    print(json.dumps(record["seconds"]), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sources", type=Path, required=True)
    parser.add_argument("--mitts", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--project", choices=PROJECTS, required=True)
    parser.add_argument("--jobs", type=int, default=8)
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--arms", nargs="+", choices=ARMS, default=ARMS)
    options = parser.parse_args()
    options.out = options.out.resolve()
    options.mitts = options.mitts.resolve()
    for i in range(options.trials):
        for variant in options.arms[i % len(options.arms):] + options.arms[:i % len(options.arms)]:
            print(options.project, i, variant, flush=True)
            study(options, variant, i)
