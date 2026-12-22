/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! rustc's colors for its plain text. The compiler always runs with `--color=never`: its
//! output is kept in the cache and shown later on another terminal, or on none. The layout of
//! that text says what each part is, so the colors rustc gives them are added on display.

use std::borrow::Cow;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[1;91m";
const YELLOW: &str = "\x1b[1;33m";
const GREEN: &str = "\x1b[1;92m";
const CYAN: &str = "\x1b[1;96m";
/// Line numbers, the gutter, and spans that only explain (`----`).
const BLUE: &str = "\x1b[1;94m";

/// `text` as stderr shows it: colored where Mitts' own output is.
pub fn for_stderr(text: &str) -> Cow<'_, str> {
    let plain = matches!(
        anstream::AutoStream::choice(&std::io::stderr()),
        anstream::ColorChoice::Never
    );
    if plain || text.contains('\x1b') {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(highlight(text))
    }
}

fn highlight(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut snippet = Snippet::default();
    for line in text.split_inclusive('\n') {
        let (line, newline) = match line.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (line, ""),
        };
        snippet.line(line, &mut out);
        out.push_str(newline);
    }
    out
}

fn paint(out: &mut String, color: &str, text: &str) {
    if text.trim().is_empty() {
        out.push_str(text);
    } else {
        out.extend([color, text, RESET]);
    }
}

/// The diagnostic being printed.
#[derive(Default)]
struct Snippet {
    /// The color of its level, which its own spans (`^^^^`) have.
    level: &'static str,
    /// Where the spans of the last source line start, and their colors: a label printed
    /// below a span stands in its column.
    spans: Vec<(usize, &'static str)>,
}

impl Snippet {
    fn line(&mut self, line: &str, out: &mut String) {
        if let Some((level, color)) = level_of(line) {
            self.level = color;
            self.spans.clear();
            paint(out, color, level);
            return paint(out, BOLD, &line[level.len()..]);
        }
        // `--message-format short`: `src/lib.rs:1:21: error[E0308]: mismatched types`.
        if let Some((place, rest)) = short_location(line) {
            let (level, color) = level_of(rest).unwrap_or(("", ""));
            out.push_str(place);
            paint(out, color, level);
            return paint(out, BOLD, &rest[level.len()..]);
        }
        let body = line.trim_start_matches([' ', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9']);
        let gutter = &line[..line.len() - body.len()];
        let mark = body.split(' ').next().unwrap_or("");
        match mark {
            "-->" | ":::" | "..." => {
                paint(out, BLUE, &line[..gutter.len() + mark.len()]);
                out.push_str(&body[mark.len()..]);
            }
            "|" if gutter.starts_with(' ') && gutter.trim().is_empty() => {
                paint(out, BLUE, &line[..gutter.len() + 1]);
                self.spans_line(&body[1..], out);
            }
            "|" if !gutter.is_empty() => {
                self.spans.clear();
                paint(out, BLUE, &line[..gutter.len() + 1]);
                out.push_str(&body[1..]);
            }
            // The lines of a suggestion: `2 - old`, `2 + new`.
            "-" | "+" if !gutter.trim().is_empty() => {
                paint(out, BLUE, gutter);
                paint(out, if mark == "-" { RED } else { GREEN }, mark);
                out.push_str(&body[1..]);
            }
            "=" if gutter.starts_with(' ') => {
                paint(out, BLUE, &line[..gutter.len() + 1]);
                let note = &body[1..];
                match note.find(": ") {
                    Some(colon) => {
                        paint(out, BOLD, &note[..colon]);
                        out.push_str(&note[colon..]);
                    }
                    None => out.push_str(note),
                }
            }
            _ => out.push_str(line),
        }
    }

    /// The part after the gutter of a line without a number: spans, the label of the last of
    /// them, or a label and connectors below the spans of the line before.
    fn spans_line(&mut self, text: &str, out: &mut String) {
        let own = if self.level.is_empty() {
            BLUE
        } else {
            self.level
        };
        let label_at = text
            .find(|c: char| !" ^-_|~+".contains(c))
            .unwrap_or(text.len());
        let (marks, label) = text.split_at(label_at);
        let below = !marks.contains(['^', '-', '~', '+']);
        if !below {
            self.spans.clear();
        }
        let mut color = BLUE;
        let mut previous = ' ';
        let mut run = String::new();
        for (column, c) in marks.chars().enumerate() {
            if c != previous {
                paint(out, color, &run);
                run.clear();
                color = match c {
                    ' ' => color,
                    '^' => own,
                    '~' | '+' => GREEN,
                    // The line of a span over several lines belongs to the span's end.
                    '_' | '|' if !below => {
                        let ahead = marks.chars().skip(column).find(|c| "^-".contains(*c));
                        if ahead == Some('^') {
                            own
                        } else {
                            BLUE
                        }
                    }
                    '|' => self.color_at(column),
                    _ => BLUE,
                };
                if !below && c != ' ' {
                    self.spans.push((column, color));
                }
            }
            run.push(c);
            previous = c;
        }
        paint(out, color, &run);
        if below {
            color = self.color_at(marks.chars().count());
        }
        paint(out, color, label);
    }

    fn color_at(&self, column: usize) -> &'static str {
        self.spans
            .iter()
            .rev()
            .find(|(at, _)| *at == column)
            .map_or(BLUE, |(_, color)| *color)
    }
}

/// The level a diagnostic or a note starts with, its code included, and rustc's color for it.
fn level_of(line: &str) -> Option<(&str, &'static str)> {
    let word = line.split([':', '[']).next()?;
    let color = match word {
        "error" => RED,
        "warning" => YELLOW,
        "note" => GREEN,
        "help" => CYAN,
        _ => return None,
    };
    let code = line[word.len()..]
        .strip_prefix('[')
        .and_then(|rest| rest.find(']'))
        .map_or(0, |end| end + 2);
    let level = &line[..word.len() + code];
    line[level.len()..]
        .starts_with(':')
        .then_some((level, color))
}

/// `src/lib.rs:1:21: ` and what follows it.
fn short_location(line: &str) -> Option<(&str, &str)> {
    let at = [": error", ": warning"]
        .iter()
        .filter_map(|level| line.find(level))
        .min()?;
    let mut numbers = line[..at].rsplitn(3, ':');
    let numeric = |part: Option<&str>| part.is_some_and(|p| p.parse::<u32>().is_ok());
    (numeric(numbers.next()) && numeric(numbers.next()) && level_of(&line[at + 2..]).is_some())
        .then(|| line.split_at(at + 2))
}

#[cfg(test)]
#[path = "highlight_tests.rs"]
mod tests;
