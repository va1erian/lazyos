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
//! adds the compositor, its demo client, `inputd` and an xui app
//! ([`DISPLAY_PROGRAMS`]).

use std::path::Path;

use crate::accounts_seed::{self, Seed};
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

/// What the page's volume adds (stage WA3): the compositor and the demo
/// client the kernel starts on an `LAZYOS_XUID=1` image, and `inputd`,
/// which the compositor takes its pointer from. Since WA4b2 also the first
/// xui app, a WASI program `init` starts as `user` (`tools/wasm/apps.py`).
pub const DISPLAY_PROGRAMS: [(&str, &str); 4] = [
    ("xuid", fhs::bin::XUID),
    ("xdemo", fhs::bin::XDEMO),
    ("inputd", fhs::bin::INPUTD),
    ("xapp", fhs::bin::XAPP),
];

/// Which programs a volume carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// The WA2 boot's services ([`PROGRAMS`]).
    Services,
    /// Those and the page's display programs ([`DISPLAY_PROGRAMS`]).
    Display,
}

/// Room left free on the OS volume: the journals, the configuration store
/// and the account database the services write at boot.
const ROOT_FREE: u64 = 8 << 20;

/// Write the boot volume to `out` from the modules in `programs`.
pub fn write(out: &Path, programs: &Path, profile: Profile) -> Result<Written, String> {
    let mut files = OsFiles::default();
    let display: &[(&str, &str)] = match profile {
        Profile::Services => &[],
        Profile::Display => &DISPLAY_PROGRAMS,
    };
    for &(name, path) in PROGRAMS.iter().chain(display) {
        let module = programs.join(format!("{name}.wasm"));
        if !module.is_file() {
            // The page's app is built only on request (`--apps`).
            let flag = if name == "xapp" { " --apps" } else { "" };
            return Err(format!(
                "{} is missing (run tools/wasm/programs.py{flag})",
                module.display()
            ));
        }
        files.add_file(path, module);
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
