//! How the interrupts-off accounting names a call (`latency::irqoff`):
//! native, Linux, or, on WebAssembly only, WASI (stage WA4a tags a WASI
//! call as native with the `WASI` bit). On the PC that bit is part of a
//! number like any other, and a WASI function past the tracked ones shares
//! the last slot rather than spilling into another table.

#[cfg(target_arch = "wasm32")]
use super::irq_window_suite::spin_us;
use super::*;
use crate::latency::irqoff::{self, abi_of, WASI};

pub const CASES: &[(&str, Test)] = &[
    ("irqoff_abi_tags", abi_tags),
    ("irqoff_wasi_span_is_recorded_as_wasi", wasi_span),
];

/// A WASI function's index past the 64 tracked: it shares the last slot.
#[cfg(target_arch = "wasm32")]
const FAR_WASI: u64 = 70;

/// The names [`abi_of`] gives: a native number stays native, a Linux
/// number Linux whatever its bits, and a native number with the `WASI`
/// bit is WASI only on WebAssembly.
fn abi_tags() -> Result<(), String> {
    check!(
        abi_of(true, 7) == ("native", 7),
        "native 7: {:?}",
        abi_of(true, 7)
    );
    check!(
        abi_of(false, WASI | 7) == ("linux", WASI | 7),
        "a Linux number with the WASI bit: {:?}",
        abi_of(false, WASI | 7)
    );
    let tagged = abi_of(true, WASI | 7);
    if cfg!(target_arch = "wasm32") {
        check!(tagged == ("wasi", 7), "a WASI call: {tagged:?}");
    } else {
        check!(
            tagged == ("native", WASI | 7),
            "the PC has no WASI calls: {tagged:?}"
        );
    }
    Ok(())
}

/// A span inside a WASI call is the call's, under its own name: the task
/// reads as in a native call tagged WASI, and the worst span is kept for
/// that function (the last slot for one past the tracked), not a native
/// or Linux number's. Only WebAssembly has WASI calls.
fn wasi_span() -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        irqoff::reset();
        irqoff::enter_wasi(FAR_WASI);
        let inside = irqoff::task_syscall(crate::task::current());
        spin_us(300, || {});
        irqoff::exit();
        let inside = inside.map(|(native, nr, _)| abi_of(native, nr));
        check!(
            inside == Some(("wasi", FAR_WASI)),
            "the task read as {inside:?} inside the call"
        );
        let (wasi, last) = (irqoff::max_wasi_us(FAR_WASI), irqoff::max_wasi_us(63));
        check!(wasi >= 200, "the WASI span was kept as {wasi} us");
        check!(last == wasi, "the last slot holds {last} us, not {wasi}");
        let native = irqoff::max_native_us(WASI | FAR_WASI);
        let linux = irqoff::max_linux_us(WASI | FAR_WASI);
        check!(
            native == 0 && linux == 0,
            "the span spilled: native {native} us, Linux {linux} us"
        );
        irqoff::reset();
    }
    Ok(())
}
