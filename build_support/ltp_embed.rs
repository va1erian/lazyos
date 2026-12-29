//! Embed the Linux Test Project (`LAZYOS_LTP=1`, `tools/ltp/README.md`).
//!
//! `tools/ltp/build.py` builds LTP's syscall tests and its Open POSIX Test
//! Suite as static musl programs and stages them, with the test list and the
//! runner's configuration, in `target/ltp/root`. The tree goes to
//! [`fhs::share::LTP`] as it is. It is a test image's content only: a few
//! thousand programs, hundreds of MB, so it wants a larger OS volume
//! (`LAZYOS_OS_SIZE`), which `tools/ltp/run.py` sets.

use std::path::Path;

use crate::os_image::{Sink, Source};

/// Where `tools/ltp/build.py` stages the tree.
const STAGED: &str = "target/ltp/root";

/// The one directory whose files are programs.
const PROGRAMS: &str = "testcases";

/// The accounts LTP looks up by name (`name:uid:gid:x:home:shell`): its tests
/// drop from root to `nobody`. The kernel renders `/etc/passwd` from this.
const PASSWD: &str = "root:0:0:x:/root:sh\n\
                      bin:1:1:x:/:sh\n\
                      daemon:2:2:x:/:sh\n\
                      nobody:65534:65534:x:/:sh\n";
/// Its groups (`name:gid:members`), beside each account's own.
const GROUP: &str = "sys:3:\nusers:100:\n";

/// Add the staged tree when `LAZYOS_LTP=1`.
pub fn embed(sink: &mut dyn Sink, manifest_dir: &Path) {
    println!("cargo:rerun-if-changed=build_support/ltp_embed.rs");
    println!("cargo:rerun-if-env-changed=LAZYOS_LTP");
    if std::env::var("LAZYOS_LTP").as_deref() != Ok("1") {
        return;
    }
    let staged = manifest_dir.join(STAGED);
    // `build.py` touches the list when it rebuilt the programs, so watching it
    // covers them without naming thousands of files to cargo.
    let list = staged.join("tests.list");
    crate::os_image::rerun_if_changed(&list);
    crate::os_image::rerun_if_changed(&staged.join("run.cfg"));
    crate::os_image::rerun_if_changed(&staged.join("kconfig"));
    if !list.is_file() {
        println!(
            "cargo:warning=LAZYOS_LTP: {} not staged, no tests (run tools/ltp/build.py)",
            staged.display()
        );
        return;
    }
    sink.add(fhs::etc::PASSWD, Source::Bytes(PASSWD.into()), 0o644);
    sink.add(fhs::etc::GROUP, Source::Bytes(GROUP.into()), 0o644);
    place(sink, &staged, fhs::share::LTP, 0o644);
    println!("cargo:warning=LAZYOS_LTP embedded: {}", staged.display());
}

/// Store every regular file under `dir`, recursively, at the same relative
/// path under `image_dir` with `mode`; everything below [`PROGRAMS`] is
/// executable (LTP's own helpers and scripts are among the data).
pub fn place(sink: &mut dyn Sink, dir: &Path, image_dir: &str, mode: u16) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let (Some(name), Ok(kind)) = (name.to_str(), entry.file_type()) else {
            continue;
        };
        let image_path = format!("{image_dir}/{name}");
        if kind.is_dir() {
            let mode = if name == PROGRAMS { 0o755 } else { mode };
            place(sink, &entry.path(), &image_path, mode);
        } else if kind.is_file() {
            sink.add(&image_path, Source::Path(entry.path()), mode);
        }
    }
}
