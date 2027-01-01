//! FIFOs: the node's format, what every call does with one, the handle that
//! tells it from a later inode of its number, and the crash repair.

use super::*;
use crate::layout::*;
use crate::{Ext2Error, FileKind, Owner, S_IFIFO};

const OWNER: Owner = Owner { uid: 7, gid: 8 };

#[test]
fn a_fifo_is_an_inode_without_blocks() {
    let (io, fs) = fresh(4 << 20, 1024);
    let before = fs.statfs().unwrap();
    let meta = fs.mkfifo("/p", 0o640, OWNER).unwrap();
    assert_eq!((meta.kind, meta.mode), (FileKind::Fifo, S_IFIFO | 0o640));
    assert_eq!((meta.uid, meta.gid, meta.nlink, meta.size), (7, 8, 1, 0));
    let (_, entry) = fs.find_entry(ROOT_INO, "p").unwrap();
    assert_eq!(entry, FT_FIFO);
    assert_eq!(fs.statfs().unwrap().blocks_free, before.blocks_free);
    assert_eq!(fs.mkfifo("/p", 0o600, OWNER), Err(Ext2Error::Exists));
    fs.flush().unwrap();
    assert_clean(&io);

    let again = open(&io);
    assert_eq!(again.lookup("/p").unwrap().kind, FileKind::Fifo);
    assert_eq!(
        again
            .readdir("/")
            .unwrap()
            .iter()
            .find(|e| e.name == "p")
            .unwrap()
            .kind,
        FileKind::Fifo
    );
    again.unlink("/p").unwrap();
    assert_eq!(again.statfs().unwrap().files_free, before.files_free);
    again.flush().unwrap();
    assert_clean(&io);
}

#[test]
fn a_fifo_has_no_contents() {
    let (io, fs) = fresh(4 << 20, 1024);
    fs.mkfifo("/p", 0o600, OWNER).unwrap();
    let mut buf = [0u8; 4];
    assert!(fs.read("/p", 0, &mut buf).is_err());
    assert!(fs.write("/p", 0, b"x").is_err());
    assert!(fs.truncate("/p", 10).is_err());
    assert!(fs.open_file("/p").is_err());
    assert!(fs.read_link("/p").is_err());
    assert!(fs.rmdir("/p").is_err());
    assert!(fs.lookup("/p/x").is_err());
    fs.create("/f", 0o600, OWNER).unwrap();
    assert_eq!(fs.open_fifo("/f").err(), Some(Ext2Error::Invalid));
    fs.flush().unwrap();
    assert_clean(&io);
}

/// Names move and multiply as a file's do, and the entry keeps its type.
#[test]
fn a_fifo_is_renamed_linked_and_replaced() {
    let (io, fs) = fresh(4 << 20, 1024);
    fs.mkdir("/d", 0o755, OWNER).unwrap();
    fs.mkfifo("/p", 0o600, OWNER).unwrap();
    let (handle, _) = fs.open_fifo("/p").unwrap();
    fs.link("/p", "/d/q").unwrap();
    assert_eq!(fs.stat_fifo(handle).unwrap().nlink, 2);
    fs.rename("/p", "/d/r").unwrap();
    assert_eq!(fs.open_fifo("/d/r").unwrap().0, handle);
    fs.create("/f", 0o600, OWNER).unwrap();
    fs.rename("/f", "/d/r").unwrap();
    assert_eq!(fs.lookup("/d/r").unwrap().kind, FileKind::File);
    fs.rename("/d/q", "/d/r").unwrap();
    assert_eq!(fs.lookup("/d/r").unwrap().kind, FileKind::Fifo);
    assert_eq!(fs.rename("/d", "/d/r"), Err(Ext2Error::Invalid));
    fs.mkdir("/e", 0o755, OWNER).unwrap();
    assert_eq!(fs.rename("/e", "/d/r"), Err(Ext2Error::NotDir));
    fs.flush().unwrap();
    assert_clean(&io);
}

/// A FIFO that got the inode number of a removed one is another FIFO.
#[test]
fn a_reused_number_is_another_fifo() {
    let (_, fs) = fresh(4 << 20, 1024);
    let mut seen = Vec::new();
    for _ in 0..500 {
        fs.mkfifo("/p", 0o600, OWNER).unwrap();
        let (handle, _) = fs.open_fifo("/p").unwrap();
        assert!(!seen.contains(&handle), "{handle:?} came twice");
        fs.unlink("/p").unwrap();
        assert_eq!(fs.stat_fifo(handle).err(), Some(Ext2Error::NotFound));
        seen.push(handle);
    }
    let reused = seen.iter().filter(|h| h.ino() == seen[0].ino()).count();
    assert!(reused > 1, "no number was reused: the test shows nothing");
}

/// A FIFO whose name was lost in a crash is freed: it held nothing.
#[test]
fn repair_frees_a_nameless_fifo() {
    let (io, fs) = fresh(4 << 20, 1024);
    let free = fs.statfs().unwrap().files_free;
    fs.mkfifo("/p", 0o600, OWNER).unwrap();
    let mut root = fs.read_inode(ROOT_INO).unwrap();
    fs.remove_entry(ROOT_INO, &mut root, "p").unwrap();
    let report = fs.repair().unwrap();
    assert!(report.lost_found.is_empty());
    assert_eq!(fs.statfs().unwrap().files_free, free);
    fs.flush().unwrap();
    assert_clean(&io);
}
