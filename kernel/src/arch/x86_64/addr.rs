//! S5 at the backend's edge: the kernel's address types and the `x86_64`
//! crate's, which its paging and control-register APIs take.

use crate::mem::PhysAddr;

impl From<PhysAddr> for x86_64::PhysAddr {
    #[inline]
    fn from(addr: PhysAddr) -> Self {
        x86_64::PhysAddr::new(addr.as_u64())
    }
}

impl From<x86_64::PhysAddr> for PhysAddr {
    #[inline]
    fn from(addr: x86_64::PhysAddr) -> Self {
        PhysAddr::new(addr.as_u64())
    }
}
