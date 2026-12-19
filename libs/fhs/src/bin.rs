//! Every program the image build places, by its full path in
//! [`SYSTEM_BIN`](crate::SYSTEM_BIN) (docs/filesystem-plan.md F3).
//!
//! Names are lowercase and looked up byte for byte: the OS volume is
//! case-sensitive ext2, so `/system/bin/TOP` is a different (missing) file.
//! Spawners (`init`'s manifest, the kernel's boot spawns and its `execve` of
//! native programs) use these constants; the task name of a spawned program is
//! the basename (`/system/bin/keyd` runs as `keyd`).

/// Declares one `pub const` per program, `"/system/bin/<file>"`, and [`ALL`].
/// The prefix is spelled here because `concat!` takes only literals; the
/// crate's tests check it equals [`SYSTEM_BIN`](crate::SYSTEM_BIN).
macro_rules! programs {
    ($($(#[$doc:meta])* $name:ident = $file:literal;)*) => {
        $(
            $(#[$doc])*
            pub const $name: &str = concat!("/system/bin/", $file);
        )*
        /// Every program path above, for checks that walk the table.
        pub const ALL: &[&str] = &[$($name),*];
    };
}

programs! {
    /// The services-profile boot program, the supervisor. Written by the image build.
    INIT = "init";
    /// The ABI bench's injected Linux fixture (`LAZYOS_INIT`), which owns the
    /// boot when present. Only bench images carry it. Written by the image build.
    ABI_INIT = "abi-init";
    /// `messengerd`, the Messenger registry daemon.
    MESSENGERD = "messengerd";
    /// `keyd`, the key service.
    KEYD = "keyd";
    /// `confd`, the configuration registry.
    CONFD = "confd";
    /// `timed`, the time service.
    TIMED = "timed";
    /// `inputd`, the input service.
    INPUTD = "inputd";
    /// `accountsd`, the accounts service.
    ACCOUNTSD = "accountsd";
    /// `elevd`, the elevation service: privileged operations an admin
    /// approved on the trusted prompt (docs/accounts-plan.md U2).
    ELEVD = "elevd";
    /// `logind`, the login service.
    LOGIND = "logind";
    /// `logd`, the log service.
    LOGD = "logd";
    /// `stdcheck`, the WebAssembly boot's first `std` program: a WASI
    /// fixture `init` starts as `user` (stage WA4a, `tools/wasm/fixtures`).
    /// Only the wasm32 boot volume carries it.
    STDCHECK = "stdcheck";
    /// `threadcheck`, the WebAssembly boot's `std` threads check: a WASI
    /// fixture `init` starts as `user` after `stdcheck` (stage WA4b,
    /// `tools/wasm/fixtures`). Only the wasm32 boot volume carries it.
    THREADCHECK = "threadcheck";
    /// `healthd`, the health monitor.
    HEALTHD = "healthd";
    /// `clipboardd`, the clipboard service.
    CLIPBOARDD = "clipboardd";
    /// `mimed`, the MIME database service.
    MIMED = "mimed";
    /// `pkgd`, the package manager.
    PKGD = "pkgd";
    /// The crash-test service (evidence images only).
    FLAKY = "flaky";
    /// `sndd`, the sound card driver (virtio-sound, Intel HDA).
    SNDD = "sndd";
    /// `devd`, the device manager (issue #497).
    DEVD = "devd";
    /// `audiod`, the system mixer (docs/audio-plan.md).
    AUDIOD = "audiod";
    /// `netdrv`, the NIC driver (virtio-net, Intel 8254x).
    NETDRV = "netdrv";
    /// `wifid`, the RTL8822CE Wi-Fi driver (`LAZYOS_WIFI=1` images,
    /// docs/wifi-rtw88-plan.md).
    WIFID = "wifid";
    /// `gpud`, the Intel GPU service (`LAZYOS_INTELGFX=1` images,
    /// docs/kabylake-gpu-plan.md).
    GPUD = "gpud";
    /// `netd`, the network stack service.
    NETD = "netd";
    /// `sysmond`, the system monitor service.
    SYSMOND = "sysmond";
    /// `printd`, the print spooler (an xui-app program, docs/printing-plan.md P6).
    PRINTD = "printd";
    /// `usbd`, the USB HID driver (`LAZYOS_USB=1` images).
    USBD = "usbd";
    /// `xuid`, the display compositor.
    XUID = "xuid";
    /// The `xuid` demo client.
    XDEMO = "xdemo";
    /// The single xui app image (`LAZYOS_XUI_APP`).
    XAPP = "xapp";
    /// The drag and drop demo.
    DRAGDEMO = "dragdemo";
    /// The shell-protocol evidence client.
    SHELLPROBE = "shellprobe";
    /// The hello demo window.
    HELLO = "hello";
    /// The Devices xui app (issue #481).
    DEVICES = "devices";
    /// The Package Installer xui app.
    INSTALLER = "installer";
    /// LazyShell, the desktop shell xui app (issue #157).
    LAZYSHELL = "lazyshell";
    /// The graphical login screen xui app (issue #623), run as `_greeter`.
    GREETER = "greeter";
    /// The image viewer (not shipped yet).
    VIEWER = "viewer";
    /// The program runner (not shipped yet).
    RUNNER = "runner";
    /// `top`, the text system monitor.
    TOP = "top";
    /// `messengerctl`, the fabric console (the shell also knows it as `msgctl`).
    MESSENGERCTL = "messengerctl";
    /// `confctl`, the configuration command line.
    CONFCTL = "confctl";
    /// The fault-injection probe.
    FAULTPROBE = "faultprobe";
    /// `beep`, the audio client.
    BEEP = "beep";
    /// `modplay`, the tracker-module player.
    MODPLAY = "modplay";
    /// `mixer`, the mixer's volume control command.
    MIXER = "mixer";
    /// `pkgctl`, the package manager command line.
    PKGCTL = "pkgctl";
    /// `nicctl`, the NIC control tool.
    NICCTL = "nicctl";
    /// `netctl`, the network stack tool.
    NETCTL = "netctl";
    /// `devctl`, the device inventory and class-rule viewer.
    DEVCTL = "devctl";
    /// `timectl`, the time service client.
    TIMECTL = "timectl";
    /// `powerctl`, the orderly shutdown/reboot command (docs/shutdown.md): the
    /// shell's `shutdown`, `poweroff`, `halt` and `reboot` run it.
    POWERCTL = "powerctl";
    /// `ping`.
    PING = "ping";
    /// `memfuse`, the in-memory user-space filesystem (docs/smb-plan.md F1).
    MEMFUSE = "memfuse";
    /// `nc`.
    NC = "nc";
    /// `nslookup`.
    NSLOOKUP = "nslookup";
    /// `ftp`, the FTP client.
    FTP = "ftp";
    /// `ftpfuse`, an FTP server mounted under `/mnt` (docs/smb-plan.md).
    FTPFUSE = "ftpfuse";
    /// `fatfuse`, a FAT volume of a USB stick mounted under `/media`
    /// (docs/usb-hotplug-plan.md).
    FATFUSE = "fatfuse";
    /// `eject`, flush and unmount a removable volume so its stick can be
    /// pulled (docs/usb-hotplug-plan.md D).
    EJECT = "eject";
    /// `smb`, the SMB 2.1 client (`LAZYOS_SMB=1`, docs/smb-plan.md F2).
    SMB = "smb";
    /// `smbfuse`, an SMB share mounted under `/mnt` (docs/smb-plan.md F3).
    SMBFUSE = "smbfuse";
    /// `mountd`, the mount service: starts `ftpfuse` and `smbfuse` for
    /// apps, and `fatfuse` for the volumes of USB sticks.
    MOUNTD = "mountd";
    /// `dbgd`, the remote inspection service (`LAZYOS_DBGD=1`,
    /// docs/dbgd-plan.md).
    DBGD = "dbgd";
    /// `wlanmd`, the Wi-Fi station manager (`LAZYOS_WIFI=1`,
    /// docs/architecture/wifi.md).
    WLANMD = "wlanmd";
    /// `wifictl`, the Wi-Fi command line (`LAZYOS_WIFI=1`).
    WIFICTL = "wifictl";
    /// `wifisim`, the simulated Wi-Fi radio (`LAZYOS_WIFI_SIM=1`,
    /// docs/wifi-prerequisites-plan.md section 3.6).
    WIFISIM = "wifisim";
    /// `wifiprobe`, the test client `wifisim` runs to drive
    /// `os.lazy.net.wifi.hw.v1` when no station manager is present.
    WIFIPROBE = "wifiprobe";
    /// `fetch`, the HTTP/HTTPS client (`LAZYOS_TLS=1`, Linux ABI;
    /// docs/tls-plan.md §7).
    FETCH = "fetch";
    /// `curl`, the same binary as [`FETCH`] with curl's option names.
    CURL = "curl";
    /// `wget`, the same binary as [`FETCH`] with wget's option names. It
    /// replaces BusyBox's `wget` applet, which does not verify certificates.
    WGET = "wget";
    /// The `std::net` Linux fixture `netd demo=1` runs (stage N5), when the
    /// harness built one.
    NETFIX = "netfix";
    /// `netbulk`, bulk TCP throughput over the native socket service
    /// (docs/performance-plan.md P4).
    NETBULK = "netbulk";
    /// The same over the Linux `AF_INET` shim: the fixture
    /// `tools/abi/fixtures/src/netbulk.rs`, when the harness built one.
    NETBULK_LINUX = "netbulk-linux";
    /// `msgbench`, the cross-process Messenger round-trip and throughput
    /// benchmark (docs/performance-plan.md P6).
    MSGBENCH = "msgbench";
    /// The clipboard copy demo.
    CLIPCP = "clipcp";
    /// The clipboard paste demo.
    CLIPPASTE = "clippaste";
    /// The async Messenger and `wait` op demo (issues #91, #309).
    ASYNC_ECHO = "async-echo";
    /// `rhai`, the scripting command (Linux ABI).
    RHAI = "rhai";
    /// `dash`, the Debian Almquist shell (`LAZYOS_LINUXAPPS=1`, Linux ABI).
    DASH = "dash";
    /// `sqlite3`, the SQLite shell (`LAZYOS_LINUXAPPS=1`, Linux ABI).
    SQLITE3 = "sqlite3";
    /// `jq`, the JSON processor (`LAZYOS_LINUXAPPS=1`, Linux ABI).
    JQ = "jq";
    /// `rg`, ripgrep (`LAZYOS_LINUXAPPS=1`, Linux ABI).
    RG = "rg";
    /// `jsc`, JavaScriptCore's shell (`LAZYOS_JSC=1`, Linux ABI, docs/webkit-port-plan.md W2).
    JSC = "jsc";
    /// `jsc-jit`, the same shell built with the JIT (`LAZYOS_JSC=1`, `tools/jsc/build.py --jit`).
    JSC_JIT = "jsc-jit";
    /// `cxxproof`, the C++/ICU toolchain check (`LAZYOS_JSC=1`, W1).
    CXXPROOF = "cxxproof";
    /// `depsproof`, the WebKit dependency bundle check (`LAZYOS_WEBKIT_DEPS=1`, W3).
    DEPSPROOF = "depsproof";
    /// `dynlink`, the dynamic-linking check program (`LAZYOS_DYNLINK=1`, Linux ABI, issue #535).
    DYNLINK = "dynlink";
    /// `dynpie`, the same program as a PIE (`LAZYOS_DYNLINK=1`).
    DYNPIE = "dynpie";
    /// `webprocess`, WebKit's page process (`LAZYOS_WEBD=1` or `LAZYOS_WEBKIT_PORT=1`, Linux ABI, W4; the build
    /// calls it `WebProcess`, the image keeps program names lowercase).
    WEBPROCESS = "webprocess";
    /// `networkprocess`, WebKit's network process (`LAZYOS_WEBD=1` or `LAZYOS_WEBKIT_PORT=1`, W4).
    NETWORKPROCESS = "networkprocess";
    /// `webkit-smoke`, the headless WebKit UI process of the W4 check (`LAZYOS_WEBKIT_PORT=1`).
    WEBKIT_SMOKE = "webkit-smoke";
    /// `rustc`, the Rust compiler (`LAZYOS_RUSTC=1`, Linux ABI, docs/self-hosting-plan.md). Its
    /// sysroot is [`SYSTEM`](crate::SYSTEM): the driver library and `rustlib` are in `/system/lib`.
    RUSTC = "rustc";
    /// `cargo`, Rust's build tool (`LAZYOS_RUSTC=1`, Linux ABI, docs/self-hosting-plan.md SH1).
    CARGO = "cargo";
    /// `rustdoc`, which `cargo test` runs for doctests (`LAZYOS_RUSTC=1`, Linux ABI).
    RUSTDOC = "rustdoc";
    /// BusyBox, the console shell and applets (Linux ABI). The kernel resolves
    /// applet names onto it (`process/linux/path.rs`).
    BUSYBOX = "busybox";
}

/// The basename of a program path (`/system/bin/keyd` -> `keyd`), which is
/// also the task name it runs under.
pub const fn name(path: &str) -> &str {
    let bytes = path.as_bytes();
    let mut start = bytes.len();
    while start > 0 && bytes[start - 1] != b'/' {
        start -= 1;
    }
    let (_, tail) = bytes.split_at(start);
    match core::str::from_utf8(tail) {
        Ok(name) => name,
        Err(_) => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SYSTEM_BIN;

    #[test]
    fn every_program_lies_directly_under_system_bin() {
        for path in ALL {
            let rest = path
                .strip_prefix(SYSTEM_BIN)
                .and_then(|rest| rest.strip_prefix('/'))
                .unwrap_or_else(|| panic!("{path} is not under {SYSTEM_BIN}"));
            assert!(!rest.is_empty() && !rest.contains('/'), "{path}");
            assert_eq!(rest, name(path));
            assert!(
                rest.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "{path} is not a lowercase name"
            );
        }
    }

    #[test]
    fn program_paths_are_unique() {
        for (index, path) in ALL.iter().enumerate() {
            assert!(!ALL[index + 1..].contains(path), "{path} is listed twice");
        }
    }

    #[test]
    fn the_real_init_owns_init() {
        assert_eq!(INIT, "/system/bin/init");
        assert_ne!(ABI_INIT, INIT);
    }

    #[test]
    fn name_is_the_basename() {
        assert_eq!(name(KEYD), "keyd");
        assert_eq!(name("plain"), "plain");
        assert_eq!(name("/a/"), "");
    }
}
