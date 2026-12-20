//! `LAZYOS_TRACE` for the std apps (docs/tracing-plan.md, T3), read the way
//! `kernel/build.rs` and `user/build.rs` read it: `LAZYOS_TRACE=0` compiles
//! `xui_app::trace`'s macros out (the arguments stay type-checked, nothing is
//! evaluated); the old switches imply it back on. `tools/xui/build.py` passes
//! the environment through, so one `LAZYOS_TRACE=0 cargo build` makes an
//! image whose apps print no markers at all.

use std::env;
use std::ffi::OsStr;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    lazyos_os();
    println!("cargo:rerun-if-env-changed=LAZYOS_TRACE");
    println!("cargo:rustc-check-cfg=cfg(lazyos_trace)");
    let on = |name: &str| {
        println!("cargo:rerun-if-env-changed={name}");
        env::var_os(name).as_deref() == Some(OsStr::new("1"))
    };
    let aliased = ["LAZYOS_LABEL_TRACE", "LAZYOS_USB_TRACE", "LAZYOS_UI_PROBE"].map(on);
    let trace_off = env::var_os("LAZYOS_TRACE").as_deref() == Some(OsStr::new("0"));
    if aliased.contains(&true) || !trace_off {
        println!("cargo:rustc-cfg=lazyos_trace");
    }
}

/// `cfg(lazyos_os)`: the targets a LazyOS app is built for, where the code
/// that talks to the kernel (the native gate, Messenger, wait sets) is
/// compiled in: the Linux triple of the PC (static musl on the Linux
/// personality) and the wasm32 one (`wasm32-wasip1-threads` on the WASI
/// personality, stage WA4b2 of docs/arch-abstraction-plan.md). A Windows or
/// macOS host build (the `lzpack` packager) gets the fallbacks.
fn lazyos_os() {
    println!("cargo:rustc-check-cfg=cfg(lazyos_os)");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "linux" || os == "wasi" {
        println!("cargo:rustc-cfg=lazyos_os");
    }
    // An app's memory on the wasm kernel is capped at 256 MiB
    // (`kernel/src/limits.rs`, `WASI_MEMORY_MAX`): link that maximum rather
    // than wasm-ld's 1 GiB, so the module says what it gets
    // (`tools/wasm/programs.py` checks it, as for the fixtures).
    if os == "wasi" {
        println!("cargo:rustc-link-arg-bins=--max-memory=268435456");
    }
}
