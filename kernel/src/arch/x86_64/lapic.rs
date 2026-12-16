//! The bootstrap processor's local APIC: enabled in virtual-wire mode so the
//! 8259 keeps delivering device interrupts, and its timer used as the
//! scheduler tick when the PIT does not tick (docs/real-pc-boot-plan.md H2).
//!
//! Virtual wire: LINT0 is programmed `ExtINT`, so the 8259's INTR passes
//! through the local APIC unchanged and the CPU fetches the vector from the
//! PIC as before. ExtINT deliveries are not tracked in the APIC's in-service
//! register, so the PIC handlers keep sending only the 8259 EOI; only the
//! APIC timer vector takes an APIC EOI. LINT1 is NMI, as firmware leaves it.
//!
//! Register access is x2APIC (MSRs `0x800 + offset / 16`) when firmware left
//! x2APIC mode on (modern UEFI machines may; xAPIC MMIO is then dead), else
//! xAPIC MMIO through the physical-memory map with the page made uncached.
//! `LAZYOS_X2APIC=1` makes the kernel switch to x2APIC itself when the CPU
//! has it, to exercise that path under QEMU.

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use crate::mem::PhysAddr;

use super::msr;
use crate::mem;

/// Vector of the APIC timer as the tick: above the remapped PIC (32..48),
/// below the syscall (0x80) and reschedule (0x81) gates. As the deadline
/// timer it uses the next vector (`event_timer::VECTOR`).
pub const TIMER_VECTOR: u8 = 0x30;
/// Spurious-interrupt vector; the low four bits must be set on old CPUs.
pub const SPURIOUS_VECTOR: u8 = 0xFF;

const IA32_APIC_BASE: u32 = 0x1B;
const BASE_ENABLE: u64 = 1 << 11;
const BASE_X2APIC: u64 = 1 << 10;
const BASE_ADDR: u64 = 0x000F_FFFF_FFFF_F000;

// Register offsets (xAPIC MMIO layout).
const ID: u32 = 0x20;
const TPR: u32 = 0x80;
const EOI: u32 = 0xB0;
const SVR: u32 = 0xF0;
const ESR: u32 = 0x280;
/// First of the eight 32-bit interrupt request registers (16 bytes apart).
const IRR: u32 = 0x200;
const LVT_TIMER: u32 = 0x320;
const LVT_LINT0: u32 = 0x350;
const LVT_LINT1: u32 = 0x360;
const LVT_ERROR: u32 = 0x370;
const TIMER_INITIAL: u32 = 0x380;
const TIMER_CURRENT: u32 = 0x390;
const TIMER_DIVIDE: u32 = 0x3E0;

const SVR_ENABLE: u32 = 1 << 8;
const LVT_MASKED: u32 = 1 << 16;
const LVT_PERIODIC: u32 = 1 << 17;
const DELIVERY_NMI: u32 = 0b100 << 8;
const DELIVERY_EXTINT: u32 = 0b111 << 8;
/// ICR (interrupt command register): the low half (xAPIC MMIO 0x300) carries
/// the vector, delivery mode, level and trigger; the high half (0x310) the
/// destination APIC ID. x2APIC: one 64-bit MSR at `0x830`, destination in
/// bits 32..64.
const ICR_LO: u32 = 0x300;
const ICR_HI: u32 = 0x310;
/// Delivery modes of the ICR: INIT (the AP waits for a SIPI) and startup
/// (the vector is the page number of the entry code).
const ICR_DELIVERY_INIT: u32 = 0b101 << 8;
const ICR_DELIVERY_STARTUP: u32 = 0b110 << 8;
/// Level bit: 1 = assert (INIT deassert is not needed on modern CPUs; the
/// classic `0x4500` magic is assert | INIT | physical | edge).
const ICR_LEVEL_ASSERT: u32 = 1 << 14;
/// Delivery-status bit (xAPIC): 1 while the previous IPI is still being
/// sent. x2APIC sends are fire-and-forget (the bit does not exist).
const ICR_DELIVERY_PENDING: u32 = 1 << 12;
/// Divide configuration for "divide by 16" (bits 0, 1 and 3 encode it).
const DIVIDE_BY_16: u32 = 0b0011;
/// The timer counts the APIC timer clock divided by this.
pub const DIVISOR: u64 = 16;

