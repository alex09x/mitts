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
        self.assertEqual(len(guards), 2, guards)
        for guard in guards:
            self.assertIn("steps.policy.outputs.save == 'true'", guard)

    def test_cache_key_covers_platform_version_and_lockfiles(self):
        text = SETUP.read_text()
        for part in ("runner.os", "runner.arch", "steps.install.outputs.version", "hashFiles('**/Cargo.lock')"):
            self.assertIn(part, text)

    def test_documentation_describes_both_actions(self):
        docs = (ROOT / "docs" / "github-action.md").read_text()
        for needle in ("alex09x/mitts@", "alex09x/mitts/save@", "cache-key", "max-bytes", "save-on-pull-request"):
            self.assertIn(needle, docs)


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
