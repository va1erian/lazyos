//! Corruption mode: metadata overwritten as the script says, then used.

use super::{clock, open, Ext2Error, FileKind, CORRUPT_SPAN, WALK_BUDGET};
use crate::memio::MemIo;
use crate::{Ext2, Owner, XattrMode};

/// Overwrite metadata bytes as the script says, then use the volume.
pub(super) fn corruption_mode(io: &MemIo, script: &[u8]) {
    {
        let fs = open(io);
        for dir in ["/d0", "/d0/sub", "/d1"] {
            fs.mkdir(dir, 0o755, Owner::ROOT).expect("mkdir");
        }
        for (path, size) in [("/a", 100usize), ("/d0/b", 5000), ("/d0/sub/c", 40_000)] {
            fs.write_file(path, &std::vec![7u8; size], 0o644, 0, 0, 5)
                .expect("seed");
        }
        for (path, len) in [("/d0/fast", 9), ("/d1/slow", 300)] {
            fs.symlink(path, &"x".repeat(len), Owner::ROOT)
                .expect("symlink");
        }
        for path in ["/a", "/d0", "/d0/fast", "/d1/slow"] {
            set_attribute(&fs, path).expect("set_xattr");
        }
        fs.flush().expect("flush");
    }
    io.with_bytes(|image| {
        for edit in script.as_chunks::<3>().0.iter().take(64) {
            let at = (usize::from(edit[0]) << 8 | usize::from(edit[1])) % CORRUPT_SPAN;
            image[at] = edit[2];
        }
    });
    let Ok(fs) = Ext2::open(alloc::boxed::Box::new(io.clone()), clock) else {
        return; // refused: the right answer for most corruptions
    };
    let mut budget = WALK_BUDGET;
    exercise(&fs, "/", 0, &mut budget);
    let _ = fs.statfs();
    let _ = fs.mkdir("/new", 0o755, Owner::ROOT);
    let _ = fs.write_file("/new/x", &[1u8; 3000], 0o600, 1, 2, 9);
    let _ = fs.rename("/a", "/new/a");
    let _ = fs.truncate("/new/x", 10);
    let _ = set_attribute(&fs, "/new/a");
    let _ = fs.remove_xattr("/d0", "user.fuzz");
    let _ = fs.rename("/d0/fast", "/new/fast");
    let _ = fs.unlink("/d1/slow");
    let _ = fs.reclaim_orphans(".unlinked-");
    // The crash repair must refuse or repair, never panic or loop; what it
    // leaves must still be usable.
    if fs.repair().is_ok() {
        let mut budget = WALK_BUDGET;
        exercise(&fs, "/", 0, &mut budget);
    }
    let _ = fs.remove_tree("/new");
    let _ = fs.remove_tree("/d0");
    let _ = fs.flush();
}

fn set_attribute(fs: &Ext2, path: &str) -> Result<(), Ext2Error> {
    fs.set_xattr(path, "user.fuzz", &[7; 90], XattrMode::Any)
}

fn exercise(fs: &Ext2, dir: &str, depth: usize, budget: &mut usize) {
    let Ok(entries) = fs.readdir(dir) else { return };
    for entry in entries {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let path = if dir == "/" {
            std::format!("/{}", entry.name)
        } else {
            std::format!("{dir}/{}", entry.name)
        };
        let _ = fs.lookup(&path);
        for name in fs.list_xattrs(&path).unwrap_or_default() {
            let _ = fs.get_xattr(&path, &name);
        }
        match entry.kind {
            FileKind::File => {
                let mut buf = [0u8; 600];
                let _ = fs.read(&path, 0, &mut buf);
                let _ = fs.read(&path, 70_000, &mut buf);
                let _ = fs.link_count(&path);
                let _ = fs.mapped_block(&path, 0);
            }
            FileKind::Dir if depth < 6 => exercise(fs, &path, depth + 1, budget),
            FileKind::Dir => {}
            FileKind::Symlink => {
                let _ = fs.read_link(&path);
            }
            FileKind::Fifo => {
                let _ = fs.open_fifo(&path);
            }
        }
    }
}
