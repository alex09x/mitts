/*
 * Mitts Build — Integration tests for the optional native linker
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::process::{Command, Output};

fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{:?}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Runs a program this test has just copied. Another test thread may fork while the copy
/// is still open for writing; its child holds that descriptor until it execs, and Linux
/// refuses to run the file meanwhile (ETXTBSY).
fn output_when_written(command: &mut Command) -> Output {
    for _ in 0..50 {
        match command.output() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result.unwrap(),
        }
    }
    command.output().unwrap()
}

#[test]
fn build_run_and_test_show_the_optional_linker() {
    for action in ["build", "run", "test"] {
        let output = success(
            Command::new(env!("CARGO_BIN_EXE_mitts"))
                .args([action, "--help"])
                .output()
                .unwrap(),
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("--linker"));
    }
}

#[test]
fn rustc_rejects_a_linker_choice_for_its_library_target() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir.path())
        .args(["rustc", "--lib", "--linker=mitts"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("applies to executables"));
}

#[test]
fn linker_setup_failure_closes_the_json_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mitts = dir
        .path()
        .join(format!("mitts{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_mitts"), &mitts).unwrap();
    for action in ["build", "run", "test"] {
        let output = output_when_written(
            Command::new(&mitts)
                .current_dir(dir.path())
                .env("PATH", dir.path())
                .args([action, "--linker=mitts", "--message-format=json"]),
        );
        assert_eq!(output.status.code(), Some(101));
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
            serde_json::json!({"reason": "build-finished", "success": false})
        );
    }
}

#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"),
    all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"),
    all(target_os = "linux", target_arch = "riscv64", target_env = "gnu"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
#[test]
fn unsupported_hosts_reject_the_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mitts"))
        .current_dir(dir.path())
        .args(["build", "--linker=mitts"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&output.stderr).contains("supports only native"));
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"),
    all(target_os = "linux", target_arch = "riscv64", target_env = "gnu"),
    all(target_os = "linux", target_arch = "x86_64")
))]
mod native {
    use super::{success, Command};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    struct Project(tempfile::TempDir);

    impl Project {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("src")).unwrap();
            fs::write(
                dir.path().join("Cargo.toml"),
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            )
            .unwrap();
            fs::write(
                dir.path().join("src/lib.rs"),
                "pub fn answer() -> u32 { 42 }",
            )
            .unwrap();
            fs::write(
                dir.path().join("src/main.rs"),
                "fn main() { println!(\"{}\", app::answer()); }",
            )
            .unwrap();
            fs::write(dir.path().join("build.rs"), "fn main() {}").unwrap();
            let project = Self(dir);
            project.sidecar("first");
            project
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn sidecar(&self, version: &str) {
            let path = self.root().join("mitts-link");
            let arguments = if cfg!(target_os = "macos") {
                "[ \"$1\" = --macho-arm64 ] || exit 91\nshift\n"
            } else {
                "[ \"$1\" != --macho-arm64 ] || exit 91\n"
            };
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'test linker'; exit; fi\n\
                     {arguments}\
                     printf '%s\\n' '{version}' >> \"$TEST_LINKER_LOG\"\nexec /usr/bin/ld \"$@\"\n"
                ),
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }

        fn mitts(&self, args: &[&str]) -> Command {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let path = std::env::join_paths(
                std::iter::once(self.root().to_path_buf()).chain(std::env::split_paths(&path)),
            )
            .unwrap();
            let mut command = Command::new(env!("CARGO_BIN_EXE_mitts"));
            command
                .current_dir(self.root())
                .args(args)
                .env("PATH", path)
                .env("CARGO_HOME", self.root().join("cargo-home"))
                .env("MITTS_CACHE_DIR", self.root().join("cache"))
                .env("MITTS_FAST_LOCK", "1")
                .env("TEST_LINKER_LOG", self.root().join("links"))
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .env_remove("RUSTFLAGS")
                .env_remove("CARGO_BUILD_TARGET")
                .env_remove("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER")
                .env_remove("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER")
                .env_remove("CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_GNU_LINKER")
                .env_remove("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER");
            command
        }

        fn links(&self) -> String {
            fs::read_to_string(self.root().join("links")).unwrap_or_default()
        }
    }

    #[test]
    fn changing_the_sidecar_at_the_same_path_relinks_the_executable() {
        let project = Project::new();
        success(
            project
                .mitts(&["build", "--linker=mitts"])
                .output()
                .unwrap(),
        );
        assert_eq!(project.links(), "first\n");
        success(
            project
                .mitts(&["build", "--linker=mitts"])
                .output()
                .unwrap(),
        );
        assert_eq!(project.links(), "first\n");

        project.sidecar("second");
        let output = success(project.mitts(&["run", "--linker=mitts"]).output().unwrap());
        assert_eq!(project.links(), "first\nsecond\n");
        assert!(String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line == "42"));

        success(project.mitts(&["build"]).output().unwrap());
        assert_eq!(project.links(), "first\nsecond\n");
    }

    #[test]
    fn refuses_a_conflicting_linker_or_cross_target() {
        let project = Project::new();
        let output = project
            .mitts(&["build", "--linker=mitts"])
            .env("RUSTFLAGS", "-C linker=clang")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("conflicts"));
        let output = project
            .mitts(&["build", "--linker=mitts", "--target", "x86_64-apple-darwin"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("supports only native"));
        assert!(project.links().is_empty());
    }

    #[test]
    fn refuses_a_linker_override_from_a_build_script() {
        let project = Project::new();
        fs::write(
            project.root().join("build.rs"),
            r#"fn main() { println!("cargo::rustc-link-arg=--ld-path=/usr/bin/ld"); }"#,
        )
        .unwrap();
        let output = project
            .mitts(&["build", "--linker=mitts"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("conflicts with the rustc linker option"),
            "{stderr}"
        );
        assert!(project.links().is_empty());
    }

    #[test]
    fn refuses_indirect_arguments_and_an_unplanned_compiler_target() {
        let project = Project::new();
        let response = project.root().join("flags");
        fs::write(&response, "-C\nlinker=clang\n").unwrap();
        for (flag, message) in [
            (format!("@{}", response.display()), "response files"),
            (
                "--target=x86_64-apple-darwin".to_owned(),
                "target selection",
            ),
        ] {
            let output = project
                .mitts(&["build", "--linker=mitts"])
                .env("CARGO_ENCODED_RUSTFLAGS", flag)
                .output()
                .unwrap();
            assert!(!output.status.success());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(message), "{stderr}");
            assert!(project.links().is_empty());
        }
    }
}
