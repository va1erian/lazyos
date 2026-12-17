//! The static ELF64 segment loader.
//!
//! An executable is attacker-controlled input: any user who can write a file
//! to `/tmp` and set its exec bit reaches this code through `execve`. So the
//! loader works in two phases. [`plan`] validates every `PT_LOAD` header
//! against the address-space layout without mapping anything; only a plan
//! that passed is handed to [`map_plan`]. That keeps the arithmetic on
//! untrusted `p_vaddr`/`p_memsz` in one small, testable place.
//!
//! Nothing here holds the whole file: the [`Image`] is read header first,
//! then segment by segment in [`CHUNK`]-sized pieces copied straight into the
//! new frames. Pages that hold file bytes are mapped eagerly; a segment's
//! `.bss` tail beyond its last file page is an `Anon` VMA, zero-filled on
//! first touch like any anonymous memory. So the eager cost of a load is
//! bounded by the file's size, not by what its headers claim, and there is no
//! cap on image size or segment count beyond the layout itself.
//!
//! The exception is the read-only part of a program that lives in a file the
//! kernel owns the writes of ([`Image::shared_pages`]): its read-only,
//! page-aligned segments (the text and read-only data, the bulk of a big
//! program) are not copied at all. They become [`Kind::FileImage`] VMAs over
//! the file's page cache, demand-faulted and shared, so every process
//! running the program holds one copy of them and a load reads nothing for
//! them. The file is held busy while any process runs it
//! (`fs::openfile::image`), which is what keeps those shared pages the
//! program's own.

use crate::mem::PhysAddr;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::elfhdr::{self, Headers, PF_W, PF_X, PT_LOAD};
use super::image::Image;
use crate::fs::openfile::OpenFile;
use crate::mem;
use crate::mem::vma::{Kind, Prot};
use crate::mem::AddressSpace;
use crate::mem::PAGE_SIZE;

/// Bytes read from the image per copy step: bounds the loader's heap use and
/// keeps the number of filesystem calls for a large program small.
pub const CHUNK: usize = 128 * 1024;

/// The load failures that mean frames or page-table pages ran out (`ENOMEM`):
/// callers classify a reason with [`is_out_of_memory`], by exact match, so a
/// new image-validation message can never be mistaken for one.
pub const OUT_OF_MEMORY: &str = "out of memory";
pub const WIDEN_FAILED: &str = "failed to widen shared page";
pub const MAP_SEGMENT_FAILED: &str = "failed to map segment";
pub const MAP_PAGE_FAILED: &str = "failed to map user page";
/// The image's segments do not fit the running uid's `UserMemory` quota.
pub const QUOTA_EXCEEDED: &str = "user memory quota exceeded";

/// Whether a loader reason is frame exhaustion (or the uid's memory quota)
/// rather than a bad image.
pub fn is_out_of_memory(reason: &str) -> bool {
    [
        OUT_OF_MEMORY,
        WIDEN_FAILED,
        MAP_SEGMENT_FAILED,
        MAP_PAGE_FAILED,
        QUOTA_EXCEEDED,
    ]
    .contains(&reason)
}

/// What a successful load produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub entry: u64,
    /// Page-aligned end of the highest segment: where a heap may begin.
    pub end: u64,
    /// `AT_PHDR`, `AT_PHENT`, `AT_PHNUM` for the start stack.
    pub phdr: u64,
    pub phent: u16,
    pub phnum: u16,
}

/// One validated `PT_LOAD` segment.
#[derive(Clone, Copy)]
struct Segment {
    vaddr: u64,
    /// Byte end of the in-memory image (`vaddr + p_memsz`).
    vend: u64,
    /// Page-aligned `[start, end)` covering `[vaddr, vend)`.
    start: u64,
    end: u64,
    prot: Prot,
    offset: u64,
    filesz: u64,
    /// `[lazy_start, lazy_end)` is the demand-zero `.bss` tail (empty when
    /// equal); every other page of `[start, end)` is mapped eagerly.
    lazy_start: u64,
    lazy_end: u64,
    /// Whether the segment can be mapped from the file's page cache instead
    /// of copied: see [`shareable`].
    shareable: bool,
}

