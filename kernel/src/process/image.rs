//! Where an executable's bytes come from when the loader maps it.
//!
//! The loader used to take the whole ELF as one `Vec<u8>`: `spawn` and
//! `execve` read the file into the kernel heap first, so a 40 MiB program
//! needed 40 MiB of heap for the instant it took to copy it into its frames.
//! The loader now asks an [`Image`] for the header, the program headers and
//! then each segment's bytes in bounded chunks, so a file is streamed from its
//! volume straight into the new address space ([`VfsFile`]). Embedded images
//! and the test suite's synthetic ELFs are plain byte slices. [`validate`]
//! and [`load`] are the program-image seam (S9) every loader goes through.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::fs::openfile::OpenFile;
use crate::fs::vfs::{FileKind, FsError, Id, Node};
use crate::mem::AddressSpace;

use super::elfhdr::Headers;
use super::loader::Loaded;

/// The reason a load fails when the filesystem could not read the image: an
/// I/O error (`EIO`), neither a bad image nor frame exhaustion.
pub const READ_FAILED: &str = "failed to read the executable";

/// A random-access, read-only executable.
pub trait Image {
    /// Size of the file in bytes.
    fn len(&self) -> u64;
    /// Fill all of `buf` from `offset`; an error when the file ends early or
    /// cannot be read.
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), &'static str>;

    /// The image as an open program file whose page cache the loader may map
    /// read-only segments from, shared with every other process running it,
    /// instead of copying them. `None` (the default) when the bytes are not
    /// a file the kernel owns the writes of: an embedded image, a byte
    /// slice, a file on a FAT or FUSE volume, one open for writing.
    fn shared_pages(&self) -> Option<Arc<OpenFile>> {
        None
    }
}

/// Whether `image` is a program this machine runs (seam S9,
/// docs/arch-abstraction-plan.md): its file and program headers, read and
/// validated, or why it is not. Nothing is mapped. Every loader starts here,
/// so a machine with another program format replaces this and [`load`]
/// only.
pub(crate) fn validate<I: Image + ?Sized>(image: &I) -> Result<Headers, &'static str> {
    super::elfhdr::read(image)
}

/// Map the program `headers` describes (from [`validate`]) into `aspace`,
/// clear of `reserved`, with every address moved up by `bias` (0 loads at
/// the link addresses), and charge it to `uid` (seam S9). The image is
/// streamed, never read whole. On error `aspace` may hold part of it; the
/// caller frees the space.
pub(crate) fn load<I: Image + ?Sized>(
    aspace: AddressSpace,
    image: &I,
    headers: &Headers,
    reserved: &[(u64, u64)],
    uid: u32,
    bias: u64,
) -> Result<Loaded, &'static str> {
    super::loader::load_planned(aspace, image, headers, reserved, uid, bias)
}

/// The largest program module the WebAssembly loader reads (its bytes stay
/// in the kernel heap while the program runs: the host compiles them on the
/// program's Worker).
#[cfg(target_arch = "wasm32")]
const MAX_MODULE_BYTES: usize = 32 << 20;

/// The largest memory a WebAssembly module may declare: 1 GiB, in 64 KiB
/// pages (what wasm-ld declares for a `wasm32-wasip1-threads` program).
/// What a program gets is less ([`cap_memory`]).
#[cfg(target_arch = "wasm32")]
const MAX_PROGRAM_PAGES: u32 = 16_384;

