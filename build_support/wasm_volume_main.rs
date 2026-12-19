//! `wasm-volume <out> <programs-dir> [--display <packages-dir> <apps-dir>]`: write the
//! WebAssembly kernel's boot volume (`build_support/wasm_volume.rs`, stage
//! WA2b). `tools/wasm/boot.py` runs it; `tools/wasm/browser.py` with
//! `--display`, for the page's compositor (stage WA3) and its core packages
//! (stage WA4c, `tools/wasm/packages.py`) and its session programs (stage
//! WA3b, the WASI builds of the login screen and LazyShell in `<apps-dir>`).

use build_support_tests::wasm_volume::{self, Profile};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, programs, profile) = match args.as_slice() {
        [out, programs] => (out, programs, Profile::Services),
        [out, programs, flag, packages, apps] if flag == "--display" => (
            out,
            programs,
            Profile::Display {
                packages: packages.as_ref(),
                apps: apps.as_ref(),
            },
        ),
        _ => {
            eprintln!(
                "usage: wasm-volume <out> <programs-dir> [--display <packages-dir> <apps-dir>]"
            );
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
