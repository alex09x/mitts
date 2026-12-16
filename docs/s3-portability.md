# What can move between machines

[Setup and recovery](s3-cache.md) · [Validation results](https://github.com/alex09x/mitts/issues/308)

A cache hit depends on the compiler, the compilation target and the inputs to one Rust unit. Sharing a bucket does not make two builds compatible. The [Rust adapter](../src/adapter/rust/remote.rs) limits remote reuse to immutable external libraries with no dependencies, build script or tracked environment reads. Workspace outputs, binaries, proc macros and native build products stay local.

## What separates two builds

| Input | How Mitts handles it |
| --- | --- |
| Source | The [immutable package label](../src/adapter/rust/unit_inputs.rs) includes package identity and the lock checksum when available. Mutable path sources stay local. |
| Dependencies and features | The [action key](../src/adapter/rust/key.rs) includes sorted features and dependency keys. A library with dependencies currently skips S3. |
| Compiler and target | The namespace includes a hash of the toolchain version and the unit's target triple. Host tools and their dependencies use the host triple in a cross-build. The toolchain probe relies on rustc version information. Use identical toolchains and sysroots across the pool. |
| Profile and flags | [Unit flags](../src/adapter/rust/key_flags.rs) distinguish build mode, crate types, host role, debug info, optimization, panic strategy, codegen units, incremental settings and LTO. Mitts skips S3 for nonempty Rust flags in the environment or configuration, wrappers, coverage, custom JSON targets and native CPU arguments. |
| Linker and native inputs | Linking units track configured linker settings locally. No final link output goes to S3. Arbitrary system libraries, SDKs and native tools have no portable identity here. |
| Paths | The [compiler remap](../src/adapter/rust/compiler_remap.rs) gives eligible sources a stable path. Publication rejects output containing the original package directory. Split debug paths can still separate local keys. |
| Environment | The [environment filter](../src/core/build_env.rs) and per-unit settings contribute to the key. An unhashable key or a key tied to a checkout cannot travel. |

After a local miss, the holder of the unit lock checks the local store again before contacting the bucket. The reader checks the action identifier, file names, lengths and SHA-256 hashes. It publishes a local action only after all objects are available. The usual [local restore path](../src/adapter/rust/dag_cache.rs) then stages the artifacts. A writer controls both the record and the bytes it describes. Grant write access only to principals you trust to provide compiled code.

## Client choice

[The transport](../src/core/s3.rs) uses rusty-s3 0.12 for SigV4 and the existing ureq, URL and Rustls stack for HTTP and TLS. This keeps a synchronous interface across Linux, macOS and Windows. The change adds 14 package entries to Cargo.lock, including a second SHA-2 version. These dependencies compile even with remote access disabled.

Signed requests last 60 seconds. Requests time out after 10 seconds per attempt. The client refuses redirects and reports status codes or fixed error messages without including signed URLs. The [profile reader](../src/core/s3/profile.rs) picks up rotated credentials on the next action. Use an external credential manager to renew role sessions. The client does not run profile commands or query instance metadata.