/// Load the WebAssembly program `image` into `aspace` (seam S9 on wasm32,
/// stage WA2b): read the module whole, check it against the program
/// contract `want` names (`wasmprog`: a native program imports only
/// `lazyos.syscall` and defines its memory; a WASI program, WA4a, imports
/// its shared memory and the preview 1 functions; both export `_start` and
/// that memory and declare its maximum), and make `aspace` the
/// program's memory, run from those bytes, which the host compiles on the
/// task's Worker. Returns where the heap's break starts: the end of the
/// memory's initial size. Nothing of the module runs here.
///
/// The module's bytes (the host keeps a copy while the program runs) and
/// the memory are charged to `uid` against `aspace`, refunded when the
/// space is freed (`quota::forget_address_space`), as an ELF's segments
/// are: a native program's whole maximum (capped, [`cap_memory`]), a WASI
/// program's initial size ([`memory_charge`]).
#[cfg(target_arch = "wasm32")]
pub(crate) fn load_module<I: Image + ?Sized>(
    aspace: AddressSpace,
    image: &I,
    uid: u32,
    want: wasmprog::Kind,
) -> Result<u64, &'static str> {
    let len = usize::try_from(image.len())
        .ok()
        .filter(|&len| len <= MAX_MODULE_BYTES)
        .ok_or("the module is larger than the loader allows")?;
    // Held on the heap until the program first runs (`aspace::start_program`):
    // spawns of large modules before any runs must not eat the reserve the
    // kernel's infallible allocations need.
    if !crate::task::heap_keeps_reserve(len) {
        return Err(super::loader::OUT_OF_MEMORY);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| super::loader::OUT_OF_MEMORY)?;
    bytes.resize(len, 0);
    read_paced(image, &mut bytes)?;
    let limits = wasmprog::Limits {
        max_module_bytes: MAX_MODULE_BYTES,
        max_memory_pages: MAX_PROGRAM_PAGES,
    };
    // Up to 32 MiB scanned inside the spawn call: paced like any long loop
    // with interrupts off.
    let program = wasmprog::validate_paced(&bytes, limits, crate::latency::window::poll_point)?;
    // The personality the spawn asked for is the one the module was built
    // for: a native start of a WASI module (or the reverse) would bind
    // imports the program never asked for.
    if program.kind != want {
        return Err("the module is not a program of the personality it was started under");
    }
    let program = cap_memory(program)?;
    let bytes = match program.kind {
        wasmprog::Kind::Wasi => route_waits(bytes)?,
        wasmprog::Kind::Native => bytes,
    };
    let len = bytes.len();
    let memory = memory_charge(&program);
    let charge = memory.saturating_add(len as u64);
    crate::quota::charge_space(uid, aspace, charge).map_err(|_| super::loader::OUT_OF_MEMORY)?;
    // `Arc::new` moves the bytes in (a small header, no second copy).
    if !crate::arch::aspace::attach_program(aspace, Arc::new(bytes), program, memory) {
        crate::quota::release_space(uid, aspace, charge);
        return Err("the program's address space is not fresh");
    }
    Ok(program.initial_bytes())
}

/// What a program's memory is charged when it loads. A native program
/// grows it itself (`memory.grow`), which no call sees, so its whole
/// maximum is reserved now: a charge at its next call would let one that
/// never calls hold memory its quota refuses. A WASI program's every
/// `memory.grow` was routed to the kernel ([`route_waits`]), which charges
/// each growth before the host adds it (`arch::wasm::aspace::grow_program`,
/// and `append_private` for the kernel's buffer copies), so only its
/// initial size is charged now: apps that each declare 256 MiB and use a
/// few share one uid's quota.
#[cfg(target_arch = "wasm32")]
fn memory_charge(program: &wasmprog::Program) -> u64 {
    match program.kind {
        wasmprog::Kind::Wasi => program.initial_bytes(),
        wasmprog::Kind::Native => program.max_bytes(),
    }
}

/// `program` with a WASI program's memory maximum lowered to what an app
/// gets ([`crate::limits::WASI_MEMORY_MAX`]): the host makes the shared
/// memory with that maximum, which the module's import accepts (a smaller
/// maximum satisfies a declared one), and the program's own `memory.grow`
/// fails past it as at any maximum. A program whose initial memory is
/// already larger is refused. A native program's memory is its module's
/// own, so one declaring more than [`crate::limits::NATIVE_MEMORY_MAX`] is
/// refused instead.
#[cfg(target_arch = "wasm32")]
fn cap_memory(mut program: wasmprog::Program) -> Result<wasmprog::Program, &'static str> {
    if program.kind != wasmprog::Kind::Wasi {
        if program.max_bytes() > crate::limits::NATIVE_MEMORY_MAX {
            return Err("the program's memory maximum is larger than a program may reserve");
        }
        return Ok(program);
    }
    let cap =
        u32::try_from(crate::limits::WASI_MEMORY_MAX / wasmprog::PAGE_BYTES).unwrap_or(u32::MAX);
    if program.min_pages > cap {
        return Err("the program's initial memory is larger than an app may have");
    }
    program.max_pages = program.max_pages.min(cap);
    Ok(program)
}

/// A WASI program's module with its waits and its `memory.grow` routed to
/// the kernel (`wasmprog::waits`, stage WA4b): every `memory.atomic.wait`
/// would hold the one CPU in the program's own code, and every grow would
/// hold memory its uid was not charged, so the module runs only routed.
/// The rewrite asks the heap before it holds anything that grows with the
/// module (twice the module to count the sites, then the output's bound)
/// and is refused when the heap could not keep its reserve through that.
#[cfg(target_arch = "wasm32")]
fn route_waits(bytes: Vec<u8>) -> Result<Vec<u8>, &'static str> {
    let routed = wasmprog::waits::route(
        &bytes,
        crate::latency::window::poll_point,
        crate::task::heap_keeps_reserve,
    )
    .map_err(|why| {
        if why == wasmprog::waits::NO_MEMORY {
            super::loader::OUT_OF_MEMORY
        } else {
            why
        }
    })?;
    let Some(routed) = routed else {
        return Ok(bytes);
    };
    crate::trace::event!(
        tracefmt::Channel::Proc,
        "WASM:WAITS",
        sites = routed.sites,
        grows = routed.grows,
        helpers = routed.helpers,
        bytes = routed.bytes.len(),
        was = bytes.len()
    );
    Ok(routed.bytes)
}

