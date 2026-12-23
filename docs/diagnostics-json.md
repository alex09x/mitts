# Machine-readable and compact diagnostics

`mitts build`, `mitts check`, `mitts clippy`, `mitts test`, `mitts bench`, and `mitts run` accept `--message-format`:

| Value | Meaning |
|---|---|
| `human` (default) | Progress, banners and rendered multi-line diagnostics. |
| `short` | Single-line `file:line:col: level: message` diagnostics on stderr without Mitts banners. |
| `json` | Cargo-compatible JSON lines on stdout; nothing else is printed there during compilation. |
| `json-diagnostic-short` | JSON lines on stdout whose `compiler-message.message.rendered` uses single-line short text. |
| `json-diagnostic-rendered-ansi` | JSON lines on stdout whose `compiler-message.message.rendered` preserves ANSI color escapes. |
| `json-render-diagnostics` | Omits `compiler-message` records from stdout, renders diagnostics to stderr instead, and still emits `build-finished` on stdout. |

Cargo's comma-separated JSON modifiers work as well (`json,json-diagnostic-short`,
`json,json-diagnostic-rendered-ansi`, `json-render-diagnostics,json-diagnostic-short`, and
`json-render-diagnostics,json-diagnostic-rendered-ansi`). Both `--message-format json` and
`--message-format=json` work. Conflicting combinations (`human,json`, `json,json-render-diagnostics`,
`json-diagnostic-short,json-diagnostic-rendered-ansi`) or unknown values are rejected with exit code 2.

## When a build fails

Every command prints what the compiler said once, on stderr, and closes with one line per crate
that failed, in Cargo's words:

```text
error: could not compile `demo` (lib) due to 2 previous errors; 1 warning emitted
```

A build script that ends with an error is shown with its output (`error: failed to run custom build
command for ...`). The compiler's command and exit status follow under `Caused by:` with `-v`, and
without it when the compiler was killed or crashed, since it has not said anything then.

In the JSON formats the diagnostics are records on stdout and this line stays on stderr.

## Quiet mode (`-q` / `--quiet`)

`mitts build`, `mitts check`, `mitts clippy`, `mitts test`, `mitts coverage` (`llvm-cov`), `mitts bench`,
and `mitts run` accept `-q` / `--quiet`:

- Suppresses Mitts banners, progress bars, `[mitts::stats]`, and decorative stage footers.
- In `mitts test -q`, standard libtest binaries receive `-q` and per-binary `Running ...` / `Doc-tests ...`
  headers are suppressed; test failures and the final `test result: ...` summary remain visible and the
  exit code is unchanged.
- In `mitts test -c -q`, per-test `PASS [...]` lines and stage banners are suppressed while `FAIL [...]`
  output and the `Summary [...]` line remain visible.

## The JSON stream

With `json` (and `json-diagnostic-short` / `json-diagnostic-rendered-ansi`), each line of stdout during
the build phase is one JSON object with a `reason`.

`compiler-message` is written once per compiler diagnostic, in the order units finish:

```json
{"reason":"compiler-message","package_id":"path+file:///w/demo#0.1.0","manifest_path":"/w/demo/Cargo.toml",
 "target":{"kind":["lib"],"crate_types":["lib"],"name":"demo","src_path":"/w/demo/src/lib.rs",
  "edition":"2021","doc":true,"doctest":true,"test":true},
 "message":{"$message_type":"diagnostic","level":"error","code":{"code":"E0308"},"spans":[],"rendered":"..."}}
```

`message` is the diagnostic as rustc (or Clippy) emitted it, including `level`, `code`, `spans`,
`children` and `rendered`. `package_id` and `target` are the ones `mitts metadata` prints. The unit
tests of a library or binary have the target of the library or binary.

`compiler-artifact` is written for every target the command needs, compiled or taken from the cache
(`fresh`):

```json
{"reason":"compiler-artifact","package_id":"path+file:///w/demo#0.1.0","manifest_path":"/w/demo/Cargo.toml",
 "target":{"kind":["bin"],"crate_types":["bin"],"name":"demo","src_path":"/w/demo/src/main.rs"},
 "profile":{"opt_level":"0","debuginfo":2,"debug_assertions":true,"overflow_checks":true,"test":false},
 "features":[],"filenames":["/w/demo/target/debug/demo"],"executable":"/w/demo/target/debug/demo",
 "fresh":false}
```

The files of a selected package are in the target directory. A dependency's library is in the cache,
where its dependents read it.

`build-script-executed` follows for each build script, run now or before: `cfgs`, `env`,
`linked_libs`, `linked_paths` and `out_dir`. Cargo also has a `compiler-artifact` record for the
script's own executable; Mitts has none.

A build with JSON output does not use the fast build lock, so that a run with nothing to compile
names every target too.

`build-finished` closes the compilation stream:

```json
{"reason":"build-finished","success":false}
```

`success` is false when any unit failed or the build could not start. The process exit code is
the same as in human mode.

## Cache

Each diagnostic format (`human`, `short`, `json`, `json-diagnostic-short`, `json-diagnostic-rendered-ansi`)
uses distinct entries in both the action cache and the fast build lock, so cached runs replay
diagnostics in the exact requested format without cross-contaminating other modes.

## Job limit

`-j N` (also `--jobs N`) on `build`, `check`, `clippy`, `test`, `bench`, `run` and `coverage` caps
concurrent native build units like `MITTS_JOBS=N`. The flag wins when both are set. `N` must be a
positive integer.
