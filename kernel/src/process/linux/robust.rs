//! Robust futexes: `set_robust_list`/`get_robust_list`, and what happens to the
//! mutexes a thread still holds when it ends. Each gets `FUTEX_OWNER_DIED` and
//! one waiter is woken, so the next locker sees `EOWNERDEAD` instead of hanging.
//!
//! A thread that ends itself ([`release_own`]) walks its list like any other
//! user memory. A thread that is ended (`exit_group`, a fatal signal, maybe
//! from another process) has no say any more: [`release_dead`] walks its list
//! through its page tables once it is `Done`, before its address space goes.
//! That walk must not sleep, so it takes only what is resident, and only the
//! words in shared memory matter: nobody is left to look at the others.

use crate::arch::aspace;
use crate::mem::aspace::{Kind, Leaf};
use crate::mem::{filemap, phys_view, AddressSpace, UserAddr, PAGE_SIZE};
use crate::task;
use crate::user_ptr;

use super::errno::{err, EFAULT, EINVAL, EPERM};
use super::futex::{futex_wake, wake_one_in};

/// `struct robust_list_head` is three words.
const ROBUST_HEAD_LEN: u64 = 24;
/// Robust futex word bits.
const FUTEX_WAITERS: u32 = 0x8000_0000;
const FUTEX_OWNER_DIED: u32 = 0x4000_0000;
const FUTEX_TID_MASK: u32 = 0x3fff_ffff;
/// Most list entries one exit walks (the kernel's `ROBUST_LIST_LIMIT`), so a
/// corrupt or cyclic list cannot hold the exit up.
pub const ROBUST_LIST_LIMIT: usize = 2048;

/// `set_robust_list(head, len)`.
pub(super) fn sys_set_robust_list(head: u64, len: u64) -> u64 {
    if len != ROBUST_HEAD_LEN {
        return err(EINVAL);
    }
    task::linuxstate::with_extras(|extras| extras.robust_head = head);
    0
}

/// `get_robust_list(pid, head_ptr, len_ptr)`: the caller's own (pid 0 or its
/// tid); another task's list is not ours to read (`EPERM`).
pub(super) fn sys_get_robust_list(pid: u64, head_ptr: u64, len_ptr: u64) -> u64 {
    if pid != 0 && pid as usize != task::current() {
        return err(EPERM);
    }
    let head = task::linuxstate::with_extras(|extras| extras.robust_head).unwrap_or(0);
    if user_ptr::try_write::<u64>(head_ptr, head).is_err()
        || user_ptr::try_write::<u64>(len_ptr, ROBUST_HEAD_LEN).is_err()
    {
        return err(EFAULT);
    }
    0
}

/// Release what the calling thread still holds, and forget its list: it exits,
/// or runs another program from here on.
pub(super) fn release_own() {
    let head = task::linuxstate::with_extras(|extras| core::mem::take(&mut extras.robust_head));
    walk(
        head.unwrap_or(0),
        task::current(),
        ROBUST_LIST_LIMIT,
        &Loaded,
    );
}

/// Release what the dead thread `tid` of `space` held; `head` is its list.
/// The address space is still whole. Never sleeps, and looks at `limit` entries
/// at most; the answer is how many it did.
pub fn release_dead(space: AddressSpace, tid: usize, head: u64, limit: usize) -> usize {
    walk(head, tid, limit, &Resident(space))
}

/// The memory a list is in. `None` ends a walk quietly, as on Linux: there is
/// nobody to report a bad pointer to.
trait Memory {
    fn pointer(&self, addr: u64) -> Option<u64>;
    fn word(&self, addr: u64) -> Option<u32>;
    /// Store `value`; false where nothing was stored.
    fn store(&self, addr: u64, value: u32) -> bool;
    fn wake_one(&self, addr: u64);
}

/// An entry as the list holds it: bit 0 set marks a priority-inheritance mutex,
/// whose word has another meaning (and which no program gets here).
const PI: u64 = 1;

/// Walk the list at `head`, and answer how many entries were looked at.
fn walk(head: u64, tid: usize, limit: usize, memory: &impl Memory) -> usize {
    if head == 0 {
        return 0;
    }
    let (Some(first), Some(offset), Some(pending)) = (
        memory.pointer(head),
        memory.pointer(user_ptr::at(head, 8)),
        memory.pointer(user_ptr::at(head, 16)),
    ) else {
        return 0;
    };
    let give_up = |entry: u64, pending: bool| {
        if entry & PI == 0 {
            release(memory, entry.wrapping_add(offset), tid, pending);
        }
    };
    let (mut entry, mut looked) = (first, 0);
    while looked < limit && entry & !PI != head && entry & !PI != 0 {
        looked += 1;
        let next = memory.pointer(entry & !PI);
        // The entry being locked or unlocked right now is handled below.
        if entry & !PI != pending & !PI {
            give_up(entry, false);
        }
        crate::latency::window::poll_point();
        match next {
            Some(next) => entry = next,
            None => break,
        }
    }
    if pending & !PI != 0 {
        give_up(pending, true);
    }
    looked
}