/// Validate `headers` against the file length and the layout.
///
/// `reserved` lists half-open windows (heap, mmap area, stack...) the image
/// must stay out of, because the kernel maps those itself.
fn plan(
    headers: &Headers,
    file_len: u64,
    reserved: &[(u64, u64)],
    bias: u64,
) -> Result<Vec<Segment>, &'static str> {
    let mut segments: Vec<Segment> = Vec::new();
    for header in headers.phdrs().iter().filter(|ph| ph.kind == PT_LOAD) {
        let (mem_size, file_size) = (header.memsz, header.filesz);
        if mem_size == 0 {
            continue;
        }
        // A position-independent image loaded at `bias` (a dynamically
        // linked program and its interpreter): every address moves by it.
        let vaddr = header.vaddr.checked_add(bias).ok_or("segment wraps")?;
        if file_size > mem_size {
            return Err("segment filesz exceeds memsz");
        }
        let vend = vaddr.checked_add(mem_size).ok_or("segment wraps")?;
        let end = vend.checked_add(PAGE_SIZE - 1).ok_or("segment wraps")? & !(PAGE_SIZE - 1);
        let start = vaddr & !(PAGE_SIZE - 1);
        // No lower bound: musl's static-PIE fixtures are linked at address 0
        // and relocate themselves, so page 0 is a legal load address here.
        if end > mem::USER_TOP {
            return Err("segment outside the loadable range");
        }
        if reserved.iter().any(|&(lo, hi)| start < hi && lo < end) {
            return Err("segment overlaps reserved region");
        }
        let file_end = header
            .offset
            .checked_add(file_size)
            .ok_or("segment data range")?;
        if file_end > file_len {
            return Err("segment data out of file");
        }
        let mut prot = Prot::READ;
        if header.flags & PF_W != 0 {
            prot = prot | Prot::WRITE;
        }
        if header.flags & PF_X != 0 {
            prot = prot | Prot::EXEC;
        }
        segments.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        segments.push(Segment {
            vaddr,
            vend,
            start,
            end,
            prot,
            offset: header.offset,
            filesz: file_size,
            // In range: `vaddr + filesz <= vend`, already checked.
            lazy_start: (vaddr + file_size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1),
            lazy_end: end,
            shareable: false,
        });
    }
    // Sorted, distinct segments may share a boundary page but never a byte:
    // one pass over neighbours instead of a pairwise check.
    segments.sort_unstable_by_key(|segment| segment.vaddr);
    for index in 1..segments.len() {
        let (before, after) = (segments[index - 1], segments[index]);
        if after.vaddr < before.vend {
            return Err("overlapping segments");
        }
        // A last page the next segment also uses is mapped eagerly, so the
        // two segments' protections can be merged on one present page.
        if after.start < before.end {
            let shared = before.end - PAGE_SIZE;
            let previous = &mut segments[index - 1];
            previous.lazy_end = previous.lazy_end.min(shared);
        }
    }
    mark_shareable(&mut segments);
    let entry = headers.entry().wrapping_add(bias);
    if !segments
        .iter()
        .any(|seg| entry >= seg.vaddr && entry < seg.vend)
    {
        return Err("entry point outside loaded segments");
    }
    Ok(segments)
}

/// Decide which of the sorted, validated `segments` the page cache can back.
///
/// A segment qualifies when its bytes are all file bytes (`filesz == memsz`:
/// no `.bss` tail to zero), they sit in the file at the same offset within a
/// page as in memory (so a file page is a memory page), nothing may write
/// them, and no neighbour shares one of its pages (such a page is built from
/// two segments' bytes and is mapped by [`map_eager_page`]).
fn mark_shareable(segments: &mut [Segment]) {
    // Highest end of the segments before; they are sorted by address.
    let mut covered = 0u64;
    for index in 0..segments.len() {
        let next_start = segments.get(index + 1).map(|next| next.start);
        let segment = &mut segments[index];
        segment.shareable = shareable(segment)
            && segment.start >= covered
            && next_start.is_none_or(|start| start >= segment.end);
        covered = covered.max(segment.end);
    }
}

fn shareable(segment: &Segment) -> bool {
    !segment.prot.has_write()
        && segment.filesz > 0
        && segment.filesz == segment.vend - segment.vaddr
        && segment.vaddr % PAGE_SIZE == segment.offset % PAGE_SIZE
}

