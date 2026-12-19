//! Whether this process runs on LazyOS, so a portable program issues
//! `int 0x80` only there: on another kernel that instruction is a different
//! ABI, or a crash.

/// `struct utsname`: six 65-byte fields, sysname first.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const UTS_FIELD: usize = 65;

/// True on LazyOS. A Linux-ABI (musl) program asks the kernel's name through
/// the Linux `uname` syscall, valid on both kernels; a native program
/// (`target_os = "none"`) is on LazyOS by construction, and so is a WASI
/// program for wasm32 (stage WA4b2 of docs/arch-abstraction-plan.md): it
/// links the native gate as its `lazyos.syscall` import, which only the
/// LazyOS kernel binds, so another WASI runtime refuses to instantiate it
/// rather than run it here. Anything else (a Windows or macOS host build)
/// never is.
pub fn on_lazyos() -> bool {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return sysname_is(b"LazyOS");
    #[cfg(any(target_os = "none", all(target_os = "wasi", target_arch = "wasm32")))]
    return true;
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        target_os = "none",
        all(target_os = "wasi", target_arch = "wasm32")
    )))]
    return false;
}

/// Whether the running kernel's `sysname` is `name`.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn sysname_is(name: &[u8]) -> bool {
    let mut uts = [0u8; UTS_FIELD * 6];
    // SAFETY: Linux `uname(2)`, which LazyOS answers with sysname `LazyOS`:
    // `uts` is a writable `utsname`-sized buffer on this frame.
    let code = unsafe { crate::raw::linux_uname(uts.as_mut_ptr()) };
    let end = uts[..UTS_FIELD]
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(UTS_FIELD);
    code == 0 && &uts[..end] == name
}
