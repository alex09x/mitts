/*
 * Mitts Link — Driver response files
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::bytes::Result;

pub(crate) struct Arguments<I> {
    command_line: I,
    files: Vec<ResponseFile>,
}

struct ResponseFile {
    path: PathBuf,
    words: std::vec::IntoIter<OsString>,
}

impl<I: Iterator<Item = OsString>> Arguments<I> {
    pub(crate) fn new(command_line: I) -> Self {
        Self {
            command_line,
            files: Vec::new(),
        }
    }

    // Option operands may start with @, for example an install name or rpath.
    pub(crate) fn next_literal(&mut self) -> Option<OsString> {
        while let Some(file) = self.files.last_mut() {
            if let Some(word) = file.words.next() {
                return Some(word);
            }
            self.files.pop();
        }
        self.command_line.next()
    }

    pub(crate) fn next_expanded(&mut self) -> Result<Option<OsString>> {
        while let Some(arg) = self.next_literal() {
            let Some(name) = arg.as_encoded_bytes().strip_prefix(b"@") else {
                return Ok(Some(arg));
            };
            let name = from_bytes(name.to_vec())?;
            self.open(Path::new(&name))?;
        }
        Ok(None)
    }

    fn open(&mut self, path: &Path) -> Result<()> {
        let error = |reason: &str| format!("response file {}: {reason}", path.display());
        let canonical = fs::canonicalize(path).map_err(|e| error(&e.to_string()))?;
        if self.files.iter().any(|file| file.path == canonical) {
            return Err(error("recursive reference"));
        }
        if self.files.len() == 32 {
            return Err(error("nesting exceeds 32 files"));
        }
        let bytes = fs::read(&canonical).map_err(|e| error(&e.to_string()))?;
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let words = tokenize(bytes)
            .map_err(|reason| error(&reason))?
            .into_iter();
        self.files.push(ResponseFile {
            path: canonical,
            words,
        });
        Ok(())
    }
}

fn tokenize(bytes: &[u8]) -> Result<Vec<OsString>> {
    if bytes.contains(&0) {
        return Err("NUL in argument list".into());
    }
    let mut args = Vec::new();
    let mut word = Vec::new();
    let mut started = false;
    let mut quote = None;
    let mut bytes = bytes.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' => word.push(bytes.next().ok_or("incomplete escape")?),
            b'\'' | b'"' if quote.is_none() => quote = Some(byte),
            byte if quote == Some(byte) => quote = None,
            b' ' | b'\t' | b'\n' | b'\r' if quote.is_none() => {
                if started {
                    args.push(from_bytes(std::mem::take(&mut word))?);
                    started = false;
                }
                continue;
            }
            _ => word.push(byte),
        }
        started = true;
    }
    if quote.is_some() {
        return Err("unterminated quote".into());
    }
    if started {
        args.push(from_bytes(word)?);
    }
    Ok(args)
}

#[cfg(unix)]
fn from_bytes(bytes: Vec<u8>) -> Result<OsString> {
    use std::os::unix::ffi::OsStringExt;
    Ok(OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn from_bytes(bytes: Vec<u8>) -> Result<OsString> {
    String::from_utf8(bytes)
        .map(OsString::from)
        .map_err(|_| "response file argument is not UTF-8".into())
}

#[cfg(test)]
mod tests {
    use super::tokenize;

    #[test]
    fn preserves_quoted_and_escaped_driver_arguments() {
        let words =
            tokenize(br#"-o "two words" 'a\'b' pre" "post escaped\ space "" #literal"#).unwrap();
        assert_eq!(
            words,
            [
                "-o",
                "two words",
                "a'b",
                "pre post",
                "escaped space",
                "",
                "#literal"
            ]
        );
    }

    #[test]
    fn diagnoses_invalid_response_arguments() {
        for malformed in [b"'unterminated".as_slice(), b"trailing\\", b"nul\0byte"] {
            assert!(tokenize(malformed).is_err());
        }
    }
}
