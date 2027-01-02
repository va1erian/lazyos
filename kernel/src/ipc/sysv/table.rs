//! The objects of one kind: by id, by key, and who may use them.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{judge, judge_for, Error, ALTER, PRIVATE, READ};
use crate::fs::vfs::Id;
use crate::ipc::confine::Access;
use crate::sync::lock::Lock;
use crate::wallclock;

/// Most objects of one kind there are at once.
pub const OBJECTS_MAX: usize = 1 << INDEX_BITS;
/// Most of them one user's: a quarter, so that none takes all there are.
pub const USER_OBJECTS: usize = OBJECTS_MAX / 4;
/// The low bits of an id are the object's place in the table. The others
/// count, so that an id is not given again soon after its object is gone.
const INDEX_BITS: u32 = 8;
const COUNTS: i32 = 1 << (31 - INDEX_BITS);

/// How an object is asked for (`shmget`, `msgget`, `semget`).
#[derive(Clone, Copy, Debug)]
pub struct Get {
    pub key: i32,
    /// Make one if there is none.
    pub create: bool,
    /// An existing one will not do.
    pub exclusive: bool,
    /// The mode of a new one; what is wanted of an existing one.
    pub mode: u16,
}

/// What every object has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub id: i32,
    /// [`PRIVATE`] when the object can no longer be found by it, too.
    pub key: i32,
    pub uid: u32,
    pub gid: u32,
    pub creator_uid: u32,
    pub creator_gid: u32,
    /// Permission bits, `0o777` at most.
    pub mode: u16,
    /// When it was made or its owner or mode changed, in Unix seconds.
    pub changed: i64,
}

impl Header {
    /// The object's place in its table.
    pub fn index(&self) -> usize {
        index_of(self.id)
    }

    /// Which tells it from the others that had its place.
    pub fn sequence(&self) -> u16 {
        (self.id >> INDEX_BITS) as u16
    }

    /// Whether the mode gives `caller` all of `want`.
    fn allows(&self, caller: Id, want: u16) -> bool {
        let given = if caller.uid == self.uid || caller.uid == self.creator_uid {
            self.mode >> 6
        } else if caller.gid == self.gid || caller.gid == self.creator_gid {
            self.mode >> 3
        } else {
            self.mode
        };
        caller.is_root() || want & !given & 0o7 == 0
    }

    /// Whether `caller` may change who owns the object, and remove it.
    fn owned_by(&self, caller: Id) -> bool {
        caller.is_root() || caller.uid == self.uid || caller.uid == self.creator_uid
    }
}

fn index_of(id: i32) -> usize {
    id as usize & (OBJECTS_MAX - 1)
}

/// An object and its [`Header`].
pub struct Entry<T> {
    pub header: Header,
    pub object: Arc<T>,
}

/// How a caller names an object to look at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Id(i32),
    /// By its place. With `any`, its mode is not asked.
    Index {
        index: usize,
        any: bool,
    },
}

/// The objects of one kind.
pub struct Table<T> {
    /// By place; as long as the most there ever were at once.
    entries: Vec<Option<Entry<T>>>,
    /// The count the next id gets.
    next: i32,
    /// How many each user made.
    shares: BTreeMap<u32, usize>,
}

impl<T> Table<T> {
    pub const fn new() -> Table<T> {
        Table {
            entries: Vec::new(),
            next: 0,
            shares: BTreeMap::new(),
        }
    }

    /// The object with `id`.
    pub fn entry(&self, id: i32) -> Result<&Entry<T>, Error> {
        self.entries
            .get(index_of(id))
            .and_then(|entry| entry.as_ref())
            .filter(|entry| entry.header.id == id)
            .ok_or(Error::Invalid)
    }

    pub fn entry_mut(&mut self, id: i32) -> Result<&mut Entry<T>, Error> {
        self.entries
            .get_mut(index_of(id))
            .and_then(|entry| entry.as_mut())
            .filter(|entry| entry.header.id == id)
            .ok_or(Error::Invalid)
    }

    /// Every object, by place.
    pub fn iter(&self) -> impl Iterator<Item = &Entry<T>> {
        self.entries.iter().flatten()
    }

    fn by_key(&self, key: i32) -> Option<&Entry<T>> {
        self.iter().find(|entry| entry.header.key == key)
    }

    /// The place for one more object of `caller`'s.
    fn room(&self, caller: Id) -> Result<usize, Error> {
        let share = self.shares.get(&caller.uid).copied().unwrap_or(0);
        let index = match self.entries.iter().position(Option::is_none) {
            Some(index) => index,
            None => self.entries.len(),
        };
        if share >= USER_OBJECTS || index >= OBJECTS_MAX {
            return Err(Error::NoSpace);
        }
        Ok(index)
    }

    /// Put `object` in, made by `caller`, and give its id.
    fn insert(&mut self, caller: Id, get: &Get, object: Arc<T>) -> Result<i32, Error> {
        let index = self.room(caller)?;
        // From 1 on: an id of 0 is what a program that never asked passes.
        self.next = self.next % (COUNTS - 1) + 1;
        let id = (self.next << INDEX_BITS) | index as i32;
        let entry = Entry {
            header: Header {
                id,
                key: get.key,
                uid: caller.uid,
                gid: caller.gid,
                creator_uid: caller.uid,
                creator_gid: caller.gid,
                mode: get.mode & 0o777,
                changed: wallclock::unix_secs(),
            },
            object,
        };
        if index == self.entries.len() {
            self.entries.push(Some(entry));
        } else {
            self.entries[index] = Some(entry);
        }
        *self.shares.entry(caller.uid).or_insert(0) += 1;
        Ok(id)
    }

