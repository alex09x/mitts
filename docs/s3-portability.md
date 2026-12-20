# What can move between machines

[Setup and recovery](s3-cache.md) · [Validation results](https://github.com/alex09x/mitts/issues/308)

A cache hit depends on the compiler, the compilation target and the inputs to one Rust unit. Sharing a bucket does not make two builds compatible. The [Rust adapter](../src/adapter/rust/remote.rs) offers every library from an immutable registry or git package to the bucket, including libraries with dependencies, build scripts and Rust flags. Those inputs are in the unit's key, so a machine with other inputs computes another key and misses. Workspace outputs, binaries, proc macros and native build products stay local.

## What separates two builds

| Input | How Mitts handles it |
| --- | --- |
| Source | The [immutable package label](../src/adapter/rust/unit_inputs.rs) includes package identity and the lock checksum when available. Mutable path sources stay local. |
| Dependencies and features | The [action key](../src/adapter/rust/key.rs) includes sorted features and the keys of every dependency, so a library is reused only over the same dependency graph. |
| Build scripts | A build script's output enters the key of its library. A key that could not be hashed, or one kept per checkout because the output names the checkout, never goes to the bucket. |
| Compiler and target | The namespace includes a hash of the toolchain version and the unit's target triple. Host tools and their dependencies use the host triple in a cross-build. The toolchain probe relies on rustc version information. Use identical toolchains and sysroots across the pool. |
| Profile and flags | [Unit flags](../src/adapter/rust/key_flags.rs) distinguish build mode, crate types, host role, debug info, split debug info, optimization, panic strategy, codegen units, incremental settings and LTO. Rust flags from the environment or configuration enter the key in order, so builds with other flags miss. Mitts skips S3 for `target-cpu=native` (and `target-feature` lists naming `native`), wrappers, coverage and custom JSON targets: their spelling does not say which machine code they produce. |
| Linker and native inputs | Linking units track configured linker settings locally. No final link output goes to S3. Arbitrary system libraries, SDKs and native tools have no portable identity here. |
| Paths | The [compiler remap](../src/adapter/rust/compiler_remap.rs) gives eligible sources a stable path. Before uploading, the writer checks every output for its package directory, its sources directory, the target directory and the cache directory. An output that names one stays local. |
| Split debug info | Unpacked DWARF on Linux records where its `.dwo` files are. See below. Apple's debug objects and packed DWARF stay local. |
| Environment | The [environment filter](../src/core/build_env.rs) and per-unit settings contribute to the key. An unhashable key or a key tied to a checkout cannot travel. |

After a local miss, the holder of the unit lock checks the local store again before contacting the bucket. The reader checks the action identifier, file names, lengths and SHA-256 hashes. It publishes a local action only after all objects are available. The usual [local restore path](../src/adapter/rust/dag_cache.rs) then stages the artifacts. A writer controls both the record and the bytes it describes. Grant write access only to principals you trust to provide compiled code.

## Unpacked DWARF

With `split-debuginfo = "unpacked"` (Zed's dev profile, for example) each object names its `.dwo` file by absolute path, and Mitts points that path into the cache's own `split-dwarf` directory. Two caches have two such paths. For a unit that may travel, the [split DWARF directory](../src/adapter/rust/split_dwarf_dir.rs) records the cache's root followed by slashes up to a fixed length of 200 bytes (`a////b` names `a/b`), and the key names a placeholder instead of the root.

The writer swaps its padded root for `/mitts-split-dwarf` padded to the same length before upload. The reader verifies the published hashes, swaps the placeholder for its own padded root and stores the result under new hashes. Both swaps keep every length, so no offset in an object or archive moves. The rlib and its `.dwo` files then name the reader's cache, where the restore places the `.dwo` files, and a debugger finds them there without the writer's files. A cache root longer than 199 bytes, or one containing `=`, keeps the old behavior: the key names the root and the unit stays local.

Debuggers print the padded path as it is, with its run of slashes. Moving a cache directory leaves the recorded paths pointing at the old location, as with any unpacked DWARF build.

## Proc macros

Proc macros stay local, but the libraries that use one are keyed by it. A library binds its dependencies' `.rmeta`; a proc macro has none, so its dependents normally bind its bytes. With unpacked DWARF those bytes name the cache's `.dwo` directory, its own and that of the host libraries it links, and the linker orders its strings by them, so no two caches produce the same file. On macOS the linked library lists the paths of its object files for the debugger, and on Windows it names its PDB. While S3 is enabled, a proc macro from a registry or git package binds its `.rustc` section instead (in ELF, Mach-O and PE files alike): the crate metadata with the SVH that rustc checks when it loads the macro for a dependent. Its sources appear under `/mitts/registry/<name>-<version>`, so that section is the same on every machine with the same toolchain, and the libraries above it share keys. Host libraries are compiled and imported like any other library, since one can also be linked into a target binary.

A proc macro that embeds a path of its own build, for example `env!("OUT_DIR")`, still differs in its metadata from cache to cache, and the libraries that use it miss.

## Build script output

A library's key includes a hash of every file its build script left in `OUT_DIR`. Those files may record the machine's paths: C objects name the package's sources, which Mitts unpacks under the cache directory, and some scripts write their own `OUT_DIR` into generated code. With S3 enabled the hash replaces the cache root and the script's `OUT_DIR` with a marker first, so the libraries above such a package share keys across caches.

Two more inputs make a script's output the same in every cache. Mitts passes `-fdebug-prefix-map` next to `-ffile-prefix-map` in `CFLAGS`, because GCC forwards only the former to the assembler for `.S` sources (ring, zstd), so their objects name `.` instead of the source directory. And while S3 is enabled, the build script of a registry or git package finds `--remap-path-prefix=<sources>=/mitts/registry/<name>-<version>` in `CARGO_ENCODED_RUSTFLAGS`: scripts such as rustix's compile probes with rustc into `OUT_DIR`, and rustc records its working directory in the probe's hash.

A library whose own output still names the cache (a `file://` link to its sources, an include path in generated code) stays local after the writer's path check; its dependents still share keys.

## Client choice

[The transport](../src/core/s3.rs) uses rusty-s3 0.12 for SigV4 and the existing ureq, URL and Rustls stack for HTTP and TLS. This keeps a synchronous interface across Linux, macOS and Windows. The change adds 14 package entries to Cargo.lock, including a second SHA-2 version. These dependencies compile even with remote access disabled.

Signed requests last 60 seconds. Requests time out after 10 seconds per attempt. The client refuses redirects and reports status codes or fixed error messages without including signed URLs. The [profile reader](../src/core/s3/profile.rs) picks up rotated credentials on the next action. Use an external credential manager to renew role sessions. The client does not run profile commands or query instance metadata.
