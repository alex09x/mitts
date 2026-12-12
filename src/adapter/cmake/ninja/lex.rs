/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The lexical layer of `build.ninja`: logical lines (with `$`-newline continuations
//! joined), path tokens of `build` and `default` lines, and evaluable strings with their
//! `$` escapes, as the Ninja manual describes them.

use anyhow::{bail, Result};

/// One piece of an unevaluated string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Literal(String),
    Variable(String),
}

/// A string with `$name` / `${name}` references, evaluated against a scope later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvalString(pub Vec<Piece>);

impl EvalString {
    pub fn evaluate(&self, lookup: &mut dyn FnMut(&str) -> String) -> String {
        let mut out = String::new();
        for piece in &self.0 {
            match piece {
                Piece::Literal(text) => out.push_str(text),
                Piece::Variable(name) => out.push_str(&lookup(name)),
            }
        }
        out
    }

    fn push_literal(&mut self, c: char) {
        if let Some(Piece::Literal(text)) = self.0.last_mut() {
            text.push(c);
        } else {
            self.0.push(Piece::Literal(c.to_string()));
        }
    }
}

/// A logical line: its indentation and its text, continuations already joined. `$` escapes
/// other than the continuation are kept for the later stages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub indented: bool,
    pub text: String,
    pub number: usize,
}

/// Splits a file into logical lines, dropping blank lines and comments.
pub fn logical_lines(source: &str) -> Vec<Line> {
    let chars: Vec<char> = source.chars().collect();
    let mut lines = Vec::new();
    let mut i = 0;
    let mut number = 1;
    while i < chars.len() {
        let start_number = number;
        let mut text = String::new();
        while i < chars.len() && chars[i] != '\n' {
            if chars[i] == '$' && i + 1 < chars.len() {
                let next = chars[i + 1];
                let crlf = next == '\r' && chars.get(i + 2) == Some(&'\n');
                if next == '\n' || crlf {
                    i += if crlf { 3 } else { 2 };
                    number += 1;
                    while i < chars.len() && chars[i] == ' ' {
                        i += 1;
                    }
                    continue;
                }
                text.push('$');
                text.push(next);
                i += 2;
                continue;
            }
            text.push(chars[i]);
            i += 1;
        }
        i += 1;
        number += 1;
        let text = text.strip_suffix('\r').unwrap_or(&text).to_string();
        let trimmed = text.trim_start_matches(' ');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        lines.push(Line {
            indented: trimmed.len() != text.len(),
            text: trimmed.to_string(),
            number: start_number,
        });
    }
    lines
}

/// A token of a `build` or `default` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Path(EvalString),
    Colon,
    Pipe,
    PipePipe,
    PipeAt,
}

/// Tokens of the path part of a line (everything after the keyword).
pub fn path_tokens(text: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            ' ' => i += 1,
            ':' => {
                tokens.push(Token::Colon);
                i += 1;
            }
            '|' => match chars.get(i + 1) {
                Some('|') => {
                    tokens.push(Token::PipePipe);
                    i += 2;
                }
                Some('@') => {
                    tokens.push(Token::PipeAt);
                    i += 2;
                }
                _ => {
                    tokens.push(Token::Pipe);
                    i += 1;
                }
            },
            _ => {
                let (value, next) = read_eval(&chars, i, true)?;
                tokens.push(Token::Path(value));
                i = next;
            }
        }
    }
    Ok(tokens)
}

/// The value of a `name = value` binding.
pub fn value(text: &str) -> Result<EvalString> {
    let chars: Vec<char> = text.chars().collect();
    Ok(read_eval(&chars, 0, false)?.0)
}

/// Splits `name = value` (the value may be empty).
pub fn binding(text: &str) -> Result<(String, EvalString)> {
    let Some(eq) = text.find('=') else {
        bail!("expected `name = value`, got `{text}`");
    };
    let name = text[..eq].trim();
    if name.is_empty() || !name.chars().all(is_name_char_dotted) {
        bail!("invalid variable name `{name}`");
    }
    let rest = text[eq + 1..].trim_start_matches(' ');
    Ok((name.to_string(), value(rest)?))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn is_name_char_dotted(c: char) -> bool {
    is_name_char(c) || c == '.'
}

/// Reads an evaluable string from `start`; a path ends at an unescaped space, `:` or `|`.
fn read_eval(chars: &[char], start: usize, path: bool) -> Result<(EvalString, usize)> {
    let mut out = EvalString::default();
    let mut i = start;
    while i < chars.len() {
        let c = chars[i];
        if path && (c == ' ' || c == ':' || c == '|') {
            break;
        }
        if c != '$' {
            out.push_literal(c);
            i += 1;
            continue;
        }
        let Some(&next) = chars.get(i + 1) else {
            bail!("`$` at the end of a line");
        };
        match next {
            '$' | ' ' | ':' => {
                out.push_literal(next);
                i += 2;
            }
            '{' => {
                let Some(len) = chars[i + 2..].iter().position(|&c| c == '}') else {
                    bail!("unterminated `${{`");
                };
                let name: String = chars[i + 2..i + 2 + len].iter().collect();
                if name.is_empty() || !name.chars().all(is_name_char_dotted) {
                    bail!("invalid variable name `{name}`");
                }
                out.0.push(Piece::Variable(name));
                i += 3 + len;
            }
            c if is_name_char(c) => {
                let len = chars[i + 1..]
                    .iter()
                    .take_while(|&&c| is_name_char(c))
                    .count();
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                out.0.push(Piece::Variable(name));
                i += 1 + len;
            }
            other => bail!("bad `$` escape `${other}`"),
        }
    }
    Ok((out, i))
}
