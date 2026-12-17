//! A table of kernel objects named by `generation << 32 | index` ids: a
//! freed slot's generation moves on, so a stale id never names the next
//! object, and a free list makes insert O(1) (no scan of the table with
//! interrupts off). Notification objects and wait sets live in one each.

use alloc::vec::Vec;

struct Entry<T> {
    /// Bumped on every remove; never 0, so no id is 0.
    generation: u32,
    value: Option<T>,
}

/// The table. Callers hold it under their own lock.
pub struct Slots<T> {
    entries: Vec<Entry<T>>,
    /// Indices of empty entries, reused before the table grows.
    free: Vec<usize>,
    live: usize,
}

fn split(id: u64) -> (usize, u32) {
    ((id & 0xffff_ffff) as usize, (id >> 32) as u32)
}

impl<T> Slots<T> {
    pub const fn new() -> Self {
        Slots {
            entries: Vec::new(),
            free: Vec::new(),
            live: 0,
        }
    }

    /// Store `value`; `None` once `cap` objects are live (nothing stored).
    pub fn insert(&mut self, value: T, cap: usize) -> Option<u64> {
        if self.live >= cap {
            return None;
        }
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.entries.push(Entry {
                    generation: 1,
                    value: None,
                });
                self.entries.len() - 1
            }
        };
        let entry = &mut self.entries[index];
        entry.value = Some(value);
        self.live += 1;
        Some((entry.generation as u64) << 32 | index as u64)
    }

    /// The object `id` names, if it is still the one in its slot.
    pub fn get_mut(&mut self, id: u64) -> Option<&mut T> {
        let (index, generation) = split(id);
        let entry = self.entries.get_mut(index)?;
        if entry.generation != generation {
            return None;
        }
        entry.value.as_mut()
    }

    /// Take the object `id` names out; its id goes stale.
    pub fn remove(&mut self, id: u64) -> Option<T> {
        let (index, generation) = split(id);
        let entry = self.entries.get_mut(index)?;
        if entry.generation != generation {
            return None;
        }
        let value = entry.value.take()?;
        entry.generation = entry.generation.wrapping_add(1).max(1);
        self.free.push(index);
        self.live -= 1;
        Some(value)
    }

    /// Live objects.
    pub fn len(&self) -> usize {
        self.live
    }

    /// Every live object with its id.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (u64, &mut T)> {
        self.entries
            .iter_mut()
            .enumerate()
            .filter_map(|(index, entry)| {
                let id = (entry.generation as u64) << 32 | index as u64;
                entry.value.as_mut().map(|value| (id, value))
            })
    }
}
