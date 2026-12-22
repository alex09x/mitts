/*
 * Mitts Build — the C toolchain a build script compiles with
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Build scripts compile C with the system's compiler and headers, which nothing else in
//! their key describes. A cache used from two Linux releases (CI images, a distribution
//! upgrade) would hand objects built against one glibc to the other (#378). On Linux the
//! key therefore holds the version lines of the C and C++ compilers a script would find,
//! as the `cc` crate looks for them, and the version of glibc.

use super::toolchain_probes::{file_identity, load_or_probe};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// `(variable, native default, suffix of a cross compiler)`.
const LANGUAGES: [(&str, &str, &str); 2] = [("CC", "cc", "gcc"), ("CXX", "c++", "g++")];

/// The key input for a script that builds for `target` on `host`. `None` where the compiler
/// is not part of the key: only Linux releases are known to differ under one target name.
pub fn identity(host: &str, target: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let mut parts: Vec<String> = LANGUAGES
        .iter()
        .map(|language| {
            let program = compiler(language, host, target, env, &|name| find(name).is_some());
            let version = version_line(&program).unwrap_or_else(|| "none".into());
            format!("{}={version}", language.0)
        })
        .collect();
    parts.push(format!("libc={}", glibc_version().unwrap_or_default()));
    Some(parts.join(";"))
}

/// The compiler the `cc` crate runs: from its variables, else the native default, else
/// `<target>-gcc` when cross-compiling and there is one.
fn compiler(
    (variable, native, cross): &(&str, &str, &str),
    host: &str,
    target: &str,
    env: &dyn Fn(&str) -> Option<String>,
    exists: &dyn Fn(&str) -> bool,
) -> String {
    let kind = if host == target { "HOST" } else { "TARGET" };
    let named = [
        format!("{variable}_{target}"),
        format!("{variable}_{}", target.replace('-', "_")),
        format!("{kind}_{variable}"),
        variable.to_string(),
    ];
    let set = named.iter().find_map(|name| {
        let value = env(name)?;
        // `ccache gcc -m64`: the compiler is what the launcher runs.
        let mut words = value.split_whitespace();
        let first = words.next()?;
        let compiler = if is_launcher(first) {
            words.next().unwrap_or(first)
        } else {
            first
        };
        Some(compiler.to_string())
    });
    if let Some(program) = set {
        return program;
    }
    if host != target {
        let prefixed = format!("{}-{cross}", target.replace("-unknown-", "-"));
        if exists(&prefixed) {
            return prefixed;
        }
    }
    native.to_string()
}

fn is_launcher(program: &str) -> bool {
    let name = Path::new(program).file_stem().and_then(|n| n.to_str());
    matches!(
        name,
        Some("ccache" | "sccache" | "distcc" | "icecc" | "cachepot" | "buildcache")
    )
}

fn find(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program)).filter(|path| path.is_file());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

/// The first line of `<program> --version`, which names the distribution's own build of the
/// compiler too: `cc (Ubuntu 13.3.0-6ubuntu2~24.04.2) 13.3.0`.
fn version_line(program: &str) -> Option<String> {
    static KNOWN: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Default::default);
    let mut known = known.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(line) = known.get(program) {
        return line.clone();
    }
    let line = find(program).and_then(|path| {
        // `/usr/lib/ccache/cc` is ccache itself: its file does not change with the compiler.
        let real = path.canonicalize().unwrap_or_else(|_| path.clone());
        let cacheable = !real.to_str().is_none_or(is_launcher);
        load_or_probe("cc-version", &file_identity(&path), cacheable, || {
            let out = std::process::Command::new(&path)
                .arg("--version")
                .env("LC_ALL", "C")
                .output()
                .map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&out.stdout);
            match text.lines().map(str::trim).find(|line| !line.is_empty()) {
                Some(line) if out.status.success() => Ok(line.to_string()),
                _ => Err(format!("{} has no version", path.display())),
            }
        })
        .ok()
    });
    known.insert(program.to_string(), line.clone());
    line
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_version() -> Option<String> {
    // SAFETY: returns a pointer to a static, NUL-terminated string.
    let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
    version.to_str().ok().map(String::from)
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn glibc_version() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const X86: &str = "x86_64-unknown-linux-gnu";
    const ARM: &str = "aarch64-unknown-linux-gnu";

    fn pick(target: &str, vars: &[(&str, &str)], installed: &[&str]) -> String {
        let env = |name: &str| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        };
        compiler(&LANGUAGES[0], X86, target, &env, &|p| {
            installed.contains(&p)
        })
    }

    #[test]
    fn the_compiler_is_found_as_the_cc_crate_finds_it() {
        assert_eq!(pick(X86, &[], &[]), "cc");
        assert_eq!(pick(X86, &[("CC", "clang")], &[]), "clang");
        let vars = [
            ("CC", "clang"),
            ("CC_x86_64_unknown_linux_gnu", "ccache gcc-12 -m64"),
        ];
        assert_eq!(pick(X86, &vars, &[]), "gcc-12");
        assert_eq!(pick(X86, &[("TARGET_CC", "x")], &[]), "cc");
        assert_eq!(pick(ARM, &[("TARGET_CC", "x")], &[]), "x");
        assert_eq!(pick(ARM, &[], &[]), "cc");
        assert_eq!(
            pick(ARM, &[], &["aarch64-linux-gnu-gcc"]),
            "aarch64-linux-gnu-gcc"
        );
    }

    #[test]
    fn only_linux_has_an_identity() {
        let found = identity(X86, X86, &|_| Some("/no/such/compiler".into()));
        assert_eq!(found.is_some(), cfg!(target_os = "linux"));
        if let Some(text) = found {
            assert!(text.starts_with("CC=none;CXX=none;libc="), "{text}");
        }
    }
}
