/*
 * Mitts Link — Windows module definition files
 * Copyright (c) 2026 Alexander Panasenko
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{exports::Export, Result};

pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Export>> {
    let text = std::str::from_utf8(bytes).map_err(|_| "invalid UTF-8 in module definition")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut in_exports = false;
    let mut exports = Vec::new();
    for (line_number, line) in text.lines().enumerate() {
        let line = line.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("EXPORTS") {
            if in_exports {
                return Err("duplicate EXPORTS in module definition".into());
            }
            in_exports = true;
        } else if !in_exports
            && (line.eq_ignore_ascii_case("LIBRARY")
                || line.to_ascii_uppercase().starts_with("LIBRARY "))
        {
            // The output filename is used in the PE export directory.
        } else if in_exports {
            let (line, data) = line
                .rsplit_once(char::is_whitespace)
                .filter(|(_, word)| word.eq_ignore_ascii_case("DATA"))
                .map_or((line, false), |(spec, _)| (spec.trim_end(), true));
            let (name, symbol) = line
                .split_once('=')
                .map_or((line, line), |(name, symbol)| (name.trim(), symbol.trim()));
            if name.contains(char::is_whitespace)
                || symbol.contains(char::is_whitespace)
                || name.contains('"')
                || symbol.contains('"')
            {
                return Err(format!(
                    "unsupported module definition export on line {}",
                    line_number + 1
                ));
            }
            exports.push(
                Export::parse(&format!(
                    "{name}={symbol}{}",
                    if data { ",DATA" } else { "" }
                ))
                .map_err(|e| format!("line {}: {e}", line_number + 1))?,
            );
        } else {
            return Err(format!(
                "unsupported module definition line {}",
                line_number + 1
            ));
        }
    }
    if !in_exports {
        return Err("module definition is missing EXPORTS".into());
    }
    Ok(exports)
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_aliases_and_rejects_unimplemented_export_attributes() {
        let entries =
            parse(b"LIBRARY sample.dll\r\nEXPORTS\r\n ; note\r\n api = actual\r\n").unwrap();
        assert_eq!(entries[0].name, b"api");
        assert_eq!(entries[0].symbol, b"actual");
        assert!(parse(b"EXPORTS\ncounter DATA\n").unwrap()[0].data);
        assert!(super::Export::parse("counter,DATA").unwrap().data);
        assert!(parse(b"EXPORTS\nname @4 NONAME\n").is_err());
        assert!(parse(b"LIBRARY test\n").is_err());
    }
}
