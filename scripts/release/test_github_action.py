# Mitts Build — tests for the setup and save GitHub Actions.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
import os
import re
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SETUP = ROOT / "action.yml"
SAVE = ROOT / "save" / "action.yml"


def run_blocks(text):
    """Yield the lines of every `run: |` block, to guard against expression injection."""
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        match = re.match(r"^(\s*)run:\s*\|\s*$", lines[index])
        index += 1
        if not match:
            continue
        base = len(match.group(1))
        while index < len(lines):
            line = lines[index]
            if line.strip() and len(line) - len(line.lstrip()) <= base:
                break
            yield line
            index += 1


class ActionMetadataTests(unittest.TestCase):
    def test_both_actions_exist_and_are_composite(self):
        for path in (SETUP, SAVE):
            text = path.read_text()
            self.assertIn("using: composite", text, path)
            self.assertIn("SPDX-License-Identifier: MIT OR Apache-2.0", text, path)

    def test_every_external_action_is_pinned_to_a_commit(self):
        for path in (SETUP, SAVE):
            for use in re.findall(r"^\s*(?:-\s*)?uses:\s*(\S+)", path.read_text(), re.M):
                self.assertRegex(use, r"^[\w./-]+@[0-9a-f]{40}$", f"{path.name}: {use}")

    def test_run_scripts_never_interpolate_expressions(self):
        for path in (SETUP, SAVE):
            for line in run_blocks(path.read_text()):
                self.assertNotIn("${{", line, f"{path.name}: pass values through env: {line.strip()}")

    def test_setup_installs_with_the_installer_shipped_next_to_it(self):
        text = SETUP.read_text()
        self.assertIn('"$GITHUB_ACTION_PATH/site/install.sh"', text)
        self.assertTrue((ROOT / "site" / "install.sh").is_file())

    def install(self, failures):
        """Runs the install step with an installer that fails `failures` times."""
        text = SETUP.read_text()
        start = text.index("run: |", text.index("id: install"))
        script = textwrap.dedent(text[start + len("run: |\n"):text.index("    - id: dir")])
        with tempfile.TemporaryDirectory() as tmp:
            site = Path(tmp) / "site"
            site.mkdir()
            (site / "install.sh").write_text(
                f'echo x >> "{tmp}/runs"\n'
                f'[ "$(wc -l < "{tmp}/runs")" -gt {failures} ] || exit 1\n'
                'mkdir -p "$MITTS_INSTALL_ROOT/bin"\n'
                'printf "#!/bin/sh\\necho mitts 9.9.9\\n" > "$MITTS_INSTALL_ROOT/bin/mitts"\n'
                'chmod +x "$MITTS_INSTALL_ROOT/bin/mitts"\n'
            )
            out = Path(tmp) / "out"
            env = {
                "PATH": os.environ["PATH"],
                "GITHUB_ACTION_PATH": tmp,
                "MITTS_INSTALL_ROOT": f"{tmp}/root",
                "GITHUB_PATH": f"{tmp}/path",
                "GITHUB_OUTPUT": str(out),
                "SETUP_MITTS_RETRY_SECONDS": "0",
            }
            proc = subprocess.run(["bash", "-c", script], env=env, capture_output=True, text=True)
            runs = len((Path(tmp) / "runs").read_text().split())
            return proc.returncode, runs, out.read_text() if out.exists() else ""

    def test_a_failed_download_is_tried_three_times(self):
        self.assertEqual(self.install(0), (0, 1, "version=9.9.9\n"))
        self.assertEqual(self.install(2), (0, 3, "version=9.9.9\n"))
        code, runs, out = self.install(3)
        self.assertEqual((runs, out), (3, ""))
        self.assertNotEqual(code, 0)

    def test_cache_root_precedence_matches_mitts(self):
        text = SETUP.read_text()
        self.assertIn("${INPUT_CACHE_DIR:-${MITTS_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/mitts}}", text)
        self.assertIn("MITTS_CACHE_DIR=%s", text)

    def test_save_only_reads_what_setup_exports(self):
        setup = SETUP.read_text()
        save = SAVE.read_text()
        exported = set(re.findall(r"printf '([A-Z_]+)=%s", setup))
        used = set(re.findall(r"\b((?:SETUP_MITTS|MITTS)_[A-Z_]+)\b", save))
        self.assertTrue(used, "save action must reference the setup state")
        self.assertLessEqual(used, exported, f"save uses {sorted(used - exported)} that setup never exports")

    def test_save_prunes_before_it_saves(self):
        text = SAVE.read_text()
        self.assertLess(text.index("mitts gc"), text.index("actions/cache/save@"))
        self.assertIn("--max-bytes", text)

    def test_prune_and_save_wait_for_the_write_policy(self):
        text = SAVE.read_text()
        self.assertLess(text.index("id: policy"), text.index("id: prune"))
        guards = re.findall(r"^\s*(?:-\s*)?if:\s*(.+)$", text, re.M)
        self.assertEqual(len(guards), 3, guards)
        # Prune runs only under the write policy; save needs prune's verdict and the
        # superseded-cache cleanup needs a successful save, so neither runs without it.
        self.assertIn("steps.policy.outputs.save == 'true'", guards[0])
        self.assertIn("steps.prune.outputs.changed == 'true'", guards[1])
        self.assertIn("steps.save.outcome == 'success'", guards[2])

    def test_cache_key_is_the_runner_and_the_store_fingerprint_only(self):
        text = SETUP.read_text()
        setup = text[text.index("- id: key"):text.index("- id: restored")]
        self.assertIn("mitts-${{ runner.os }}-${{ runner.arch }}-", setup)
        # Owner decision: no Mitts version, store version, lockfile hash or job text in the
        # key; mitts gc retires what no longer matches.
        for banned in ("steps.install.outputs.version", "hashFiles(", "inputs.cache-key", "mitts-v"):
            self.assertNotIn(banned, setup)
        self.assertIn("key=%s", SAVE.read_text())

    def test_documentation_describes_both_actions(self):
        docs = (ROOT / "docs" / "github-action.md").read_text()
        for needle in ("alex09x/mitts@", "alex09x/mitts/save@", "max-bytes", "save-on-pull-request", "delete-superseded"):
            self.assertIn(needle, docs)
        self.assertNotIn("cache-key", docs)


