/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::tokenize;

#[test]
fn reads_windows_paths_and_quoted_arguments() {
    let words = tokenize(r#"/OUT:"C:\Program Files\app.exe" "C:\dir\file.obj" /NOLOGO"#).unwrap();
    assert_eq!(
        words,
        [
            r"/OUT:C:\Program Files\app.exe",
            r"C:\dir\file.obj",
            "/NOLOGO"
        ]
    );
}

#[test]
fn guard_symbol_directive_is_accepted_without_guard_cf() {
    let mut versions = std::collections::HashMap::new();
    let mut forced = Vec::new();
    let mut exports = Vec::new();
    let mut aliases = super::super::aliases::Aliases::new();
    let mut merges = Vec::new();
    let mut excluded = Vec::new();
    let libs = super::directives(
        b"/GUARDSYM:__CxxFrameHandler3,S",
        &mut versions,
        &mut forced,
        &mut exports,
        &mut aliases,
        &mut merges,
        &mut excluded,
    )
    .unwrap();
    assert!(libs.is_empty());
}
