//! What a ramfs holds, per filesystem and per owner (issue #265).
//!
//! The filesystem-wide caps (`max_bytes`, `max_nodes`) keep `/tmp` from
//! exhausting the kernel heap; the per-uid caps keep one user from filling it
//! for everyone. [`Filesystem`](crate::fs::vfs::Filesystem) writes carry no
//! caller, so a node's bytes are charged to its *owner*, as disk quotas do:
//! whoever writes into a file, its owner pays, and `chown` moves the charge.
//! Root (uid 0) is exempt from the per-uid caps (it owns the tree's
//! skeleton and is still bound by the filesystem caps).
//!
//! Every allocation here is fallible, like the rest of the ramfs: running out
//! of heap is `ENOSPC`, never an abort.

use alloc::string::String;
use alloc::vec::Vec;

use super::node::{Entry, Node};
use super::{Inner, RamFs};
use crate::fs::vfs::{FileKind, FsError, Id, Meta};

/// What one owner holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub bytes: usize,
    pub nodes: usize,
}

/// Per-owner usage and the per-owner caps.
pub(super) struct Owners {
    usage: Vec<(u32, Usage)>,
    pub(super) max_bytes: usize,
    pub(super) max_nodes: usize,
}

impl Owners {
    pub(super) const fn new(max_bytes: usize, max_nodes: usize) -> Owners {
        Owners {
            usage: Vec::new(),
            max_bytes,
            max_nodes,
        }
    }

    pub(super) fn of(&self, uid: u32) -> Usage {
        self.usage
            .iter()
            .find(|(owner, _)| *owner == uid)
            .map_or(Usage::default(), |(_, usage)| *usage)
    }

    /// Whether `uid` may take `bytes` more bytes and `nodes` more nodes, with
    /// room reserved to record them, so the matching [`Owners::add`] cannot
    /// fail.
    fn admit(&mut self, uid: u32, bytes: usize, nodes: usize) -> Result<(), FsError> {
        let held = self.of(uid);
        if uid != 0
            && (held.bytes.saturating_add(bytes) > self.max_bytes
                || held.nodes.saturating_add(nodes) > self.max_nodes)
        {
            return Err(FsError::NoSpace);
        }
        self.reserve(uid)
    }

    /// Make sure recording `uid` needs no allocation.
    fn reserve(&mut self, uid: u32) -> Result<(), FsError> {
        if self.usage.iter().any(|(owner, _)| *owner == uid) {
            return Ok(());
        }
        self.usage.try_reserve(1).map_err(|_| FsError::NoSpace)
    }

    fn add(&mut self, uid: u32, bytes: usize, nodes: usize) {
        match self.usage.iter_mut().find(|(owner, _)| *owner == uid) {
            Some((_, usage)) => {
                usage.bytes += bytes;
                usage.nodes += nodes;
            }
            None => self.usage.push((uid, Usage { bytes, nodes })),
        }
    }

    pub(super) fn sub(&mut self, uid: u32, bytes: usize, nodes: usize) {
        if let Some((_, usage)) = self.usage.iter_mut().find(|(owner, _)| *owner == uid) {
            usage.bytes = usage.bytes.saturating_sub(bytes);
            usage.nodes = usage.nodes.saturating_sub(nodes);
        }
        self.usage.retain(|(_, usage)| *usage != Usage::default());
    }
}

/// Bytes copied between interrupt windows when a shrink moves a file.
const COPY_CHUNK: usize = 1 << 20;
/// Bytes one step of [`grow_data`] fills.
const ZERO_CHUNK: usize = 64 * 1024;

/// The allocation a file of `new_len` bytes keeps when it held `held`: its
/// length when it grows (an exact reservation) or falls under half of what
/// it holds (the rest goes back to the heap), else the same allocation. The
/// hysteresis keeps a file shrunk in small steps from being copied each time.
fn held_after(held: usize, new_len: usize) -> usize {
    if new_len > held || new_len.saturating_mul(2) < held {
        new_len
    } else {
        held
    }
}

/// Cut `data` to `len` bytes and give the rest of its allocation back. The
/// copy into an exact-size buffer is fallible (`Vec::shrink_to` would abort
/// on a failed reallocation): without the room the file is cut in place and
/// keeps its allocation (and its charge). The copy runs in chunks with
/// interrupt windows between them: the caller holds the ramfs lock, which a
/// window does not need.
pub(super) fn shrink_data(data: &mut Vec<u8>, len: usize) {
    if len == 0 {
        *data = Vec::new();
        return;
    }
    let mut kept = Vec::new();
    if kept.try_reserve_exact(len).is_err() {
        data.truncate(len);
        return;
    }
    for chunk in data[..len].chunks(COPY_CHUNK) {
        kept.extend_from_slice(chunk);
        crate::latency::window::poll_point();
    }
    *data = kept;
}

