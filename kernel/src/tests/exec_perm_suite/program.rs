//! The program `spawnv` records for a child (`/proc/self/exe`, and the
//! program gates of `block::provider::rawsys` and `fs::fuse`): the path of a
//! native child, and for a Linux child the file that was loaded, never the
//! name asked for, so an applet alias reads as BusyBox, as after `execve`.

use super::*;
use crate::task::linuxstate;

/// The program `line` started as, or the spawn's negative errno.
fn recorded(line: &str) -> Result<Option<String>, i64> {
    let mut program = None;
    let code = spawn_inspect(line, |slot| {
        program = linuxstate::program_of(slot).map(|path| String::from(&*path));
    });
    if code > 0 {
        Ok(program)
    } else {
        Err(code)
    }
}

/// Install a runnable BusyBox at its well-known path in the shared volumes.
fn install_busybox() -> Result<(), String> {
    let id = Id::ROOT;
    for dir in [fhs::SYSTEM, fhs::SYSTEM_BIN] {
        crate::fs::vfs_mkdir(id, dir, 0o755).map_err(fs_error)?;
    }
    crate::fs::vfs_create(id, fhs::bin::BUSYBOX, 0o755).map_err(fs_error)?;
    let elf = service_suite::minimal_elf();
    crate::fs::vfs_write(id, fhs::bin::BUSYBOX, 0, &elf).map_err(fs_error)?;
    Ok(())
}

/// A native and a Linux child of the same file both record its path.
pub fn spawns_record_the_program() -> Result<(), String> {
    with_tables(|| {
        for (cred, line) in [(Cred::ROOT, RUN), (USER, "linux:/transient/run")] {
            credentials::set(task::KERNEL_TASK, cred);
            let got = recorded(line);
            check!(
                got == Ok(Some(String::from(RUN))),
                "{line} recorded {got:?}"
            );
        }
        check!(
            process::linux::exe_path("transient/run") == RUN,
            "a relative name is made absolute"
        );
        Ok(())
    })
}

/// A Linux spawn of an applet name runs BusyBox and records BusyBox, so the
/// name cannot stand in for a gated program.
pub fn an_alias_records_busybox() -> Result<(), String> {
    with_tables(|| {
        install_busybox()?;
        let got = recorded("linux:/bin/ls");
        check!(
            got == Ok(Some(String::from(fhs::bin::BUSYBOX))),
            "the ls alias recorded {got:?}"
        );
        check!(
            process::linux::exe_path("/bin/ls") == fhs::bin::BUSYBOX,
            "exe_path of an alias"
        );
        Ok(())
    })
}

/// Thousands of Linux and native spawns, each checked: the record never
/// goes stale or crosses slots, and the slots and heap come back.
pub fn recording_soak() -> Result<(), String> {
    const CYCLES: usize = 5_000;
    with_tables(|| {
        install_busybox()?;
        let lines = [
            ("linux:/transient/run", RUN),
            ("linux:/bin/ls", fhs::bin::BUSYBOX),
            (RUN, RUN),
        ];
        let heap = || crate::mem::heap_stats().used as usize;
        // Warm the interned names and path caches first.
        for &(line, _) in &lines {
            let _ = recorded(line);
        }
        let (slots, before) = (task::free_slots(), heap());
        for index in 0..CYCLES {
            let (line, want) = lines[index % lines.len()];
            let got = recorded(line);
            check!(
                got == Ok(Some(String::from(want))),
                "cycle {index}: {line} recorded {got:?}"
            );
        }
        check!(task::free_slots() == slots, "task slots leaked");
        check!(
            heap() == before,
            "heap moved from {before} to {} bytes",
            heap()
        );
        Ok(())
    })
}
