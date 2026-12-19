//! A writer of device trees for tests and the fuzz entry point: the trees a
//! board's firmware would hand over (an RK3399 like the Shadow Ghost's),
//! built in place of a `dtc` the host may not have.

use std::string::String;
use std::vec::Vec;

use crate::header::{MAGIC, SIZE, VERSION};

/// A tree being written, token by token.
#[derive(Default)]
pub struct Builder {
    structs: Vec<u8>,
    strings: Vec<u8>,
    names: Vec<(String, u32)>,
    reservations: Vec<(u64, u64)>,
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    /// Open a node.
    pub fn begin(&mut self, name: &str) -> &mut Builder {
        self.word(1);
        self.structs.extend_from_slice(name.as_bytes());
        self.structs.push(0);
        self.pad();
        self
    }

    /// Close the open node.
    pub fn end(&mut self) -> &mut Builder {
        self.word(2);
        self
    }

    /// A property with a raw value.
    pub fn prop(&mut self, name: &str, value: &[u8]) -> &mut Builder {
        let offset = self.string(name);
        self.word(3);
        self.word(value.len() as u32);
        self.word(offset);
        self.structs.extend_from_slice(value);
        self.pad();
        self
    }

    /// A property of big-endian cells.
    pub fn cells(&mut self, name: &str, cells: &[u32]) -> &mut Builder {
        let value: Vec<u8> = cells.iter().flat_map(|cell| cell.to_be_bytes()).collect();
        self.prop(name, &value)
    }

    /// A property of NUL-terminated strings.
    pub fn strs(&mut self, name: &str, strings: &[&str]) -> &mut Builder {
        let mut value = Vec::new();
        for string in strings {
            value.extend_from_slice(string.as_bytes());
            value.push(0);
        }
        self.prop(name, &value)
    }

    /// A `NOP` token.
    pub fn nop(&mut self) -> &mut Builder {
        self.word(4);
        self
    }

    /// An entry of the memory reservation map.
    pub fn reserve(&mut self, base: u64, size: u64) -> &mut Builder {
        self.reservations.push((base, size));
        self
    }

    /// The blob: header, reservation map, structure block (with its `END`),
    /// strings block.
    pub fn finish(&mut self) -> Vec<u8> {
        self.word(9);
        let reservations_offset = SIZE.next_multiple_of(8);
        let map_len = 16 * (self.reservations.len() + 1);
        let struct_offset = reservations_offset + map_len;
        let strings_offset = struct_offset + self.structs.len();
        let total = strings_offset + self.strings.len();
        let mut blob = Vec::with_capacity(total);
        for word in [
            MAGIC,
            total as u32,
            struct_offset as u32,
            strings_offset as u32,
            reservations_offset as u32,
            VERSION,
            16,
            0,
            self.strings.len() as u32,
            self.structs.len() as u32,
        ] {
            blob.extend_from_slice(&word.to_be_bytes());
        }
        blob.resize(reservations_offset, 0);
        for &(base, size) in self.reservations.iter().chain([(0, 0)].iter()) {
            blob.extend_from_slice(&base.to_be_bytes());
            blob.extend_from_slice(&size.to_be_bytes());
        }
        blob.extend_from_slice(&self.structs);
        blob.extend_from_slice(&self.strings);
        blob
    }

    fn word(&mut self, word: u32) {
        self.structs.extend_from_slice(&word.to_be_bytes());
    }

    fn pad(&mut self) {
        let len = self.structs.len().next_multiple_of(4);
        self.structs.resize(len, 0);
    }

    fn string(&mut self, name: &str) -> u32 {
        if let Some(&(_, offset)) = self.names.iter().find(|(known, _)| known == name) {
            return offset;
        }
        let offset = self.strings.len() as u32;
        self.strings.extend_from_slice(name.as_bytes());
        self.strings.push(0);
        self.names.push((String::from(name), offset));
        offset
    }
}

/// An RK3399 tree shaped like the Shadow Ghost's: two-cell addresses, the
/// console named through an alias with options, a GICv3 with its ITS, 2 GiB
/// of RAM, a reservation, and a disabled UART. Addresses are mainline
/// `rk3399-base.dtsi`'s.
pub fn rk3399() -> Vec<u8> {
    let mut tree = Builder::new();
    tree.reserve(0x0, 0x20_0000);
    tree.begin("")
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2])
        .strs("compatible", &["shadow,ghost", "rockchip,rk3399"]);
    tree.begin("aliases")
        .strs("serial2", &["/serial@ff1a0000"])
        .end();
    tree.begin("chosen")
        .strs("stdout-path", &["serial2:1500000n8"])
        .end();
    tree.begin("memory@0")
        .strs("device_type", &["memory"])
        .cells("reg", &[0, 0x20_0000, 0, 0x7fe0_0000])
        .end();
    tree.begin("reserved-memory")
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2])
        .prop("ranges", &[]);
    tree.begin("ramoops@110000")
        .cells("reg", &[0, 0x11_0000, 0, 0xf_0000])
        .end();
    tree.end();
    tree.begin("interrupt-controller@fee00000")
        .strs("compatible", &["arm,gic-v3"])
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2])
        .cells(
            "reg",
            &[0, 0xfee0_0000, 0, 0x1_0000, 0, 0xfef0_0000, 0, 0xc_0000],
        );
    tree.begin("msi-controller@fee20000")
        .strs("compatible", &["arm,gic-v3-its"])
        .cells("reg", &[0, 0xfee2_0000, 0, 0x2_0000])
        .end();
    tree.end();
    tree.begin("serial@ff180000")
        .strs("compatible", &["rockchip,rk3399-uart", "snps,dw-apb-uart"])
        .cells("reg", &[0, 0xff18_0000, 0, 0x100])
        .strs("status", &["disabled"])
        .end();
    tree.nop();
    tree.begin("serial@ff1a0000")
        .strs("compatible", &["rockchip,rk3399-uart", "snps,dw-apb-uart"])
        .cells("reg", &[0, 0xff1a_0000, 0, 0x100])
        .cells("reg-shift", &[2])
        .cells("reg-io-width", &[4])
        .strs("status", &["okay"])
        .end();
    tree.begin("timer")
        .strs("compatible", &["arm,armv8-timer"])
        .end();
    tree.end();
    tree.finish()
}
