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

const TARGET: &str = "aarch64-apple-darwin";
const DRIVER: &str = "/usr/bin/clang";
const SIDECAR: &str = "mitts-link";
const LAUNCHER: &str = r#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = --version ]; then
    exec "${0%/*}/mitts-link-bin" --version
fi
exec "${0%/*}/mitts-link-bin" --macho-arm64 "$@"
"#;

#[derive(Debug)]
pub struct NativeLinker {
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
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            bail!("--linker=mitts requires a native Apple Silicon macOS build");
        }
        let source = find_sidecar()?;
        let directory = private_directory()?;
        let binary = directory.0.join("mitts-link-bin");
        let launcher = directory.0.join(SIDECAR);
        // The file that rustc will actually run is the one hashed into the keys.
        std::fs::copy(&source, &binary)
            .with_context(|| format!("cannot stage Mitts Link from {}", source.display()))?;
        std::fs::write(&launcher, LAUNCHER)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700))?;
        }
        let key = format!("macho-arm64-v1:{}", Sha256::digest_file(&binary)?);
        Ok(Self { key, directory })
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    pub(super) fn apply(&self, cmd: &mut Command) {
        if !super::link_timing::wrap(cmd, Some(DRIVER)) {
            cmd.arg("-C").arg(format!("linker={DRIVER}"));
        }
        let mut arg = OsString::from("-Clink-arg=-fuse-ld=");
        arg.push(self.directory.0.join(SIDECAR));
        cmd.arg(arg);
    }
}

fn find_sidecar() -> Result<PathBuf> {
    let executable = crate::core::process::own_executable()?;
    let adjacent = executable.with_file_name(SIDECAR);
    if is_executable(&adjacent) {
        return Ok(adjacent);
    }
    if let Some(path) = std::env::var_os("PATH") {
        if let Some(found) = std::env::split_paths(&path)
            .map(|entry| entry.join(SIDECAR))
            .find(|path| is_executable(path))
        {
            return Ok(found);
        }
    }
    bail!("--linker=mitts requires an executable mitts-link beside Mitts or on PATH")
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
        && matches!(
            unit.kind.as_str(),
            "bin" | "test" | "custom-test" | "example" | "bench"
        )
}

pub(super) fn validate_build(
    opt: &RustBuildOptions,
    toolchain: &ToolchainInfo,
    config_dir: &Path,
) -> Result<()> {
    if opt.native_linker.is_none() {
        return Ok(());
    }
    let target = super::key_flags::resolve_effective_target_triple(opt, toolchain);
    if target != TARGET || super::compiler_resolve::try_resolve_host_triple()? != TARGET {
        bail!("--linker=mitts supports only native {TARGET} executables (target: {target})");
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
        let reads_response_file = flag.starts_with('@')
            || option
                .strip_prefix("link-arg=")
                .is_some_and(is_link_response)
            || option
                .strip_prefix("link-args=")
                .is_some_and(|args| args.split_whitespace().any(is_link_response));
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
    use super::check_conflicts;

    #[test]
    fn link_arg_is_one_argument_even_with_spaces() {
        let direct = ["link-arg=/tmp/SDK @local/libfoo.a".to_owned()];
        assert!(check_conflicts(None, &direct, &[]).is_ok());
        let split = ["link-args=archive.a @flags".to_owned()];
        assert!(check_conflicts(None, &split, &[]).is_err());
    }
}
