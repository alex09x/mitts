/*
 * Mitts Link — Search paths for named ELF libraries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{script, suffix, LibraryMode};
use crate::bytes::Result;
use crate::elf::Machine;
use crate::input::InputEntry;
use crate::input_file::{compatible_library, InputFile};

#[cfg(target_os = "linux")]
const X86_DIRS: &[&str] = &[
    "/usr/local/lib/x86_64-linux-gnu",
    "/lib/x86_64-linux-gnu",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/x86_64-linux-gnu64",
    "/usr/local/lib64",
    "/lib64",
    "/usr/lib64",
    "/usr/local/lib",
    "/lib",
    "/usr/lib",
    "/usr/x86_64-linux-gnu/lib64",
    "/usr/x86_64-linux-gnu/lib",
];
#[derive(Default)]
pub(super) struct LibraryPaths {
    pub(super) machine: Machine,
    paths: Vec<PathBuf>,
}

impl LibraryPaths {
    #[cfg(not(target_os = "linux"))]
    fn default_dirs(&self) -> &'static [&'static str] {
        &[]
    }

    #[cfg(target_os = "linux")]
    fn default_dirs(&self) -> &'static [&'static str] {
        match self.machine {
            Machine::X86_64 => X86_DIRS,
            Machine::AArch64 => &[
                "/usr/aarch64-linux-gnu/lib",
                "/usr/local/lib/aarch64-linux-gnu",
                "/lib/aarch64-linux-gnu",
                "/usr/lib/aarch64-linux-gnu",
                "/lib64",
                "/usr/lib64",
                "/lib",
                "/usr/lib",
            ],
            Machine::RiscV64 => &[
                "/usr/riscv64-linux-gnu/lib",
                "/usr/local/lib/riscv64-linux-gnu",
                "/lib/riscv64-linux-gnu",
                "/usr/lib/riscv64-linux-gnu",
                "/lib64",
                "/usr/lib64",
                "/lib",
                "/usr/lib",
            ],
        }
    }

    pub(super) fn add(&mut self, path: OsString) -> Result<()> {
        let bytes = path.as_encoded_bytes();
        if bytes.is_empty() || bytes.starts_with(b"=") || bytes.starts_with(b"$SYSROOT") {
            return Err("-L requires a nonempty library directory without a sysroot prefix".into());
        }
        self.paths.push(path.into());
        Ok(())
    }

    pub(super) fn find(&self, name: &OsStr, static_only: bool) -> Result<PathBuf> {
        let exact = suffix(name, ":");
        let stem = exact.as_deref().unwrap_or(name);
        let mut components = Path::new(stem).components();
        if !matches!(components.next(), Some(Component::Normal(part)) if part == stem)
            || components.next().is_some()
        {
            return Err(format!("invalid library name -l{}", name.to_string_lossy()));
        }
        let mut candidates = Vec::with_capacity(2);
        if let Some(exact) = exact {
            candidates.push(exact);
        } else {
            let mut base = OsString::from("lib");
            base.push(name);
            if !static_only {
                let mut shared = base.clone();
                shared.push(".so");
                candidates.push(shared);
            }
            base.push(".a");
            candidates.push(base);
        }
        for path in self
            .paths
            .iter()
            .map(PathBuf::as_path)
            .chain(self.default_dirs().iter().map(Path::new))
        {
            for candidate in &candidates {
                let file = path.join(candidate);
                match fs::metadata(&file) {
                    Ok(metadata) if metadata.is_file() => {
                        if compatible(&file, self.machine)
                            .map_err(|error| format!("{}: {error}", file.display()))?
                        {
                            return Ok(file);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => match error.kind() {
                        ErrorKind::NotFound | ErrorKind::NotADirectory => {}
                        _ => return Err(format!("{}: {error}", file.display())),
                    },
                }
            }
        }
        Err(format!("cannot find library -l{}", name.to_string_lossy()))
    }

    pub(super) fn expand(
        &self,
        path: PathBuf,
        mode: LibraryMode,
        files: &mut Vec<InputFile>,
        entries: &mut Vec<InputEntry>,
        scripts: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let context = |error| format!("{}: {error}", path.display());
        let Some(source) = script::source(&path).map_err(context)? else {
            entries.push(InputEntry::File(files.len()));
            files.push(InputFile::new(path, mode));
            return Ok(());
        };
        let identity = fs::canonicalize(&path).map_err(|error| context(error.to_string()))?;
        if scripts.len() >= 32 || scripts.contains(&identity) {
            return Err(context("recursive or deeply nested linker script".into()));
        }
        scripts.push(identity);
        let directives = script::parse(&source, self.machine)
            .map_err(context)?
            .ok_or_else(|| context("unsupported linker script output format".into()))?;
        for directive in directives {
            let mut group = Vec::new();
            let destination = if directive.group {
                &mut group
            } else {
                &mut *entries
            };
            for operand in directive.files {
                let input_mode = LibraryMode {
                    as_needed: mode.as_needed || operand.as_needed,
                    ..mode
                };
                let file = self
                    .script_operand(&path, &operand, input_mode)
                    .map_err(context)?;
                self.expand(file, input_mode, files, destination, scripts)?;
            }
            if directive.group {
                entries.push(InputEntry::Group(group));
            }
        }
        scripts.pop();
        Ok(())
    }

    fn script_operand(
        &self,
        script: &Path,
        operand: &script::Operand<'_>,
        mode: LibraryMode,
    ) -> Result<PathBuf> {
        let name = operand.name;
        if !operand.quoted {
            if let Some(name) = name.strip_prefix("-l") {
                return self.find(OsStr::new(name), mode.static_only);
            }
        }
        if name.starts_with('=') || name.starts_with("$SYSROOT") {
            return Err("sysroot-prefixed linker script input is unsupported".into());
        }
        let file = Path::new(name);
        if file.is_absolute() {
            return Ok(file.into());
        }
        for directory in script
            .parent()
            .into_iter()
            .chain(std::iter::once(Path::new(".")))
            .chain(self.paths.iter().map(PathBuf::as_path))
            .chain(self.default_dirs().iter().map(Path::new))
        {
            let path = directory.join(file);
            match fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => return Ok(path),
                Ok(_) => {}
                Err(error) => match error.kind() {
                    ErrorKind::NotFound | ErrorKind::NotADirectory => {}
                    _ => return Err(format!("{}: {error}", path.display())),
                },
            }
        }
        Err(format!("cannot find linker script input {name}"))
    }
}

fn compatible(file: &Path, machine: Machine) -> Result<bool> {
    if let Some(source) = script::source(file)? {
        return Ok(script::parse(&source, machine)?.is_some());
    }
    compatible_library(file, machine)
}
