//! S5: the address-space layout, the user range every pointer check uses,
//! and `phys_view` over allocator frames.

use alloc::format;
use alloc::string::String;

use crate::mem::layout::{
    is_page_aligned, is_user, is_user_range, page_down, page_offset, page_up, KERNEL_BASE,
    PAGE_SHIFT, PAGE_SIZE, SHARED_WINDOW, USER_END, USER_TOP,
};
use crate::mem::{self, PhysAddr, UserAddr};
use crate::tests::UserBuf;

/// The windows are page aligned, ordered and disjoint: private user memory,
/// then the shared-buffer window, then (after a gap) the kernel.
pub fn windows_are_ordered() -> Result<(), String> {
    check!(
        PAGE_SIZE.is_power_of_two(),
        "page size {PAGE_SIZE} is not a power of two"
    );
    check!(
        PAGE_SIZE == 1 << PAGE_SHIFT,
        "PAGE_SHIFT {PAGE_SHIFT} disagrees"
    );
    for (name, addr) in [
        ("USER_TOP", USER_TOP),
        ("USER_END", USER_END),
        ("KERNEL_BASE", KERNEL_BASE),
    ] {
        check!(
            is_page_aligned(addr),
            "{name} {addr:#x} is not page aligned"
        );
    }
    check!(0 < USER_TOP, "no private user window");
    check!(
        SHARED_WINDOW.start == USER_TOP && SHARED_WINDOW.start < SHARED_WINDOW.end,
        "shared window {SHARED_WINDOW:x?} does not follow USER_TOP {USER_TOP:#x}"
    );
    check!(
        SHARED_WINDOW.end == USER_END,
        "shared window ends before USER_END"
    );
    check!(USER_END <= KERNEL_BASE, "user range overlaps the kernel");
    check!(mem::HEAP_START >= KERNEL_BASE, "heap below the kernel base");
    Ok(())
}

/// The page helpers at their edges, overflow included.
pub fn page_helpers() -> Result<(), String> {
    let mask = PAGE_SIZE - 1;
    for addr in [
        0,
        1,
        mask,
        PAGE_SIZE,
        PAGE_SIZE + 1,
        USER_TOP - 1,
        u64::MAX - mask,
    ] {
        check!(page_down(addr) == addr & !mask, "page_down({addr:#x})");
        check!(page_offset(addr) == addr & mask, "page_offset({addr:#x})");
        check!(
            page_down(addr) + page_offset(addr) == addr,
            "page_down + page_offset != {addr:#x}"
        );
    }
    check!(page_up(0) == Some(0), "page_up(0)");
    check!(page_up(1) == Some(PAGE_SIZE), "page_up(1)");
    check!(page_up(PAGE_SIZE) == Some(PAGE_SIZE), "page_up(PAGE_SIZE)");
    check!(
        page_up(u64::MAX - mask) == Some(u64::MAX - mask),
        "page_up(last page)"
    );
    check!(
        page_up(u64::MAX - mask + 1).is_none(),
        "page_up past the top did not fail"
    );
    check!(
        page_up(u64::MAX).is_none(),
        "page_up(u64::MAX) did not fail"
    );
    Ok(())
}

/// The user range ends at `USER_END`, shared window included, and nothing
/// above it (the non-canonical hole, the kernel) is ever a user address.
pub fn user_range_edges() -> Result<(), String> {
    let inside = [
        0,
        USER_TOP - 1,
        USER_TOP,
        SHARED_WINDOW.start + PAGE_SIZE,
        USER_END - 1,
    ];
    let outside = [
        USER_END,
        USER_END + PAGE_SIZE,
        0x8000_0000_0000_1000,
        KERNEL_BASE,
        u64::MAX,
    ];
    for addr in inside {
        check!(is_user(addr), "{addr:#x} refused as a user address");
        check!(
            UserAddr::new(addr).map(UserAddr::as_u64) == Some(addr),
            "UserAddr::new({addr:#x})"
        );
    }
    for addr in outside {
        check!(!is_user(addr), "{addr:#x} accepted as a user address");
        check!(
            UserAddr::new(addr).is_none(),
            "UserAddr::new({addr:#x}) accepted"
        );
    }
    check!(
        is_user_range(USER_END - 8, 8),
        "a range ending at USER_END refused"
    );
    check!(
        !is_user_range(USER_END - 8, 9),
        "a range past USER_END accepted"
    );
    check!(is_user_range(0, USER_END), "the whole user range refused");
    check!(!is_user_range(u64::MAX, 1), "an overflowing range accepted");
    check!(
        UserAddr::range(USER_END, 0).is_none() && UserAddr::range(USER_END - 8, 9).is_none(),
        "UserAddr::range past USER_END"
    );
    Ok(())
}

