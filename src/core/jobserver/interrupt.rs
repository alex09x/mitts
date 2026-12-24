/*
 * Mitts Build — Rust-first build and package tooling with shared artifact cache
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/mitts
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Ends a system call that waits too long.
//!
//! The pipe of an outer build is shared with all its jobs, and its descriptors may block. When
//! another job takes the last token between `poll` and `read`, `read` waits for the next one,
//! which may never come: the outer build may wait for this very process, or for another that
//! waits for a lock held here. A signal ends the call. The thread that reads is the one that
//! wants the token, so none is taken for a job that has ended.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

/// Ignored unless a program asks for it, so nobody else sends or expects it here.
const SIGNAL: libc::c_int = libc::SIGURG;

/// The signal is sent again until the call has ended: the first may come before it began.
const AGAIN: Duration = Duration::from_millis(5);

struct Call {
    id: u64,
    thread: libc::pthread_t,
    until: Instant,
}

static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());
static CHANGED: Condvar = Condvar::new();

fn calls() -> MutexGuard<'static, Vec<Call>> {
    CALLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes the call off the list. The list is locked while a signal is sent, so none is sent to
/// the thread after this.
struct Ended(u64);

impl Drop for Ended {
    fn drop(&mut self) {
        calls().retain(|call| call.id != self.0);
    }
}

/// Runs `call`. A system call that waits in it longer than `limit` fails with `EINTR`. `None`
/// where that cannot be done, and then nothing is called: a program that has Mitts as a library
/// may handle the signal itself.
pub(super) fn within<T>(limit: Duration, call: impl FnOnce() -> T) -> Option<T> {
    static WATCHED: Once = Once::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !ends_a_call() {
        return None;
    }
    let _open = Unblocked::new()?;
    WATCHED.call_once(|| {
        std::thread::spawn(watch);
    });
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    calls().push(Call {
        id,
        thread: unsafe { libc::pthread_self() },
        until: Instant::now() + limit,
    });
    let _ended = Ended(id);
    CHANGED.notify_one();
    Some(call())
}

extern "C" fn nothing(_: libc::c_int) {}

/// Sees to it that the signal does nothing but end a system call: as long as nobody handles it,
/// it is ignored and ends none.
fn ends_a_call() -> bool {
    let nothing = nothing as extern "C" fn(libc::c_int) as usize;
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(SIGNAL, std::ptr::null(), &mut now) != 0 {
            return false;
        }
        if now.sa_sigaction == nothing {
            return true;
        }
        // Somebody who ignores or handles it has set that for the whole program.
        if now.sa_sigaction != libc::SIG_DFL {
            return false;
        }
        // Without `SA_RESTART` the interrupted call is not taken up again.
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = nothing;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(SIGNAL, &action, std::ptr::null_mut()) == 0
    }
}

/// The signal reaches this thread, also when the program that started Mitts had blocked it.
struct Unblocked(libc::sigset_t);

impl Unblocked {
    fn new() -> Option<Self> {
        unsafe {
            let mut signal: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut signal);
            libc::sigaddset(&mut signal, SIGNAL);
            let changed = libc::pthread_sigmask(libc::SIG_UNBLOCK, &signal, &mut before) == 0;
            changed.then_some(Self(before))
        }
    }
}

impl Drop for Unblocked {
    fn drop(&mut self) {
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut()) };
    }
}

fn watch() {
    let mut calls = calls();
    loop {
        let now = Instant::now();
        for call in calls.iter_mut().filter(|call| call.until <= now) {
            unsafe { libc::pthread_kill(call.thread, SIGNAL) };
            call.until = now + AGAIN;
        }
        let next = calls.iter().map(|call| call.until).min();
        calls = match next {
            Some(next) => {
                let waited = CHANGED.wait_timeout(calls, next.saturating_duration_since(now));
                waited.unwrap_or_else(|e| e.into_inner()).0
            }
            None => CHANGED.wait(calls).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipe nobody writes to.
    fn read_ends() -> Option<bool> {
        let mut ends = [0; 2];
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let mut byte = 0u8;
        let read = || unsafe { libc::read(ends[0], (&raw mut byte).cast(), 1) };
        let ended = within(Duration::from_millis(10), read);
        let interrupted = std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
        for end in ends {
            unsafe { libc::close(end) };
        }
        ended.map(|read| read == -1 && interrupted)
    }

    #[test]
    fn a_read_ends_in_a_thread_that_blocks_the_signal() {
        let is_blocked = || unsafe {
            let mut now: libc::sigset_t = std::mem::zeroed();
            libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut now);
            libc::sigismember(&now, SIGNAL) == 1
        };
        assert_eq!(read_ends(), Some(true));
        assert!(!is_blocked());
        std::thread::spawn(move || {
            unsafe {
                let mut signal: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut signal);
                libc::sigaddset(&mut signal, SIGNAL);
                libc::pthread_sigmask(libc::SIG_BLOCK, &signal, std::ptr::null_mut());
            }
            assert_eq!(read_ends(), Some(true));
            assert!(is_blocked());
        })
        .join()
        .unwrap();
    }
}