/// Mark the robust futex at `word` owner-dead if `tid` owns it. `pending`: it
/// was being locked or unlocked. If nobody owns it then, `tid` may have owed a
/// wake for it, or been woken in place of another, so one waiter looks again.
fn release(memory: &impl Memory, word: u64, tid: usize, pending: bool) {
    if !word.is_multiple_of(4) {
        return;
    }
    let Some(value) = memory.word(word) else {
        return;
    };
    if pending && value & FUTEX_TID_MASK == 0 {
        memory.wake_one(word);
        return;
    }
    if value & FUTEX_TID_MASK != tid as u32 {
        return;
    }
    let released = (value & FUTEX_WAITERS) | FUTEX_OWNER_DIED;
    if memory.store(word, released) && value & FUTEX_WAITERS != 0 {
        memory.wake_one(word);
    }
}

/// The calling thread's memory, paged in as it is touched.
struct Loaded;

impl Memory for Loaded {
    fn pointer(&self, addr: u64) -> Option<u64> {
        user_ptr::try_read::<u64>(addr).ok()
    }

    fn word(&self, addr: u64) -> Option<u32> {
        user_ptr::try_read::<u32>(addr).ok()
    }

    fn store(&self, addr: u64, value: u32) -> bool {
        user_ptr::try_write::<u32>(addr, value).is_ok()
    }

    fn wake_one(&self, addr: u64) {
        futex_wake(addr, 1);
    }
}

/// What is resident in an address space that need not be loaded.
struct Resident(AddressSpace);

impl Resident {
    /// Where the `N` bytes at the aligned user address `addr` are, and whether
    /// other processes see them. `write` makes sure a store is allowed and, for
    /// a file, noticed.
    fn view<const N: usize>(&self, addr: u64, write: bool) -> Option<(*mut [u8; N], bool)> {
        if !addr.is_multiple_of(N as u64) {
            return None;
        }
        // The program's own addresses and its RAM: a device it has mapped is
        // not in the physical map, and a read of one is not free of effects.
        let addr = UserAddr::new(addr)?.as_u64();
        let page = addr & !(PAGE_SIZE - 1);
        let mut leaf = aspace::leaf(self.0, page).filter(Leaf::is_user_ram)?;
        if write && !leaf.prot.write {
            if !filemap::shared_write_fault(self.0, page, leaf) {
                return None;
            }
            leaf = aspace::leaf(self.0, page)?;
        }
        // Aligned to its size, so within the page.
        let bytes = phys_view(leaf.frame + (addr - page), N);
        Some((bytes.cast(), leaf.kind == Kind::Shared))
    }
}

impl Memory for Resident {
    fn pointer(&self, addr: u64) -> Option<u64> {
        let (bytes, _) = self.view::<8>(addr, false)?;
        // SAFETY: `view` found eight bytes of a frame mapped in a live address
        // space, which nothing frees before this walk ends (it does not sleep).
        // Other processes may store there, hence the volatile read.
        Some(u64::from_le_bytes(unsafe { bytes.read_volatile() }))
    }

    fn word(&self, addr: u64) -> Option<u32> {
        let (bytes, _) = self.view::<4>(addr, false)?;
        // SAFETY: as in `pointer`, for four bytes.
        Some(u32::from_le_bytes(unsafe { bytes.read_volatile() }))
    }

    fn store(&self, addr: u64, value: u32) -> bool {
        // Before asking for a store: a private page is copied for nobody.
        if !self
            .view::<4>(addr, false)
            .is_some_and(|(_, shared)| shared)
        {
            return false;
        }
        let Some((bytes, _)) = self.view::<4>(addr, true) else {
            return false;
        };
        // SAFETY: as in `pointer`; `view` checked that the program may store
        // there, and a store through its own mapping would be the same one.
        unsafe { bytes.write_volatile(value.to_le_bytes()) };
        true
    }

    fn wake_one(&self, addr: u64) {
        wake_one_in(self.0, addr);
    }
}
