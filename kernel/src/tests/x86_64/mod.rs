//! Tests of the x86-64 backend's own mechanisms, and its halves of the
//! contract suite (`arch_contract`): what only this CPU has (its machine
//! code, its register layouts). The leak lint exempts this directory
//! (docs/arch-abstraction-plan.md, section 3).
//!
//! The module is `tests::x86` (not `x86_64`) so it does not shadow the
//! `x86_64` crate in the suites that glob-import `tests`.

pub(super) mod abi_golden;
pub(super) mod apic_tick;
pub(super) mod arch_suite;
pub(super) mod avx_state;
pub(super) mod boot_media;
pub(super) mod direction_flag;
pub(super) mod exception_frame;
pub(super) mod fault_storm;
pub(super) mod fault_suite;
pub(super) mod fpu_state;
pub(super) mod gs_suite;
pub(super) mod handoff_translate;
pub(super) mod hypervisor;
pub(super) mod irq_ioapic;
pub(super) mod nmi_report;
pub(super) mod pci_ecam;
pub(super) mod percpu_suite;
pub(super) mod power_acpi;
pub(super) mod pte;
pub(super) mod rtc_decode;
pub(super) mod signal_flags;
pub(super) mod signal_fpstate;
pub(super) mod signal_frame;
pub(super) mod signal_program;
pub(super) mod signal_xstate;
pub(super) mod smp_ipi_suite;
pub(super) mod smp_suite;
pub(super) mod spurious_fault_suite;
pub(super) mod string_io_suite;
pub(super) mod table_parents;
pub(super) mod timer_suite;
pub(super) mod trap_program;
pub(super) mod user_table;
