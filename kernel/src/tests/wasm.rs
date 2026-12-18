//! The suite on WebAssembly (`tools/wasm/run.py`): where a run resumes,
//! and the cases this backend refuses, each with its reason.
//!
//! A case that stops the kernel (a trap, a panic) cannot be recovered in
//! place, so the host starts a fresh kernel at the next case:
//! [`admit`] skips what an earlier run already did, and names each case's
//! place (`TEST:<name>:INFO:case=<n>`) before it starts. A case listed in
//! `wasm_skip.txt` is not run: it prints `TEST:<name>:SKIP:<reason>`, so a
//! refusal is a line the harness counts, never a silent pass.

/// The cases this backend does not run: `<name> <reason>` per line.
const SKIPS: &str = include_str!("wasm_skip.txt");

/// Whether case `index` (`name`) runs in this run.
pub(super) fn admit(index: usize, name: &str) -> bool {
    if index < crate::platform::host::resume_at() {
        return false;
    }
    crate::trace::test!("{name}:INFO:case={index}");
    if let Some(reason) = skip_reason(name) {
        crate::trace::test!("{name}:SKIP:{reason}");
        return false;
    }
    true
}

/// Why `name` is skipped here, if it is.
fn skip_reason(name: &str) -> Option<&'static str> {
    SKIPS.lines().find_map(|line| {
        let (case, reason) = line.split_once(' ')?;
        (case == name).then_some(reason.trim())
    })
}