    /// Take the object with `id` out. The caller drops it with the table
    /// unlocked.
    pub fn take(&mut self, id: i32) -> Option<Entry<T>> {
        self.entry(id).ok()?;
        let entry = self.entries[index_of(id)].take()?;
        let creator = entry.header.creator_uid;
        if let Some(share) = self.shares.get_mut(&creator) {
            *share -= 1;
            if *share == 0 {
                self.shares.remove(&creator);
            }
        }
        Some(entry)
    }
}

/// The id of the object `get` asks for, or of a new one: `make` gives it, and
/// `suits` says whether an existing one is what the caller thinks it is.
pub fn get<T>(
    table: &Lock<Table<T>>,
    caller: Id,
    get: &Get,
    suits: impl Fn(&T) -> Result<(), Error>,
    make: impl FnOnce() -> Result<T, Error>,
) -> Result<i32, Error> {
    // Read and write, for the owner, the group and the others alike.
    let want = (get.mode | get.mode >> 3 | get.mode >> 6) & 0o7;
    judge_for(caller, want)?;
    let fresh = get.key == PRIVATE;
    if get.create || fresh {
        judge(caller, &[Access::Write])?;
    }
    let existing = |table: &Table<T>| -> Option<Result<i32, Error>> {
        let entry = table.by_key(get.key).filter(|_| !fresh)?;
        Some(if get.create && get.exclusive {
            Err(Error::Exists)
        } else if let Err(error) = suits(&entry.object) {
            Err(error)
        } else if !entry.header.allows(caller, want) {
            Err(Error::Access)
        } else {
            Ok(entry.header.id)
        })
    };
    {
        let table = table.lock();
        if let Some(found) = existing(&table) {
            return found;
        }
        if !get.create && !fresh {
            return Err(Error::NotFound);
        }
        table.room(caller)?;
    }
    // What an object takes has locks of its own, so it is made, and dropped if
    // it is not wanted after all, with the table unlocked.
    let object = Arc::new(make()?);
    let mut table = table.lock();
    match existing(&table) {
        Some(found) => found,
        None => table.insert(caller, get, Arc::clone(&object)),
    }
}

/// The object with `id`, if `caller` may do all of `want` with it.
pub fn open<T>(table: &Lock<Table<T>>, caller: Id, id: i32, want: u16) -> Result<Arc<T>, Error> {
    judge_for(caller, want)?;
    let table = table.lock();
    let entry = table.entry(id)?;
    if !entry.header.allows(caller, want) {
        return Err(Error::Access);
    }
    Ok(Arc::clone(&entry.object))
}

/// The object `which` names, to look at.
pub fn inspect<T>(
    table: &Lock<Table<T>>,
    caller: Id,
    which: Which,
) -> Result<(Header, Arc<T>), Error> {
    judge(caller, &[Access::Read])?;
    let table = table.lock();
    let (entry, any) = match which {
        Which::Id(id) => (table.entry(id)?, false),
        Which::Index { index, any } => {
            let entry = table.entries.get(index).and_then(|entry| entry.as_ref());
            (entry.ok_or(Error::Invalid)?, any)
        }
    };
    if !any && !entry.header.allows(caller, READ) {
        return Err(Error::Access);
    }
    Ok((entry.header, Arc::clone(&entry.object)))
}

/// Every object, by place, to look at: as Linux lists them, whatever their
/// modes say.
pub fn list<T>(table: &Lock<Table<T>>, caller: Id) -> Result<Vec<(Header, Arc<T>)>, Error> {
    judge(caller, &[Access::Read])?;
    let table = table.lock();
    Ok(table
        .iter()
        .map(|entry| (entry.header, Arc::clone(&entry.object)))
        .collect())
}

/// How many objects there are, and the highest place one has (0 without any).
pub fn usage<T>(table: &Lock<Table<T>>, caller: Id) -> Result<(usize, usize), Error> {
    judge(caller, &[Access::Read])?;
    let table = table.lock();
    let highest = table.iter().last().map_or(0, |entry| entry.header.index());
    Ok((table.iter().count(), highest))
}

/// The object with `id`, for its owner (or creator, or root) to manage.
pub fn manage<T>(table: &mut Table<T>, caller: Id, id: i32) -> Result<&mut Entry<T>, Error> {
    let entry = table.entry_mut(id)?;
    if !entry.header.owned_by(caller) {
        return Err(Error::NotPermitted);
    }
    Ok(entry)
}

/// Give the object with `id` another owner, group and mode.
pub fn hand_over<T>(
    table: &Lock<Table<T>>,
    caller: Id,
    id: i32,
    (uid, gid): (u32, u32),
    mode: u16,
) -> Result<Arc<T>, Error> {
    judge_for(caller, ALTER)?;
    let mut table = table.lock();
    let entry = manage(&mut table, caller, id)?;
    entry.header.uid = uid;
    entry.header.gid = gid;
    entry.header.mode = mode & 0o777;
    entry.header.changed = wallclock::unix_secs();
    Ok(Arc::clone(&entry.object))
}

/// Take the object with `id` away, for its owner.
pub fn remove<T>(table: &Lock<Table<T>>, caller: Id, id: i32) -> Result<Arc<T>, Error> {
    judge_for(caller, ALTER)?;
    let mut table = table.lock();
    manage(&mut table, caller, id)?;
    let gone = table.take(id).ok_or(Error::Invalid)?;
    Ok(gone.object)
}
