"""The Tk variables behind every launcher control, and their defaults.

Split out of `ui.py` (file-size budget): one table, so a new control is a new
row here plus its widget there.
"""

from __future__ import annotations

import os
import shutil
import tkinter as tk

import lazyos_target  # tools/lazyos_target.py (tools/ is this package's parent)

from .catalog import (DATA_IMAGE, DEFAULT_MEMORY, HOME_IMAGE, MODES, SCRIPTS, SIMPLE_BUILDS,
                      SIMPLE_GROUPS, SIMPLE_INTERFACES, SOFTWARE_CUSTOM)


def make_vars() -> dict:
    """Create every Tk variable backing the controls, with sensible defaults."""
    s = tk.StringVar
    b = tk.BooleanVar
    return {
        "mode": s(value=MODES[0][0]),
        "profile": s(value="dev"),
        "accel": s(value="auto"),
        "disk": s(value="virtio"),
        "home_path": s(value=HOME_IMAGE),
        "data_path": s(value=DATA_IMAGE),
        "memory": s(value=DEFAULT_MEMORY),
        # Guest vCPUs (run_demo --smp, QEMU -smp); empty = QEMU's default of 1.
        # Only an SMP kernel runs tasks on them (docs/smp-plan.md S8.3).
        "smp": s(value=""),
        # LAZYOS_SMP=1 (run_demo --smp-kernel): every CPU runs tasks (S8.3).
        "smp_kernel": b(value=False),
        # LAZYOS_ARCH (run_demo --arch): a target table row; empty = the default.
        "arch": s(value=""),
        "limits": s(value=""),
        "display_mode": s(value=""),
        "display_max": s(value=""),
        "display_scale": s(value=""),  # LAZYOS_DISPLAY_SCALE: "", auto, 1 or 2
        # run_demo --sample-port: a QMP socket for tools/lazyweb/sample.py (#861).
        "sample_port": s(value=""),
        "assets": s(value=""),
        # LAZYOS_AUTOLOGIN (run_demo --autologin): an account, or empty for
        # the image's default (the login screen on the desktop).
        "autologin": s(value=""),
        # LAZYOS_SETUP (run_demo --setup): no account, the owner is created at
        # the login screen (docs/accounts-plan.md U1).
        "setup": b(value=False),
        "times": s(value="10,14,18"),
        "timeout": s(value="180"),
        "abi_time": s(value="8"),
        "abi_only": s(value=""),
        "extra": s(value=""),
        "out": s(value="shots"),
        "qemu": s(value=find_qemu()),
        "busybox": s(value=""),
        "skip_build": b(value=False),
        "headless": b(value=False),
        "tablet": b(value=False),
        "sound": b(value=True),
        # The driver choices (issue #497, `drivers`): QEMU's sound card and
        # NIC model, and the device manager.
        "sound_card": s(value="virtio"),
        "nic": s(value="virtio"),
        "devd": b(value=True),
        # Interrupt routing (issue #616): the controller and MSI.
        "irqchip": s(value="ioapic"),
        "msi": b(value=True),
        # The Intel GPU service gpud (LAZYOS_INTELGFX, run_demo --intelgfx):
        # read-only adoption of the firmware's display state; off.
        "intelgfx": b(value=False),
        # USB audio (LAZYOS_USB_AUDIO, run_demo --usb-audio, docs/usb-audio-plan.md).
        "usb_audio": b(value=False),
        "abi_build": b(value=False),
        "home_disk": b(value=True),
        "data_disk": b(value=False),
        "usb_sticks": s(value=""),
        "reset_os": b(value=False),
        "desktop": b(value=False),
        "services": b(value=False),
        "xuid": b(value=False),
        "shellprobe": b(value=False),
        "msgctl": b(value=False),
        "msgrd": b(value=False),
        "xui_client": b(value=False),
        "xui_app": s(value="(none)"),
        "xui_autostart": s(value=""),
        "lazyrad": b(value=False),
        "usb_image": b(value=False),
        "installer": b(value=False),
        # The netboot payload target/netboot (LAZYOS_NETBOOT) and its signing key file.
        "netboot": b(value=False),
        "netboot_key": s(value=""),
        # LazyShell on the desktop profile (issue #157); unchecked = LAZYOS_SHELL=0.
        "shell": b(value=True),
        "lazyrad_samples": s(value=""),
        "simple_shell": b(value=True),
        "devices": b(value=False),
        "simple_devices": b(value=False),
        "doom": b(value=False),
        "quake": b(value=False),
        "srb2kart": b(value=False),
        "emusic": b(value=False),
        "modplayer": b(value=False),
        # Networking (LAZYOS_NETD + a QEMU user-mode card, run_demo --net).
        "net": b(value=False),
        "net_forwards": s(value=""),
        "net_restrict": b(value=False),
        "nics": s(value="1"),
        "linuxapps": b(value=False),
        # JavaScriptCore's jsc (LAZYOS_JSC, run_demo --jsc; built in Docker).
        "jsc": b(value=False),
        # LazyVM's stage (LAZYOS_LAZYVM, run_demo --lazyvm; staged by LazyVM's tools).
        "lazyvm": b(value=False),
        # The Rust compiler (LAZYOS_RUSTC, run_demo --rustc; cross-compiled in Docker).
        "rustc": b(value=False),
        # The WebKit dependency bundle's proof (LAZYOS_WEBKIT_DEPS, run_demo --webkit-deps).
        "webkit_deps": b(value=False),
        # The WebKit port's console proof: WebProcess, NetworkProcess, webkit-smoke
        # (LAZYOS_WEBKIT_PORT, run_demo --webkit-port).
        "webkit_port": b(value=False),
        # LazyWeb, the web browser on WebKit, os.lazy.lazyweb (LAZYOS_LAZYWEB,
        # run_demo --lazyweb; implies the desktop, the stack, webd and the big-app profile).
        "lazyweb": b(value=False),
        # webd, the daemon that serves WebKit light views, os.lazy.webd (LAZYOS_WEBD,
        # run_demo --webd; implies the desktop and the big-app profile, not the stack).
        "webd": b(value=False),
        # The demo client of webd (LAZYOS_WEBDDEMO, run_demo --webd-demo) and the opt-out (LAZYOS_WEBD=0,
        # run_demo --no-webd): every desktop ships webd.
        "webd_demo": b(value=False),
        "no_webd": b(value=False),
        # The HTTPS clients (LAZYOS_TLS, run_demo --tls; implies networking).
        "tls": b(value=False),
        # The SMB 2.1 client `smb` (LAZYOS_SMB, run_demo --smb; implies networking).
        "smb": b(value=False),
        # The simulated Wi-Fi radio against fake access points (LAZYOS_WIFI_SIM,
        # run_demo --wifi-sim; implies the stack).
        "wifi_sim": b(value=False),
        # The remote inspection service `dbgd` (LAZYOS_DBGD, run_demo --dbgd;
        # implies networking). Always built in by catalog/netplan; ticked here to match.
        "dbgd": b(value=True),
        # Its control tier: restart and hot reload (LAZYOS_DBGD_CONTROL,
        # run_demo --dbgd-control; implies dbgd).
        "dbgd_control": b(value=True),
        # Its register reads of allowlisted ranges (LAZYOS_DBGD_MMIO, run_demo
        # --dbgd-mmio): off unless ticked; PCI config reads need no switch.
        "dbgd_mmio": b(value=False),
        # ...also of devices a driver has claimed (LAZYOS_DBGD_MMIO_CLAIMED),
        # and extra readable ranges (LAZYOS_DBGD_MMIO_ALLOW): Advanced.
        "dbgd_mmio_claimed": b(value=False),
        "dbgd_mmio_allow": s(value=""),
        # Wi-Fi: wifid and its firmware (LAZYOS_WIFI, run_demo --wifi; implies
        # networking).
        "wifi": b(value=False),
        # An ext2 journal on the OS volume (LAZYOS_JOURNAL, run_demo --journal).
        "journal": b(value=False),
        # The LazySky Bluesky client (LAZYOS_LAZYSKY, run_demo --lazysky;
        # implies the desktop and networking).
        "lazysky": b(value=False),
        # The Mail app (LAZYOS_MAIL, run_demo --mail; implies HTTPS).
        "mail": b(value=False),
        # The tray sample app (LAZYOS_TRAYDEMO, run_demo --traydemo; desktop only).
        "traydemo": b(value=False),
        # LazyGolf and the NES Player (LAZYOS_GAMES, run_demo --games; desktop only).
        "games": b(value=False),
        # The developer tools, today the Messenger Playground (LAZYOS_DEVTOOLS, run_demo --devtools;
        # desktop only; builds rhai).
        "devtools": b(value=False),
        # The Picture Viewer (LAZYOS_PICTURES, run_demo --pictures; desktop only).
        "pictures": b(value=False),
        "simple_usb_image": b(value=False),
        "simple_usb_audio": b(value=False),
        "simple_autologin": b(value=False),
        "simple_setup": b(value=False),
        "simple_hidpi": b(value=False),
        "simple_hires": b(value=False),
        "script": s(value=SCRIPTS[0][1]),
        # The Simple tab's feature groups (`simplecfg.SIMPLE_GROUPS`).
        **{f"simple_group_{key}": b(value=False) for key, *_ in SIMPLE_GROUPS},
        # The Simple tab's Software choice (`simplecfg.software_choices`) and SRB2Kart's option.
        "simple_software": s(value=SOFTWARE_CUSTOM),
        "simple_suite_srb2kart": b(value=False),
        "simple_build": s(value=SIMPLE_BUILDS[0][0]),
        "simple_iface": s(value=SIMPLE_INTERFACES[0][0]),
    }


def find_qemu() -> str:
    """Best-effort path of the target table's emulator (`LAZYOS_ARCH`'s row,
    or the default's when that names none): PATH first, then the usual
    Windows install."""
    row = lazyos_target.find(lazyos_target.selected_name()) or lazyos_target.find(lazyos_target.DEFAULT)
    name = row.qemu or lazyos_target.find(lazyos_target.DEFAULT).qemu
    found = shutil.which(name)
    if found:
        return found
    if os.name == "nt":
        common = os.path.join(r"C:\Program Files\qemu", f"{name}.exe")
        if os.path.isfile(common):
            return common
    return ""
