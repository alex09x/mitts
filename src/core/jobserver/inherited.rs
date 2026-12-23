/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Jobs under a job server that another process runs: Cargo, GNU make or an outer Mitts, when
//! a build script or a recipe calls `mitts`.
//!
//! That process counts this one as a running job, so one job runs here without a token and each
//! further one with a token. A token may never come: `cargo build -j1` has none to give while
//! it waits for its build script. So a job waits for a token and for this process's own place
//! at once. It used to wait for a token alone, and a build with two crates that do not depend
//! on each other never ended there.

use super::{JobToken, JobserverPool, TOKENS_ACQUIRED};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};

/// How long to wait for a token before looking whether the own place is free again.
const LOOK_AGAIN_MS: u32 = 20;

/// This process's own place while a job has it: free again (`true`) once the job is done.
pub struct ImplicitJobGuard<'a>(pub(crate) &'a AtomicBool);

impl Drop for ImplicitJobGuard<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What a running job holds: this process's own place or a token, and neither when nothing
/// limits the jobs.
pub type JobPlace<'a> = (Option<ImplicitJobGuard<'a>>, Option<JobToken<'a>>);

impl JobserverPool {
    /// Waits for a place for one more job: under an inherited job server this process's own
    /// (`own`, `true` while it is free) or a token, whichever is free first, else a token.
    pub fn acquire_place<'a>(&'a self, own: &'a AtomicBool) -> Result<JobPlace<'a>> {
        if !self.has_implicit_token() {
            return Ok((None, self.acquire_token()?));
        }
        loop {
            let taken = own.compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst);
            if taken.is_ok() {
                return Ok((Some(ImplicitJobGuard(own)), None));
            }
            if let Some(token) = self.resolve_lazy().inherited_token(Some(LOOK_AGAIN_MS))? {
                return Ok((None, Some(token)));
            }
        }
    }

    /// A token of the inherited job server. `None` when there is no such server, or when no
    /// token came within `ms` milliseconds; without `ms` it waits as long as it takes.
    pub(super) fn inherited_token(&self, ms: Option<u32>) -> Result<Option<JobToken<'_>>> {
        let Some(byte) = self.inherited_byte(ms)? else {
            return Ok(None);
        };
        TOKENS_ACQUIRED.fetch_add(1, Ordering::Relaxed);
        Ok(Some(JobToken {
            pool: self,
            byte,
            slot_lock: None,
        }))
    }

    #[cfg(unix)]
    fn inherited_byte(&self, ms: Option<u32>) -> Result<Option<u8>> {
        use super::unit_share::{try_read_token, wait_readable};
        let Self::Inherited {
            read_fd: Some(fd), ..
        } = self
        else {
            return Ok(None);
        };
        // A negative time is no limit.
        let limit = ms.map_or(-1, |ms| ms as std::os::raw::c_int);
        loop {
            let byte = match wait_readable(*fd, limit) {
                // Without a limit it may as well wait in `read`.
                true if ms.is_none() => try_read_token(*fd)?,
                true => take(*fd)?,
                false => None,
            };
            if byte.is_some() || ms.is_some() {
                return Ok(byte);
            }
        }
    }

    #[cfg(windows)]
    fn inherited_byte(&self, ms: Option<u32>) -> Result<Option<u8>> {
        let Self::Inherited { sem: Some(sem), .. } = self else {
            return Ok(None);
        };
        let came = sem
            .acquire_within(ms)
            .map_err(|e| anyhow::anyhow!("Failed to acquire jobserver token: {e}"))?;
        Ok(came.then_some(b'|'))
    }

    #[cfg(not(any(unix, windows)))]
    fn inherited_byte(&self, _ms: Option<u32>) -> Result<Option<u8>> {
        Ok(None)
    }
}

