/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The workspace a command was started in: its members, and those the command is for.

use super::super::project_info::{starting_manifest, workspace_root};
use crate::adapter::rust::workspace_members::{default_members, members, Member};
use anyhow::Result;
use std::path::PathBuf;

pub(crate) struct Workspace {
    /// The root manifest.
    pub root: PathBuf,
    pub members: Vec<Member>,
    /// The members a command without `-p` is for.
    pub default: Vec<String>,
    /// The package of the manifest the command was started with; none for a virtual workspace.
    pub current: Option<String>,
}

impl Workspace {
    /// Around the manifest `--manifest-path` names, else the nearest one.
    pub fn around(manifest: &Option<PathBuf>) -> Result<Self> {
        let start = starting_manifest(manifest)?;
        let root = workspace_root(&start)?;
        let members = members(&root)?;
        let dir = |manifest: &PathBuf| manifest.parent().map(|dir| dir.canonicalize());
        let of_start = members.iter().find(|member| {
            let start = dir(&start).and_then(Result::ok);
            start.is_some() && start == member.dir.canonicalize().ok()
        });
        let current = of_start.map(|member| member.name.clone());
        // In the directory of a member a command is for that one.
        let in_root = dir(&start).and_then(Result::ok) == dir(&root).and_then(Result::ok);
        let default = match &current {
            Some(current) if !in_root => vec![current.clone()],
            _ => {
                let default = default_members(&root, &members)?;
                default.iter().map(|member| member.name.clone()).collect()
            }
        };
        Ok(Self {
            root,
            members,
            default,
            current,
        })
    }
}
