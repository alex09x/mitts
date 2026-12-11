/*
 * Mitts Link — GNU input scripts used by system libraries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::archive::{MAGIC, THIN};
use crate::bytes::Result;

const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;

pub(super) fn source(path: &Path) -> Result<Option<String>> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut prefix = [0; 8];
    if metadata.len() < prefix.len() as u64 {
        return Ok(None);
    }
    file.read_exact(&mut prefix)
        .map_err(|error| error.to_string())?;
    if prefix.starts_with(b"\x7fELF") || prefix == MAGIC || prefix == THIN {
        return Ok(None);
    }
    // A damaged binary should still receive the ELF parser's diagnostic.
    let start = prefix
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map_or(&[][..], |index| &prefix[index..]);
    let directive = [b"INPUT".as_slice(), b"GROUP", b"/*", b"#"]
        .iter()
        .any(|word| start.starts_with(word));
    if !directive
        && !prefix
            .iter()
            .all(|byte| byte.is_ascii_graphic() || byte.is_ascii_whitespace())
    {
        return Ok(None);
    }
    let mut bytes = prefix.to_vec();
    (&mut file)
        .take(MAX_SCRIPT_BYTES + 1 - prefix.len() as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_SCRIPT_BYTES {
        return Err("implicit linker script exceeds 1 MiB".into());
    }
    let current = file.metadata().map_err(|error| error.to_string())?;
    if current.len() != metadata.len() || current.modified().ok() != metadata.modified().ok() {
        return Err("implicit linker script changed while linking".into());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "implicit linker script must be UTF-8".into())
}

pub(super) struct Directive<'a> {
    pub group: bool,
    pub files: Vec<Operand<'a>>,
}

pub(super) struct Operand<'a> {
    pub name: &'a str,
    pub as_needed: bool,
    pub quoted: bool,
}

pub(super) fn parse(
    text: &str,
    machine: crate::elf::Machine,
) -> Result<Option<Vec<Directive<'_>>>> {
    let mut lexer = Lexer { rest: text };
    let mut directives = Vec::new();
    while let Some(command) = lexer.next()? {
        let group = match command {
            Token::Word("INPUT") => false,
            Token::Word("GROUP") => true,
            Token::Word("OUTPUT_FORMAT") => {
                lexer.open()?;
                let formats = lexer.files(false, 0)?;
                if !matches!(formats.len(), 1 | 3) || formats.iter().any(|format| format.as_needed)
                {
                    return Err("invalid linker script OUTPUT_FORMAT".into());
                }
                if formats[0].name != machine.output_format() {
                    return Ok(None);
                }
                continue;
            }
            _ => return Err("unsupported implicit linker script command".into()),
        };
        lexer.open()?;
        directives.push(Directive {
            group,
            files: lexer.files(false, 0)?,
        });
    }
    if directives.is_empty() {
        return Err("implicit linker script contains no input directives".into());
    }
    Ok(Some(directives))
}

#[derive(PartialEq)]
enum Token<'a> {
    Open,
    Close,
    Word(&'a str),
    Quoted(&'a str),
}

struct Lexer<'a> {
    rest: &'a str,
}

impl<'a> Lexer<'a> {
    fn open(&mut self) -> Result<()> {
        if self.next()? != Some(Token::Open) {
            return Err("expected '(' in linker script".into());
        }
        Ok(())
    }

    fn files(&mut self, as_needed: bool, depth: usize) -> Result<Vec<Operand<'a>>> {
        if depth == 32 {
            return Err("linker script AS_NEEDED nesting is too deep".into());
        }
        let mut files = Vec::new();
        loop {
            match self.next()? {
                Some(Token::Close) => return Ok(files),
                Some(Token::Word("AS_NEEDED")) => {
                    self.open()?;
                    files.extend(self.files(true, depth + 1)?);
                }
                Some(Token::Word(name)) if !name.is_empty() => files.push(Operand {
                    name,
                    as_needed,
                    quoted: false,
                }),
                Some(Token::Quoted(name)) if !name.is_empty() => files.push(Operand {
                    name,
                    as_needed,
                    quoted: true,
                }),
                _ => return Err("expected a filename or ')' in linker script".into()),
            }
        }
    }

    fn next(&mut self) -> Result<Option<Token<'a>>> {
        loop {
            self.rest = self
                .rest
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | ';'));
            if let Some(comment) = self.rest.strip_prefix("/*") {
                self.rest = comment
                    .split_once("*/")
                    .ok_or("unterminated comment in linker script")?
                    .1;
            } else if let Some(comment) = self.rest.strip_prefix('#') {
                self.rest = comment.split_once('\n').map_or("", |(_, rest)| rest);
            } else {
                break;
            }
        }
        let token = match self.rest.as_bytes().first() {
            None => return Ok(None),
            Some(b'(') => Token::Open,
            Some(b')') => Token::Close,
            Some(b'"') => {
                let (word, rest) = self.rest[1..]
                    .split_once('"')
                    .ok_or("unterminated quoted filename in linker script")?;
                self.rest = rest;
                return Ok(Some(Token::Quoted(word)));
            }
            _ => {
                let end = self
                    .rest
                    .find(|c: char| c.is_ascii_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
                    .unwrap_or(self.rest.len());
                let (word, rest) = self.rest.split_at(end);
                self.rest = rest;
                return Ok(Some(Token::Word(word)));
            }
        };
        self.rest = &self.rest[1..];
        Ok(Some(token))
    }
}
