//! The boot volume of the WebAssembly kernel (stage WA2b of
//! docs/arch-abstraction-plan.md): the ramdisk `tools/wasm/boot.py` hands
//! the kernel (`Handoff.ramdisk`), written by the same code as the USB
//! stick's RAM root ([`usb_ramdisk::write`]: an MBR, a FAT `/boot` with
//! `lazyos.cfg`, an ext2 OS volume), so the kernel mounts it through the
//! configured layout as it mounts a disk. It carries the OS volume's
//! directories, the default account database (`accountsd`'s and `keyd`'s,
//! as a services image seeds it) and the programs of the WA2 boot, built
//! for wasm32 (`tools/wasm/programs.py`): `init` and the services it starts
//! that the boot judges. The page's volume (stage WA3, `tools/wasm/browser.py`)
//! adds the compositor, `inputd`, the package manager, `mimed` and `logind`
//! ([`DISPLAY_PROGRAMS`]), since WA4c the core packages built for wasm32
//! (`tools/wasm/packages.py`) in `/system/packages` with their index, which
//! `pkgd` installs at boot as on a desktop image ([`core_packages::embed`]),
//! and since WA3b the login screen and LazyShell ([`SESSION_APPS`]).

use std::path::Path;

use crate::accounts_seed::{self, Seed};
use crate::core_packages;
use crate::os_image::{self, OsFiles, Sink};
use crate::os_layout;
use crate::usb_ramdisk::{self, Settings, Written};

/// The programs on the volume: each `<name>.wasm` of the programs' build
/// directory, at its place in `/system/bin`. Beside the services, the
/// tools their boot checks start: `init`'s launch-cap self-test needs
/// `messengerctl` installed, `confd` starts `confctl` once, and `init`'s
/// WASI self-test starts `stdcheck` and `threadcheck`.
pub const PROGRAMS: [(&str, &str); 10] = [
    ("init", fhs::bin::INIT),
    ("messengerd", fhs::bin::MESSENGERD),
    ("logd", fhs::bin::LOGD),
    ("confd", fhs::bin::CONFD),
    ("keyd", fhs::bin::KEYD),
    ("accountsd", fhs::bin::ACCOUNTSD),
    ("messengerctl", fhs::bin::MESSENGERCTL),
    ("confctl", fhs::bin::CONFCTL),
    // The first `std` program (WA4a): a WASI fixture `init` starts as
    // `user` (`tools/wasm/fixtures`, copied beside the others by
    // `programs.py`).
    ("stdcheck", fhs::bin::STDCHECK),
    // Threads in a `std` program (WA4b): `Mutex`, `Condvar`, `join`.
    ("threadcheck", fhs::bin::THREADCHECK),
];

/// What the page's volume adds (stage WA3): the compositor, and `inputd`,
/// which the compositor takes its pointer from. Since WA4c the apps are
/// packages: `pkgd` installs them (it needs `confd` and `mimed`, which
/// registers their file types). Since WA3b the session is a desktop's:
/// `logind` has `init` show the login screen and open LazyShell into the
/// session ([`SESSION_APPS`]), whose Start menu launches the apps.
pub const DISPLAY_PROGRAMS: [(&str, &str); 5] = [
    ("xuid", fhs::bin::XUID),
    ("inputd", fhs::bin::INPUTD),
    ("pkgd", fhs::bin::PKGD),
    ("mimed", fhs::bin::MIMED),
    ("logind", fhs::bin::LOGIND),
];

/// The page's session programs (stage WA3b): `xui-app` bins built for
/// WASI (`tools/wasm/apps.py`), at the paths `init`'s built-in rows name.
pub const SESSION_APPS: [(&str, &str); 2] = [
    ("xui-greeter", fhs::bin::GREETER),
    ("xui-shell", fhs::bin::LAZYSHELL),
];

/// Which programs a volume carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile<'a> {
    /// The WA2 boot's services ([`PROGRAMS`]).
    Services,
    /// Those, the page's display programs ([`DISPLAY_PROGRAMS`]), the
    /// core packages in `packages` (`core.lst` and its archives) and the
    /// session programs in `apps` ([`SESSION_APPS`]).
    Display { packages: &'a Path, apps: &'a Path },
}

/// Room left free on the OS volume: the journals, the configuration store
/// and the account database the services write at boot.
/// (What `pkgd` unpacks from the core packages is counted on top, by
/// `usb_ramdisk::installed_package_bytes`.)
const ROOT_FREE: u64 = 8 << 20;

/// Write the boot volume to `out` from the modules in `programs`.
pub fn write(out: &Path, programs: &Path, profile: Profile) -> Result<Written, String> {
    let mut files = OsFiles::default();
    let display: &[(&str, &str)] = match profile {
        Profile::Services => &[],
        Profile::Display { .. } => &DISPLAY_PROGRAMS,
    };
    add_modules(&mut files, programs, &PROGRAMS, PROGRAMS_HINT)?;
    add_modules(&mut files, programs, display, PROGRAMS_HINT)?;
    if let Profile::Display { packages, apps } = profile {
        add_modules(&mut files, apps, &SESSION_APPS, APPS_HINT)?;
        ui_probe(&mut files);
        let built = core_packages::built(packages);
        if built.is_empty() {
            return Err(format!(
                "{} lists no packages (run tools/wasm/programs.py --apps)",
                packages.display()
            ));
        }
        core_packages::embed(&mut files, &built.iter().collect::<Vec<_>>(), &[]);
    }
    let db = accounts_seed::database(Seed::Accounts);
    accounts_seed::place(&mut files, &db);
    let dirs = os_layout::dirs(&accounts_seed::homes(&db));
    let settings = Settings {
        uuid: os_image::new_uuid(),
        root_free: ROOT_FREE,
        image_id: None,
    };
    usb_ramdisk::write(out, &settings, &dirs, &files.files())
}

/// What builds the native programs, and the page's session programs.
const PROGRAMS_HINT: &str = "run tools/wasm/programs.py";
const APPS_HINT: &str = "run tools/wasm/programs.py --apps";

/// Put each `<name>.wasm` of `dir` at its path; `hint` says what builds a
/// missing one.
fn add_modules(
    files: &mut OsFiles,
    dir: &Path,
    modules: &[(&str, &str)],
    hint: &str,
) -> Result<(), String> {
    for &(name, path) in modules {
        let module = dir.join(format!("{name}.wasm"));
        if !module.is_file() {
            return Err(format!("{} is missing ({hint})", module.display()));
        }
        files.add_file(path, module);
    }
    Ok(())
}

/// The UI probe's marker (`LAZYOS_UI_PROBE=1`, as a PC image writes it,
/// `ui_probe_embed.rs`): the compositor and the shell then print where
/// windows, the start button and the menu rows are, which the browser
/// harness clicks by name (stage WA3b). `ui` joins the trace mask through
/// `trace_cfg` from the same variable.
fn ui_probe(files: &mut OsFiles) {
    if std::env::var_os("LAZYOS_UI_PROBE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        files.add_bytes(fhs::etc::UI_PROBE, b"1\n".to_vec());
    }
}
