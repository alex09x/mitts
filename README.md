<p align="center">
  <img src="https://raw.githubusercontent.com/alex09x/mitts/main/site/logo.svg" width="96" height="96" alt="Mitts Build logo">
</p>

<h1 align="center">Mitts Build</h1>

<p align="center">
  <b>Faster repeat builds for Rust projects</b><br>
  Mitts is a Rust build system with a shared, content-addressed build cache and explicit input tracking.
  It reads your existing <code>Cargo.toml</code> and <code>Cargo.lock</code>.
</p>

<p align="center">
  <a href="https://mittsbuild.com"><img src="https://img.shields.io/badge/site-mittsbuild.com-ff3b30" alt="Website"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c9ced4" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/language-Rust-1b1d20?logo=rust" alt="Written in Rust">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-1b1d20" alt="Platforms: Linux, macOS, Windows">
  <img src="https://img.shields.io/badge/status-pre--release-ff3b30" alt="Status: pre-release">
  <a href="https://doi.org/10.5281/zenodo.24030067"><img src="https://zenodo.org/badge/DOI/10.5281/zenodo.24030067.svg" alt="DOI: 10.5281/zenodo.24030067"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/docs/architecture.md">Protocol</a> ·
  <a href="#limitations">Limitations</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/ROADMAP.md">Roadmap</a>
</p>

<p align="center">
  <b>English</b> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ru.md">Русский</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.zh-CN.md">简体中文</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.es.md">Español</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.pt-BR.md">Português (Brasil)</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ja.md">日本語</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.de.md">Deutsch</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.fr.md">Français</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ko.md">한국어</a> ·
  <a href="https://github.com/alex09x/mitts/blob/main/readme/README.ar.md">العربية</a>
</p>

---

Install on Linux or macOS, then build any Cargo project:

```sh
curl -fsSL https://mittsbuild.com/install.sh | sh
cd your-cargo-project
mitts build
```