/// How the registers are reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    XApic,
    X2Apic,
}

/// 0: not enabled, 1: xAPIC, 2: x2APIC.
static MODE: AtomicU8 = AtomicU8::new(0);
/// Virtual address of the xAPIC register page.
static MMIO: AtomicU64 = AtomicU64::new(0);

pub(crate) fn mode() -> Option<Mode> {
    match MODE.load(Ordering::Relaxed) {
        1 => Some(Mode::XApic),
        2 => Some(Mode::X2Apic),
        _ => None,
    }
}

fn read(reg: u32) -> u32 {
    match mode() {
        Some(Mode::X2Apic) => msr::read(0x800 + (reg >> 4)) as u32,
        Some(Mode::XApic) => {
            let at = (MMIO.load(Ordering::Relaxed) + u64::from(reg)) as *const u32;
            // SAFETY: `init` mapped the register page (uncached) and recorded
            // its address; `reg` is one of this module's aligned offsets.
            unsafe { at.read_volatile() }
        }
        None => 0,
    }
}

fn write(reg: u32, value: u32) {
    match mode() {
        Some(Mode::X2Apic) => msr::write(0x800 + (reg >> 4), u64::from(value)),
        Some(Mode::XApic) => {
            let at = (MMIO.load(Ordering::Relaxed) + u64::from(reg)) as *mut u32;
            // SAFETY: as in `read`; a 32-bit aligned register store.
            unsafe { at.write_volatile(value) }
        }
        None => {}
    }
}

/// `CPUID` leaf 1: (ECX, EDX).
fn cpuid1() -> (u32, u32) {
    let r = core::arch::x86_64::__cpuid(1);
    (r.ecx, r.edx)
}

/// Bring the local APIC up in virtual-wire mode with its timer masked.
/// `madt_address` is only cross-checked: `IA32_APIC_BASE` is authoritative.
/// Once it is up, later calls (the tick, the deadline timer and the
/// interrupt controller each want it) return the mode and change nothing:
/// reprogramming the LVT would stop a running timer.
pub fn init(madt_address: Option<u64>) -> Result<Mode, &'static str> {
    if let Some(mode) = mode() {
        return Ok(mode);
    }
    let (ecx, edx) = cpuid1();
    if edx & (1 << 9) == 0 {
        return Err("no local APIC");
    }
    let mut base = msr::read(IA32_APIC_BASE);
    if base & BASE_ENABLE == 0 {
        base |= BASE_ENABLE;
        msr::write(IA32_APIC_BASE, base);
    }
    let want_x2 = cfg!(lazyos_x2apic) && ecx & (1 << 21) != 0;
    if base & BASE_X2APIC == 0 && want_x2 {
        base |= BASE_X2APIC;
        msr::write(IA32_APIC_BASE, base);
    }
    let mode = if base & BASE_X2APIC != 0 {
        MODE.store(2, Ordering::Relaxed);
        Mode::X2Apic
    } else {
        map_xapic(base & BASE_ADDR)?;
        MODE.store(1, Ordering::Relaxed);
        Mode::XApic
    };
    if let Some(addr) = madt_address.filter(|&a| a != base & BASE_ADDR) {
        crate::serial_println!(
            "lapic: MADT says {addr:#x}, IA32_APIC_BASE says {:#x}; using the MSR",
            base & BASE_ADDR
        );
    }
    // Software-enable first: while disabled, LVT mask bits cannot be cleared.
    write(SVR, SVR_ENABLE | u32::from(SPURIOUS_VECTOR));
    write(TPR, 0);
    write(LVT_TIMER, LVT_MASKED | u32::from(TIMER_VECTOR));
    write(LVT_ERROR, LVT_MASKED | u32::from(SPURIOUS_VECTOR));
    write(LVT_LINT0, DELIVERY_EXTINT);
    write(LVT_LINT1, DELIVERY_NMI);
    // Clear any error latched before we took over (write, then read).
    write(ESR, 0);
    let _ = read(ESR);
    crate::serial_println!(
        "lapic: {:?} id={:#x} virtual wire (LINT0 ExtINT)",
        mode,
        id()
    );
    Ok(mode)
}

