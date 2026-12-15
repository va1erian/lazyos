//! Fixed memory limits, so the host can create the memory without parsing
//! the module: 32 MiB at start, 64 MiB at most.
fn main() {
    println!("cargo:rustc-link-arg=--initial-memory=33554432");
    println!("cargo:rustc-link-arg=--max-memory=67108864");
}
