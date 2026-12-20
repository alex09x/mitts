// Mitts Build — select shared or private stores for a Rust build..
// Copyright (c) 2026 Alexander Panasenko
// Contact: alex@prod.codes
// Author: https://prod.codes/about/
// Project: https://github.com/alex09x/mitts
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{EffectivePlanExplanation, RustBuildOptions, Stores};
use crate::core::cache_namespace::{ActionNames, Namespace};
use crate::core::{ActionCache, ContentAddressedStore};
use anyhow::Result;
use std::path::Path;

/// Host tools run here even when a build produces code for a different machine.
pub(super) fn open(
    opt: &RustBuildOptions,
    explanation: &EffectivePlanExplanation,
    cache_root: &Path,
) -> Result<(Stores, Option<Stores>)> {
    let tc = &explanation.toolchain;
    let target = super::super::key_flags::resolve_effective_target_triple(opt, tc);
    let host = tc.target_triple.as_deref().unwrap_or("unknown");
    let selected = if opt.no_cache {
        let private = crate::core::ephemeral_store::create(cache_root)?;
        Stores {
            ac: ActionCache::new(private.join("actions"))?,
            cas: ContentAddressedStore::new(private)?,
        }
    } else {
        Namespace::for_version(&target, &tc.version).open(cache_root, ActionNames::HashKey)?
    };
    let host_store = (!opt.no_cache && host != target)
        .then(|| Namespace::for_version(host, &tc.version).open(cache_root, ActionNames::HashKey))
        .transpose()?;
    Ok((selected, host_store))
}