/// Map the xAPIC page: it must be reachable through the physical map, and
/// it is made uncached there.
fn map_xapic(phys: u64) -> Result<(), &'static str> {
    if phys == 0 || !mem::mmio::phys_mapped(phys, 4096) {
        return Err("xAPIC page not mapped");
    }
    if !mem::mmio::uncache_phys_map(phys) {
        crate::serial_println!("lapic: could not make {phys:#x} uncached (left to the MTRRs)");
    }
    MMIO.store(
        mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize) as u64,
        Ordering::Relaxed,
    );
    Ok(())
}

/// The APIC ID (x2APIC: all 32 bits; xAPIC: bits 24..32).
pub fn id() -> u32 {
    match mode() {
        Some(Mode::X2Apic) => read(ID),
        _ => read(ID) >> 24,
    }
}

/// Which register interface is in use.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn current_mode() -> Option<Mode> {
    mode()
}

/// Acknowledge the interrupt in service: the APIC timer, an I/O APIC line or
/// an MSI vector. Not for 8259 (ExtINT) interrupts, which the APIC does not
/// track. For a level-triggered I/O APIC line the EOI is broadcast to the I/O
/// APIC, which clears the entry's remote IRR.
pub fn eoi() {
    write(EOI, 0);
}

/// Send one IPI to the APIC with id `dest`. `low` is the full ICR command
/// (delivery mode, level, vector) with physical destination, edge trigger.
/// Callers: [`send_init`], [`send_sipi`], [`send_fixed`]. The xAPIC path
/// waits for the previous send to drain first (the delivery-status bit);
/// x2APIC needs no wait and no high half.
///
/// The ICR is this CPU's own register, so two CPUs never share one; the
/// hazard is an interrupt on *this* CPU sending between the xAPIC's two
/// writes (its `ICR_HI` would redirect ours). The pair therefore runs with
/// interrupts off. An NMI is not held off: only the panic path
/// (`smp::stop_others`) and the suite's nested-NMI case send from one; the
/// panic never returns to the send it interrupted, and the suite's NMI only
/// interrupts its own completed send.
fn send(dest: u32, low: u32) {
    match mode() {
        Some(Mode::X2Apic) => {
            // The ICR write is a WRMSR, which is neither serializing nor
            // ordered against earlier stores (SDM 10.12.3): the mailbox the
            // target reads on receipt must be globally visible first.
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            // x2APIC: one 64-bit write, destination in bits 32..64.
            msr::write(
                0x800 + (ICR_LO >> 4),
                (u64::from(dest) << 32) | u64::from(low),
            );
        }
        Some(Mode::XApic) => {
            x86_64::instructions::interrupts::without_interrupts(|| {
                // Wait for the previous IPI to drain (bounded: a hub of a
                // few rounds on real silicon; the last resort is sending
                // anyway, which at worst doubles an IPI).
                for _ in 0..1_000_000 {
                    if read(ICR_LO) & ICR_DELIVERY_PENDING == 0 {
                        break;
                    }
                }
                // The destination field is ICR_HI bits 24..32: a bare id
                // there reads as destination 0, the BSP, and an INIT resets
                // it.
                write(ICR_HI, dest << 24);
                write(ICR_LO, low);
            });
        }
        None => {}
    }
}

/// INIT to one APIC: it halts, waiting for a startup (SIPI).
pub fn send_init(dest: u32) {
    send(dest, ICR_DELIVERY_INIT | ICR_LEVEL_ASSERT);
}

/// SIPI: start the AP at physical page `vector_page` (the vector is the
/// page number, so the entry must live below 1 MiB).
pub fn send_sipi(dest: u32, vector_page: u8) {
    send(
        dest,
        ICR_DELIVERY_STARTUP | ICR_LEVEL_ASSERT | u32::from(vector_page),
    );
}

