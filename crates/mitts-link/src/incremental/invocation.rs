/*
 * Mitts Link — Identity of inputs and invocation for incremental layout reuse
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::File;
use std::io::Read;
use std::sync::OnceLock;
use std::thread;

use blake3::Hasher;

use crate::input::InputEntry;
use crate::options::Options;

use super::state::Proof;

pub(crate) fn prefetch_identity<T>(state_len: usize, work: impl FnOnce() -> T) -> T {
    const PARALLEL_STATE_MIN_BYTES: usize = 512 * 1024;
    if state_len < PARALLEL_STATE_MIN_BYTES
        || thread::available_parallelism().map_or(true, |count| count.get() == 1)
    {
        return work();
    }

    // Verification and a fallback link can both proceed until they need the digest.
    thread::scope(|scope| {
        let identity = thread::Builder::new()
            .spawn_scoped(scope, linker_identity)
            .ok();
        let result = work();
        if let Some(identity) = identity {
            let _ = identity.join();
        }
        result
    })
}

pub(super) fn fingerprint(options: &Options, files: &[Proof]) -> Option<[u8; 32]> {
    let mut hasher = Hasher::new();
    hasher.update(linker_identity()?);
    field(
        &mut hasher,
        std::env::current_dir().ok()?.as_os_str().as_encoded_bytes(),
    );
    field(&mut hasher, options.entry.as_bytes());
    hasher.update(&[
        u8::from(options.gc_sections),
        u8::from(options.interpreter.is_some()),
        u8::from(options.shared.is_some()),
        u8::from(options.reserve_section_space),
        u8::from(options.inputs.export_dynamic),
    ]);
    field(
        &mut hasher,
        options.interpreter.as_deref().unwrap_or_default(),
    );
    if let Some((new_dtags, path)) = &options.inputs.runtime_path {
        field(&mut hasher, if *new_dtags { b"RUNPATH" } else { b"RPATH" });
        field(&mut hasher, path);
    }
    if let Some(shared) = &options.shared {
        field(&mut hasher, shared.soname.as_deref().unwrap_or_default());
        field(
            &mut hasher,
            shared
                .exports
                .digest()
                .map_or(&[], |digest| digest.as_slice()),
        );
        hasher.update(&[
            u8::from(shared.require_defined),
            u8::from(shared.require_version_definitions),
        ]);
    }
    hash_entries(&mut hasher, &options.inputs.entries);
    for (input, proof) in options.inputs.files.iter().zip(files) {
        hasher.update(&[
            u8::from(input.mode.as_needed),
            u8::from(input.mode.static_only),
        ]);
        if !proof.relocatable {
            field(&mut hasher, input.path.as_os_str().as_encoded_bytes());
        } else {
            // Relocatable object paths affect diagnostics, not output bytes.
            field(&mut hasher, b"");
        }
    }
    Some(*hasher.finalize().as_bytes())
}

fn linker_identity() -> Option<&'static [u8; 32]> {
    static LINKER: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    LINKER.get_or_init(linker_digest).as_ref()
}

fn hash_entries(hasher: &mut Hasher, entries: &[InputEntry]) {
    hasher.update(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        match entry {
            InputEntry::File(index) => {
                hasher.update(&[0]);
                hasher.update(&(*index as u64).to_le_bytes());
            }
            InputEntry::Group(inner) => {
                hasher.update(&[1]);
                hash_entries(hasher, inner);
            }
        }
    }
}

pub(super) fn field(hasher: &mut Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn linker_digest() -> Option<[u8; 32]> {
    #[cfg(target_os = "linux")]
    let mut file = File::open("/proc/self/exe").ok()?;
    #[cfg(not(target_os = "linux"))]
    let mut file = File::open(std::env::current_exe().ok()?).ok()?;
    let mut hasher = Hasher::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).ok()?;
        if count == 0 {
            return Some(*hasher.finalize().as_bytes());
        }
        hasher.update(&buffer[..count]);
    }
}
