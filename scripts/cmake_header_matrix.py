#!/usr/bin/env python3
# Mitts Build — C++ public header edit benchmarks.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0

"""Compare portable modes with Ninja + ccache using tagged local clones.

Repeat --sources for directories containing repos named as in cmake_corpus.json.
Use a fresh --out. Build the consumer and its dependencies only. Check the API
and the header revision by running the consumer after every timed command.
"""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess as sp
import tarfile

from cmake_resources import measure

# Target, public header, consumer check, extra CMake options.
CASES = {
    "utfcpp": ("utf8cpp", "source/utf8.h",
               'std::string s = "abc"; return utf8::is_valid(s.begin(), s.end());', []),
    "expected": ("expected", "include/tl/expected.hpp",
                 'tl::expected<int, int> x(42); return x && *x == 42;', []),
    "robin-map": ("robin_map", "include/tsl/robin_map.h",
                  'tsl::robin_map<int, int> m; m[7] = 42; return m.at(7) == 42;', []),
    "unordered_dense": ("unordered_dense", "include/ankerl/unordered_dense.h",
                        'ankerl::unordered_dense::map<int, int> m; '
                        'm[7] = 42; return m.at(7) == 42;', []),
    "tinyobjloader": ("tinyobjloader", "tiny_obj_loader.h",
                      'tinyobj::ObjReader r; return r.ParseFromString("v 1 2 3\\n", "", {}) '
                      '&& r.GetAttrib().vertices.size() == 3;', []),
    "gflags": ("gflags_static", "src/gflags.h.in",
               'std::string value; return !gflags::GetCommandLineOption("missing_key", &value);',
               []),
    "crc32c": ("crc32c", "include/crc32c/crc32c.h",
               'return crc32c::Crc32c("123456789", 9) == 0xe3069283u;', []),
    "snappy": ("snappy", "snappy.h",
               'std::string a, b; snappy::Compress("abc", 3, &a); '
               'return snappy::Uncompress(a.data(), a.size(), &b) && b == "abc";', []),
    "double-conversion": ("double-conversion", "double-conversion/double-conversion.h",
                          'char buf[64]; double_conversion::StringBuilder out(buf, 64); '
                          'return double_conversion::DoubleToStringConverter::EcmaScriptConverter()'
                          '.ToShortest(1.25, &out) && std::string(out.Finalize()) == "1.25";',
                          ["-DBUILD_TESTING=OFF"]),
    "fast_float": ("fast_float", "include/fast_float/fast_float.h",
                   'double x = 0; const char s[] = "1.25"; '
                   'return fast_float::from_chars(s, s+4, x).ptr == s+4 && x == 1.25;', []),
    "jsoncpp": ("jsoncpp_static", "include/json/value.h",
                'return Json::Value(42).asInt() == 42;',
                ["-DJSONCPP_WITH_TESTS=OFF", "-DBUILD_OBJECT_LIBS=OFF"]),
    "yaml-cpp": ("yaml-cpp", "include/yaml-cpp/yaml.h",
                 'return YAML::Load("key: 42")["key"].as<int>() == 42;',
                 ["-DYAML_CPP_BUILD_TESTS=OFF", "-DYAML_CPP_BUILD_TOOLS=OFF"]),
    "re2": ("re2", "re2/re2.h", 'return RE2::FullMatch("abc42", "[a-z]+[0-9]+");', []),
    "leveldb": ("leveldb", "include/leveldb/status.h",
                'return leveldb::Status::NotFound("key").IsNotFound();', []),
    "cxxopts": ("cxxopts", "include/cxxopts.hpp",
                'int n = 0; cxxopts::value<int>(n)->parse("42"); return n == 42;', []),
    "flatbuffers": ("flatbuffers", "include/flatbuffers/flatbuffers.h",
                    'flatbuffers::FlatBufferBuilder b; b.Finish(b.CreateString("ok")); '
                    'return flatbuffers::GetRoot<flatbuffers::String>(b.GetBufferPointer())'
                    '->str() == "ok";', ["-DFLATBUFFERS_BUILD_FLATC=OFF"]),
}
ARMS = ("default", "adaptive", "ccache")


