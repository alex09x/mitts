# Cache size, cleanup and compiler wrappers

## Upgrading to 0.6

Mitts now stores shared build artifacts under `v2/<target>/<toolchain-hash>/`
inside the [cache root](architecture.md#4-store-layout). All targets and
toolchains share one size limit for their content objects. A compiler upgrade
can leave two useful partitions on the same machine.

Starting with 0.6.1, the first build that finds the shared cache idle removes
old 0.5 build artifacts and action records automatically. If another build
is using the cache, Mitts tries again on the next build. This works even
when the size limit is off. You may see dependencies compile once after
upgrading.

The upgrade leaves all v2 partitions, private project stores, downloaded
sources and the [S3 bucket](s3-cache.md) alone.

## A size limit that needs no `mitts gc`

After a build, including `mitts cmake build` with caching enabled, Mitts checks
the size of the shared content store when the interval has elapsed. If the
store exceeds the limit, Mitts starts with old layouts and then works through
the current partitions in this order.

1. Old versions of tests and binaries first. Every change under a test target relinks it, and
   with debug info a test binary can be hundreds of MB, so a busy workspace leaves many copies
   of each. For each target, the version used last is kept (a checkout that went back to an
   older state keeps that state's binaries); the others go, oldest first.
2. Then everything else, least recently used first. A cache hit counts as a use (the object's
   modification time is moved forward, at most once an hour).

Pruning does not wait for running builds: a host that builds without pause would never prune.
While a build holds the cache, objects used within the last two hours, those of units being
built, and objects still linked into a workspace are kept. If the cache would stay over the
limit that way, the two hours give way: everything older than ten minutes that no workspace
links to goes, so the limit holds while builds run. A build that wanted an object pruned
anyway compiles that unit again; it does not fail.

## Your own crates are not in the shared cache

Workspace members and path dependencies change with every edit, and a version of them is
rarely asked for again. Since 0.5.8 their outputs (libraries, binaries, tests), build-script
results and cache entries go to a store in the project's target directory,
`target/<profile>/.mitts-store`, not to the shared cache. After each build Mitts removes the
versions that build replaced: the store keeps the last version of each unit for each command
(`build`, `test`, `check`, `clippy`), so switching between them rebuilds nothing, and a build
with nothing changed restores everything. `mitts clean` removes the store with the target.

Set `MITTS_SHARE_WORKSPACE_CRATES=1` for both checkouts to share eligible
workspace crates on one machine. Each new checkout runs its own `build.rs`.
Mitts can still reuse the compiled library if the generated files, directives
and other inputs match and the result is portable. See
[how Mitts decides](architecture.md#reusing-a-workspace-crate-in-another-checkout).
The shared store can keep several versions until garbage collection.
[S3](s3-cache.md) has separate eligibility rules and bucket retention.

| Variable | Meaning | Default |
| --- | --- | --- |
| `MITTS_CACHE_MAX_BYTES` | the limit: a number of bytes with an optional `K`, `M`, `G` or `T` suffix (binary multiples, `500M`, `2G`), or `off` / `0` for no limit | 100 GiB |
| `MITTS_GC_INTERVAL_SECS` | the least time between two checks (the check scans the store) | 3600 |

A value that is not a size keeps the default limit. When something is pruned, one line on
stderr says how much (`[mitts::gc] the cache was over its limit ...`). A pruned object is
compiled again when needed, which costs time and nothing else. `mitts gc --max-bytes N` still
prunes on demand.

## `target/` keeps the current version only

The files Mitts puts in `target/<profile>/deps` and `target/<profile>/examples` carry the
unit's key in their names (`librand-<key>.rlib`). Cargo's names do not change when the sources
do, so a rebuild overwrites the same file; with Mitts every new key (an edit, other flags or
features, another toolchain, an updated dependency, a new Mitts version) made a new file, and
before 0.5.19 the old ones stayed for good.

After each build Mitts now removes every other version of the files that build used: two
names are versions of one file when only the key differs (`librand-<a>.rlib`,
`librand-<b>.d`). A unit whose sources and options did not change keeps its key, so its file
stays and nothing is compiled; when they change, the new version replaces the old one. A check
makes no libraries (`.rlib`) and leaves those of the last build. A
version another command needs again comes back from the cache (`.mitts-store` for your own
crates, the shared cache for dependencies) as a link, without compiling. The rustc sessions in
`target/<profile>/mitts-incremental` follow the same rule: one per crate and command (`check`,
`clippy`, `build`, `test`), the last one written. Of two processes that compile a crate at the
same time, one uses the session; the other compiles that crate in full.
Files Cargo built into the same target directory (they have an entry in `.fingerprint`) are
left alone.

A process holds the target directory while it builds into it and, for `mitts test`, `mitts
bench` and `mitts coverage`, without a break until its test executables have run, so another
build cannot remove one of them meanwhile. It cleans when it lets go, and only when no other
Mitts process holds the directory; if one does, the next build removes the old versions. A
`deps` or `mitts-incremental` directory that is a link into some other place is left alone.

Two directories are there on macOS only, both in `target/<profile>`:

- `.mitts-deps` has the libraries of the dependencies for `check`, `clippy` and `test`. They are
  clones of files in the cache and take no space of their own, though `du` counts them. They
  stay from one build to the next, because the system reads every new clone from the disk. A
  build that runs beside another one uses `.mitts-deps-1`, and so on. A file that no build has
  used for a week is removed.
- `.mitts-objects` has the object files of your own programs and tests, which a backtrace and a
  debugger read. A compile that succeeds replaces those of the one before. Without incremental
  compilation, as with `--release`, their names are the same each time, so the next compile
  goes into another directory, such as `.mitts-objects-1`, and a later one takes the place of
  the oldest. So do two commands that compile the same program at the same time. There are at
  most four, and one whose program is no longer in the cache is cleared.

## Uncached builds do not use the shared store

A build without the cache (`--no-cache`, or a compiler wrapper, below) keeps its outputs in a
private store `<cache>/cas-ephemeral-<id>` of its own, removed by the next build or by
`mitts gc` after its process has exited. Nothing of it is added to the shared store.

## Compiler wrappers

A `rustc-wrapper` in the cargo config (or `RUSTC_WRAPPER`, `CARGO_BUILD_RUSTC_WRAPPER`,
`RUSTC_WORKSPACE_WRAPPER`, `CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER`) is an input Mitts cannot know:
it may change what the compiler produces or depend on external state. By default, a build with a
wrapper is therefore not cached, stages its outputs in a private `cas-ephemeral-<id>` store, and
prints a warning that names the wrapper and says how to clear it (set the variables to an empty
value, or remove the key from the config).

`sccache` is the exception. It only caches compiler results and does not change them, and many
users set it globally for every project. Mitts leaves it out: it compiles without it, and the
units are reused from the Mitts cache.

### Explicit opt-in for deterministic or analysis wrappers

Pass-through, telemetry, or static-analysis wrappers that are deterministic functions of the
`rustc` invocation can opt into a wrapper-scoped cache namespace:

| Variable | Meaning | Default |
| --- | --- | --- |
| `MITTS_RUSTC_WRAPPER_CACHE` | set to `1` or `true` to cache wrapped units and build scripts in a namespace keyed by the wrapper executable's resolved path and SHA-256 content hash | off (`0`) |
| `MITTS_RUSTC_WRAPPER_SALT` | optional caller-provided string mixed into wrapper-scoped keys when the wrapper's behavior depends on external config, schema version, or environment state | unset |
| `MITTS_RUSTC_WRAPPER_OUTPUTS` | directory where the wrapper's own extra outputs belong (see below) | unset |

When `MITTS_RUSTC_WRAPPER_CACHE=1` is set:
- Every active wrapper executable must resolve on disk (`PATH` or file path) and is hashed by
  content; editing or replacing the wrapper binary invalidates its namespace automatically.
- Wrapped cache entries never satisfy an unwrapped build, and unwrapped cache entries never
  satisfy a wrapped build.
- Without `MITTS_RUSTC_WRAPPER_CACHE=1`, the default uncached behavior and warning are unchanged.

#### Extra outputs of a wrapper

A cache hit does not run the wrapper, so files the wrapper writes besides rustc's outputs would
be missing after a hit. Declare where they belong with `MITTS_RUSTC_WRAPPER_OUTPUTS=<dir>`
(together with `MITTS_RUSTC_WRAPPER_CACHE=1`):
- For each compiled unit, Mitts sets `MITTS_WRAPPER_OUT_DIR` to a private, empty directory.
  The wrapper writes its extra files there, in any relative layout (for example
  `<crate>.idx` and `.deps/<crate>.json`).
- After a successful compile, Mitts stores those files with the unit and places them at
  `<dir>/<relative path>`. A cache hit restores them to the same place without running the
  wrapper.
- The declaration is part of the key: entries made without it never satisfy a build with it.
  If the files cannot be stored, the unit is not cached.
