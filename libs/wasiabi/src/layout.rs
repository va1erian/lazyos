//! The structures preview 1 calls read from and write to a program's memory,
//! as bytes in the wasm32 C layout (little-endian, natural alignment; a
//! pointer and a `size` are 32 bits). Writers give a fixed array the kernel
//! copies out whole; readers take the bytes the kernel copied in, so no
//! structure is ever read in place.

/// `iovec` and `ciovec`: a buffer's offset and length.
pub const IOVEC_BYTES: usize = 8;
/// `fdstat`.
pub const FDSTAT_BYTES: usize = 24;
/// `filestat`.
pub const FILESTAT_BYTES: usize = 64;
/// `dirent`, before its name.
pub const DIRENT_BYTES: usize = 24;
/// `prestat`.
pub const PRESTAT_BYTES: usize = 8;
/// `subscription`.
pub const SUBSCRIPTION_BYTES: usize = 48;
/// `event`.
pub const EVENT_BYTES: usize = 32;

fn put_u16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut [u8], at: usize, value: u64) {
    out[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    let mut word = [0; 4];
    word.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(word)
}

fn get_u64(bytes: &[u8], at: usize) -> u64 {
    let mut word = [0; 8];
    word.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(word)
}

/// One `iovec`: `(buf, buf_len)`.
pub fn iovec(bytes: &[u8; IOVEC_BYTES]) -> (u32, u32) {
    (get_u32(bytes, 0), get_u32(bytes, 4))
}

/// `fdstat`: the file type, the flags, and both rights words.
pub fn fdstat(filetype: u8, flags: u16, rights: u64, inheriting: u64) -> [u8; FDSTAT_BYTES] {
    let mut out = [0; FDSTAT_BYTES];
    out[0] = filetype;
    put_u16(&mut out, 2, flags);
    put_u64(&mut out, 8, rights);
    put_u64(&mut out, 16, inheriting);
    out
}

/// What `filestat` describes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filestat {
    pub dev: u64,
    pub ino: u64,
    pub filetype: u8,
    pub nlink: u64,
    pub size: u64,
    /// Access, modification and change times, in nanoseconds.
    pub atim: u64,
    pub mtim: u64,
    pub ctim: u64,
}

impl Filestat {
    pub fn to_bytes(&self) -> [u8; FILESTAT_BYTES] {
        let mut out = [0; FILESTAT_BYTES];
        put_u64(&mut out, 0, self.dev);
        put_u64(&mut out, 8, self.ino);
        out[16] = self.filetype;
        put_u64(&mut out, 24, self.nlink);
        put_u64(&mut out, 32, self.size);
        put_u64(&mut out, 40, self.atim);
        put_u64(&mut out, 48, self.mtim);
        put_u64(&mut out, 56, self.ctim);
        out
    }
}

/// A `dirent` header: the next entry's cookie, the inode, the name's
/// length (the name follows, not NUL-terminated) and the file type.
pub fn dirent(next: u64, ino: u64, name_len: u32, filetype: u8) -> [u8; DIRENT_BYTES] {
    let mut out = [0; DIRENT_BYTES];
    put_u64(&mut out, 0, next);
    put_u64(&mut out, 8, ino);
    put_u32(&mut out, 16, name_len);
    out[20] = filetype;
    out
}

/// A directory's `prestat`: its name's length.
pub fn prestat_dir(name_len: u32) -> [u8; PRESTAT_BYTES] {
    let mut out = [0; PRESTAT_BYTES];
    out[0] = crate::PREOPENTYPE_DIR;
    put_u32(&mut out, 4, name_len);
    out
}

/// What a `subscription` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subscribe {
    /// A clock reaching `timeout` (a delay, or with `abstime` a time).
    Clock {
        id: u32,
        timeout: u64,
        abstime: bool,
    },
    /// A descriptor readable.
    Read(u32),
    /// A descriptor writable.
    Write(u32),
}

/// A `subscription`: its user data and what it asks for; `None` for a tag
/// preview 1 does not define.
pub fn subscription(bytes: &[u8; SUBSCRIPTION_BYTES]) -> Option<(u64, Subscribe)> {
    let userdata = get_u64(bytes, 0);
    let what = match bytes[8] {
        crate::eventtype::CLOCK => Subscribe::Clock {
            id: get_u32(bytes, 16),
            timeout: get_u64(bytes, 24),
            abstime: get_u16(bytes, 40) & crate::subclockflags::ABSTIME != 0,
        },
        crate::eventtype::FD_READ => Subscribe::Read(get_u32(bytes, 16)),
        crate::eventtype::FD_WRITE => Subscribe::Write(get_u32(bytes, 16)),
        _ => return None,
    };
    Some((userdata, what))
}

/// An `event`: the subscription's user data, its errno, its type, and for
/// a descriptor the bytes available (`flags` 0).
pub fn event(userdata: u64, error: u16, eventtype: u8, nbytes: u64) -> [u8; EVENT_BYTES] {
    let mut out = [0; EVENT_BYTES];
    put_u64(&mut out, 0, userdata);
    put_u16(&mut out, 8, error);
    out[10] = eventtype;
    put_u64(&mut out, 16, nbytes);
    out
}

/// `eventrwflags`' `fd_readwrite_hangup`: the peer hung up.
pub const EVENTRWFLAGS_HANGUP: u16 = 1 << 0;

/// Mark an fd `event` as a hang-up (`eventrwflags` at byte 24).
pub fn hangup(mut event: [u8; EVENT_BYTES]) -> [u8; EVENT_BYTES] {
    put_u16(&mut event, 24, EVENTRWFLAGS_HANGUP);
    event
}
