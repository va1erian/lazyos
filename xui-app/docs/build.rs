//! The memory maximum of a WASI build (stage WA4c of
//! docs/arch-abstraction-plan.md): an app's memory on the wasm kernel is
//! capped at 256 MiB (`kernel/src/limits.rs`, `WASI_MEMORY_MAX`), so Docs is
//! linked with that maximum rather than wasm-ld's 1 GiB, as `xui-app`'s bins
//! are (its own `build.rs` links only its own bins); `tools/wasm/apps.py`
//! checks it. Nothing changes for the PC's Linux triple or a host build.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("wasi") {
        println!("cargo:rustc-link-arg-bins=--max-memory=268435456");
    }
}
