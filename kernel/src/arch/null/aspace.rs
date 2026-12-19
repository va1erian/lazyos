//! S6, the address space, with no translation behind it: a handle is a
//! number and every operation on it is `unimplemented!()`. The policy
//! (`mem::aspace`, `user_ptr`) is neutral and type-checks against this.

use crate::mem::aspace::{Leaf, MapError, Mapped, Span, Targets, Visit};
use crate::mem::{PhysAddr, UserAddr};
use crate::user_ptr::Pod;

/// An address space: opaque, `Copy`, comparable, and a number for keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct AddressSpace(u64);

impl AddressSpace {
    /// No address space: an empty task slot or record.
    pub const NONE: Self = Self(0);

    /// Which space built on the same tables this is (0: the kernel's).
    #[inline]
    pub const fn generation(self) -> u64 {
        0
    }

    /// Whether `self` and `other` are built on the same tables.
    #[inline]
    pub const fn same_tables(self, other: Self) -> bool {
        self.0 == other.0
    }

    /// A number naming the space's tables.
    #[inline]
    pub const fn tables_id(self) -> u64 {
        self.0
    }

    /// Whether this is [`AddressSpace::NONE`].
    #[inline]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// The handle as a number.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// The handle [`AddressSpace::raw`] gave.
    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

impl core::fmt::LowerHex for AddressSpace {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::LowerHex::fmt(&self.0, f)
    }
}

/// What [`destroy`] gave back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Destroyed {
    /// Table pages returned to the pool.
    pub pooled: usize,
    /// Leaves still mapped in the shared-buffer window at teardown.
    pub stale_window_leaves: usize,
}

/// Whether one frame may be mapped at two places, in one space or in two
/// (rule 2 of docs/arch-abstraction-plan.md): what a shared buffer, a
/// copy-on-write `fork` and a shared file map are made of. A port
/// with page tables has them, as x86-64 does.
pub const ALIASED_MAPPINGS: bool = true;

/// Make sure `space`'s private memory reaches `end`, the heap's new break
/// (`sbrk`): nothing to do where the pages are filled on first touch from
/// the heap's VMA. A WebAssembly program's memory must be grown
/// by its host first (`arch::wasm::aspace::program`).
#[inline(always)]
pub fn grow_private(_space: AddressSpace, _end: u64) -> bool {
    true
}

/// Whether `space`'s memory is grown by its program itself, so copies go
/// at its end ([`append_private`]): never here, a page table has no end.
#[inline(always)]
pub fn grows_itself(_space: AddressSpace) -> bool {
    false
}

/// Grow `space` at its end for a copy of `len` bytes: never here
/// ([`grows_itself`] is false).
#[inline(always)]
pub fn append_private(_space: AddressSpace, _len: u64) -> Option<(u64, u64)> {
    None
}

/// Whether a missing page of `space` may be filled from the kernel's frames
/// on first touch: always here. A WebAssembly program's pages are its own
/// memory's, never a kernel frame (`arch::wasm::aspace::program`).
#[inline(always)]
pub fn fills_on_demand(_space: AddressSpace) -> bool {
    true
}

/// Whether [`grow_private`] charges the quota itself: never here, `sbrk`
/// charges the heap's growth.
#[inline(always)]
pub fn charges_private_growth(_space: AddressSpace) -> bool {
    false
}

/// Whether [`flush`] drops only the space it names.
pub const FLUSH_NAMES_SPACE: bool = false;

/// Whether kernel addresses are a fixed view of memory that nothing maps
/// (WebAssembly's one linear memory). Here the kernel half is page tables,
/// and `mem::map_kernel_range` maps fresh frames into it.
pub const KERNEL_FIXED: bool = false;

/// How many of `pages` pages at `start` a fixed kernel view backs: never
/// called where [`KERNEL_FIXED`] is false.
#[inline(always)]
pub fn fixed_kernel_pages(_start: u64, _pages: u64) -> u64 {
    0
}

/// A new program's space, sharing the kernel half of `boot`.
pub fn new_space(_boot: AddressSpace) -> Option<AddressSpace> {
    unimplemented!()
}

/// Free the space's top-level table; whether it was freed.
///
/// # Safety
///
/// No CPU runs on `space` and nothing maps through it any more.
pub unsafe fn free_root(_space: AddressSpace) -> bool {
    unimplemented!()
}

/// Run on `space` from now on.
///
/// # Safety
///
/// `space` must be live and map the kernel.
pub unsafe fn activate(_space: AddressSpace) {
    unimplemented!()
}

/// Prepare paging for the kernel's own mappings, once at boot.
pub fn init_paging() {
    unimplemented!()
}

/// The root table loaded on this CPU.
pub fn active_root() -> PhysAddr {
    unimplemented!()
}

/// The space this CPU runs now.
pub fn loaded() -> AddressSpace {
    unimplemented!()
}

/// Whether `space` is the one loaded on this CPU (the suite's check that the
/// published space is the loaded one).
#[cfg(lazyos_tests)]
pub fn is_loaded(_space: AddressSpace) -> bool {
    unimplemented!()
}

/// Whether `va`'s kernel leaf is write-combining in fact (the suite's
/// framebuffer check).
#[cfg(lazyos_tests)]
pub fn is_write_combining(_va: u64) -> bool {
    unimplemented!()
}

/// Drop `span` of `space` from the TLBs of `targets`.
#[inline(always)]
pub fn flush(_space: AddressSpace, _span: Span, _targets: Targets) {
    unimplemented!()
}

/// Map `leaf` at `va`.
pub fn map(_space: AddressSpace, _va: u64, _leaf: &Leaf) -> Result<(), MapError> {
    unimplemented!()
}

