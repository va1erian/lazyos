//! Checkpoints into a vector section (the types, the functions), so reading
//! entry `n` steps from the nearest checkpoint below it rather than from
//! entry 0: every import reads its type (up to 64 imports over up to 65,536
//! types), and a rescan from the start each time made the check quadratic
//! inside the spawn call. Fixed-size, so `no_std` and allocation-free.

/// Checkpoints a section keeps: 1 KiB of offsets on the validating stack.
const MARKS: usize = 256;

/// Where every `stride`th entry of one vector section starts.
#[derive(Clone, Copy)]
pub(crate) struct Marks {
    /// Offsets into the section's body (its count included) of entries
    /// `0, stride, 2 * stride, ...`.
    at: [u32; MARKS],
    stride: u32,
}

impl Default for Marks {
    fn default() -> Self {
        Self {
            at: [0; MARKS],
            stride: 1,
        }
    }
}

impl Marks {
    /// Marks for a section of `count` entries.
    pub(crate) fn new(count: u32) -> Self {
        Self {
            at: [0; MARKS],
            stride: count.div_ceil(MARKS as u32).max(1),
        }
    }

    /// Entry `index` starts at `offset` of the section's body.
    pub(crate) fn note(&mut self, index: u32, offset: usize) {
        if index.is_multiple_of(self.stride) {
            if let Some(slot) = self.at.get_mut((index / self.stride) as usize) {
                *slot = u32::try_from(offset).unwrap_or(u32::MAX);
            }
        }
    }

    /// The entry nearest below or at `index` whose start is marked, and
    /// that start's offset.
    pub(crate) fn before(&self, index: u32) -> (u32, usize) {
        let mark = ((index / self.stride) as usize).min(MARKS - 1);
        (mark as u32 * self.stride, self.at[mark] as usize)
    }

    /// The most entries a lookup steps over.
    #[cfg(test)]
    pub(crate) fn stride(&self) -> u32 {
        self.stride
    }
}
