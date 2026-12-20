# CMake projects (experimental)

`mitts cmake build` builds a CMake C/C++ project and keeps its compiles, static libraries,
shared libraries and executables in the Mitts cache. It is an experiment: Linux only, and
the command may change. The design and the plan are in
[decisions/0003-cmake-adapter.md](decisions/0003-cmake-adapter.md).

```sh
mitts cmake build                                   # source ., build directory ./build
mitts cmake build -S . -B build -- -DCMAKE_BUILD_TYPE=Release
mitts cmake build -B build --target fmt -j 16
mitts cmake build -B build -j 32
mitts cmake build -B build --linker=mitts -v
mitts cmake build -v                                # commands, and why an edge ran uncached
```

## How Mitts chooses when to preprocess

Run `mitts cmake build` for both clean builds and edits. When the selected
targets have at least 32 compile steps without local records, Mitts defers
the extra GCC `-E` pass for new objects with no cache history. The compiler
still runs the original command and writes dependencies with `-MD`. Exact
cache hits and reverts work immediately.

The first edit can require recompilation even if the change only affects
an unused macro. On that miss Mitts indexes the new preprocessed code.
Later edits can reuse it. Smaller builds and `--portable` builds start
indexing on the first compile. S3 readers check the compiler inputs before
compiling to find remote results. Use `-v` to see when indexing is deferred.

The optional `--single-pass` override skips text indexing even on edits.
With S3 reads enabled, a local miss can still need a dependency scan.
Mitts never restores objects by preprocessed text when source columns can
affect the result through `std::source_location`.

`--single-pass` cannot be combined with `--portable` or `--no-cache`.
Depfiles list only the headers the compiler read. If a depfile lists
`fallback/api/value.h` and a new `first/api/value.h` takes precedence,
Mitts checks that path before reusing the object.

For literal `__has_include` tests in the source file, Mitts checks
whether the named file exists beside the source or in an explicit
include directory. This cannot reconstruct every compiler search.
For macro-generated paths or nested optional includes inside headers,
use `--portable` with GCC search tracing or start with an empty build
directory and cache.

## How it works

1. The first build configures the project with `cmake -G Ninja` (arguments after `--` go
   to that configure). Ninja does not need to be installed: without it, CMake's make program
   is a small script in `build/.mitts/bin` that runs `mitts cmake ninja`, so configure checks
   and `cmake --build build` also go through Mitts.
2. Mitts reads `build.ninja` and runs the graph itself, as Ninja would.
3. A compile, archive or link whose inputs did not change is skipped. Otherwise Mitts looks
   up its key in the cache and restores the outputs, or runs the command and stores them.
4. When a `CMakeLists.txt` changes, CMake's own rule configures again before the build.

Two Mitts builds in the same directory take turns, including the first
configure. Use separate build directories for different configurations.

You can also point `MITTS_CMAKE` at Wefti's `bin/cmake` compatibility command.
Use a fresh build directory when switching generators or enabling Mitts Link.
See [Comparing CMake and Wefti](cmake-diff.md) for the offline test procedure.

## What makes a cache key

| Edge | Key |
|---|---|
| Compile | command, source, compiler (driver, `cc1`/`cc1plus`, `--version`), environment such as `CPATH`, literal optional header checks, and every header the compiler reported with `-MD` |
| Static library | command, every object, the archiver |
| Link | command, every object and library on the line (`-l` resolved as the linker would), the C runtime files and the linker |

By default keys include the build directory. Removing and recreating that directory
at the same path, switching branches or reverting a change can reuse the cache.

## Reuse objects in another checkout

Enable `--portable` in both checkouts and share a local cache or an S3 prefix.
This changes the paths visible through `__FILE__` for eligible compiles.

```sh
mitts cmake build -S first -B first/build --portable --linker=mitts -- -DCMAKE_BUILD_TYPE=Release
mitts cmake build -S second -B second/build --portable --linker=mitts -- -DCMAKE_BUILD_TYPE=Release
```

Mitts uses GCC's `-ffile-prefix-map` to map source and build paths to
`/mitts/src/` and `/mitts/build/`. It checks the compiler, flags, preprocessed
text and dependency contents in the receiving checkout, verifies the object
digest and writes a local depfile. The log labels these hits `portable`.
An archive can travel if all its inputs and names are relative and its
command contains no checkout paths. Links keep their directory-specific keys.

Start with native system GCC or G++ on Linux and an out-of-source build.
The restrictions below for preprocessing also apply here. Unsupported
commands and objects containing checkout paths can prevent reuse.

## Share the CMake cache through S3

Use [the S3 settings](s3-cache.md) for the bucket, region, prefix, endpoint
and credentials. The default is off. On a trusted builder, run

```sh
MITTS_S3_MODE=write-only mitts cmake build --portable -v
```

