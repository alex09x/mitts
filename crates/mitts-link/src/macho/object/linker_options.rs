/*
 * Mitts Link — Library requests embedded in Mach-O object files
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::options::Input;
use crate::bytes::{u32_at, Result};

pub(super) fn read(command: &[u8], output: &mut Vec<Input>) -> Result<()> {
    let count = u32_at(command, 8)? as usize;
    let mut rest = &command[12..];
    let mut argument = || -> Result<&str> {
        let token = std::ffi::CStr::from_bytes_until_nul(rest)
            .map_err(|_| "unterminated Mach-O linker option")?;
        let bytes = token.to_bytes();
        rest = &rest[bytes.len() + 1..];
        std::str::from_utf8(bytes).map_err(|_| "Mach-O linker option is not UTF-8".into())
    };
    let mut remaining = count;
    while remaining > 0 {
        let flag = argument()?;
        remaining -= 1;
        if flag == "-framework" || flag == "-l" {
            if remaining == 0 {
                return Err(format!("missing argument for Mach-O linker option {flag}"));
            }
            let value = name_component(argument()?)?;
            output.push(if flag == "-framework" {
                Input::Framework(value.into())
            } else {
                Input::Library(value.into())
            });
            remaining -= 1;
        } else if let Some(name) = flag.strip_prefix("-l") {
            output.push(Input::Library(name_component(name)?.into()));
        } else {
            return Err(format!("unsupported embedded Mach-O linker option {flag}"));
        }
    }
    if rest.iter().any(|&byte| byte != 0) {
        return Err("extra bytes after Mach-O linker options".into());
    }
    Ok(())
}

fn name_component(name: &str) -> Result<&str> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\']) {
        return Err(format!(
            "invalid embedded Mach-O library or framework name {name:?}"
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn embedded_dependencies_cannot_supply_a_path() {
        let mut output = Vec::new();
        for (count, arguments) in [
            (1u32, b"-l../elsewhere\0".as_slice()),
            (2, b"-framework\0/absolute\0"),
        ] {
            let mut command = vec![0; 8];
            command.extend_from_slice(&count.to_le_bytes());
            command.extend_from_slice(arguments);
            assert!(read(&command, &mut output).unwrap_err().contains("name"));
            assert!(output.is_empty());
        }
    }
}
