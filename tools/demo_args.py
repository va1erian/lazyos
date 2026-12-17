"""The command line of `tools/run_demo.py`: its flags and what they imply."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "screenshot"))
from qemu_qmp import DEFAULT_MEMORY, smp_type  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lazyos_target  # noqa: E402  (tools/lazyos_target.py: the target table)
import mkdisk  # noqa: E402
import qemu_serial  # noqa: E402
import suites  # noqa: E402
from lazygui.assets import add_assets_option, build_assets  # noqa: E402
from lazygui.display import add_display_options, build_display  # noqa: E402
from lazygui.limits import WEBKIT_LIMITS, add_limit_option, big_app, build_limits, with_defaults  # noqa: E402
from lazygui.login import add_login_option, build_login  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent / "net"))
import qemu_net  # noqa: E402
from demo_qemu import add_device_options  # noqa: E402

# The desktop apps `--devices` opens at boot when no list is set: just
# Devices, since the desktop opens nothing at boot by default.
DEVICES_AUTOSTART = "devices"


def make_parser(description: str, default_image: Path) -> argparse.ArgumentParser:
    """Every `run_demo.py` flag; `description` is its module docstring."""
    parser = argparse.ArgumentParser(
        description=description, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--no-build", action="store_true", help="skip `cargo build`")
    suite_data = suites.load()
    parser.add_argument("--suite", choices=suites.suite_names(suite_data), metavar="NAME",
                        help="a named software suite (tools/suites.toml): turns on its flags, so "
                             "each one's prerequisite build runs and the OS volume is sized for "
                             f"it; explicit flags add on top. One of: {', '.join(suites.suite_names(suite_data))}")
    parser.add_argument("--with", dest="with_options", action="append", default=[],
                        choices=suites.option_names(suite_data), metavar="OPTION",
                        help="with --suite, add an option (repeatable): "
                             f"{', '.join(suites.option_names(suite_data))}")
    parser.add_argument("--dry-run", action="store_true",
                        help="print the flags, environment and build steps the other options "
                             "would run, then exit; builds nothing (implies --build-only)")
    parser.add_argument("--build-only", action="store_true",
                        help="build the image(s) and exit without booting QEMU")
    parser.add_argument("--release", action="store_true",
                        help="build the optimized release profile (slower in QEMU)")
    parser.add_argument("--headless", action="store_true", help="no display window")
    qemu_serial.add_arguments(parser)
    parser.add_argument("--image", default=str(default_image), help="disk image to boot")
    parser.add_argument("--qemu", help="path to the QEMU emulator (default: the target table's)")
    parser.add_argument("--arch", metavar="CPU", choices=lazyos_target.names(),
                        help="the CPU to build and boot for (LAZYOS_ARCH, a row of the target table "
                             f"build_support/target.rs: {', '.join(lazyos_target.names())}; default: "
                             "LAZYOS_ARCH, else x86_64). A row whose kernel has no backend yet is refused")
    parser.add_argument("--memory", default=DEFAULT_MEMORY, help="guest RAM (default: %(default)s)")
    parser.add_argument("--smp", type=smp_type, default=None, metavar="N",
                        help="guest vCPUs (QEMU -smp; default: 1, QEMU's own). A kernel built "
                             "with --smp-kernel runs tasks on all of them; any other brings the APs "
                             "up and leaves them idle (docs/smp-plan.md)")
    parser.add_argument("--smp-kernel", action="store_true",
                        help="build the SMP kernel (LAZYOS_SMP=1): the kernel entry lock, and "
                             "every CPU the firmware lists runs tasks (docs/smp-plan.md S8.3); "
                             "pair it with --smp N under QEMU")
    add_limit_option(parser)
    parser.add_argument("--big-app", action="store_true",
                        help="room for one browser-class program: 4G of RAM and "
                             "--limit quota_user_memory=3G fd_max=8192 task_max=1024, "
                             "except what --memory / --limit already choose")
    add_display_options(parser)
    add_assets_option(parser)
    parser.add_argument("--accel", default="auto",
                        choices=["auto", "none", "tcg", "whpx", "kvm"],
                        help="QEMU accelerator; auto uses whpx/kvm when available "
                             "(many times faster than TCG)")
    parser.add_argument("--disk", default="virtio", choices=["virtio", "ata", "ahci"],
                        help="boot disk bus: virtio-blk (DMA, fast), legacy IDE/ATA PIO, "
                             "or QEMU's AHCI (SATA) controller (docs/ahci-plan.md A3)")
    parser.add_argument("--home-disk", default=str(mkdisk.DEFAULT_HOME_PATH), metavar="PATH",
                        help="persistent ext2 home volume (label lazyhome, mounted at /home), "
                             "attached as a second virtio-blk device and created if missing "
                             "(default: %(default)s)")
    parser.add_argument("--no-home-disk", action="store_true",
                        help="do not attach a home volume (/home is then a directory on /)")
    parser.add_argument("--reset-home", action="store_true",
                        help="regenerate the home volume (asks first unless --yes)")
    parser.add_argument("--reset-os", action="store_true",
                        help="recreate the OS volume instead of updating it in place "
                             "(LAZYOS_RESET_OS=1): erases apps, settings, logs, not home.img")
    parser.add_argument("--data-disk", metavar="PATH", nargs="?", const=str(mkdisk.DEFAULT_PATH),
                        help="also attach a legacy ext2 data volume, created if missing "
                             f"(default path {mkdisk.DEFAULT_PATH}; mounted nowhere new)")
    parser.add_argument("--no-data-disk", action="store_true",
                        help="do not attach a data volume (the default; kept for older callers)")
    parser.add_argument("--reset-data", action="store_true",
                        help="regenerate the data volume with the seeded layout "
                             "(asks first unless --yes; attaches it if --data-disk is unset)")
    parser.add_argument("--yes", "-y", action="store_true",
                        help="answer yes to the --reset-home / --reset-data / --reset-os "
                             "confirmation")
    parser.add_argument("--desktop", action="store_true",
                        help="build the desktop profile (LAZYOS_DESKTOP=1; needs the xui apps "
                             "from `python tools/xui/build.py`)")
    parser.add_argument("--no-shell", action="store_true",
                        help="with --desktop, leave LazyShell (taskbar, start menu, desktop "
                             "icons) out of the image (LAZYOS_SHELL=0): the compositor then "
                             "shows background and windows only")
    add_login_option(parser)  # --autologin NAME (LAZYOS_AUTOLOGIN, issue #623)
    add_device_options(parser)  # --sound, --sound-card, --nic, --no-devd
    qemu_net.add_net_options(
        parser,
        "attach a virtio-net card on QEMU's user-mode network and build the network "
        "stack (LAZYOS_NETD=1: the `netdrv` driver, `netd` with DHCP, `ping`, `nslookup`, "
        "`nc` and `ftp` in the shell, and on the desktop the Network and Net Tools apps). "
        f"Host port {qemu_net.NETTOOLS_PORT} is forwarded to the guest's (Net Tools' web "
        "server); see docs/networking-host-access.md. The packet-capture-judged run is "
        "`python tools/net/run.py`")
    parser.add_argument("--lazyrad", action="store_true",
                        help="build the LazyRAD IDE and player and ship them as the core "
                             "package os.lazy.lazyrad (LAZYOS_LAZYRAD=1); with --desktop "
                             "pkgd installs it at boot and Settings -> Menu offers it")
    parser.add_argument("--lazyrad-samples", metavar="DIRS",
                        help="sample project directories to copy under "
                             "/system/share/lazyrad/ (LAZYRAD_SAMPLES; `;` on Windows, "
                             "`:` elsewhere), e.g. <lazyrad>/examples/hello; the "
                             "lazyrad_*.json sessions need them. Implies --lazyrad")
    parser.add_argument("--doom", action="store_true",
                        help="the desktop profile with the Doom package at "
                             "/system/share/samples/doom.lzp (LAZYOS_DOOM=1; builds it "
                             "with tools/doom/build.py, which fetches doomgeneric and "
                             "Freedoom): install it with `pkgctl install "
                             "/system/share/samples/doom.lzp` or by opening it in Files, "
                             "then start Doom from the menu")
    parser.add_argument("--quake", action="store_true",
                        help="the desktop profile with the Quake package at "
                             "/system/share/samples/quake.lzp (LAZYOS_QUAKE=1; builds it "
                             "with tools/quake/build.py, which fetches quake-srp and id's "
                             "shareware pak): install it with `pkgctl install "
                             "/system/share/samples/quake.lzp` or by opening it in Files, "
                             "then start Quake from the menu; docs/quake-port-plan.md")
    parser.add_argument("--srb2kart", action="store_true",
                        help="the desktop profile with SRB2Kart: the engine package at "
                             "/system/share/samples/srb2kart.lzp and its game data in "
                             "/system/share/srb2kart (LAZYOS_SRB2KART=1; builds them with "
                             "tools/srb2kart/build.py, which fetches Kart-Public v1.6 and "
                             "Kart Krew's ~220 MB data release; the OS volume defaults to 1G, "
                             "an existing smaller one needs --reset-os). Never publish the "
                             "image: docs/srb2kart-port-plan.md")
    parser.add_argument("--emusic", action="store_true",
                        help="the desktop profile with the emusic package at "
                             "/system/share/samples/emusic.lzp (LAZYOS_EMUSIC=1; builds it "
                             "with tools/emusic/build.py, which fetches emusic) and a sound "
                             "card: copy it to your home and install it with `pkgctl "
                             "install`, or open it in Files, then start emusic from the menu")
    parser.add_argument("--modplayer", action="store_true",
                        help="the desktop profile with LazyRAD, its MOD player sample at "
                             "/system/share/lazyrad/modplayer and the same app packaged at "
                             "/system/share/samples/modplayer.lzp (LAZYOS_LAZYRAD=1 "
                             "LAZYOS_MODPLAYER=1; builds it with tools/lazyrad/package.py) "
                             "and a sound card: copy it to your home and install it with "
                             "`pkgctl install`, or open it in Files, then start ModPlayer "
                             "from the menu")
    parser.add_argument("--usb-image", action="store_true",
                        help="also write target/lazyos-usb.img, the image for a real PC's "
                             "USB stick (LAZYOS_USB_IMAGE=1 LAZYOS_USB=1, a services session; docs/usb-stick.md); the run "
                             "still boots target/lazyos.img (tools/boot/run.py boots the stick)")
    parser.add_argument("--usb-stick", action="append", default=[], metavar="PATH",
                        help="plug a USB stick image into the guest's xHCI controller "
                             "(repeatable; created as an empty 64 MiB FAT32 stick, label LAZYFAT, "
                             "if missing). Builds with LAZYOS_USB=1 (usbd, a services session): "
                             "a FAT stick is mounted at /media/<label> once you are logged in "
                             "(docs/architecture/usb-storage.md). The devices are `usbstick<n>`, "
                             "so QEMU's monitor (Ctrl-A c) can `device_del usbstick0` and "
                             "`device_add usb-storage,bus=xhci.0,drive=ustk0,id=usbstick0`")
    parser.add_argument("--installer", action="store_true",
                        help="put lazyos-install on the USB stick (LAZYOS_INSTALLER=1; implies "
                             "--usb-image; builds it with tools/install/build.py): from Linux it "
                             "installs the stick beside Linux, behind GRUB "
                             "(docs/grub-install-plan.md)")
    parser.add_argument("--netboot", action="store_true",
                        help="also write target/netboot/, the stick's payload as loose files for "
                             "the netboot registry: kernel-x86_64, ramdisk, bootx64.efi, boot.json "
                             "and manifest.json with digests (LAZYOS_NETBOOT=1 LAZYOS_USB=1, a "
                             "services session; docs/netboot-plan.md N1, docs/usb-stick.md); "
                             "check it with tools/boot/preflight.py --netboot target/netboot. The "
                             "run still boots target/lazyos.img")
    parser.add_argument("--netboot-key", metavar="PATH",
                        help="with --netboot, sign manifest.json with the Ed25519 key in PATH "
                             "(LAZYOS_NETBOOT_KEY: key.sec, the 32-byte seed as 64 hex characters), "
                             "writing manifest.sig; without it the payload is unsigned and the "
                             "registry refuses it")
    parser.add_argument("--linuxapps", action="store_true",
                        help="embed real Linux programs in /system/bin "
                             "(LAZYOS_LINUXAPPS=1): dash, sqlite3, jq and rg, "
                             "built from pinned sources by tools/linuxapps/build.py")
    parser.add_argument("--lazyvm", action="store_true",
                        help="embed LazyVM's staging tree at /system/lazyvm (LAZYOS_LAZYVM=1): "
                             "the VM, its class library and tests, from target/lazyvm/stage or "
                             "LAZYOS_LAZYVM_STAGE; tests run with tools/lazyvm/run.py")
    parser.add_argument("--rustc", action="store_true",
                        help="embed the Rust toolchain (LAZYOS_RUSTC=1, docs/self-hosting-plan.md): "
                             "rustc, cargo and rustdoc in /system/bin, the standard library and "
                             "rust-lld under /system/lib, a cargo sample workspace, cross-compiled "
                             "by tools/selfhost/build.py in Docker; "
                             "about 1 GiB more OS volume and the big-app profile")
    parser.add_argument("--jsc", action="store_true",
                        help="embed JavaScriptCore's jsc (C-loop) and jsc-jit (JIT) shells and the C++/ICU check cxxproof in "
                             "/system/bin (LAZYOS_JSC=1), built by tools/jsc/build.py (Docker: "
                             "WebKit's JSCOnly port, docs/webkit-port-plan.md W1/W2); a static jsc "
                             "is tens of MB, so this implies the --big-app profile")
    parser.add_argument("--webkit-deps", action="store_true",
                        help="embed depsproof in /system/bin (LAZYOS_WEBKIT_DEPS=1): one C++ program "
                             "linking the WebKit dependency bundle (zlib to curl and Skia), built by "
                             "tools/webkit/deps.py in Docker (docs/webkit-port-plan.md W3); it is "
                             "tens of MB (big-app profile) and fetches an HTTPS page, so this "
                             "implies networking")
    parser.add_argument("--webkit-port", action="store_true",
                        help="embed the WebKit port's console proof in /system/bin "
                             "(LAZYOS_WEBKIT_PORT=1): WebProcess, NetworkProcess and the headless "
                             "UI process webkit-smoke, built by tools/webkit/port.py in Docker "
                             "(docs/webkit-port-plan.md W4); three static programs of tens of MB "
                             "(big-app profile) over the network stack, so this implies networking")
    parser.add_argument("--lazyweb", action="store_true",
                        help="LazyWeb, the web browser on WebKit, os.lazy.lazyweb "
                             "(LAZYOS_LAZYWEB=1; docs/lazyweb.md): the desktop, the network "
                             "stack, the big-app profile, a 1 GiB OS volume and webd (required: the "
                             "browser draws the pages webd renders, so it conflicts with --no-webd); "
                             "webd and its engine processes are built in Docker (tools/webkit/deps.py, "
                             "port.py, webd.py), the browser, a plain xui app, by tools/xui/build.py")
    parser.add_argument("--webd", action="store_true",
                        help="webd, the daemon that serves WebKit light views to other apps, os.lazy.webd "
                             "(LAZYOS_WEBD=1; docs/webd.md): the desktop, the big-app profile, a 1 GiB OS "
                             "volume, WebProcess and NetworkProcess in /system/bin and the resident "
                             "app's core package (opened with every session); built in Docker "
                             "(tools/webkit/deps.py, port.py, webd.py) and packaged by tools/xui/build.py. "
                             "No network stack: a light view has no network. Every --desktop image already "
                             "ships webd (Mail draws its pages with it): it is built when its "
                             "programs are missing, and the run goes on without it if that fails; this flag "
                             "makes a failure fatal and forces the big-app profile")
    parser.add_argument("--no-webd", action="store_true",
                        help="leave webd out of a desktop (LAZYOS_WEBD=0): Mail then says the web "
                             "engine is not running; no Docker build")
    parser.add_argument("--webd-demo", action="store_true",
                        help="webd plus its test clients os.lazy.webddemo, os.lazy.webdbrowse and the "
                             "attack probe os.lazy.webdattack (LAZYOS_WEBDDEMO=1), which tools/webd drives; "
                             "implies --webd")
    parser.add_argument("--tls", action="store_true",
                        help="networking plus the HTTPS clients (LAZYOS_TLS=1): `curl`, "
                             "`wget` and `fetch` in /system/bin, one rustls program that "
                             "verifies certificates against /etc/ssl/certs, built by "
                             "tools/nettls/build.py (docs/tls-plan.md)")
    parser.add_argument("--smb", action="store_true",
                        help="networking plus the SMB 2.1 client `smb` (LAZYOS_SMB=1): "
                             "`smb -U USER //SERVER/SHARE ls ; get FILE ! ; put -g N FILE` "
                             "(docs/smb-plan.md F2)")
    parser.add_argument("--dbgd", action="store_true",
                        help="networking plus `dbgd`, the remote inspection service "
                             "(LAZYOS_DBGD=1, docs/dbgd-plan.md): log, tasks, devices, USB and "
                             "Messenger state as JSON-RPC on guest port 9701, forwarded to host "
                             "9701 and guarded by the key in target/dbgd.key; read it with "
                             "`python tools/dbg/dbgctl.py`. LAZYOS_DBGD_KEY/_PORT/_PEER set the "
                             "key, port and the one peer address")
    parser.add_argument("--dbgd-control", action="store_true",
                        help="`--dbgd` plus its control tier (LAZYOS_DBGD_CONTROL=1, "
                             "docs/dbgd-plan.md v2): restart and hot-reload services remotely, "
                             "`python tools/dbg/dbgctl.py reload usbd`; remote code execution "
                             "by design, for development machines only")
    parser.add_argument("--dbgd-mmio", action="store_true",
                        help="`--dbgd` plus MMIO register reads (LAZYOS_DBGD_MMIO=1, "
                             "docs/dbgd-plan.md \"Hardware reads\"): `dbgctl.py mmio BDF BAR OFF LEN` "
                             "answers only inside allowlisted ranges of a device (the built-in table "
                             "or --dbgd-mmio-allow), read-only; a register read can wedge hardware, "
                             "so this is its own switch. PCI config reads need no switch")
    parser.add_argument("--dbgd-mmio-claimed", action="store_true",
                        help="`--dbgd-mmio` that may also read a device a driver has claimed "
                             "(LAZYOS_DBGD_MMIO_CLAIMED=1): the read can race the driver")
    parser.add_argument("--dbgd-mmio-allow", action="append", default=[], metavar="V:D:BAR:START-END",
                        help="one more readable range, hex (LAZYOS_DBGD_MMIO_ALLOW); repeatable; "
                             "implies --dbgd-mmio. Offsets are dword aligned, at most 64 MiB")
    parser.add_argument("--wifi", action="store_true",
                        help="networking plus Wi-Fi (LAZYOS_WIFI=1, docs/wifi-rtw88-plan.md): "
                             "`wifid`, the RTL8822CE driver devd starts as wlan0, and its "
                             "firmware at /system/share/firmware (fetched and hash-checked by "
                             "tools/firmware/fetch.py). QEMU has no such card, so it matters on a "
                             "real box: add --usb-image --dbgd-control --build-only for the stick")
    parser.add_argument("--wifi-sim", action="store_true",
                        help="the simulated Wi-Fi radio (LAZYOS_WIFI_SIM=1, needs the stack: "
                             "LAZYOS_NETD=1): `wifisim` serves wlan0 over a second virtio-net "
                             "card connected to fake access points (tools/wifi/fake_ap.py, started "
                             "here; docs/wifi-prerequisites-plan.md 3.6)")
    parser.add_argument("--wifi-probe", metavar="MODE",
                        help="with the simulator, start the hw.v1 test client `wifiprobe MODE` "
                             "(LAZYOS_WIFI_SIM_ARGS=probe=MODE): scan, open:SSID, "
                             "wpa2:SSID:PASSPHRASE; implies --wifi-sim")
    parser.add_argument("--journal", nargs="?", const="1", metavar="BLOCKS",
                        help="give the OS volume an ext2 journal (LAZYOS_JOURNAL): metadata "
                             "commits are logged and replayed after a crash, so an unclean "
                             "stop needs no repair (docs/architecture/journal.md). BLOCKS "
                             "sets the log size; default 4096 blocks (16 MiB). An existing "
                             "image gets one on the next in-place update")
    parser.add_argument("--lazysky", action="store_true",
                        help="the desktop profile with the LazySky Bluesky client "
                             "(LAZYOS_LAZYSKY=1, a core package) and networking "
                             "(docs/lazysky.md)")
    parser.add_argument("--mail", action="store_true",
                        help="the desktop with HTTPS and Mail, esMail's IMAP/SMTP client "
                             "(LAZYOS_MAIL=1, docs/mail.md)")
    parser.add_argument("--pictures", action="store_true",
                        help="the desktop with the Picture Viewer, a LazyRAD app that opens "
                             "PNG, JPEG, BMP and GIF pictures (LAZYOS_PICTURES=1, a core "
                             "package; builds the LazyRAD player with tools/lazyrad/build.py; "
                             "docs/lazyrad-pictures.md)")
    parser.add_argument("--traydemo", action="store_true",
                        help="the desktop with the tray sample app os.lazy.traydemo "
                             "(LAZYOS_TRAYDEMO=1, docs/tray-plan.md)")
    parser.add_argument("--devtools", action="store_true",
                        help="the desktop with the developer tools, today the Messenger Playground "
                             "(LAZYOS_DEVTOOLS=1, core packages that run under the label "
                             "tool:<name>; builds the `rhai` command they run scripts with; "
                             "docs/devtool-packages-plan.md)")
    parser.add_argument("--games", action="store_true",
                        help="the desktop with the built-in games, LazyGolf and the NES Player "
                             "(LAZYOS_GAMES=1, core packages)")
    parser.add_argument("--devices", action="store_true",
                        help="the desktop profile with the Devices app open at boot "
                             "(devices, owners, rights and the driver class rules): "
                             "builds the xui apps, then LAZYOS_DESKTOP=1 and adds "
                             "`devices` to LAZYOS_XUI_AUTOSTART (unset: "
                             f"{DEVICES_AUTOSTART}; set LAZYOS_XUI_AUTOSTART=term,devices "
                             "to open the Terminal too)")
    parser.add_argument("--timer", choices=["pit", "lapic"],
                        help="tick source test switch (LAZYOS_TIMER): `lapic` uses the "
                             "local APIC timer even where the PIT ticks, the path a PC "
                             "with a clock-gated PIT takes (docs/real-pc-boot-plan.md H2)")
    parser.add_argument("--no-rhai", action="store_true",
                        help="do not (re)build the `rhai` command before the image "
                             "(tools/rhai/build.py; incremental, so cheap when unchanged)")
    parser.add_argument("--no-busybox", action="store_true",
                        help="build even when no BusyBox is available (the image then has no "
                             "console shell and the desktop Terminal cannot start; by default "
                             "a missing BusyBox fails the build)")
    parser.add_argument("qemu_args", nargs=argparse.REMAINDER,
                        help="extra QEMU args (after `--`)")
    return parser


def parse_args(parser: argparse.ArgumentParser, argv: list[str]):
    """Parse `argv`, apply the flags' implications and check their conflicts.

    Returns `(args, net_qemu, forwards, limits)`.
    """
    args = parser.parse_args(argv)
    named = args.arch is not None or "LAZYOS_ARCH" in os.environ
    try:
        args.arch = lazyos_target.buildable(args.arch or lazyos_target.selected_name()).name
    except lazyos_target.TargetError as error:
        parser.error(str(error))
    # Every build step and tool this run starts reads the table row from here.
    # The default row is left unset, as a plain `cargo build` and the launcher
    # leave it: cargo reruns the image build when the variable's value changes.
    if named:
        os.environ["LAZYOS_ARCH"] = args.arch
    if args.with_options and not args.suite:
        parser.error("--with needs --suite")
    if args.devtools and args.no_rhai:
        parser.error("--devtools needs the `rhai` command its tools run scripts with: drop --no-rhai")
    if args.suite:
        suites.apply(args, suites.resolve(args.suite, args.with_options))
    if args.no_webd and (args.webd or args.webd_demo):
        parser.error("--no-webd conflicts with --webd and --webd-demo")
    if args.no_webd and args.lazyweb:
        parser.error("--no-webd conflicts with --lazyweb: the browser draws the pages webd renders")
    args.webd = args.webd or args.webd_demo
    if args.lazyweb or args.webd:
        args.limit = with_defaults(args.limit, WEBKIT_LIMITS)
    if (args.big_app or args.jsc or args.rustc or args.webkit_deps or args.webkit_port
            or args.lazyweb or args.webd):
        args.memory, args.limit = big_app(args.memory, DEFAULT_MEMORY, args.limit)
    # Samples are only embedded with the runtime that plays them, and the MOD
    # player is a LazyRAD app that wants speakers.
    args.lazyrad = args.lazyrad or bool(args.lazyrad_samples) or args.modplayer
    if (args.modplayer or args.emusic or args.usb_audio) and not args.sound:
        args.sound = "auto"
    # The Devices app and LazyRAD are desktop apps (LazyRAD is the core package
    # `os.lazy.lazyrad`, which only the desktop profile installs; the MOD player
    # brings LazyRAD): `--devices`, `--lazyrad` and `--modplayer` imply `--desktop`,
    # as do the desktop-only apps (Doom, LazyWeb, Mail, the Picture Viewer, the
    # tray demo, the games) and the
    # first-boot setup, which is the desktop login screen's (`--setup`).
    args.desktop = (args.desktop or args.devices or args.doom or args.quake or args.srb2kart or args.emusic
                    or args.lazyrad
                    or args.lazyweb or args.webd or args.lazysky or args.mail
                    or args.pictures
                    or args.traydemo or args.games or args.devtools or args.setup)
    # Mail draws its pages with webd, which every desktop ships: asked for by no flag, built when
    # missing, and left out only by `--no-webd` (the run goes on without it when its build fails). LazyWeb
    # requires it and builds it itself (`build_lazyweb`), so for it the build is not implicit.
    args.webd_implicit = args.desktop and not args.webd and not args.no_webd and not args.lazyweb
    # A browser wants HTTPS (curl too), Mail speaks TLS, and HTTPS needs a network. LazyWeb brings
    # `curl` for its ad blocker's list updates (a child under its own label, issue #845).
    args.tls = args.tls or args.mail or args.lazyweb
    args.dbgd_mmio = args.dbgd_mmio or args.dbgd_mmio_claimed or bool(args.dbgd_mmio_allow)
    args.dbgd = args.dbgd or args.dbgd_control or args.dbgd_mmio
    # A Bluesky client needs a network, not the HTTPS tools: the CA bundle is
    # in every image.
    args.net = (args.net or args.tls or args.smb or args.dbgd or args.lazysky or args.wifi
                or args.webkit_deps or args.webkit_port or args.lazyweb)
    args.wifi_sim = args.wifi_sim or bool(args.wifi_probe)
    # The installer travels on the stick.
    args.usb_image = args.usb_image or args.installer
    if args.netboot_key:
        if not args.netboot:
            parser.error("--netboot-key needs --netboot")
        if not Path(args.netboot_key).is_file():
            parser.error(f"--netboot-key: {args.netboot_key} is not a file")
        # The build runs in the repository root, not where this was typed.
        args.netboot_key = str(Path(args.netboot_key).resolve())
    if args.dbgd and not args.net_forward:
        # The default forwards plus dbgd's port, so `dbgctl` works at once.
        args.net_forward = list(qemu_net.DEFAULT_FORWARDS) + ["9701:9701"]
    if args.no_data_disk and (args.reset_data or args.data_disk):
        parser.error("--no-data-disk conflicts with --data-disk / --reset-data")
    if args.no_home_disk and args.reset_home:
        parser.error("--reset-home conflicts with --no-home-disk")
    if args.build_only and args.no_build:
        parser.error("--build-only conflicts with --no-build")
    if args.reset_os and args.no_build:
        parser.error("--reset-os needs a build: it sets LAZYOS_RESET_OS=1 for `cargo build`")
    try:
        net_qemu, forwards = qemu_net.args_from_options(args)
        limits = build_limits(args.limit, args.no_build)
        limits.update(build_display(args))
        limits.update(build_assets(args))
        limits.update(build_login(args))
    except ValueError as error:
        parser.error(str(error))
    return args, net_qemu, forwards, limits
