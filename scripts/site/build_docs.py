# Mitts Build — a Rust-first build system with a machine-wide, content-addressed artifact cache
# Copyright (c) 2026 Alexander Panasenko
#
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Render site/docs/index.html: install, quick start, the cache mechanism, every command and option, environment, config."""
import html
import subprocess

import docs_commands as C
import docs_how
import helpparse
from shell import esc, page

GROUP_ORDER = ["Project", "Build", "Test", "Dependencies", "Inspect", "Release", "Registry", "Cache", "CMake"]


def pre(text):
    return "<pre class=\"term\"><code>%s</code></pre>" % html.escape(text)


def command_section(binary, name):
    help_text = helpparse.run_help(binary, name)
    summary, usage, opts, trailer = helpparse.parse(help_text)
    if name in {"package", "publish", "metadata"}:
        # Older CLI footers describe only the original single-package workflow.
        trailer = []
    arguments = ""
    if "\nArguments:\n" in help_text:
        args = help_text.split("\nArguments:\n", 1)[1].split("\nOptions:", 1)[0]
        arguments = "<h4>Arguments</h4>" + pre(args.strip("\n"))
    if name in C.EXAMPLES:
        group, args, note = C.EXAMPLES[name]
        examples = [(("mitts " + name + " " + args).strip(), note)]
        purpose = html.escape(summary).replace(chr(96), "") + "."
        extra = ""
    else:
        group, purpose, examples, extra = C.COMMANDS[name]
    rows = []
    for o in opts:
        if o["long"] == "--help":
            continue
        flag = ("<code>%s</code>, " % o["short"] if o["short"] else "") + "<code>%s%s</code>" % (o["long"], html.escape(" " + o["value"] if o["value"].startswith("<") else o["value"]))
        default_note = C.FLAG_NOTES.get(o["long"]) if name in C.COMMANDS else None
        note = C.COMMAND_FLAG_NOTES.get((name, o["long"]), default_note)
        text = html.escape(o["text"]).replace("`", "")
        if o["long"] == "--linker" and name != "cmake build":
            text = 'Select <a href="#native-linker">Mitts Link</a> for a supported native target with <code>--linker=mitts</code>.'
        if note:
            text += "<p class=\"more\">%s</p>" % note
        rows.append("<tr><td class=\"flag\">%s</td><td>%s</td></tr>" % (flag, text))
    ex = "".join("<li>%s<span>%s</span></li>" % ("<code>%s</code>" % html.escape(c), d) for c, d in examples)
    tail = "".join("<p class=\"hint\">%s</p>" % html.escape(t) for t in trailer if not t.startswith("mitts ") and not t.startswith("Examples"))
    return (name, """
<section class="cmd" id="cmd-%(slug)s">
<h3><code>mitts %(n)s</code> <span class="pill">%(g)s</span></h3>
<p>%(p)s</p>
<p class="usage"><code>%(u)s</code></p>
%(args)s<h4>Examples</h4><ul class="examples">%(ex)s</ul>
<h4>Options</h4>
<table class="ref opts"><thead><tr><th>Option</th><th>What it does</th></tr></thead><tbody>%(rows)s</tbody></table>
%(tail)s%(extra)s
</section>""" % {"slug": name.replace(" ", "-"), "n": name, "g": group, "p": purpose, "u": html.escape(usage), "args": arguments, "ex": ex, "rows": "".join(rows), "tail": tail, "extra": extra})


def env_table():
    rows = "".join("<tr><td class=\"flag\"><code>%s</code></td><td><code>%s</code></td><td>%s<p class=\"more\"><code>%s</code></p></td></tr>" % (n, html.escape(v), d, html.escape(e))
                   for n, v, d, e in C.ENV)
    return "<table class=\"ref\"><thead><tr><th>Variable</th><th>Value</th><th>Meaning and example</th></tr></thead><tbody>%s</tbody></table>" % rows


INTRO = """
<section id="install"><h2>Install</h2>
<p>Prebuilt releases include <code>mitts</code> and <code>mitts-link</code> for Linux (x86-64, ARM64 and RISC-V 64), macOS (Apple Silicon) and Windows (x86-64 MSVC). Install a Rust toolchain and the platform’s build tools first. The shell installer checks the download and can build from source with Cargo if a binary is unavailable. Set <code>MITTS_NO_SOURCE_FALLBACK=1</code> to require a binary. See <a href="https://github.com/alex09x/mitts/blob/main/docs/release-installation.md">installation and verification</a>.</p>""" + pre("curl -fsSL https://mittsbuild.com/install.sh | sh\nmitts --version") + """
<p>On Windows, in PowerShell:</p>""" + pre("irm https://mittsbuild.com/install.ps1 | iex") + """
<p>From source, or through crates.io, once you already have a Rust toolchain:</p>""" + pre("cargo install mitts --locked        # from crates.io\ncargo install --path .              # from a clone of the repository") + """
<p>Mitts reads your existing <code>Cargo.toml</code> and <code>Cargo.lock</code>. There is nothing to configure and no second manifest. Outputs go to Cargo's usual <code>target/debug</code> and <code>target/release</code> (or the root chosen by <code>CARGO_TARGET_DIR</code> or <code>--target-dir</code>); Mitts keeps its own build lock and file index under <code>target/mitts/</code>.</p></section>

