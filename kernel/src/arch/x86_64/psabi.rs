//! What the x86-64 System V psABI fixes for every program on this CPU,
//! whichever personality runs it: the ELF machine, the red zone, the stack
//! alignment at a function's entry. The signal code places its frames with
//! these (`task::signal`); a personality's own layouts are its ABI backend's
//! (`process::linux::abi`).

/// The CPU's name as the psABI spells it, for messages.
macro_rules! cpu_name {
    () => {
        "x86-64"
    };
}

/// The CPU's name as the psABI spells it.
#[allow(dead_code)] // the refusal below is built from the same text
pub const NAME: &str = cpu_name!();

/// `e_machine` of the programs this CPU runs (`EM_X86_64`), native and
/// Linux alike (`process::elfhdr`).
pub const ELF_MACHINE: u16 = 0x3e;

/// The loader's refusal of a program whose `e_machine` is not
/// [`ELF_MACHINE`].
pub const FOREIGN_ELF: &str = concat!("not an ", cpu_name!(), " ELF");

/// Bytes below the stack pointer the interrupted code may be using without
/// moving it: a signal frame of either personality leaves them alone.
pub const RED_ZONE: u64 = 128;

/// The stack pointer's alignment at a call.
pub const STACK_ALIGN: u64 = 16;

/// How far past a [`STACK_ALIGN`] boundary the stack pointer is at a
/// function's first instruction: `call` pushed the return address, so
/// `sp + CALL_BIAS` is aligned there.
pub const CALL_BIAS: u64 = 8;

/// The smallest alternate signal stack `sigaltstack` accepts (Linux's
/// `MINSIGSTKSZ` on this CPU).
pub const MIN_SIGSTACK: u64 = 2048;
