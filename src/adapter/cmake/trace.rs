// Mitts Build — capture GCC's successful and unsuccessful file lookups.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum Access {
    Missing,
    Directory,
    File,
}

pub(super) type Observations = BTreeMap<String, Access>;

// Only trace the preprocessor we start. A missing or blocked strace must
// not be required to compile or to use the normal portable cache.
pub(super) fn run(cmd: &Command) -> Option<(Output, Option<Observations>)> {
    let tracer = Path::new("/usr/bin/strace");
    if !enabled() || !cfg!(target_os = "linux") || !tracer.is_file() {
        return None;
    }
    let scratch = Scratch::create()?;
    let path = scratch.0.join("lookups");
    let output = Command::new(tracer)
        .args(["-f", "-q", "--seccomp-bpf", "-s", "8192", "-e", "signal=none",
               "-e", "trace=open,openat,openat2,access,faccessat,faccessat2,newfstatat,stat,statx,chdir,fchdir",
               "-o"])
        .arg(&path)
        .arg(cmd.get_program())
        .args(cmd.get_args())
        .current_dir(cmd.get_current_dir()?)
        .output().ok()?;
    if !output.status.success() || !output.stderr.starts_with(b"mitts_probe:") {
        return None;
    }
    let observed = std::fs::read_to_string(path).ok().and_then(|s| parse(&s));
    Some((output, observed))
}

pub(super) fn enabled() -> bool {
    std::env::var_os("MITTS_CMAKE_TRACE").is_none_or(|s| s != "off")
}

struct Scratch(PathBuf);

impl Scratch {
    fn create() -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "mitts-pp-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().canonicalize().ok()?.join(name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&dir).ok()?;
        Some(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("lookups"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

// Reject unknown syscall shapes, relative paths, truncation, escaping,
// interrupted traces and incomplete child processes instead of guessing.
fn parse(text: &str) -> Option<Observations> {
    let mut files = Observations::new();
    let mut completed = 0;
    let mut depfile = false;
    for line in text.lines() {
        let (pid, rest) = line.split_once(' ')?;
        pid.parse::<u32>().ok()?;
        let call = rest.trim_start();
        if call == "+++ exited with 0 +++" {
            completed += 1;
            continue;
        }
        if call.starts_with("newfstatat(")
            && call.contains(", \"\", {")
            && call.contains("AT_EMPTY_PATH)")
        {
            continue;
        }
        let (before, args) = call.split_once('"')?;
        if !matches!(
            before,
            "openat(AT_FDCWD, "
                | "open("
                | "access("
                | "newfstatat(AT_FDCWD, "
                | "stat("
                | "faccessat2(AT_FDCWD, "
                | "faccessat(AT_FDCWD, "
        ) {
            return None;
        }
        let (name, tail) = args.split_once("\", ")?;
        if !name.starts_with('/') || name.contains(['\\', '"']) {
            return None;
        }
        let (flags, result) = tail.rsplit_once(" = ")?;
        let flags = flags.trim_end().strip_suffix(')')?;
        if name == "/dev/stderr" && flags.starts_with("O_WRONLY") {
            depfile = true;
            continue;
        }
        let access = if result.starts_with("-1 ENOENT ") {
            Access::Missing
        } else {
            result.parse::<u32>().ok()?;
            if flags.contains("S_IFDIR") || name.ends_with('/') {
                Access::Directory
            } else if flags.contains("S_IFREG")
                || flags.starts_with("O_RDONLY")
                || before == "access("
            {
                Access::File
            } else {
                return None;
            }
        };
        if files
            .insert(name.to_owned(), access)
            .is_some_and(|old| old != access)
        {
            return None;
        }
    }
    (completed == 2 && depfile).then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_or_unmodeled_access_cannot_create_a_proof() {
        let log =
            "5 openat(AT_FDCWD, \"/test.h\", O_RDONLY) = -1 ENOENT (No such file or directory)\n\
                   5 openat(AT_FDCWD, \"/dev/stderr\", O_WRONLY) = 3\n\
                   5 +++ exited with 0 +++\n4 +++ exited with 0 +++\n";
        assert_eq!(parse(log).unwrap()["/test.h"], Access::Missing);
        for bad in [
            log.replace("ENOENT", "EACCES"),
            log.replace("/test.h", "../a"),
            log.replace("AT_FDCWD", "3"),
            log.replace("4 +++ exited with 0 +++\n", ""),
        ] {
            assert!(parse(&bad).is_none());
        }
    }
}
