# Mitts Link

Mitts Link builds ELF executables and shared libraries for Linux x86-64,
AArch64 and RISC-V 64. It also builds Mach-O executables and shared libraries
for macOS ARM64 and PE executables and DLLs for Windows x64 MSVC.

## Use with Mitts

Install the release for your platform and run `mitts build --release --linker=mitts`
for a native build. The linker is experimental. Omit the flag to use the default.
On Windows, Mitts Link accepts resources and embeds manifests. PDB support
is partial. See the [Windows release notes](../../docs/releases/0.5.22.md)
and [resource support](../../docs/releases/0.5.23.md).

## ELF on Linux

Run from the Mitts checkout:

```sh
mitts build --manifest-path crates/mitts-link/Cargo.toml
crates/mitts-link/target/debug/mitts-link -o app startup.o libimplementation.a
```

The default entry point is `_start`. Use `-e SYMBOL` to select another global
symbol in an executable section. Use `--gc-sections` to discard unreachable
sections. The linker selects the first COMDAT group for each signature and
keeps the live unwind records for the surviving code.

The default ELF emulation is `elf_x86_64`. Pass `-m aarch64linux` for
AArch64 objects or `-m elf64lriscv` for RISC-V 64 objects.

For a PIE, pass `-pie` and `--dynamic-linker` with the absolute path to the
target ELF interpreter. Pass CRT objects by path. Use `-L DIR` and `-l NAME`
to search for libraries, or pass their paths directly.

For a shared library, pass `-shared` and optionally `--soname NAME`. An
anonymous `--version-script FILE` can select public or local symbols by exact
name and set a default scope with `*`. Shared libraries bind symbols at load
time and retain the `.rustc` metadata used by Rust procedural macros.
Mitts Link handles versioned imports, the startup arrays used by glibc, and
PC-relative exception records with personality and LSDA pointers. It supports
all four AMD64 ELF TLS access models: local-exec, initial-exec, local-dynamic,
and global-dynamic.

AArch64 supports local-exec TLS and TLS descriptors. RISC-V supports
local-exec and global-dynamic TLS. RISC-V alignment relocations remove
surplus padding while preserving references to code and data. On AArch64,
`--fix-cortex-a53-843419` keeps ADRP instructions away from the final two
instruction slots of each 4 KiB page. The linker reports an error if the
section alignment or instruction layout prevents that placement.

Archives are processed at their position on the command line. Put a library
after the objects that use it. The entry symbol can also select an archive member.
An archive contributes only members needed to resolve outstanding strong
references, including references from newly selected members. GNU archive long
names work, including the object names produced in Linux Rust `.rlib` files.
Mitts Link reads the GNU `INPUT`, `GROUP`, and `AS_NEEDED` directives used by
system library scripts such as glibc's `libc.so`.

## Using the GCC driver

The experimental option supports native Linux x86-64, AArch64 and RISC-V
64 with GNU Rust toolchains. Install GCC and place `mitts-link` beside
`mitts` or on `PATH`.

```sh
mitts build --release --linker=mitts
```

The Linux release archives include `mitts-link`. The option also works on
`run` and `test` and selects the linker for native executables. Mitts uses
GCC with the SysV hash format for this option and disables build IDs and the
GCC linker plugin.

### Using a custom linker wrapper

On Linux, build Mitts Link and give GCC a directory containing an
`ld.bfd` symlink to it. From the Mitts checkout, set up the symlink with:

```sh
mitts build --release --manifest-path crates/mitts-link/Cargo.toml
linker_dir="$(mktemp -d)"
ln -s "$PWD/crates/mitts-link/target/release/mitts-link" "$linker_dir/ld.bfd"
```

In the same shell, change to the Rust project's directory and run:

```sh
RUSTFLAGS="-Clinker=gcc -Clink-arg=-B$linker_dir/ -Clink-arg=-fuse-ld=bfd \
-Clink-arg=-fno-use-linker-plugin -Clink-arg=-Wl,--hash-style=sysv \
-Clink-arg=-Wl,--build-id=none" mitts build --release
```

This configuration uses the SysV dynamic symbol hash and disables the GCC
linker plugin and build ID. Current gaps include thin archives, copy
relocations, and scripts that change section layout.
The output omits debug sections and static symbols. It accepts `--strip-all`
(`-s`) and keeps the dynamic symbols the loader needs.

## Reusing an x86-64 ELF layout

On Linux x86-64, pass `--incremental-state DIR` to record the result of a full link.
A later invocation can reuse that layout for byte edits to placed code
or data. Mitts Link uses BLAKE3 to hash the input ranges that the link
read, apart from bytes it can copy from edited inputs. It can also verify that a
Rust rebuild renamed hidden LLVM symbols consistently across its objects.
Reuse requires matching symbol bindings, relocations and COMDAT signatures.
The tail of a code or read-only data section can resize when alignment keeps
the next section in the same segment at the same address. The linker keeps
relocation writes before the tail. Sections that carry dynamic exports require
a full link after a resize. When unwind records are present, code sections may
grow from their recorded sizes. A live unwind record with a local reference
that covers the resized section can update its length and any instruction
stream without relocation writes. The record layout and other unwind fields
must match the saved inputs.