/// A fixed (ordinary interrupt) IPI carrying `vector` to one APIC: the
/// kernel's reschedule/shootdown/stop IPIs.
pub fn send_fixed(dest: u32, vector: u8) {
    send(dest, ICR_LEVEL_ASSERT | u32::from(vector));
}

/// An NMI to one APIC (the suite's NMI cases, and the entry lock's
/// watchdog, which asks the holder for its hang report).
#[cfg(any(lazyos_tests, lazyos_smp))]
pub fn send_nmi(dest: u32) {
    send(dest, ICR_LEVEL_ASSERT | DELIVERY_NMI);
}

/// The AP's own local-APIC bring-up (the machine's mode is already decided
/// by the BSP's [`init`], so only *this CPU's* LVTs are programmed): the
/// timer masked until S8.3 arms it, LINT0 masked (the 8259 is the BSP's
/// alone — two ExtINT sources would double-deliver), LINT1 stays NMI.
pub fn init_ap_local() {
    // `IA32_APIC_BASE` is per CPU and `MODE` machine-wide: put this APIC in
    // the BSP's mode first, or an x2APIC kernel's first MSR access #GPs here.
    // Enable before EXTD: disabled -> x2APIC directly is an invalid
    // transition (SDM 10.12.5).
    let mut base = msr::read(IA32_APIC_BASE);
    if base & BASE_ENABLE == 0 {
        base |= BASE_ENABLE;
        msr::write(IA32_APIC_BASE, base);
    }
    if mode() == Some(Mode::X2Apic) && base & BASE_X2APIC == 0 {
        base |= BASE_X2APIC;
        msr::write(IA32_APIC_BASE, base);
    }
    write(SVR, SVR_ENABLE | u32::from(SPURIOUS_VECTOR));
    write(TPR, 0);
    write(LVT_TIMER, LVT_MASKED | u32::from(TIMER_VECTOR));
    write(LVT_ERROR, LVT_MASKED | u32::from(SPURIOUS_VECTOR));
    write(LVT_LINT0, LVT_MASKED);
    write(LVT_LINT1, DELIVERY_NMI);
    write(ESR, 0);
    let _ = read(ESR);
}

/// Leave virtual-wire mode: mask LINT0 so the 8259 can no longer interrupt
/// (every line now comes from the I/O APIC, issue #616).
pub fn mask_lint0() {
    write(LVT_LINT0, LVT_MASKED | DELIVERY_EXTINT);
}

/// Whether `vector` is pending in the interrupt request register: delivered
/// to this APIC and not yet taken by the CPU (interrupts off). The suite
/// uses it to see a device's interrupt arrive without servicing it.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn requested(vector: u8) -> bool {
    mode().is_some() && read(IRR + u32::from(vector / 32) * 0x10) & (1 << (vector % 32)) != 0
}

/// Start the timer counting down from `u32::MAX`, masked and one-shot, so
/// [`remaining`] can be sampled for calibration.
pub fn start_free_run() {
    write(TIMER_DIVIDE, DIVIDE_BY_16);
    write(LVT_TIMER, LVT_MASKED | u32::from(TIMER_VECTOR));
    write(TIMER_INITIAL, u32::MAX);
}

/// The timer's current count.
pub fn remaining() -> u32 {
    read(TIMER_CURRENT)
}

/// Run the timer periodically every `count` divided clocks, unmasked.
pub fn start_periodic(count: u32) {
    write(TIMER_DIVIDE, DIVIDE_BY_16);
    write(LVT_TIMER, LVT_PERIODIC | u32::from(TIMER_VECTOR));
    write(TIMER_INITIAL, count.max(1));
}

/// Set the timer up as a one-shot on `vector`, unmasked and stopped: each
/// [`set_initial_count`] then raises one interrupt when it counts down.
pub fn start_oneshot(vector: u8) {
    write(TIMER_DIVIDE, DIVIDE_BY_16);
    write(TIMER_INITIAL, 0);
    write(LVT_TIMER, u32::from(vector));
}

/// Start the timer counting down from `count` divided clocks (0 stops it).
pub fn set_initial_count(count: u32) {
    write(TIMER_INITIAL, count);
}