/// Map a program's `PT_LOAD` segments into `table` and describe the result.
///
/// Pages are mapped with the protection the ELF header asks for: read always,
/// write only for `PF_W`, execute only for `PF_X`. Each segment is recorded as
/// a `File` VMA (its lazy `.bss` tail as `Anon`) so `munmap`/`mprotect` and
/// diagnostics see the same layout the hardware does. A page shared by two
/// segments gets the union of their protections (PTE and VMA alike), so
/// neither segment faults on its own accesses.
///
/// The segments' address-space bytes are charged to `uid`'s `UserMemory`
/// quota against `table` before anything is mapped (issue #265), so an image
/// its user cannot afford is refused with [`QUOTA_EXCEEDED`] and costs no
/// frame; freeing the table refunds the charge.
///
/// On error `table` may hold a partial image; the caller owns it and frees it
/// with [`mem::free_user_table`].
pub fn load_segments<I: Image + ?Sized>(
    table: AddressSpace,
    image: &I,
    reserved: &[(u64, u64)],
    uid: u32,
) -> Result<Loaded, &'static str> {
    let headers = super::image::validate(image)?;
    super::image::load(table, image, &headers, reserved, uid, 0)
}

/// [`load_segments`] for headers already read, with every address moved up by
/// `bias` (a page multiple; `0` loads at the link addresses). The entry point
/// and `AT_PHDR` of the result carry the bias.
pub(in crate::process) fn load_planned<I: Image + ?Sized>(
    table: AddressSpace,
    image: &I,
    headers: &Headers,
    reserved: &[(u64, u64)],
    uid: u32,
    bias: u64,
) -> Result<Loaded, &'static str> {
    let mut segments = plan(headers, image.len(), reserved, bias)?;
    // Without a file to share pages of, every segment is copied as before.
    let backing = image.shared_pages();
    if backing.is_none() {
        segments
            .iter_mut()
            .for_each(|segment| segment.shareable = false);
    }
    // The shared segments hold no private page: they are not charged.
    crate::quota::charge_space(uid, table, span_bytes(&segments)).map_err(|_| QUOTA_EXCEEDED)?;
    map_plan(table, image, &segments, backing)?;
    let phdr = elfhdr::phdr_address(headers);
    Ok(Loaded {
        entry: headers.entry().wrapping_add(bias),
        end: segments.iter().map(|seg| seg.end).max().unwrap_or(0),
        phdr: if phdr == 0 {
            0
        } else {
            phdr.wrapping_add(bias)
        },
        phent: elfhdr::PHDR_SIZE,
        phnum: headers.phdrs().len() as u16,
    })
}

/// The address-space bytes `segments` cover: each segment's page span, with
/// a boundary page two neighbours share counted once (`plan` sorted them and
/// guaranteed they share at most that page).
pub fn span_bytes_of(spans: &[(u64, u64)]) -> u64 {
    let mut total = 0u64;
    let mut covered = 0u64;
    for &(start, end) in spans {
        total += end - start.max(covered).min(end);
        covered = covered.max(end);
    }
    total
}

fn span_bytes(segments: &[Segment]) -> u64 {
    let spans: Vec<(u64, u64)> = segments
        .iter()
        .filter(|seg| !seg.shareable)
        .map(|seg| (seg.start, seg.end))
        .collect();
    span_bytes_of(&spans)
}

/// Map and fill every planned segment.
fn map_plan<I: Image + ?Sized>(
    table: AddressSpace,
    image: &I,
    segments: &[Segment],
    backing: Option<Arc<OpenFile>>,
) -> Result<(), &'static str> {
    // Page base -> backing frame; a map so per-page lookups stay logarithmic.
    let mut pages: BTreeMap<u64, u64> = BTreeMap::new();
    // Current protection per eager page, and the pages two segments share.
    let mut prots: BTreeMap<u64, Prot> = BTreeMap::new();
    let mut shared: Vec<u64> = Vec::new();
    let mut chunk = Vec::new();
    chunk.try_reserve_exact(CHUNK).map_err(|_| OUT_OF_MEMORY)?;
    chunk.resize(CHUNK, 0u8);

    for segment in segments {
        if let (true, Some(file)) = (segment.shareable, &backing) {
            map_shared(table, segment, file);
            continue;
        }
        // The file pages, then a last page shared with the next segment.
        let tail = segment.lazy_end.max(segment.lazy_start);
        for range in [segment.start..segment.lazy_start, tail..segment.end] {
            for (index, va) in range.step_by(PAGE_SIZE as usize).enumerate() {
                map_eager_page(table, va, segment.prot, &mut pages, &mut prots, &mut shared)?;
                if index % 64 == 63 {
                    breathe();
                }
            }
        }
        copy_segment(image, &pages, segment, &mut chunk)?;
        mem::vma::insert(table, segment.start, segment.end, segment.prot, Kind::File);
        if segment.lazy_start < segment.lazy_end {
            mem::vma::insert(
                table,
                segment.lazy_start,
                segment.lazy_end,
                segment.prot,
                Kind::Anon,
            );
        }
    }
    // Segment VMAs were inserted whole; restate the shared pages with the
    // union the PTEs now carry.
    for va in shared {
        mem::vma::insert(table, va, va + PAGE_SIZE, prots[&va], Kind::File);
    }
    Ok(())
}

