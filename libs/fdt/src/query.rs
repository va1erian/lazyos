//! What the kernel asks of a tree: a node by path or by `compatible`, an
//! alias, the console `chosen/stdout-path` names, the memory and the
//! ranges firmware reserved.

use crate::node::{Cells, Node};
use crate::token::{Cursor, Token};
use crate::{be64, Fdt, MAX_DEPTH};

/// A range of physical memory: `size` bytes at `base`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRegion {
    pub base: u64,
    pub size: u64,
}

/// The console `chosen/stdout-path` names: its node and the options after
/// the `:` (`1500000n8`), if any.
#[derive(Clone, Copy, Debug)]
pub struct Stdout<'a> {
    pub node: Node<'a>,
    pub options: Option<&'a str>,
}

impl<'a> Fdt<'a> {
    /// The node at `path` (`/`, `/chosen`, `/soc/serial@ff1a0000`). A
    /// component without a unit address matches a child's base name when
    /// exactly one child has it (section 2.2.3).
    pub fn find_path(&self, path: &str) -> Option<Node<'a>> {
        let rest = path.strip_prefix('/')?;
        let mut node = self.root();
        for component in rest.split('/').filter(|part| !part.is_empty()) {
            node = node.child(component)?;
        }
        Some(node)
    }

    /// Every node, depth first, the root first.
    pub fn nodes(&self) -> Nodes<'a> {
        Nodes {
            fdt: *self,
            cursor: Some(self.cursor(0)),
            depth: 0,
            cells: [Cells::DEFAULT; MAX_DEPTH + 1],
        }
    }

    /// Every enabled node one of whose `compatible` strings is `name`.
    pub fn compatible<'n>(&self, name: &'n str) -> impl Iterator<Item = Node<'a>> + 'n
    where
        'a: 'n,
    {
        self.nodes()
            .filter(move |node| node.is_compatible(name) && node.is_enabled())
    }

    /// The first enabled node compatible with any of `names`, tried in the
    /// order of `names`.
    pub fn first_compatible(&self, names: &[&str]) -> Option<Node<'a>> {
        names.iter().find_map(|name| self.compatible(name).next())
    }

    /// The path `/aliases` gives `name`.
    pub fn alias(&self, name: &str) -> Option<&'a str> {
        self.find_path("/aliases")?.prop(name)?.as_str()
    }

    /// The console: `/chosen`'s `stdout-path` (or the older
    /// `linux,stdout-path`), a path or an alias, with its options.
    pub fn stdout(&self) -> Option<Stdout<'a>> {
        let chosen = self.find_path("/chosen")?;
        let value = chosen
            .prop("stdout-path")
            .or_else(|| chosen.prop("linux,stdout-path"))?
            .as_str()?;
        let (target, options) = match value.split_once(':') {
            Some((target, options)) => (target, Some(options)),
            None => (value, None),
        };
        let path = if target.starts_with('/') {
            target
        } else {
            self.alias(target)?
        };
        Some(Stdout {
            node: self.find_path(path)?,
            options,
        })
    }

    /// The RAM the enabled `memory` nodes under the root describe (those
    /// whose `device_type` is `memory`), with the root's cells, as Linux
    /// reads them. Empty ranges and ranges that wrap past the address space
    /// are left out (here and in the reservations: so is one that ends
    /// exactly at 2^64, which no real board has).
    pub fn memory(&self) -> impl Iterator<Item = MemoryRegion> + 'a {
        self.root()
            .children()
            .filter(|node| {
                node.prop("device_type").and_then(|prop| prop.as_str()) == Some("memory")
                    && node.is_enabled()
            })
            .filter_map(|node| node.reg())
            .flatten()
            .filter(|&(base, size)| size != 0 && base.checked_add(size).is_some())
            .map(|(base, size)| MemoryRegion { base, size })
    }

    /// The header's memory reservation map, without its terminator; entries
    /// that wrap past the address space are left out.
    pub fn reserved_map(&self) -> impl Iterator<Item = MemoryRegion> + 'a {
        self.reservations()
            .as_chunks::<16>()
            .0
            .iter()
            .map(|entry| MemoryRegion {
                base: be64(entry, 0).unwrap_or(0),
                size: be64(entry, 8).unwrap_or(0),
            })
            .take_while(|region| region.base != 0 || region.size != 0)
            .filter(|region| region.base.checked_add(region.size).is_some())
    }

    /// The `reg` ranges of `/reserved-memory`'s enabled children.
    pub fn reserved_nodes(&self) -> impl Iterator<Item = MemoryRegion> + 'a {
        self.reserved(false)
    }

    /// The ranges of `/reserved-memory`'s enabled children marked `no-map`:
    /// memory the kernel must not map at all, not even cacheable (secure
    /// firmware's on real boards; an access can raise an SError).
    pub fn no_map(&self) -> impl Iterator<Item = MemoryRegion> + 'a {
        self.reserved(true)
    }

    fn reserved(&self, no_map_only: bool) -> impl Iterator<Item = MemoryRegion> + 'a {
        self.find_path("/reserved-memory")
            .into_iter()
            .flat_map(|parent| parent.children())
            .filter(move |node| {
                node.is_enabled() && (!no_map_only || node.prop("no-map").is_some())
            })
            .filter_map(|node| node.reg())
            .flatten()
            .filter(|&(base, size)| size != 0 && base.checked_add(size).is_some())
            .map(|(base, size)| MemoryRegion { base, size })
    }
}

/// Every node of a tree, depth first.
pub struct Nodes<'a> {
    fdt: Fdt<'a>,
    cursor: Option<Cursor<'a>>,
    /// The depth the next node begins at.
    depth: usize,
    /// Per depth, the cells the node open at that depth gives its children.
    cells: [Cells; MAX_DEPTH + 1],
}

impl<'a> Iterator for Nodes<'a> {
    type Item = Node<'a>;

    fn next(&mut self) -> Option<Node<'a>> {
        let cursor = self.cursor.as_mut()?;
        loop {
            match cursor.next() {
                Ok(Token::BeginNode(name)) if self.depth <= MAX_DEPTH => {
                    let parent = match self.depth {
                        0 => Cells::ROOT_PARENT,
                        depth => self.cells[depth - 1],
                    };
                    let node = Node::new(self.fdt, cursor.offset(), name, self.depth, parent);
                    self.cells[self.depth] = node.cells();
                    self.depth += 1;
                    return Some(node);
                }
                Ok(Token::EndNode) if self.depth > 0 => self.depth -= 1,
                Ok(Token::Prop { .. } | Token::Nop) => {}
                _ => {
                    self.cursor = None;
                    return None;
                }
            }
        }
    }
}
