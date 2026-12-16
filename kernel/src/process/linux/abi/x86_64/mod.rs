//! The x86-64 Linux ABI: the syscall numbers and their names, the
//! structures laid out unlike the generic ABI, the signal frame and the
//! machine.

mod fpframe;
mod machine;
mod names;
mod sigframe;
mod structs;
mod table;

pub(crate) use fpframe::{frame_size as fp_frame_size, read as read_fpstate};
#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // the signal suite checks the markers
pub(crate) use fpframe::{FP_XSTATE_MAGIC1, FP_XSTATE_MAGIC2};
pub(crate) use machine::{cpuinfo, ELF_MACHINE, MACHINE};
pub(crate) use names::syscall_name;
#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // the signal suites read the frame
pub(crate) use sigframe::lf;
pub(crate) use sigframe::{decode, encode, fpstate_pointer};
pub(crate) use sigframe::{FRAME_SIZE, MINSIGSTKSZ, RED_ZONE, SIGRETURN_SP_OFFSET};
pub(in crate::process::linux) use structs::fill_stat;
pub(crate) use structs::{read_epoll_event, write_epoll_events};
pub(crate) use table::{dispatch, restartable, send_flags, FUTEX};