<section id="quick-start"><h2>Quick start</h2>
<ol class="steps">
<li><b>Build.</b> From any Cargo workspace:""" + pre("cd your-workspace\nmitts build") + """The first build compiles and stores each unit. The progress line counts finished units and names the ones compiling right now with how long each has run; the summary at the end splits <i>compiled</i> from <i>cached</i> units.</li>
<li><b>Build again.</b> Nothing changed, so Mitts returns almost immediately (the <a href="#fast-path">no-op fast path</a>).</li>
<li><b>Make a second checkout and build it.</b>""" + pre("git worktree add ../your-workspace-2 HEAD\ncd ../your-workspace-2\nmitts build") + """Mitts restores dependencies whose keys match the machine-wide store. Your own crates (workspace members and path dependencies) are compiled again in each checkout, unless <code>MITTS_SHARE_WORKSPACE_CRATES=1</code> is set. See <a href="#worktrees">what a second checkout reuses</a> and the <a href="../worktrees/">worktree guide</a>.</li>
<li><b>Ask why.</b>""" + pre("mitts explain               # the plan and every unit's cache eligibility\nmitts explain --keys k.json  # each unit's action key, for diffing between commits") + """</li>
<li><b>Run the tests, fast.</b>""" + pre("mitts test -c                # every test in its own process, all cores") + """</li>
</ol></section>
"""

OUTPUT = """
<section id="output-formats"><h2>Output formats</h2>
<p><code>--message-format</code> on <code>build</code>, <code>check</code>, <code>clippy</code>, <code>test</code>, <code>bench</code> and <code>run</code> selects how diagnostics are printed. Cached runs replay diagnostics in exactly the requested format; each format has its own cache entries.</p>
<table class="ref"><thead><tr><th>Value</th><th>Output</th></tr></thead><tbody>
<tr><td class="flag"><code>human</code> (default)</td><td>Progress, banners and rendered multi-line diagnostics.</td></tr>
<tr><td class="flag"><code>short</code></td><td>One line per diagnostic, <code>file:line:col: level: message</code>, on stderr; no banners.</td></tr>
<tr><td class="flag"><code>json</code></td><td>Cargo-compatible JSON lines on stdout. Nothing else is printed there while compiling.</td></tr>
<tr><td class="flag"><code>json-diagnostic-short</code></td><td>JSON lines whose <code>message.rendered</code> is the short single-line text.</td></tr>
<tr><td class="flag"><code>json-diagnostic-rendered-ansi</code></td><td>JSON lines whose <code>message.rendered</code> keeps ANSI colour escapes.</td></tr>
<tr><td class="flag"><code>json-render-diagnostics</code></td><td>No <code>compiler-message</code> records on stdout; diagnostics render to stderr; <code>build-finished</code> is still emitted.</td></tr>
</tbody></table>
<p>Cargo's comma-separated modifiers work (<code>json,json-diagnostic-short</code>). Conflicting combinations such as <code>human,json</code>, or unknown values, are rejected with exit code 2.</p>
<h4>The JSON stream</h4>
<p>Read one JSON object per line. Use <code>compiler-artifact</code> for target filenames and cache status (<code>fresh</code>), <code>build-script-executed</code> for script outputs and <code>compiler-message</code> for diagnostics. The final <code>build-finished</code> record gives the build status. See the <a href="https://github.com/alex09x/mitts/blob/main/docs/diagnostics-json.md">record examples and exit codes</a>.</p>
<h4>Quiet mode</h4>
<p><code>-q</code> / <code>--quiet</code> removes Mitts' banners, progress bars and stat lines. In <code>mitts test -q</code> libtest receives <code>-q</code>, failures and the final <code>test result</code> line remain. In <code>mitts test -c -q</code> the <code>PASS</code> lines go, <code>FAIL</code> output and the <code>Summary</code> line stay.</p>
</section>
"""

CONFIG = """
<section id="configuration"><h2>Configuration</h2>
<p>Mitts reads Cargo configuration from the user’s Cargo home and the <code>.cargo</code> directories above the working directory. For settings such as <code>build.target</code>, a command-line <code>--config</code> override takes precedence over the corresponding Cargo environment variable and file settings. For an option with a dedicated flag, use that flag for a single run.</p>
<dl class="params">
<dt>Parallel builds</dt><dd>Use <code>mitts build -j 8</code> for one invocation. For a persistent limit set <code>MITTS_JOBS</code> or Cargo’s <code>build.jobs</code>. The flag takes precedence, followed by <code>MITTS_JOBS</code>.</dd>
<dt>Compiler flags</dt><dd>Check <code>CARGO_ENCODED_RUSTFLAGS</code> first, then <code>RUSTFLAGS</code>, then target and build settings in Cargo configuration. A change to the effective flags can cause a cache miss.</dd>
<dt>Cross-compilation</dt><dd>Choose a platform with <code>--target</code> or <code>CARGO_BUILD_TARGET</code>. Configure <code>target.&lt;triple&gt;.linker</code> to link the output and <code>target.&lt;triple&gt;.runner</code> to run it.</dd>
<dt>Explicit host target</dt><dd>If you specify the host triple with <code>--target</code> or <code>CARGO_BUILD_TARGET</code>, outputs go under <code>target/&lt;triple&gt;/</code>. Workspace crates build there, while shared dependencies can reuse matching results. With an explicit target, <code>RUSTFLAGS</code> apply only to target crates. Build scripts, proc macros and their host dependencies compile without those flags, even when the target matches the host.</dd>
<dt>Building the standard library</dt><dd>On nightly, Mitts looks for <code>[unstable] build-std</code> in the Cargo configuration chain starting in the current directory. This includes configuration above the project when you run Mitts from a subdirectory.</dd>
</dl>
<p>For tools that invoke Cargo, <a href="#cmd-shim">mitts shim</a> creates a separate directory to put first on PATH. If you installed a Windows shim before 0.6.18, run <code>mitts shim</code> once more after upgrading. See the <a href="https://github.com/alex09x/mitts/tree/main/editors">editor guides</a> for rust-analyzer, VS Code, JetBrains, Zed, Helix, Vim, Emacs and Sublime Text.</p>
<p>Mitts has no configuration file of its own. See <a href="https://github.com/alex09x/mitts/blob/main/docs/cargo-config.md">Cargo configuration</a> for profiles, target linkers and runners, Rust flags, network settings, proxies, aliases and registry credentials.</p>
<dl class="params">
<dt>Debug info on macOS</dt><dd>For native builds with unpacked debug information, keep <code>target/&lt;profile&gt;/.mitts-objects</code> alongside the program. Run LLDB from the workspace root. For source breakpoints in your own crates, leave <code>MITTS_SHARE_WORKSPACE_CRATES</code> unset. Sharing those crates can leave backtraces without file and line information.</dd>
<dt>Line tables by default</dt><dd>Unless configured otherwise, dev and test builds use <code>-C debuginfo=line-tables-only</code>. To inspect variables and types in a debugger, enable full debug information.""" + pre('# Cargo.toml, or ~/.cargo/config.toml for every project\n[profile.dev]\ndebug = true\n\n# one run\nCARGO_PROFILE_DEV_DEBUG=true mitts build') + """See the <a href="https://github.com/alex09x/mitts/blob/main/docs/cargo-config.md">profile and split debug settings</a>.</dd>
<dt>Cache location</dt><dd><code>--cache-dir</code>, then <code>MITTS_CACHE_DIR</code>, then <code>$XDG_CACHE_HOME/mitts</code>, then <code>~/.cache/mitts</code>.</dd>
<dt>Impure proc macros</dt><dd>Proc macros are pure by default. List the ones that read package files, the package path or environment variables such as <code>RUST_LOG</code> while expanding, in the root manifest:""" + pre('[workspace.metadata.mitts]\nimpure-proc-macros = ["sqlx-macros", "askama_derive", "rust-embed-impl"]') + """Mitts keys direct dependents on the package tree, its absolute path and a digest of toolchain environment variables, including <code>HOST</code>, <code>PROFILE</code> and <code>TARGET</code>. An edited template invalidates the result, and a second checkout rebuilds the crate.</dd>
<dt>Registries and mirrors</dt><dd><code>[registries.&lt;name&gt;] index</code>, <code>[source.&lt;name&gt;] registry | directory | git</code> and <code>replace-with</code> are read from Cargo's config chain, as are vendored directories and <code>[patch]</code>. Tokens come from Cargo's credential providers: <code>cargo:token</code> (<code>CARGO_REGISTRIES_&lt;NAME&gt;_TOKEN</code> or <code>credentials.toml</code>), <code>cargo:macos-keychain</code>, <code>cargo:libsecret</code>, <code>cargo:token-from-stdout</code>, and plugins.</dd>
<dt><code>[env]</code> tables</dt><dd>Merged over the config chain (the closer file wins). <code>force = false</code> keeps a variable the environment already has; <code>relative = true</code> joins the value to the parent of the config's <code>.cargo</code>. Applied to compiler runs, build scripts and programs started by <code>mitts run</code> and <code>mitts test</code>. Config files are part of the package inputs, so a change invalidates the units that read it.</dd>
<dt>Git dependencies</dt><dd>Mitts uses the system <code>git</code> (<code>MITTS_GIT</code>) and its authentication settings. It keeps a checkout per locked commit under <code>&lt;cache&gt;/git/checkouts</code> and fetches remote repositories into <code>&lt;cache&gt;/git/db</code>. When Cargo already has the Git objects locally, Mitts can check out the pinned commit from them. Files added to Cargo’s checkout and changes to its Git index stay out of the build. Use a path dependency or <code>[patch]</code> to build local edits.</dd>
<dt>Git LFS and submodules</dt><dd>Mitts skips Git filters and hooks when checking out dependencies, submodules and sources for <code>mitts install --git</code>. An LFS file stays a text pointer. If your crate embeds it with <code>include_bytes!</code>, it embeds the pointer. Line endings still follow <code>.gitattributes</code>. Git resolves relative submodule URLs against the original repository.</dd>
<dt>Offline builds</dt><dd>With <code>mitts build --offline</code>, Mitts stops if a required crate, Git revision or submodule is missing locally, even with a complete <code>Cargo.lock</code>. It downloads nothing. <code>--frozen</code> also prevents changes to the lockfile.</dd>
<dt>Compiler wrappers</dt><dd>See <a href="#wrappers">Compiler wrappers</a>: any wrapper except <code>sccache</code> disables caching by default, unless <code>MITTS_RUSTC_WRAPPER_CACHE=1</code> is set. On macOS, the signed Mitts CLI passes <code>DYLD_FALLBACK_LIBRARY_PATH</code> to native wrappers that need it to load <code>librustc_driver</code>.</dd>
</dl></section>
"""


CI = """
<section id="github-actions"><h2>GitHub Actions</h2>
<p>Two small composite actions install a verified release and keep the build cache between runs. They are listed on the GitHub Marketplace as <a href="https://github.com/marketplace/actions/setup-mitts">Setup Mitts</a>.</p>
<!--email_off-->""" + pre("steps:\n  - uses: actions/checkout@v4\n  - uses: dtolnay/rust-toolchain@stable\n  - uses: alex09x/mitts@v0\n  - run: mitts test\n  - uses: alex09x/mitts/save@v0\n    if: always()") + """<!--/email_off-->
<p><code>@v0</code> follows the latest 0.x release. For a fixed version, pin a release tag (<code>@v{VERSION}</code>) or a full commit SHA. The setup action installs the release you ask for with the installer that ships in the same ref, and the installer checks the archive against the published SHA-256 sums.</p>
<h4>What gets cached</h4>
<p>The whole Mitts cache directory (store and action cache, by default <code>~/.cache/mitts</code>), and nothing else: the Cargo registry and <code>target/</code> do not need restoring. The key is <code>mitts</code>, the runner OS and architecture and a fingerprint of the store after <code>mitts gc</code>; the newest entry of that line is restored by prefix, and an unchanged store is not uploaded again.</p>
<h4>Setup action: <code>alex09x/mitts</code></h4>
<table class="ref"><thead><tr><th>Input</th><th>Default</th><th>Meaning</th></tr></thead><tbody>
<tr><td class="flag"><code>version</code></td><td>latest stable</td><td>Release to install, <code>vX.Y.Z</code> or <code>X.Y.Z</code>.</td></tr>
<tr><td class="flag"><code>cache</code></td><td><code>true</code></td><td>Restore the cache. <code>false</code> only installs.</td></tr>
<tr><td class="flag"><code>cache-dir</code></td><td>platform default</td><td>Cache root. When empty: <code>MITTS_CACHE_DIR</code>, <code>XDG_CACHE_HOME/mitts</code>, <code>~/.cache/mitts</code>.</td></tr>
</tbody></table>
<p>Outputs: <code>version</code>, <code>cache-dir</code> (also exported as <code>MITTS_CACHE_DIR</code> for the rest of the job) and <code>cache-hit</code> (<code>true</code> when an entry of this cache line was restored).</p>
<h4>Save action: <code>alex09x/mitts/save</code></h4>
<p>Runs <code>mitts gc</code> to bound the store, then saves it; nothing is saved after an exact hit. <code>max-bytes</code> (default 2&nbsp;GiB) is the size the store is pruned to first, oldest objects first. Use <code>if: always()</code> to keep the work of a failed build, and run it after the setup action in the same job.</p>
<p class="hint">Runners: Linux x86-64 and ARM64, macOS on Apple Silicon and Windows x86-64. A Rust toolchain and a native linker must already be present. GitHub keeps 10&nbsp;GB of caches per repository; lower <code>max-bytes</code> when workflows share that budget.</p>
</section>
"""


def build(binary, version):
    how = docs_how.sections()
    groups = {n: spec[0] for n, spec in {**C.COMMANDS, **C.EXAMPLES}.items()}
    missing = set(helpparse.commands(binary)) ^ set(groups)
    if missing or set(groups.values()) - set(GROUP_ORDER):
        raise ValueError(f"Update command groups and examples for {sorted(missing)}")
    names = sorted(groups, key=lambda n: GROUP_ORDER.index(groups[n]))
    cmds = [command_section(binary, n) for n in names]
    toc = [("Start", [("install", "Install"), ("quick-start", "Quick start")]),
           ("How it works", [("how-it-works", "Overview")] + [(i, t) for i, t, _ in how]),
           ("Commands", [("commands", "Overview")] + [("cmd-" + n.replace(" ", "-"), "mitts " + n) for n in names]),
           ("Reference", [("environment", "Environment variables"), ("output-formats", "Output formats"), ("configuration", "Configuration"), ("github-actions", "GitHub Actions")])]
    side = "".join("<p class=\"toc-h\">%s</p><ul>%s</ul>" % (g, "".join("<li><a href=\"#%s\">%s</a></li>" % (i, esc(t)) for i, t in items)) for g, items in toc)
    how_html = "".join("<section id=\"%s\"><h3>%s</h3>%s</section>" % (i, esc(t), h) for i, t, h in how)
    by_group = ""
    for g in GROUP_ORDER:
        by_group += "<h3 class=\"group\">%s</h3>" % g + "".join(h for n, h in cmds if groups[n] == g)
    body = """
