/*
 * Mitts Link — Mach-O symbol exports for dyld
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::bytes::Result;

use super::commands::uleb;

pub(super) struct Export<'a> {
    pub name: &'a [u8],
    pub offset: u64,
    pub flags: u64,
}

#[derive(Default)]
struct Node<'a> {
    terminal: Option<(u64, u64)>,
    edges: Vec<(&'a [u8], usize)>,
}

pub(super) fn encode(exports: &[Export<'_>]) -> Result<Vec<u8>> {
    if exports.is_empty() {
        return Ok(Vec::new());
    }
    let mut nodes = vec![Node::default()];
    let mut work = vec![(0, 0, exports)];
    while let Some((index, prefix, mut items)) = work.pop() {
        if items[0].name.len() == prefix {
            nodes[index].terminal = Some((items[0].flags, items[0].offset));
            items = &items[1..];
        }
        if items.iter().any(|item| item.name.len() <= prefix) {
            return Err("duplicate Mach-O export".into());
        }
        for items in items.chunk_by(|a, b| a.name[prefix] == b.name[prefix]) {
            let first = items[0].name;
            let last = items[items.len() - 1].name;
            let common = first[prefix..]
                .iter()
                .zip(&last[prefix..])
                .take_while(|(a, b)| a == b)
                .count()
                + prefix;
            let edge = &first[prefix..common];
            let child = nodes.len();
            nodes.push(Node::default());
            nodes[index].edges.push((edge, child));
            work.push((child, common, items));
        }
        if nodes[index].edges.len() > 255 {
            return Err("too many children in Mach-O export trie".into());
        }
    }

    let mut offsets = vec![0u64; nodes.len()];
    // Child offsets are ULEBs, so growing an offset can grow its parent.
    for _ in 0..32 {
        let mut end = 0;
        let mut next = Vec::with_capacity(nodes.len());
        for node in &nodes {
            next.push(end);
            let terminal = node
                .terminal
                .map_or(0, |(flags, address)| leb_len(flags) + leb_len(address));
            end += leb_len(terminal) + terminal + 1;
            for &(edge, child) in &node.edges {
                end += edge.len() as u64 + 1 + leb_len(offsets[child]);
            }
        }
        if next == offsets {
            return Ok(write(&nodes, &offsets));
        }
        offsets = next;
    }
    Err("Mach-O export trie offsets did not converge".into())
}

fn write(nodes: &[Node<'_>], offsets: &[u64]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for node in nodes {
        if let Some((flags, address)) = node.terminal {
            uleb(&mut bytes, leb_len(flags) + leb_len(address));
            uleb(&mut bytes, flags);
            uleb(&mut bytes, address);
        } else {
            bytes.push(0);
        }
        bytes.push(node.edges.len() as u8);
        for &(edge, child) in &node.edges {
            bytes.extend_from_slice(edge);
            bytes.push(0);
            uleb(&mut bytes, offsets[child]);
        }
    }
    bytes
}

fn leb_len(value: u64) -> u64 {
    u64::from((64 - value.leading_zeros()).max(1).div_ceil(7))
}
