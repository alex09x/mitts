/*
 * Mitts Link — Mach-O archives are read by member, not as a whole
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::{
    fs::OpenOptions,
    io::{Seek, SeekFrom, Write},
    process::Command,
};

use super::{ok, Temp};

/// An indexed archive with a 6 GiB sparse unused member links while the
/// linker's peak resident memory stays far below the archive size: only the
/// headers, the symbol index and the selected member are read.
#[test]
fn an_unused_archive_member_payload_is_never_read() {
    const UNUSED: u64 = 6 << 30;
    let temp = Temp::new();
    temp.compile(
        "main",
        "extern int helper(int); int main(void) { return helper(41) != 42; }",
    );
    temp.compile("helper", "int helper(int x) { return x + 1; }");
    ok(Command::new("ar")
        .current_dir(&temp.0)
        .args(["rcs", "libhelper.a", "helper.o"]));
    let lib = temp.0.join("libhelper.a");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lib)
        .unwrap();
    let end = file.seek(SeekFrom::End(0)).unwrap();
    assert!(end.is_multiple_of(2));
    let name = b"unused.o";
    let size = name.len() as u64 + UNUSED;
    let header = format!(
        "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
        format!("#1/{}", name.len()),
        0,
        0,
        0,
        644,
        size
    );
    assert_eq!(header.len(), 60);
    file.write_all(header.as_bytes()).unwrap();
    file.write_all(name).unwrap();
    file.set_len(end + 60 + size).unwrap();
    drop(file);

    let mut linker = temp.linker();
    linker.args(["main.o", "libhelper.a"]);
    let mut timed = Command::new("/usr/bin/time");
    timed
        .current_dir(&temp.0)
        .arg("-l")
        .arg(linker.get_program())
        .args(linker.get_args());
    let output = ok(&mut timed);
    let report = String::from_utf8_lossy(&output.stderr);
    let peak: u64 = report
        .lines()
        .find(|line| line.contains("maximum resident set size"))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or_else(|| panic!("no peak memory in {report}"));
    assert!(peak < 512 << 20, "linker peak RSS {peak} bytes: {report}");
    ok(&mut Command::new(temp.0.join("app")));
}
