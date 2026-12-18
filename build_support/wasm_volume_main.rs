//! `wasm-volume <out> <programs-dir>`: write the WebAssembly kernel's boot
//! volume (`build_support/wasm_volume.rs`, stage WA2b). `tools/wasm/boot.py`
//! runs it.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, programs] = args.as_slice() else {
        eprintln!("usage: wasm-volume <out> <programs-dir>");
        std::process::exit(2);
    };
    match build_support_tests::wasm_volume::write(out.as_ref(), programs.as_ref()) {
        Ok(written) => println!("wasm-volume: {out}: {} bytes", written.bytes),
        Err(error) => {
            eprintln!("wasm-volume: {error}");
            std::process::exit(1);
        }
    }
}