/// Grow `data` to `len` bytes, the new ones zero, in an allocation of `held`.
/// In pieces like [`shrink_data`], and smaller ones: these pages are touched
/// for the first time, which costs more than a copy.
fn grow_data(data: &mut Vec<u8>, len: usize, held: usize) -> Result<(), FsError> {
    if held > data.capacity() && data.len() > ZERO_CHUNK {
        let mut moved = Vec::new();
        moved
            .try_reserve_exact(held)
            .map_err(|_| FsError::NoSpace)?;
        for chunk in data.chunks(ZERO_CHUNK) {
            moved.extend_from_slice(chunk);
            crate::latency::window::poll_point();
        }
        *data = moved;
    } else {
        data.try_reserve_exact(held - data.len())
            .map_err(|_| FsError::NoSpace)?;
    }
    while data.len() < len {
        data.resize(len.min(data.len() + ZERO_CHUNK), 0);
        crate::latency::window::poll_point();
    }
    Ok(())
}

impl RamFs {
    /// What `uid` owns in this filesystem.
    #[cfg(lazyos_tests)]
    pub fn usage_of(&self, uid: u32) -> Usage {
        self.inner.lock().owners.of(uid)
    }

    /// Resize file `ino` to `new_len` bytes, charging growth against the
    /// filesystem's byte cap and the owner's, and reserving with
    /// `try_reserve_exact`, so running out of heap is `ENOSPC` rather than an
    /// allocation-failure abort. The accounting only moves once the
    /// allocation succeeded.
    ///
    /// The caps count a file's allocation (`Vec::capacity`), not its length:
    /// a truncated file that kept its buffer would otherwise hold heap the
    /// caps no longer see, and growing one file to the cap, truncating it and
    /// growing the next would exhaust the kernel heap. A shrink gives the
    /// heap back once the file falls under half of it ([`held_after`]).
    ///
    /// Appends leave slack ([`RamFs::grow_for_write`]); a growth a cap
    /// refuses gives back the slack that cap counts and tries once more
    /// (`slack.rs`), so slack never makes a write fail that the files'
    /// lengths would allow.
    pub(super) fn resize_file(inner: &mut Inner, ino: u64, new_len: usize) -> Result<(), FsError> {
        let held = inner.nodes[&ino].data.capacity();
        let new_held = held_after(held, new_len);
        match Self::resize_holding(inner, ino, new_len, new_held) {
            Err(FsError::NoSpace) if new_held > held && Self::make_room(inner, ino, new_held) => {
                Self::resize_holding(inner, ino, new_len, new_held)
            }
            other => other,
        }
    }

    /// [`RamFs::resize_file`] for a write past the end: the allocation grows
    /// geometrically (to twice what it held, at least `new_len`, at most what
    /// the caps leave), so a file appended to in small writes is copied
    /// O(log n) times, not once per write. The slack is held, so it is
    /// charged like any other byte. Without the heap for it, the growth is
    /// exact ([`RamFs::resize_file`], which gives slack back at a cap).
    pub(super) fn grow_for_write(
        inner: &mut Inner,
        ino: u64,
        new_len: usize,
    ) -> Result<(), FsError> {
        let (held, owner) = {
            let node = &inner.nodes[&ino];
            (node.data.capacity(), node.owner())
        };
        let exact = held_after(held, new_len);
        let ample = new_len
            .max(held.saturating_mul(2))
            .min(Self::room(inner, owner, held));
        if new_len > held
            && ample > exact
            && Self::resize_holding(inner, ino, new_len, ample).is_ok()
        {
            return Ok(());
        }
        Self::resize_file(inner, ino, new_len)
    }

    /// The largest allocation a file of `owner` holding `held` bytes may
    /// grow to under the filesystem's cap and the owner's (root has none).
    fn room(inner: &Inner, owner: u32, held: usize) -> usize {
        let others = inner.bytes.saturating_sub(held);
        let fs_room = inner.max_bytes.saturating_sub(others);
        if owner == 0 {
            return fs_room;
        }
        let owned = inner.owners.of(owner).bytes.saturating_sub(held);
        fs_room.min(inner.owners.max_bytes.saturating_sub(owned))
    }

