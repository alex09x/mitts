# Demo: hyperfine 1.19.0 on Mitts 0.5.10, first build, no-op rebuild, second worktree

One recording run on 2026-11-30 02:13 UTC, right after the
[ripgrep recording](../2026-11-30-ripgrep-0.5.10/), with the same script. hyperfine is one
package with many dependencies, so almost all of a second worktree comes from the cache.
It shows what happens; it is not a benchmark.

- Mitts 0.5.10 (dd26388), rustc 1.99.1
- Apple M2 Ultra, 24 cores, 128 GB, macOS 15.7.8, APFS
- hyperfine 1.19.0 (12fec42), dev profile, empty Mitts cache, sources fetched first
- Normal terminal priority (31); other programs on the machine were not stopped

| Step | Wall | Units |
|---|---|---|
| `mitts fetch` (not part of the build) | 3.6 s | 155 packages |
| 1. first build, empty cache | 7.9 s | 88 compiled |
| 2. same build again, nothing changed | 0.013 s | no-op |
| 3. second worktree of the same commit, empty `target/` | 2.8 s | 4 compiled, 84 from the cache (restore 0.23 s) |

The 4 compiled in step 3 are hyperfine's own package: workspace crates are not shared
across checkouts unless `MITTS_SHARE_WORKSPACE_CRATES=1`. The 84 restored are its
dependencies. The first build prints rustc's warnings for hyperfine's own code.

## Files

- `demo.sh` — the script that was run (`script -r rec.script bash demo.sh` in Terminal.app).
- `rec.script` — the terminal recording with timing; replay on macOS: `script -p rec.script`.
- `transcript-full.txt` — the recording as text, progress frames included.
- `transcript.txt` — the same without progress frames.

## Repeat it

```sh
git clone --depth 1 --branch v1.19.0 https://github.com/sharkdp/hyperfine.git hf-a
cd hf-a
export MITTS_CACHE_DIR=$PWD/../cache   # a fresh, empty cache
mitts fetch
mitts build                            # 1. first build
mitts build                            # 2. nothing changed
git worktree add --detach ../hf-b HEAD && cd ../hf-b
mitts build                            # 3. second worktree
```
