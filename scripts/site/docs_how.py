# Mitts Build — a Rust-first build system with a machine-wide, content-addressed artifact cache
# Copyright (c) 2026 Alexander Panasenko
#
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Documentation: the mechanism of the machine-wide cache. Facts follow docs/architecture.md and docs/cache-limits.md."""

SHARED_STORE_SVG = """<svg class="diagram" viewBox="0 0 860 330" role="img" aria-label="Three workspaces restore objects from one machine-wide store">
<rect class="d-box" x="20" y="20" width="220" height="80" rx="6"/><text class="d-t" x="130" y="52" text-anchor="middle">project-a/target</text><text class="d-s" x="130" y="76" text-anchor="middle">workspace (mutable)</text>
<rect class="d-box" x="20" y="125" width="220" height="80" rx="6"/><text class="d-t" x="130" y="157" text-anchor="middle">project-a worktree 2</text><text class="d-s" x="130" y="181" text-anchor="middle">another checkout, same code</text>
<rect class="d-box" x="20" y="230" width="220" height="80" rx="6"/><text class="d-t" x="130" y="262" text-anchor="middle">project-b/target</text><text class="d-s" x="130" y="286" text-anchor="middle">other project, same serde</text>
<rect class="d-store" x="420" y="20" width="420" height="290" rx="8"/>
<text class="d-t" x="630" y="50" text-anchor="middle">v2/&lt;target&gt;/&lt;toolchain hash&gt;/</text>
<rect class="d-box" x="445" y="68" width="370" height="64" rx="5"/><text class="d-t" x="630" y="94" text-anchor="middle">actions/aa/bb/cc/&lt;id&gt;</text><text class="d-s" x="630" y="116" text-anchor="middle">action key → list of output objects</text>
<rect class="d-box" x="445" y="146" width="370" height="64" rx="5"/><text class="d-t" x="630" y="172" text-anchor="middle">cas/aa/bb/cc/&lt;sha256&gt;</text><text class="d-s" x="630" y="194" text-anchor="middle">immutable, read-only (0444)</text>
<rect class="d-box" x="445" y="224" width="370" height="64" rx="5"/><text class="d-t" x="630" y="250" text-anchor="middle">locks/aa/bb/cc/</text><text class="d-s" x="630" y="272" text-anchor="middle">one lock per action</text>
<path class="d-arrow" d="M240 60 H420"/><path class="d-arrow" d="M240 165 H420"/><path class="d-arrow" d="M240 270 H420"/>
<text class="d-s" x="330" y="52" text-anchor="middle">restore</text><text class="d-s" x="330" y="157" text-anchor="middle">restore</text><text class="d-s" x="330" y="262" text-anchor="middle">restore</text>
</svg>"""

KEY_SVG = """<svg class="diagram" viewBox="0 0 860 300" role="img" aria-label="Inputs of a compilation unit are hashed into one action key">
<g class="d-in"><rect x="20" y="14" width="360" height="34" rx="4"/><text x="34" y="36">toolchain: rustc -vV</text>
<rect x="20" y="56" width="360" height="34" rx="4"/><text x="34" y="78">target triple · profile</text>
<rect x="20" y="98" width="360" height="34" rx="4"/><text x="34" y="120">flags (in invocation order)</text>
<rect x="20" y="140" width="360" height="34" rx="4"/><text x="34" y="162">features (sorted)</text>
<rect x="20" y="182" width="360" height="34" rx="4"/><text x="34" y="204">sources: (path, content hash)</text>
<rect x="20" y="224" width="360" height="34" rx="4"/><text x="34" y="246">dependency action keys</text>
<rect x="20" y="266" width="360" height="28" rx="4"/><text x="34" y="285">effective flags and tracked env!() reads</text></g>
<path class="d-arrow" d="M380 154 H430"/>
<rect class="d-store" x="430" y="104" width="170" height="100" rx="8"/><text class="d-t" x="515" y="148" text-anchor="middle">SHA-256</text><text class="d-s" x="515" y="172" text-anchor="middle">canonical text</text>
<path class="d-arrow" d="M600 154 H680"/>
<rect class="d-box" x="680" y="114" width="160" height="80" rx="6"/><text class="d-t" x="760" y="148" text-anchor="middle">action key</text><text class="d-s" x="760" y="172" text-anchor="middle">one per unit</text>
</svg>"""

FLOW_SVG = """<svg class="diagram" viewBox="0 0 860 300" role="img" aria-label="Unit execution: lookup, hit restore, or miss lock, compile, publish">
<rect class="d-box" x="20" y="120" width="150" height="60" rx="6"/><text class="d-t" x="95" y="156" text-anchor="middle">look up key</text>
<path class="d-arrow" d="M170 150 H250"/>
<rect class="d-hit" x="250" y="30" width="250" height="70" rx="6"/><text class="d-t" x="375" y="58" text-anchor="middle">hit</text><text class="d-s" x="375" y="82" text-anchor="middle">restore to target/</text>
<rect class="d-box" x="250" y="200" width="250" height="70" rx="6"/><text class="d-t" x="375" y="228" text-anchor="middle">miss</text><text class="d-s" x="375" y="252" text-anchor="middle">take the key lock, look again</text>
<path class="d-arrow" d="M210 140 L250 65"/><path class="d-arrow" d="M210 160 L250 235"/>
<path class="d-arrow" d="M500 235 H560"/>
<rect class="d-box" x="560" y="200" width="130" height="70" rx="6"/><text class="d-t" x="625" y="240" text-anchor="middle">rustc</text>
<path class="d-arrow" d="M690 235 H722"/>
<rect class="d-box" x="722" y="200" width="128" height="70" rx="6"/><text class="d-t" x="786" y="228" text-anchor="middle">publish</text><text class="d-s" x="786" y="250" text-anchor="middle">tmp, 0444, rename</text>
</svg>"""


def sections():
    """Return a list of (id, title, html)."""
    S = []
    S.append(("principles", "Principles", """
