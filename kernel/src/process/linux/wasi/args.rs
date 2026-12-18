//! `args_get`, `args_sizes_get`, `environ_get`, `environ_sizes_get`: the
//! blocks the spawn recorded (`process::argstore`), which a native program
//! reads through syscall 9.

use super::user::{put, put_u32};
use super::Ret;
use wasiabi::errno;

/// Which block.
#[derive(Clone, Copy)]
pub(super) enum Which {
    Argv,
    Envp,
}

/// The current task's block: NUL-terminated strings.
fn block(which: Which) -> alloc::vec::Vec<u8> {
    let (argv, envp) = crate::process::argstore::current_blocks();
    match which {
        Which::Argv => argv,
        Which::Envp => envp,
    }
}

/// `*_sizes_get(count_out, size_out)`: how many strings, and their bytes
/// with their NULs.
pub(super) fn sizes(which: Which, count_out: u64, size_out: u64) -> Ret {
    let block = block(which);
    let count = block.iter().filter(|byte| **byte == 0).count();
    let count = u32::try_from(count).map_err(|_| errno::OVERFLOW)?;
    let size = u32::try_from(block.len()).map_err(|_| errno::OVERFLOW)?;
    put_u32(count_out, count)?;
    put_u32(size_out, size)
}

/// `*_get(pointers, buf)`: the strings into `buf` and a pointer to each
/// into `pointers`, sized by an earlier `*_sizes_get`.
pub(super) fn get(which: Which, pointers: u64, buf: u64) -> Ret {
    let block = block(which);
    let mut at = 0u64;
    let mut index = 0u64;
    for string in block.split_inclusive(|byte| *byte == 0) {
        let to = buf.checked_add(at).ok_or(errno::FAULT)?;
        let slot = pointers.checked_add(index * 4).ok_or(errno::FAULT)?;
        put_u32(slot, u32::try_from(to).map_err(|_| errno::FAULT)?)?;
        at += string.len() as u64;
        index += 1;
    }
    put(buf, &block)
}