def prune_script():
    """The bash body of the save action's prune step."""
    text = SAVE.read_text()
    start = text.index("id: prune")
    block = text[start:text.index("id: save")]
    lines = list(run_blocks(block))
    indent = min(len(line) - len(line.lstrip()) for line in lines if line.strip())
    return "\n".join(line[indent:] for line in lines) + "\n"


class PruneFingerprintTests(unittest.TestCase):
    """Runs the prune step with a stand-in mitts: the key follows the store's file list."""

    def prune(self, store, restored=""):
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = Path(tmp) / "bin"
            bin_dir.mkdir()
            fake = bin_dir / "mitts"
            fake.write_text("#!/bin/sh\nexit 0\n")
            fake.chmod(0o755)
            out = Path(tmp) / "out"
            out.touch()
            env = {
                "PATH": f"{bin_dir}:{os.environ['PATH']}",
                "MITTS_CACHE_DIR": str(store),
                "MAX_BYTES": "1024",
                "SETUP_MITTS_CACHE_LINE": "mitts-Linux-X64-",
                "SETUP_MITTS_CACHE_RESTORED": restored,
                "GITHUB_OUTPUT": str(out),
            }
            proc = subprocess.run(["bash", "-c", prune_script()], env=env, capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            return dict(line.split("=", 1) for line in out.read_text().split())

    def test_unchanged_store_is_not_saved_and_a_new_object_is(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp) / "store"
            (store / "objects").mkdir(parents=True)
            (store / "objects" / "aa11").write_text("x")
            first = self.prune(store)
            self.assertEqual(first["changed"], "true")
            self.assertRegex(first["key"], r"^mitts-Linux-X64-[0-9a-f]{16}$")
            again = self.prune(store, restored=first["key"])
            self.assertEqual(again, {"key": first["key"], "changed": "false"})
            (store / "objects" / "bb22").write_text("y")
            grown = self.prune(store, restored=first["key"])
            self.assertEqual(grown["changed"], "true")
            self.assertNotEqual(grown["key"], first["key"])

    def test_an_empty_store_is_not_saved(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp) / "store"
            (store / "objects").mkdir(parents=True)
            self.assertEqual(self.prune(store)["changed"], "false")

    def test_machine_local_memos_and_locks_do_not_change_the_key(self):
        # A runner installs a fresh toolchain and checks out to its own path, so the probe
        # and env! memos and the lock files get new names on every run. They are not cache
        # content: a store that differs only in them is the same store.
        memos = [
            "toolchain/rustc-vV-1111.json",
            "env_macros/2222.json",
            "jobserver/slots/slot_7.lock",
            "v2/x86_64-unknown-linux-gnu/abcd/locks/33/44.lock",
            ".gc.lock",
            ".auto-gc",
        ]
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp) / "store"
            for name in memos:
                (store / name).parent.mkdir(parents=True, exist_ok=True)
                (store / name).write_text("m")
            self.assertEqual(self.prune(store)["changed"], "false")
            cas = store / "v2/x86_64-unknown-linux-gnu/abcd/cas/aa/aa11"
            cas.parent.mkdir(parents=True)
            cas.write_text("x")
            first = self.prune(store)
            self.assertEqual(first["changed"], "true")
            for name in memos:
                path = store / name
                if path.parent == store:
                    path.write_text("rewritten")
                else:
                    (path.parent / ("next-" + path.name)).write_text("m")
            again = self.prune(store, restored=first["key"])
            self.assertEqual(again, {"key": first["key"], "changed": "false"})