/// The `UserAddr` the copy seams take (WA0b): `validated` keeps the number,
/// a step inside a range is the plain sum, and a copy longer than one piece
/// (`user_ptr::COPY_PIECE`) lands and reads back whole through the seams,
/// whose piece starts are those steps. The copy uses the harness's trusted
/// pointers (a kernel buffer), which is the one case `validated` documents
/// for an address no walk checked.
pub fn user_addr_steps() -> Result<(), String> {
    use crate::user_ptr::{self, COPY_PIECE};
    let base = USER_END - 3 * PAGE_SIZE;
    let addr = UserAddr::validated(base);
    check!(addr.as_u64() == base, "validated changed {base:#x}");
    check!(
        (addr + PAGE_SIZE).as_u64() == base + PAGE_SIZE,
        "UserAddr + {PAGE_SIZE} is not the sum"
    );
    check!(
        addr.wrapping_add(7).as_u64() == base + 7 && UserAddr::new(base) == Some(addr),
        "wrapping_add or the checked constructor disagrees"
    );
    // Real user memory, reached with validation on: the case runs where a
    // program's memory is not the kernel's.
    let len = 2 * COPY_PIECE + 13;
    let pattern: alloc::vec::Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let target = UserBuf::new(len)?;
    let trusted = user_ptr::set_trust_kernel_pointers(false);
    let result = (|| {
        check!(
            user_ptr::try_copy_to(target.addr(), &pattern).is_ok(),
            "a three-piece copy out was refused"
        );
        check!(
            user_ptr::try_read_vec(target.addr(), len).as_deref() == Ok(&pattern[..]),
            "a three-piece copy did not read back"
        );
        check!(
            target.bytes()? == pattern,
            "the user buffer does not hold the copy"
        );
        Ok(())
    })();
    user_ptr::set_trust_kernel_pointers(trusted);
    result
}

/// The real validator refuses ranges outside the user range, even where the
/// kernel has memory mapped. (The walk refused these before S5 too; what the
/// up-front check adds is that a range crossing `USER_END` materialises
/// nothing below it, which needs a process and is left to A3's soak.)
pub fn validator_refuses_outside() -> Result<(), String> {
    let local = 0u64;
    let kernel = crate::arch::layout::kernel_address((&raw const local).cast());
    check!(
        !is_user(kernel),
        "a kernel stack address {kernel:#x} counts as user"
    );
    for (addr, len) in [
        (kernel, 8usize),
        (USER_END - 8, 16),
        (USER_END, 1),
        (u64::MAX - 3, 8),
    ] {
        for write in [false, true] {
            check!(
                crate::ipc::syscalls::access_range(addr, len, write).is_err(),
                "access_range({addr:#x}, {len}, write={write}) accepted"
            );
        }
    }
    check!(
        crate::ipc::syscalls::access_range(kernel, 0, false).is_ok(),
        "an empty range at a kernel address was refused"
    );
    Ok(())
}

/// What is written through one view of a frame is read through another, and
/// a zeroed frame reads as zero.
pub fn phys_view_round_trip() -> Result<(), String> {
    let frame = mem::alloc_zeroed_frame().ok_or("no frame")?;
    let page = PAGE_SIZE as usize;
    let result = (|| {
        let view = mem::phys_view(frame, page);
        for offset in (0..page).step_by(61) {
            // SAFETY: the frame is ours (just allocated) and `offset < page`.
            let byte = unsafe { view.add(offset).read_volatile() };
            check!(byte == 0, "zeroed frame byte {offset} is {byte:#x}");
            // SAFETY: as above.
            unsafe { view.add(offset).write_volatile(offset as u8 ^ 0x5a) };
        }
        let word = mem::phys_view(frame + 8, 8).cast::<u64>();
        // SAFETY: `frame + 8 .. frame + 16` lies in the frame; aligned.
        let _ = unsafe { word.read_volatile() };
        let again = mem::phys_view(frame, page);
        for offset in (0..page).step_by(61) {
            // SAFETY: as above.
            let byte = unsafe { again.add(offset).read_volatile() };
            check!(byte == offset as u8 ^ 0x5a, "byte {offset} did not survive");
        }
        check!(
            format!("{:?}", PhysAddr::new(0x2a0)) == "PhysAddr(0x2a0)",
            "PhysAddr's Debug changed"
        );
        check!((frame + 16) - frame == 16, "PhysAddr arithmetic");
        Ok(())
    })();
    mem::free_frame(frame);
    result
}

/// A hundred thousand frames written and read back through `phys_view`, and
/// the allocator's live count where it started.
pub fn phys_view_soak() -> Result<(), String> {
    let live = |s: mem::FrameStats| s.allocated - s.freed;
    let before = live(mem::frame_stats());
    for round in 0..100_000u64 {
        let frame = mem::alloc_frame().ok_or("out of frames")?;
        let view = mem::phys_view(frame, PAGE_SIZE as usize).cast::<u64>();
        let last = PAGE_SIZE as usize / 8 - 1;
        // SAFETY: the frame is ours until the free below; both words lie in it.
        let ok = unsafe {
            view.write_volatile(round);
            view.add(last).write_volatile(!round);
            view.read_volatile() == round && view.add(last).read_volatile() == !round
        };
        let freed = mem::free_frame(frame);
        check!(ok, "round {round}: the frame did not keep its words");
        check!(freed, "round {round}: free_frame refused {frame:?}");
        if round % 4096 == 0 {
            crate::latency::window::poll_point();
        }
    }
    let after = live(mem::frame_stats());
    check!(
        after == before,
        "live frames {before} before, {after} after"
    );
    Ok(())
}
