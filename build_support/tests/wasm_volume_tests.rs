//! The WebAssembly kernel's boot volume (`../wasm_volume.rs`): the services
//! profile needs only the WA2 boot's modules, the display profile (stage
//! WA3, the page) the compositor's too, and a missing module is named.

use crate::wasm_volume::{write, Profile, DISPLAY_PROGRAMS, PROGRAMS};
use std::path::{Path, PathBuf};

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("lazyos-wasm-volume-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Stand-in modules: the volume copies bytes, it does not read them.
fn modules(dir: &Path, programs: &[(&str, &str)]) {
    for (name, _) in programs {
        std::fs::write(dir.join(format!("{name}.wasm")), b"\0asm\x01\0\0\0").unwrap();
    }
}

#[test]
fn the_services_profile_needs_only_the_services() {
    let dir = scratch("services");
    modules(&dir, &PROGRAMS);
    let written = write(&dir.join("volume.img"), &dir, Profile::Services).unwrap();
    assert!(written.bytes > 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_display_profile_names_a_missing_display_module() {
    let dir = scratch("display-missing");
    modules(&dir, &PROGRAMS);
    let error = write(&dir.join("volume.img"), &dir, Profile::Display).unwrap_err();
    assert!(error.contains("xuid.wasm is missing"), "{error}");
    modules(&dir, &DISPLAY_PROGRAMS);
    write(&dir.join("volume.img"), &dir, Profile::Display).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
