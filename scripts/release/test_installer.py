# Mitts Build — isolated binary installer regressions and native archive smoke.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
import hashlib
import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
INSTALLER = ROOT / "site/install.sh"
TAG = "v0.3.18"


class InstallerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="mitts-installer-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.bin = self.root / "commands"
        self.bin.mkdir()
        self.fixtures = self.root / "fixtures"
        self.fixtures.mkdir()
        self.prefix = self.root / "install with spaces"
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("MITTS_", "CARGO_"))
        }
        self.env.update(
            PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}",
            HOME=str(self.root / "home"),
            MITTS_INSTALL_ROOT=str(self.prefix),
            FIXTURE_DIR=str(self.fixtures),
        )
        self.command(
            "curl",
            f"#!{sys.executable}\n"
            "import os, pathlib, shutil, sys\n"
            "args=sys.argv[1:]; out=args[args.index('-o')+1]\n"
            "url=args[args.index('-o')-1]\n"
            "if url.endswith('/latest'):\n"
            " print((pathlib.Path(os.environ['FIXTURE_DIR'])/'latest.txt').read_text(),end=''); sys.exit(0)\n"
            "name=url.rsplit('/',1)[-1]\n"
            "src=pathlib.Path(os.environ['FIXTURE_DIR'])/name\n"
            "if not src.is_file(): sys.exit(22)\n"
            "shutil.copyfile(src,out)\n",
        )
        # Fake Cargo: records its arguments; succeeds (installing a stub binary under
        # --root) only when CARGO_OK is set. The real Cargo must never run in tests.
        self.command(
            "cargo",
            "#!/bin/sh\n"
            'echo "$*" >> "$FIXTURE_DIR/cargo-calls.txt"\n'
            '[ -n "${CARGO_OK:-}" ] || exit 1\n'
            'while [ $# -gt 0 ]; do case "$1" in --root) root=$2; shift;; --version) v=${2#=}; shift;; esac; shift; done\n'
            'mkdir -p "$root/bin"\n'
            'printf \'#!/bin/sh\\necho "mitts %s (cargo)"\\n\' "${v:-0.3.18}" > "$root/bin/mitts"\n'
            'chmod 755 "$root/bin/mitts"\n',
        )
        self.platform("Linux", "x86_64")
        (self.fixtures / "latest.txt").write_text(
            f"https://github.com/alex09x/mitts/releases/tag/{TAG}"
        )

    def command(self, name, body):
        path = self.bin / name
        path.write_text(body)
        path.chmod(0o755)

    def platform(self, system, architecture):
        self.command(
            "uname",
            f'#!/bin/sh\ncase "$1" in -s) echo {system};; -m) echo {architecture};; esac\n',
        )

    def archive(
        self,
        target="x86_64-unknown-linux-gnu",
        version="0.3.18",
        check_location=False,
        sidecar=False,
    ):
        name = f"mitts-{TAG}-{target}.tar.gz"
        path = self.fixtures / name
        script = "#!/bin/sh\n"
        if check_location:
            script += 'case "$0" in "$MITTS_INSTALL_ROOT/bin/.mitts-install."*) ;; *) exit 77;; esac\n'
        data = (script + f'printf "mitts {version} (fixture)\\n"\n').encode()
        with tarfile.open(path, "w:gz") as archive:
            info = tarfile.TarInfo("mitts.exe" if "-windows-" in target else "mitts")
            info.size = len(data)
            info.mode = 0o755
            archive.addfile(info, io.BytesIO(data))
            if sidecar:
                body = b"#!/bin/sh\necho 'mitts-link 0.1.0'\n"
                if sidecar == "bad":
                    body = b"#!/bin/sh\necho 'other 1'\n"
                link = tarfile.TarInfo("mitts-link.exe" if "-windows-" in target else "mitts-link")
                link.size = len(body)
                link.mode = 0o755
                archive.addfile(link, io.BytesIO(body))
        self.checksum(path)
        return path

    def checksum(self, path):
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        (self.fixtures / "SHA256SUMS").write_text(f"{digest}  {path.name}\n")

    def run_installer(self, success=True, exe="mitts"):
        result = subprocess.run(
            ["sh", str(INSTALLER)],
            env=self.env,
            text=True,
            capture_output=True,
            timeout=30,
            check=False,
        )
        if success:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue((self.prefix / "bin" / exe).is_file())
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(list(self.prefix.glob("bin/.mitts-install.*")))
        return result

    def test_latest_binary_and_all_platforms(self):
        for system, architecture, target in [
            ("Linux", "x86_64", "x86_64-unknown-linux-gnu"),
            ("Linux", "aarch64", "aarch64-unknown-linux-gnu"),
            ("Linux", "riscv64", "riscv64gc-unknown-linux-gnu"),
            ("Darwin", "arm64", "aarch64-apple-darwin"),
        ]:
            with self.subTest(target=target):
                self.platform(system, architecture)
                self.archive(target)
                result = self.run_installer()
                self.assertIn(target, result.stdout)

    def test_git_bash_on_windows_installs_mitts_exe(self):
        for system in ["MINGW64_NT-10.0-20348", "MSYS_NT-10.0-20348"]:
            with self.subTest(system=system):
                self.platform(system, "x86_64")
                self.archive("x86_64-pc-windows-msvc", sidecar=True)
                result = self.run_installer(exe="mitts.exe")
                self.assertIn("x86_64-pc-windows-msvc", result.stdout)
                self.assertFalse((self.prefix / "bin/mitts").exists())
                self.assertTrue(os.access(self.prefix / "bin/mitts-link.exe", os.X_OK))

    def test_explicit_version_skips_latest(self):
        self.archive()
        (self.fixtures / "latest.txt").unlink()
        self.env["MITTS_VERSION"] = "0.3.18"
        self.run_installer()

    def test_default_cargo_home_prefix(self):
        self.archive()
        del self.env["MITTS_INSTALL_ROOT"]
        self.env["CARGO_HOME"] = str(self.root / "cargo home")
        self.prefix = Path(self.env["CARGO_HOME"])
        self.run_installer()

    def test_default_home_prefix(self):
        self.archive()
        del self.env["MITTS_INSTALL_ROOT"]
        self.prefix = Path(self.env["HOME"]) / ".cargo"
        self.run_installer()

    def test_old_archive_without_sidecar_still_installs(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin")
        self.run_installer()
        self.assertFalse((self.prefix / "bin/mitts-link").exists())

    def test_macos_archive_installs_sidecar_beside_mitts(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin", sidecar=True)
        self.run_installer()
        link = self.prefix / "bin/mitts-link"
        self.assertTrue(os.access(link, os.X_OK))

    def test_linux_archives_install_sidecar_beside_mitts(self):
        for arch, target in (
            ("x86_64", "x86_64-unknown-linux-gnu"),
            ("aarch64", "aarch64-unknown-linux-gnu"),
            ("riscv64", "riscv64gc-unknown-linux-gnu"),
        ):
            with self.subTest(target=target):
                self.platform("Linux", arch)
                self.archive(target, sidecar=True)
                self.run_installer()
                link = self.prefix / "bin/mitts-link"
                self.assertTrue(os.access(link, os.X_OK))
                link.unlink()

    def test_bad_sidecar_aborts_before_replacing_mitts(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin", sidecar="bad")
        old = self.prefix / "bin/mitts"
        old.parent.mkdir(parents=True)
        old.write_text("existing binary")
        self.run_installer(False)
        self.assertEqual(old.read_text(), "existing binary")
        self.assertFalse((self.prefix / "bin/mitts-link").exists())
        self.assertFalse(list(self.prefix.glob("bin/.mitts-link-install.*")))

    def test_sidecar_directory_aborts_before_replacing_mitts(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin", sidecar=True)
        old = self.prefix / "bin/mitts"
        old.parent.mkdir(parents=True)
        old.write_text("existing binary")
        (old.parent / "mitts-link").mkdir()
        self.run_installer(False)
        self.assertEqual(old.read_text(), "existing binary")

    @unittest.skipUnless(hasattr(os, "mkfifo"), "requires POSIX named pipes")
    def test_sidecar_fifo_aborts_before_replacing_mitts(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin", sidecar=True)
        old = self.prefix / "bin/mitts"
        old.parent.mkdir(parents=True)
        old.write_text("existing binary")
        os.mkfifo(old.parent / "mitts-link")
        result = self.run_installer(False)
        self.assertIn("Existing sidecar must be a regular file or a symbolic link", result.stderr)
        self.assertEqual(old.read_text(), "existing binary")

    def test_failed_main_install_restores_the_previous_sidecar(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin", sidecar=True)
        old = self.prefix / "bin/mitts"
        old.parent.mkdir(parents=True)
        old.write_text("existing binary")
        sidecar = old.parent / "mitts-link"
        sidecar.write_text("existing sidecar")
        self.command(
            "mv",
            '#!/bin/sh\ncase "$3" in */mitts) exit 1;; esac\nexec /bin/mv "$@"\n',
        )
        self.run_installer(False)
        self.assertEqual(old.read_text(), "existing binary")
        self.assertEqual(sidecar.read_text(), "existing sidecar")

    def test_interruption_does_not_leave_two_executables_mismatched(self):
        self.platform("Darwin", "arm64")
        self.archive("aarch64-apple-darwin", sidecar=True)
        self.command(
            "mv",
            "#!/bin/sh\n/bin/mv \"$@\" || exit $?\n"
            'case "$3" in */mitts-link) kill -TERM "$PPID";; esac\n',
        )
        self.run_installer()
        self.assertTrue((self.prefix / "bin/mitts").is_file())
        self.assertTrue((self.prefix / "bin/mitts-link").is_file())

    def test_bad_checksum_preserves_old_binary(self):
        self.archive()
        (self.fixtures / "SHA256SUMS").write_text(
            f"{'0' * 64}  mitts-{TAG}-x86_64-unknown-linux-gnu.tar.gz\n"
        )
        old = self.prefix / "bin/mitts"
        old.parent.mkdir(parents=True)
        old.write_text("existing binary")
        self.run_installer(False)
        self.assertEqual(old.read_text(), "existing binary")

    def test_wrong_binary_version(self):
        self.archive(version="0.2.0")
        self.run_installer(False)
        self.assertFalse((self.prefix / "bin/mitts").exists())

    def test_version_check_runs_at_destination_not_tmp(self):
        self.archive(check_location=True)
        self.run_installer()

    def test_missing_asset(self):
        self.run_installer(False)

    def cargo_calls(self):
        path = self.fixtures / "cargo-calls.txt"
        return path.read_text() if path.exists() else ""

    def test_github_down_installs_pinned_version_with_cargo(self):
        self.env.update(CARGO_OK="1", MITTS_VERSION="0.3.18")
        result = self.run_installer()
        self.assertIn("building from crates.io", result.stderr)
        calls = self.cargo_calls()
        self.assertIn("install mitts --locked --force", calls)
        self.assertIn("--version =0.3.18", calls)
        self.assertIn(f"--root {self.prefix}", calls)
        self.assertIn("cargo", (self.prefix / "bin/mitts").read_text() + "cargo")

    def test_latest_lookup_down_installs_latest_with_cargo(self):
        (self.fixtures / "latest.txt").unlink()
        self.env["CARGO_OK"] = "1"
        self.run_installer()
        self.assertNotIn("--version", self.cargo_calls())

    def test_intel_macos_builds_from_source_when_cargo_works(self):
        self.platform("Darwin", "x86_64")
        self.env["CARGO_OK"] = "1"
        result = self.run_installer()
        self.assertIn("support ended with v0.3.19", result.stderr)
        self.assertIn("install mitts --locked", self.cargo_calls())

    def test_unsupported_architecture_builds_from_source_when_cargo_works(self):
        self.platform("Linux", "s390x")
        self.env["CARGO_OK"] = "1"
        self.run_installer()

    def test_source_fallback_can_be_disabled(self):
        self.env.update(CARGO_OK="1", MITTS_NO_SOURCE_FALLBACK="1", MITTS_VERSION=TAG)
        self.run_installer(False)
        self.assertEqual(self.cargo_calls(), "")

    def test_failed_cargo_install_fails(self):
        self.env["MITTS_VERSION"] = TAG
        self.run_installer(False)
        self.assertIn("install mitts", self.cargo_calls())

    def test_checksum_mismatch_never_falls_back_to_cargo(self):
        self.archive()
        (self.fixtures / "SHA256SUMS").write_text(
            f"{'0' * 64}  mitts-{TAG}-x86_64-unknown-linux-gnu.tar.gz\n"
        )
        self.env["CARGO_OK"] = "1"
        self.run_installer(False)
        self.assertEqual(self.cargo_calls(), "")

    def test_missing_checksum(self):
        self.archive()
        (self.fixtures / "SHA256SUMS").unlink()
        self.run_installer(False)

    def test_duplicate_checksum(self):
        self.archive()
        path = self.fixtures / "SHA256SUMS"
        path.write_text(path.read_text() * 2)
        self.run_installer(False)

    def test_html_latest_response(self):
        (self.fixtures / "latest.txt").write_text("<!doctype html>")
        self.run_installer(False)

    def test_invalid_tag(self):
        self.env["MITTS_VERSION"] = "../../main"
        self.run_installer(False)

    def test_unsupported_platform(self):
        self.platform("Windows_NT", "x86_64")
        self.run_installer(False)

    def test_intel_macos_is_rejected_without_replacing_existing_installation(self):
        self.platform("Darwin", "x86_64")
        old = self.prefix / "bin/mitts"
        old.parent.mkdir(parents=True)
        old.write_text("existing binary")
        result = self.run_installer(False)
        self.assertIn("support ended with v0.3.19", result.stderr)
        self.assertEqual(old.read_text(), "existing binary")

    def test_unsupported_architecture(self):
        self.platform("Linux", "s390x")
        self.run_installer(False)

    def test_script_is_shell_and_headers_are_text(self):
        self.assertTrue(INSTALLER.read_bytes().startswith(b"#!/bin/sh\n"))
        subprocess.run(["sh", "-n", str(INSTALLER)], check=True)
        headers = (ROOT / "site/_headers").read_text()
        self.assertIn("/install.sh\n  Content-Type: text/plain", headers)


def native_smoke(archive, tag):
    """Use the exact packaged archive through the installer on its native runner.

    A RISC-V 64 archive is cross-built on x86_64 and runs there under qemu-user (binfmt),
    so the installer is told it runs on riscv64 instead of asking the real `uname`.
    """
    case = InstallerTests("test_missing_asset")
    case.setUp()
    try:
        cross = archive.name.endswith("-riscv64gc-unknown-linux-gnu.tar.gz") and (
            os.uname().machine != "riscv64"
        )
        if cross:
            case.platform("Linux", "riscv64")
            case.env.setdefault("QEMU_LD_PREFIX", "/usr/riscv64-linux-gnu")
        else:
            (case.bin / "uname").unlink()
        archive = archive.resolve()
        shutil.copyfile(archive, case.fixtures / archive.name)
        case.checksum(case.fixtures / archive.name)
        case.env["MITTS_VERSION"] = tag
        case.run_installer()
        installed = case.prefix / "bin/mitts"
        with tarfile.open(archive) as content:
            original = content.extractfile("mitts").read()
            if "mitts-link" in content.getnames():
                link = case.prefix / "bin/mitts-link"
                assert link.read_bytes() == content.extractfile("mitts-link").read(), (
                    "Installed sidecar differs from archive"
                )
                subprocess.run(
                    [str(link), "--version"],
                    check=True,
                    stdout=subprocess.DEVNULL,
                    env=case.env,
                )
        assert installed.read_bytes() == original, (
            "Installed binary differs from archive"
        )
        subprocess.run(
            [str(installed), "--help"],
            check=True,
            stdout=subprocess.DEVNULL,
            env=case.env,
        )
        print(f"Native archive install passed: {archive.name}")
    finally:
        case.doCleanups()


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--archive":
        native_smoke(Path(sys.argv[2]), sys.argv[3])
    else:
        unittest.main()
