//! [`entry!`](crate::entry): a native program's entry point, the one place
//! that knows how the kernel starts a program on this CPU (stage A8 of
//! docs/arch-abstraction-plan.md).
//!
//! A program writes its start-up as the macro's body, which runs once and
//! never returns (it ends in `sys::exit`, or loops):
//!
//! ```ignore
//! user::entry! {
//!     let code = run();
//!     sys::exit(code)
//! }
//! ```
//!
//! What the macro owns, per CPU:
//!
//! - **x86-64.** The kernel enters `_start` (`user/link.ld`'s `ENTRY`) at the
//!   ELF entry with `rsp` 16-byte aligned (`process::USER_STACK_TOP - 16`,
//!   `task/spawn.rs`), which is 8 bytes off what the System V ABI promises
//!   a function (`rsp + 8` aligned, as after a `call`). That is harmless
//!   here because `x86_64-unknown-none` generates no SSE, so nothing the
//!   compiler emits needs the 16-byte alignment, and it is what every
//!   hand-written `_start` ran with; the arm is a plain `extern "C"`
//!   function, with no stub, so `_start` compiles to the same code. Nothing
//!   arrives in registers or on the stack: a native program asks the kernel
//!   for its arguments (`sys::service_args`, `sys::args`).
//!
//! - **WebAssembly.** The program is a module on its own memory; the
//!   kernel's program loader calls its exported `_start` on the task's
//!   Worker (`user/build.rs` exports it; docs/arch-abstraction-plan.md 5.2).
//!   The same arm serves: a WebAssembly function has no stack alignment
//!   for a stub to fix, and nothing arrives as arguments either.
//!
//! Another CPU adds its arm here (a stub that aligns the stack first, if its
//! kernel does not), and every program follows without an edit.

/// Define the program's entry point (`_start`) with `$body` as its code;
/// the body must not return (`-> !`). See the module docs.
#[cfg(any(target_arch = "x86_64", target_arch = "wasm32"))]
#[macro_export]
macro_rules! entry {
    ($($body:tt)*) => {
        #[no_mangle]
        pub extern "C" fn _start() -> ! {
            $($body)*
        }
    };
}
