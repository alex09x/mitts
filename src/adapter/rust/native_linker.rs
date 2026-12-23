/*
 * Mitts Build — Opt-in native linker for Rust executables
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::types::{PlannedCompilationUnit, RustBuildOptions};
use crate::core::{action::ToolchainInfo, hash::Sha256};
use anyhow::{bail, Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(not(windows))]
const SIDECAR: &str = "mitts-link";
#[cfg(windows)]
const SIDECAR: &str = "mitts-link.exe";
const LAUNCHER: &str = r#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = --version ]; then
    exec "${0%/*}/mitts-link-bin" --version
fi
exec "${0%/*}/mitts-link-bin" --macho-arm64 "$@"
"#;

#[derive(Clone, Copy, Debug)]
enum Backend {
    MachO,
    ElfX86_64,
    ElfAarch64,
    ElfRiscv64,
    CoffX86_64,
}

impl Backend {
    fn host() -> Result<Self> {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Ok(Self::MachO)
        } else if cfg!(all(
            target_os = "windows",
            target_arch = "x86_64",
            target_env = "msvc"
        )) {
            Ok(Self::CoffX86_64)
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Ok(Self::ElfX86_64)
        } else if cfg!(all(
            target_os = "linux",
            target_arch = "aarch64",
            target_env = "gnu"
        )) {
            Ok(Self::ElfAarch64)
        } else if cfg!(all(
            target_os = "linux",
            target_arch = "riscv64",
            target_env = "gnu"
        )) {
            Ok(Self::ElfRiscv64)
        } else {
            bail!(
                "--linker=mitts supports native Windows x64 MSVC, Linux GNU (x86-64, AArch64 or RISC-V) and Apple Silicon macOS builds (host: {} {})",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        }
    }

    fn target(self) -> &'static str {
        match self {
            Self::MachO => "aarch64-apple-darwin",
            Self::ElfX86_64 => "x86_64-unknown-linux-gnu",
            Self::ElfAarch64 => "aarch64-unknown-linux-gnu",
            Self::ElfRiscv64 => "riscv64gc-unknown-linux-gnu",
            Self::CoffX86_64 => "x86_64-pc-windows-msvc",
        }
    }
}

#[derive(Debug)]
pub struct NativeLinker {
    backend: Backend,
    driver: String,
    key: String,
    directory: LinkerFiles,
}

#[derive(Debug)]
struct LinkerFiles(PathBuf);

impl Drop for LinkerFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn private_directory() -> Result<LinkerFiles> {
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    let parent = std::env::temp_dir().canonicalize()?;
    for suffix in 0..128 {
        let path = parent.join(format!("mitts-linker-{}-{suffix}", std::process::id()));
        match builder.create(&path) {
            Ok(()) => return Ok(LinkerFiles(path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("cannot create private Mitts Link directory"),
        }
    }
    bail!("could not reserve a private Mitts Link directory")
}

impl NativeLinker {
    /// Resolves the executable once and retains a private snapshot for this build.
    pub fn prepare() -> Result<Self> {
        let backend = Backend::host()?;
        let source = find_sidecar()?;
        let directory = private_directory()?;
        let (driver, key) = Self::identity(backend, source, Some(&directory), Sha256::digest_file)?;
        Ok(Self {
            backend,
            driver,
            key,
            directory,
        })
    }

    /// Plan without creating a snapshot. Check the snapshot key before use.
    pub(crate) fn planned_key(hash: impl Fn(&Path) -> Result<String>) -> Result<String> {
        Self::identity(Backend::host()?, find_sidecar()?, None, hash).map(|(_, key)| key)
    }

    fn identity(
        backend: Backend,
        source: PathBuf,
        directory: Option<&LinkerFiles>,
        hash: impl Fn(&Path) -> Result<String>,
    ) -> Result<(String, String)> {
        let (binary, protocol) = match backend {
            Backend::MachO => ("mitts-link-bin", "macho-arm64-v1"),
            Backend::ElfX86_64 => ("ld.bfd", "elf-x86-64-v1"),
            Backend::ElfAarch64 => ("ld.bfd", "elf-aarch64-v1"),
            Backend::ElfRiscv64 => ("ld.bfd", "elf-riscv64-v1"),
            Backend::CoffX86_64 => ("mitts-link.exe", "coff-x86-64-v1"),
        };
        let binary = if let Some(dir) = directory {
            let dest = dir.0.join(binary);
            std::fs::copy(&source, &dest)
                .with_context(|| format!("cannot stage Mitts Link from {}", source.display()))?;
            dest
        } else {
            source
        };
        let driver = match backend {
            Backend::MachO => "/usr/bin/clang".to_owned(),
            Backend::ElfX86_64 | Backend::ElfAarch64 | Backend::ElfRiscv64 => find_on_path("gcc")
                .context("--linker=mitts requires GCC on PATH on Linux")?
                .into_os_string()
                .into_string()
                .map_err(|_| anyhow::anyhow!("GCC's path is not valid UTF-8"))?,
            Backend::CoffX86_64 => binary
                .to_str()
                .context("Mitts Link's path is not valid UTF-8")?
                .to_owned(),
        };
        if let (Backend::MachO, Some(directory)) = (backend, directory) {
            let launcher = directory.0.join(SIDECAR);
            std::fs::write(&launcher, LAUNCHER)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        let mut key = format!("{protocol}:{}", hash(&binary)?);
        if matches!(
            backend,
            Backend::ElfX86_64 | Backend::ElfAarch64 | Backend::ElfRiscv64
        ) {
            key.push_str(&format!(":gcc={driver:?}:{}", hash(Path::new(&driver))?));
        }
        Ok((driver, key))
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory.0
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(super) fn apply(&self, cmd: &mut Command) {
        let driver = &self.driver;
        if !super::link_timing::wrap(cmd, Some(driver)) {
            cmd.arg("-C").arg(format!("linker={driver}"));
        }
        match self.backend {
            Backend::MachO => {
                let mut arg = OsString::from("-Clink-arg=-fuse-ld=");
                arg.push(self.directory.0.join(SIDECAR));
                cmd.arg(arg);
            }
            Backend::ElfX86_64 | Backend::ElfAarch64 | Backend::ElfRiscv64 => {
                // GCC searches -B for ld.bfd. Pick BFD explicitly to override
                // rustc's default choice on toolchains bundled with rust-lld.
                let mut prefix = OsString::from("-Clink-arg=-B");
                prefix.push(&self.directory.0);
                prefix.push("/");
                cmd.arg(prefix).args([
                    "-Clink-arg=-fuse-ld=bfd",
                    "-Clink-arg=-fno-use-linker-plugin",
                    "-Clink-arg=-Wl,--hash-style=sysv",
                    "-Clink-arg=-Wl,--build-id=none",
                ]);
            }
            Backend::CoffX86_64 => {}
        }
    }
}

fn find_sidecar() -> Result<PathBuf> {
    let executable = crate::core::process::own_executable()?;
    let adjacent = executable.with_file_name(SIDECAR);
    if is_executable(&adjacent) {
        return Ok(adjacent);
    }
    find_on_path(SIDECAR)
        .context("--linker=mitts requires an executable mitts-link beside Mitts or on PATH")
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").as_ref().and_then(|path| {
        std::env::split_paths(path)
            .filter_map(|entry| std::path::absolute(entry.join(name)).ok())
            .find(|path| is_executable(path))
    })
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

pub(super) fn applies(unit: &PlannedCompilationUnit) -> bool {
    !unit.for_host
        && unit.library_example.is_empty()
        && matches!(
            unit.kind.as_str(),
            "bin" | "test" | "custom-test" | "example" | "bench"
        )
}

pub(super) fn untracked_windows_link_inputs(
    windows: bool,
    enabled: bool,
    unit: &PlannedCompilationUnit,
) -> bool {
    windows && enabled && applies(unit)
}

pub(super) fn validate_build(
    opt: &RustBuildOptions,
    toolchain: &ToolchainInfo,
    config_dir: &Path,
) -> Result<()> {
    let Some(linker) = &opt.native_linker else {
        return Ok(());
    };
    let expected = linker.backend.target();
    let target = super::key_flags::resolve_effective_target_triple(opt, toolchain);
    if target != expected || super::compiler_resolve::try_resolve_host_triple()? != expected {
        bail!("--linker=mitts supports only native {expected} executables on this host (target: {target})");
    }
    if opt.cargo {
        bail!("--linker=mitts requires the native Mitts build engine");
    }
    let explicit = super::key_flags::resolve_explicit_target(opt);
    let configured =
        super::cargo_config_linker::load_cargo_config_linker(config_dir, explicit.as_deref())?;
    let flags: Vec<String> = if let Ok(flags) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        flags.split('\x1f').map(str::to_owned).collect()
    } else if let Ok(flags) = std::env::var("RUSTFLAGS") {
        flags.split_whitespace().map(str::to_owned).collect()
    } else {
        super::cargo_config::load_cargo_config_rustflags(config_dir, explicit.as_deref())?
    };
    check_conflicts(configured.as_deref(), &flags, &opt.extra_args)
}

pub(super) fn check_conflicts(
    configured: Option<&str>,
    flags: &[String],
    extra: &[String],
) -> Result<()> {
    if let Some(configured) = configured {
        bail!("--linker=mitts conflicts with the configured target linker `{configured}`");
    }
    if flags
        .iter()
        .any(|flag| flag == "--target" || flag.starts_with("--target="))
    {
        bail!("--linker=mitts requires target selection through Mitts, not rustflags");
    }
    for flag in flags.iter().chain(extra) {
        let option = flag
            .strip_prefix("--codegen=")
            .or_else(|| flag.strip_prefix("-C"))
            .unwrap_or(flag);
        let is_link_response = |arg: &str| arg.starts_with('@') || arg.starts_with("-Wl,@");
        let is_driver_override = |arg: &str| {
            cfg!(target_os = "linux")
                && (arg.starts_with("-B")
                    || arg.starts_with("-specs")
                    || arg.starts_with("--specs")
                    || arg.starts_with("-wrapper"))
        };
        let has_link_arg = |predicate: &dyn Fn(&str) -> bool| {
            option.strip_prefix("link-arg=").is_some_and(predicate)
                || option
                    .strip_prefix("link-args=")
                    .is_some_and(|args| args.split_whitespace().any(predicate))
        };
        let reads_response_file = flag.starts_with('@') || has_link_arg(&is_link_response);
        if reads_response_file {
            bail!("--linker=mitts does not accept user-supplied response files");
        }
        if ["linker", "linker-flavor", "linker-features"]
            .iter()
            .any(|&name| {
                option
                    .strip_prefix(name)
                    .is_some_and(|end| end.is_empty() || end.starts_with('='))
            })
            || has_link_arg(&is_driver_override)
            || (flag.contains("link-arg")
                && (flag.contains("-fuse-ld") || flag.contains("--ld-path")))
        {
            bail!("--linker=mitts conflicts with the rustc linker option `{flag}`");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check_conflicts, untracked_windows_link_inputs};

    #[test]
    fn link_arg_is_one_argument_even_with_spaces() {
        let direct = ["link-arg=/tmp/SDK @local/libfoo.a".to_owned()];
        assert!(check_conflicts(None, &direct, &[]).is_ok());
        let split = ["link-args=archive.a @flags".to_owned()];
        assert!(check_conflicts(None, &split, &[]).is_err());
    }

    #[test]
    fn windows_linked_units_with_external_inputs_are_uncached() {
        let bin = super::PlannedCompilationUnit {
            kind: "bin".into(),
            ..Default::default()
        };
        let lib = super::PlannedCompilationUnit {
            kind: "lib".into(),
            ..Default::default()
        };
        let host = super::PlannedCompilationUnit {
            kind: "bin".into(),
            for_host: true,
            ..Default::default()
        };
        assert!(untracked_windows_link_inputs(true, true, &bin));
        assert!(!untracked_windows_link_inputs(false, true, &bin));
        assert!(!untracked_windows_link_inputs(true, false, &bin));
        assert!(!untracked_windows_link_inputs(true, true, &lib));
        assert!(!untracked_windows_link_inputs(true, true, &host));
    }
}
