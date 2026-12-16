//! Interrupt latency inside the kernel: the interrupt windows long syscalls
//! open at their poll points ([`window`]) and the accounting of how long each
//! syscall kept interrupts off ([`irqoff`]). Neutral code over the interrupt
//! mask and cycle counter of `arch` (S4, `docs/arch-abstraction-plan.md`);
//! the machine supplies what a poll point must drain even when no window may
//! open (`platform::window_poll`).

pub mod irqoff;
pub mod window;
