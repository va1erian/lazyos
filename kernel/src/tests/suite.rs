//! The suite's run order (docs: the order is load-bearing — see the module
//! doc of `tests/mod.rs`). Kept apart from the harness so each file stays
//! under its budget; `run()` in `tests/mod.rs` walks it.

use super::*;
/// Every suite, run in the order listed: task tests first, then heap, IPC,
/// and everything that must not perturb the frame-counting suites after it.
pub const SUITE: &[&[(&str, Test)]] = &[
    mem_suite::CASES,
    heap_suite::CASES,
    heap_slab_suite::CASES,
    limits_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::arch_suite::CASES,
    arch_contract::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::percpu_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::smp_suite::CASES,
    arch_contract::SMP_CASES,
    smp_tlb_suite::CASES,
    smp_space_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::smp_ipi_suite::CASES,
    smp_entry_suite::CASES,
    smp_idle_suite::CASES,
    smp_sched_suite::CASES,
    preempt_lock_suite::CASES,
    irq_window_suite::CASES,
    irqoff_tags::CASES,
    slab_suite::CASES,
    quota_suite::CASES,
    task_suite::CASES,
    quota_enforce_suite::CASES,
    pipe_suite::CASES,
    linux_suite::CASES,
    linux_suite::mmap_reserve::CASES,
    linux_compat_suite::CASES,
    linux_compat_suite::EXECMEM_CASES,
    linux_compat_suite::procs::CASES,
    linux_compat_suite::schedcalls::CASES,
    loader_suite::CASES,
    loader_suite::dynamic::CASES,
    sched_suite::CASES,
    guard_suite::CASES,
    runq_suite::CASES,
    preempt_wake_suite::CASES,
    preempt_wake_suite::SWITCH_CASES,
    relax_suite::CASES,
    poll_keys_suite::CASES,
    pty_echo_suite::CASES,
    deadline_suite::CASES,
    signal_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::abi_golden::CASES,
    child_process_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::gs_suite::CASES,
    itimer_suite::CASES,
    cputime_suite::CASES,
    mqueue_suite::CASES,
    sysv_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::fault_suite::CASES,
    fault_resident_suite::CASES,
    ipc_suite::CASES,
    ipc_channel_suite::CASES,
    waitset_suite::CASES,
    waitset_ext_suite::CASES,
    notify_suite::CASES,
    waitset_obj_suite::CASES,
    completion_suite::CASES,
    endpoint_fd_suite::CASES,
    acl_suite::CASES,
    credentials_suite::CASES,
    label_suite::CASES,
    ipc_shared_suite::CASES,
    transfer_gate_suite::CASES,
    crypto_suite::CASES,
    messenger_suite::CASES,
    stats_suite::CASES,
    keyboard_suite::CASES,
    input_bus_suite::CASES,
    registry_suite::CASES,
    registry_suite::WAIT_CASES,
    linux_compat_suite::threadsig::WAITFOR_CASES,
    connect_suite::CASES,
    confd_suite::CASES,
    block_suite::CASES,
    virtio_suite::CASES,
    virtio_modern_suite::CASES,
    nvme_suite::CASES,
    ahci_suite::CASES,
    block_sleep_suite::CASES,
    partition_suite::CASES,
    gpt_suite::CASES,
    mount_suite::CASES,
    boot_trace_suite::CASES,
    trace_suite::CASES,
    boot_media_suite::CASES,
    boot_io_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::string_io_suite::CASES,
    #[cfg(target_arch = "x86_64")]
    x86::spurious_fault_suite::CASES,
    ramdisk_suite::CASES,
    firmware_suite::CASES,
    dev_suite::CORE,
    dev_suite::CLASS_MAP,
    dev_suite::IRQ,
    dev_suite::IRQ_SHARED,
    dev_suite::IRQ_EDGE,
    #[cfg(target_arch = "x86_64")]
    x86::irq_ioapic::CASES,
    dev_suite::IRQ_MSI,
    dev_suite::IRQ_REAL,
    dev_suite::IRQ_PROMPT,
    dev_suite::IRQ_CHANNEL,
    dev_suite::IRQ_RATE,
    dev_suite::SYSCALL,
    dev_suite::SYSCALL_GUARD,
    dev_suite::SYSCALL_OPS,
    dev_suite::SYSCALL_POLICY,
    dev_suite::SYSCALL_USB_POLICY,
    dev_suite::SYSCALL_GPU_POLICY,
    dev_suite::SYSCALL_BOOT_POLICY,
    dev_suite::SYSCALL_INSPECT,
    #[cfg(lazyos_dbgd)]
    dev_suite::SYSCALL_PEEK,
    #[cfg(lazyos_dbgd)]
    dev_suite::SYSCALL_PEEK_HW,
    dev_suite::SYSCALL_CFG,
    dev_suite::TEARDOWN,
    dev_suite::DMA,
    dev_suite::DMA_LIFE,
    dev_suite::DMA_STRESS,
    dev_suite::STRESS,
    dev_suite::FUZZ,
    dev_suite::FUZZ_SOAK,
    dev_suite::CAPACITY,
    fs_suite::CASES,
    fsops_suite::CASES,
    power_suite::CASES,
    overlay_suite::CASES,
    ext2_suite::CASES,
    ext2_suite::data_fds::CASES,
    ext2_suite::data_fds::filemap::CASES,
    ext2_suite::data_fds::links::CASES,
    ext2_suite::data_fds::copying::CASES,
    ext2_suite::data_fds::filemap::locking::CASES,
    ext2_suite::data_fds::shm::CASES,
    ext2_suite::data_fds::symlinks::CASES,
    ext2_suite::data_fds::fifos::CASES,
    ext2_suite::data_fds::xattrs::CASES,
    ext2_suite::data_fds::watches::CASES,
    ext2_suite::logd_store::CASES,
    ext2_suite::pkg_tree::CASES,
    ext2_suite::block_cache::CASES,
    provider_suite::CASES,
    fuse_suite::CASES,
    vfs_unlock_suite::CASES,
    topics_suite::CASES,
    topics_gate_suite::CASES,
    service_suite::CASES,
    spawn_suite::CASES,
    native_exec_suite::CASES,
    exec_perm_suite::CASES,
    confine_suite::CASES,
    chmod_suite::CASES,
    display_suite::CASES,
    mux_suite::CASES,
    sysinfo_suite::CASES,
    sysinfo_procmem_suite::CASES,
    #[cfg(lazyos_dbgd)]
    sysinfo_klog_suite::CASES,
    wallclock_suite::CASES,
    timed_suite::CASES,
    // Issue #857/#860/#861 suites: last, so their allocations (hundreds of
    // forked tasks) do not change the heap the frame-counting suites above see.
    serial_suite::CASES,
    serial_ring_suite::CASES,
    forensics_suite::CASES,
    forensics_exit_suite::CASES,
    forensics_sched_suite::CASES,
    guard_report_suite::CASES,
    guard_process_suite::CASES,
    guard_window_suite::CASES,
    // Runs the tick for ~15 s of real time: after the suites that step a fake clock near
    // tick 1000 (`dev_suite`'s INTx deadlines), which real ticks would expire early.
    #[cfg(target_arch = "x86_64")]
    x86::timer_suite::CASES,
    hardening_suite::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_program::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_program_soak::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_program_memory::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wasi::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wasi_files::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wasi_paths::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_spawnv::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wasi_deep::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_threads::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_threads_unrun::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wasi_copies::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wasi_quota::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_shared::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_preempt::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_overrun::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_page::CASES,
    #[cfg(target_arch = "wasm32")]
    wasm_wake::CASES,
];

/// One turn of a loop that waits, interrupts on, for an interrupt (the
/// tick) to change something. A CPU takes it in the middle of the spin; a
/// WebAssembly Worker cannot be interrupted, so there the turn sleeps until
/// the tick is due and takes it (`arch::wasm::irq::halt`). With interrupts
/// off it only spins, as a CPU's would.
#[inline(always)]
pub(crate) fn spin_for_interrupt() {
    #[cfg(target_arch = "wasm32")]
    if crate::arch::irq::enabled() {
        crate::arch::irq::halt();
        return;
    }
    core::hint::spin_loop();
}
