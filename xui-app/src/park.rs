//! Where a thread sleeps: one kernel wait set per thread, kept between parks
//! (issue #1047, E4).
//!
//! A UI loop parks on everything that can give it work at once: its windows'
//! compositor and input-session endpoints, the endpoints the app asked to
//! watch, a Linux descriptor (the Terminal's pty), the notification worker
//! threads signal, the kernel's call-completion doorbell and the
//! notifications of the thread's topic subscriptions. The set is the kernel
//! object that names them all; [`park`] makes it hold exactly the items it is
//! given (adding and removing only what changed, so a quiet loop parks with
//! one syscall) and waits on it.
//!
//! Readiness is level-triggered. Two rules keep a park from returning at once
//! for ever:
//!
//! * a **notification** stays readable while its word is set, so whoever is
//!   told it woke takes the word ([`Woke`] names it);
//! * an item that **hung up** (a closed peer, a notification whose signal
//!   end is gone, a descriptor that hung up) is reported once and left out of
//!   the set; the next park adds it again only if the caller still names it,
//!   which then names whatever object the number holds by then (numbers are
//!   reused). A caller forgets an item whose peer is gone for good.

use std::cell::RefCell;

use lazyos_sys::msg::{self, Ready, Source, HANGUP, READABLE};

/// One thing a thread can wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Item {
    /// An endpoint (the receive side of a channel): a message is queued.
    Endpoint(u64),
    /// A notification's wait end: its word is set.
    Notify(u64),
    /// A Linux descriptor of this process: it is readable.
    Fd(u32),
}

/// The kind is the token's top byte; the handle or descriptor the rest.
const KIND_SHIFT: u32 = 56;
const VALUE_MASK: u64 = (1 << KIND_SHIFT) - 1;

impl Item {
    fn token(self) -> u64 {
        let (kind, value) = match self {
            Item::Endpoint(handle) => (1, handle),
            Item::Notify(handle) => (2, handle),
            Item::Fd(fd) => (3, u64::from(fd)),
        };
        (kind << KIND_SHIFT) | (value & VALUE_MASK)
    }

    fn from_token(token: u64) -> Option<Item> {
        let value = token & VALUE_MASK;
        match token >> KIND_SHIFT {
            1 => Some(Item::Endpoint(value)),
            2 => Some(Item::Notify(value)),
            3 => u32::try_from(value).ok().map(Item::Fd),
            _ => None,
        }
    }

    fn source(self) -> Source {
        match self {
            Item::Endpoint(handle) => Source::Endpoint(handle),
            Item::Notify(handle) => Source::Notify(handle),
            Item::Fd(fd) => Source::Fd(fd),
        }
    }
}

/// An item a park found ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Woke {
    pub item: Item,
    /// The peer closed, the signal end is gone or the descriptor hung up;
    /// the item left the set (see the module notes).
    pub hangup: bool,
}

/// What one park saw.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parked {
    pub woke: Vec<Woke>,
    /// Items the kernel would not add (a closed handle, a missing right):
    /// they cannot wake this park, so a caller that needs them polls.
    pub refused: Vec<Item>,
}

/// The kernel calls a [`Set`] makes; a fake stands in for them in tests.
pub(crate) trait Kernel {
    fn create(&mut self) -> Result<u64, i64>;
    fn add(&mut self, set: u64, item: Item) -> Result<(), i64>;
    fn remove(&mut self, set: u64, item: Item);
    /// Wait until `deadline_ns` (absolute monotonic; `None`: no deadline);
    /// the ready items, none on a timeout.
    fn wait(&mut self, set: u64, out: &mut [Ready], deadline_ns: Option<u64>)
        -> Result<usize, i64>;
    fn close(&mut self, set: u64);
}

/// The real calls.
pub(crate) struct Sys;

impl Kernel for Sys {
    fn create(&mut self) -> Result<u64, i64> {
        msg::waitset_create()
    }

    fn add(&mut self, set: u64, item: Item) -> Result<(), i64> {
        msg::waitset_add(set, item.source(), item.token(), READABLE)
    }

    fn remove(&mut self, set: u64, item: Item) {
        let _ = msg::waitset_remove(set, item.token());
    }

