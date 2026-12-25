/*
 * Mitts Build — build script compile identity
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{watched, BuildScriptDirectives};
use crate::core::hash::{bytes_to_hex, Sha256};
use std::path::Path;

impl BuildScriptDirectives {
    /// Computes a canonical hash of all compile-affecting directives (cfgs, flags, link libs/args/searches, envs).
    pub fn compute_compile_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"directives_compile_view_v1:\n");

        let mut cfgs = self.cfgs.clone();
        cfgs.sort();
        cfgs.dedup();
        for c in cfgs {
            hasher.update(b"cfg:");
            hasher.update(c.as_bytes());
            hasher.update(b"\n");
        }

        let mut check_cfgs = self.check_cfgs.clone();
        check_cfgs.sort();
        check_cfgs.dedup();
        for cc in check_cfgs {
            hasher.update(b"check-cfg:");
            hasher.update(cc.as_bytes());
            hasher.update(b"\n");
        }

        let mut flags = self.flags.clone();
        flags.sort();
        flags.dedup();
        for f in flags {
            hasher.update(b"flag:");
            hasher.update(f.as_bytes());
            hasher.update(b"\n");
        }

        let mut link_libs = self.link_libs.clone();
        link_libs.sort();
        link_libs.dedup();
        for l in link_libs {
            hasher.update(b"link-lib:");
            hasher.update(l.as_bytes());
            hasher.update(b"\n");
        }

        let mut link_args = self.link_args.clone();
        link_args.sort();
        link_args.dedup();
        for a in link_args {
            hasher.update(b"link-arg:");
            hasher.update(a.as_bytes());
            hasher.update(b"\n");
        }
        for (scope, a) in &self.scoped_link_args {
            hasher.update(b"link-arg-");
            hasher.update(scope.as_bytes());
            hasher.update(b":");
            hasher.update(a.as_bytes());
            hasher.update(b"\n");
        }

        let mut sorted_envs: Vec<_> = self.envs.iter().collect();
        sorted_envs.sort_by_key(|(k, _)| *k);
        for (k, v) in sorted_envs {
            let out_dir = self.out_dir.as_ref().map(|dir| dir.to_string_lossy());
            let out_dir = out_dir.filter(|dir| v.contains(dir.as_ref()));
            // A script may also print `<OUT_DIR>` itself.
            hasher.update(match out_dir {
                Some(_) => b"env-path:".as_slice(),
                None => b"env:",
            });
            hasher.update(k.as_bytes());
            hasher.update(b"=");
            let norm_v = out_dir.map(|dir| v.replace(dir.as_ref(), "<OUT_DIR>"));
            hasher.update(norm_v.as_ref().unwrap_or(v).as_bytes());
            hasher.update(b"\n");
        }
        // A watched input may affect generated files even when the script emits
        // no rustc-env directive. Keep it in the action identity without passing
        // it to rustc as if it were script output.
        watched::hash(
            &mut hasher,
            &self.rerun_if_env_changed,
            self.watched_env.as_ref(),
        );

        // A library in the package is the same wherever the package is: the contents of what
        // is linked are in the key as well (`native_inputs`).
        let package = self.places.as_ref().and_then(|places| places.package());
        let known = [
            (self.out_dir.as_deref(), "<OUT_DIR>"),
            (package, "<PACKAGE>"),
        ];
        let mut norm_searches = Vec::new();
        for s in &self.link_searches {
            let path = Path::new(s);
            let norm = known.iter().find_map(|(dir, name)| {
                let inside = path.strip_prefix((*dir)?).ok()?;
                Some(match inside.as_os_str().is_empty() {
                    true => name.to_string(),
                    false => format!("{name}/{}", inside.display()),
                })
            });
            norm_searches.push(norm.unwrap_or_else(|| s.clone()));
        }
        norm_searches.sort();
        norm_searches.dedup();
        for s in norm_searches {
            hasher.update(b"link-search:");
            hasher.update(s.as_bytes());
            hasher.update(b"\n");
        }

        // An override replaces the script, so whatever it sets is the whole input: the
        // `DEP_<LINKS>_*` metadata it hands to dependents too. A registry dependent hashes
        // no config files, so without this a metadata-only change would be a false hit.
        if self.overridden {
            hasher.update(b"override:");
            hasher.update(self.links.as_deref().unwrap_or("").as_bytes());
            hasher.update(b"\n");
            let mut metadata: Vec<_> = self.metadata.iter().collect();
            metadata.sort();
            for (k, v) in metadata {
                hasher.update(b"metadata:");
                hasher.update(k.as_bytes());
                hasher.update(b"=");
                hasher.update(v.as_bytes());
                hasher.update(b"\n");
            }
        }

        bytes_to_hex(&hasher.finalize())
    }
}