<p>The cache follows four rules. Everything else on this page is their consequence.</p>
<ol>
<li><b>Cache hits depend on tracked inputs.</b> Mitts compares the inputs it records for each unit. Changes to files that a build script or procedural macro reads without reporting can go unnoticed.</li>
<li><b>Shared objects are immutable.</b> A published object is read-only and is hashed when it is published (an optional re-hash on restore is described below). Workspaces get their own copy, reflink or read-only hardlink, never a writable alias.</li>
<li><b>The language core is neutral.</b> The store, the action cache, the locks and the garbage collector know nothing about Cargo. A Rust adapter turns a Cargo workspace into actions.</li>
<li><b>Cargo stays the contract.</b> <code>Cargo.toml</code> and <code>Cargo.lock</code> are read as they are. Mitts never writes a lockfile of its own. Outputs go to Cargo's usual <code>target/debug</code> and <code>target/release</code>, and Mitts records the files it put there so <code>mitts clean</code> removes only those.</li>
</ol>"""))
    S.append(("global-cache", "The global cache in one picture", """
<p>Mitts keeps shared dependencies under <code>v2/&lt;target&gt;/&lt;toolchain hash&gt;/</code> in the local cache. A cross-build stores host tools and target libraries in separate directories.</p>
<div class="scroll">""" + SHARED_STORE_SVG + """</div>
<ul>
<li>The <b>action cache</b> (<code>actions/</code>) maps an action key to the list of objects that unit produced.</li>
<li>The <b>content-addressed store</b> (<code>cas/</code>) holds those objects. Two units that produce identical bytes share one object within a partition.</li>
<li>Workspace crates and path dependencies stay in <code>target/&lt;profile&gt;/.mitts-store</code> by default. Deleting <code>target/</code> removes that private cache.</li>
</ul>
<p>Two clones, two worktrees, two projects that use the same registry crate at the same version with the same inputs compile it once, on this machine, and later builds can restore it.</p>"""))
    S.append(("pipeline", "The pipeline", """
<p>A build runs six phases. A warm build skips most of them (see the <a href="#fast-path">no-op fast path</a>).</p>
<table class="ref"><thead><tr><th>Phase</th><th>What happens</th></tr></thead><tbody>
<tr><td><code>resolve</code></td><td>Reuse <code>Cargo.lock</code> when it matches the manifests. Otherwise resolve against the crates.io sparse index and write a standard <code>Cargo.lock</code>. Registries, mirrors, vendored directories, git dependencies and <code>[patch]</code> follow Cargo's configuration.</td></tr>
<tr><td><code>fetch</code></td><td>Download missing <code>.crate</code> archives in parallel, verify each SHA-256 against <code>Cargo.lock</code>, unpack once per machine into <code>sources/</code>.</td></tr>
<tr><td><code>plan</code></td><td>Build the compilation units (library, binary, test, build script, proc macro) with features, targets and dependency edges, using Cargo's resolver rules.</td></tr>
<tr><td><code>key</code></td><td>Derive one action key per unit, in topological order.</td></tr>
<tr><td><code>execute</code></td><td>Run the unit graph in parallel: restore hits, compile misses.</td></tr>
<tr><td><code>publish</code></td><td>Store each new output in the CAS, then record the action cache entry.</td></tr>
</tbody></table>
<p><code>mitts explain</code> prints the plan and the key of every unit without compiling anything. <code>mitts fetch</code> runs only the first two phases.</p>"""))
    S.append(("action-keys", "Action keys: what decides a hit", """