<main class="shell docs">
<aside class="toc" aria-label="Documentation contents">%(side)s</aside>
<article class="doc">
<header class="doc-head"><p class="kicker"><span class="dot"></span>Documentation &middot; mitts %(v)s</p><h1>Mitts documentation</h1>
<p class="lede">How to install and use Mitts, how the machine-wide cache decides what to rebuild, and the commands, flags and environment settings. The option tables are generated from the installed binary, so they match this version.</p></header>
%(intro)s
<section id="how-it-works"><h2>How it works: the global cache</h2>
<p>This section describes the build and cache protocol as implemented. Where the implementation has a known gap, the gap is stated next to the rule it weakens.</p>
<!--email_off-->%(how)s</section>
<section id="commands"><h2>Commands</h2>
<p>Use <code>mitts help build</code> or <code>mitts build --help</code> for details. <code>mitts --list</code> includes installed external subcommands. Select a toolchain with <code>+TOOLCHAIN</code>, change directories with <code>-C DIR</code> and override configuration with <code>--config</code>. See <a href="https://github.com/alex09x/mitts/blob/main/docs/cargo-commands.md">differences from Cargo</a> for flags that Mitts accepts only to report an unsupported option.</p>
%(cmds)s</section><!--/email_off-->
<section id="environment"><h2>Environment variables</h2>
<p>Use these settings for the current process or export them for subsequent builds.</p>%(env)s</section>
%(out)s%(conf)s%(ci)s
</article>
</main>""" % {"side": side, "v": version, "intro": INTRO, "how": how_html, "cmds": by_group, "env": env_table(), "out": OUTPUT, "conf": CONFIG, "ci": CI.replace("{VERSION}", version)}
    return page("Mitts documentation: install, the build cache, every command",
                "Install Mitts, understand the machine-wide build cache, and look up the commands, flags and environment settings.",
                body, 1, active="Docs", path="docs/", kind="TechArticle")
