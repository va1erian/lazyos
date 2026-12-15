//! The spike's syscalls. Every one runs under the entry lock except
//! [`NOP_NOLOCK`], which measures the gate alone.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

use crate::{task, EFAULT, EINTR, EINVAL};

pub const NOP: u32 = 0;
pub const NOP_NOLOCK: u32 = 1;
pub const SEND: u32 = 2;
pub const RECV: u32 = 3;
pub const COPY_IN: u32 = 4;
pub const COPY_OUT: u32 = 5;
pub const PRESENT: u32 = 6;
pub const KILL: u32 = 7;
pub const GETTID: u32 = 8;
pub const COMPOSE: u32 = 9;
pub const SUM: u32 = 10;

const CHANNELS: usize = 64;
const NOBODY: u32 = u32::MAX;

/// A one-slot channel with one waiter: enough for a blocking receive and a
/// wake. A second receiver replaces the first as the one a send wakes; the
/// first then sleeps until it is killed, which wakes by task, not by channel
/// (the scale case parks hundreds of tasks on one channel this way).
struct Channel {
    full: AtomicU32,
    value: AtomicU64,
    waiter: AtomicU32,
}

static CHANNEL: [Channel; CHANNELS] = [const {
    Channel {
        full: AtomicU32::new(0),
        value: AtomicU64::new(0),
        waiter: AtomicU32::new(NOBODY),
    }
}; CHANNELS];

pub fn dispatch(me: usize, nr: u32, a1: u64, a2: u64, a3: u64) -> i64 {
    match nr {
        NOP => 0,
        SEND => send(a1 as usize, a2),
        RECV => recv(me, a1 as usize),
        COPY_IN => copy(a1, a2, a3 != 0, true),
        COPY_OUT => copy(a1, a2, a3 != 0, false),
        PRESENT => present(a1, a2, a3),
        KILL => task::kill(a1 as usize),
        GETTID => me as i64,
        COMPOSE => compose(a1),
        SUM => sum(a1),
        _ => EINVAL,
    }
}

fn send(ch: usize, value: u64) -> i64 {
    let Some(c) = CHANNEL.get(ch) else {
        return EINVAL;
    };
    c.value.store(value, Relaxed);
    c.full.store(1, Relaxed);
    let waiter = c.waiter.swap(NOBODY, Relaxed);
    if waiter != NOBODY {
        task::wake(waiter as usize);
    }
    0
}

/// Blocking receive. Entered and left with the entry lock held; it is
/// released only around the sleep, after the task has published itself as
/// the waiter, so a send in between cannot be missed.
fn recv(me: usize, ch: usize) -> i64 {
    let Some(c) = CHANNEL.get(ch) else {
        return EINVAL;
    };
    loop {
        if c.full.swap(0, Relaxed) == 1 {
            return c.value.load(Relaxed) as i64;
        }
        if task::dying(me) {
            return EINTR;
        }
        let token = task::wake_token(me);
        c.waiter.store(me as u32, Relaxed);
        crate::unlock();
        task::sleep(me, token);
        crate::lock();
    }
}

/// A dead task must not stay registered as a waiter.
pub fn forget_waiter(task: usize) {
    for c in &CHANNEL {
        let _ = c
            .waiter
            .compare_exchange(task as u32, NOBODY, Relaxed, Relaxed);
    }
}

/// The range check every user access needs: a copy that ran off the end of
/// the program's memory would trap inside the kernel with the lock held.
fn user_range(addr: u64, len: u64) -> Option<(u32, u32)> {
    // SAFETY: plain host import.
    let limit = unsafe { crate::user_len() } as u64;
    let end = addr.checked_add(len)?;
    (end <= limit).then_some((addr as u32, len as u32))
}

fn copy(addr: u64, len: u64, js: bool, inward: bool) -> i64 {
    let Some((user, len)) = user_range(addr, len) else {
        return EFAULT;
    };
    if len > crate::REGION_LEN.load(Relaxed) {
        return EINVAL;
    }
    let scratch = crate::SCRATCH.load(Relaxed);
    // SAFETY: both ranges were checked against their memories above.
    unsafe {
        match (inward, js) {
            (true, false) => crate::copy_in(scratch, user, len),
            (true, true) => crate::copy_in_js(scratch, user, len),
            (false, false) => crate::copy_out(user, scratch, len),
            (false, true) => crate::copy_out_js(user, scratch, len),
        }
    }
    len as i64
}

/// Copy a damaged rectangle of the caller's pixel buffer into the kernel's
/// copy of the surface (option (a) of the plan's shared-buffer decision).
/// `geometry` packs x, y, width and height in 16 bits each.
fn present(addr: u64, stride: u64, geometry: u64) -> i64 {
    let field = |shift: u32| (geometry >> shift) & 0xffff;
    let (x, y, w, h) = (field(0), field(16), field(32), field(48));
    let row = w * 4;
    // `stride` is the caller's: bound it before it is multiplied, or the
    // products below wrap and the checks pass for an offset far outside.
    let limit = crate::REGION_LEN.load(Relaxed) as u64;
    if w == 0 || h == 0 || stride > limit || x * 4 + row > stride {
        return EINVAL;
    }
    let total = (y + h) * stride;
    if total > limit {
        return EINVAL;
    }
    let Some((base, _)) = user_range(addr, total) else {
        return EFAULT;
    };
    let surface = crate::SURFACE.load(Relaxed);
    for line in y..y + h {
        let off = (line * stride + x * 4) as u32;
        // SAFETY: `off + row` is within `total`, checked for both memories.
        unsafe { crate::copy_in(surface + off, base + off, row as u32) };
    }
    (row * h) as i64
}

/// The compositor's copy when it lives in the kernel's memory: surface to
/// framebuffer, no memory boundary crossed.
fn compose(len: u64) -> i64 {
    if len > crate::REGION_LEN.load(Relaxed) as u64 {
        return EINVAL;
    }
    let src = crate::SURFACE.load(Relaxed) as *const u8;
    let dst = crate::FRAMEBUFFER.load(Relaxed) as *mut u8;
    // SAFETY: two disjoint regions of `REGION_LEN` bytes handed over at boot.
    unsafe { core::ptr::copy_nonoverlapping(src, dst, len as usize) };
    len as i64
}

/// Sum of the surface's first `len` bytes, to check a present arrived.
fn sum(len: u64) -> i64 {
    if len > crate::REGION_LEN.load(Relaxed) as u64 {
        return EINVAL;
    }
    let src = crate::SURFACE.load(Relaxed) as *const u8;
    // SAFETY: within the surface region handed over at boot.
    let bytes = unsafe { core::slice::from_raw_parts(src, len as usize) };
    bytes.iter().map(|&b| b as i64).sum()
}