class GateTests(unittest.TestCase):
    """The one required check: it passes only when every job did, or was skipped on purpose."""

    JOBS = ("CHANGES", "AUTOMATION", "ACTION", "NATIVE", "PROBE", "WINDOWS")

    def gate(self, code="true", static="false", **results):
        text = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
        start = text.index("run: |\n", text.index("- name: Require every check"))
        script = textwrap.dedent(text[start + len("run: |\n"):])
        env = {"PATH": os.environ["PATH"], "CODE": code, "STATIC_ONLY": static}
        env.update({job: results.get(job, "success") for job in self.JOBS})
        # As GitHub runs a step: bash -e.
        return subprocess.run(["bash", "-e", "-c", script], env=env, capture_output=True).returncode

    def test_any_job_that_did_not_succeed_closes_the_gate(self):
        self.assertEqual(self.gate(), 0)
        for job in self.JOBS:
            for result in ("failure", "cancelled", "skipped"):
                self.assertNotEqual(self.gate(**{job: result}), 0, f"{job} {result}")

    def test_only_the_suite_may_be_skipped_and_only_without_code_changes(self):
        suite = {job: "skipped" for job in ("NATIVE", "PROBE", "WINDOWS")}
        self.assertEqual(self.gate(code="false", **suite), 0)
        self.assertNotEqual(self.gate(code="", **suite), 0)
        self.assertNotEqual(self.gate(code="false", NATIVE="cancelled"), 0)
        self.assertNotEqual(self.gate(code="false", ACTION="skipped"), 0)

    def test_static_pr_still_requires_a_successful_path_check(self):
        skipped = {job: "skipped" for job in self.JOBS if job != "CHANGES"}
        self.assertEqual(self.gate(code="false", static="true", **skipped), 0)
        self.assertNotEqual(self.gate(static="true", **skipped), 0)
        for job in self.JOBS:
            self.assertNotEqual(
                self.gate(code="false", static="true", **{**skipped, job: "failure"}), 0
            )

    def test_static_files_do_not_hide_code_or_release_checks(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        scope = ci[ci.index("      - id: scope"):ci.index("\n  automation:")]
        script = textwrap.dedent(scope.split("run: |\n", 1)[1])
        # Simulate the output of git diff in the actual workflow step.
        script = 'git() { printf "%s\\n" "$FILES"; }\n' + script
        site = "site/robots.txt\nsite/llms.txt\nsite/404.html\nREADME.md\ndocs/release-installation.md"
        for event, files, code, static in [
            ("pull_request", site, "false", "true"),
            ("pull_request", "site/docs/index.html", "false", "true"),
            ("pull_request", site + "\nsrc/main.rs", "true", "false"),
            ("pull_request", site + "\nsite/install.sh", "true", "false"),
            ("pull_request", "site/install.ps1", "true", "false"),
            ("pull_request", "site/hundred.js", "true", "false"),
            ("pull_request", "action.yml", "false", "false"),
            ("workflow_dispatch", site, "true", "false"),
        ]:
            with self.subTest(event=event, files=files), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / "output"
                env = dict(PATH=os.environ["PATH"], EVENT=event, FILES=files,
                           BASE_SHA="base", HEAD_SHA="head", GITHUB_OUTPUT=str(output))
                subprocess.run(["bash", "-e", "-c", script], env=env, check=True, capture_output=True)
                self.assertEqual(output.read_text(), f"code={code}\nstatic={static}\n")

    def test_main_and_pe_smoke_skip_the_same_static_paths(self):
        def ignored(workflow):
            text = (ROOT / ".github/workflows" / workflow).read_text()
            lines = text.split("    paths-ignore:\n", 1)[1].splitlines()
            return [line.strip()[3:-1] for line in lines if line.startswith("      - '")]

        paths = ignored("ci.yml")
        self.assertEqual(paths, ignored("windows-pe-smoke.yml"))
        self.assertIn("site/**/*.txt", paths)
        self.assertNotIn("site/**", paths)


def policy_script():
    """The bash body of the save action's policy step."""
    text = SAVE.read_text()
    start = text.index("id: policy")
    block = text[start:text.index("id: prune")]
    lines = list(run_blocks(block))
    indent = min(len(line) - len(line.lstrip()) for line in lines if line.strip())
    return "\n".join(line[indent:] for line in lines) + "\n"


class SavePolicyTests(unittest.TestCase):
    """Runs the policy step's script the way the runner does, with the env it passes."""

    def decide(self, **env):
        base = {
            "EVENT": "push",
            "REF": "refs/heads/main",
            "REF_PROTECTED": "false",
            "DEFAULT_REF": "refs/heads/main",
            "SAVE_ON_PR": "false",
            "HEAD_REPO": "",
            "REPO": "owner/repo",
        }
        base.update(env)
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            out.touch()
            base["GITHUB_OUTPUT"] = str(out)
            base["PATH"] = os.environ["PATH"]
            proc = subprocess.run(["bash", "-c", policy_script()], env=base, capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            return out.read_text().strip(), proc.stdout

    def test_push_to_the_default_branch_saves(self):
        self.assertEqual(self.decide()[0], "save=true")

    def test_push_to_a_protected_branch_saves(self):
        result = self.decide(REF="refs/heads/release/1.x", REF_PROTECTED="true")
        self.assertEqual(result[0], "save=true")

    def test_push_to_an_ordinary_branch_does_not_save(self):
        result, log = self.decide(REF="refs/heads/feature")
        self.assertEqual(result, "save=false")
        self.assertIn("neither the default branch nor protected", log)

    def test_manual_and_scheduled_runs_on_main_save(self):
        for event in ("workflow_dispatch", "schedule"):
            self.assertEqual(self.decide(EVENT=event)[0], "save=true", event)

    def test_pull_requests_only_restore_by_default(self):
        for event in ("pull_request", "pull_request_target", "merge_group"):
            result, log = self.decide(EVENT=event, REF="refs/pull/7/merge", HEAD_REPO="owner/repo")
            self.assertEqual(result, "save=false", event)
            self.assertIn("only restores the cache", log)

    def test_opt_in_saves_same_repository_pull_requests_only(self):
        same = self.decide(EVENT="pull_request", REF="refs/pull/7/merge", SAVE_ON_PR="true", HEAD_REPO="owner/repo")
        fork = self.decide(EVENT="pull_request", REF="refs/pull/8/merge", SAVE_ON_PR="true", HEAD_REPO="other/repo")
        target = self.decide(EVENT="pull_request_target", SAVE_ON_PR="true", HEAD_REPO="owner/repo")
        self.assertEqual(same[0], "save=true")
        self.assertEqual(fork[0], "save=false")
        self.assertEqual(target[0], "save=false")


if __name__ == "__main__":
    unittest.main()
