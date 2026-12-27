# How Mitts works

This document describes the build and cache protocol as implemented. Each
section names the module that owns the behavior. Where the implementation has
a known gap, the gap is stated next to the rule it weakens.

## 1. Principles

1. **A cache hit needs a complete key.** Every input that can change an output
   must be part of the action key. An input Mitts cannot see is a reason to
   rebuild, never a reason to reuse.
2. **Shared objects are immutable.** Published store objects are read-only and
   verified by hash before use. Workspaces get their own copies or reflinks.
3. **The language core is neutral.** The store, action cache, locks and GC know
   nothing about Cargo. The Rust adapter turns a Cargo workspace into actions;
   the C adapter does the same for `Mitts.toml`.
4. **Cargo stays the contract.** `Cargo.toml` and `Cargo.lock` are read as is.
   Mitts never writes a lockfile of its own.

## 2. Pipeline

```
resolve → fetch → plan → key → execute → publish → record fast path
```

| Phase | What happens | Module |
| --- | --- | --- |
| Resolve | Reuse `Cargo.lock` when it matches the manifests; otherwise resolve against the crates.io sparse index and write a standard `Cargo.lock`. The search makes its choices in the order of Cargo (fewest candidates first, back to the last choice before a conflict), so it finds the same versions. | `adapter/rust/resolver.rs`, `resolve_graph.rs`, `sparse_index.rs`, `lockfile.rs` |
| Fetch | Download missing `.crate` archives in parallel, verify their SHA-256 from `Cargo.lock`, unpack once per machine. | `adapter/rust/fetcher.rs`, `core/source_store.rs` |
| Plan | Build compilation units (lib, bin, test, build script, proc macro) with features, targets and dependency edges. | `adapter/rust/planner.rs`, `features.rs`, `target_filter.rs` |
| Key | Derive one action key per unit in topological order. | `adapter/rust/key.rs`, `core/action_cache.rs` |
| Execute | Run the unit DAG in parallel; restore hits, compile misses. | `adapter/rust/dag_runner.rs`, `dag_scheduler.rs`, `dag_unit.rs` |
| Publish | Store outputs in the CAS and record the action cache entry. | `core/cas.rs`, `core/action_cache.rs` |

## 3. Action keys

An action key is `SHA-256` over a canonical text payload:

```
toolchain: <rustc -vV>
target:    <target triple>
profile:   <dev | release | …>
flags:     <unit flags, in invocation order>
features:  <sorted feature list>
sources:   <sorted (path, content hash) pairs>
deps:      <sorted (dependency unit, dependency action key) pairs>
```

- **Sources.** For a published dependency, Mitts uses the package identity and
  checksum. For a workspace crate, Mitts starts with the manifest, applicable
  configuration and the target's source file. Rustc reports the modules and
  files it actually read in its `.d` file. Mitts records additional inputs such
  as `include_bytes!` assets in the action manifest. Two tests can therefore
  share a helper without every edit to one test invalidating the other.
