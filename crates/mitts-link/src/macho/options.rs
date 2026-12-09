/*
 * Mitts Link — Command-line options for Apple Silicon Mach-O executables
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::PathBuf;

use crate::bytes::Result;
use crate::response::Arguments;

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) enum Input {
    Path(PathBuf),
    Library(OsString),
    Framework(OsString),
}

pub(super) struct Options {
    pub output: PathBuf,
    pub entry: Vec<u8>,
    pub inputs: Vec<Input>,
    pub library_paths: Vec<PathBuf>,
    pub framework_paths: Vec<PathBuf>,
    pub sysroot: Option<PathBuf>,
    pub minimum: u32,
    pub sdk: u32,
    pub dead_strip: bool,
    pub dylib: bool,
    pub install_name: Option<String>,
    pub exports: Option<HashSet<Vec<u8>>>,
    pub rpaths: Vec<String>,
}

impl Options {
    pub(super) fn parse(args: impl Iterator<Item = OsString>) -> Result<Option<Self>> {
        let mut args = Arguments::new(args);
        let mut options = Self {
            output: "a.out".into(),
            entry: b"_main".to_vec(),
            inputs: Vec::new(),
            library_paths: Vec::new(),
            framework_paths: Vec::new(),
            sysroot: std::env::var_os("SDKROOT").map(PathBuf::from),
            minimum: 11 << 16,
            sdk: 0,
            dead_strip: false,
            dylib: false,
            install_name: None,
            exports: None,
            rpaths: Vec::new(),
        };
        let mut positional = false;
        while let Some(arg) = if positional {
            args.next_literal()
        } else {
            args.next_expanded()?
        } {
            if positional {
                options.inputs.push(Input::Path(arg.into()));
                continue;
            }
            match arg.to_str() {
                Some("-h" | "--help") => {
                    println!("Usage: mitts-link --macho-arm64 [-o OUTPUT] [-e ENTRY] [-syslibroot SDK] [-L DIR] [-l NAME] [-framework NAME] [-rpath PATH] OBJECT | ARCHIVE | DYLIB | TBD ...");
                    return Ok(None);
                }
                Some("-V" | "--version") => {
                    println!("mitts-link {}", env!("CARGO_PKG_VERSION"));
                    return Ok(None);
                }
                Some("--") => positional = true,
                Some("-o") => options.output = next(&mut args, "-o")?.into(),
                Some("-e") => options.entry = next(&mut args, "-e")?.into_encoded_bytes(),
                Some("-syslibroot") => {
                    options.sysroot = Some(next(&mut args, "-syslibroot")?.into())
                }
                Some("-L") => options.library_paths.push(next(&mut args, "-L")?.into()),
                Some("-F") => options.framework_paths.push(next(&mut args, "-F")?.into()),
                Some("-l") => options.inputs.push(Input::Library(next(&mut args, "-l")?)),
                Some("-framework") => options
                    .inputs
                    .push(Input::Framework(next(&mut args, "-framework")?)),
                Some("-arch") => {
                    if next(&mut args, "-arch")? != "arm64" {
                        return Err("only the Mach-O arm64 architecture is supported".into());
                    }
                }
                Some("-platform_version") => {
                    if next(&mut args, "-platform_version")? != "macos" {
                        return Err("only the macOS platform is supported".into());
                    }
                    options.minimum = version(&next(&mut args, "-platform_version minimum")?)?;
                    options.sdk = version(&next(&mut args, "-platform_version SDK")?)?;
                }
                Some("-dynamic" | "-pie" | "-demangle" | "-adhoc_codesign") => {}
                Some("-dead_strip") => options.dead_strip = true,
                Some("-dylib") => options.dylib = true,
                Some("-install_name") => {
                    options.install_name = Some(
                        next(&mut args, "-install_name")?
                            .into_string()
                            .map_err(|_| "Mach-O install name must be UTF-8")?,
                    );
                }
                Some("-rpath") => {
                    let path = next(&mut args, "-rpath")?
                        .into_string()
                        .map_err(|_| "Mach-O run path must be UTF-8")?;
                    if path.is_empty() {
                        return Err("Mach-O -rpath requires a nonempty path".into());
                    }
                    if !options.rpaths.contains(&path) {
                        options.rpaths.push(path);
                    }
                }
                Some("-exported_symbols_list") => {
                    let path = PathBuf::from(next(&mut args, "-exported_symbols_list")?);
                    let data = fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    let names = options.exports.get_or_insert_with(HashSet::new);
                    for line in data.lines() {
                        let name = line.trim();
                        if name.is_empty() || name.starts_with('#') {
                            continue;
                        }
                        if name.bytes().any(|b| matches!(b, b'*' | b'?' | b'[' | 0)) {
                            return Err(
                                "only exact names are supported in Mach-O export lists".into()
                            );
                        }
                        names.insert(name.as_bytes().to_vec());
                    }
                }
                Some("-lto_library") => {
                    // Clang supplies this path for the Apple driver. Mach-O
                    // members containing bitcode are rejected by the parser.
                    let _ = next(&mut args, "-lto_library")?;
                }
                Some("-oso_prefix") => {
                    // No debug map or OSO records are emitted.
                    let _ = next(&mut args, "-oso_prefix")?;
                }
                Some("-mllvm") => {
                    // Apple clang 17 passes `-mllvm -enable-linkonceodr-outlining` to every
                    // arm64 link. The option tunes LTO code generation, and the parser rejects
                    // bitcode members, so it has no effect here.
                    let _ = next(&mut args, "-mllvm")?;
                }
                Some(
                    "-lazy_framework" | "-lazy_library" | "-lazy-l" | "-load_hidden"
                    | "-ld_classic",
                ) => {
                    return Err(format!(
                        "unsupported Mach-O option {}",
                        arg.to_string_lossy()
                    ));
                }
                Some(flag) if flag.starts_with("-lazy-l") => {
                    return Err(format!("unsupported Mach-O option {flag}"));
                }
                _ if short(&arg, b"-L").is_some() => {
                    options
                        .library_paths
                        .push(short(&arg, b"-L").unwrap().into());
                }
                _ if short(&arg, b"-F").is_some() => {
                    options
                        .framework_paths
                        .push(short(&arg, b"-F").unwrap().into());
                }
                _ if short(&arg, b"-l").is_some() => {
                    options
                        .inputs
                        .push(Input::Library(short(&arg, b"-l").unwrap()));
                }
                _ if arg.as_encoded_bytes().starts_with(b"-") => {
                    return Err(format!(
                        "unsupported Mach-O option {}",
                        arg.to_string_lossy()
                    ));
                }
                _ => options.inputs.push(Input::Path(arg.into())),
            }
        }
        if options.inputs.is_empty() {
            return Err("no Mach-O inputs".into());
        }
        if options.install_name.is_some() && !options.dylib {
            return Err("-install_name requires -dylib".into());
        }
        Ok(Some(options))
    }

    pub fn exports(&self, name: &[u8]) -> bool {
        self.exports
            .as_ref()
            .is_none_or(|names| names.contains(name))
    }
}

fn short(arg: &OsStr, prefix: &[u8; 2]) -> Option<OsString> {
    let (flag, value) = arg.as_encoded_bytes().split_at_checked(2)?;
    if flag != prefix || value.is_empty() {
        return None;
    }
    // The split follows two ASCII bytes, which form a valid encoding boundary.
    Some(unsafe { OsString::from_encoded_bytes_unchecked(value.to_vec()) })
}

fn next(args: &mut Arguments<impl Iterator<Item = OsString>>, flag: &str) -> Result<OsString> {
    args.next_literal()
        .ok_or_else(|| format!("missing value for {flag}"))
}

pub(super) fn version(value: &OsStr) -> Result<u32> {
    let mut parts = [0u32; 3];
    for (i, part) in value
        .to_str()
        .ok_or("invalid macOS version")?
        .split('.')
        .enumerate()
    {
        let value: u32 = part.parse().map_err(|_| "invalid macOS version")?;
        if i >= parts.len() || value > if i == 0 { 0xffff } else { 0xff } {
            return Err("macOS version component is out of range".into());
        }
        parts[i] = value;
    }
    Ok(parts[0] << 16 | parts[1] << 8 | parts[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(words: &[&str]) -> Result<Option<Options>> {
        Options::parse(words.iter().map(OsString::from))
    }

    #[test]
    fn llvm_options_from_apple_clang_are_accepted() {
        let options = parse(&[
            "-mllvm",
            "-enable-linkonceodr-outlining",
            "-o",
            "app",
            "main.o",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(options.output, PathBuf::from("app"));
        assert!(options.inputs == [Input::Path("main.o".into())]);
        assert!(parse(&["main.o", "-mllvm"]).is_err());
    }
}
