//! A cursor over untrusted module bytes: every read is checked against what
//! is left, and LEB128 numbers are read as the specification bounds them.

/// The bytes not read yet.
#[derive(Clone, Copy)]
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// What is left, unread.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.bytes
    }

    /// The next `len` bytes.
    pub(crate) fn take(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        if len > self.bytes.len() {
            return Err("the module ends inside a section");
        }
        let (head, tail) = self.bytes.split_at(len);
        self.bytes = tail;
        Ok(head)
    }

    pub(crate) fn byte(&mut self) -> Result<u8, &'static str> {
        Ok(self.take(1)?[0])
    }

    /// An unsigned LEB128 number of at most 32 bits: five bytes at most,
    /// and the fifth may carry only the top four bits.
    pub(crate) fn u32(&mut self) -> Result<u32, &'static str> {
        let mut value = 0u32;
        for index in 0..5 {
            let byte = self.byte()?;
            let bits = u32::from(byte & 0x7f);
            if index == 4 && bits > 0x0f {
                return Err("a number wider than 32 bits");
            }
            value |= bits << (7 * index);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("a number wider than 32 bits")
    }

    /// A name: a length, then that many bytes of UTF-8.
    pub(crate) fn name(&mut self) -> Result<&'a [u8], &'static str> {
        let len = self.u32()? as usize;
        let name = self.take(len)?;
        core::str::from_utf8(name).map_err(|_| "a name that is not UTF-8")?;
        Ok(name)
    }
}
