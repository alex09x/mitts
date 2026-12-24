/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Native files that rustc and the linker read without a word about it.
//!
//! A build script names a library, `rustc-link-search=/opt/openssl/lib` and
//! `rustc-link-lib=static=ssl`, and rustc copies it into the crate or leaves it to the program.
//! When somebody builds another `libssl.a` in that place, the script prints what it printed
//! before, and rustc does not list the library among the files it has read. So a crate came out
//! of the cache with the old one inside, even after `mitts clean`.
//!
//! What is asked for comes from four places: the script, the Rust flags, `#[link]` attributes
//! ([`attributes`]) and the crates a program is linked with. One may name the library and another
//! the directory, so they are put together first ([`build`]). Then every file that could be meant
//! counts, in every directory ([`Request::search`]): which one is taken depends on the linker,
//! and a guess that is wrong once links an old library.

use std::sync::{Mutex, MutexGuard};

pub(crate) mod attributes;
pub mod build;
mod leads;
mod library;
mod listings;
mod records;
mod request;
mod search;
mod source;

pub(crate) use library::Library;

/// The state of a file that is not there, as the no-change check knows it.
const MISSING: &str = "<missing>";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests;
