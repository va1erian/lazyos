//! `[app] arch`: the CPU a package was built for (stage A8 of
//! docs/arch-abstraction-plan.md). Its programs are machine code for one
//! CPU, so `pkgd` installs a package only on a kernel of that CPU
//! ([`check`]) and refuses any other with a reason a person can read.
//!
//! The names are the target table's (`build_support/target.rs`): `x86_64`,
//! `aarch64`, `wasm32`. Every packager in this tree writes one (a test walks
//! the tracked manifests). The one that does not is the LazyRAD packager
//! (`lazyrad-packager`, an outside crate pinned by `lazyrad-os/Cargo.toml`,
//! whose manifest has no `arch` field yet and which packs the x86-64
//! `lrplay`), so an absent `arch` reads as [`UNNAMED`] until that crate
//! writes one and this field becomes required.

use alloc::format;
use alloc::string::String;

use crate::manifest::Manifest;

/// What an absent `arch` means: every package without one was built for x86-64.
pub const UNNAMED: &str = "x86_64";

/// Longest CPU name.
pub const MAX_ARCH: usize = 16;

/// The CPU this build of the reader was compiled for. On LazyOS that is the
/// kernel's (`pkgd` and the IDE are built for the CPU of the kernel they run
/// on); in a host test it is the development machine's, so a test of an
/// `x86_64` fixture names its CPU (`pkgstore::inspect::assess_on`).
#[cfg(target_arch = "x86_64")]
pub const RUNNING: &str = "x86_64";
#[cfg(target_arch = "aarch64")]
pub const RUNNING: &str = "aarch64";
#[cfg(target_arch = "wasm32")]
pub const RUNNING: &str = "wasm32";
#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "wasm32"
)))]
pub const RUNNING: &str = "unknown";

/// The CPU whose programs are WebAssembly modules (stage WA4c).
pub const WASM32: &str = "wasm32";

/// The file ending a package's program has for `arch`: `.wasm` for a
/// WebAssembly module, `.elf` for machine code. The kernel tells a program
/// by its bytes; the name says what it is.
pub fn program_suffix(arch: &str) -> &'static str {
    if arch == WASM32 {
        ".wasm"
    } else {
        ".elf"
    }
}

/// Whether `name` is spelled as a CPU name: 1..=[`MAX_ARCH`] lowercase ASCII
/// letters, digits and `_`, starting with a letter.
pub fn valid_name(name: &str) -> bool {
    (1..=MAX_ARCH).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether a package with `manifest` may be installed on a kernel running
/// `running`; the refusal says which CPU the package needs.
pub fn check(manifest: &Manifest, running: &str) -> Result<(), String> {
    let built_for = manifest.app.arch();
    if built_for == running {
        Ok(())
    } else {
        Err(format!(
            "the package is built for {built_for} and this system runs {running}: \
             install the package built for {running}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn manifest(arch_line: &str) -> Result<Manifest, crate::ManifestError> {
        // A wasm32 package's program is a module (`program_suffix`).
        let suffix = if arch_line.contains(WASM32) {
            ".wasm"
        } else {
            ".elf"
        };
        crate::parse_manifest(&format!(
            "[app]\nname = \"Demo\"\nsystem_name = \"org.lazy.demo\"\nauthor = \"T\"\n\
             version = \"1.0.0\"\n{arch_line}\n[entry]\nbinary = \"bin/app{suffix}\"\n"
        ))
    }

    #[test]
    fn a_package_for_the_running_cpu_is_accepted() {
        let named = manifest("arch = \"x86_64\"").expect("valid");
        assert_eq!(named.app.arch(), "x86_64");
        assert_eq!(check(&named, "x86_64"), Ok(()));
        let other = manifest("arch = \"aarch64\"").expect("valid");
        assert_eq!(check(&other, "aarch64"), Ok(()));
    }

    #[test]
    fn a_package_for_another_cpu_is_refused_with_both_names() {
        let other = manifest("arch = \"aarch64\"").expect("valid");
        let why = check(&other, "x86_64").expect_err("another CPU");
        assert!(why.contains("built for aarch64"), "{why}");
        assert!(why.contains("runs x86_64"), "{why}");
        let wasm = manifest("arch = \"wasm32\"").expect("valid");
        assert!(check(&wasm, "x86_64").is_err());
    }

    #[test]
    fn an_absent_arch_is_x86_64_and_refused_elsewhere() {
        let unnamed = manifest("").expect("valid");
        assert_eq!(unnamed.app.arch, None);
        assert_eq!(unnamed.app.arch(), UNNAMED);
        assert_eq!(check(&unnamed, "x86_64"), Ok(()));
        let why = check(&unnamed, "aarch64").expect_err("x86-64 programs");
        assert!(why.contains("built for x86_64"), "{why}");
    }

    #[test]
    fn a_misspelled_arch_is_a_manifest_problem() {
        for bad in [
            "",
            "X86_64",
            "x86-64",
            "9x",
            "a_very_long_cpu_name",
            "x86 64",
        ] {
            let error = manifest(&format!("arch = {bad:?}")).expect_err(bad);
            assert!(error.to_string().contains("app.arch"), "{bad}: {error}");
        }
        for good in ["x86_64", "aarch64", "riscv64", "wasm32"] {
            assert!(valid_name(good), "{good}");
        }
    }

    #[test]
    fn a_wasm32_package_names_a_module_and_others_machine_code() {
        assert_eq!(program_suffix(WASM32), ".wasm");
        assert_eq!(program_suffix("x86_64"), ".elf");
        assert_eq!(program_suffix("aarch64"), ".elf");
        let files = |name: &'static str| [name].into_iter().collect();
        let mut wasm = manifest("arch = \"wasm32\"").expect("valid");
        assert_eq!(wasm.entry.binary, "bin/app.wasm");
        assert!(crate::validate::validate(&wasm, &files("bin/app.wasm")).is_empty());
        wasm.entry.binary = "bin/app.elf".into();
        let problems = crate::validate::validate(&wasm, &files("bin/app.elf"));
        assert!(problems
            .iter()
            .any(|p| p.message().contains("a .wasm file")));
        let mut pc = manifest("arch = \"x86_64\"").expect("valid");
        pc.entry.binary = "bin/app.wasm".into();
        let problems = crate::validate::validate(&pc, &files("bin/app.wasm"));
        assert!(problems.iter().any(|p| p.message().contains("a .elf file")));
    }

    #[test]
    fn the_running_cpu_has_a_valid_name() {
        assert!(valid_name(RUNNING), "{RUNNING}");
    }
}