/// Reads the token that was there a moment ago. `None` when another job was faster, also where
/// `read` would wait for the next one.
#[cfg(unix)]
fn take(fd: std::os::raw::c_int) -> Result<Option<u8>> {
    use super::unit_share::{is_nonblocking, try_read_token};
    if is_nonblocking(fd) {
        return try_read_token(fd);
    }
    let limit = std::time::Duration::from_millis(LOOK_AGAIN_MS.into());
    let read = super::interrupt::within(limit, || try_read_token(fd));
    read.unwrap_or_else(|| {
        // Such a read could wait for ever: the build goes on with its own place alone.
        std::thread::sleep(limit);
        Ok(None)
    })
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    /// A job server without a free token, as this process inherits it, and what gives it one.
    #[cfg(unix)]
    fn empty_server(dir: &std::path::Path) -> (JobserverPool, impl Fn()) {
        use std::io::Write;
        let fifo = dir.join("pool");
        let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let pool = JobserverPool::from_auth(&format!("fifo:{}", fifo.display()));
        let give = move || {
            let mut fifo = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
            fifo.write_all(b"+").unwrap();
        };
        (pool, give)
    }

    #[cfg(windows)]
    fn empty_server(_dir: &std::path::Path) -> (JobserverPool, impl Fn()) {
        use super::super::windows::{fresh_name, Semaphore};
        let name = fresh_name();
        let server = Semaphore::create(&name, 1).unwrap();
        server.acquire_within(None).unwrap();
        let pool = JobserverPool::from_auth(&name);
        (pool, move || server.release().unwrap())
    }

    /// Another job takes the token between `poll` and `read`, and gives it back only after this
    /// build has ended.
    #[cfg(unix)]
    #[test]
    fn a_job_that_lost_the_race_in_a_blocking_pipe_goes_on() {
        let mut ends = [0; 2];
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let [read, write] = ends;
        let inherited = || JobserverPool::Inherited {
            auth: format!("{read},{write}"),
            read_fd: Some(read),
            write_fd: Some(write),
            owned: false,
        };
        // The token is gone when `read` begins.
        for _ in 0..3 {
            assert_eq!(take(read).unwrap(), None);
        }

        // A job that takes it and gives it back all the time.
        let token = *b"+";
        let give = || assert_eq!(unsafe { libc::write(write, token.as_ptr().cast(), 1) }, 1);
        give();
        let own = AtomicBool::new(false);
        let (pool, busy) = (inherited(), AtomicBool::new(true));
        std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                let pool = inherited();
                while busy.load(Ordering::SeqCst) {
                    drop(pool.inherited_token(None).unwrap());
                }
                // Now for good.
                std::mem::forget(pool.inherited_token(None).unwrap());
            });
            for _ in 0..500 {
                let (place, token) = pool.acquire_place(&own).unwrap();
                assert!(place.is_none() && token.is_some());
            }
            busy.store(false, Ordering::SeqCst);
            other.join().unwrap();
            own.store(true, Ordering::SeqCst);
            assert!(pool.acquire_place(&own).unwrap().0.is_some());
        });
        drop(pool);

        // The next build gets the token, once.
        give();
        let next = inherited();
        let first = next.inherited_token(Some(1000)).unwrap();
        assert!(first.is_some());
        assert!(next.inherited_token(Some(50)).unwrap().is_none());
        std::mem::forget(first);
        for end in ends {
            unsafe { libc::close(end) };
        }
    }

    /// The second job got nothing but a token before, and `cargo build -j1` has none.
    #[test]
    fn jobs_take_turns_on_the_own_place_while_no_token_comes() {
        let temp = tempfile::tempdir().unwrap();
        let (pool, give) = empty_server(temp.path());
        let own = AtomicBool::new(true);
        let (first, token) = pool.acquire_place(&own).unwrap();
        assert!(first.is_some() && token.is_none());

        std::thread::scope(|scope| {
            let (done, second) = channel();
            let (pool, own) = (&pool, &own);
            scope.spawn(move || done.send(pool.acquire_place(own).unwrap()));
            let early = second.recv_timeout(Duration::from_millis(100));
            assert!(matches!(early, Err(RecvTimeoutError::Timeout)));
            drop(first);
            let (place, token) = second.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(place.is_some() && token.is_none());

            // With a token two jobs run at once, and it goes back after the second.
            give();
            for _ in 0..2 {
                let (other, token) = pool.acquire_place(own).unwrap();
                assert!(other.is_none() && token.is_some());
            }
        });
    }
}