<p>An action key is the SHA-256 of a canonical text made of everything that can change the output of a unit.</p>
<div class="scroll">""" + KEY_SVG + """</div>
<pre><code>toolchain: &lt;rustc -vV&gt;
target:    &lt;target triple&gt;
profile:   &lt;dev | release | ...&gt;
flags:     &lt;unit flags, in invocation order&gt;
features:  &lt;sorted feature list&gt;
sources:   &lt;sorted (path, content hash) pairs&gt;
deps:      &lt;sorted (dependency unit, dependency action key) pairs&gt;</code></pre>
<dl class="params">
<dt>Sources</dt><dd>Mitts identifies published crates by package and checksum. For local crates it starts with the target source and applicable manifests and configuration. Rustc's dep-info file records the other modules and assets it reads, including <code>include_str!</code> and <code>include_bytes!</code> inputs.</dd>
<dt>Environment</dt><dd>Mitts keys each crate on the compiler settings that apply to it. For example, changing a release profile setting leaves a dev build alone. Mitts also tracks <code>RUSTC_BOOTSTRAP</code> and <code>RUST_TARGET_PATH</code> directly. Clippy settings such as <code>clippy.toml</code>, <code>CLIPPY_ARGS</code> and <code>CLIPPY_DISABLE_DOCS_LINKS</code> count for Clippy runs only.</dd>
<dt>Variables read by a crate</dt><dd>Rustc reports reads through <code>env!</code> and <code>option_env!</code>, even for a computed name such as <code>env!(concat!("APP_", "MODE"))</code>. Changing that value can trigger a rebuild. An unset variable differs from an empty string. A registry result that depends on a user variable stays local. For procedural macros that read the environment at run time, see <a href="#configuration">impure proc macros</a>.</dd>
<dt>Dependencies</dt><dd>Mitts combines each dependency's result key with a digest of the compiler metadata it used. For a unit without separate metadata, such as a proc macro, it uses digests of the outputs.</dd>
<dt>Undeclared files</dt><dd>If <code>build.rs</code> reads <code>schema.sql</code> but only watches <code>src/</code>, editing the schema can leave the generated code out of date. Add <code>println!("cargo:rerun-if-changed=schema.sql");</code> to the script. See <a href="#build-scripts">Build scripts</a>.</dd>
</dl>"""))
    S.append(("worktrees", "What a second checkout reuses", """
