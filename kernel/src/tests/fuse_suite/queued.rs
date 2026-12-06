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

use core::sync::atomic::{AtomicU32, Ordering};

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
