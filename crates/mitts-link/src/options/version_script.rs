/*
 * Mitts Link — Anonymous export scripts for ELF shared libraries
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::bytes::Result;

#[derive(Default)]
pub struct ExportScript {
    global: BTreeSet<Vec<u8>>,
    local: BTreeSet<Vec<u8>>,
    local_default: bool,
    digest: Option<[u8; 32]>,
}

impl ExportScript {
    pub(super) fn load(path: &Path) -> Result<Self> {
        const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;
        let mut contents = String::new();
        File::open(path)
            .and_then(|file| {
                file.take(MAX_SCRIPT_BYTES + 1)
                    .read_to_string(&mut contents)
            })
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if contents.len() as u64 > MAX_SCRIPT_BYTES {
            return Err(format!("{}: version script exceeds 1 MiB", path.display()));
        }
        let mut script =
            Self::parse(&contents).map_err(|error| format!("{}: {error}", path.display()))?;
        script.digest = Some(*blake3::hash(contents.as_bytes()).as_bytes());
        Ok(script)
    }

    fn parse(contents: &str) -> Result<Self> {
        let tokens = tokenize(contents)?;
        let Some(["{", body @ .., "}", ";"]) = tokens.get(..) else {
            return Err("expected one anonymous version script block".into());
        };
        let mut words = body.iter().copied().peekable();
        let mut script = Self::default();
        let mut default_global = false;
        while let Some(scope) = words.next() {
            let global = match scope {
                "global" => true,
                "local" => false,
                _ => return Err("expected global: or local: in version script".into()),
            };
            if words.next() != Some(":") {
                return Err("expected : after version script scope".into());
            }
            while let Some(word) = words.peek().copied() {
                if matches!(word, "local" | "global") && words.clone().nth(1) == Some(":") {
                    break;
                }
                words.next();
                if words.next() != Some(";") {
                    return Err("expected ; after version script symbol".into());
                }
                if word == "*" {
                    if global {
                        default_global = true;
                    } else {
                        script.local_default = true;
                    }
                    continue;
                }
                if word.is_empty()
                    || word.bytes().any(|byte| {
                        !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'.' | b'$' | b'-')
                    })
                {
                    return Err(format!("unsupported version script symbol {word}"));
                }
                let name = word.as_bytes().to_vec();
                if global {
                    script.global.insert(name);
                } else {
                    script.local.insert(name);
                }
            }
        }
        if default_global && script.local_default || !script.global.is_disjoint(&script.local) {
            return Err("conflicting version script symbol scopes".into());
        }
        Ok(script)
    }

    pub fn visible(&self, name: &[u8]) -> bool {
        !self.local.contains(name) && (!self.local_default || self.global.contains(name))
    }

    pub fn explicit_exports(&self) -> impl Iterator<Item = &[u8]> {
        self.global.iter().map(Vec::as_slice)
    }

    pub fn explicit_names(&self) -> impl Iterator<Item = &[u8]> {
        self.explicit_exports()
            .chain(self.local.iter().map(Vec::as_slice))
    }

    pub fn digest(&self) -> Option<&[u8; 32]> {
        self.digest.as_ref()
    }
}

fn tokenize(mut text: &str) -> Result<Vec<&str>> {
    let mut tokens = Vec::new();
    loop {
        text = text.trim_ascii_start();
        if text.is_empty() {
            return Ok(tokens);
        }
        if let Some(comment) = text.strip_prefix("/*") {
            text = comment
                .split_once("*/")
                .ok_or("unterminated version script comment")?
                .1;
            continue;
        }
        if let Some(comment) = text.strip_prefix('#') {
            text = comment.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        let prefix = |ch: char| matches!(ch, '{' | '}' | ':' | ';');
        let end = if text.starts_with(prefix) {
            1
        } else {
            text.char_indices()
                .find(|&(index, ch)| {
                    ch.is_ascii_whitespace()
                        || prefix(ch)
                        || ch == '#'
                        || (ch == '/' && text.as_bytes().get(index + 1) == Some(&b'*'))
                })
                .map_or(text.len(), |(index, _)| index)
        };
        tokens.push(&text[..end]);
        text = &text[end..];
    }
}
