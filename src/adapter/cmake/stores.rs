// Mitts Build — choose a local and S3 namespace for each CMake action.
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::cache::Store;
use super::classify::Cacheable;
use super::job::Shared;
use super::ninja::Edge;
use super::{remote::Mirror, toolchain};
use crate::core::cache_namespace::{ActionNames, Namespace, Stores};
use crate::core::hash::Sha256;
use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(super) const FORMAT: &str = "cmake-v1";

// One graph may use different drivers for C and C++, and a separate
// archiver. Keep each set of tools open for the duration of the build.
pub(super) struct Pool {
    pub root: PathBuf,
    pub single_pass: bool,
    pub mirror: Arc<Mirror>,
    stores: Mutex<HashMap<Namespace, Arc<Store>>>,
}

impl Pool {
    pub fn new(root: PathBuf, single_pass: bool) -> Self {
        Self {
            root,
            single_pass,
            mirror: Arc::default(),
            stores: Mutex::default(),
        }
    }

    pub fn select(
        &self,
        shared: &Shared<'_>,
        edge: &Edge,
        plan: &Cacheable,
    ) -> Result<Option<Arc<Store>>> {
        let Some(namespace) = scope(shared, edge, plan) else {
            return Ok(None);
        };
        let mut open = self.stores.lock().unwrap();
        if let Some(store) = open.get(&namespace) {
            return Ok(Some(store.clone()));
        }
        let Stores { cas, ac } = namespace.open(&self.root, ActionNames::Digest)?;
        let store = Arc::new(Store {
            namespace: namespace.clone(),
            cas,
            ac,
            mirror: self.mirror.clone(),
        });
        open.insert(namespace, store.clone());
        Ok(Some(store))
    }
}

fn scope(shared: &Shared<'_>, edge: &Edge, plan: &Cacheable) -> Option<Namespace> {
    let mut target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    if let Some(driver) = &plan.driver {
        if let Some(triple) = shared
            .hasher
            .probes
            .once(format!("machine:{driver:?}"), || {
                toolchain::output_of(driver, &["-dumpmachine"])
            })
        {
            target = triple;
        }
    }
    let mut tools = Vec::new();
    for tool in &plan.programs {
        tools.push(toolchain::tool_identity(tool, shared.hasher)?);
    }
    if edge.command.contains("=native") {
        tools.push(shared.hasher.probes.once("cmake:cpu".into(), || {
            let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
            let features: Vec<_> = info
                .lines()
                .filter(|s| {
                    s.starts_with("flags")
                        || s.starts_with("Features")
                        || s.starts_with("model name")
                })
                .collect();
            (!features.is_empty()).then(|| Sha256::digest(features.join("\n").as_bytes()))
        })?);
    }
    Namespace::new(
        &format!("{FORMAT}-{target}"),
        &Sha256::digest(tools.join("\n").as_bytes()),
    )
    .ok()
}
