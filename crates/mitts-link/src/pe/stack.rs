/*
 * Mitts Link — Native linker for Mitts Build
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

pub(super) fn parse(value: &str) -> Result<(u64, u64)> {
    fn number(value: &str) -> Result<u64> {
        let result = match value.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16),
            None => value.parse(),
        };
        result.map_err(|_| "invalid /STACK size".into())
    }
    let (reserve, commit) = value.split_once(',').unwrap_or((value, "4096"));
    Ok((number(reserve)?, number(commit)?))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn stack_parses_decimal_hex_and_default_commit() {
        assert_eq!(parse("8000000").unwrap(), (8_000_000, 4096));
        assert_eq!(parse("0x200000,0x2000").unwrap(), (0x200000, 0x2000));
        assert!(parse("12,").is_err());
        assert!(parse("1,2,3").is_err());
    }
}