/// Map a shareable segment over the page cache of its program file: nothing
/// is read or allocated now, a fault maps (and on first use reads) the page.
/// Its first byte's file offset is its page's, which [`mark_shareable`]
/// showed to be at the same place in the page as the address.
fn map_shared(table: AddressSpace, segment: &Segment, file: &Arc<OpenFile>) {
    let in_page = segment.vaddr - segment.start;
    mem::vma::insert_file(
        table,
        segment.start,
        segment.end,
        segment.prot,
        Kind::FileImage,
        Arc::clone(file),
        segment.offset - in_page,
    );
}

/// Back `va` with a zeroed frame, or widen the protection of a page an
/// earlier segment already mapped.
fn map_eager_page(
    table: AddressSpace,
    va: u64,
    prot: Prot,
    pages: &mut BTreeMap<u64, u64>,
    prots: &mut BTreeMap<u64, Prot>,
    shared: &mut Vec<u64>,
) -> Result<(), &'static str> {
    if let Some(current) = prots.get_mut(&va) {
        let union = *current | prot;
        if union != *current {
            if !mem::protect_range(table, va, va + PAGE_SIZE, union) {
                return Err(WIDEN_FAILED);
            }
            *current = union;
        }
        shared.push(va);
        return Ok(());
    }
    let phys = mem::alloc_zeroed_frame().ok_or(OUT_OF_MEMORY)?;
    if !mem::map_page_in(
        table,
        va,
        mem::user_leaf(phys, prot, mem::aspace::Kind::Anon),
    ) {
        mem::free_frame(phys);
        return Err(MAP_SEGMENT_FAILED);
    }
    pages.insert(va, phys.as_u64());
    prots.insert(va, prot);
    Ok(())
}

/// Stream a segment's file bytes into its mapped frames, [`CHUNK`] at a time.
fn copy_segment<I: Image + ?Sized>(
    image: &I,
    pages: &BTreeMap<u64, u64>,
    segment: &Segment,
    chunk: &mut [u8],
) -> Result<(), &'static str> {
    let mut copied = 0u64;
    while copied < segment.filesz {
        let count = (segment.filesz - copied).min(chunk.len() as u64) as usize;
        let piece = &mut chunk[..count];
        image.read_exact_at(segment.offset + copied, piece)?;
        copy_to_pages(pages, segment.vaddr + copied, piece);
        copied += count as u64;
        breathe();
    }
    Ok(())
}

/// Between two steps of a large load: let interrupts in when the caller may
/// sleep. Every caller of the loader is a syscall or a spawn that holds no
/// lock while it loads (the new address space is owned by its guard, and the
/// task table is taken only afterwards); before the scheduler starts this
/// does nothing (`block::iowait::breathe`).
fn breathe() {
    crate::block::iowait::breathe(crate::block::Wait::MaySleep);
}

/// Copy `bytes` to user address `va` through the frames in `pages`.
fn copy_to_pages(pages: &BTreeMap<u64, u64>, mut va: u64, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        // A big program is thousands of pages (`latency::window`).
        crate::latency::window::poll_point();
        let in_page = (va & (PAGE_SIZE - 1)) as usize;
        let count = (PAGE_SIZE as usize - in_page).min(bytes.len());
        // INVARIANT: every page holding file bytes is eager (`lazy_start` is
        // the first page past the file bytes), and `map_plan` mapped it.
        let phys = pages[&(va & !(PAGE_SIZE - 1))];
        let dst = mem::phys_view(PhysAddr::new(phys), PAGE_SIZE as usize).wrapping_add(in_page);
        // SAFETY: `dst..dst + count` stays inside one freshly mapped frame
        // (`count <= PAGE_SIZE - in_page`) reachable through the physical map, and
        // the source is the loader's own chunk buffer.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, count);
        }
        va += count as u64;
        bytes = &bytes[count..];
    }
}
