// Mitts Build — pass long direct rustc invocations through an argument file.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Response(PathBuf);

impl Drop for Response {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Leave headroom below CreateProcessW's command line limit. Quoting paths
// with spaces and escaping embedded quotes can expand the command further.
const THRESHOLD: usize = 28_000;

pub(super) fn shorten(cmd: &mut Command, out_dir: &Path) -> io::Result<Option<Response>> {
    // Rustc wrappers receive the compiler path first and inspect its arguments.
    // Keep that contract, as well as flags that cannot fit the one-line format.
    if cmd.get_args().next().and_then(|v| v.to_str()) != Some("--crate-name")
        || cmd.get_args().map(|a| a.len() + 3).sum::<usize>() < THRESHOLD
    {
        return Ok(None);
    }
    let mut text = String::new();
    for arg in cmd.get_args() {
        let Some(arg) = arg.to_str() else {
            return Ok(None);
        };
        if arg.contains(['\n', '\r']) || arg.starts_with('@') {
            return Ok(None);
        }
        text.push_str(arg);
        text.push('\n');
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path =
        std::path::absolute(out_dir)?.join(format!(".rustc-{}-{id}.args", std::process::id()));
    let Some(name) = path.to_str() else {
        return Ok(None);
    };
    let mut file = fs::File::create_new(&path)?;
    let guard = Response(path.clone());
    file.write_all(text.as_bytes())?;
    drop(file);

    let mut short = Command::new(cmd.get_program());
    short.arg(format!("@{name}"));
    if let Some(cwd) = cmd.get_current_dir() {
        short.current_dir(cwd);
    }
    for (key, value) in cmd.get_envs() {
        match value {
            Some(value) => short.env(key, value),
            None => short.env_remove(key),
        };
    }
    *cmd = short;
    Ok(Some(guard))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rustc_reads_long_search_paths_and_quoted_arguments_in_order() {
        let dir = tempfile::Builder::new()
            .prefix("args with spaces")
            .tempdir()
            .unwrap();
        let mut cmd = Command::new("rustc");
        cmd.args([
            "--crate-name",
            "long_args",
            "--print",
            "cfg",
            "--cfg",
            r#"project="a b""#,
        ]);
        for n in 0..350 {
            cmd.arg("-L")
                .arg(format!("dependency=dir with spaces/{n}/{}", "a".repeat(90)));
        }
        cmd.current_dir(dir.path())
            .env("MITTS_TEST_VALUE", "ok")
            .env_remove("RUSTFLAGS");
        let expected = cmd.get_args().map(|s| s.to_owned()).collect::<Vec<_>>();
        let guard = shorten(&mut cmd, dir.path()).unwrap().unwrap();
        let path = guard.0.clone();
        assert_eq!(cmd.get_args().count(), 1);
        assert_eq!(cmd.get_current_dir(), Some(dir.path()));
        assert!(cmd.get_envs().any(|(k, v)| k == "RUSTFLAGS" && v.is_none()));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "MITTS_TEST_VALUE" && v.is_some_and(|s| s == "ok")));
        let contents = fs::read_to_string(&path).unwrap();
        assert_eq!(
            contents
                .lines()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
            expected
        );
        let result = cmd.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains(r#"project="a b""#));
        drop(guard);
        assert!(!path.exists());
    }

    #[test]
    fn simple_commands_wrappers_and_multiline_args_stay_intact() {
        let temp = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("rustc");
        cmd.args(["--crate-name", "simple"]);
        assert!(shorten(&mut cmd, temp.path()).unwrap().is_none());
        cmd.arg("line\nbreak").arg("a".repeat(THRESHOLD));
        assert!(shorten(&mut cmd, temp.path()).unwrap().is_none());
        let mut wrapper = Command::new("wrapper");
        wrapper.arg("rustc").arg("a".repeat(THRESHOLD));
        assert!(shorten(&mut wrapper, temp.path()).unwrap().is_none());
    }
}
