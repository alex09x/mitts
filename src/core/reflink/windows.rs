/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Block cloning on Windows (ReFS, Dev Drive): `FSCTL_DUPLICATE_EXTENTS_TO_FILE` shares the
//! source's clusters with a new file, which stays independent of the source afterwards: a
//! copy-on-write clone, the Windows counterpart of `clonefile` and `FICLONE` (#340). NTFS
//! and FAT refuse the request and the caller falls back to a hard link or a copy.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;
const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x0200;
/// A request may clone less than 4 GiB; 1 GiB is a multiple of every cluster size.
const CHUNK: u64 = 1 << 30;

#[repr(C)]
struct DuplicateExtentsData {
    file_handle: *mut c_void,
    source_file_offset: i64,
    target_file_offset: i64,
    byte_count: i64,
}

#[link(name = "kernel32")]
extern "system" {
    fn DeviceIoControl(
        device: *mut c_void,
        code: u32,
        in_buffer: *const c_void,
        in_size: u32,
        out_buffer: *mut c_void,
        out_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetVolumePathNameW(file_name: *const u16, volume_path: *mut u16, length: u32) -> i32;
    fn GetDiskFreeSpaceW(
        root: *const u16,
        sectors_per_cluster: *mut u32,
        bytes_per_sector: *mut u32,
        free_clusters: *mut u32,
        total_clusters: *mut u32,
    ) -> i32;
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The cluster size of the volume holding `path`.
fn cluster_size(path: &Path) -> Option<u64> {
    let name = wide(path);
    let mut root = vec![0u16; 1024];
    if unsafe { GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    let ok = unsafe { GetDiskFreeSpaceW(root.as_ptr(), &mut spc, &mut bps, &mut free, &mut total) };
    let size = u64::from(spc) * u64::from(bps);
    (ok != 0 && size > 0).then_some(size)
}

/// Clones `src` into the new file `dst`; `false` (and no `dst`) when the volume cannot.
pub(super) fn clone_file(src: &Path, dst: &Path) -> bool {
    let Ok(source) = File::open(src) else {
        return false;
    };
    let Ok(meta) = source.metadata() else {
        return false;
    };
    // A sparse source needs a sparse target; such artifacts are rare, so copy them.
    if meta.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0 {
        return false;
    }
    let len = meta.len();
    let Some(cluster) = dst.parent().and_then(cluster_size) else {
        return false;
    };
    let Ok(target) = OpenOptions::new().write(true).create_new(true).open(dst) else {
        return false;
    };
    // The target spans whole clusters while they are cloned, then is cut to the source's size.
    let rounded = len.div_ceil(cluster) * cluster;
    let cloned = target.set_len(rounded).is_ok()
        && duplicate(&source, &target, rounded)
        && target.set_len(len).is_ok();
    drop(target);
    if !cloned {
        let _ = std::fs::remove_file(dst);
    }
    cloned
}

/// Duplicates the first `rounded` bytes (a whole number of clusters) in requests of at
/// most [`CHUNK`].
fn duplicate(source: &File, target: &File, rounded: u64) -> bool {
    let mut offset = 0u64;
    while offset < rounded {
        let count = CHUNK.min(rounded - offset);
        let request = DuplicateExtentsData {
            file_handle: source.as_raw_handle() as *mut c_void,
            source_file_offset: offset as i64,
            target_file_offset: offset as i64,
            byte_count: count as i64,
        };
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                target.as_raw_handle() as *mut c_void,
                FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                &request as *const DuplicateExtentsData as *const c_void,
                std::mem::size_of::<DuplicateExtentsData>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return false;
        }
        offset += count;
    }
    true
}