/// The page mapping `va`, if one is present.
#[inline]
pub fn query(_space: AddressSpace, _va: u64) -> Option<Mapped> {
    unimplemented!()
}

/// The present leaf at `va`.
#[inline]
pub fn leaf(_space: AddressSpace, _va: u64) -> Option<Leaf> {
    unimplemented!()
}

/// Replace the present leaf at `va`, returning the old one.
#[inline]
pub fn set(_space: AddressSpace, _va: u64, _leaf: &Leaf) -> Option<Leaf> {
    unimplemented!()
}

/// Unmap the present leaf at `va`, returning it.
#[inline]
pub fn clear(_space: AddressSpace, _va: u64) -> Option<Leaf> {
    unimplemented!()
}

/// Visit every present leaf in `[start, end)` in address order.
pub fn for_each_leaf(
    _space: AddressSpace,
    _start: u64,
    _end: u64,
    _visit: impl FnMut(u64, Leaf) -> Visit,
) {
    unimplemented!()
}

/// Tear `space` down, handing each leaf to `release`.
///
/// # Safety
///
/// As [`free_root`].
pub unsafe fn destroy(
    _space: AddressSpace,
    _boot: AddressSpace,
    _release: impl FnMut(Leaf) -> bool,
) -> Destroyed {
    unimplemented!()
}

/// Copy `parent`'s private window into `child` (`fork`).
///
/// # Safety
///
/// `child` must be a fresh space nobody runs on.
#[allow(clippy::type_complexity)]
pub unsafe fn clone_private(
    _parent: AddressSpace,
    _child: AddressSpace,
    _inherit: impl FnMut(Leaf) -> Result<Option<(Leaf, Leaf)>, ()>,
) -> Result<(), ()> {
    unimplemented!()
}

/// How many leaves in `[start, end)` satisfy `wanted`.
pub fn count_leaves(
    _space: AddressSpace,
    _start: u64,
    _end: u64,
    _wanted: impl Fn(&Leaf) -> bool,
) -> u64 {
    unimplemented!()
}

/// Free the tables of `[start, end)` that map nothing any more.
pub fn reclaim_empty(_space: AddressSpace, _start: u64, _end: u64, _flush: impl FnMut(u64)) {
    unimplemented!()
}

/// Visit every table and leaf of `space` below `end`.
pub fn walk_all(
    _space: AddressSpace,
    _end: u64,
    _table: impl FnMut(),
    _leaf: impl FnMut(u64, Leaf),
) {
    unimplemented!()
}

/// The next address at or after `va` that may be mapped.
pub fn next_populated(_space: AddressSpace, _va: u64) -> u64 {
    unimplemented!()
}

/// The raw entries on the walk for `va`, top level first (a diagnostic).
pub fn chain(_space: AddressSpace, _va: u64) -> [u64; 4] {
    unimplemented!()
}

/// How many tables a mapping at `va` would have to build.
pub fn missing_tables(_space: AddressSpace, _va: u64) -> u64 {
    unimplemented!()
}

/// The physical address behind the kernel virtual address `va` (DMA).
pub fn kernel_phys(_va: u64) -> Option<PhysAddr> {
    unimplemented!()
}

/// Point the present kernel leaf at `va` at `leaf` in place.
pub fn set_kernel_leaf(_va: u64, _leaf: &Leaf) -> Result<(), &'static str> {
    unimplemented!()
}

/// The size of the page that maps the kernel address `va`, if one does.
pub fn kernel_span(_va: u64) -> Option<u64> {
    unimplemented!()
}

/// Make the kernel page at `va` uncached; its size.
pub fn uncache_kernel(_va: u64) -> Option<u64> {
    unimplemented!()
}

/// Make `[va, va + len)` of the kernel write-combining; the bytes retyped.
pub fn write_combine(_va: u64, _len: u64) -> Result<u64, &'static str> {
    unimplemented!()
}

/// Drop cache lines a caching change left stale.
pub fn drop_stale_lines() {
    unimplemented!()
}

/// Read a `T` from user memory of the running space.
///
/// # Safety
///
/// `user_ptr` checked the range first.
#[inline(always)]
pub unsafe fn load_user<T: Pod>(_addr: UserAddr) -> T {
    unimplemented!()
}

/// Write a `T` to user memory of the running space.
///
/// # Safety
///
/// As [`load_user`].
#[inline(always)]
pub unsafe fn store_user<T: Pod>(_addr: UserAddr, _value: T) {
    unimplemented!()
}

/// Copy `len` bytes of user memory at `src` to `dst`.
///
/// # Safety
///
/// As [`load_user`]; `dst` holds `len` bytes.
#[inline(always)]
pub unsafe fn copy_user_in(_src: UserAddr, _dst: *mut u8, _len: usize) {
    unimplemented!()
}

/// Copy `src` to user memory at `dst`.
///
/// # Safety
///
/// As [`load_user`].
#[inline(always)]
pub unsafe fn copy_user_out(_dst: UserAddr, _src: &[u8]) {
    unimplemented!()
}

/// Run `f` on `len` bytes of user memory at `addr`.
///
/// # Safety
///
/// As [`load_user`].
#[inline(always)]
pub unsafe fn borrow_user<R>(_addr: UserAddr, _len: usize, _f: impl FnOnce(&[u8]) -> R) -> R {
    unimplemented!()
}

/// Run `f` on `len` writable bytes of user memory at `addr`.
///
/// # Safety
///
/// As [`load_user`].
#[inline(always)]
pub unsafe fn borrow_user_mut<R>(
    _addr: UserAddr,
    _len: usize,
    _f: impl FnOnce(&mut [u8]) -> R,
) -> R {
    unimplemented!()
}
