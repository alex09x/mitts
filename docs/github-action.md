# Mitts in GitHub Actions

Two small composite actions install a verified Mitts release and keep its build cache between runs.

```yaml
steps:
  - uses: actions/checkout@v4
  - uses: dtolnay/rust-toolchain@stable
  - uses: alex09x/mitts@v0.5.32
  - run: mitts test
  - uses: alex09x/mitts/save@v0.5.32
    if: always()
```

Pin the action to a release tag or to a full commit SHA. The setup action installs the release you ask for with the installer that ships in the same ref, and the installer checks the archive against the published SHA-256 sums before it installs.

## What gets cached

Mitts keeps its own content-addressed store and action cache in one directory (by default `~/.cache/mitts`). That directory is the whole cache: Mitts does not need the Cargo registry or `target/` to be restored, so a Cargo-oriented cache action only adds weight.

Each job keeps one cache entry per line: `mitts`, the runner OS and architecture and your `cache-key` text if you set one, followed by a fingerprint of the store, for example `mitts-Linux-X64-3f9c0a1b2d4e5f60` or `mitts-Linux-X64-driver-3f9c0a1b2d4e5f60`. If some jobs of a repository set `cache-key` and others do not, set it on all of them: a job without one restores by the shorter prefix and may pick up another job's entry. The setup action restores the newest entry of the line by prefix. The save action runs `mitts gc`, which bounds the store and drops entries an older Mitts layout left behind, and then fingerprints the sorted list of store files. Store objects are named by their content, so the fingerprint changes exactly when the store does: an unchanged store is not uploaded, and a changed one is saved under its new fingerprint. Neither the lockfile nor the Mitts version is part of the key, because every entry inside the store is already keyed by its own inputs; a store entry that no longer matches is never reused and ages out under `mitts gc`.

## setup action: `alex09x/mitts`

| Input | Default | Meaning |
|---|---|---|
| `version` | latest stable | Release to install, `vX.Y.Z` or `X.Y.Z`. |
| `cache` | `true` | Restore the cache. Set `false` to only install. |
| `cache-key` | empty | Extra text for the key, for example a job name. Use it when jobs build different things. |
| `cache-dir` | platform default | Cache root. Order when empty: `MITTS_CACHE_DIR`, `XDG_CACHE_HOME/mitts`, `~/.cache/mitts`. |

| Output | Meaning |
|---|---|
| `version` | The installed version, for example `0.5.32`. |
| `cache-dir` | The cache root used. It is also exported as `MITTS_CACHE_DIR` for the rest of the job. |
| `cache-hit` | `true` when an entry of this cache line was restored. |

## save action: `alex09x/mitts/save`

Runs `mitts gc` to bound the store, then saves it under the store's fingerprint. Nothing is saved when the store is the one that was restored.

Only trusted runs write the cache: a push, a manual or a scheduled run on the default branch or on a protected branch. Pull requests and merge queue runs restore the cache and save nothing, and the job log says why. A pull request therefore cannot plant an entry that a later build on the default branch would restore, and its caches do not push the default branch's out of the repository budget. The cache of the default branch is visible to every pull request, so pull requests still start warm.

| Input | Default | Meaning |
|---|---|---|
| `max-bytes` | 2 GiB | Prune the store to at most this size before saving, oldest objects first. |
| `save-on-pull-request` | `false` | Also save from `pull_request` runs whose branch is in this repository. Forks never save. GitHub scopes such a cache to the pull request. |
| `delete-superseded` | `false` | After a successful save, delete the older entries of the same line on the same branch, so the line keeps one entry. Needs `permissions: actions: write` in the job. |
| `token` | `github.token` | Token used to list and delete superseded caches. |

Use `if: always()` to keep the work of a failed build, which still speeds up the retry. The save action must run after the setup action in the same job.

## Supported runners

Linux x86-64 and ARM64, macOS on Apple Silicon, and (from 0.5.0) Windows x86-64, where the action's bash steps run in Git Bash. Intel macOS and Windows on ARM64 have no prebuilt Mitts. A Rust toolchain and a native linker must already be present, as with any Rust build; `dtolnay/rust-toolchain` or the preinstalled toolchain both work.

## Limits

GitHub keeps 10 GB of caches per repository and evicts the least recently used. A cache entry cannot be overwritten, so every save of a changed store adds an entry, and the old ones stay until GitHub evicts them. Set `delete-superseded: 'true'` to remove them as soon as the new entry is saved, and lower `max-bytes` when several workflows share the repository budget.