- **Environment.** Compiler options, profile settings and the toolchain affect
  the key. For variables read through `env!` or `option_env!`, the value
  matters, including whether the variable was set. See [sharing boundaries](#10-sharing-boundaries).
- **Dependencies.** A consumer uses the dependency's result key and a digest
  of the compiler metadata it used. For units without separate metadata,
  such as procedural macros, Mitts uses the output digests.

### Reusing a workspace crate in another checkout

By default, each checkout keeps its own workspace crates in `target/`.
Set `MITTS_SHARE_WORKSPACE_CRATES=1` in **both** builds to share eligible
artifacts through the machine-wide store. This setting does not upload
workspace crates to S3.

Mitts can use a relative key for a crate inside the workspace when the crate
does not read `CARGO_MANIFEST_DIR` or `CARGO_MANIFEST_PATH` at compile time
and does not depend on a declared impure proc macro. A dependency outside
the workspace root, such as `../shared`, keeps its path in the key.

A crate with `build.rs` can qualify. There are two cache lookups.

1. **Run the script.** The key for a workspace script includes its package
   directory when sharing is enabled. A new checkout runs its own script.
   An unchanged build in that checkout can reuse the script's result.
2. **Compile the crate.** Mitts compares the directives that affect rustc,
   generated files in `OUT_DIR`, native inputs and the other crate inputs.
   If these match and the result is portable, the second checkout can
   restore the compiled crate. A generated file that embeds the absolute
   checkout path can force a local rebuild.

For example, two runs that generate the same version constant can share the
compiled library. A script that generates an absolute path to a translation
file can tie the library to one checkout. The
[worktree tests](../tests/m8_path_pure_build_script_test.rs) exercise both cases.

Proc macros are pure by default. A project lists the ones that read package files or
the package path while expanding (`sqlx`, `askama`, `rust-embed`, a local derive) under
`[workspace.metadata.mitts] impure-proc-macros` in the root `Cargo.toml`
(`adapter/rust/project_config.rs`); their direct dependents are then keyed on the whole
package tree, so an edited template invalidates them, and on the absolute path.
There is no built-in list: a macro Mitts does not know is treated like any other.
As an additional defense-in-depth safeguard before publishing to the CAS, Mitts scans
all generated artifacts for the byte sequence of the workspace root path; if found, the artifact
is never published under the path-independent key.
For debuggers (`lldb`/`gdb`), relative source paths resolve naturally when running from
the workspace directory; if debugging from an external directory, target source mapping
can be configured via `settings set target.source-map "" <workspace_root>`.

## 4. Store layout

```
--cache-dir | $MITTS_CACHE_DIR | $XDG_CACHE_HOME/mitts | ~/.cache/mitts
├── v2/<target>/<toolchain-hash>/
│   ├── cas/aa/bb/cc/<sha256>     immutable objects
│   ├── cas/artifacts/            named views for rustc
│   ├── cas/metadata/             build directives by action
│   ├── cas/build_scripts/<base>/<exec>/
│   ├── cas/tmp/                  staging for atomic publication
│   ├── actions/aa/bb/cc/<id>     action records
│   ├── actions/manifests/        extra input manifests
│   └── locks/aa/bb/cc/           single-flight locks
├── jobserver/                    managed token pool
├── sources/<crate>-<version>/    unpacked registry sources
└── index/                        cached sparse-index entries
```

Local and [S3](s3-cache.md) keys use the first three bytes of each SHA-256
digest as directory names. A digest starting with `0012ef` goes under
`00/12/ef/` and keeps its full name. Mitts creates directories on demand.
The Rust adapter hashes the compiler version and uses the target triple.
For cross-builds the host compiler runs proc macros and build scripts, so
their shared artifacts go under the host triple. The CMake adapter uses
`cmake-v1-<target>` and the tools for each action. The C adapter uses
`c-v1-<target>`. The named library directories stay flat for rustc.

Each action lists all its outputs. Several actions can share an object when
their bytes match within a partition. [GC](cache-limits.md) scans all
partitions and the previous layout under one size limit. Removing an object
invalidates the actions that reference it only in its own partition.

One resolver (`core::cache_root`) picks that root for every store, so an explicit
`--cache-dir` (or `RustBuildOptions::cache_dir`) relocates all of them together;
nothing falls back to `~/.cache/mitts` on its own.

The default workspace output root is Cargo's `target/`, or `$CARGO_TARGET_DIR`
when set; an explicit `--target-dir` takes precedence. Development and release
outputs are under `debug/` and `release/`. Mitts creates `CACHEDIR.TAG` and a
`.gitignore` in that root. Its `build.log` and artifact indexes live there, while
fast-path snapshots retain their internal `mitts/` directory. A full `mitts clean`
removes the target directory. Preview with `--dry-run` before cleaning a shared
directory, or use `-p` to limit cleanup to one package.

## 5. Executing a unit

For every unit whose dependencies are ready:

1. **Look up** the action key in the action cache.
2. **Hit:** verify every referenced object's hash, then restore it into the
   workspace with a reflink (APFS, Btrfs, XFS) or a full copy. A corrupt object
   is discarded and the unit is rebuilt.
3. **Miss:** take the per-key lock and look up the key again (double-checked
   locking: another process may have finished it while we waited). If it is
   still missing, compile.
4. **Publish:** copy each output into `cas/tmp/`, mark it read-only, then
   `rename` it into its shard under `cas/`. An interrupted build never leaves a partial
   object. The action cache entry is written only after all outputs are stored.

### Scheduling and concurrency

- Units run in waves over a work queue. A worker first tries the key lock
  without blocking. If another build holds it, the unit is marked *contested*
  and the worker moves to other ready units, returning to it later.
- Two terminals or worktrees building the same dependency therefore compile it
  once; the second one reuses the result.
- `rustc` invocations are pipelined: dependents start from `.rmeta` as soon as
  metadata is ready, before the `.rlib` is finished.
- Parallelism is bounded by a jobserver shared by all Mitts processes on the
  machine (`core/jobserver.rs`). An inherited `--jobserver-auth` from a parent
  build is respected.

## 6. Build scripts

Build scripts are compiled and executed by Mitts and their results are cached.

- **Base key:** the build script's sources, package, features, target, profile,
  tracked environment and build-dependency keys. On Linux also the versions of the C and
  C++ compilers a script would find and of glibc, so one cache can serve several
  distributions without mixing their C objects. `NUM_JOBS`, `CARGO` and `CARGO_HOME` are not in
  it: they differ between machines and commands, and Cargo runs no script again for them.
- **Execution entry:** the directives it printed (`rustc-cfg`, `rustc-link-lib`,
  `rustc-env`, …), its `OUT_DIR`, and the freshness evidence it declared:
  content hashes of `rerun-if-changed` paths and values of
  `rerun-if-env-changed` variables.
- A cached execution is reused only if every declared path still has the same
  content hash and every declared variable has the same value. Otherwise the
  script runs again. Files in the package of a registry crate are not looked at: such a package
  does not change.
- The record says where the package was. When it is somewhere else, in Mitts' store and not in
  Cargo's registry for one, its directory is changed in everything the script printed. If a
  generated file or a `cfg` names the old place, the script runs again. So it does if a file or directory
  that it named outside of `OUT_DIR` was there after the run and is gone now, such as a library
  that it had downloaded to the user's cache directory.
- The script runs in its own staging directory with Cargo's standard
  environment (`OUT_DIR`, `TARGET`, `HOST`, `PROFILE`, `CARGO_FEATURE_*`, …).
  It is not an OS-level sandbox: a script that reads undeclared files or
  variables can still produce a stale hit. Declaring inputs is the script
  author's responsibility, as it is with Cargo.
- **Order of execution.** Mitts obtains the script result before looking up
  the compilation. On a script miss it takes the script lock and checks again,
  so another build can supply the result. The subsequent compilation has its
  own key and lock. That key includes compiler directives such as
  `rustc-cfg`, `rustc-check-cfg`, `rustc-flags`, `rustc-link-*` and `rustc-env`.
  See [workspace reuse](#reusing-a-workspace-crate-in-another-checkout).
- **Files the script points at:** what the script prints does not change when somebody builds
  a new `libssl.a` in the same place, so the same hash also takes the contents of static
  libraries. The name can stand in `rustc-link-lib`, in `#[link]` or in the Rust flags, and the
  directory in another of these places, so Mitts puts them together first. Every file that
  could be meant counts, in every directory: which one is taken is up to rustc and the linker.
  A program also counts files in link arguments, the libraries of all crates it is linked with,
  shared ones too, and the files that a thin archive or a linker script leads to, wherever
  the script or the archive itself lies. Files in
  `OUT_DIR` and in the package of a registry crate are left out unless they are links to
  somewhere else, and `check` and `clippy` read none. A library that is gone counts as the last
  build into this target directory saw it (`target/.mitts-native`). When one is replaced while
  the build runs, or another comes that is found first, the build stores nothing from then on.
  A script that only prints `rerun-if-changed` lines, as `sqlx migrate build-script` writes
  one, is there to have the crate compiled again, so the contents of those paths count too.

## 7. No-op fast path

After a successful build Mitts writes `target/mitts/build-<profile>.lock`.
It records the Mitts version and revision, Rust toolchain, package selection,
features and stat snapshots (path, size, mtime) of `Cargo.lock`, manifests,
source files, source directories and
outputs. For the files build scripts watch it has content hashes, and for
libraries size, times and inode; a library that would be taken if it were there is noted as
missing.

On the next build, if every snapshot still matches, Mitts skips planning and
keying entirely. Directory snapshots catch files that were added or removed.
Any mismatch falls through to the normal keyed build, so the fast path can
only skip work that the full protocol would also skip. It is local to one
workspace and never shared.

## 8. Garbage collection

`mitts gc` prunes the store by age and by total size (oldest first).

- Objects referenced by an active build are never removed; GC respects the
  same locks as builds.
- Build-script entries are removed by an atomic rename to `.gc.*` and then
  deleted, so a concurrent reader sees either the whole entry or none of it.
  Access is tracked with a `.last_used` marker.
- Leftover `tmp` files older than one hour are removed.

## 9. Compatibility with Cargo

- Mitts never writes into Cargo's `target/debug` or `target/release`.
  `cargo build`, rust-analyzer and Mitts can run side by side.
- `mitts build --cargo` delegates execution to Cargo; it is the differential
  oracle used to check diagnostics, exit codes and program behavior.
- Unsupported cases are reported as unsupported, not as a successful build.

## 10. Sharing boundaries

The key of a unit has the flags, the profile, the linker, the target and the wrappers as what they
come to, from the environment and the configuration together. Of the environment as it stands it
has only what rustc reads by itself, `RUSTC_BOOTSTRAP` and `RUST_TARGET_PATH`, and for `mitts
clippy` two variables of Clippy (`core/build_env.rs`). So its key changes when the command for
rustc does, and a variable that repeats a default or belongs to another program changes nothing.
`--target` with the triple of the host is no part of the command. Incremental compilation is noted
for members only.

Which variables a registry crate reads with `env!` is known when rustc has compiled it: they may
come from a macro of another crate or from a generated file. If it has read one that neither
Mitts nor its build script sets, the variables are stored as inputs of the result, and it is
found again only with the same values (`adapter::rust::user_env`). What a procedural macro reads
while it runs is not known. A crate that depends on a macro declared in `impure-proc-macros` has
a digest of all variables of Cargo, rustc and Clippy in its key, and of `HOST`, `PROFILE` and
`TARGET`, without those that are secrets.

Mitts notices when somebody has edited a crate in `$CARGO_HOME/registry/src`. It looks at every
file of the packages for that, unless the last build into the target directory succeeded with
them. An edit after that is noticed as with Cargo: in another target directory, after
`mitts clean`, or when the crate has to be compiled again.

Registry and Git dependencies can be reused across local checkouts. Workspace
members and path dependencies stay in the checkout by default. Set
`MITTS_SHARE_WORKSPACE_CRATES=1` to share eligible units on that machine.

The optional [S3 cache](s3-cache.md) shares portable Rust libraries and cached
CMake outputs between machines. The bucket owner controls permissions and
expiration. See [workspace selection](cargo-commands.md) for path members.

## 11. Diagnostic Environment Variables

- `MITTS_SLOW_UNITS=<duration>` / `--slow-units=<duration>` (`core::slow_units`): the progress line names the rustc and build-script processes running now, longest first, with their times. A process still running after the threshold (default `5m`; `30s`, `10m`, `1h30m` or a bare number of seconds; `off` = never) gets a line of its own with its phase (a pipelined library's `.rmeta` marks the end of rustc's front end: `still in the front end (parsing, macros, type checking)` until then, `front end 1m10s, code generation 8m50s` after), the `-C` settings that slow codegen (`opt-level`, `codegen-units`, `lto`) and its command, reprinted at each further multiple without the command, and a `finished in` line; the build summary's `slowest:` line names the units past the threshold (with `-v`, the slowest three of any build). The command shows the real linker in place of the link-timing wrapper, so it can be run again. `-q` prints none of it. The flag wins over the variable.
- `MITTS_LINK_TIMING=0`: Mitts otherwise names itself as the linker of the units it links with a `cc`-style driver (`adapter::rust::link_timing`), measures the real linker's time and puts the linker, its version and the link time in every build summary. When the driver's arguments choose the linker it runs (`-fuse-ld=wild`, `--ld-path=`, including rustc's own `-fuse-ld=lld`), the summary names that linker and its version next to the driver (`adapter::rust::link_choice`).
- `MITTS_TIMINGS=1`: Enables sub-millisecond phase timing breakdowns (`[mitts::phases]`) and I/O byte and file counters (`[mitts::io]`) on stderr.
- `MITTS_NO_REFLINK=1`: Diagnostic flag to disable copy-on-write block cloning (`FICLONE` on Linux, `clonefile` on macOS), forcing fallback to byte copying for isolation studies and benchmarking.
- `MITTS_VERIFY_RESTORE=1`: Re-hash every CAS object before restoring it. Objects are published atomically and stored read-only, so by default a restore trusts them and does not read their bytes; this flag restores the full integrity check (one read of every restored byte) for audits or suspect disks.
- `MITTS_CACHE_IO_BUDGET=<n>` limits simultaneous cache readers. Zero means unbounded. On macOS, a regular dev build with an existing dev build lock permits four readers. Other macOS builds use one. Other platforms have no limit by default. The lock's presence only affects scheduling. Cache validation still runs.
- `MITTS_STORE_HARDLINKS=0|1`: how a store object reaches `target/`. Default (`auto`): reflink where the filesystem can, otherwise a read-only hardlink to the immutable object, so ext4 stops copying every artifact byte (actix-web, fresh 12-worktree swarm: 4.5 s → 0.22 s; on XFS and APFS reflink is within noise of a link). The shared inode stays `0o444` (`0o555` for executables) and the target index replaces a link that gained write bits; a tool that writes workspace files in place hits EACCES, and `chmod u+w` followed by a write would reach the store object (`MITTS_VERIFY_RESTORE=1` catches that). `0` restores the copy-only policy for such workspaces; `1` prefers links everywhere.
- Registries, mirrors and vendor directories follow Cargo's config (`src/adapter/rust/registry_config.rs`): `[registries.<name>] index`, `[source.<name>] registry | directory | git … replace-with`, tokens through Cargo's credential providers (`credential_provider.rs`: `cargo:token` = `CARGO_REGISTRIES_<NAME>_TOKEN` / `[registries.<name>] token` / `credentials.toml`; `cargo:macos-keychain` via `security find-generic-password -s cargo-registry:<index>`; `cargo:libsecret` via `secret-tool lookup url <index>`; `cargo:token-from-stdout <cmd>` with `CARGO_REGISTRY_INDEX_URL`/`CARGO_REGISTRY_NAME_OPT`; any other spec is a plugin run with `--cargo-plugin` speaking protocol v1, `not-found`/`url-not-supported` fall through). `[registries.<name>] credential-provider` (or `CARGO_REGISTRIES_<NAME>_CREDENTIAL_PROVIDER`) wins over `[registry] global-credential-providers`, whose later entries are tried first; `[credential-alias]` expands; nothing configured means `cargo:token`. Tokens are memoised per index URL for the process. A lock source id keeps naming the original registry; `RegistryConfig::effective_source` says where its bytes come from. Packages of a registry other than crates.io, and vendored git packages, unpack into `<cache root>/sources/src-<digest of the lock source>/`; each sparse index other than crates.io caches its entries and `config.json` under `<cache root>/index/<digest of the index URL>/`. Lockfile resolution (`resolve_graph.rs`) is feature-aware: an optional dependency of a transitive package enters the lock only when a feature activates it, `[patch]` (`patch_resolve.rs`) replaces registry packages, and requirements in one compatibility range unify by restarting with the conflicting requirement pinned.
- macOS debug info (`debug_map`): the linker does not copy debug info into a program, it records the path of every object file in N_OSO stabs, and leaves out an object whose debug info names no directory. A program of the project stays in its target directory, so its debug info names the project root as `.` and the stabs have whole paths. Its objects are not staged and stored like other outputs: the unit is compiled in `target/<profile>/.mitts-objects/<crate>-<id>` (`.mitts-objects-1` and so on while another process compiles it, or if it would write over the objects of the last program), where they stay until a later compile there has succeeded. `.mitts-list` there names them and their program, and a stored program without its objects is not restored. Dependency libraries for `check`, `clippy` and `test` stay in `target/<profile>/.mitts-deps` (`build_deps::lasting`).
- macOS linking into the shared cache, that is with `MITTS_SHARE_WORKSPACE_CRATES=1` and for host tools of registry packages (`compiler_remap::append_darwin_oso_prefix`): ld64 records every linked object's absolute path in the output's N_OSO stabs, which `--remap-path-prefix` does not reach; the dependency rlibs restored under the checkout's `target/` therefore put the checkout path into every binary and the leak scanner keyed it per checkout (a second clone relinked `rg`: 2 s on macOS against 20 ms on Linux). Mitts passes `-Wl,-oso_prefix,<workspace root>/` (the spelling of the deps directory), so the stabs read `target/debug/deps/lib….rlib(…)`: identical in every checkout, and a debugger started in the workspace still resolves them. `REMAP_ALIASES=canonical-v4-hermetic-deps` in unit keys invalidates artifacts linked for the previous output layout.
- `[env]` tables (`cargo_config::load_cargo_config_env`): merged over the config chain (closer file wins), `force = false` leaves a variable the environment already has, `relative = true` joins the value to the parent of the config's `.cargo`. Applied to unit rustc environments, build-script compile and run, `mitts run`/`mitts test` programs, and consulted first for `env!` reads in unit keys. Config files are already hashed into package inputs, so a change invalidates the units that read it.
- `MITTS_INDEX_TTL_SECS=<n>`: how long a cached sparse-index entry list is trusted while online (default 900). Resolving a lockfile re-reads entries older than that, so a fresh lock sees today's versions; offline, and when the index cannot be reached, the cached copy serves.
- `MITTS_GIT=<path>`: the git binary Mitts runs to clone git dependencies into `<cache root>/git/` (bare mirror under `db/`, working tree per locked commit under `checkouts/<repo>-<url digest>/<rev7>/` with `.mitts-ok`). Default: `git` on `PATH`. Authentication is git's own (SSH keys and agents, credential helpers, `GIT_SSH_COMMAND`); `GIT_TERMINAL_PROMPT=0` is forced so a missing credential fails fast. The exact commit is fetched when the server allows it, else the locked tag or branch, else all refs. The files are written without the filter programs and hooks of the user's Git configuration, as Cargo does (`adapter::rust::git_checkout`), so a file in Git LFS stays its pointer.
- `MITTS_NO_HARDLINK=1`: Diagnostic flag to disable intra-workspace zero-copy hardlinks, forcing fallback to byte copying or reflink.


