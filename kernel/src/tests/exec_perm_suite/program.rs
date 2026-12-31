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

/// A short name that leads through a `/system/bin` link is judged as the file
/// it leads to: its execute bit and its mount's `noexec` hold.
pub fn a_short_name_is_judged_by_its_file() -> Result<(), String> {
    with_tables(|| {
        install_busybox()?;
        for (name, target, runs) in [("good", RUN, true), ("bad", PLAIN, false)] {
            let link = format!("{}/{name}", fhs::SYSTEM_BIN);
            crate::fs::abi_symlink(Id::ROOT, target, &link).map_err(fs_error)?;
            for spelled in [link, format!("/bin/{name}"), format!("/usr/bin/{name}")] {
                let got = execve_resolves(&spelled);
                check!(got == runs, "{spelled} to {target} runs: {got}");
            }
        }
        // One that leads nowhere is as good as absent: the applet runs.
        let link = format!("{}/ls", fhs::SYSTEM_BIN);
        crate::fs::abi_symlink(Id::ROOT, "/opt/gone/ls", &link).map_err(fs_error)?;
        // The applet is of the name called, not of the target.
        let renamed = format!("{}/awk", fhs::SYSTEM_BIN);
        crate::fs::abi_symlink(Id::ROOT, "/opt/gone/good", &renamed).map_err(fs_error)?;
        for spelled in ["/bin/ls", &link, "/bin/awk", &renamed] {
            let image = shebang::start(spelled, vec![c(spelled)]);
            let runs = image.map(|image| image.path);
            check!(
                runs.as_deref() == Ok(fhs::bin::BUSYBOX),
                "{spelled} runs {runs:x?}"
            );
        }
        // Behind any other link: the program of that name, then the applet, and
        // neither for a name that `..` only seems to lead to.
        for dir in ["/usr", "/usr/local"] {
            crate::fs::vfs_mkdir(Id::ROOT, dir, 0o755).map_err(fs_error)?;
        }
        for (target, link) in [
            ("/opt/gone", "/usr/local/bin"),
            ("/opt/deep/share", "/usr/share"),
        ] {
            crate::fs::abi_symlink(Id::ROOT, target, link).map_err(fs_error)?;
        }
        for (spelled, want) in [
            ("/usr/local/bin/good", Ok(RUN)),
            ("/usr/local/bin/ls", Ok(fhs::bin::BUSYBOX)),
            ("/usr/share/../bin/ls", Err(-ENOENT as u64)),
            ("/usr/local/bin/good/", Err(-ENOENT as u64)),
            ("/usr/share/ls", Err(-ENOENT as u64)),
        ] {
            let image = shebang::start(spelled, vec![c(spelled)]);
            let runs = image.map(|image| image.path);
            check!(
                runs.as_deref().map_err(|e| *e) == want,
                "{spelled} runs {runs:x?}"
            );
        }
        Ok(())
    })
}

/// Links to names without a file: a native program's other name, the program
/// that runs, and a target the caller may not reach.
pub fn links_to_made_up_programs() -> Result<(), String> {
    with_tables(|| {
        install_busybox()?;
        let root = Id::ROOT;
        crate::fs::vfs_create(root, fhs::bin::MESSENGERCTL, 0o755).map_err(fs_error)?;
        crate::fs::vfs_mkdir(root, "/private", 0o700).map_err(fs_error)?;
        crate::fs::vfs_create(root, "/private/ls", 0o755).map_err(fs_error)?;
        for dir in ["/usr", "/usr/local", "/usr/local/bin"] {
            crate::fs::vfs_mkdir(root, dir, 0o755).map_err(fs_error)?;
        }
        let locked = format!("{}/ls", fhs::SYSTEM_BIN);
        for (target, link) in [
            ("/bin/msgctl", "/m"),
            (fhs::SYSTEM_BIN, "/bins"),
            ("/proc/self/exe", "/me"),
            ("/private/ls", &locked),
            // The link's target decides, not a program of the link's name.
            ("/bin/msgctl", "/system/bin/m"),
            ("/bin/busybox", "/usr/local/bin/messengerctl"),
        ] {
            crate::fs::abi_symlink(root, target, link).map_err(fs_error)?;
        }
        credentials::set(task::KERNEL_TASK, USER);
        for (spelled, want) in [
            ("/m", "/bin/msgctl"),
            ("/bins/msgctl", "/system/bin/msgctl"),
            ("/system/bin/m", "/bin/msgctl"),
            ("/usr/local/bin/messengerctl", fhs::bin::BUSYBOX),
            ("/me", "/proc/self/exe"),
            ("/bin/ls", "/private/ls"),
        ] {
            let got = shebang::place(spelled);
            check!(got.as_deref() == Ok(want), "{spelled} is {got:x?}");
        }
        check!(
            shebang::place("/proc/self/exe/").is_err(),
            "a trailing slash found the running program"
        );
        check!(execve("/bin/ls") == -EACCES, "a program out of reach ran");
        Ok(())
    })
}

/// Thousands of Linux and native spawns, each checked: the record never
/// goes stale or crosses slots, and frames, heap, slab and task slots
/// come back.
pub fn recording_soak() -> Result<(), String> {
    const CYCLES: usize = 5_000;
    with_tables(|| {
        install_busybox()?;
        let lines = [
            ("linux:/transient/run", RUN),
            ("linux:/bin/ls", fhs::bin::BUSYBOX),
            (RUN, RUN),
        ];
        // Warm the interned names and path caches first.
        for &(line, _) in &lines {
            let _ = recorded(line);
        }
        let before = super::soak::usage();
        for index in 0..CYCLES {
            let (line, want) = lines[index % lines.len()];
            let got = recorded(line);
            check!(
                got == Ok(Some(String::from(want))),
                "cycle {index}: {line} recorded {got:?}"
            );
        }
        let after = super::soak::usage();
        check!(
            after == before,
            "{CYCLES} cycles moved usage from {before:?} to {after:?}"
        );
        Ok(())
    })
}
