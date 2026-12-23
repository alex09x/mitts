/*
 * Mitts Build — Mitts started under the name `cargo` (issue #336)
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `mitts shim` puts a `cargo` (`cargo.exe`) that is Mitts into a directory of its own;
//! with that directory ahead of the real Cargo on `PATH`, scripts and tools that run
//! `cargo build` get `mitts build` without changes.
//!
//! Started as `cargo`, Mitts runs the command itself, except the version queries
//! (`cargo --version`, `-V`, `-vV`, `cargo version`) that tools read to learn the toolchain:
//! those go to the real Cargo, the first `cargo` on `PATH` that is not this executable, so
//! the shim never starts itself again. `MITTS_CARGO_SHIM=off` hands every command to the
//! real Cargo.

use anyhow::{bail, Context, Result};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Environment variable that turns the shim off (`off`, `0`, `false`): all to real Cargo.
pub const SHIM_VAR: &str = "MITTS_CARGO_SHIM";

/// Said by a shim without a Cargo behind it. Every Mitts since 0.5.33 has this text in it, and so
/// has the next one: [`is_windows_mitts`] knows an old shim by it.
const NO_OTHER_CARGO: &str = "Mitts is running as `cargo` and found no other `cargo` on PATH";

/// Whether `argv0` names `cargo` (`cargo`, `/x/cargo`, `cargo.exe`, `CARGO.EXE`).
pub fn named_cargo(argv0: &OsStr) -> bool {
    let Some(stem) = Path::new(argv0).file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    if cfg!(windows) {
        stem.eq_ignore_ascii_case("cargo")
    } else {
        stem == "cargo"
    }
}

/// Whether the command (`args` after the program name) goes to the real Cargo.
pub fn for_real_cargo(args: &[OsString], shim_setting: Option<&str>) -> bool {
    if matches!(
        shim_setting
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("off" | "0" | "false" | "no")
    ) {
        return true;
    }
    // A `+toolchain` first argument does not change what is asked.
    let mut rest = args.iter().filter_map(|a| a.to_str());
    let mut first = rest.next();
    if first.is_some_and(|a| a.starts_with('+')) {
        first = rest.next();
    }
    matches!(first, Some("--version" | "-V" | "-vV" | "-Vv" | "version"))
}

/// The first `cargo` on `path` (a `PATH` value) that is not the file `own`.
pub fn real_cargo(path: &OsStr, own: &Path) -> Option<PathBuf> {
    let file = format!("cargo{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(&file))
        .filter(|candidate| candidate.is_file())
        .find(|candidate| !is_self(candidate, own))
}

fn is_self(candidate: &Path, own: &Path) -> bool {
    crate::core::file_id::same_file(candidate, own)
        || matches!(
            (candidate.canonicalize(), own.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Whether `shim` is Mitts: this one or another version. On Windows the shim is a hard link or a
/// copy, so after an upgrade it is still the old executable, and only what is in it tells it from
/// a Cargo.
fn is_mitts(shim: &Path, exe: &Path) -> bool {
    let is_old = || std::fs::read(shim).is_ok_and(|program| is_windows_mitts(&program));
    is_self(shim, exe) || (cfg!(windows) && is_old())
}

/// Whether `program` is an executable of Windows that says what only Mitts says. The name of
/// [`SHIM_VAR`] would not do: somebody's own `cargo.exe` may set it.
fn is_windows_mitts(program: &[u8]) -> bool {
    program.starts_with(b"MZ") && memchr::memmem::find(program, NO_OTHER_CARGO.as_bytes()).is_some()
}

/// Started as `cargo` with a command for the real Cargo: runs it and returns its exit
/// code. `None` when Mitts handles the command itself.
pub fn run_if_for_real_cargo(argv: &[OsString]) -> Option<i32> {
    let argv0 = argv.first()?;
    if !named_cargo(argv0) {
        return None;
    }
    let setting = std::env::var(SHIM_VAR).ok();
    if !for_real_cargo(&argv[1..], setting.as_deref()) {
        return None;
    }
    let own = std::env::current_exe().ok()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(cargo) = real_cargo(&path, &own) else {
        eprintln!(
            "error: {NO_OTHER_CARGO} for `{}`",
            argv[1..]
                .iter()
                .map(|a| a.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ")
        );
        return Some(101);
    };
    Some(
        match std::process::Command::new(&cargo).args(&argv[1..]).status() {
            Ok(status) => status.code().unwrap_or(101),
            Err(error) => {
                eprintln!("error: failed to run `{}`: {error}", cargo.display());
                101
            }
        },
    )
}

#[derive(clap::Args, Debug)]
pub struct ShimArgs {
    /// Directory for the shim (default: $CARGO_HOME/mitts-shim, else ~/.cargo/mitts-shim)
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,

    /// Remove the shim instead
    #[arg(long)]
    pub remove: bool,
}

/// `mitts shim [--dir DIR] [--remove]`.
pub fn handle_shim(args: &ShimArgs) -> i32 {
    let result = (|| -> Result<()> {
        let dir = match &args.dir {
            Some(dir) => dir.clone(),
            None => default_dir()?,
        };
        let exe = crate::core::process::own_executable()?;
        if args.remove {
            if remove(&dir, &exe)? {
                eprintln!("{:>12} {}", "Removed", dir.join("cargo").display());
            }
            return Ok(());
        }
        let shim = install(&dir, &exe)?;
        eprintln!("{:>12} {} -> Mitts", "Installed", shim.display());
        eprintln!(
            "        note: put {} first on PATH; `cargo --version` still answers from the real \
             Cargo, and MITTS_CARGO_SHIM=off sends every command there",
            dir.display()
        );
        if cfg!(windows) {
            eprintln!("        note: run `mitts shim` again after upgrading Mitts");
        }
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error:#}");
            101
        }
    }
}

/// The shim's default directory: `$CARGO_HOME/mitts-shim` (`~/.cargo/mitts-shim`).
pub fn default_dir() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("CARGO_HOME").filter(|h| !h.is_empty()) {
        return Ok(PathBuf::from(home).join("mitts-shim"));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|h| !h.is_empty())
        .context("no home directory to put the cargo shim in; pass --dir")?;
    Ok(PathBuf::from(home).join(".cargo").join("mitts-shim"))
}

/// Creates `dir/cargo` as Mitts: a symbolic link to `exe` on unix, so an upgraded Mitts
/// is used at once; on Windows a hard link, or a copy across volumes (run `mitts shim`
/// again after upgrading, which replaces the one of the old version).
pub fn install(dir: &Path, exe: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let shim = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    if let Ok(meta) = std::fs::symlink_metadata(&shim) {
        if !meta.file_type().is_symlink() && !is_mitts(&shim, exe) {
            bail!(
                "{} exists and is not Mitts; remove it or choose another --dir",
                shim.display()
            );
        }
        std::fs::remove_file(&shim).with_context(|| format!("replacing {}", shim.display()))?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(exe, &shim)
        .with_context(|| format!("linking {}", shim.display()))?;
    #[cfg(not(unix))]
    if std::fs::hard_link(exe, &shim).is_err() {
        std::fs::copy(exe, &shim).with_context(|| format!("copying to {}", shim.display()))?;
    }
    Ok(shim)
}

/// Removes the shim from `dir` when it is Mitts.
pub fn remove(dir: &Path, exe: &Path) -> Result<bool> {
    let shim = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    let Ok(meta) = std::fs::symlink_metadata(&shim) else {
        return Ok(false);
    };
    if !meta.file_type().is_symlink() && !is_mitts(&shim, exe) {
        bail!("{} is not Mitts; left in place", shim.display());
    }
    std::fs::remove_file(&shim).with_context(|| format!("removing {}", shim.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_the_program_name_cargo_is_the_shim() {
        assert!(named_cargo(OsStr::new("cargo")));
        assert!(named_cargo(OsStr::new("/home/u/.cargo/mitts-shim/cargo")));
        assert!(!named_cargo(OsStr::new("mitts")));
        assert!(!named_cargo(OsStr::new("cargo-clippy")));
        #[cfg(windows)]
        assert!(named_cargo(OsStr::new(r"C:\shim\CARGO.EXE")));
    }

    #[test]
    fn version_queries_and_the_off_switch_go_to_real_cargo() {
        assert!(for_real_cargo(&args(&["--version"]), None));
        assert!(for_real_cargo(&args(&["+nightly", "-vV"]), None));
        assert!(for_real_cargo(&args(&["version"]), None));
        assert!(!for_real_cargo(&args(&["build", "--release"]), None));
        assert!(!for_real_cargo(&args(&["build"]), Some("on")));
        assert!(for_real_cargo(&args(&["build"]), Some("off")));
    }

    #[test]
    fn a_mitts_of_another_version_is_told_from_a_cargo() {
        let old =
            "MZ old error: Mitts is running as `cargo` and found no other `cargo` on PATH for `";
        assert!(is_windows_mitts(old.as_bytes()));
        for other in [
            "MZ rustup",
            "MZ a launcher that sets MITTS_CARGO_SHIM=off",
            &old[3..],
        ] {
            assert!(!is_windows_mitts(other.as_bytes()), "{other}");
        }

        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("mitts-new");
        std::fs::write(&exe, "MZ new").unwrap();
        let shims = dir.path().join("shims");
        std::fs::create_dir(&shims).unwrap();
        let shim = shims.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
        for (text, is_ours) in [(old, cfg!(windows)), ("MZ a real Cargo", false)] {
            for change in [
                |dir: &Path, exe: &Path| remove(dir, exe).is_ok(),
                |dir: &Path, exe: &Path| install(dir, exe).is_ok(),
            ] {
                let _ = std::fs::remove_file(&shim);
                std::fs::write(&shim, text).unwrap();
                assert_eq!(change(&shims, &exe), is_ours, "{text}");
            }
        }
    }
}