Windows and the details: [Quick start](#quick-start).

<p align="center">
  <img src="https://raw.githubusercontent.com/alex09x/mitts/main/site/media/mitts-vs-cargo.gif" width="920" alt="Mitts and Cargo build the same commit of delta side by side in two fresh git worktrees: Mitts finishes in 10.4 seconds, Cargo in 26.8 seconds">
</p>

<p align="center">
  <sub>Same commit of <a href="https://github.com/dandavison/delta">delta</a>, two fresh git worktrees, both builds started together on a MacBook Pro (M3 Pro). Mitts 0.5.19: 10.4 s, 1 unit compiled, 284 restored from the shared cache. Cargo: 26.8 s. Played at 2.5× speed; the timers show real time. Recorded in <a href="https://github.com/alex09x/tako">Tako</a>.</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-hero-light.svg" width="920" alt="Building 12 worktrees of 100 Rust projects on a Mac takes 13 minutes with Mitts and 76 minutes with Cargo; compiler runs drop from 90,961 to 6,905 and disk writes from 641 GB to 112 GB">
  </picture>
</p>

<p align="center">
  <sub>100 open-source projects (90 on Linux x86_64), 12 worktrees each, built at once, on three machines. Cargo and Cargo + sccache as baselines, the cases where Mitts is not faster included: <a href="#performance">Performance</a> · <a href="https://mittsbuild.com/the-hundred/">The Hundred</a></sub>
</p>

Mitts plans the workspace itself and invokes `rustc` directly. Every
compile action gets a key derived from all of its inputs. The output is stored
once in a machine-wide immutable store and restored into every workspace that
needs it, across projects, worktrees and branches. Your own crates (workspace
members and path dependencies) change with every edit, so they are built into
the project's `target/`, as with Cargo; the shared store holds the dependencies.

If an input cannot be accounted for, the action is rebuilt, not guessed.

## The problem

Cargo's build cache lives in each workspace's `target/` directory. Anything
that creates a new `target/` starts from zero:

- a second checkout or `git worktree` of the same repository,
- switching to a branch that changes `Cargo.lock`, then switching back,
- another project that depends on the same crates with the same features,
- parallel coding agents, each working in its own worktree.

The same `serde`, `syn` or `tokio` gets compiled again and again, and every copy
takes disk space.

The usual workarounds have sharp edges:

- **A shared `CARGO_TARGET_DIR`** serializes builds behind one lock, and
  projects with different feature sets overwrite each other's artifacts.
- **A compiler wrapper such as sccache** sees one `rustc` call at a time. Its
  key depends on absolute paths unless they are normalized, and crates that
  invoke the linker (`bin`, `proc-macro`, `dylib`) are not cached. Cargo still
  plans the build and runs every build script.

Mitts takes a different route: it replaces Cargo's executor, not the compiler.
It sees the whole unit graph, so it can key each unit by its dependencies' keys,
cache linking units and build script runs, and let several builds share one
store safely.

## Highlights

- **Reuse across workspaces.** One store per machine. A dependency compiled for
  one checkout is restored into the next one with the same inputs.
- **Your own crates stay in `target/`.** Workspace members and path dependencies
  are kept in a store inside the target directory with one version each: a build
  with nothing changed restores them, an edit replaces them, `mitts clean` removes
  them. `MITTS_SHARE_WORKSPACE_CRATES=1` puts them in the shared store too, so a
  second worktree of the same commit reuses them.
- **Complete keys.** Toolchain, target, profile, flags, features, source
  contents, dependency keys and tracked environment. Unknown inputs mean a
  rebuild.
- **Cargo manifests stay the contract.** No new manifest, no second lockfile.
  This repository's build, test, lint, coverage and release-source workflows run
  through Mitts; they do not invoke the Cargo CLI. External Cargo interoperability
  remains available to consumers.
- **Linking units and build scripts are cached.** Binaries, tests, proc macros
  and build-script executions are keyed and stored, not only `rlib`s.
- **Concurrent builds cooperate.** Per-key locks: two terminals or worktrees
  that need the same dependency compile it once. One jobserver bounds
  parallelism for all Mitts processes on the machine.
- **Safe sharing.** Store objects are immutable: published atomically, stored
  read-only and restored by reflink or copy. `MITTS_VERIFY_RESTORE=1` re-hashes every
  object before it is restored (the default trusts the store, which saves one read of
  every restored byte). Where the filesystem cannot reflink, a restore hardlinks the
  read-only store object into `target/` instead of copying its bytes: the shared inode
  stays `0o444` (`0o555` for executables), the target index rejects a link that gained
  write bits, and Mitts only ever replaces workspace files by rename. Never a writable
  link to a store object. `MITTS_STORE_HARDLINKS=0` keeps private copies for workspaces
  that other tools write into in place.
- **Zero-copy workspace staging.** Intra-workspace library aliases, secondary binaries,
  and atomic unit staging use intra-workspace hardlinks and rename promotion without
  copying bytes. When `MITTS_CACHE_DIR` and the workspace `target/` reside on the same
  filesystem volume, staging promotions operate without copying bytes; across separate
  mounts, they transparently fall back to safe copying.
- **A no-op fast path.** An unchanged workspace skips planning and keying.
- **One CLI.** `build`, `run`, `check`, `clippy`, `fmt`, `test` (with doctests),
  `coverage`, `explain`, `fetch`, `gc`, `clean`.

## Quick start

Install the latest signed native release:

```sh
curl -fsSL https://mittsbuild.com/install.sh | sh
```

Prebuilt for Linux on x86-64, ARM64 and RISC-V 64 (from 0.5.10) and macOS on Apple
Silicon; elsewhere the installer builds the same version from crates.io if Cargo is
installed. Release archives from 0.6.7 have a build provenance attestation, which the GitHub
CLI [can check](docs/release-installation.md#verify-a-download).

On Windows (x86-64, PowerShell; from 0.5.0):

```powershell
irm https://mittsbuild.com/install.ps1 | iex
```

To build the source checkout, first install the latest released Mitts, then use
Mitts to build the checkout:

```sh
git clone https://github.com/alex09x/mitts
cd mitts
mitts build --release
MITTS_JOBS=2 mitts build     # limit concurrent native build units
install -m755 target/release/mitts "$HOME/.cargo/bin/mitts"
```

Then run it inside any Cargo workspace:

```sh
mitts build                  # compile into target/debug/
mitts build --release
mitts run                    # build and run a binary
mitts test                   # unit, integration and doc tests
mitts test --tests -p foo    # Cargo-style target selection
mitts test -c                # every test in its own process, all the cores (-c=8: 8): docs/test-concurrency.md
mitts test --all-targets --no-run  # compile tests, examples and benchmarks
mitts bench                  # build benchmark targets (bench profile) and run them with --bench
mitts bench --bench speed -- --save-baseline main
# The cache stays under MITTS_CACHE_MAX_BYTES (default 100G) by itself: docs/cache-limits.md
mitts llvm-cov --ignore-filename-regex 'tests/' --fail-under-lines 80
mitts check | clippy | fmt | coverage
mitts explain                # the plan, units and why each is cached or not
mitts fetch                  # prefetch dependencies into the source store
mitts package                # create and verify a source archive
mitts publish --dry-run      # prepare publication without uploading
mitts gc                     # prune the shared store within quotas
mitts clean                  # remove the target directory (-p, --doc, --dry-run)
```

Every other Cargo command is there too, with Cargo's options and output:

```sh
mitts new | init             # a package, its git repository, workspace membership
mitts add serde -F derive    # edit Cargo.toml in place, then the lock
mitts remove | update | generate-lockfile | tree | pkgid | locate-project
mitts doc --open             # rustdoc for the package and its dependencies
mitts fix --edition          # apply rustc's machine-applicable suggestions
mitts vendor                 # copy every dependency into vendor/ for offline builds
mitts install ripgrep        # build a binary with the shared cache into ~/.cargo/bin
mitts search | info | login | logout | owner | yank | report | version
```

The full list, with the few places Mitts differs, is in
[docs/cargo-commands.md](https://github.com/alex09x/mitts/blob/main/docs/cargo-commands.md).

For Git projects, packaging requires a clean repository unless `--allow-dirty` is given.
Manifest `include` patterns can select ignored files; nested workspace packages
and symlinked directories are not yet supported. `mitts publish` targets crates.io, or
another registry with `--registry`, and reads the token from `CARGO_REGISTRY_TOKEN`,
`mitts login` or `--token`.

Mitts writes build outputs to Cargo's usual `target/debug/` and `target/release/`
directories. `CARGO_TARGET_DIR` and `--target-dir` select a different output root.
Its shared cache is separate
(`--cache-dir`, else `$MITTS_CACHE_DIR`, else `$XDG_CACHE_HOME/mitts`, else
`~/.cache/mitts`). The artifact store, action cache, locks, jobserver, source
store, git mirrors and index cache all live under that one root.

Git dependencies, public or private, are cloned by Mitts itself with the system
`git`, so your SSH keys, agent, credential helpers and `GIT_SSH_COMMAND` apply
exactly as on the command line; prompts are disabled, so a missing credential
fails instead of hanging. Nothing goes through Cargo. A checkout Cargo already
made under `~/.cargo/git/checkouts` is reused instead of cloned again.

Every other way Cargo gets a crate works the same way, from the same config:

- **Alternative registries**: `[registries.<name>] index = "sparse+https://…"`
  and `registry = "<name>"` on the dependency. Tokens come from Cargo's
  credential providers, in Cargo's order: `cargo:token` (the environment and
  `credentials.toml`), `cargo:macos-keychain`, `cargo:libsecret`,
  `cargo:token-from-stdout <command>`, and plugins such as
  `cargo-credential-1password` through the credential provider protocol,
  configured by `[registry] global-credential-providers`,
  `[registries.<name>] credential-provider` and `[credential-alias]`. A registry
  whose `config.json` says `auth-required` fails with a clear message when no
  provider has a token. Git-index registries are refused: use the sparse
  protocol.
- **Mirrors**: `[source.crates-io] replace-with = "<name>"` with
  `[source.<name>] registry = "sparse+https://…"`. Bytes come from the mirror,
  `Cargo.lock` keeps naming crates.io, exactly as Cargo writes it.
- **Vendored sources**: `[source.vendored-sources] directory = "vendor"` from
  `cargo vendor`. Packages are checked against their `.cargo-checksum.json`
  and copied into the store; nothing touches the network, git packages
  included. Without a lockfile the vendor directory serves as the index.
- **`[patch]`**: `[patch.crates-io] foo = { path = … }` or `{ git = … }`
  replaces the registry package; without a lockfile the replacement is
  resolved and pinned, and it has to satisfy the requirement, as with Cargo.

`[env]` in a Cargo config is applied to rustc, build scripts and the programs
`mitts run` and `mitts test` start, with Cargo's `force` and `relative` rules;
the config files are inputs, so a changed value rebuilds what read it.

Without a `Cargo.lock`, Mitts resolves one the way Cargo does: highest
non-yanked version per requirement, features flowing along the edges, an
optional dependency included only when a feature turns it on, one version per
compatibility range. The result is a lockfile Cargo accepts as its own.

### GitHub Actions

This repository is also a GitHub Action, **Setup Mitts**: it installs a verified
Mitts release (the archive is checked against the published SHA-256 sums) and
restores Mitts' build cache; `alex09x/mitts/save` prunes and saves it at the end
of the job. Linux x86-64 and ARM64, macOS on Apple Silicon, Windows x86-64.

```yaml
steps:
  - uses: actions/checkout@v4
  - uses: dtolnay/rust-toolchain@stable
  - uses: alex09x/mitts@v0
  - run: mitts test
  - uses: alex09x/mitts/save@v0
    if: always()
```

Inputs, outputs, the cache key and limits: [docs/github-action.md](https://github.com/alex09x/mitts/blob/main/docs/github-action.md).
Marketplace listing: [Setup Mitts](https://github.com/marketplace/actions/setup-mitts).

## How it works

```text
Cargo.toml + Cargo.lock
        │
        ▼
 resolve ─── reuse Cargo.lock, or resolve against the crates.io sparse index
        │
        ▼
 fetch ───── download .crate archives in parallel, verify, unpack once per machine;
        │    clone git dependencies with the system git at the locked commit
        │
        ▼
 plan ────── compilation units: lib · bin · test · build script · proc macro
        │    with features, targets and dependency edges (Cargo's resolver rules)
        ▼
 key ─────── SHA-256 over toolchain, target, profile, flags, features,
        │    source contents, dependency keys and tracked environment
        ▼
 execute ─── parallel DAG of direct rustc calls, pipelined on .rmeta
             hit  → restore from the store (reflink, read-only link or copy)
             miss → lock the key, compile, publish atomically to the store
```

A unit's key includes its dependencies' **keys**, not their output bytes, so a
change anywhere below a unit changes its key. Build scripts run in a staging
directory; their directives (`rustc-cfg`, `rustc-link-*`, `rustc-env`, …) enter
the key of the unit they configure, and their `rerun-if-*` declarations decide
when a cached run can be reused.

After a successful build Mitts records a snapshot of the workspace. If nothing
in it changed, the next build skips straight to the result. Any mismatch falls
back to the full keyed build, so the fast path never skips work the protocol
would do.

The full protocol — key derivation, locking, build scripts, the fast path,
store layout and garbage collection — is in
[docs/architecture.md](https://github.com/alex09x/mitts/blob/main/docs/architecture.md).

## Architecture

Mitts is a language-neutral core with language adapters on top. The core knows
nothing about Cargo; the Rust adapter turns a Cargo workspace into keyed
actions.

```text
                 ┌──────────────────────────────────────────────┐
  mitts CLI ───▶ │ Rust adapter                                 │
  (src/cli)      │ manifest · resolver · fetcher · features     │
                 │ planner · keys · DAG runner · build scripts  │
                 ├──────────────────────────────────────────────┤
                 │ C/C++ adapter (experimental, Mitts.toml)     │
                 └──────────────────────┬───────────────────────┘
                                        │ actions + keys
                 ┌──────────────────────▼───────────────────────┐
                 │ Core                                         │
                 │ content-addressed store · action cache       │
                 │ key locks · jobserver · fast path · GC       │
                 └──────────────────────────────────────────────┘
```

| Path | What lives there |
| --- | --- |
| `src/cli/` | Command handlers: `build`, `test`, `clippy`, `explain`, … |
| `src/adapter/rust/` | Cargo semantics: manifests, lockfile, sparse index, feature resolution, unit planning, action keys, the DAG runner, build scripts, doctests |
| `src/adapter/c/` | Experimental C/C++ adapter on the same store |
| `src/core/` | Language-neutral store (`cas.rs`), action cache, locks, jobserver, fast path (`build_lock*.rs`), GC, reflinks |
| `docs/` | [Protocol](https://github.com/alex09x/mitts/blob/main/docs/architecture.md), [design decisions](https://github.com/alex09x/mitts/blob/main/docs/decisions), [scenarios](https://github.com/alex09x/mitts/blob/main/docs/scenarios) |
| `tests/` | Integration tests, including Cargo-parity and cache-invalidation tests |
| `scripts/` | Benchmark and audit harness |
| `fixtures/` | Minimal Rust and C projects used by tests |

## What invalidates the cache

A cache hit requires every input below to match. If Mitts cannot see an
input, it does not reuse the result.

| Input | Tracked as |
| --- | --- |
| Toolchain | `rustc -vV` output |
| Target and profile | target triple, profile settings, `RUSTFLAGS` and Cargo config rustflags |
| Features | the unit's resolved feature set (resolver 1 or 2, as Cargo would) |
| Sources | content hashes of the package files and every file rustc reports reading (`include_str!`, `include_bytes!`, modules) |
| Dependencies | the action keys of all dependency units |
| Environment | Relevant `CARGO_*` and `RUST_*` settings, and variables read through `env!` / `option_env!`, with `<unset>` recorded explicitly |
| Cargo configuration | the `.cargo/config(.toml)` files Cargo would read |
| Build scripts | their directives, `OUT_DIR`, and the content of `rerun-if-changed` paths and values of `rerun-if-env-changed` variables |

Configured `rustc-wrapper` and `rustc-workspace-wrapper` programs are invoked for
compilation. Because an arbitrary wrapper can depend on untracked inputs, Mitts
disables action-cache and build-script-cache reuse while either wrapper is active.
This can make those builds slower.

Some proc macros read files from your package while they expand: `sqlx` checks
queries against `.sqlx/`, `askama` compiles `templates/`, `rust-embed` and
`include_dir` embed whole directories. rustc only learns about such reads when
the macro registers them, so declare these crates in the root `Cargo.toml`:

```toml
[workspace.metadata.mitts]          # [package.metadata.mitts] in a single crate
impure-proc-macros = ["sqlx", "askama", "rust-embed"]
```

Crates that depend on a listed macro are keyed on every file in their package
and on their absolute path: an edited template rebuilds them, and another
checkout never reuses them. Every other macro is treated as pure, and its
dependents can be shared across worktrees (`MITTS_SHARE_WORKSPACE_CRATES=1`). Name the crate you depend on; the
macro crate it pulls in (`sqlx-macros`) works too.

## Comparison

A qualitative comparison of how each tool reuses work. It is not a
performance claim.

| | Cargo | Cargo + sccache | Mitts |
| --- | --- | --- | --- |
| Reads `Cargo.toml` / `Cargo.lock` as is | yes | yes | yes |
| Reuse across workspaces and worktrees | no (per `target/`) | yes, per `rustc` call | yes, per unit (your own crates with `MITTS_SHARE_WORKSPACE_CRATES=1`) |
| Key depends on the checkout path | — | yes, unless normalized | no for registry crates; for workspace crates only when not eligible |
| Caches `bin`, test and `proc-macro` units | — | no | yes |
| Caches build-script runs | no | no | yes |
| Concurrent builds of one dependency | wait on the `target/` lock | both may compile on a miss | one compiles, the other reuses |
| Remote / team cache | no | yes (S3, GCS, Redis, …) | [S3](https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md) (optional) |
| Windows | yes | yes | yes (x86-64 MSVC) |

Bazel and Buck2 solve a larger problem — hermetic, multi-language builds with
remote execution — but require their own build files instead of `Cargo.toml`.

## Limitations

Mitts is pre-release. Know these before you rely on it:

- S3 is off by default. Only grant write access to trusted builders. CMake builds can upload binaries and diagnostics.
- **Some units are never cached:** crates of type `cdylib`, `dylib` or
  `staticlib`, and crates whose `env!` reads cannot be tracked. They always
  build; they are reported by `mitts explain`.
- **Workspace crates across checkouts.** Your own crates stay in each
  checkout's `target/` unless `MITTS_SHARE_WORKSPACE_CRATES=1` is set. With it,
  they are reused across worktrees only when their key can be made path-independent (no
  `CARGO_MANIFEST_DIR` reads, no build script, no declared impure proc macro).
  Otherwise the key includes the absolute path. On macOS the linker's debug
  stabs are written relative to the workspace (`-oso_prefix`), so linked
  binaries are shared too; start the debugger in the workspace root for it to
  find the object files of dependencies. Those of your own crates are not
  recorded yet: a macOS backtrace names their functions without file and line.
- **Macros that read your files are yours to declare.** A proc macro is treated
  as pure unless the project lists it (see above). A listed macro's dependents
  follow every file in their package; an unlisted macro that reads a file
  without registering it with rustc can produce a stale result, exactly as
  with Cargo.
- **Build scripts are not sandboxed.** A script that reads files or variables it
  did not declare with `rerun-if-*` can produce a stale result — exactly as with
  Cargo.
- **Unsupported Cargo features fail loudly.** Mitts reports them instead of
  guessing.
- **Same-filesystem zero-copy.** Zero-copy unit promotion from staging requires
  `MITTS_CACHE_DIR` and the workspace `target/` directory to reside on the same
  filesystem mount. Crossing filesystem boundaries safely falls back to standard copy.

**Don't use Mitts yet** if you need a team cache or a stable release. Cargo, optionally with sccache, is the safe choice there.

## Performance

Measured with Mitts `0.3.17` across **100 open-source Rust projects** on macOS (Apple M2 Ultra, APFS) and Linux ARM64 (XFS), and **90** on Linux x86_64 (AMD Ryzen 9 9950X, XFS), against plain `cargo` and `cargo` with `sccache` (`0.17.0`). Every reading is the median of 3 repeats with diagnostic, exit-code and test-result parity checked; all measured projects stay in the totals (`0`, `7` and `0` runs flagged noisy), and no figure exceeds the measurement: baselines are truncated and Mitts is rounded up ([ROADMAP M8](https://github.com/alex09x/mitts/blob/main/ROADMAP.md)). The full study, every project and the method are on [mittsbuild.com/the-hundred](https://mittsbuild.com/the-hundred/). Mitts then stored the projects' own crates in the shared store too; since 0.5.8 that takes `MITTS_SHARE_WORKSPACE_CRATES=1`.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-scenarios-light.svg" width="920" alt="Build time of the median project across six scenarios: Cargo, Cargo + sccache, and Mitts">
  </picture>
</p>

Each row is the build time of the median project (every tool's own median over the projects, linear scale per row), with the number of projects on which Mitts finished first beside it. On macOS the median project builds its 12 worktrees in **32 s** with `cargo`, **31 s** with `cargo` + `sccache` and **3.8 s** with Mitts. With a warm local store, a second clean worktree takes **1.7 s**, **1.6 s** and **79 ms**; a branch hop **627 ms**, **209 ms** and **27 ms**; a build with nothing changed **100 ms**, **41 ms** and **9 ms**. Mitts is first on 99–100 of 100 projects in those four scenarios (71 of 71 for the second worktree).

Where Mitts does not win:

- **Cold build, empty cache.** Plain `cargo` finishes first on 71 of 100 macOS projects (60 of 90 on Linux x86_64, 77 of 100 on Linux aarch64), by up to 6.2 s on the largest ones, because Mitts hashes inputs and fills an empty store. The median project takes **1.7 s** with `cargo` and **2.0 s** with Mitts. Mitts is ahead of a cold `sccache` (**2.4 s**, Mitts first on 86 of 100).
- **Edit one file.** The median project takes **364 ms** with `cargo`, **596 ms** with `sccache` and **315 ms** with Mitts, and Mitts is first on 49 of 71 projects against `cargo`. `cargo` is first on the other 22 (21 of 64 on x86_64, 29 of 71 on aarch64), by up to 2.6 s on macOS and 8.6 s on x86_64, because it reuses `rustc` incremental compilation inside a large crate while Mitts caches whole crate units.
- **Replay of 10 commits** (not in the chart): split, Mitts first on 58 of 100 projects on macOS with close medians (**5.6 s** with `cargo`, **5.8 s** with Mitts).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-light.svg">
    <img src="https://raw.githubusercontent.com/alex09x/mitts/main/docs/img/bench-swarm-light.svg" width="920" alt="12-worktree build scoreboard across 100 Rust projects: time, CPU, compiler runs, and disk written">
  </picture>
</p>

Building **12 parallel worktrees** on 4 commits across all projects, totals per machine:

| Machine | Time: `cargo` / `sccache` / Mitts | `rustc` runs: `cargo` / Mitts | Disk written: `cargo` / Mitts |
|---|---|---|---|
| macOS, APFS, M2 Ultra (100 projects) | 76 min / 73 min / **13 min** | 90,961 / **6,905** | 641 GB / **112 GB** |
| Linux x86_64, XFS, Ryzen 9 9950X (90 projects) | 60 min / 52 min / **9 min** | 75,049 / **6,162** | 651 GB / **106 GB** |
| Linux aarch64, XFS (100 projects) | 78 min / 76 min / **22 min** | 90,544 / **7,348** | 743 GB / **121 GB** |

CPU time on macOS drops from **20.3 h** (`cargo`) and **8.0 h** (`sccache`) to **2.7 h**. The x86_64 machine measured 90 projects, not 100: ten projects are missing from that run (similar, smallvec, smol, syntect, tealdeer, tera, textwrap, tokei, tower-http, xh), and the cause is not recorded.

## Status

| Area | State |
| --- | --- |
| `Cargo.toml` / `Cargo.lock` reading, sparse-index resolution | done |
| Feature resolution (resolver 1 and 2) | done |
| Parallel fetcher and global source store | done |
| Native DAG runner, pipelined `rustc`, jobserver | done |
| Content-addressed store and action cache | done |
| Build script execution and caching | done |
| No-op fast path | done |
| `check`, `clippy`, `fmt`, `test` (incl. doctests), `coverage` | done |
| Conservative GC with quotas | done |
| C/C++ adapter on the same store | experimental |
| [`mitts cmake build`](https://github.com/alex09x/mitts/blob/main/docs/cmake.md) (Linux) | experimental |
| Path-independent keys for workspace crates | partial |
| Reproducible benchmark study | done |
| Remote / team cache | [S3](https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md) (optional) |
| Windows (x86-64 MSVC) | done, binaries with 0.5.0 |
| Cross-compilation (`--target`) | done |

Milestones and evidence: [ROADMAP.md](https://github.com/alex09x/mitts/blob/main/ROADMAP.md).

## FAQ

**Does Mitts replace Cargo?**
Mitts reads the existing Cargo manifests and lockfiles and provides the Rust
build/test workflow for this project. Its own CI and release workflows use Mitts
without invoking Cargo. Cargo remains available to external users who need it.

**Can I use it in CI?**
Yes. Each runner keeps a local cache. Runners can also share compatible build results through a private S3 bucket.

**Will it fight with rust-analyzer or existing Cargo outputs?**
Mitts uses the same default output paths as Cargo. Its shared artifact store stays
separate, and `mitts clean` removes the target directory as `cargo clean` does, waiting for a Cargo build that is using it; the shared store is not touched.

**Where is the cache and how do I clear it?**
`--cache-dir`, else `$MITTS_CACHE_DIR`, `$XDG_CACHE_HOME/mitts` or
`~/.cache/mitts`; everything Mitts caches lives under that one root. Use
`mitts gc` to prune within quotas; deleting the directory is also safe when no
build is running.

**Why was a unit not cached?**
Run `mitts explain`. It lists every unit and the reason it is or is not
eligible for the cache.

## Design rules

- Keep build and cache orchestration language-neutral. Language semantics live
  in adapters; Rust is the first one.
- A cache hit needs complete, tracked inputs. Unknown inputs are treated as
  changed.
- Shared artifacts are immutable and verified before use. Mutable state stays
  in each workspace. No hardlinks to writable files, no timestamp tricks.
- Cleanup never touches artifacts of an active build.

Contributor and agent rules: [AGENTS.md](https://github.com/alex09x/mitts/blob/main/AGENTS.md).
Architecture decisions: [docs/decisions](https://github.com/alex09x/mitts/blob/main/docs/decisions).

## Author

[Alexander Panasenko](https://prod.codes/about/) · alex@prod.codes ·
[mittsbuild.com](https://mittsbuild.com)

## Citation

To cite Mitts, use the archived release. The concept DOI
[10.5281/zenodo.24030067](https://doi.org/10.5281/zenodo.24030067) always resolves to the
latest version; the version DOI of 0.6.6 is
[10.5281/zenodo.25527282](https://doi.org/10.5281/zenodo.25527282). GitHub's
"Cite this repository" reads [CITATION.cff](https://github.com/alex09x/mitts/blob/main/CITATION.cff).

```bibtex
@software{panasenko_2026_25527282,
  author    = {Panasenko, Alexander},
  title     = {Mitts Build — Rust-first build system with a machine-wide, content-addressed artifact cache},
  year      = {2026},
  publisher = {Zenodo},
  version   = {0.6.6},
  doi       = {10.5281/zenodo.25527282},
  url       = {https://doi.org/10.5281/zenodo.25527282}
}
```

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](https://github.com/alex09x/mitts/blob/main/CONTRIBUTING.md) says how to
report a bug, build and test the checkout with Mitts, and where to start
([good first issues](https://github.com/alex09x/mitts/labels/good%20first%20issue)).

## License

Dual-licensed under [MIT](https://github.com/alex09x/mitts/blob/main/LICENSE-MIT) OR [Apache-2.0](https://github.com/alex09x/mitts/blob/main/LICENSE-APACHE), at your option.
