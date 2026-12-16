//! The x86-64 Linux ABI: the syscall numbers and their names.

mod names;
mod table;

pub(crate) use names::syscall_name;
pub(crate) use table::{dispatch, restartable, send_flags};
