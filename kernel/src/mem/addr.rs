//! S5: the kernel's own address types.
//!
//! [`PhysAddr`] names physical memory: a frame from the allocator, a page
//! table, a firmware table. The kernel reads and writes it through
//! [`super::phys_view`], never by turning the number into a pointer itself.
//! [`UserAddr`] is an address a program handed in, checked once against the
//! user range (`layout::USER_END`) and kept as a type so a validated address
//! cannot be confused with a kernel one. The backend converts these to its
//! CPU's own types at its edge (`arch/x86_64/addr.rs`).

use core::fmt;
use core::ops::{Add, AddAssign, Sub};

use super::layout;

/// A physical address.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct PhysAddr(u64);

/// Physical addresses are at most 52 bits wide; a wider number is a bug in
/// the caller, as it was with the `x86_64` crate's type this replaces.
const PHYS_BITS: u32 = 52;

impl PhysAddr {
    /// The address `addr`. Panics if it has bits above the 52 physical
    /// address bits set.
    #[inline]
    pub const fn new(addr: u64) -> Self {
        assert!(
            addr >> PHYS_BITS == 0,
            "physical address wider than 52 bits"
        );
        Self(addr)
    }

    /// Address zero.
    #[inline]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// The address as a number.
    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Whether this is address zero.
    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for PhysAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PhysAddr({:#x})", self.0)
    }
}

impl fmt::LowerHex for PhysAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}

impl Add<u64> for PhysAddr {
    type Output = Self;
    #[inline]
    fn add(self, rhs: u64) -> Self {
        // Checked in every build, as the `x86_64` crate's type was (so is
        // `Sub`): a wrapped sum would name a valid but wrong frame.
        match self.0.checked_add(rhs) {
            Some(sum) => Self::new(sum),
            None => panic!("physical address overflow"),
        }
    }
}

impl AddAssign<u64> for PhysAddr {
    #[inline]
    fn add_assign(&mut self, rhs: u64) {
        *self = *self + rhs;
    }
}

impl Sub<PhysAddr> for PhysAddr {
    type Output = u64;
    #[inline]
    fn sub(self, rhs: PhysAddr) -> u64 {
        match self.0.checked_sub(rhs.0) {
            Some(difference) => difference,
            None => panic!("physical address underflow"),
        }
    }
}

/// A user address that `UserAddr::new`/`range` or `user_ptr`'s check
/// accepted: below `layout::USER_END`, except in the cases `validated`
/// names (an empty range, the test harness's trusted pointers). Stepping
/// with `+` or `wrapping_add` stays in range only inside a range checked as
/// a whole. It says nothing about what is mapped there; the page-table walk
/// decides that.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(transparent)]
pub struct UserAddr(u64);

impl UserAddr {
    /// `addr` if a program may name it, else `None`.
    #[inline]
    pub const fn new(addr: u64) -> Option<Self> {
        if layout::is_user(addr) {
            Some(Self(addr))
        } else {
            None
        }
    }

    /// `[addr, addr + len)` if it lies wholly in the user range (the end may
    /// be `USER_END` itself) and `addr` is a user address, else `None`.
    #[inline]
    pub const fn range(addr: u64, len: u64) -> Option<Self> {
        if layout::is_user(addr) && layout::is_user_range(addr, len) {
            Some(Self(addr))
        } else {
            None
        }
    }

    /// `addr`, which the caller has just validated with the page walk
    /// (`ipc::syscalls::access_range` or `access_resident`, through
    /// `user_ptr`'s check). Those refuse a range that `UserAddr::range`
    /// refuses before walking it, so a second compare would only cost the
    /// copy path. Two
    /// cases pass any address: an empty range, whose address reaches no
    /// seam, and the test harness's trusted-pointer mode
    /// (`user_ptr::set_trust_kernel_pointers`), which hands kernel buffers
    /// to the syscall surface on purpose and so to the copy seams, where
    /// x86-64 reaches them as it reaches user memory.
    #[inline(always)]
    pub(crate) const fn validated(addr: u64) -> Self {
        Self(addr)
    }

    /// The address as a number.
    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// The address `bytes` further on, wrapping as `u64` does: for a step
    /// inside a range already checked as a whole, which cannot wrap.
    #[inline(always)]
    pub(crate) const fn wrapping_add(self, bytes: u64) -> Self {
        Self(self.0.wrapping_add(bytes))
    }
}

/// A step inside a range already checked as a whole; checked for overflow
/// as `u64`'s `+` is, in a build with overflow checks.
impl Add<u64> for UserAddr {
    type Output = Self;
    #[inline(always)]
    fn add(self, bytes: u64) -> Self {
        Self(self.0 + bytes)
    }
}
