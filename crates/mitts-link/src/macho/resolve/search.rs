/*
 * Mitts Link — Mach-O library and framework search paths
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ffi::OsString;
use std::path::PathBuf;

use crate::bytes::Result;

use super::{Input, Options};

pub(super) fn locate(input: &Input, options: &Options) -> Result<PathBuf> {
    match input {
        Input::Path(path) => Ok(path.clone()),
        Input::Library(name) => {
            let sdk = options.sysroot.as_ref().map(|path| path.join("usr/lib"));
            for directory in options.library_paths.iter().chain(sdk.iter()) {
                for extension in [".tbd", ".dylib", ".a"] {
                    let mut file = OsString::from("lib");
                    file.push(name);
                    file.push(extension);
                    let path = directory.join(file);
                    if path.is_file() {
                        return Ok(path);
                    }
                }
            }
            Err(format!(
                "cannot find Mach-O library -l{}",
                name.to_string_lossy()
            ))
        }
        Input::Framework(name) => {
            let sdk = options
                .sysroot
                .as_ref()
                .map(|path| path.join("System/Library/Frameworks"));
            let mut folder = name.clone();
            folder.push(".framework");
            let mut file = name.clone();
            file.push(".tbd");
            for directory in options.framework_paths.iter().chain(sdk.iter()) {
                let framework = directory.join(&folder);
                for path in [framework.join(&file), framework.join(name)] {
                    if path.is_file() {
                        return Ok(path);
                    }
                }
            }
            Err(format!(
                "cannot find Mach-O framework {}",
                name.to_string_lossy()
            ))
        }
    }
}
