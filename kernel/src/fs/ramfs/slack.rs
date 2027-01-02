//! Giving appends' slack back at a cap (`space.rs`, `RamFs::grow_for_write`).
//!
//! An appended file holds up to twice its length, and the caps charge what
//! is held. So that slack never makes a growth fail that the files' lengths
//! would allow, a growth a cap refuses first cuts files to their length,
//! only as far as that cap needs: the owner's files for the owner's cap (no
//! other owner's slack counts against it), every file for the filesystem's.
//! A refusal that trimming cannot cure (the lengths alone are over the cap)
//! trims nothing and fails at once.

use super::space::shrink_data;
use super::{Inner, RamFs};

impl RamFs {
    /// Make room for file `ino` to grow to an exact allocation of `new_held`
    /// bytes by trimming slack; whether both caps then admit it.
    pub(super) fn make_room(inner: &mut Inner, ino: u64, new_held: usize) -> bool {
        let owner = inner.nodes[&ino].owner();
        let (lengths, owned_lengths) = Self::lengths(inner, owner);
        let target = Self::target_growth(inner, ino, new_held);
        // Whether the lengths alone (with this growth) fit each cap.
        let fs_fits = lengths.saturating_add(target) <= inner.max_bytes;
        let owner_fits =
            owner == 0 || owned_lengths.saturating_add(target) <= inner.owners.max_bytes;
        if !fs_fits || !owner_fits {
            return false;
        }
        let (_, owner_over) = Self::overs(inner, ino, new_held);
        if owner_over > 0 {
            Self::trim_slack(inner, ino, Some(owner), owner_over);
        }
        // The owner's trim may have been enough for the filesystem too.
        let (fs_over, _) = Self::overs(inner, ino, new_held);
        if fs_over > 0 {
            Self::trim_slack(inner, ino, None, fs_over);
        }
        Self::overs(inner, ino, new_held) == (0, 0)
    }

    /// How far a growth of file `ino` to `new_held` would overshoot the
    /// filesystem's cap and its owner's (root: none).
    fn overs(inner: &Inner, ino: u64, new_held: usize) -> (usize, usize) {
        let node = &inner.nodes[&ino];
        let (held, owner) = (node.data.capacity(), node.owner());
        let grow = new_held.saturating_sub(held);
        let fs_over = (inner.bytes + grow).saturating_sub(inner.max_bytes);
        let owner_over = if owner == 0 {
            0
        } else {
            (inner.owners.of(owner).bytes + grow).saturating_sub(inner.owners.max_bytes)
        };
        (fs_over, owner_over)
    }

    /// What file `ino` adds to the lengths when it holds `new_held` bytes
    /// exactly: the growth past its length.
    fn target_growth(inner: &Inner, ino: u64, new_held: usize) -> usize {
        new_held.saturating_sub(inner.nodes[&ino].data.len())
    }

    /// The bytes every file's length and attributes add up to, and `owner`'s
    /// files'.
    pub(super) fn lengths(inner: &Inner, owner: u32) -> (usize, usize) {
        inner.nodes.values().fold((0, 0), |(all, owned), node| {
            let len = node.data.len() + node.attribute_bytes();
            let mine = if node.owner() == owner { len } else { 0 };
            (all + len, owned + mine)
        })
    }

    /// Cut files (`owner`'s, or every one) but `growing` to their length
    /// until `needed` bytes went back; returns how many did. The growing
    /// file is left alone: its own slack is already counted towards the
    /// growth. Each shrink copies in chunks with interrupt windows
    /// ([`shrink_data`]).
    fn trim_slack(inner: &mut Inner, growing: u64, owner: Option<u32>, needed: usize) -> usize {
        let Inner {
            nodes,
            bytes,
            owners,
            ..
        } = inner;
        let mut freed = 0;
        for (&ino, node) in nodes.iter_mut() {
            if freed >= needed {
                break;
            }
            let before = node.data.capacity();
            let other_owner = owner.is_some_and(|uid| uid != node.owner());
            if ino == growing || before <= node.data.len() || other_owner {
                continue;
            }
            let len = node.data.len();
            shrink_data(&mut node.data, len);
            let given = before - node.data.capacity();
            *bytes -= given;
            owners.sub(node.owner(), given, 0);
            freed += given;
            crate::latency::window::poll_point();
        }
        freed
    }
}
