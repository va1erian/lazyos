//! Link every fixture with the memory maximum an app gets on LazyOS
//! (`kernel/src/limits.rs`, `WASI_MEMORY_MAX`, 256 MiB) rather than
//! wasm-ld's 1 GiB for `wasm32-wasip1-threads` (stage WA4b): the kernel
//! caps a larger one anyway, and the module then says what it gets. The
//! last `--max-memory` wasm-ld sees wins. `programs.py` checks it.

fn main() {
    println!("cargo:rustc-link-arg-bins=--max-memory=268435456");
}