    fn wait(
        &mut self,
        set: u64,
        out: &mut [Ready],
        deadline_ns: Option<u64>,
    ) -> Result<usize, i64> {
        match msg::waitset_wait(set, out, deadline_ns) {
            Err(code) if code == -lazyos_sys::errno::ETIMEDOUT => Ok(0),
            other => other,
        }
    }

    fn close(&mut self, set: u64) {
        let _ = msg::close_handle(set);
    }
}

/// A wait set and the items it holds, sorted.
pub(crate) struct Set<K: Kernel> {
    kernel: K,
    handle: Option<u64>,
    members: Vec<Item>,
}

impl<K: Kernel> Set<K> {
    pub(crate) fn new(kernel: K) -> Set<K> {
        Set {
            kernel,
            handle: None,
            members: Vec::new(),
        }
    }

    /// Make the set hold exactly `wanted`, then wait until one is ready or
    /// `deadline_ns`. `Err` only when there is no set to wait on.
    pub(crate) fn park(
        &mut self,
        wanted: &[Item],
        deadline_ns: Option<u64>,
    ) -> Result<Parked, i64> {
        let set = match self.handle {
            Some(set) => set,
            None => {
                let set = self.kernel.create()?;
                self.handle = Some(set);
                set
            }
        };
        let refused = self.reconcile(set, wanted);
        let mut ready = vec![Ready::default(); self.members.len().max(1)];
        let count = self.kernel.wait(set, &mut ready, deadline_ns)?;
        let mut woke = Vec::with_capacity(count);
        for entry in ready.iter().take(count) {
            let Some(item) = Item::from_token(entry.token) else {
                continue;
            };
            let hangup = entry.events & HANGUP != 0;
            if hangup {
                self.kernel.remove(set, item);
                self.members.retain(|member| *member != item);
            }
            woke.push(Woke { item, hangup });
        }
        Ok(Parked { woke, refused })
    }

    /// Remove what is no longer wanted, add what is new; the items refused.
    fn reconcile(&mut self, set: u64, wanted: &[Item]) -> Vec<Item> {
        let mut wanted = wanted.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        let (kernel, members) = (&mut self.kernel, &mut self.members);
        members.retain(|member| {
            let keep = wanted.binary_search(member).is_ok();
            if !keep {
                kernel.remove(set, *member);
            }
            keep
        });
        let mut refused = Vec::new();
        for item in wanted {
            if members.binary_search(&item).is_ok() {
                continue;
            }
            match kernel.add(set, item) {
                Ok(()) => {
                    let at = members.binary_search(&item).unwrap_or_else(|at| at);
                    members.insert(at, item);
                }
                Err(_) => refused.push(item),
            }
        }
        refused
    }

    /// Drop `item` from the set, so the next park that names it adds it
    /// afresh (its number may name another object by then).
    pub(crate) fn forget(&mut self, item: Item) {
        if let (Some(set), Ok(at)) = (self.handle, self.members.binary_search(&item)) {
            self.kernel.remove(set, item);
            self.members.remove(at);
        }
    }

    #[cfg(test)]
    pub(crate) fn members(&self) -> &[Item] {
        &self.members
    }
}

impl<K: Kernel> Drop for Set<K> {
    fn drop(&mut self) {
        if let Some(set) = self.handle.take() {
            self.kernel.close(set);
        }
    }
}

thread_local! {
    /// This thread's set; closed when the thread exits.
    static SET: RefCell<Set<Sys>> = RefCell::new(Set::new(Sys));
}

/// Park this thread on `items` until one is ready or `deadline_ns` (absolute
/// `monotonic_ns`; `None` waits for a wake). `Err` when the kernel gave no
/// set (the caller sleeps a little instead of spinning).
pub fn park(items: &[Item], deadline_ns: Option<u64>) -> Result<Parked, i64> {
    SET.with(|set| match set.try_borrow_mut() {
        Ok(mut set) => set.park(items, deadline_ns),
        // A park from inside a park (a wake callback that parks) cannot
        // share the set: it sleeps instead.
        Err(_) => Err(-lazyos_sys::errno::EBUSY),
    })
}

/// Make this thread's next park add `item` afresh: a descriptor or handle
/// number that was closed and opened again names a new object, which the
/// set would otherwise not hold.
pub fn forget(item: Item) {
    SET.with(|set| {
        if let Ok(mut set) = set.try_borrow_mut() {
            set.forget(item);
        }
    });
}

#[cfg(test)]
#[path = "park_tests.rs"]
mod tests;
