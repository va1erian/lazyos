//! The WebAssembly kernel's boot volume (`../wasm_volume.rs`): the services
//! profile needs only the WA2 boot's modules, the display profile (stage
//! WA3, the page) the compositor's too, (WA4c) the core packages and (WA3b)
//! the session programs, and a missing module or package list is named.

use crate::wasm_volume::{write, Profile, DISPLAY_PROGRAMS, PROGRAMS, SESSION_APPS};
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

/// A `core.lst` naming one small package, as `tools/wasm/packages.py`
/// writes it.
fn packages(dir: &Path) {
    let archive = crate::usb_root_tests::package("calc", 64, 64);
    std::fs::write(dir.join("os.lazy.calc-0.1.0.lzp"), archive).unwrap();
    let digest = "0".repeat(64);
    let file = "os.lazy.calc-0.1.0.lzp";
    let line = format!("calc os.lazy.calc 0.1.0 {file} {digest} {file} {digest}\n");
    std::fs::write(dir.join("core.lst"), line).unwrap();
}

#[test]
fn the_display_profile_names_a_missing_display_module() {
    let dir = scratch("display-missing");
    let pkgs = dir.join("pkg");
    let apps = dir.join("apps");
    std::fs::create_dir_all(&pkgs).unwrap();
    std::fs::create_dir_all(&apps).unwrap();
    let display = Profile::Display {
        packages: &pkgs,
        apps: &apps,
    };
    modules(&dir, &PROGRAMS);
    let error = write(&dir.join("volume.img"), &dir, display).unwrap_err();
    assert!(error.contains("xuid.wasm is missing"), "{error}");
    modules(&dir, &DISPLAY_PROGRAMS);
    let error = write(&dir.join("volume.img"), &dir, display).unwrap_err();
    assert!(error.contains("xui-greeter.wasm is missing"), "{error}");
    assert!(error.contains("programs.py --apps"), "{error}");
    modules(&apps, &SESSION_APPS);
    let error = write(&dir.join("volume.img"), &dir, display).unwrap_err();
    assert!(error.contains("lists no packages"), "{error}");
    packages(&pkgs);
    write(&dir.join("volume.img"), &dir, display).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
