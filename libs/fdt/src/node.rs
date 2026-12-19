//! A node: its name, its properties, its children and the `reg` addresses
//! its parent's cell sizes decode (specification sections 2.3.5 and 2.3.6).

use crate::token::{cstr, Token};
use crate::{be32, be64, Fdt};

/// How many 32-bit cells an address and a size take in a node's children's
/// `reg` (its `#address-cells` and `#size-cells`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cells {
    pub address: u32,
    pub size: u32,
}

impl Cells {
    /// What a node that does not say gives its children (section 2.3.5).
    pub const DEFAULT: Cells = Cells {
        address: 2,
        size: 1,
    };
    /// What the root's own (meaningless) `reg` would be read with.
    pub const ROOT_PARENT: Cells = Cells::DEFAULT;
}

/// One node of a validated tree.
#[derive(Clone, Copy, Debug)]
pub struct Node<'a> {
    fdt: Fdt<'a>,
    /// The structure-block offset of the first token after the name.
    content: usize,
    name: &'a str,
    depth: usize,
    /// The cells of the parent, which size this node's `reg`.
    parent_cells: Cells,
}

impl<'a> Node<'a> {
    pub(crate) fn new(
        fdt: Fdt<'a>,
        content: usize,
        name: &'a str,
        depth: usize,
        parent_cells: Cells,
    ) -> Node<'a> {
        Node {
            fdt,
            content,
            name,
            depth,
            parent_cells,
        }
    }

    /// The full name, unit address included (`serial@ff1a0000`); the root's
    /// is empty.
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// The name without its unit address (`serial`).
    pub fn base_name(&self) -> &'a str {
        self.name.split('@').next().unwrap_or(self.name)
    }

    /// How deep the node is: the root is 0.
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// The node's properties, in order.
    pub fn props(&self) -> Props<'a> {
        Props {
            cursor: Some(self.fdt.cursor(self.content)),
        }
    }

    /// The value of the property `name`, if the node has it.
    pub fn prop(&self, name: &str) -> Option<Prop<'a>> {
        self.props().find(|prop| prop.name == name)
    }

    /// The node's direct children, in order.
    pub fn children(&self) -> Children<'a> {
        Children {
            fdt: self.fdt,
            cursor: Some(self.fdt.cursor(self.content)),
            depth: self.depth + 1,
            cells: self.cells(),
        }
    }

    /// The child named `name`: the full name, or the base name when the
    /// full name is not found and only one child has that base name.
    pub fn child(&self, name: &str) -> Option<Node<'a>> {
        if let Some(exact) = self.children().find(|child| child.name == name) {
            return Some(exact);
        }
        if name.contains('@') {
            return None;
        }
        let mut matches = self.children().filter(|child| child.base_name() == name);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    /// The cells this node gives its children.
    pub fn cells(&self) -> Cells {
        let read = |name, default| {
            self.prop(name)
                .and_then(|prop| prop.as_u32())
                .unwrap_or(default)
        };
        Cells {
            address: read("#address-cells", Cells::DEFAULT.address),
            size: read("#size-cells", Cells::DEFAULT.size),
        }
    }

    /// The strings of `compatible`, most specific first.
    pub fn compatible(&self) -> StrList<'a> {
        self.prop("compatible")
            .map_or(StrList::EMPTY, |prop| prop.strings())
    }

    /// Whether one of `compatible`'s strings is `name`.
    pub fn is_compatible(&self, name: &str) -> bool {
        self.compatible().any(|entry| entry == name)
    }

    /// The `reg` property as (address, size) pairs, with the parent's cells.
    /// `None` when there is no `reg`, when a cell count is over 2 (a PCI
    /// address, which needs its bus's own decoding) or zero for addresses,
    /// or when the value is not a whole number of entries.
    pub fn reg(&self) -> Option<Reg<'a>> {
        Reg::new(self.prop("reg")?.value, self.parent_cells)
    }

    /// The device is usable: no `status`, or one that says `okay` (or the
    /// older `ok`). A `status` that is present but not exactly one of those
    /// (one terminated string) means disabled. Linux compares only up to the
    /// first NUL; this is stricter, never looser.
    pub fn is_enabled(&self) -> bool {
        match self.prop("status") {
            None => true,
            Some(prop) => matches!(prop.as_str(), Some("okay" | "ok")),
        }
    }
}

/// One property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prop<'a> {
    pub name: &'a str,
    pub value: &'a [u8],
}

impl<'a> Prop<'a> {
    /// The value as one `u32`, if it is exactly one cell.
    pub fn as_u32(&self) -> Option<u32> {
        (self.value.len() == 4)
            .then(|| be32(self.value, 0))
            .flatten()
    }

