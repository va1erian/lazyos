//! Requests queued on a slow but live daemon. Path operations queue on the
//! provider's slot now, not on a mount table, so a request may wait for
//! others ahead of it longer than its own budget. That wait must neither
//! fail it while the daemon keeps answering nor count toward the daemon's
//! death: before, a request that took the slot late timed out on what was
//! left of its budget, and two of them had the provider declared dead.
//!
//! Requests ahead are stood in for by [`test_hook::hold_queued`]; each takes
//! 600 ticks (6 s) of the fake clock to answer, and so does the request
//! under test: well inside its own 10 s, past what the queue left of it.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::*;
use crate::fs as vfsapi;

/// Requests still ahead of the one under test.
static AHEAD: AtomicU32 = AtomicU32::new(0);
/// Looks the daemon took at the request under test so far.
static LOOKS: AtomicU32 = AtomicU32::new(0);

const STEP: u64 = 300;

/// The slow daemon: a request ahead is answered 600 ticks on; the request
/// under test is answered at the third look, 600 ticks after it was taken.
fn slow(index: usize) {
    if test_hook::held_queued(index) {
        test_hook::advance(2 * STEP);
        let left = AHEAD.fetch_sub(1, Ordering::Relaxed).saturating_sub(1);
        test_hook::finish_held(index, left > 0);
        return;
    }
    if LOOKS.fetch_add(1, Ordering::Relaxed) < 2 {
        test_hook::advance(STEP);
        return;
    }
    LOOKS.store(0, Ordering::Relaxed);
    serve(index);
}

/// Put `ahead` requests in front of the next one.
fn queue_ahead(index: usize, ahead: u32) {
    LOOKS.store(0, Ordering::Relaxed);
    AHEAD.store(ahead, Ordering::Relaxed);
    test_hook::hold_queued(index);
}

pub fn queued_requests_outwait_a_slow_daemon() -> Result<(), String> {
    run(Mode::Normal, |index| {
        for name in ["/mnt/t/a", "/mnt/t/b", "/mnt/t/c"] {
            vfsapi::vfs_create(Id::ROOT, name, 0o644).map_err(|e| format!("create: {e:?}"))?;
        }
        test_hook::set_server(Some(slow));
        // One request ahead, twice: each stat takes the slot 6 s into its
        // 10 s and needs 6 s more.
        for name in ["/mnt/t/a", "/mnt/t/b"] {
            queue_ahead(index, 1);
            let got = vfsapi::vfs_stat(Id::ROOT, name);
            check!(got.is_ok(), "stat {name} behind one slow request: {got:?}");
        }
        // Two ahead: 12 s in the queue, past the request's own 10 s.
        queue_ahead(index, 2);
        let got = vfsapi::abi_stat(Id::ROOT, "/mnt/t/c");
        check!(got.is_ok(), "stat behind two slow requests: {got:?}");
        test_hook::set_server(Some(serve));
        let (alive, timeouts) = test_hook::alive(index);
        check!(alive, "the slow daemon was declared dead");
        check!(timeouts == 0, "{timeouts} requests timed out");
        Ok(())
    })
}

/// Requests ahead answered by the daemon that never runs dry.
static SERVED: AtomicU32 = AtomicU32::new(0);
/// The waiter was still queued after far more requests than its cap allows.
static OVERRAN: AtomicBool = AtomicBool::new(false);

/// A daemon kept busy by others for ever: each request it answers hands the
/// slot to another one ahead of the waiter.
fn endless(index: usize) {
    if !test_hook::held_queued(index) {
        serve(index);
        return;
    }
    test_hook::advance(2 * STEP);
    let served = SERVED.fetch_add(1, Ordering::Relaxed) + 1;
    if served > 50 {
        OVERRAN.store(true, Ordering::Relaxed);
    }
    test_hook::finish_held(index, served <= 50);
}

/// A waiter behind a slot that keeps changing hands gives up within its cap
/// (its window for each request ahead of it when it came), not never.
pub fn starved_waiter_is_bounded() -> Result<(), String> {
    run(Mode::Normal, |index| {
        vfsapi::vfs_create(Id::ROOT, "/mnt/t/a", 0o644).map_err(|e| format!("create: {e:?}"))?;
        SERVED.store(0, Ordering::Relaxed);
        OVERRAN.store(false, Ordering::Relaxed);
        test_hook::set_server(Some(endless));
        test_hook::hold_queued(index);
        let started = test_hook::offset();
        let got = vfsapi::vfs_stat(Id::ROOT, "/mnt/t/a");
        let waited = test_hook::offset() - started;
        test_hook::set_server(Some(serve));
        if test_hook::held_queued(index) {
            test_hook::finish_held(index, false);
        }
        check!(
            !OVERRAN.load(Ordering::Relaxed),
            "the waiter outlived 50 requests ahead"
        );
        check!(got == Err(FsError::Io), "starved stat: {got:?}");
        let cap = 2 * fuse::REQUEST_TICKS + 2 * STEP;
        check!(waited <= cap, "waited {waited} ticks, cap {cap}");
        check!(test_hook::waiters(index) == 0, "the waiter kept its ticket");
        let (alive, timeouts) = test_hook::alive(index);
        check!(alive && timeouts == 0, "alive {alive}, {timeouts} timeouts");
        let again = vfsapi::vfs_stat(Id::ROOT, "/mnt/t/a");
        check!(again.is_ok(), "stat once the slot is free: {again:?}");
        Ok(())
    })
}

/// A waiter whose task is being killed stops waiting at once, leaves the
/// queue, and the provider is not blamed.
pub fn killed_waiter_returns() -> Result<(), String> {
    run(Mode::Normal, |index| {
        vfsapi::vfs_create(Id::ROOT, "/mnt/t/a", 0o644).map_err(|e| format!("create: {e:?}"))?;
        test_hook::set_server(Some(slow));
        queue_ahead(index, 1);
        test_hook::set_doomed(true);
        let started = test_hook::offset();
        let got = vfsapi::vfs_stat(Id::ROOT, "/mnt/t/a");
        let waited = test_hook::offset() - started;
        test_hook::set_doomed(false);
        test_hook::finish_held(index, false);
        test_hook::set_server(Some(serve));
        check!(got == Err(FsError::Io), "killed stat: {got:?}");
        check!(waited == 0, "the killed waiter waited {waited} ticks");
        check!(test_hook::waiters(index) == 0, "the waiter kept its ticket");
        let (alive, timeouts) = test_hook::alive(index);
        check!(alive && timeouts == 0, "alive {alive}, {timeouts} timeouts");
        let again = vfsapi::vfs_stat(Id::ROOT, "/mnt/t/a");
        check!(again.is_ok(), "stat after the kill: {again:?}");
        Ok(())
    })
}
