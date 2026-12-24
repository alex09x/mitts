# Mitts Build — tests for Mitts-only CI isolation scripts.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def write_executable(path: Path, body: str) -> None:
    path.write_text(f"#!{sys.executable}\n" + textwrap.dedent(body))
    path.chmod(0o755)


class MittsOnlyIsolationScriptsTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.tmp_dir = self.root / "tmp with spaces"
        self.tmp_dir.mkdir()
        self.log_file = self.root / "events.jsonl"
        commands = self.root / "bin"
        commands.mkdir()
        self.fake_mitts = commands / "mitts"
        write_executable(
            self.fake_mitts,
            """\
            import json, os, pathlib, sys
            args = sys.argv[1:]
            if not args:
                sys.exit(2)
            mode = args[0]
            target = args[args.index("--test") + 1] if "--test" in args else "unit"
            leaked = [key for key in os.environ if key.startswith("MITTS_")]
            is_runner = lambda key: key.startswith("CARGO_TARGET_") and key.endswith("_RUNNER")
            runner = [value for key, value in os.environ.items() if is_runner(key)]
            fake = os.environ.get("FAKE_MODE", "")
            with pathlib.Path(os.environ["FAKE_LOG"]).open("a") as log:
                log.write(json.dumps({
                    "command": mode,
                    "args": args,
                    "home": os.environ.get("HOME"),
                    "xdg": os.environ.get("XDG_CACHE_HOME"),
                    "leaked": leaked,
                    "runner": runner,
                    "target": target,
                }) + "\\n")
            if mode == "--exact":
                # A test process: this very file, started through the runner.
                if fake == "processes_writer" and args[1] == "two":
                    store = pathlib.Path(os.environ["HOME"]) / ".cache/mitts/sealed"
                    store.mkdir(parents=True)
                    (store / "entry").write_text("unexpected")
                    store.chmod(0o555)
                sys.exit(41 if fake == "processes_fail" and args[1] == "two" else 0)
            if mode != "test":
                sys.exit(3)
            if fake.startswith("processes"):
                import subprocess
                run = lambda name: subprocess.run([*runner, sys.argv[0], "--exact", name]).returncode
                failed = [code for code in map(run, ("one", "two")) if code]
                sys.exit(0 if not failed else 101 if failed[0] == 98 else failed[0])
            if os.environ.get("FAKE_MODE") == "cargo_probe":
                import subprocess
                sys.exit(subprocess.run(["cargo", "--version"]).returncode)
            if os.environ.get("FAKE_MODE") == "fail" and target == "beta":
                sys.exit(41)
            sys.exit(0)
            """,
        )

        write_executable(commands / "rustc", 'print("rustc 1.98.0\\nhost: x86_64-unknown-linux-gnu")\n')
        self.env = {key: value for key, value in os.environ.items() if not key.startswith("MITTS_")}
        self.env.update(
            PATH=f"{commands}:{os.environ.get('PATH', '')}",
            HOME=str(self.root / "caller-home"),
            RUSTC=str(commands / "rustc"),
            XDG_CACHE_HOME=str(self.root / "caller-xdg"),
            TMPDIR=str(self.tmp_dir),
            FAKE_LOG=str(self.log_file),
            FAKE_REPO=str(ROOT),
            MITTS_CI_BIN=str(self.fake_mitts),
            MITTS_CI_CACHE_DIR=str(self.root / "shared-cache"),
        )

    def run_script(self, name, *targets):
        return subprocess.run(
            ["/bin/bash", str(ROOT / "scripts" / name), *targets],
            env=self.env,
            text=True,
            capture_output=True,
            check=False,
        )

    def read_events(self):
        if not self.log_file.exists():
            return []
        return [json.loads(line) for line in self.log_file.read_text().splitlines()]

    def run_two_tests(self, mode):
        self.env["FAKE_MODE"] = mode
        return self.run_script("run_tests_isolated.sh", "-c", "--test", "two")

    def test_every_test_process_has_an_empty_home_of_its_own(self):
        self.env["MITTS_CACHE_DIR"] = str(self.root / "inherited-store")
        result = self.run_two_tests("processes")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        driver, one, two = self.read_events()
        self.assertEqual(len({event["home"] for event in (driver, one, two)}), 3)
        self.assertTrue(all(not event["leaked"] for event in (driver, one, two)))
        # What a test starts is not started through the runner again.
        self.assertTrue(driver["runner"])
        self.assertFalse(one["runner"] or two["runner"])
        self.assertEqual(list(self.tmp_dir.iterdir()), [])

    def test_a_test_that_uses_the_default_store_fails_and_is_named(self):
        result = self.run_two_tests("processes_writer")
        self.assertEqual(result.returncode, 101, result.stdout + result.stderr)
        named = result.stderr.split("these used the default store", 1)[1]
        self.assertIn("--exact two", named)
        self.assertNotIn("--exact one", named)
        self.assertEqual(list(self.tmp_dir.iterdir()), [])

    def test_the_exit_code_of_a_test_process_is_kept(self):
        result = self.run_two_tests("processes_fail")
        self.assertEqual(result.returncode, 41, result.stdout + result.stderr)
        self.assertNotIn("default store", result.stderr)

    def test_isolated_runner_rejects_cargo(self):
        self.env["FAKE_MODE"] = "cargo_probe"
        result = self.run_script("run_tests_isolated.sh")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Cargo CLI is forbidden", result.stderr)

    def test_isolated_runner_uses_mitts_and_preserves_test_failure_status(self):
        self.env["FAKE_MODE"] = "fail"
        result = self.run_script("run_tests_isolated.sh", "--test", "beta")
        self.assertEqual(result.returncode, 41, result.stdout + result.stderr)
        events = self.read_events()
        self.assertEqual(len(events), 1)
        self.assertEqual(events[0]["command"], "test")
        self.assertIn("--cache-dir", events[0]["args"])
        self.assertFalse(events[0]["leaked"])


if __name__ == "__main__":
    unittest.main()
