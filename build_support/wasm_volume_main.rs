//! `wasm-volume <out> <programs-dir> [--display]`: write the WebAssembly
//! kernel's boot volume (`build_support/wasm_volume.rs`, stage WA2b).
//! `tools/wasm/boot.py` runs it; `tools/wasm/browser.py` with `--display`,
//! for the page's compositor (stage WA3).

use build_support_tests::wasm_volume::{self, Profile};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, programs, profile) = match args.as_slice() {
        [out, programs] => (out, programs, Profile::Services),
        [out, programs, flag] if flag == "--display" => (out, programs, Profile::Display),
        _ => {
            eprintln!("usage: wasm-volume <out> <programs-dir> [--display]");
            std::process::exit(2);
        }
    };
    match wasm_volume::write(out.as_ref(), programs.as_ref(), profile) {
        Ok(written) => println!("wasm-volume: {out}: {} bytes", written.bytes),
        Err(error) => {
            eprintln!("wasm-volume: {error}");
            std::process::exit(1);
        }
    }
}