The saved layout can also keep one pair of adjacent code or read-only data
sections from the same object. Resizing the first can move the second if the
following section stays at its original address. The linker adjusts isolated,
direct PC-relative references from standalone objects. A change outside the
saved bounds or a reference the linker cannot adjust triggers a full link.

Edits can also move or repeat PC-relative relocations within a saved code or
read-only data section, including growth within its alignment padding. The
targets and their order of first use must match the saved link. Mitts Link
replaces the section and recalculates the displacements from the original
relocation words.

Pass `--reserve-section-space` with `--incremental-state` to give live code and
read-only data from standalone objects room to grow. The linker reserves
space in fixed size classes. An edit that fits its previous class can keep
the addresses of following sections. The added space increases ELF size.
Pass `--reserve-section-space` on a full link to reproduce the same layout.
With GCC, forward it as `-Clink-arg=-Wl,--reserve-section-space`.

Private data labels can move within a reserved ELF string section. Mitts Link
updates 32-bit PC-relative and 64-bit absolute references, including the
corresponding loader addends in a PIE. A moved label with an unsupported or
overlapping relocation requires a full link.

For shared libraries, reuse also checks the export script, SONAME and symbol
resolution options. Same-size changes to the preserved `.rustc` metadata
can be copied into the saved layout.

```sh
mitts-link --incremental-state .link-state -o app startup.o libimplementation.a
```

For the GCC setup above, append
`-Clink-arg=-Wl,--incremental-state=$PWD/target/mitts-link-state` to `RUSTFLAGS`.
The linker creates the directory with mode `0700` and stores separate layouts
for the outputs. State that cannot be verified or loaded triggers a full link.
Set `MITTS_LINK_TRACE=1` when calling the linker directly to report layout hits.

Add `--incremental-history` to keep up to two recorded layouts per output. This
allows a link to reuse an earlier layout after switching source versions. The
two layouts share the 128 MiB allowance per output, and each reuse checks its
own input proofs. With GCC, pass `-Clink-arg=-Wl,--incremental-history` along
with the state-directory flag. A successful save without history retains one
layout per output.

## Mach-O on Apple Silicon

Use the experimental linker for native Apple Silicon executables:

```sh
mitts build --release --linker=mitts
mitts run --linker=mitts
mitts test --linker=mitts
```

Mitts looks for the `mitts-link` executable next to itself, then on `PATH`.
To build the sidecar yourself, run
`mitts build --release --manifest-path crates/mitts-link/Cargo.toml` and put
`crates/mitts-link/target/release` on `PATH`.

The option applies to application and test executables. Host build scripts,
procedural macros and library outputs keep their usual linker choices.
The content of the selected sidecar is part of the executable cache key.
A separate linker selection in Cargo config or rustc flags is a conflict.
Select the target through Mitts and pass extra compiler flags directly.
The experimental option rejects user-supplied response files.

You can also use a custom Clang linker wrapper. Run the first commands from the
Mitts checkout and then build from your Rust project.

```sh
mitts build --release --manifest-path crates/mitts-link/Cargo.toml
tool="$PWD/crates/mitts-link/target/release/mitts-link"
driver="$(mktemp -d)/ld"
cat > "$driver" <<EOF
#!/bin/sh
exec "$tool" --macho-arm64 "\$@"
EOF
chmod +x "$driver"

cd /path/to/rust/project
CARGO_ENCODED_RUSTFLAGS="$(printf '%s\037%s' '-Clinker=clang' "-Clink-arg=-fuse-ld=$driver")" \
  mitts build --release
```

The backend accepts arm64 objects, archives, dylibs and Apple SDK TAPI v4
stubs. It reads Clang's response files and emits PIE executables and dylibs,
including Rust procedural macros. It uses the host's `codesign` for ad-hoc
signatures. Dead stripping can remove individual functions from eligible text
sections and keeps code referenced by unwind metadata.
When using a custom wrapper, use a new wrapper path when replacing the linker binary so build caches
distinguish the tool versions.

Use `-rpath PATH` to record a run path for dependencies with `@rpath` install
names. Binary dylib re-exports can use absolute install names or names relative
to `@loader_path`. Linker LTO and saved-layout reuse are outside the current
Mach-O support.
Weak coalescing for symbol aliases uses the weak flag in the alias's export
trie entry. Legacy dylibs with symbol-table-only exports require conversion
to an image with an export trie.
Library search selects the first candidate in the configured paths.
Use matching Objective-C image-info flags across the input objects.
For Rust builds using `-Cprefer-dynamic`, `-Crpath` records the standard
library search path so the generated executables and build scripts can load it.

## Tests

On Apple Silicon, run the Mach-O integration tests with:

```sh
mitts test --manifest-path crates/mitts-link/Cargo.toml --test macho_executable --test macho_response
```

On Linux x86-64, verify with:

```sh
mitts test --manifest-path crates/mitts-link/Cargo.toml --bin mitts-link --test elf_executable
```

The integration tests use a C compiler driver, GNU `ld`, `ar`, `objcopy` and
`readelf`. They compare output from Mitts Link with reference programs from GNU
`ld`. The C++ exception test uses a C++ compiler and the system unwind
libraries. Runtime checks cover glibc startup, shared-library calls, per-thread
TLS initialization and isolation, and exception unwinding. The suite also
checks deterministic output and failure handling.