    /// The value as one `u64`: one cell or two.
    pub fn as_u64(&self) -> Option<u64> {
        match self.value.len() {
            4 => be32(self.value, 0).map(u64::from),
            8 => be64(self.value, 0),
            _ => None,
        }
    }

    /// The value as one NUL-terminated string, the NUL its last byte.
    pub fn as_str(&self) -> Option<&'a str> {
        let (last, _) = self.value.split_last()?;
        let text = cstr(self.value, 0)?;
        (*last == 0 && text.len() + 1 == self.value.len()).then_some(text)
    }

    /// The value as a list of NUL-terminated strings.
    pub fn strings(&self) -> StrList<'a> {
        StrList { rest: self.value }
    }
}

/// The strings of a string-list value; it stops at the first entry that is
/// not terminated or not UTF-8.
#[derive(Clone, Debug)]
pub struct StrList<'a> {
    rest: &'a [u8],
}

impl StrList<'_> {
    pub const EMPTY: StrList<'static> = StrList { rest: &[] };
}

impl<'a> Iterator for StrList<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let text = cstr(self.rest, 0);
        let Some(text) = text else {
            self.rest = &[];
            return None;
        };
        self.rest = self.rest.get(text.len() + 1..).unwrap_or(&[]);
        Some(text)
    }
}

/// A node's properties.
pub struct Props<'a> {
    cursor: Option<crate::token::Cursor<'a>>,
}

impl<'a> Iterator for Props<'a> {
    type Item = Prop<'a>;

    fn next(&mut self) -> Option<Prop<'a>> {
        let cursor = self.cursor.as_mut()?;
        loop {
            match cursor.next() {
                Ok(Token::Nop) => continue,
                Ok(Token::Prop { name, value }) => return Some(Prop { name, value }),
                // A child, the node's end, or (never, once validated) an error.
                _ => {
                    self.cursor = None;
                    return None;
                }
            }
        }
    }
}

/// A node's direct children.
pub struct Children<'a> {
    fdt: Fdt<'a>,
    cursor: Option<crate::token::Cursor<'a>>,
    /// The children's depth.
    depth: usize,
    /// The parent's cells, which size the children's `reg`.
    cells: Cells,
}

impl<'a> Iterator for Children<'a> {
    type Item = Node<'a>;

    fn next(&mut self) -> Option<Node<'a>> {
        let cursor = self.cursor.as_mut()?;
        // How many nodes below a child are open: the walk is at the parent's
        // level when it is zero.
        let mut open = 0usize;
        loop {
            match cursor.next() {
                Ok(Token::BeginNode(name)) if open == 0 => {
                    let child = Node::new(self.fdt, cursor.offset(), name, self.depth, self.cells);
                    open = 1;
                    // Skip the child's subtree so the next call starts at a sibling.
                    while open > 0 {
                        match cursor.next() {
                            Ok(Token::BeginNode(_)) => open += 1,
                            Ok(Token::EndNode) => open -= 1,
                            Ok(Token::End) | Err(_) => {
                                self.cursor = None;
                                return Some(child);
                            }
                            Ok(_) => {}
                        }
                    }
                    return Some(child);
                }
                Ok(Token::Prop { .. } | Token::Nop) => {}
                // The parent's end (or a broken tree): no more children.
                _ => {
                    self.cursor = None;
                    return None;
                }
            }
        }
    }
}

/// The entries of a `reg` value.
#[derive(Clone, Debug)]
pub struct Reg<'a> {
    rest: &'a [u8],
    cells: Cells,
}

impl<'a> Reg<'a> {
    fn new(value: &'a [u8], cells: Cells) -> Option<Reg<'a>> {
        if !(1..=2).contains(&cells.address) || cells.size > 2 {
            return None;
        }
        let entry = 4 * (cells.address + cells.size) as usize;
        value
            .len()
            .is_multiple_of(entry)
            .then_some(Reg { rest: value, cells })
    }
}

impl Iterator for Reg<'_> {
    /// (address, size); the size is 0 when `#size-cells` is 0.
    type Item = (u64, u64);

    fn next(&mut self) -> Option<(u64, u64)> {
        let read = |bytes: &[u8], cells: u32| match cells {
            0 => Some(0),
            1 => be32(bytes, 0).map(u64::from),
            _ => be64(bytes, 0),
        };
        let address_bytes = 4 * self.cells.address as usize;
        let entry = address_bytes + 4 * self.cells.size as usize;
        let address = read(self.rest, self.cells.address)?;
        let size = read(self.rest.get(address_bytes..)?, self.cells.size)?;
        self.rest = self.rest.get(entry..).unwrap_or(&[]);
        Some((address, size))
    }
}
