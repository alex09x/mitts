/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Statements of `build.ninja`: variables, `rule`, `build`, `pool`, `default`, `include`
//! and `subninja`, with Ninja's scoping. `include` shares the scope of the including file;
//! `subninja` gets a child scope.

use super::lex::{self, EvalString, Line, Token};
use super::{canonicalize, shell_escape, Edge, Manifest};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Clone, Default)]
struct Rule {
    bindings: HashMap<String, EvalString>,
}

#[derive(Debug, Clone, Default)]
struct Scope {
    vars: HashMap<String, String>,
    rules: HashMap<String, Rule>,
}

const RULE_KEYS: &[&str] = &[
    "command",
    "description",
    "depfile",
    "deps",
    "msvc_deps_prefix",
    "pool",
    "restat",
    "generator",
    "rspfile",
    "rspfile_content",
    "dyndep",
];

/// Reads `file` (relative to `build_dir`, where Ninja would run) and everything it includes.
pub fn load(build_dir: &Path, file: &str) -> Result<Manifest> {
    let mut manifest = Manifest::default();
    manifest.pools.insert("console".to_string(), 1);
    let mut scope = Scope::default();
    let mut files = Vec::new();
    let mut reader = |path: &str| -> Result<String> {
        let full = build_dir.join(path);
        files.push(path.to_string());
        std::fs::read_to_string(&full).with_context(|| format!("failed to read {}", full.display()))
    };
    let source = reader(file)?;
    parse_into(&source, file, &mut scope, &mut manifest, &mut reader, true)?;
    manifest.files = files;
    Ok(manifest)
}

/// Parses one file's text without includes (they fail); for tests and tools.
pub fn parse_str(source: &str) -> Result<Manifest> {
    let mut manifest = Manifest::default();
    manifest.pools.insert("console".to_string(), 1);
    let mut scope = Scope::default();
    let mut reader = |path: &str| -> Result<String> { bail!("no file `{path}` here") };
    parse_into(
        source,
        "build.ninja",
        &mut scope,
        &mut manifest,
        &mut reader,
        true,
    )?;
    Ok(manifest)
}

type Reader<'a> = dyn FnMut(&str) -> Result<String> + 'a;

fn parse_into(
    source: &str,
    name: &str,
    scope: &mut Scope,
    manifest: &mut Manifest,
    reader: &mut Reader<'_>,
    top: bool,
) -> Result<()> {
    let lines = lex::logical_lines(source);
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        let block_end = i + 1 + lines[i + 1..].iter().take_while(|l| l.indented).count();
        let block = &lines[i + 1..block_end];
        let at = || format!("{name}:{}", line.number);
        if line.indented {
            bail!("{}: unexpected indentation", at());
        }
        let (keyword, rest) = match line.text.split_once(' ') {
            Some((k, r)) => (k, r.trim_start_matches(' ')),
            None => (line.text.as_str(), ""),
        };
        match keyword {
            "rule" => {
                let mut rule = Rule::default();
                for l in block {
                    let (key, value) = lex::binding(&l.text).with_context(at)?;
                    if !RULE_KEYS.contains(&key.as_str()) {
                        bail!("{}: unexpected variable `{key}` in rule `{rest}`", at());
                    }
                    rule.bindings.insert(key, value);
                }
                scope.rules.insert(rest.trim().to_string(), rule);
            }
            "build" => {
                let edge = parse_edge(rest, block, scope).with_context(at)?;
                manifest.edges.push(edge);
            }
            "pool" => {
                let mut depth = None;
                for l in block {
                    let (key, value) = lex::binding(&l.text).with_context(at)?;
                    if key != "depth" {
                        bail!("{}: unexpected variable `{key}` in pool", at());
                    }
                    let text = value.evaluate(&mut |v| scope_var(scope, v));
                    depth = Some(text.trim().parse::<usize>().with_context(at)?);
                }
                let Some(depth) = depth else {
                    bail!("{}: pool `{rest}` has no depth", at());
                };
                manifest.pools.insert(rest.trim().to_string(), depth);
            }
            "default" => {
                for token in lex::path_tokens(rest).with_context(at)? {
                    let Token::Path(path) = token else {
                        bail!("{}: unexpected token in default", at());
                    };
                    let path = path.evaluate(&mut |v| scope_var(scope, v));
                    manifest.defaults.push(canonicalize(&path));
                }
            }
            "include" | "subninja" => {
                let path = lex::value(rest).with_context(at)?;
                let path = path.evaluate(&mut |v| scope_var(scope, v));
                let text = reader(&path).with_context(at)?;
                if keyword == "include" {
                    parse_into(&text, &path, scope, manifest, reader, false)?;
                } else {
                    let mut child = scope.clone();
                    parse_into(&text, &path, &mut child, manifest, reader, false)?;
                }
            }
            _ => {
                let (key, value) = lex::binding(&line.text).with_context(at)?;
                let value = value.evaluate(&mut |v| scope_var(scope, v));
                if top && key == "builddir" {
                    manifest.builddir = Some(value.clone());
                }
                scope.vars.insert(key, value);
            }
        }
        i = if matches!(keyword, "rule" | "build" | "pool") {
            block_end
        } else if !block.is_empty() {
            bail!("{}: unexpected indented line", at());
        } else {
            i + 1
        };
    }
    Ok(())
}

