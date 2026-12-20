//! What the reader finds in the two trees the port boots on first: QEMU's
//! `virt` (dumped by QEMU 10.2 with `-M virt,gic-version=3,
//! virtualization=on,dumpdtb=...`, packed to its used size) and an RK3399
//! tree shaped like the Shadow Ghost's (`build::rk3399`).

use std::vec::Vec;

use crate::build::{rk3399, Builder};
use crate::fuzz::QEMU_VIRT;
use crate::{Cells, Error, Fdt, MemoryRegion};

fn virt() -> Fdt<'static> {
    Fdt::new(QEMU_VIRT).expect("QEMU's tree is valid")
}

#[test]
fn qemu_header_and_root() {
    let fdt = virt();
    assert_eq!(fdt.header().version, 17);
    assert_eq!(fdt.header().total_size as usize, QEMU_VIRT.len());
    let root = fdt.root();
    assert_eq!(root.name(), "");
    assert_eq!(
        root.cells(),
        Cells {
            address: 2,
            size: 2
        }
    );
    assert!(root.is_compatible("linux,dummy-virt"));
}

#[test]
fn qemu_memory_is_one_gib_at_one_gib() {
    let memory: Vec<MemoryRegion> = virt().memory().collect();
    assert_eq!(
        memory,
        [MemoryRegion {
            base: 0x4000_0000,
            size: 0x4000_0000
        }]
    );
}

#[test]
fn qemu_console_is_the_pl011() {
    let fdt = virt();
    let stdout = fdt.stdout().expect("chosen/stdout-path");
    assert_eq!(stdout.node.name(), "pl011@9000000");
    assert_eq!(stdout.options, None);
    assert!(stdout.node.is_compatible("arm,pl011"));
    let reg: Vec<_> = stdout.node.reg().expect("reg").collect();
    assert_eq!(reg, [(0x0900_0000, 0x1000)]);
    assert_eq!(fdt.alias("serial0"), Some("/pl011@9000000"));
}

#[test]
fn qemu_gic_v3_with_its_and_timer() {
    let fdt = virt();
    let gic = fdt.first_compatible(&["arm,gic-v3"]).expect("GICv3");
    let reg: Vec<_> = gic.reg().expect("reg").collect();
    assert_eq!(reg, [(0x0800_0000, 0x1_0000), (0x080a_0000, 0x00f6_0000)]);
    let its = gic.child("its").expect("ITS by base name");
    assert!(its.is_compatible("arm,gic-v3-its"));
    assert_eq!(
        its.reg().expect("reg").collect::<Vec<_>>(),
        [(0x0808_0000, 0x2_0000)]
    );
    assert!(fdt.first_compatible(&["arm,armv8-timer"]).is_some());
    let psci = fdt.find_path("/psci").expect("psci");
    assert_eq!(psci.prop("method").and_then(|p| p.as_str()), Some("smc"));
}

#[test]
fn qemu_cpus_and_cells() {
    let fdt = virt();
    let cpus = fdt.find_path("/cpus").expect("cpus");
    assert_eq!(
        cpus.cells(),
        Cells {
            address: 1,
            size: 0
        }
    );
    let cpu = fdt.find_path("/cpus/cpu@0").expect("cpu@0");
    assert!(cpu.is_compatible("arm,cortex-a72"));
    // `#size-cells = 0`: a size of 0 per entry.
    assert_eq!(cpu.reg().expect("reg").collect::<Vec<_>>(), [(0, 0)]);
    assert_eq!(cpu.depth(), 2);
}

#[test]
fn qemu_pci_reg_is_refused_not_misread() {
    let fdt = virt();
    let pcie = fdt.find_path("/pcie@10000000").expect("pcie");
    // Its children have three address cells: PCI addresses, not plain ones.
    assert_eq!(
        pcie.cells(),
        Cells {
            address: 3,
            size: 2
        }
    );
    // Its own reg is plain (the root's cells): ECAM at 0x40_1000_0000.
    assert_eq!(
        pcie.reg().expect("reg").collect::<Vec<_>>(),
        [(0x40_1000_0000, 0x1000_0000)]
    );
}