On another machine with a matching toolchain and read access, run

```sh
MITTS_S3_MODE=read-only mitts cmake build --portable -v
```

Use `read-write` for both roles. `--no-cache` bypasses S3. A writer sends
the outputs it stores for C and C++ compiles, archives and links, including
objects, depfiles, static and shared libraries, and executables. Enabling
writes on a warm build also publishes existing results for selected targets.
Mitts never scans unrelated projects for uploads. The build graph, local
file stamps and compiler search observations stay on the machine.

The reader computes its own action key. On a local miss it may ask the
compiler for a dependency list even with `--single-pass`. A portable hit
uses the receiving checkout's dependencies. An exact hit requires matching
paths. A new directory can therefore reuse objects and still need a link.
The verbose summary counts action records, including alternative keys for
identical outputs.

Only share a private prefix with trusted producers and consumers. Binaries,
depfiles and diagnostics can contain project paths or other private data.
Anyone with write access can supply executable code. The client checks
the action key, output layout, lengths and SHA-256 digests before making
the local action available. Missing or invalid objects and network errors
fall back to a local build.

### Source roots

For a repository with several CMake projects, set `MITTS_CMAKE_SOURCE_ROOT`
to the absolute path of the checkout. For example, LLVM configures from
`llvm/` and compiles files under its sibling `clang/`. Run this from the
repository root after configuring the build directory.

```sh
MITTS_CMAKE_SOURCE_ROOT="$(pwd -P)" mitts cmake build --portable -S llvm -B build --target clang-format
```

With that setting, `__FILE__` can expand to `/mitts/src/clang/…` or
`/mitts/src/llvm/…`. Without it the source map starts at the CMake project.
The chosen directory must contain the project. The filesystem root is
rejected. Output names still need to match across checkouts.

Unity builds sometimes generate a file full of absolute `#include` paths.
If only the checkout prefix changes, Mitts can reuse a warning-free object
after GCC preprocesses the new file and confirms the same program and
tracked includes. A file that uses clock macros such as `__TIME__` stays
local in portable mode. Mitts can leave its existing object in place when
the command, dependencies, traced search and object still match. Removing
the object forces another compilation.

On Linux, when `/usr/bin/strace` is available, Mitts can record the file lookups
of its own GCC preprocessing pass. That includes paths where GCC found no
header. The first build pays for tracing. A new checkout can then skip
preprocessing when the recorded search still matches, the input hashes agree
and the cached object passes verification. The log calls this a
`direct portable` hit. A new header earlier in the include path triggers
a fresh check.

Mitts reads the trace through a pipe. The local cache retains search paths
and tool metadata. Set
`MITTS_CMAKE_TRACE=off` to disable recording and direct lookup. Missing,
blocked or unsupported tracing falls back to preprocessing. Mitts can replay
plain GCC warnings that name the source file, rebasing the location to the
receiving checkout. If the diagnostic format is unfamiliar, the compiler
runs locally so the user still sees the warning.

## Editing shared headers

If you rebuild after each edit, try `MITTS_CMAKE_TRACE=adaptive` with
`--portable`. When a previously tracked input changes and the command stays
the same, Mitts can skip tracing and ask GCC to preprocess the source again.
It still checks which headers GCC selected. The first repeat without edits
may take longer because Mitts records the search then. By default Mitts
records it during the edit build, so the next checkout can reuse it right away.

For a direct system GCC or G++ object build on Linux, Mitts can keep the local
object when an edited header leaves the preprocessed source unchanged. The first
eligible compile costs an extra preprocessing pass. After a header change, Mitts
checks the preprocessed bytes with line markers, the dependency list, the original
command and toolchain key, and the object digest. The build log labels this reuse
`preprocessed` and includes it in the cache count.

This check needs a previous local compile. Debug builds with `-g`, `-g1`, `-g2`,
`-ggdb` or `-gdwarf-N` qualify; `-g3` (macro records) and `-gsplit-dwarf` do not.
It skips launchers, unknown flags and builds with `--no-cache`.

With `--portable` the shared cache key covers the command, the compiler and the
preprocessed code with its line markers, but not the bytes of each header, as
in ccache's preprocessor mode. A header edit that leaves the preprocessed code
and its line numbers unchanged, such as new text inside a comment or an unused
macro, can then restore objects stored for another commit or checkout. The direct lookup, which skips preprocessing, still
requires every recorded header to match byte for byte. If preprocessing fails, the compiler runs
normally so the project gets its usual diagnostic.

## What runs uncached

Custom commands and code generators, compiles behind a launcher (`ccache`, `clang-tidy`),
compiles with `-MMD`, links with pre- or post-build steps, commands with shell expansions or
redirections, and PCH, C++20 modules and `dyndep`. Ninja's rules decide when they run: a
missing output, a newer input, or a changed command. `-v` prints the reason per edge.