fn scope_var(scope: &Scope, name: &str) -> String {
    scope.vars.get(name).cloned().unwrap_or_default()
}

fn parse_edge(rest: &str, block: &[Line], scope: &Scope) -> Result<Edge> {
    let mut bindings = BTreeMap::new();
    for l in block {
        let (key, value) = lex::binding(&l.text)?;
        // Edge bindings see the file scope and the edge's earlier bindings.
        let value = value.evaluate(&mut |v| {
            bindings
                .get(v)
                .cloned()
                .unwrap_or_else(|| scope_var(scope, v))
        });
        bindings.insert(key, value);
    }
    let mut lookup = |v: &str| {
        bindings
            .get(v)
            .cloned()
            .unwrap_or_else(|| scope_var(scope, v))
    };
    let tokens = lex::path_tokens(rest)?;
    let mut groups: [Vec<String>; 6] = Default::default();
    // 0 outputs, 1 implicit outputs, 2 rule, 3 inputs, 4 implicit, 5 order-only (+validations).
    let mut group = 0;
    let mut validations = false;
    for token in tokens {
        match token {
            Token::Path(p) => {
                if !validations {
                    let text = p.evaluate(&mut lookup);
                    groups[group].push(if group == 2 {
                        text
                    } else {
                        canonicalize(&text)
                    });
                }
            }
            Token::Pipe if group == 0 => group = 1,
            Token::Colon if group <= 1 => group = 2,
            Token::Pipe if (2..4).contains(&group) => group = 4,
            Token::PipePipe if (2..5).contains(&group) => group = 5,
            Token::PipeAt if group >= 2 => validations = true,
            other => bail!("unexpected `{other:?}` in build statement"),
        }
        if group == 2 && !groups[2].is_empty() {
            group = 3;
        }
    }
    let [outs, implicit_outs, rule, ins, implicit_ins, order_only] = groups;
    let Some(rule_name) = rule.first().cloned() else {
        bail!("build statement without a rule");
    };
    if outs.is_empty() && implicit_outs.is_empty() {
        bail!("build statement without outputs");
    }
    let rule = if rule_name == "phony" {
        Rule::default()
    } else {
        scope
            .rules
            .get(&rule_name)
            .cloned()
            .with_context(|| format!("unknown rule `{rule_name}`"))?
    };
    let mut edge = Edge {
        rule: rule_name,
        explicit_outputs: outs.len(),
        outputs: outs.into_iter().chain(implicit_outs).collect(),
        explicit_inputs: ins.len(),
        implicit_end: ins.len() + implicit_ins.len(),
        inputs: ins
            .into_iter()
            .chain(implicit_ins)
            .chain(order_only)
            .collect(),
        ..Edge::default()
    };
    let get = |key: &str| evaluate_rule_var(key, &edge, &rule, &bindings, scope, 0);
    let command = get("command");
    let description = get("description");
    let depfile = get("depfile");
    let deps = get("deps");
    let pool = get("pool");
    let restat = !get("restat").is_empty();
    let generator = !get("generator").is_empty();
    let rspfile = get("rspfile");
    let rspfile_content = get("rspfile_content");
    let dyndep = get("dyndep");
    edge.command = command;
    edge.description = description;
    edge.depfile = depfile;
    edge.deps = deps;
    edge.pool = pool;
    edge.restat = restat;
    edge.generator = generator;
    edge.rspfile = rspfile;
    edge.rspfile_content = rspfile_content;
    edge.dyndep = dyndep;
    edge.bindings = bindings;
    Ok(edge)
}

/// A variable as a rule's command sees it: `$in`/`$out`, then the edge's bindings, then the
/// rule's (evaluated in the same way), then the file scope.
fn evaluate_rule_var(
    name: &str,
    edge: &Edge,
    rule: &Rule,
    bindings: &BTreeMap<String, String>,
    scope: &Scope,
    depth: usize,
) -> String {
    let join = |paths: &[String], sep: &str| {
        paths
            .iter()
            .map(|p| shell_escape(p))
            .collect::<Vec<_>>()
            .join(sep)
    };
    match name {
        "in" => return join(&edge.inputs[..edge.explicit_inputs], " "),
        "in_newline" => return join(&edge.inputs[..edge.explicit_inputs], "\n"),
        "out" => return join(&edge.outputs[..edge.explicit_outputs], " "),
        _ => {}
    }
    if let Some(value) = bindings.get(name) {
        return value.clone();
    }
    if let Some(value) = rule.bindings.get(name) {
        if depth > 32 {
            return String::new();
        }
        return value
            .evaluate(&mut |v| evaluate_rule_var(v, edge, rule, bindings, scope, depth + 1));
    }
    scope_var(scope, name)
}
