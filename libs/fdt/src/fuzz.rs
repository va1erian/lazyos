//! The fuzz entry point the seeded tests share: [`run`] takes any bytes,
//! and nothing it does with them may panic or loop.
//!
//! The first byte picks the input:
//!
//! * `0`: the rest is a whole blob;
//! * `1`: the RK3399 test tree ([`crate::build::rk3399`]), damaged at the
//!   offsets and with the bytes the rest scripts (pairs: offset, value);
//! * otherwise: the QEMU `virt` fixture, damaged the same way.
//!
//! What [`Fdt::new`] accepts must keep its promises under every query
//! ([`exercise`]).

use std::vec::Vec;

use crate::{Fdt, MAX_DEPTH};

/// QEMU 10.2's `virt` tree (GICv3, EL2), packed to its used size.
pub const QEMU_VIRT: &[u8] = include_bytes!("../tests/fixtures/qemu-virt-gicv3.dtb");

/// Parse `data` as [`run`]'s module documentation describes, and query it.
pub fn run(data: &[u8]) {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let blob = match mode {
        0 => rest.to_vec(),
        1 => damage(crate::build::rk3399(), rest),
        _ => damage(QEMU_VIRT.to_vec(), rest),
    };
    if let Ok(fdt) = Fdt::new(&blob) {
        exercise(&fdt, blob.len());
    }
}

/// Overwrite `blob` at the (offset, value) pairs `script` gives.
fn damage(mut blob: Vec<u8>, script: &[u8]) -> Vec<u8> {
    for pair in script.as_chunks::<3>().0 {
        let offset = usize::from(u16::from_le_bytes([pair[0], pair[1]]));
        if !blob.is_empty() {
            let at = offset % blob.len();
            blob[at] = pair[2];
        }
    }
    blob
}

/// Every query on an accepted tree, with the bounds a hostile one must
/// still keep.
pub fn exercise(fdt: &Fdt<'_>, blob_len: usize) {
    // Each node starts with a token of at least eight bytes, so a tree
    // cannot hold more than this many: the walk must end before it.
    let most = blob_len / 8 + 1;
    let mut count = 0usize;
    for node in fdt.nodes() {
        count += 1;
        assert!(count <= most, "more nodes than bytes allow");
        assert!(node.depth() <= MAX_DEPTH);
        for prop in node.props() {
            let _ = (prop.as_u32(), prop.as_u64(), prop.as_str());
            assert!(prop.strings().count() <= prop.value.len());
        }
        if let Some(reg) = node.reg() {
            assert!(reg.count() <= blob_len / 4);
        }
        assert!(node.children().count() <= most);
        let _ = (node.cells(), node.compatible().count(), node.is_enabled());
    }
    for region in fdt.memory() {
        assert!(region.size != 0 && region.base.checked_add(region.size).is_some());
    }
    assert!(fdt.reserved_map().count() <= blob_len / 16);
    let _ = (fdt.reserved_nodes().count(), fdt.no_map().count());
    let _ = (fdt.stdout(), fdt.find_path("/chosen"), fdt.alias("serial0"));
    let _ = fdt.first_compatible(&["arm,pl011", "snps,dw-apb-uart"]);
}
