/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Identity of the tools an action runs and of the files a C/C++ link takes from the
//! toolchain without naming them: the C runtime objects, libc, libstdc++, libgcc. Each is
//! computed once per process.

use super::hasher::Hasher;
use crate::core::hash::Sha256;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

/// Environment variables that change what a GCC- or Clang-compatible driver does.
pub const ENV_INPUTS: &[&str] = &[
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH",
    "LIBRARY_PATH",
    "GCC_EXEC_PREFIX",
    "COMPILER_PATH",
    "SOURCE_DATE_EPOCH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
];

/// Files a link may use implicitly, looked up with `-print-file-name`.
const RUNTIME_FILES: &[&str] = &[
    "crt1.o",
    "Scrt1.o",
    "crti.o",
    "crtn.o",
    "crtbegin.o",
    "crtbeginS.o",
    "crtend.o",
    "crtendS.o",
    "libc.so",
    "libc.so.6",
    "libc_nonshared.a",
    "libm.so",
    "libm.so.6",
    "libstdc++.so",
    "libstdc++.so.6",
    "libstdc++.a",
    "libc++.so",
    "libc++abi.so",
    "libgcc.a",
    "libgcc_eh.a",
    "libgcc_s.so",
    "libgcc_s.so.1",
    "ld-linux-x86-64.so.2",
    "ld-linux-aarch64.so.1",
];

fn memo() -> &'static Mutex<HashMap<String, Option<String>>> {
    static MEMO: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    MEMO.get_or_init(Mutex::default)
}

fn memoized(key: String, compute: impl FnOnce() -> Option<String>) -> Option<String> {
    if let Some(found) = memo().lock().ok().and_then(|m| m.get(&key).cloned()) {
        return found;
    }
    let value = compute();
    if let Ok(mut m) = memo().lock() {
        m.insert(key, value.clone());
    }
    value
}

/// Does the program look like a C or C++ compiler driver?
pub fn is_compiler_driver(program: &Path) -> bool {
    let name = program
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    ["cc", "c++", "gcc", "g++", "clang", "clang++"]
        .iter()
        .any(|base| {
            name == *base
                || name.ends_with(&format!("-{base}"))
                || name.starts_with(&format!("{base}-"))
        })
}

fn output_of(program: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The identity of a program the command runs: its content and, for a compiler driver,
/// its `--version` and the compiler proper it starts.
pub fn tool_identity(program: &Path, hasher: &Hasher) -> Option<String> {
    let key = format!("tool:{}", program.display());
    memoized(key, || {
        let resolved = std::fs::canonicalize(program).ok()?;
        let mut payload = format!("content {}\n", hasher.hash(&resolved)?);
        if is_compiler_driver(program) {
            payload.push_str(&format!(
                "version {}\n",
                output_of(program, &["--version"])?
            ));
            for proper in ["cc1", "cc1plus"] {
                let arg = format!("-print-prog-name={proper}");
                if let Some(path) = output_of(program, &[&arg]) {
                    let path = PathBuf::from(path);
                    if path.is_absolute() {
                        if let Some(hash) = hasher.hash(&path) {
                            payload.push_str(&format!("{proper} {hash}\n"));
                        }
                    }
                }
            }
        }
        Some(Sha256::digest(payload.as_bytes()))
    })
}

/// The runtime files a link with `driver` takes implicitly, by content.
pub fn runtime_identity(driver: &Path, hasher: &Hasher) -> Option<String> {
    let key = format!("runtime:{}", driver.display());
    memoized(key, || {
        let mut payload = String::new();
        // The linker the driver runs when the command does not choose one.
        for program in ["ld", "collect2"] {
            let arg = format!("-print-prog-name={program}");
            let Some(found) = output_of(driver, &[&arg]) else {
                continue;
            };
            let path = if found.contains('/') {
                PathBuf::from(found)
            } else {
                which(&found)?
            };
            if let Some(hash) = hasher.hash(&path) {
                payload.push_str(&format!("{program} {hash}\n"));
            }
        }
        for name in RUNTIME_FILES {
            let arg = format!("-print-file-name={name}");
            let Some(found) = output_of(driver, &[&arg]) else {
                continue;
            };
            let path = PathBuf::from(&found);
            if path.is_absolute() {
                if let Some(hash) = hasher.hash(&path) {
                    payload.push_str(&format!("{name} {hash}\n"));
                }
            }
        }
        Some(Sha256::digest(payload.as_bytes()))
    })
}

/// Where `-l<name>` resolves for `driver`: the `-L` directories first, then the driver's own
/// search path; the shared library before the static one, as the linker does by default.
pub fn resolve_library(driver: &Path, name: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let candidates = [format!("lib{name}.so"), format!("lib{name}.a")];
    for dir in search_dirs {
        for file in &candidates {
            let path = dir.join(file);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let key = format!("lib:{}:{name}", driver.display());
    memoized(key, || {
        for file in &candidates {
            let arg = format!("-print-file-name={file}");
            let found = PathBuf::from(output_of(driver, &[&arg])?);
            if found.is_absolute() && found.is_file() {
                return Some(found.to_string_lossy().to_string());
            }
        }
        None
    })
    .map(PathBuf::from)
}

/// A program name looked up in `PATH`.
pub fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
    })
}

/// The values of [`ENV_INPUTS`], for the key.
pub fn environment() -> String {
    ENV_INPUTS
        .iter()
        .map(|name| match std::env::var(name) {
            Ok(value) => format!("{name}={value}\n"),
            Err(_) => format!("{name} unset\n"),
        })
        .collect()
}