/// Mask or unmask the timer's interrupt; the count keeps running either way.
pub fn set_timer_masked(masked: bool) {
    let lvt = read(LVT_TIMER);
    let lvt = if masked {
        lvt | LVT_MASKED
    } else {
        lvt & !LVT_MASKED
    };
    write(LVT_TIMER, lvt);
}

/// LVT timer mode bits 17..19: `00` one-shot, `01` periodic, `10` TSC-deadline.
const LVT_MODE_MASK: u32 = 0b11 << 17;
const LVT_TSC_DEADLINE: u32 = 0b10 << 17;
/// `IA32_TSC_DEADLINE`: in TSC-deadline mode the timer fires once the TSC
/// reaches the value written; 0 disarms it.
const IA32_TSC_DEADLINE: u32 = 0x6E0;

/// Put the timer in one-shot (`tsc_deadline == false`) or TSC-deadline mode
/// on `vector`, keeping its mask bit, and stop it: a mode change disarms the
/// timer anyway (SDM 10.5.4.1), and stopping first means no countdown can
/// expire on the new vector before it is armed again. A countdown that
/// already expired is in the IRR with the vector it fired on.
///
/// `tsc_deadline` only when CPUID.01H:ECX[24] reports the mode
/// (`tick_timer::tsc_deadline_supported`).
pub fn set_timer_lvt(vector: u8, tsc_deadline: bool) {
    let lvt = read(LVT_TIMER);
    if lvt & LVT_MODE_MASK == LVT_TSC_DEADLINE {
        disarm_tsc_deadline();
        // The disarm (a non-serializing WRMSR) must land before the LVT
        // write below changes the vector; MFENCE alone does not order a
        // WRMSR, MFENCE then LFENCE does (Linux's `weak_wrmsr_fence`).
        // SAFETY: `mfence; lfence` only orders memory operations.
        unsafe { core::arch::asm!("mfence", "lfence", options(nostack, preserves_flags)) };
    } else {
        write(TIMER_INITIAL, 0);
    }
    write(TIMER_DIVIDE, DIVIDE_BY_16);
    let mode = if tsc_deadline { LVT_TSC_DEADLINE } else { 0 };
    write(LVT_TIMER, (lvt & LVT_MASKED) | mode | u32::from(vector));
}

/// Fire the timer (in TSC-deadline mode) when the TSC reaches `tsc`; a value
/// already passed fires at once. `tsc` 0 would disarm, so it is raised to 1.
///
/// Call only in TSC-deadline mode ([`set_timer_lvt`] with `true`), i.e. only
/// where CPUID reports it: elsewhere the MSR does not exist and the write
/// raises #GP.
pub fn set_tsc_deadline(tsc: u64) {
    // The WRMSR is not ordered against the earlier LVT write (an MMIO store
    // in xAPIC mode, a non-serializing WRMSR in x2APIC mode): without the
    // fence the deadline can be written before the mode switch lands and be
    // dropped (SDM 10.5.4.1; Linux's `weak_wrmsr_fence`).
    // SAFETY: `mfence; lfence` only orders memory operations.
    unsafe { core::arch::asm!("mfence", "lfence", options(nostack, preserves_flags)) };
    msr::write(IA32_TSC_DEADLINE, tsc.max(1));
}

/// Disarm the TSC-deadline timer (only in that mode, as [`set_tsc_deadline`]).
fn disarm_tsc_deadline() {
    msr::write(IA32_TSC_DEADLINE, 0);
}

/// Whether the timer is in TSC-deadline mode.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn timer_in_tsc_deadline_mode() -> bool {
    read(LVT_TIMER) & LVT_MODE_MASK == LVT_TSC_DEADLINE
}

/// The vector the timer's LVT delivers on.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn timer_vector() -> u8 {
    (read(LVT_TIMER) & 0xFF) as u8
}

/// Whether the timer's interrupt is masked.
pub fn timer_masked() -> bool {
    read(LVT_TIMER) & LVT_MASKED != 0
}

/// The timer's initial count (the period while it runs periodically).
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn period() -> u32 {
    read(TIMER_INITIAL)
}
