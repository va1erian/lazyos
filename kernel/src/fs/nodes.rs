//! Opening files as VFS nodes from either mount table (`vfs/node.rs`): the
//! descriptor layer (`openfile`) and the program loader (`process::image`)
//! resolve a file once and then read it by node.

use super::vfs::{FsError, Id, Meta, Node};

/// Open the regular file at `path` in the Linux ABI table as a node, after
/// checking `mask` for `id`. `Ok(None)` when its filesystem has no nodes.
pub fn abi_open_node(id: Id, path: &str, mask: u8) -> Result<Option<Node>, FsError> {
    super::abi_with(|vfs| vfs.open_node(id, path, mask)).unwrap_or(Err(FsError::NotFound))
}

/// [`abi_open_node`], unchecked for the file `created`, with the names of
/// its filesystem still held ([`Vfs::open_node_as`]).
///
/// [`Vfs::open_node_as`]: super::vfs::Vfs::open_node_as
pub fn abi_open_node_as(
    id: Id,
    path: &str,
    mask: u8,
    created: Option<super::vfs::Created>,
) -> Result<(Option<Node>, Option<super::vfs::NamesGuard>), FsError> {
    super::abi_with(|vfs| vfs.open_node_as(id, path, mask, created))
        .unwrap_or(Err(FsError::NotFound))
}

/// [`abi_open_node`] in the native table.
pub fn vfs_open_node(id: Id, path: &str, mask: u8) -> Result<Option<Node>, FsError> {
    super::with(|vfs| vfs.open_node(id, path, mask)).unwrap_or(Err(FsError::NotFound))
}

/// What `path` names in the Linux ABI table: its filesystem instance and
/// its metadata ([`Vfs::identity`](super::vfs::Vfs::identity)), no
/// permission checked.
pub fn abi_identity(path: &str) -> Result<(usize, Meta), FsError> {
    super::abi_with(|vfs| vfs.identity(path)).unwrap_or(Err(FsError::NotFound))
}

/// The filesystem instance holding `path` in the Linux ABI table.
pub fn abi_fs_arc(path: &str) -> Option<alloc::sync::Arc<dyn super::vfs::Filesystem>> {
    super::abi_with(|vfs| vfs.fs_arc(path)).flatten()
}

/// The filesystem instance holding `path` in the native table.
pub fn native_fs_arc(path: &str) -> Option<alloc::sync::Arc<dyn super::vfs::Filesystem>> {
    super::with(|vfs| vfs.fs_arc(path)).flatten()
}

/// Whether the native and Linux ABI tables put one filesystem instance at
/// `path` (both none counts).
pub fn tables_agree(path: &str) -> bool {
    match (native_fs_arc(path), abi_fs_arc(path)) {
        (Some(native), Some(abi)) => core::ptr::addr_eq(
            alloc::sync::Arc::as_ptr(&native),
            alloc::sync::Arc::as_ptr(&abi),
        ),
        (native, abi) => native.is_none() && abi.is_none(),
    }
}

/// `EXDEV` when `a` and `b` are on two filesystem instances. A rename
/// refuses that before it takes any names lock: deciding about open
/// files would otherwise take the other instance's while it holds one
/// (`vfs/nameslock.rs`, one instance at a time).
pub fn same_instance(
    a: Option<alloc::sync::Arc<dyn super::vfs::Filesystem>>,
    b: Option<alloc::sync::Arc<dyn super::vfs::Filesystem>>,
) -> Result<(), FsError> {
    match (a, b) {
        (Some(a), Some(b))
            if !core::ptr::addr_eq(alloc::sync::Arc::as_ptr(&a), alloc::sync::Arc::as_ptr(&b)) =>
        {
            Err(FsError::CrossDevice)
        }
        _ => Ok(()),
    }
}

/// After a write through a node: `meta` is the current metadata of `path`
/// in the Linux ABI table's caches. The open file tells its watchers itself.
pub fn abi_refresh(path: &str, meta: Meta) {
    super::abi_with(|vfs| vfs.refresh(path, meta));
    super::coherence::abi_changed_quietly(
        path,
        super::coherence::Change::Content,
        &Ok::<(), FsError>(()),
    );
}

/// `path` named the one way the open-file registry keys it: through the first
/// mount of the filesystem that holds it (`/tmp/x` and `/transient/x` are one
/// ramfs file, so one key). The text itself when the table is not up.
pub fn abi_canonical(path: &str) -> alloc::string::String {
    super::abi_with(|vfs| vfs.canonical_path(path))
        .unwrap_or_else(|| super::vfs::Path::parse(path).to_path_string())
}
