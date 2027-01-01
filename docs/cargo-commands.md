# Cargo commands in Mitts

Mitts reads Cargo manifests, lockfiles and [configuration](cargo-config.md).
Use `mitts --list` to discover commands, including installed external tools.
The [command reference](https://mittsbuild.com/docs/#commands) lists flags by
command. Global options include `--config`, `--color` and `-C DIR`. Use
`mitts +TOOLCHAIN` to select a toolchain.

| Command | What it does | Differences from Cargo |
|---|---|---|
| `build`, `check`, `test`, `run`, `bench`, `rustc`, `clippy`, `fmt` | Build with the shared cache | `--artifact-dir` (Cargo: unstable) copies final artifacts; `rustc --profile test` and `bench` are refused |
| `doc`, `rustdoc` | rustdoc for the package and its dependencies into `target/doc` | Of two versions of a crate the newest is documented |
| `fix` | Applies rustc's machine-applicable suggestions until none are left | `--edition` applies the migration lints; set `edition` in Cargo.toml yourself |
| `new`, `init` | Package files, the repository and its ignore file (`git`, `hg`, `pijul`, `fossil`), workspace membership | |
| `add`, `remove` | Edit Cargo.toml in place, comments and order kept, then the lock | `--base`, `--public` (Cargo: unstable) are refused |
| `update`, `generate-lockfile` | Resolve Cargo.lock: `-p`, `--precise`, `--recursive`, `--workspace`, `--dry-run` | `--publish-time` (Cargo: unstable) is refused |
| `tree` | The dependency graph: `-i`, `-d`, `-e` (with `features`), `--depth`, `--prefix`, `--charset`, `-f`, `--prune` | |
| `metadata`, `pkgid`, `locate-project` | Package information as Cargo prints it | |
| `fetch`, `vendor` | Sources into the shared store (`fetch --target`: only what a build for that target uses); a `vendor/` copy with `.cargo-checksum.json` | |
| `package`, `publish` | A verified `.crate`; upload to crates.io or `--registry` | `--exclude-lockfile`, `--message-format` (Cargo: unstable) are refused |
| `install`, `uninstall` | Build a binary from a registry, `--path` or `--git` into `<root>/bin`, tracked in `.crates.toml` / `.crates2.json` | |
| `search`, `info`, `login`, `logout`, `owner`, `yank` | The registry's web API; tokens through the configured credential providers (`$CARGO_HOME/credentials.toml` by default) | |
| `report future-incompatibilities` | Shows a report kept by a build (every build that finds future-incompatible dependency code keeps one; `--future-incompat-report` prints it at once) | |
| `clean` | Removes the target directory, or with `-p`, `--doc`, `--profile`, `--release`, `--target` part of it; `--dry-run`; waits for a running Cargo build | `--cache` also prunes the shared cache |
| `version`, `help` | | |

Commands Mitts adds: `explain` (the plan and why each unit is or is not cached),
`coverage` / `llvm-cov`, `gc` (prune the shared cache), `shim` (see below). The experimental
[Linux CMake adapter](cmake.md) runs with `mitts cmake build`.

## Workspace selection

At the root, `default-members` selects the default packages. Without it,
a virtual workspace selects all members and a nonvirtual one selects the root
package. From a member directory the current package is selected. In-tree
path dependencies are members unless excluded.

Use `mitts build --workspace --exclude 'tools-*'` to omit a group or
`mitts test -p 'api-*'` to select one. Quote globs to prevent shell expansion.
For a single package, try `mitts run -p app@0.1.0`. Select a single target for
compiler arguments, for example `mitts rustc --example demo -- --print cfg`.
Use `mitts metadata --format-version 1 --no-deps` to inspect membership
without resolving dependencies.

To see why a build reused one unit and rebuilt another, save the key inputs of one plan and
compare a second plan with them:

```sh
mitts explain --features local-web --snapshot base.json
mitts explain --features local-web,preserve_order --compare base.json
```

Each unit is `same` (its key matches, so the artifact can be reused), `changed`, `added` or
`removed`. A changed unit lists what differs: features, dependencies, dependencies whose own
key changed, key flags such as the optimization level, and edited, added or removed source
files. Add `--json` for a machine-readable report.

## A `cargo` that runs Mitts

`mitts shim` creates `cargo` (`cargo.exe` on Windows) in `$CARGO_HOME/mitts-shim`, or in
`--dir DIR`. Put that directory ahead of Cargo on `PATH`, and scripts, editors and tools that
run `cargo build`, `cargo test` or `cargo metadata` get Mitts without changes. On Linux and
macOS the shim is a symbolic link. On Windows, `cargo.exe` is a small launcher that stores
the absolute path to `mitts.exe`. Replacing Mitts at the same path takes effect on the next
command. No administrator privileges are needed in a directory you can write to.

If you created a Windows shim before 0.6.18, run `mitts shim` once with the new version.
Use the same `--dir DIR` if you chose a custom directory. Repeat this if you move
`mitts.exe` to a different path.

`cargo --version`, `cargo -V`, `cargo -vV` and `cargo version` still answer from the real
Cargo, because tools read them to learn the toolchain. The real Cargo is the first `cargo`
on `PATH` that is not the shim, so the shim never starts itself. `MITTS_CARGO_SHIM=off`
sends every command to the real Cargo. `mitts shim --remove` deletes the shim, and only
when it is Mitts.

External subcommands work as in Cargo: `mitts NAME ARGS` runs `cargo-NAME NAME ARGS` from
`$CARGO_HOME/bin` or `PATH` (`mitts nextest run`, `mitts expand`), with `CARGO` set to Mitts,
so a tool that calls `$CARGO` back goes through Mitts. An unknown name is Cargo's
`no such command` error, with a suggestion for a typo. `mitts --list` prints the built-in
commands, aliases and the `cargo-NAME` tools found.

## `-Z build-std`

On a nightly toolchain, `-Z build-std[=CRATES]` and `-Z build-std-features[=FEATURES]` build
the standard library from the toolchain's `rust-src` component, as Cargo does: the same
crates (`std` by default; `core,alloc` for `no_std`), the same features and the same rustc
flags, with the project's profile. The standard library goes into the shared cache like any
dependency, so a second project or worktree on the same toolchain, target and profile reuses
it instead of compiling it again. `[unstable] build-std` and `build-std-features` in the
Cargo configuration work too. Other `-Z` flags of Cargo are refused with an error naming the
supported ones; rustc's `-Z` flags go through `RUSTFLAGS`.

## Nightly profile settings

The profile settings Cargo takes behind `cargo-features` work in `Cargo.toml` and in the
Cargo configuration: `panic = "immediate-abort"`, `codegen-backend`, `rustflags` and
`trim-paths` (with Cargo's remaps of the sysroot, registry, git and path sources and the
target directory). Like the other settings, they apply to package overrides and
`build-override` and are part of the cache key. Mitts does not ask for the
`cargo-features` entry or the `-Z` flag that enables each one in Cargo, and accepts
`-Z panic-immediate-abort`, `-Z codegen-backend`, `-Z profile-rustflags` and `-Z trim-paths`.
rustc takes these flags on a nightly toolchain only. `panic = "immediate-abort"` also needs
`-Z build-std`, so that the standard library is built with it.

## `rust-version`

A build fails before compiling anything when a package of the build declares a
`rust-version` newer than the rustc in use, with Cargo's message. `--ignore-rust-version`
skips the check.