<p>By default, two worktrees share eligible registry and Git dependencies on the same machine. Each keeps workspace crates and path dependencies under its own <code>target/</code>. You can delete the first worktree without deleting the machine-wide store.</p>
<p>To share your project's own crates, enable <code>MITTS_SHARE_WORKSPACE_CRATES=1</code> before building <strong>both</strong> worktrees. This uses the local shared store. Workspace crates stay off S3.</p>
<pre class="term"><code>export MITTS_SHARE_WORKSPACE_CRATES=1
mitts build -v
git worktree add --detach ../review HEAD
cd ../review
mitts build -v</code></pre>
<p>Start with a clean checkout and use the same compiler, target, profile, features and flags. Compare the <code>compiled</code> and <code>cached</code> counts. To return to the default in this shell, run <code>unset MITTS_SHARE_WORKSPACE_CRATES</code>.</p>
<h4>Why did build.rs run on a cache hit?</h4>
<p>Mitts makes two decisions. A new checkout runs its own workspace <code>build.rs</code>. Then Mitts checks whether it can reuse the compiled crate. A script that generates the same version constant in both checkouts can run twice while the library compiles once.</p>
<table class="ref"><thead><tr><th>What changed?</th><th>What happens in the second worktree?</th></tr></thead><tbody>
<tr><td>Only the checkout directory</td><td>Eligible crates can be restored when sharing is on. Mitts remaps workspace paths to relative paths.</td></tr>
<tr><td>A generated file in <code>OUT_DIR</code>, a compiler directive or a tracked native library</td><td>Mitts checks for a result matching those inputs. A miss compiles the crate again.</td></tr>
<tr><td>The crate embeds <code>env!("CARGO_MANIFEST_DIR")</code> or <code>env!("CARGO_MANIFEST_PATH")</code></td><td>The absolute path matters. Each checkout gets its own result.</td></tr>
</tbody></table>
<p>For a test that opens a fixture in the current checkout, read <code>std::env::var_os("CARGO_MANIFEST_DIR")</code> when the test runs. An <code>env!</code> call embeds the build location in the executable. Dependencies outside the workspace root also keep their absolute path in the key.</p>
<p><b>Proc macros are pure by default.</b> A project lists the ones that read package files or the package path while expanding (<code>sqlx</code>, <code>askama</code>, <code>rust-embed</code>, a local derive) under <code>[workspace.metadata.mitts] impure-proc-macros</code> in the root <code>Cargo.toml</code>. Their direct dependents are then keyed on the whole package tree and on the absolute path. There is no built-in list.</p>
<p><b>Defence in depth.</b> Before publishing, Mitts scans every generated artifact for the bytes of the workspace root path. If it finds them, the artifact is never published under the path-independent key.</p>
<p><b>macOS.</b> The default local mode keeps object files for source lines and breakpoints. When sharing workspace crates, frames from your own crates can lack file and line information. See <a href="#configuration">debug settings</a>.</p>"""))
    S.append(("store-layout", "Store layout", """
