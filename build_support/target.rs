//! The target table (docs/arch-abstraction-plan.md, stage A8): one row per
//! CPU, holding everything the build names about it, so no other file of the
//! build spells a triple, an emulator or a CPU flag. `LAZYOS_ARCH` picks a
//! row (default `x86_64`); a row whose kernel backend does not exist yet is
//! refused when the image is assembled (`run_demo.py` and the launcher
//! refuse it before building anything).
//!
//! `tools/lazyos_target.py` holds the same rows for the Python front ends and
//! recipes; `tools/arch/test_target_table.py` parses this file and fails when
//! the two differ, and checks the files that cannot read a table
//! (`Cargo.toml`'s artifact targets, `rust-toolchain.toml`,
//! `.cargo/config.toml`) against the default row. Keep the rows in the shape
//! below (one `field: value,` per line): that test reads them as text.

/// One CPU the build knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// The image build reads `name` and `backend`; the rest is the table the tests
// hold the Python mirror and the fixed files to.
#[allow(dead_code)]
pub struct Target {
    /// The `LAZYOS_ARCH` value.
    pub name: &'static str,
    /// The kernel's Rust triple.
    pub kernel: &'static str,
    /// The native programs' Rust triple (`user/`, the `lazyos-sys` personality).
    pub native: &'static str,
    /// The Rust triple of `std` programs run through the Linux personality
    /// (xui apps, LazyRAD, ports; on WebAssembly the WASI personality, stage
    /// WA4a); `None` where that personality is not built.
    pub linux: Option<&'static str>,
    /// zig's spelling of the same target, for C and C++ (`zig cc -target`).
    pub zig: Option<&'static str>,
    /// The QEMU system emulator; `None` where the machine is not emulated.
    pub qemu: Option<&'static str>,
    /// Baseline code generation for C built for the guest (`-march` and the
    /// like), so a host compiler's own default does not leak into it.
    pub c_flags: &'static [&'static str],
    /// OpenSSL's `Configure` target.
    pub openssl: Option<&'static str>,
    /// Third-party recipes build their portable code: OpenSSL `no-asm`,
    /// JavaScriptCore's C loop (no JIT), simdutf's fallback.
    pub portable: bool,
    /// Whether an image builds for this CPU: a kernel backend
    /// (`kernel/src/arch/<cpu>/`) and everything an image boots.
    pub backend: bool,
    /// For a row with a kernel backend but no image yet, what it lacks:
    /// the refusal names it in place of "no backend".
    pub pending: Option<&'static str>,
}

/// The default row's name.
pub const DEFAULT: &str = "x86_64";

/// Every CPU the build knows. Only rows with `backend: true` build.
pub const TARGETS: &[Target] = &[
    Target {
        name: "x86_64",
        kernel: "x86_64-unknown-none",
        native: "x86_64-unknown-none",
        linux: Some("x86_64-unknown-linux-musl"),
        zig: Some("x86_64-linux-musl"),
        qemu: Some("qemu-system-x86_64"),
        c_flags: &["-march=x86-64", "-mtune=generic"],
        openssl: Some("linux-x86_64"),
        portable: false,
        backend: true,
        pending: None,
    },
    Target {
        name: "aarch64",
        kernel: "aarch64-unknown-none",
        native: "aarch64-unknown-none",
        linux: Some("aarch64-unknown-linux-musl"),
        zig: Some("aarch64-linux-musl"),
        qemu: Some("qemu-system-aarch64"),
        c_flags: &["-march=armv8-a"],
        openssl: Some("linux-aarch64"),
        portable: true,
        backend: false,
        pending: None,
    },
    Target {
        name: "wasm32",
        kernel: "wasm32-unknown-unknown",
        native: "wasm32-unknown-unknown",
        linux: Some("wasm32-wasip1-threads"),
        zig: Some("wasm32-wasi"),
        qemu: None,
        c_flags: &[],
        openssl: None,
        portable: true,
        backend: false,
        pending: Some("the kernel backend runs its suite (python tools/wasm/run.py), boots its services (tools/wasm/boot.py) and its desktop in a browser page (tools/wasm/browser.py), not from a disk image; packaged apps for it are stage WA4c"),
    },
];

/// The row named `name`.
pub fn find(name: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|target| target.name == name)
}

/// The row `name` names if the kernel can be built for it, or why not.
pub fn buildable(name: &str) -> Result<&'static Target, String> {
    let known = || {
        TARGETS
            .iter()
            .map(|target| target.name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let target = find(name).ok_or_else(|| {
        format!(
            "LAZYOS_ARCH={name}: no such CPU in the target table ({})",
            known()
        )
    })?;
    if !target.backend {
        return Err(match target.pending {
            Some(why) => format!(
                "LAZYOS_ARCH={name}: no {name} image builds yet: {why} (docs/arch-abstraction-plan.md)"
            ),
            None => format!(
                "LAZYOS_ARCH={name}: the kernel has no {name} backend yet (only rows with a backend \
                 build; docs/arch-abstraction-plan.md)"
            ),
        });
    }
    Ok(target)
}

/// The row `LAZYOS_ARCH` selects (the default when it is unset or empty);
/// panics, which stops the build, when that row cannot be built.
pub fn selected() -> &'static Target {
    println!("cargo:rerun-if-env-changed=LAZYOS_ARCH");
    let name = std::env::var("LAZYOS_ARCH").unwrap_or_default();
    let name = if name.is_empty() {
        DEFAULT
    } else {
        name.as_str()
    };
    buildable(name).unwrap_or_else(|error| panic!("{error}"))
}
