//! The executable-memory cases (issue #773), in their own table so the
//! suite's lists them right after the rest of the compat suite. The cases
//! that run the x86 program `execmem::emit` writes are x86-64's.

use super::*;

pub(in crate::tests) const EXECMEM_CASES: &[(&str, Test)] = &[
    ("execmem_mprotect_zero_length", execmem_mprotect_zero_length),
    // Runs the x86 program `execmem::emit` writes (`B8 imm32 C3`): on
    // x86-64 only, where ring 0 can fetch from a user page; a WebAssembly
    // module cannot run code out of its data.
    #[cfg(target_arch = "x86_64")]
    ("execmem_wx_cycle", execmem_wx_cycle),
    #[cfg(target_arch = "x86_64")]
    ("execmem_rwx_page", execmem_rwx_page),
    ("execmem_prot_bits_map_to_pte", execmem_prot_bits_map_to_pte),
    #[cfg(target_arch = "x86_64")]
    (
        "execmem_access_faults_are_accerr",
        execmem_access_faults_are_accerr,
    ),
    #[cfg(target_arch = "x86_64")]
    ("execmem_sigsegv_siginfo_code", execmem_sigsegv_siginfo_code),
    #[cfg(target_arch = "x86_64")]
    ("execmem_mprotect_splits_vmas", execmem_mprotect_splits_vmas),
    #[cfg(target_arch = "x86_64")]
    ("execmem_mremap_keeps_exec", execmem_mremap_keeps_exec),
    #[cfg(target_arch = "x86_64")]
    (
        "execmem_stack_and_heap_are_nx",
        execmem_stack_and_heap_are_nx,
    ),
    (
        "execmem_fork_inherits_rx_and_cows_on_write",
        execmem_fork_inherits_rx_and_cows_on_write,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "execmem_soak_wx_flips_with_second_thread",
        execmem_soak_wx_flips_with_second_thread,
    ),
];
