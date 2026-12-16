//! The x86-64 Linux ABI: the syscall numbers and their names, the
//! structures laid out unlike the generic ABI, and the machine.

mod machine;
mod names;
mod structs;
mod table;

pub(crate) use machine::{cpuinfo, ELF_MACHINE, MACHINE};
pub(crate) use names::syscall_name;
pub(in crate::process::linux) use structs::fill_stat;
pub(crate) use structs::{read_epoll_event, write_epoll_events};
pub(crate) use table::{dispatch, restartable, send_flags};