    /// Resize file `ino` to `new_len` bytes in an allocation of `new_held`
    /// (at least `new_len` when it grows), charged as [`RamFs::resize_file`]
    /// describes. Nothing changes on failure.
    fn resize_holding(
        inner: &mut Inner,
        ino: u64,
        new_len: usize,
        new_held: usize,
    ) -> Result<(), FsError> {
        let (old_len, old_held, owner) = {
            let node = &inner.nodes[&ino];
            (node.data.len(), node.data.capacity(), node.owner())
        };
        let total = inner.bytes - old_held;
        match total.checked_add(new_held) {
            Some(next) if next <= inner.max_bytes => {}
            _ => return Err(FsError::NoSpace),
        }
        if new_held > old_held {
            inner.owners.admit(owner, new_held - old_held, 0)?;
        }
        let node = Self::node_mut(inner, ino);
        if new_len > old_len {
            grow_data(&mut node.data, new_len, new_held.max(new_len))?;
        } else if new_held < old_held {
            shrink_data(&mut node.data, new_len);
        } else {
            node.data.truncate(new_len);
        }
        let held = node.data.capacity();
        inner.bytes = total + held;
        if held > old_held {
            inner.owners.add(owner, held - old_held, 0);
        } else {
            inner.owners.sub(owner, old_held - held, 0);
        }
        Ok(())
    }

    /// Charge node `ino` for `more` bytes of extended attributes. A cap that
    /// refuses them first takes back files' slack, as for a growing file.
    pub(super) fn charge_attribute(
        inner: &mut Inner,
        ino: u64,
        more: usize,
    ) -> Result<(), FsError> {
        let node = &inner.nodes[&ino];
        let (owner, grown) = (node.owner(), node.data.capacity() + more);
        let fits = |inner: &mut Inner| match inner.bytes.checked_add(more) {
            Some(next) if next <= inner.max_bytes => inner.owners.admit(owner, more, 0),
            _ => Err(FsError::NoSpace),
        };
        if fits(inner).is_err() {
            Self::make_room(inner, ino, grown);
            fits(inner)?;
        }
        inner.bytes += more;
        inner.owners.add(owner, more, 0);
        Ok(())
    }

    /// Give back `less` bytes of what [`RamFs::charge_attribute`] took.
    pub(super) fn release_attribute(inner: &mut Inner, ino: u64, less: usize) {
        let owner = inner.nodes[&ino].owner();
        inner.bytes -= less;
        inner.owners.sub(owner, less, 0);
    }

    /// Whether one more node owned by `owner` fits under both caps.
    pub(super) fn check_node_room(inner: &mut Inner, owner: u32) -> Result<(), FsError> {
        if inner.live >= inner.max_nodes {
            return Err(FsError::NoSpace);
        }
        inner.owners.admit(owner, 0, 1)
    }

    /// Create a node and link it into its parent; the caller ran
    /// [`RamFs::check_node_room`] for `owner`. A new directory's `..` is
    /// one more link of the parent.
    pub(super) fn insert(
        inner: &mut Inner,
        parent: u64,
        name: String,
        kind: FileKind,
        mode: u16,
        owner: Id,
    ) -> Result<Meta, FsError> {
        Self::node_mut(inner, parent)
            .children
            .try_reserve(1)
            .map_err(|_| FsError::NoSpace)?;
        let ino = inner.next_ino;
        inner.next_ino += 1;
        inner.nodes.insert(ino, Node::new(kind, mode, owner));
        let dir = Self::node_mut(inner, parent);
        dir.children.push(Entry {
            name,
            ino,
            extra: None,
        });
        if kind == FileKind::Dir {
            dir.links += 1;
        }
        inner.live += 1;
        inner.owners.add(owner.uid, 0, 1);
        Ok(inner.nodes[&ino].meta(ino))
    }

    /// Whether one more name (a hard link) fits, charged to `uid` like a
    /// node: an entry costs heap as a node does, so the caps bound names too.
    pub(super) fn charge_name(inner: &mut Inner, uid: u32) -> Result<(), FsError> {
        Self::check_node_room(inner, uid)?;
        inner.live += 1;
        inner.owners.add(uid, 0, 1);
        Ok(())
    }

    /// Give back what [`RamFs::charge_name`] took.
    pub(super) fn release_name(inner: &mut Inner, uid: u32) {
        inner.live -= 1;
        inner.owners.sub(uid, 0, 1);
    }

    /// Account for a node that left the tree.
    pub(super) fn forget_node(inner: &mut Inner, removed: &Node) {
        let held = removed.held();
        inner.bytes -= held;
        inner.live -= 1;
        inner.owners.sub(removed.owner(), held, 1);
    }

    /// Move node `ino`'s charge to `new_owner` ahead of a `chown`. The
    /// per-uid cap is not applied (changing an owner is privileged, and a
    /// `setattr` must not half-apply); only the bookkeeping room is reserved,
    /// before anything changes.
    pub(super) fn move_charge(inner: &mut Inner, ino: u64, new_owner: u32) -> Result<(), FsError> {
        let (old_owner, bytes) = {
            let node = &inner.nodes[&ino];
            (node.owner(), node.held())
        };
        if old_owner == new_owner {
            return Ok(());
        }
        inner.owners.reserve(new_owner)?;
        inner.owners.sub(old_owner, bytes, 1);
        inner.owners.add(new_owner, bytes, 1);
        Ok(())
    }
}
