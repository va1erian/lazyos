//! Extended attributes on the ramfs: kept with the node, and charged to its
//! owner like the bytes of a file (`space.rs`), so they fill neither the kernel
//! heap nor another user's share.

use alloc::string::String;
use alloc::vec::Vec;

use super::{Inner, RamFs};
use crate::fs::vfs::{FsError, XattrMode, XATTR_VALUE_MAX};

/// What one attribute is charged beside its name and value: its place in the
/// node's list and the two allocations.
const OVERHEAD: usize = 64;
/// The most one node's attributes may be charged: one of the longest value, or
/// many short ones. It also keeps a list of their names under Linux's 64 KiB.
const NODE_MAX: usize = XATTR_VALUE_MAX + 4096;

/// One extended attribute.
pub(super) struct Attribute {
    name: String,
    value: Vec<u8>,
}

impl Attribute {
    /// A copy of `name` and `value`, or `NoSpace` without the heap for them.
    fn new(name: &str, value: &[u8]) -> Result<Attribute, FsError> {
        let mut own_name = String::new();
        let mut own_value = Vec::new();
        own_name
            .try_reserve_exact(name.len())
            .and_then(|()| own_value.try_reserve_exact(value.len()))
            .map_err(|_| FsError::NoSpace)?;
        own_name.push_str(name);
        own_value.extend_from_slice(value);
        Ok(Attribute {
            name: own_name,
            value: own_value,
        })
    }

    /// The bytes it is charged as.
    pub(super) fn cost(&self) -> usize {
        OVERHEAD + self.name.len() + self.value.len()
    }
}

impl RamFs {
    /// The node at `path` and where `name` is among its attributes.
    fn find_attribute(
        inner: &Inner,
        path: &str,
        name: &str,
    ) -> Result<(u64, Option<usize>), FsError> {
        let ino = Self::resolve(inner, path)?;
        let held = &inner.nodes[&ino].attributes;
        Ok((ino, held.iter().position(|held| held.name == name)))
    }

    pub(super) fn attribute(&self, path: &str, name: &str) -> Result<Vec<u8>, FsError> {
        let inner = self.inner.lock();
        let (ino, at) = Self::find_attribute(&inner, path, name)?;
        let at = at.ok_or(FsError::NoAttribute)?;
        let held = &inner.nodes[&ino].attributes[at];
        // A copy made the same fallible way as the one that is kept.
        Attribute::new("", &held.value).map(|copy| copy.value)
    }

    pub(super) fn attribute_names(&self, path: &str) -> Result<Vec<String>, FsError> {
        let inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        let held = &inner.nodes[&ino].attributes;
        held.iter()
            .map(|held| Attribute::new(&held.name, &[]).map(|copy| copy.name))
            .collect()
    }

    pub(super) fn set_attribute(
        &self,
        path: &str,
        name: &str,
        value: &[u8],
        mode: XattrMode,
    ) -> Result<(), FsError> {
        let new = Attribute::new(name, value)?;
        let mut inner = self.inner.lock();
        let (ino, at) = Self::find_attribute(&inner, path, name)?;
        match (at, mode) {
            (Some(_), XattrMode::Create) => return Err(FsError::Exists),
            (None, XattrMode::Replace) => return Err(FsError::NoAttribute),
            _ => {}
        }
        let node = Self::node_mut(&mut inner, ino);
        let old = at.map_or(0, |at| node.attributes[at].cost());
        if node.attribute_bytes() - old + new.cost() > NODE_MAX {
            return Err(FsError::NoSpace);
        }
        node.attributes
            .try_reserve(1)
            .map_err(|_| FsError::NoSpace)?;
        // Charged as it changes, so a refusal changes nothing.
        match new.cost().checked_sub(old) {
            Some(more) => Self::charge_attribute(&mut inner, ino, more)?,
            None => Self::release_attribute(&mut inner, ino, old - new.cost()),
        }
        let node = Self::node_mut(&mut inner, ino);
        match at {
            Some(at) => node.attributes[at] = new,
            None => node.attributes.push(new),
        }
        node.touch_ctime();
        Ok(())
    }

    pub(super) fn remove_attribute(&self, path: &str, name: &str) -> Result<(), FsError> {
        let mut inner = self.inner.lock();
        let (ino, at) = Self::find_attribute(&inner, path, name)?;
        let at = at.ok_or(FsError::NoAttribute)?;
        let node = Self::node_mut(&mut inner, ino);
        let gone = node.attributes.remove(at);
        node.touch_ctime();
        Self::release_attribute(&mut inner, ino, gone.cost());
        Ok(())
    }
}
