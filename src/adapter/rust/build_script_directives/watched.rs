/*
 * Mitts Build — watched build script environment inputs
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::core::hash::Sha256;
use std::collections::HashMap;

pub(super) fn hash(
    hasher: &mut Sha256,
    names: &[String],
    watched: Option<&HashMap<String, String>>,
) {
    if let Some(watched) = watched {
        let mut names = names.iter().collect::<Vec<_>>();
        names.sort();
        names.dedup();
        for name in names {
            hasher.update(b"watched-env:");
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            match watched.get(name) {
                Some(value) => {
                    hasher.update(&[1]);
                    hasher.update(&(value.len() as u64).to_le_bytes());
                    hasher.update(value.as_bytes());
                }
                None => hasher.update(&[0]),
            }
        }
    }
}