def prepare(args, project, repo, arm, revision):
    name = project["name"]
    target, header, check, extra = CASES[name]
    root = args.out / name / arm
    src, build = root / "src", root / "build"
    src.mkdir(parents=True)
    export = ["git", "-C", repo, "archive", revision]
    if name == "flatbuffers":
        # These unrelated docs and language tests contain links rejected by
        # Python's tar data filter. Keep the filter on for all build inputs.
        export += ["--", ".", ":(exclude)docs", ":(exclude)java", ":(exclude)tests/ts"]
    with sp.Popen(export, stdout=sp.PIPE) as git:
        with tarfile.open(fileobj=git.stdout, mode="r|") as archive:
            archive.extractall(src, filter="data")
        if git.wait():
            raise RuntimeError("failed to export " + revision)

    with (src / "CMakeLists.txt").open("a") as out:
        # The probe exports no symbols to plugins. Set the same policy for
        # its link across old and new upstream cmake_minimum_required values.
        out.write("\ncmake_policy(SET CMP0065 NEW)\n"
                  "add_executable(header_probe mitts_header_probe.cpp)\n"
                  f"target_link_libraries(header_probe PRIVATE {target})\n"
                  "target_compile_features(header_probe PRIVATE cxx_std_17)\n"
                  'set_target_properties(header_probe PROPERTIES '
                  'RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}")\n')
    # gflags configures its installed header from a template.
    include = ("gflags/gflags.h" if name == "gflags" else
               header.removeprefix("include/").removeprefix("source/"))
    (src / "mitts_header_probe.cpp").write_text(
        f'#include <{include}>\n#include <cstdio>\n#include <string>\n'
        f'static bool works() {{ {check} }}\n'
        'int main() { if (!works()) return 1; std::printf("%d\\n", MITTS_HEADER_REV); }\n')
    path = src / header
    original = path.read_bytes()
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("MITTS_", "CCACHE_", "MAKEFLAGS"))}
    env.update(CC="gcc", CXX="g++", LC_ALL="C", MITTS_CACHE_DIR=str(root / "cache"))
    flags = [*project["args"], *extra]
    jobs = f"-j{args.jobs}"
    if arm == "ccache":
        env.update(CCACHE_DIR=str(root / "cache"), CCACHE_BASEDIR=str(src),
                   CCACHE_CONFIGPATH=str(root / "ccache.conf"))
        (root / "ccache.conf").touch()
        flags += ["-DCMAKE_CXX_COMPILER_LAUNCHER=ccache", "-DCMAKE_C_COMPILER_LAUNCHER=ccache"]
        cmd = ["ninja", "-C", build, jobs, "header_probe"]
    else:
        if arm == "adaptive":
            env["MITTS_CMAKE_TRACE"] = "adaptive"
        cmd = [args.mitts, "cmake", "build", "--portable", "--linker=mitts",
               "-S", src, "-B", build, jobs, "--target", "header_probe"]
    with (root / "configure.log").open("w") as log:
        sp.run(["cmake", "-S", src, "-B", build, "-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release",
                "-DBUILD_SHARED_LIBS=OFF", "-DCMAKE_C_FLAGS=-fPIC", "-DCMAKE_CXX_FLAGS=-fPIC",
                *flags], env=env, cwd=src, stdout=log, stderr=sp.STDOUT, check=True)
    return src, build, path, original, env, cmd


def run(args, project):
    name = project["name"]
    repo = next(folder / name for folder in args.sources if (folder / name).is_dir())
    revision = sp.check_output(["git", "-C", repo, "rev-parse",
                                f"refs/tags/{project['tag']}^{{commit}}"], text=True).strip()
    setups = {arm: prepare(args, project, repo, arm, revision) for arm in ARMS}
    rows = []
    for i in range(args.edits + 1):
        start = i % len(ARMS)
        for arm in ARMS[start:] + ARMS[:start]:
            src, build, path, original, env, cmd = setups[arm]
            path.write_bytes(original + f"\n#define MITTS_HEADER_REV {i}\n".encode())
            stages = ["cold"] if i == 0 else ["edit"]
            if i > args.edits // 2:
                stages += ["repeat", "again"]
            for stage in stages:
                result, metrics = measure(cmd, cwd=src, env=env, build=build,
                                          caches=[src.parent / "cache"])
                log = src.parent / f"{i}-{stage}.log"
                log.write_text(result.stdout)
                if result.returncode:
                    raise RuntimeError(f"build failed, see {log}")
                actual = sp.check_output([build / "header_probe"], cwd=build, env=env).strip()
                if actual != str(i).encode():
                    raise RuntimeError(f"{name} {arm} expected revision {i}, got {actual!r}")
                rows.append(dict(project=name, commit=revision, arm=arm, phase=stage, iteration=i,
                                 preprocessed=result.stdout.count("(preprocessed)"), **metrics))
                (args.out / name / "results.json").write_text(json.dumps(rows, indent=2))
        if i in (0, args.edits):
            stage = "edit" if i else "cold"
            print(name, stage, {a: round(statistics.median(
                r["wall_s"] for r in rows if r["arm"] == a and r["phase"] == stage), 4)
                                for a in ARMS}, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sources", type=Path, action="append", required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--mitts", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=8)
    parser.add_argument("--edits", type=int, default=6)
    parser.add_argument("projects", nargs="*")
    args = parser.parse_args()
    args.out = args.out.resolve()
    args.mitts = args.mitts.resolve()
    names = args.projects or list(CASES)
    if args.edits < 1 or args.jobs < 1 or set(names) - CASES.keys():
        parser.error("expected positive counts and known projects: " + ", ".join(CASES))
    projects = json.loads(Path(__file__).with_name("cmake_corpus.json").read_text())["projects"]
    by_name = {p["name"]: p for p in projects}
    failed = []
    for name in names:
        try:
            run(args, by_name[name])
        except (OSError, StopIteration, RuntimeError, sp.CalledProcessError, tarfile.TarError) as e:
            failed.append(name)
            print(name, repr(e), flush=True)
    if failed:
        raise SystemExit("failed: " + ", ".join(failed))


if __name__ == "__main__":
    main()