## Try Mitts Link on Linux

Pass `--linker=mitts` on each build to link executables, shared libraries and modules
through the project's compiler driver. Install the matching `mitts-link` alongside
`mitts` or on `PATH`. Without the flag the project keeps its usual linker. CMake's
configure probes and custom commands keep their original tools in either mode.

On Linux x86-64 this mode adds `-fPIC` to direct C and C++ compiles that need it.
This lets the code access imported data such as `stderr` without copy relocations.
Switching modes can recompile those objects once. Changing the linker binary
invalidates links while compatible object files remain reusable.

Start with a native GCC or G++ build. You can also let ccache handle C++
compilation while Mitts schedules the graph and caches archives and links.
Use a fresh build directory for the first configure.

```sh
mitts cmake build -B build-ccache --linker=mitts -j8 -- \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_COMPILER_LAUNCHER=ccache
```

Parallel builds start longer ready compiles first, based on the last measured
compile time or source size when no timing is available. A cache restore
does not replace a compilation time. Use `-j1` for serial execution.

Linker overrides, LTO, response files and other compiler launchers are outside
this mode's scope. A linker error fails the build.
Use `-v` to inspect the commands. GCC looks for the private copy of Mitts Link
under the name `ld.bfd` in the directory passed via `-B`.

## Not yet

Windows and macOS, portable archive and link keys, cross-compilation,
`cmake --install`, and CTest integration.

## Measure an edit cycle

Use [cmake_edit_cycle.py](../scripts/cmake_edit_cycle.py) with trusted local
Git repositories containing the tags in the script. It exports disposable copies,
adds a consumer and checks its output after each build. Configuration is timed
separately. The final copy runs the upstream tests with CTest.

```sh
python3 scripts/cmake_edit_cycle.py --sources /path/to/repos --project fmt \
  --mitts /path/to/experimental/mitts --out /tmp/fmt-study --jobs 8 --trials 3
```

Each trial needs a new output directory per variant. The header edit changes
a public version constant used by the consumer. It does not change every
translation unit's preprocessed code. A change to a widely used inline
function can cost much more.

### CPU, memory and disk measurements

On Linux, `scripts/cmake_benchmark.py` and `scripts/cmake_edit_cycle.py`
record a `resources` object per measured command. The edit cycle indexes
these objects by stage in `result.json`. The corpus runner writes JSONL and
prints a resource table with `--summarize FILE`. Existing time fields remain
available. On other systems the measurement reports wall time only.

| Fields | Interpretation |
|---|---|
| `wall_s`, `user_s`, `system_s`, `cpu_s` | Elapsed seconds and CPU seconds from Linux wait4 for the command and children it waited for. |
| `avg_cores` | CPU seconds divided by wall seconds. Eight fully busy threads for one second use about eight CPU seconds. |
| `peak_process_rss_bytes` | Largest individual process RSS reported by wait4. |
| `peak_tree_rss_bytes`, `rss_samples` | Largest sampled sum of resident process sizes, floored at the largest single process. Samples every 10 ms can miss short peaks and count shared memory more than once. |
| `rchar`, `wchar`, `syscr`, `syscw` | Bytes and calls for read/write operations, including pipes and cached reads. |
| `read_bytes`, `write_bytes`, `cancelled_write_bytes` | Linux storage I/O counters for this command. A warm page cache can yield zero disk reads. Writes include dirty pages that can be discarded before writeback. Cancellations can include pages dirtied by another process. Missing counters are null. |
| `build_bytes`, `cache_extra_bytes`, `total_bytes` | Allocated blocks after each stage for the current build directory and its configured caches. Each inode counts once, build directory first. Reflinks can still share blocks. |

Timing excludes the disk usage scan. The scan counts existing cache data
too, so compare equally populated caches. Do not sum consecutive size
snapshots. The numbers describe the workload, not device-level traffic or
exclusive physical space. Background daemons outside the command tree are
not included.

## Larger build benchmarks

`scripts/cmake_scale.py` builds the DuckDB 1.1.3 shell or LLVM 18.1.8's
`clang-format` target on Linux. Supply a clone containing the pinned commit
and a fresh output path for each run. Put GCC, CMake, Ninja and ccache on
PATH. Use a Mitts executable built from this branch.

```sh
python3 scripts/cmake_scale.py duck --repo /path/to/duckdb --out /path/to/duck-run --mitts /path/to/mitts
python3 scripts/cmake_scale.py llvm --repo /path/to/llvm-project --out /path/to/llvm-run --mitts /path/to/mitts
```

Each run creates detached worktrees and separate caches. It times the
first build, a version-string edit, the revert and a second checkout.
The script runs a SQL query or formats C++ after each build and checks
the binary's version. Configuration and these checks run outside the timer.
The output directory retains the worktrees, logs, counters and caches.
