//! The queues by name, and who may use which.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{Error, Queue, MESSAGES_MAX, SIZE_MAX};
use crate::fs::vfs::{check_access, confine_gate, FileKind, Id, Meta, Path, Times, READ, WRITE};
use crate::ipc::confine::Access;
use crate::sync::lock::Lock;

/// Most queues there are at once, named or still open.
pub const QUEUES_MAX: usize = 256;
/// Bytes one user's queues may reserve: Linux's `RLIMIT_MSGQUEUE`.
pub const USER_BYTES: usize = 819_200;
/// What each message costs besides its bytes.
const MESSAGE_COST: usize = 96;
/// Longest name, as for a file.
const NAME_MAX: usize = 255;
/// Where Linux shows the queues. Nothing is mounted here; the rules of a
/// confined label name queues by this path.
const DIRECTORY: &str = "/dev/mqueue";

/// What a new queue is to be.
#[derive(Clone, Copy, Debug)]
pub struct Create {
    /// An existing one will not do.
    pub exclusive: bool,
    /// Permission bits, the umask already applied.
    pub mode: u16,
    /// How many messages it holds.
    pub messages: usize,
    /// Most bytes of one.
    pub size: usize,
}

/// What a queue is; it never changes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Info {
    pub name: String,
    pub messages: usize,
    pub size: usize,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
}

impl Info {
    /// The bytes it reserves.
    fn cost(&self) -> usize {
        self.messages * (self.size + MESSAGE_COST)
    }

    /// Whether `id` may do `mask`, by the rules of a file.
    fn check(&self, id: Id, mask: u8) -> Result<(), Error> {
        let meta = Meta {
            ino: 0,
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
            size: 0,
            kind: FileKind::File,
            times: Times::default(),
            nlink: 1,
        };
        check_access(&meta, id, mask).map_err(|_| Error::Access)
    }
}

struct Registry {
    named: BTreeMap<String, Arc<Queue>>,
    /// All there are, those without a name included.
    count: usize,
    /// Bytes reserved by each user's.
    reserved: BTreeMap<u32, usize>,
}

static QUEUES: Lock<Registry> = Lock::new(
    "message queues",
    Registry {
        named: BTreeMap::new(),
        count: 0,
        reserved: BTreeMap::new(),
    },
);

impl Registry {
    /// Count a queue like `info`, or refuse.
    fn charge(&mut self, info: &Info) -> Result<(), Error> {
        if self.count >= QUEUES_MAX {
            return Err(Error::NoSpace);
        }
        let held = self.reserved.get(&info.uid).copied().unwrap_or(0);
        if held + info.cost() > USER_BYTES {
            return Err(Error::Quota);
        }
        self.reserved.insert(info.uid, held + info.cost());
        self.count += 1;
        Ok(())
    }

    fn release(&mut self, info: &Info) {
        self.count -= 1;
        if let Some(held) = self.reserved.get_mut(&info.uid) {
            *held -= info.cost();
            if *held == 0 {
                self.reserved.remove(&info.uid);
            }
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        QUEUES.lock().release(&self.info);
    }
}

/// The name without trouble in it, if the caller's label covers it.
fn judge(id: Id, name: &str, accesses: &[Access]) -> Result<(), Error> {
    match name {
        "" => return Err(Error::NotFound),
        "." | ".." => return Err(Error::Access),
        _ if name.contains('/') => return Err(Error::Access),
        _ if name.contains('\0') => return Err(Error::Invalid),
        _ if name.len() > NAME_MAX => return Err(Error::NameTooLong),
        _ => {}
    }
    let path = Path::parse(&format!("{DIRECTORY}/{name}"));
    for &access in accesses {
        confine_gate(id, &path, access).map_err(|_| Error::NotPermitted)?;
    }
    Ok(())
}

/// The queue `name` for reading, writing or both, as `id`; with `create`, a new
/// one if there is none. Its maker may use it whatever the mode says.
pub fn open(
    id: Id,
    name: &str,
    (read, write): (bool, bool),
    create: Option<Create>,
) -> Result<Arc<Queue>, Error> {
    let mut accesses = Vec::new();
    if read {
        accesses.push(Access::Read);
    }
    if write || create.is_some() {
        accesses.push(Access::Write);
    }
    judge(id, name, &accesses)?;
    let fresh = create.map(|create| Info {
        name: String::from(name),
        messages: create.messages,
        size: create.size,
        mode: create.mode,
        uid: id.uid,
        gid: id.gid,
    });
    let exclusive = create.is_some_and(|create| create.exclusive);
    let mut queues = QUEUES.lock();
    if let Some(queue) = queues.named.get(name).cloned() {
        drop(queues);
        if exclusive {
            return Err(Error::Exists);
        }
        let mask = (u8::from(read) * READ) | (u8::from(write) * WRITE);
        queue.info.check(id, mask)?;
        return Ok(queue);
    }
    let info = fresh.ok_or(Error::NotFound)?;
    let sizes_fit =
        (1..=MESSAGES_MAX).contains(&info.messages) && (1..=SIZE_MAX).contains(&info.size);
    if !sizes_fit {
        return Err(Error::Invalid);
    }
    queues.charge(&info)?;
    let queue = Arc::new(Queue::new(info));
    queues.named.insert(String::from(name), Arc::clone(&queue));
    Ok(queue)
}

/// Take the name away; the queue goes when nobody has it open. Only its owner
/// may, as for a file in a directory everybody writes to.
pub fn remove(id: Id, name: &str) -> Result<(), Error> {
    judge(id, name, &[Access::Write])?;
    let gone = {
        let mut queues = QUEUES.lock();
        let queue = queues.named.get(name).ok_or(Error::NotFound)?;
        if !id.is_root() && id.uid != queue.info.uid {
            return Err(Error::NotPermitted);
        }
        queues.named.remove(name)
    };
    drop(gone);
    Ok(())
}

/// The queue `name` to look at, which needs no permission of its mode.
pub fn inspect(id: Id, name: &str) -> Result<Arc<Queue>, Error> {
    judge(id, name, &[Access::Read])?;
    let queues = QUEUES.lock();
    queues.named.get(name).cloned().ok_or(Error::NotFound)
}

/// The names after `after`, in byte order, `limit` at most.
pub fn list(id: Id, after: &str, limit: usize) -> Result<Vec<String>, Error> {
    confine_gate(id, &Path::parse(DIRECTORY), Access::Read).map_err(|_| Error::NotPermitted)?;
    let queues = QUEUES.lock();
    let names = queues.named.keys().filter(|name| name.as_str() > after);
    Ok(names.take(limit).cloned().collect())
}

/// How many queues there are and what `uid`'s reserve.
#[cfg(lazyos_tests)]
pub fn usage(uid: u32) -> (usize, usize) {
    let queues = QUEUES.lock();
    let reserved = queues.reserved.get(&uid).copied().unwrap_or(0);
    (queues.count, reserved)
}