<p>One resolver picks the root of every store, in this order: <code>--cache-dir</code>, <code>$MITTS_CACHE_DIR</code>, <code>$XDG_CACHE_HOME/mitts</code>, <code>~/.cache/mitts</code>. Setting it relocates all of them together; nothing falls back to the default on its own.</p>
<pre><code>&lt;cache root&gt;/
&boxvr;&boxh;&boxh; v2/&lt;target&gt;/&lt;toolchain hash&gt;/
&boxv;   &boxvr;&boxh;&boxh; cas/aa/bb/cc/&lt;sha256&gt;       immutable objects
&boxv;   &boxvr;&boxh;&boxh; cas/artifacts/              named files for rustc
&boxv;   &boxvr;&boxh;&boxh; cas/build_scripts/          build script outputs
&boxv;   &boxvr;&boxh;&boxh; cas/tmp/                    staging
&boxv;   &boxvr;&boxh;&boxh; actions/aa/bb/cc/&lt;id&gt;       action records
&boxv;   &boxur;&boxh;&boxh; locks/                      single-flight locks
&boxvr;&boxh;&boxh; jobserver/                    managed token pool
&boxvr;&boxh;&boxh; sources/&lt;crate&gt;-&lt;version&gt;/    unpacked registry sources
&boxvr;&boxh;&boxh; git/                          bare mirrors and checkouts of git dependencies
&boxur;&boxh;&boxh; index/                        cached sparse-index entries</code></pre>
<p>The <b>workspace output</b> is Cargo's <code>target/</code>, or <code>$CARGO_TARGET_DIR</code>, or <code>--target-dir</code> (which wins). Mitts creates <code>CACHEDIR.TAG</code> and a <code>.gitignore</code> there. <code>mitts clean</code> removes the target directory. Preview the scope with <code>mitts clean --dry-run</code> or narrow it with <code>-p</code>, <code>--doc</code>, <code>--profile</code> or <code>--target</code>.</p>"""))
    S.append(("executing", "Executing a unit: hit, miss, publish", """
<div class="scroll">""" + FLOW_SVG + """</div>
<ol>
<li><b>Look up</b> the action key in the action cache.</li>
<li><b>Hit.</b> Restore the objects into the workspace: a reflink where the filesystem supports it (APFS, XFS with reflink, Btrfs), otherwise a read-only hardlink to the immutable object, otherwise a copy. A corrupt object is discarded and the unit is rebuilt.</li>
<li><b>Miss.</b> Take the per-key lock, then look the key up <i>again</i>. Another process may have finished the unit while this one waited (double-checked locking). If it is still missing, compile.</li>
<li><b>Publish.</b> Copy each output into <code>cas/tmp/</code>, mark it read-only, then <code>rename</code> it into its shard under <code>cas/</code>. The action cache entry is written only after every output is stored, so an interrupted build never leaves a partial object or an entry pointing at one.</li>
</ol>
<p>By default a restore trusts objects that were published atomically and read-only, and does not re-read their bytes. <code>MITTS_VERIFY_RESTORE=1</code> re-hashes every object before restoring it, for audits or suspect disks.</p>"""))
    S.append(("concurrency", "Concurrency: one compile for many builds", """
<ul>
<li>Units run in waves over a work queue. A worker first tries the key lock without blocking. If another build holds it, the unit is marked <i>contested</i> and the worker moves on to other ready units, returning later.</li>
<li>Two terminals, worktrees or agents building the same dependency therefore compile it <b>once</b>. The second build waits for, then restores, the first one's result.</li>
<li><code>rustc</code> is pipelined: dependents start from the <code>.rmeta</code> as soon as metadata is ready, before the <code>.rlib</code> is finished.</li>
<li>Parallelism is bounded by a <b>jobserver shared by all Mitts processes on the machine</b>, so ten simultaneous builds do not start ten times the cores. An inherited <code>--jobserver-auth</code> from a parent build is respected. <code>-j N</code> or <code>MITTS_JOBS=N</code> lowers the limit.</li>
</ul>"""))
    S.append(("build-scripts", "Build scripts", """
<p>Build scripts are compiled and run by Mitts, and their results are cached too.</p>
<dl class="params">
<dt>Script inputs</dt><dd>Mitts checks the script, build dependencies, toolchain, target, features, profile and tracked inputs. Use <code>cargo:rerun-if-changed=path</code> for files and <code>cargo:rerun-if-env-changed=NAME</code> for variables read at run time.</dd>
<dt>Restoring a run</dt><dd>Mitts restores the directives and <code>OUT_DIR</code> together, including symbolic links. If a registry package moves, Mitts can update paths in directives. A generated file tied to the old location or a missing external library named by the script can require a new run.</dd>
<dt>Compiling the crate</dt><dd>Compiler directives, generated files and tracked native libraries help determine whether the crate needs recompilation. For example, replacing <code>libfoo.a</code> can invalidate the crate even if the script still prints <code>cargo:rustc-link-lib=static=foo</code>. See <a href="#worktrees">the two-worktree example</a>.</dd>
<dt>Limit</dt><dd>The staging directory is not an OS sandbox. A script that reads files or variables it did not declare can still cause a stale hit. As with Cargo, declaring inputs is the script author's job.</dd>
</dl>"""))
    S.append(("fast-path", "The no-op fast path", """
<p>After a successful build, Mitts records the toolchain, package selection, features, tracked files, environment and outputs in <code>target/mitts/build-&lt;profile&gt;.lock</code>.</p>
<p>When the snapshot still matches, a repeat build can skip planning. A change, including an upgrade of Mitts, causes another check of the build plan. Individual crates can still hit the cache. The snapshot stays local. With an explicit <code>--cache-dir</code>, enable this shortcut with <code>MITTS_FAST_LOCK=1</code>.</p>"""))
    S.append(("cache-diagnosis", "Why did this rebuild?", """
<p>First compare the same command, compiler, profile and target. Use <code>mitts build -v</code> for the actual run. To see which inputs changed between two checkouts, save the plan outside both trees.</p>
<pre class="term"><code>mitts explain --snapshot ../before.json
cd ../review
mitts explain --compare ../before.json</code></pre>
<p>A matching plan does not guarantee a hit. The script outputs, compiler-reported inputs and availability of the cached files still matter.</p>
<dl class="params">
<dt>First build after upgrading</dt><dd>Keep your cache when upgrading to <a href="https://github.com/alex09x/mitts/blob/main/docs/releases/0.6.18.md">Mitts 0.6.18</a>. If you skipped 0.6.16, Git dependencies and crates that use them may compile once because the cache keys now identify results built from the pinned tree. If a Git commit or submodule is missing locally, run the first build with network access.</dd>
<dt>Repeated builds with warnings denied</dt><dd>After a successful <code>mitts build</code> or <code>mitts check</code> with <code>build.warnings = "deny"</code>, an unchanged run can report <code>fast_lock=1</code> without restoring every unit. Changing the policy makes Mitts check the build again, including cached diagnostics.</dd>
<dt>Old files in the target directory</dt><dd>Mitts removes the small cache records for versions it replaces. It also cleans up unreferenced records left by older releases once they are more than a week old. A live manifest stays available even if it is older.</dd>
<dt>Edited a downloaded crate</dt><dd>A successful build can reuse its previous result after you edit a file under <code>~/.cargo/registry/src</code>. To check an edit, use a new target directory. <code>mitts explain</code> identifies edited copies and shows a differing path when available. If the only extra directory is <code>target/</code> at the crate root, Mitts can build from the verified archive and share that result. For ongoing development, use a path dependency or <code>[patch]</code>.</dd>
<dt>No S3 transfer</dt><dd>A local hit needs no download. Try a fresh local cache on the reader with <code>MITTS_LOG_KEYS=1 mitts build --locked --cache-dir ./reader-cache</code>. Look for <code>[mitts::s3] imported</code>. Check the <a href="#s3">sharing rules</a> and use the same compiler version, target and build settings on both machines.</dd>
<dt>A test finds a different tool</dt><dd><code>mitts test</code>, <code>run</code> and <code>coverage</code> preserve the order of your PATH. Check which executable your shell finds first. Tests receive an absolute path in <code>CARGO</code>.</dd>
</dl>"""))
    S.append(("gc", "Size limit and garbage collection", """
<p>All targets and toolchains share one size limit. Since 0.6.1, the first build that finds the cache idle removes old 0.5 artifacts automatically. It keeps v2 artifacts, downloaded sources and private project stores. It leaves S3 untouched.</p>
<ul>
<li>Within v2, older versions of tests and binaries go first. The version of each target used last stays.</li>
<li>Then the least recently used objects. A cache hit counts as a use.</li>
<li>Pruning does not wait for running builds. While one holds the cache, objects used in the last two hours, those of units being built and those still linked into a workspace are kept. A pruned object costs one recompile, nothing else.</li>
<li><code>MITTS_CACHE_MAX_BYTES</code> sets the limit (<code>500M</code>, <code>2G</code>, or <code>off</code> / <code>0</code>); the default is 100&nbsp;GiB. <code>MITTS_GC_INTERVAL_SECS</code> is the least time between checks (default 3600).</li>
<li>Build-script entries are removed by an atomic rename to <code>.gc.*</code> and then deleted, so a concurrent reader sees the whole entry or none of it. Leftover <code>tmp</code> files older than one hour go too.</li>
<li><code>mitts gc --max-bytes N --max-age-secs S</code> prunes on demand.</li>
<li>A build with <code>--no-cache</code> uses a private <code>cas-ephemeral-&lt;id&gt;</code> store, removed by the next build or by <code>mitts gc</code> after the process has exited, and adds nothing to the shared one.</li>
</ul>"""))
    S.append(("wrappers", "Compiler wrappers", """
<p>A <code>rustc-wrapper</code> in the Cargo config, or <code>RUSTC_WRAPPER</code>, <code>CARGO_BUILD_RUSTC_WRAPPER</code>, <code>RUSTC_WORKSPACE_WRAPPER</code> or <code>CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER</code>, is an input Mitts cannot know: it may change what the compiler produces. By default a build with a wrapper is therefore <b>not cached</b>, and Mitts prints a warning that names the wrapper and how to clear it. Its <code>-C metadata</code> and <code>-C extra-filename</code> stay stable from run to run.</p>
<p><b>Opt in.</b> If your wrapper is deterministic (a pass-through, a launcher, an analysis tool), set <code>MITTS_RUSTC_WRAPPER_CACHE=1</code>. The wrapper's path, canonical path and executable SHA-256 then go into every key, together with <code>MITTS_RUSTC_WRAPPER_SALT</code> if you set one, so a different or changed wrapper never reuses entries made by another. If the wrapper cannot be resolved or hashed, the build is not cached (it fails closed).</p>
<p><code>sccache</code> is the one exception. It caches compiler results without changing them, so Mitts leaves it out, compiles without it, and reuses units from the Mitts store.</p>"""))
    S.append(("cargo-compat", "Compatibility with Cargo", """
<ul>
<li>Mitts writes into the same <code>target/debug</code> and <code>target/release</code> layout as Cargo (honouring <code>CARGO_TARGET_DIR</code> and <code>--target-dir</code>); its own lock and file index live under <code>target/mitts/</code>.</li>
<li><code>mitts build --cargo</code> delegates execution to Cargo. It is the differential oracle Mitts uses to compare diagnostics, exit codes and program behaviour.</li>
<li>Unsupported cases are reported as unsupported, not as a successful build.</li>
</ul>"""))
    S.append(("selection", "Workspaces and targets", """
<p>At the workspace root, builds use <code>default-members</code> when set. Otherwise a virtual workspace builds all members and a root package builds itself. In a member directory the current package is selected. In-tree path dependencies join the workspace unless excluded.</p>
<pre class="term"><code>mitts build --workspace --exclude 'tools-*'
mitts test -p 'api-*'
mitts run -p app@0.1.0 --bin server
mitts metadata --format-version 1 --no-deps</code></pre>
<p>Quote patterns so the shell leaves them intact. Commands that need one package, such as <code>run</code> and <code>rustc</code>, require a specific package. Pick a target with <code>--bin</code>, <code>--lib</code> or <code>--example</code>. Library examples are supported. Unit tests use the crate name of the binary or library they test.</p>
<p>A test run can reuse ordinary crates from a dev build when the profiles agree. Different test settings or an explicit panic strategy can require a separate compile. Test harnesses still need their own build.</p>
<p>For cross-compilation, install the target standard library and configure the target linker and runner where needed. For example, <code>mitts build --target wasm32-wasip2</code> supports a <code>cdylib</code>. Build scripts and proc macros run on the host.</p>"""))
    S.append(("s3", "Share results through S3", """
<p>By default Mitts uses local storage. To read from a private bucket, give the reader profile GetObject access to the chosen prefix and set the following variables in the build environment.</p>
<pre class="term"><code>export MITTS_S3_BUCKET=example-build-cache
export MITTS_S3_REGION=us-west-1
export MITTS_S3_PREFIX=team/project
export MITTS_S3_PROFILE=build-reader
export MITTS_S3_MODE=read-only
mitts build --locked</code></pre>
<p>Use <code>write-only</code> or <code>read-write</code> with PutObject access on trusted builders only. A writer can supply both an artifact and its checksum. Keep credentials out of the repository and away from untrusted scripts. Mitts reads the selected profile from the AWS shared credentials file. Without an explicit Mitts profile it checks environment credentials, AWS_PROFILE and the default profile.</p>
<p>Rust shares eligible registry and Git libraries with a 64 MiB limit per file. Workspace code, binaries, proc macros and outputs tied to local paths stay local. On macOS the default dev debug objects also stay local. CMake can share all cached outputs, including executables, and splits files over 8 MiB into parts.</p>
<p>The v2 layout separates targets and toolchains and shards hashes into three pairs, for example <code>cas/ab/cd/ef/</code>. A miss or an unavailable bucket falls back to local compilation. Configure expiration on the bucket. Local GC never deletes S3 objects. See the <a href="https://github.com/alex09x/mitts/blob/main/docs/s3-cache.md">bucket policy and custom endpoint setup</a> and <a href="https://github.com/alex09x/mitts/blob/main/docs/s3-portability.md">portability rules</a>.</p>"""))
    S.append(("native-linker", "Mitts Link", """
<p>Run <code>mitts build --release --linker=mitts</code> to try the experimental linker for native Linux GNU builds on x86-64, ARM64 and RISC-V 64, Apple Silicon macOS or Windows x64 MSVC. The release includes <code>mitts-link</code>. Omit the flag to use the normal linker. Windows PDB support is partial.</p>"""))
    S.append(("cpp", "C and C++ with CMake", """
<p>On Linux, <a href="#cmd-cmake-build">mitts cmake build</a> asks CMake to generate a Ninja graph and runs the commands itself. The experimental adapter caches eligible object files, depfiles, libraries and executables.</p>
<pre class="term"><code>mitts cmake build -S . -B build -- -DCMAKE_BUILD_TYPE=Release
mitts cmake build -B build --target my_app -j 8</code></pre>
<p>Use <code>--portable</code> to share eligible GCC objects across build trees, <code>--single-pass</code> for exact hits without a separate preprocessing pass, or <code>--no-cache</code> to bypass the shared cache. See <a href="https://github.com/alex09x/mitts/blob/main/docs/cmake.md">requirements and limitations</a>.</p>"""))
    S.append(("limits", "Cache limits", """
<ul>
<li>Build scripts and proc macros can read undeclared inputs. Declare build-script dependencies and list impure macros in <a href="#configuration">configuration</a>.</li>
<li>Use <code>mitts explain</code> to inspect eligibility. A local hit does not guarantee that a result can travel through S3.</li>
</ul>"""))
    return S
