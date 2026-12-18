//! The target table (`build_support/target.rs`): the default row builds, a
//! row without a kernel backend and an unknown name are refused with a
//! message that says why. The table's agreement with `tools/lazyos_target.py`
//! is `tools/arch/test_target_table.py`'s.

use crate::target::{buildable, find, DEFAULT, TARGETS};

#[test]
fn the_default_row_builds() {
    let row = buildable(DEFAULT).expect("the default row builds");
    assert_eq!(row.name, DEFAULT);
    assert!(row.backend);
    assert!(row.linux.is_some() && row.qemu.is_some());
}

#[test]
fn a_row_without_a_backend_is_refused() {
    for row in TARGETS.iter().filter(|row| !row.backend) {
        let error = buildable(row.name).expect_err("no backend, no build");
        assert!(
            error.contains("no ") && error.contains("backend"),
            "{error}"
        );
        assert!(error.contains(row.name), "{error}");
        if let Some(why) = row.pending {
            assert!(error.contains(why), "{error}");
        }
    }
}

#[test]
fn wasm32_names_where_it_runs_instead() {
    let error = buildable("wasm32").expect_err("no wasm32 image yet");
    for place in [
        "tools/wasm/run.py",
        "tools/wasm/boot.py",
        "tools/wasm/browser.py",
    ] {
        assert!(error.contains(place), "{error}");
    }
}

#[test]
fn an_unknown_name_is_refused_with_the_known_ones() {
    let error = buildable("pdp11").expect_err("not in the table");
    assert!(error.contains("LAZYOS_ARCH=pdp11"), "{error}");
    for row in TARGETS {
        assert!(error.contains(row.name), "{error}");
    }
}

#[test]
fn names_are_unique_and_portable_rows_are_marked() {
    for (index, row) in TARGETS.iter().enumerate() {
        assert_eq!(find(row.name), Some(row), "{} is found as itself", row.name);
        assert!(TARGETS[..index].iter().all(|other| other.name != row.name));
    }
    // x86-64 builds its third-party code with assembly and the JIT, as
    // before the table; every other row starts portable.
    assert!(!find(DEFAULT).expect("default").portable);
}