/// Read `image` whole into `bytes`, a piece at a time with a poll point
/// between (a module is up to 32 MiB, read with interrupts off).
#[cfg(target_arch = "wasm32")]
fn read_paced<I: Image + ?Sized>(image: &I, bytes: &mut [u8]) -> Result<(), &'static str> {
    const PIECE: usize = 64 << 10;
    for (index, piece) in bytes.chunks_mut(PIECE).enumerate() {
        crate::latency::window::poll_point();
        image.read_exact_at((index * PIECE) as u64, piece)?;
    }
    Ok(())
}

impl Image for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), &'static str> {
        let start = usize::try_from(offset).map_err(|_| "read past the end of the image")?;
        let end = start
            .checked_add(buf.len())
            .filter(|&end| end <= <[u8]>::len(self))
            .ok_or("read past the end of the image")?;
        buf.copy_from_slice(&self[start..end]);
        Ok(())
    }
}

impl<const N: usize> Image for [u8; N] {
    fn len(&self) -> u64 {
        N as u64
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), &'static str> {
        self.as_slice().read_exact_at(offset, buf)
    }
}

impl Image for Vec<u8> {
    fn len(&self) -> u64 {
        self.as_slice().len() as u64
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), &'static str> {
        self.as_slice().read_exact_at(offset, buf)
    }
}

/// Which virtual filesystem a [`VfsFile`] is read through.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tree {
    /// The Linux ABI VFS (`fs::abi_*`): what `execve` and Linux spawns see.
    Abi,
    /// The native VFS (`fs::vfs_*`): native spawns and the kernel's own.
    Native,
}

/// A regular file streamed through a VFS, as the caller `id` may read it.
///
/// Where the filesystem has nodes (ext2) the file is resolved once at open
/// and read by node; otherwise it is named by path and each read walks it
/// again. A file replaced while it loads yields a broken image, never kernel
/// memory: every read is bounded by the buffer and checked against the size
/// recorded at open.
pub struct VfsFile {
    tree: Tree,
    id: Id,
    path: String,
    len: u64,
    node: Option<Node>,
}

impl VfsFile {
    /// The regular file at `path` in the Linux ABI VFS, if `id` may read it.
    pub fn abi(id: Id, path: &str) -> Result<VfsFile, FsError> {
        VfsFile::abi_for(id, path, crate::fs::vfs::READ)
    }

    /// [`VfsFile::abi`] checking `mask` (read and execute, for an
    /// interpreter) in the same call that opens the file.
    pub fn abi_for(id: Id, path: &str, mask: u8) -> Result<VfsFile, FsError> {
        let meta = crate::fs::abi_check(id, path, mask)?;
        let mut file = VfsFile::new(Tree::Abi, id, path, meta.kind, meta.size)?;
        file.node = crate::fs::nodes::abi_open_node(id, path, crate::fs::vfs::READ)?;
        Ok(file)
    }

    /// The regular file at `path` in the native VFS, if `id` may read it.
    pub fn native(id: Id, path: &str) -> Result<VfsFile, FsError> {
        let meta = crate::fs::vfs_check(id, path, crate::fs::vfs::READ)?;
        let mut file = VfsFile::new(Tree::Native, id, path, meta.kind, meta.size)?;
        file.node = crate::fs::nodes::vfs_open_node(id, path, crate::fs::vfs::READ)?;
        Ok(file)
    }

    fn new(tree: Tree, id: Id, path: &str, kind: FileKind, len: u64) -> Result<VfsFile, FsError> {
        if kind != FileKind::File {
            return Err(FsError::IsDir);
        }
        Ok(VfsFile {
            tree,
            id,
            path: String::from(path),
            len,
            node: None,
        })
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if let Some(node) = &self.node {
            return node.read(offset, buf);
        }
        match self.tree {
            Tree::Abi => crate::fs::abi_read_at(self.id, &self.path, offset, buf),
            Tree::Native => crate::fs::vfs_read_at(self.id, &self.path, offset, buf),
        }
    }
}

impl Image for VfsFile {
    fn len(&self) -> u64 {
        self.len
    }

    fn shared_pages(&self) -> Option<Arc<OpenFile>> {
        let node = self.node.as_ref().filter(|node| node.image_shareable())?;
        OpenFile::open_image(&self.path, node.clone(), self.len).ok()
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), &'static str> {
        let end = offset
            .checked_add(buf.len() as u64)
            .filter(|&end| end <= self.len)
            .ok_or("read past the end of the image")?;
        let mut filled = 0usize;
        while filled < buf.len() {
            let at = end - (buf.len() - filled) as u64;
            match self.read_at(at, &mut buf[filled..]) {
                Ok(0) => return Err("executable shrank while loading"),
                Ok(read) => filled += read.min(buf.len() - filled),
                Err(_) => return Err(READ_FAILED),
            }
        }
        Ok(())
    }
}