#[test]
fn qemu_walk_matches_the_dump() {
    let fdt = virt();
    let names: Vec<&str> = fdt.root().children().map(|node| node.name()).collect();
    assert_eq!(names.first(), Some(&"psci"));
    assert_eq!(names.last(), Some(&"chosen"));
    assert!(names.contains(&"memory@40000000"));
    assert_eq!(fdt.compatible("virtio,mmio").count(), 32);
    // Every node, nested ones included, and none twice.
    let all = fdt.nodes().count();
    assert!(all > names.len());
    crate::fuzz::exercise(&fdt, QEMU_VIRT.len());
}

#[test]
fn rk3399_console_through_alias_with_options() {
    let blob = rk3399();
    let fdt = Fdt::new(&blob).expect("valid");
    let stdout = fdt.stdout().expect("stdout");
    assert_eq!(stdout.node.name(), "serial@ff1a0000");
    assert_eq!(stdout.options, Some("1500000n8"));
    assert_eq!(
        stdout.node.prop("reg-shift").and_then(|p| p.as_u32()),
        Some(2)
    );
    assert_eq!(
        stdout.node.reg().expect("reg").collect::<Vec<_>>(),
        [(0xff1a_0000, 0x100)]
    );
}

#[test]
fn rk3399_disabled_nodes_are_not_compatible_matches() {
    let blob = rk3399();
    let fdt = Fdt::new(&blob).expect("valid");
    let uarts: Vec<&str> = fdt
        .compatible("snps,dw-apb-uart")
        .map(|node| node.name())
        .collect();
    assert_eq!(uarts, ["serial@ff1a0000"]);
}

#[test]
fn rk3399_memory_and_reservations() {
    let blob = rk3399();
    let fdt = Fdt::new(&blob).expect("valid");
    let memory: Vec<_> = fdt.memory().collect();
    assert_eq!(
        memory,
        [MemoryRegion {
            base: 0x20_0000,
            size: 0x7fe0_0000
        }]
    );
    let map: Vec<_> = fdt.reserved_map().collect();
    assert_eq!(
        map,
        [MemoryRegion {
            base: 0,
            size: 0x20_0000
        }]
    );
    let nodes: Vec<_> = fdt.reserved_nodes().collect();
    assert_eq!(
        nodes,
        [MemoryRegion {
            base: 0x11_0000,
            size: 0xf_0000
        }]
    );
}

#[test]
fn rk3399_paths_and_nops() {
    let blob = rk3399();
    let fdt = Fdt::new(&blob).expect("valid");
    assert!(fdt.find_path("/").is_some());
    assert!(fdt
        .find_path("/interrupt-controller@fee00000/msi-controller")
        .is_some());
    // Two `serial` children: a base name alone is ambiguous.
    assert!(fdt.find_path("/serial").is_none());
    assert!(fdt.find_path("relative").is_none());
    assert!(fdt.find_path("/nope").is_none());
    // The NOP between the UARTs hides nothing.
    let names: Vec<&str> = fdt.root().children().map(|node| node.name()).collect();
    assert!(names.contains(&"serial@ff1a0000"));
    assert!(names.contains(&"timer"));
}

#[test]
fn a_minimal_tree() {
    let blob = Builder::new().begin("").end().finish();
    let fdt = Fdt::new(&blob).expect("valid");
    assert_eq!(fdt.nodes().count(), 1);
    assert!(fdt.stdout().is_none());
    assert_eq!(fdt.memory().count(), 0);
}

#[test]
fn properties_after_children_are_refused() {
    let blob = Builder::new()
        .begin("")
        .begin("child")
        .end()
        .cells("late", &[1])
        .end()
        .finish();
    assert!(matches!(Fdt::new(&blob), Err(Error::PropertyAfterChild(_))));
}
