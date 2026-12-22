// Mitts Build — capture GCC's successful and unsuccessful file lookups.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::collections::BTreeMap;
#[cfg(any(target_os = "linux", test))]
use std::io::{BufRead, Read};
use std::process::{Command, Output};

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
#[cfg(target_os = "linux")]
pub(super) fn run(cmd: &Command) -> Option<(Output, Option<Observations>)> {
    use std::os::fd::AsRawFd;
    let tracer = std::path::Path::new("/usr/bin/strace");
    if !enabled() || !tracer.is_file() {
        return None;
    }
    let dir = cmd.get_current_dir()?;
    let (reader, writer) = std::io::pipe().ok()?;
    let path = format!("/proc/{}/fd/{}", std::process::id(), writer.as_raw_fd());
    // Drain all three streams independently. Keep the write end alive until
    // strace has finished opening it, including when spawning fails.
    let task = std::thread::Builder::new()
        .spawn(move || drain(reader))
        .ok()?;
    let output = Command::new(tracer)
        .args(["-f", "-q", "--seccomp-bpf", "-s", "8192", "-e", "signal=none",
               "-e", "trace=open,openat,openat2,access,faccessat,faccessat2,newfstatat,stat,statx,chdir,fchdir",
               "-o"])
        .arg(&path)
        .arg(cmd.get_program())
        .args(cmd.get_args())
        .current_dir(dir)
        .output();
    drop(writer);
    let observed = task.join().ok().flatten();
    let output = output.ok()?;
    if !output.status.success() || !output.stderr.starts_with(b"mitts_probe:") {
        return None;
    }
    Some((output, observed))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(_: &Command) -> Option<(Output, Option<Observations>)> {
    None
}

pub(super) fn enabled() -> bool {
    std::env::var_os("MITTS_CMAKE_TRACE").is_none_or(|s| s != "off")
}

#[cfg(any(target_os = "linux", test))]
fn drain(stream: impl Read) -> Option<Observations> {
    let mut reader = std::io::BufReader::new(stream);
    let result = parse(&mut reader);
    // A rejected trace must not cause SIGPIPE or a blocked child.
    std::io::copy(&mut reader, &mut std::io::sink()).ok()?;
    result
}

#[cfg(any(target_os = "linux", test))]
fn observe(files: &mut Observations, name: String, access: Access) -> Option<()> {
    files
        .insert(name, access)
        .is_none_or(|old| old == access)
        .then_some(())
}

// Reject unknown syscall shapes, relative paths, truncation, escaping,
// interrupted traces and incomplete child processes instead of guessing.
#[cfg(any(target_os = "linux", test))]
fn parse(mut reader: impl BufRead) -> Option<Observations> {
    let mut files = Observations::new();
    let mut completed = 0;
    let mut depfile = false;
    let mut opened: Option<(u32, u32, String)> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.by_ref().take(32768).read_line(&mut line).ok()? == 0 {
            break;
        }
        let line = line.strip_suffix('\n')?;
        let (pid, rest) = line.split_once(' ')?;
        let pid = pid.parse::<u32>().ok()?;
        let call = rest.trim_start();
        // glibc opens LC_MESSAGES with O_RDONLY even when it is a directory.
        // Trust only an immediately following stat of that process's descriptor.
        if let Some((owner, fd, name)) = opened.take() {
            let directory = owner == pid
                && call.ends_with(", AT_EMPTY_PATH) = 0")
                && call.strip_prefix("newfstatat(").is_some_and(|args| {
                    args.split_once(", \"\", {st_mode=S_IFDIR")
                        .is_some_and(|(n, _)| n.parse() == Ok(fd))
                });
            let access = if directory {
                Access::Directory
            } else {
                Access::File
            };
            observe(&mut files, name, access)?;
        }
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
        // With -g, GCC stats its working directory to name it in a line
        // marker. That is the build directory, which the key already covers.
        if call.starts_with("newfstatat(AT_FDCWD, \".\", {st_mode=S_IFDIR")
            && call.ends_with(" = 0")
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
            let value = result.parse::<u32>().ok()?;
            if flags.contains("S_IFDIR") || name.ends_with('/') {
                Access::Directory
            } else if flags.starts_with("O_RDONLY") && before.starts_with("open") {
                opened = Some((pid, value, name.to_owned()));
                continue;
            // 64-bit ARM and RISC-V have no `access`: libc calls `faccessat` there.
            } else if flags.contains("S_IFREG")
                || before == "access("
                || before.starts_with("faccessat")
            {
                Access::File
            } else {
                return None;
            }
        };
        observe(&mut files, name.to_owned(), access)?;
    }
    if opened.is_some() {
        return None;
    }
    (completed == 2 && depfile).then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(log: &str) -> Option<Observations> {
        drain(log.as_bytes())
    }

    #[test]
    fn invalid_trace_is_drained_even_after_early_rejection() {
        let log = format!("invalid\n{}", "a".repeat(200_000));
        let mut input = log.as_bytes();
        assert!(drain(&mut input).is_none());
        assert!(input.is_empty());
    }

    #[test]
    fn incomplete_or_unmodeled_access_cannot_create_a_proof() {
        let log =
            "5 openat(AT_FDCWD, \"/test.h\", O_RDONLY) = -1 ENOENT (No such file or directory)\n\
                   5 openat(AT_FDCWD, \"/dev/stderr\", O_WRONLY) = 3\n\
                   5 +++ exited with 0 +++\n4 +++ exited with 0 +++\n";
        assert_eq!(parse(log).unwrap()["/test.h"], Access::Missing);
        for bad in [
            log.trim_end().to_owned(),
            log.replace("/test.h", &format!("/{}", "a".repeat(40000))),
            log.replace("ENOENT", "EACCES"),
            log.replace("/test.h", "../a"),
            log.replace("AT_FDCWD", "3"),
            log.replace("4 +++ exited with 0 +++\n", ""),
        ] {
            assert!(parse(&bad).is_none());
        }
    }

    #[test]
    fn readonly_directory_needs_a_matching_descriptor_stat() {
        let log = "5 openat(AT_FDCWD, \"/locale/LC_MESSAGES\", O_RDONLY|O_CLOEXEC) = 3\n\
                   5 newfstatat(3, \"\", {st_mode=S_IFDIR|0755, ...}, AT_EMPTY_PATH) = 0\n\
                   5 openat(AT_FDCWD, \"/locale/LC_MESSAGES/SYS_LC_MESSAGES\", O_RDONLY) = 3\n\
                   5 newfstatat(3, \"\", {st_mode=S_IFREG|0644, ...}, AT_EMPTY_PATH) = 0\n\
                   5 openat(AT_FDCWD, \"/dev/stderr\", O_WRONLY) = 4\n\
                   5 +++ exited with 0 +++\n4 +++ exited with 0 +++\n";
        let path = "/locale/LC_MESSAGES";
        let files = parse(log).unwrap();
        assert_eq!(files[path], Access::Directory);
        assert_eq!(files["/locale/LC_MESSAGES/SYS_LC_MESSAGES"], Access::File);
        for other in ["4 newfstatat(3", "5 newfstatat(4"] {
            let wrong = log.replace("5 newfstatat(3", other);
            assert_eq!(parse(&wrong).unwrap()[path], Access::File);
        }
    }

    // From GCC 13 on 64-bit ARM (#369).
    #[test]
    fn faccessat_is_read_like_access() {
        let log = "5 faccessat(AT_FDCWD, \"/usr/bin/g++\", X_OK) = 0\n\
                   5 faccessat(AT_FDCWD, \"/etc/ld.so.preload\", R_OK) = -1 ENOENT (No such file or directory)\n\
                   5 faccessat2(AT_FDCWD, \"/usr/lib/gcc/13/\", F_OK, AT_EACCESS) = 0\n\
                   5 openat(AT_FDCWD, \"/dev/stderr\", O_WRONLY) = 3\n\
                   5 +++ exited with 0 +++\n4 +++ exited with 0 +++\n";
        let files = parse(log).unwrap();
        assert_eq!(files["/usr/bin/g++"], Access::File);
        assert_eq!(files["/etc/ld.so.preload"], Access::Missing);
        assert_eq!(files["/usr/lib/gcc/13/"], Access::Directory);
        assert!(parse(&log.replace("X_OK) = 0", "X_OK) = -1 EACCES (x)")).is_none());
    }

    #[test]
    fn debug_info_working_directory_stat_is_not_a_lookup() {
        let log =
            "5 newfstatat(AT_FDCWD, \".\", {st_mode=S_IFDIR|0755, st_size=4096, ...}, 0) = 0\n\
                   5 openat(AT_FDCWD, \"/dev/stderr\", O_WRONLY) = 3\n\
                   5 +++ exited with 0 +++\n4 +++ exited with 0 +++\n";
        assert!(parse(log).unwrap().is_empty());
        // Any other relative lookup still rejects the trace.
        assert!(parse(&log.replace("\".\"", "\"include\"")).is_none());
        assert!(parse(&log.replace(" = 0\n5 open", " = -1 ENOENT (x)\n5 open")).is_none());
    }
}
