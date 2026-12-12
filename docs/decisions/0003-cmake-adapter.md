# 0003: CMake projects, experimental (Linux first)

Status: accepted by the owner on 2026-12-12 as an experiment ("super-experimental, Linux only
for now"). Nothing here is stable; the command may change or go away.

## Goal

`mitts cmake build` builds a CMake C/C++ project with Mitts' scheduler and shared cache:
every compile and every library or executable whose inputs did not change comes from the
store, in any build directory, clone or CI runner that shares the cache. Later, Mitts Link
links the result.

## What Mitts reads

A `CMakeLists.txt` is a program (conditions, loops, functions, `find_package`, probes of the
system), not a declaration like `Cargo.toml`; only CMake can evaluate it. Mitts does not
parse it. CMake configures the project as usual with the Ninja generator, and Mitts reads
the result, which is complete and documented:

- `build.ninja` (and its `include`/`subninja` files): every action with its exact command,
  explicit, implicit and order-only inputs, outputs, depfile, pool and description;
- later, the CMake File API (codemodel v2) for target names, kinds and languages.

Mitts then executes the graph itself instead of Ninja. Ninja does not need to be installed:
when it is missing, configure gets a stub `ninja` that only answers `--version`, so CMake
accepts the generator.

## Caching rules

The design invariants of the repository apply: a hit needs every input tracked; anything
Mitts cannot account for runs uncached, never "unchanged".

| Action (CMake rule) | Cached | Key |
|---|---|---|
| C/C++ compile (`C_COMPILER__*`, `CXX_COMPILER__*`) | yes | expanded command, source content, compiler identity, relevant environment; then the headers the compiler reported in its depfile, matched through an action manifest (as ccache's direct mode) |
| Static library (`*_STATIC_LIBRARY_LINKER__*`) | yes | command, content of every input object, archiver identity |
| Executable / shared library link (`*_EXECUTABLE_LINKER__*`, `*_SHARED_LIBRARY_LINKER__*`, `*_MODULE_LIBRARY_LINKER__*`) | yes, unless the link line names a library Mitts cannot hash (`-lname`) | command, content of every input and of every absolute-path library, linker driver identity, the C runtime files of the toolchain |
| Custom commands, code generators, `RERUN_CMAKE`, anything else | no | runs when an output is missing, an input is newer, or the command changed (Ninja's rules) |
| PCH, C++20 modules, `dyndep` | not supported in the first step | — |

Compiler identity: the content of the compiler driver, of the compiler proper it runs
(`-print-prog-name=cc1`/`cc1plus`) and its `--version` output. Environment in the key:
`CPATH`, `C_INCLUDE_PATH`, `CPLUS_INCLUDE_PATH`, `OBJC_INCLUDE_PATH`, `LIBRARY_PATH`,
`GCC_EXEC_PREFIX`, `COMPILER_PATH`, `SOURCE_DATE_EPOCH`, `LANG`, `LC_ALL`.

Outputs (objects, depfiles, archives, binaries) go to the content-addressed store; entries go
to the action cache, so `mitts gc` sees them like Rust units.

## Up-to-date checks

Each build directory keeps `.mitts/cmake-state.json`: the key each output was last built
from and a stat memo (size, mtime, inode → content hash), so a no-op build hashes nothing it
already knows. An edge is skipped when its outputs exist and its key is unchanged.

## Steps

1. **Executor, no cache.** Ninja parser (variables and scopes, rules, `build`, `include`,
   `subninja`, `default`, `pool`, `phony`, escapes), graph, parallel scheduler with `-j` and
   pools (`console` runs alone), Ninja-style output. Acceptance: on the corpus, the outputs
   Mitts builds run the same as CMake's own build.
2. **Action cache** for compiles, archives and links with the rules above; state file;
   warm/cold/changed-input tests (touch a header, change a define, change the compiler).
3. **Path independence**: keys with the source and build directories replaced by
   placeholders, so another clone or build directory hits; debug info that embeds paths is
   remapped with `-ffile-prefix-map` only when the project already uses it, otherwise the
   key stays path-dependent.
4. **Mitts Link** for C++ links: probe the corpus, fill the gaps it lists (version scripts
   with versions and globs, `init_priority` sorting, driver flags), then `--linker=mitts`.
5. **CI**: the Setup Mitts action caches CMake builds as it caches Rust ones.
6. Measurements on the corpus (cold, warm no-op, warm after one header change, other build
   directory) against `cmake --build` with Ninja and with ccache. No speed claims before.

Corpus: fmt, spdlog, googletest, abseil-cpp, zstd, json (nlohmann), protobuf, re2, leveldb,
opencv (subset), LLVM (subset).

## Command

```
mitts cmake build [-S SRC] [-B BUILD] [--target NAME]... [-j N] [--cache-dir DIR] [--no-cache]
                  [-v] [-- CMAKE_CONFIGURE_ARGS...]
```

Defaults: `-S .`, `-B build`. Configure runs when `BUILD/build.ninja` is missing; later the
graph's own `RERUN_CMAKE` edge reconfigures when a `CMakeLists.txt` changes.

## Out of scope for now

Windows and macOS, Makefile and IDE generators, `cmake --install`, CTest, ExternalProject
sub-builds (they run uncached as custom commands).
