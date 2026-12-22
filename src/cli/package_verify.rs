/*
 * Mitts Build — building the package that was just archived
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::package::PackageArgs;
use super::package_siblings::Siblings;
use crate::adapter::rust::cargo_config;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// `--config` arguments that give a build outside the project the project's own Cargo
/// configs: Cargo verifies under `target/package/`, where they still apply. The global ones
/// are found from anywhere, so they are left out.
fn project_config_args(project: &Path, elsewhere: &Path) -> Vec<String> {
    let start = cargo_config::resolve_config_start_dir_with_opt(project, None);
    let global = cargo_config::discover_cargo_config_files(elsewhere);
    cargo_config::discover_cargo_config_files(&start)
        .into_iter()
        .filter(|path| {
            !global.contains(path) && !crate::adapter::rust::cargo_config_cli::is_inline_file(path)
        })
        .flat_map(|path| {
            let path = std::path::absolute(&path).unwrap_or(path);
            ["--config".to_string(), path.to_string_lossy().into_owned()]
        })
        .collect()
}

/// Unpacks `archive` and builds it, as whoever downloads it will.
pub fn verify_archive(
    archive: &[u8],
    metadata: &serde_json::Value,
    project: &Path,
    siblings: &Siblings,
    args: &PackageArgs,
) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = make_directories_writable(&self.0);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let temp = std::env::temp_dir().join(format!(
        "mitts-package-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&temp)?;
    let _cleanup = Cleanup(temp.clone());
    let name = metadata["name"].as_str().context("invalid package name")?;
    let version = metadata["vers"]
        .as_str()
        .context("invalid package version")?;
    let mut input = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    input.unpack(&temp)?;
    let root = temp.join(format!("{name}-{version}"));
    if !root.join("Cargo.lock").is_file() {
        anyhow::bail!("package verification currently requires Cargo.lock");
    }
    reject_symlinks(&root)?;
    siblings.link_into(&root, metadata)?;
    let before = crate::core::hash::Sha256::digest_path_recursive(&root)?;
    let mut command = std::process::Command::new(crate::core::process::own_executable()?);
    command
        .env_remove("CARGO_REGISTRY_TOKEN")
        .arg("build")
        .args(project_config_args(project, &temp))
        .args(crate::adapter::rust::cargo_config_cli::child_args())
        .arg("--locked")
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(temp.join("target"))
        .arg("--cache-dir")
        .arg(args.cache_dir.clone().unwrap_or_else(|| temp.join("cache")));
    if args.offline || args.frozen {
        command.arg("--offline");
    }
    if !args.features.is_empty() {
        command.args(["--features", &args.features.join(",")]);
    }
    for (flag, on) in [
        ("--all-features", args.all_features),
        ("--no-default-features", args.no_default_features),
        ("--keep-going", args.keep_going),
        ("--quiet", args.quiet),
    ] {
        if on {
            command.arg(flag);
        }
    }
    if let Some(target) = &args.target {
        command.args(["--target", target]);
    }
    if let Some(jobs) = args.jobs {
        command.args(["--jobs", &jobs.to_string()]);
    }
    let status = command.status()?;
    if !status.success() {
        anyhow::bail!("building the extracted package failed");
    }
    reject_symlinks(&root)?;
    if crate::core::hash::Sha256::digest_path_recursive(&root)? != before {
        anyhow::bail!("building the extracted package modified its source files");
    }
    Ok(())
}

pub(super) fn reject_symlinks(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        anyhow::bail!("package verification found a symbolic link");
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            reject_symlinks(&entry?.path())?;
        }
    }
    Ok(())
}

fn make_directories_writable(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_dir() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o700))?;
    }
    for entry in std::fs::read_dir(path)? {
        make_directories_writable(&entry?.path())?;
    }
    Ok(())
}
