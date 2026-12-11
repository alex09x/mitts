/*
 * Mitts Link — Scoped archive member readers and parsers
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::File;
use std::ops::Range;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread::{self, Scope, ScopedJoinHandle};

use super::{ArchiveFile, FileMember, InputFile};
use crate::object::Object;

pub struct PreparedMember<'a> {
    pub number: usize,
    result: Preparation<'a>,
}

enum Preparation<'a> {
    Ready(Option<Object<'a>>),
    Pending(Receiver<Option<Object<'a>>>),
}

impl<'a> PreparedMember<'a> {
    pub fn finish(self) -> Option<Object<'a>> {
        match self.result {
            Preparation::Ready(object) => object,
            Preparation::Pending(reply) => reply.recv().ok().flatten(),
        }
    }
}

pub struct MemberPool<'scope, 'env, 'a: 'scope> {
    scope: &'scope Scope<'scope, 'env>,
    workers: Vec<Worker<'scope, 'a>>,
    started: bool,
    pub width: usize,
    // Raw member bytes across batches. The readers also bound their probes.
    pub budget: usize,
}

struct Worker<'scope, 'a> {
    queue: SyncSender<Job<'a>>,
    thread: ScopedJoinHandle<'scope, ()>,
}

struct Job<'a> {
    file: Arc<File>,
    slot: &'a OnceLock<FileMember>,
    range: Range<usize>,
    keep_rustc: bool,
    reply: SyncSender<Option<Object<'a>>>,
}

impl<'scope, 'env, 'a: 'scope> MemberPool<'scope, 'env, 'a> {
    pub fn new(scope: &'scope Scope<'scope, 'env>) -> Self {
        let width = if cfg!(unix) {
            thread::available_parallelism()
                .map_or(1, |available| available.get())
                .min(8)
        } else {
            1
        };
        Self {
            scope,
            workers: Vec::new(),
            started: false,
            width,
            budget: 64 * 1024 * 1024,
        }
    }

    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        for _ in 1..self.width {
            let (queue, jobs) = mpsc::sync_channel::<Job<'a>>(3);
            let thread = thread::Builder::new().spawn_scoped(self.scope, move || {
                for job in jobs {
                    let object = prepare(&job.file, job.slot, job.range, job.keep_rustc);
                    let _ = job.reply.send(object);
                }
            });
            if let Ok(thread) = thread {
                self.workers.push(Worker { queue, thread });
            }
        }
    }

    pub fn prepare(
        &mut self,
        input: &'a InputFile,
        file: &mut ArchiveFile<'_>,
        count: usize,
        candidates: &[(usize, Range<usize>)],
        keep_rustc: bool,
    ) -> Vec<PreparedMember<'a>> {
        self.start();
        if self.workers.is_empty() {
            return Vec::new();
        }
        let Ok(file) = file
            .opened()
            .and_then(|file| file.try_clone().map_err(super::io_error))
        else {
            return Vec::new();
        };
        let file = Arc::new(file);
        let slots = input.member_slots(count);
        let mut ready = Vec::with_capacity(candidates.len());
        // Return the first member as soon as it is ready. Other results are
        // needed only if and when the ordered archive scan reaches them.
        for (index, (number, range)) in candidates[1..].iter().enumerate() {
            let (reply, answer) = mpsc::sync_channel(1);
            let job = Job {
                file: Arc::clone(&file),
                slot: &slots[*number],
                range: range.clone(),
                keep_rustc,
                reply,
            };
            if self.workers[index % self.workers.len()]
                .queue
                .try_send(job)
                .is_ok()
            {
                self.budget -= range.len();
                ready.push(PreparedMember {
                    number: *number,
                    result: Preparation::Pending(answer),
                });
            }
        }
        let (number, range) = &candidates[0];
        self.budget -= range.len();
        let object = prepare(&file, &slots[*number], range.clone(), keep_rustc);
        ready.push(PreparedMember {
            number: *number,
            result: Preparation::Ready(object),
        });
        ready
    }
}

impl Drop for MemberPool<'_, '_, '_> {
    fn drop(&mut self) {
        for Worker { queue, thread } in self.workers.drain(..) {
            drop(queue);
            let _ = thread.join();
        }
    }
}

fn prepare<'a>(
    file: &File,
    slot: &'a OnceLock<FileMember>,
    range: Range<usize>,
    keep_rustc: bool,
) -> Option<Object<'a>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        let data = match slot.get() {
            Some(data) => data,
            None => {
                // A sparse probe can be followed by a read of the whole member.
                let mut remaining = range.len().saturating_mul(2).saturating_add(64);
                let loaded = FileMember::read(range, keep_rustc, None, |offset, buffer| {
                    remaining = remaining
                        .checked_sub(buffer.len())
                        .ok_or("archive read preparation exceeded its I/O allowance")?;
                    file.read_exact_at(buffer, offset as u64)
                        .map_err(super::io_error)
                })
                .ok()?;
                slot.get_or_init(|| loaded)
            }
        };
        data.parse_for_preparation(keep_rustc).ok()
    }
    #[cfg(not(unix))]
    {
        let _ = (file, slot, range, keep_rustc);
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_first_archive_member_is_ready_before_other_reads_finish() {
        let path = std::env::temp_dir().join(format!("mitts-link-pending-{}", std::process::id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.set_len(3).unwrap();
        fs::remove_file(&path).unwrap();
        let metadata = file.metadata().unwrap();
        let input = InputFile::new(path.clone(), Default::default());
        let mut archive = ArchiveFile::new(file, &path, &metadata, 3, None);

        thread::scope(|scope| {
            let mut pool = MemberPool::new(scope);
            pool.started = true;
            let (unavailable, stalled_jobs) = mpsc::sync_channel::<Job<'_>>(0);
            let (release_stalled, stalled) = mpsc::channel();
            let stalled_thread = scope.spawn(move || {
                stalled.recv().unwrap();
                assert!(stalled_jobs.try_recv().is_err());
            });
            pool.workers.push(Worker {
                queue: unavailable,
                thread: stalled_thread,
            });
            let (queue, jobs) = mpsc::sync_channel::<Job<'_>>(1);
            let (release, blocked) = mpsc::channel();
            let thread = scope.spawn(move || {
                let job = jobs.recv().unwrap();
                blocked.recv().unwrap();
                job.reply
                    .send(Some(Object {
                        header: Default::default(),
                        sections: Vec::new(),
                        symbols: Vec::new(),
                        relocations: Default::default(),
                        groups: Vec::new(),
                    }))
                    .unwrap_or_else(|_| panic!("prepared member was dropped"));
            });
            pool.workers.push(Worker { queue, thread });

            let (submitted, submission) = mpsc::channel();
            let watchdog = scope.spawn(move || {
                let completed = submission.recv_timeout(Duration::from_secs(10)).is_ok();
                let _ = release_stalled.send(());
                let _ = release.send(());
                completed
            });
            let budget = pool.budget;
            let mut batch = pool.prepare(
                &input,
                &mut archive,
                3,
                &[(0, 0..1), (1, 1..2), (2, 2..3)],
                false,
            );
            let _ = submitted.send(());
            assert!(
                watchdog.join().unwrap(),
                "speculative jobs delayed the first member"
            );
            assert_eq!(batch.len(), 2);
            assert_eq!(pool.budget, budget - 2);
            let first = batch.iter().position(|member| member.number == 0).unwrap();
            assert!(batch.swap_remove(first).finish().is_none());
            let pending = batch.pop().unwrap();
            assert_eq!(pending.number, 2);
            assert!(pending.finish().is_some());
        });
    }
}
