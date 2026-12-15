//! Fixed memory limits, so the host can create the memory without parsing
//! the module: 128 MiB at start, 256 MiB at most.
fn main() {
    println!("cargo:rustc-link-arg=--initial-memory=134217728");
    println!("cargo:rustc-link-arg=--max-memory=268435456");
}
