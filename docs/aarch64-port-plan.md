# LazyOS on aarch64: QEMU `virt` and the Shadow Ghost (RK3399)

How LazyOS gets a real 64-bit ARM backend, developed on QEMU's `virt`
machine and run on one real board: the Shadow Ghost, a fanless streaming
box built on the Rockchip RK3399. It builds on the seams of
[`arch-abstraction-plan.md`](arch-abstraction-plan.md) (step 1, stages A0
to A9) and follows the order the WebAssembly backend took (step 2, WA1 to
WA5): suite first, then programs, then services, then the desktop.

Status: AA0 (this plan) and AA1 (`libs/fdt`, the device tree reader) are
done. No aarch64 kernel code runs yet; the `null` backend type-checks the
neutral kernel for `aarch64-unknown-none` in CI
(`tools/arch/check_targets.py`).

## 1. Why this board, and what is known about it

The Shadow Ghost was Shadow's 2019 thin client for its cloud PC service.
Shadow ended its support in January 2024 and the boxes now sell for very
little. It is a good first ARM board for LazyOS for one reason above all:
its USB 3 controllers are DWC3 cores inside the SoC, which speak xHCI
directly, so `usbd`'s xHCI driver can reach a keyboard and a USB stick
with no PCIe bring-up (on a Raspberry Pi 4 or 400, USB sits behind a
non-standard PCIe root and a VL805 bridge).

| Part | Value | Source |
|---|---|---|
| SoC | Rockchip RK3399: 2 Cortex-A72 at 1.8 GHz, 4 Cortex-A53 at 1.4 GHz | Shadow support page; Shadow Codex |
| GPU | Mali-T860MP4 | Shadow Codex |
| RAM | 2 GiB, soldered | Shadow support page |
| Storage | 8 GB eMMC (7.4 GB usable) | Shadow support page; Shadow Codex |
| Network | Gigabit Ethernet, 802.11ac Wi-Fi, Bluetooth 4.1 | Shadow Codex |
| Display | HDMI 2.0 | Shadow support page |
| Audio | rt5651 codec, 3.5 mm jack | Shadow Codex |
| Power | 12 V 3 A barrel | Shadow Codex |
| Stock software | Yocto Dunfell, vendor kernel 4.4.194, vendor U-Boot | Shadow Codex |

Sources: [Shadow Ghost technical specifications](https://support.shadow.tech/articles/shadow-ghost/shadow-ghost-technical-specifications/64e48e906593fd01eb5e8e05),
[Shadow Codex: Shadow Ghost](https://shadow-codex.com/shadow-ghost/) (Feb 2026).

The Shadow Codex author boots a mainline Linux kernel with their own
device tree from a USB stick, and used a serial console during bring-up,
so the board has UART pins; where they are is not published.

### What the Shadow Codex image shows

A read-only look at the author's Debian image
(`shadowghost-debian-trixie-shadowdesktop-arm64-20260819-2347-gpt.img.xz`,
sha256 checked against the published one) settles how a USB stick boots:

- **The boot loader is the Ghost's own U-Boot on the eMMC.** Nothing on the
  stick runs before it: the RK3399's ROM does not boot from USB. (The
  stick's gap holds a Radxa Rock 5B idbloader and U-Boot, RK3588 code left
  over from the image tooling; the Ghost never runs them.)
- **A one-time change to U-Boot's environment makes it look at USB.**
  `set_ghost_usbboot.sh`, run as root on the stock eMMC system, only calls
  `fw_setenv`: `fdtfile=rockchip/rk3399-shadow-ghost.dtb`, a `check_ninja`
  script (`usb start`, then `/boot/extlinux/extlinux.conf` or
  `/extlinux/extlinux.conf` on `usb 0:1`), a `ninja_boot` script that runs
  the distro `boot_extlinux` on it, and `bootcmd` set to try that first and
  fall back to `shadow_bootcmd` (the stock boot, which the script assumes
  exists). No boot loader, partition or flag is written. It is undone by
  restoring `bootcmd` and removing the added variables, so `fw_printenv`
  is saved before it runs.
- **The stick is plain extlinux.** Partition 1 (ext4 in that image; FAT is
  not verified) holds `extlinux/extlinux.conf` with `kernel` (an
  uncompressed arm64 `Image`: header flags 0xa, placed anywhere in RAM),
  `initrd`, `devicetreedir` (no `fdt` line, so U-Boot appends `fdtfile`)
  and `append ... console=ttyS2,1500000n8`. U-Boot then `booti`s it with
  the device tree in `x0`.
- **The Ghost's device tree is a modified Radxa Rock Pi 4B tree**:
  `model = "Shadow Ghost"`, `compatible = "shadow,ghost",
  "rockchip,rk3399"`; console uart2 at `0xff1a0000`; both DWC3 controllers
  `dr_mode = "host"` with their Type-C PHYs in USB 3 mode, plus two
  EHCI/OHCI pairs; USB power from `vcc5v0_host` (GPIO4_D1) and
  `vcc5v0_hub` (GPIO1_A3, an onboard hub); SD card and PCIe disabled; eMMC,
  SDIO Wi-Fi, GMAC (RGMII, PHY address 1), HDMI and both VOPs enabled. It
  has no `memory` node: U-Boot adds it. `libs/fdt` reads this tree (484
  nodes) and finds its console and GIC; the file is the author's and is
  not committed here.

Not known yet, and read on the box (section 4): the stock U-Boot's
version, its load addresses (`kernel_addr_r`, `fdt_addr_r`), where its
environment lives on the eMMC, whether `shadow_bootcmd` exists, which
physical port is `usb 0`, and whether it reads FAT.

Addresses below come from mainline Linux
`arch/arm64/boot/dts/rockchip/rk3399-base.dtsi`; the code takes every one
of them from the device tree at boot, never from a constant.

| Block | Node | `compatible` |
|---|---|---|
| Interrupt controller | GICv3 `interrupt-controller@fee00000` (GICD `0xfee00000`, GICR `0xfef00000`), ITS `msi-controller@fee20000` | `arm,gic-v3`, `arm,gic-v3-its` |
| Timer | PPIs 13, 14, 11, 10 | `arm,armv8-timer` |
| CPUs | 6 nodes, `enable-method = "psci"`; PSCI by `smc` | `arm,psci-1.0` |
| Debug UART | `serial@ff1a0000` (uart2), `reg-shift = <2>`, `reg-io-width = <4>`; boards use `stdout-path = "serial2:1500000n8"` | `rockchip,rk3399-uart`, `snps,dw-apb-uart` |
| USB 3 | `usb@fe800000`, `usb@fe900000` (DWC3, `dr_mode = "otg"`) | `snps,dwc3` |
| USB 2 | EHCI `fe380000`, `fe3c0000`; OHCI `fe3a0000`, `fe3e0000` | `generic-ehci`, `generic-ohci` |
| eMMC | `mmc@fe330000` | `arasan,sdhci-5.1` |
| Ethernet | `ethernet@fe300000` | `rockchip,rk3399-gmac` |
| Display | VOP big `ff900000`, VOP little `ff8f0000`, HDMI `ff940000` (to verify) | `rockchip,rk3399-vop-big`, `rockchip,rk3399-dw-hdmi` |

## 2. Decisions

1. **The kernel's triple is `aarch64-unknown-none-softfloat`.** The plain
   triple lets the compiler keep kernel values in the FP/SIMD registers
   (for `memcpy` among others), which would force every trap to save them.
   x86-64 already builds its kernel without SSE for the same reason.
   Programs stay on the hard-float `aarch64-unknown-none` and the
   Linux-personality triple stays `aarch64-unknown-linux-musl`. The target
   tables (`build_support/target.rs`, `tools/lazyos_target.py`) change in
   AA2, together.
2. **The boot protocol is the Linux arm64 `Image`.** A 64-byte header
   (`ARM\x64` magic at 0x38, `text_offset`, `image_size`, flags) in front
   of the kernel, the device tree's physical address in `x0`, the MMU off.
   QEMU's `-kernel` and U-Boot's `booti` (what an `extlinux.conf` on the
   Ghost's USB stick reaches, section 1) both load that format; the image
   is uncompressed. The entry accepts EL2 (U-Boot behind ARM Trusted
   Firmware) and EL1, and drops from EL2 to EL1. No UEFI: the stock
   U-Boot's support for it is unknown and extlinux needs none. A device
   tree `libs/fdt` refuses stops the boot, and its reason goes to a
   fallback UART each image is built with (a build switch: the DesignWare
   UART at `0xff1a0000`, `mmio32`, `reg-shift` 2, for the Ghost; the PL011
   at `0x0900_0000` for QEMU). The command line cannot name it: on arm64
   it lives in the tree's own `/chosen/bootargs`, the tree that failed.
3. **The kernel is position independent until it maps itself.** `booti`
   may move the image; the entry applies its own `R_AARCH64_RELATIVE`
   relocations, then builds an identity map (normal memory for the device
   tree's `memory` nodes in 2 MiB blocks, device memory for the rest of the
   first 4 GiB) and turns on the MMU and caches before any Rust code takes
   a lock: on a real Cortex-A, exclusive loads and stores need cacheable
   memory. `/reserved-memory` children marked `no-map` (ARM Trusted
   Firmware's and OP-TEE's secure memory on real RK3399 firmware) stay out
   of that map, as Linux leaves them out of its own: a speculative or
   cacheable access to secure memory can raise an SError. QEMU has none, so
   this is checked on the Ghost (AA7). Moving the kernel to the high half is stage AA5's, with the
   address space.
4. **One machine for every device-tree board: `platform/dt`.** The console,
   the interrupt controller and the timer are picked by `compatible`, with
   `chosen/stdout-path` naming the console. QEMU `virt` and the RK3399 are
   two device trees for the same machine code, not two machines. The PL011
   (QEMU) and the 8250-style DesignWare UART (RK3399) are two drivers
   behind the existing `serial::Uart` trait and tested against its fakes.
5. **QEMU is run close to the Ghost:** `-M virt,gic-version=3,virtualization=on
   -cpu cortex-a72`, so the kernel meets a GICv3 and enters at EL2.
   QEMU 10.2 on this host has no RK3399 model; QEMU aarch64 runs under TCG
   only here, so it measures nothing.
6. **The `null` check moves to `riscv64gc-unknown-none-elf`.** Today
   `check_targets.py` proves the `null` backend with aarch64; a real
   aarch64 backend would end that proof silently. AA2 moves the null check
   to riscv64 in the same change, with its tests and docs.
7. **The framebuffer.** `kernel_main` halts without one, before the suite
   hook. On QEMU the machine gets `ramfb`: with `-kernel` there is no
   firmware, so the kernel itself writes the `etc/ramfb` file through
   QEMU's fw_cfg DMA interface (AA4 work); on the Ghost the first boots have no
   screen, so AA4 decides between a memory framebuffer that only the serial
   console reports and keeping U-Boot's own screen. Any neutral change
   there leaves x86-64 identical.

## 3. Stages

One PR each, each verified before the next. x86-64 code is identical
after every stage (codegen compared as in step 1).

| Stage | What | Verification |
|---|---|---|
| **AA0** Plan | This page. | Review. |
| **AA1** Device tree (done) | `libs/fdt`: a `no_std` reader of flattened device trees (header, structure and strings blocks, nodes by path, `compatible`, `reg` with `#address-cells`/`#size-cells`, `memory` nodes, `chosen/stdout-path`, aliases). Untrusted bytes: every offset and length checked, no panic on any input. | Host tests on QEMU's `virt` blob and a hand-built RK3399 tree; a soak over every truncation and every byte flip, as `libs/wasmprog` has. |
| **AA2** Backend skeleton | `arch/aarch64` and `platform/dt` with the facade wiring; the target tables move the kernel to the softfloat triple; the `null` check moves to riscv64. Functions not yet written are `unimplemented!()` as in `null`. | `check_targets.py` for aarch64 (the real backend) and riscv64 (`null`); the leak lint; x86 codegen identical. |
| **AA3** First boot | The `Image` header, the entry (EL2 to EL1, relocations, identity map, MMU on), the exception vectors (a fault prints `ESR_EL1`, `FAR_EL1`, `ELR_EL1` and stops), the hand-off from the device tree, PL011 and DesignWare UART consoles. `tools/aarch64/build.py` builds the `Image`; `tools/aarch64/run.py` boots it on QEMU; a judge reads serial. | `LazyOS: kernel entered` on QEMU at EL1 and at EL2; the UART drivers against fakes; a CI step. |
| **AA4** Suite | GICv3, the ARM generic timer, the cycle counter (`CNTVCT_EL0` with `CNTFRQ_EL0`), `TPIDR_EL1` CPU-local state, the framebuffer of decision 7, memory from the device tree. The kernel suite runs on QEMU with a skip list (`kernel/src/tests/aarch64_skip.txt`) like wasm's. | The suite on QEMU, judged like `tools/wasm/run.py`; skips named with reasons. |
| **AA5** Address space and tasks | Page tables (two roots: `TTBR0_EL1` for user, `TTBR1_EL1` for the kernel, moved to the high half), `TLBI` flushes, the saved frame, the context switch, FP/SIMD state. | The address-space contract suite and the task-switch cases; skips fall. |
| **AA6** Programs | `svc` gates, `raw/aarch64.rs` in `lazyos-sys` with its `cpu aarch64` lines frozen in `syscalls.abi`, `user/` built for aarch64, ELF loading. | The program cases of the suite; `init` and the services on QEMU, judged as `tools/wasm/boot.py` judges them. |
| **AA7** The Ghost | The USB stick layout of section 1 (partition 1 with `extlinux/extlinux.conf`, the `Image`, the device tree by `fdt` line) from `tools/aarch64/usbkey.py`; the first boot on the board over its serial pins. | `LazyOS: kernel entered` on the Ghost's serial console; the suite on the board. |
| **AA8** Devices | DWC3 into `usbd` (keyboard, mouse, USB storage), then the eMMC (SDHCI), Ethernet (GMAC), display (VOP and HDMI). Each its own stage, ordered by what the board needs first. | Each device's existing harness or a new one; pixels read for the display. |

Later and out of this plan: SMP through PSCI (the six cores), the Linux
personality's aarch64 system-call table, and Wi-Fi.

## 4. What the box needs on arrival

Before any LazyOS boot, from the stock system:

1. Get a root shell on the stock system (the Shadow Codex instructions
   call the vendor's unlock "God Mode"; it changes nothing permanent).
   Save `fw_printenv` (above all `bootcmd`, `shadow_bootcmd`,
   `kernel_addr_r`, `fdt_addr_r`, `ramdisk_addr_r`), `/etc/fw_env.config`
   (where the environment lives on the eMMC) and `dmesg`.
2. Back up the whole eMMC before anything writes to it: from that root
   shell, `dd` every `mmcblk` device (the boot partitions too) to a USB
   stick, or from maskrom with `rkdeveloptool`.
3. Find the debug UART pins (uart2, 3.3 V, 1500000 baud, 8N1) and connect a
   3.3 V USB-to-serial adapter. Never a 5 V or RS-232 one.
4. Interrupt U-Boot at power-on and save `version`, `bdinfo` and `help`
   (does it have `booti`, `bootefi`, `sysboot`, FAT and ext4), and find
   which physical port is `usb 0`. Find how this board enters maskrom (the
   recovery mode in the SoC's ROM).
5. Only then make the USB-boot change of section 1 (its `fw_setenv`
   calls), with step 1's output kept to undo it.
6. Boot a known Linux from the stick and save `/sys/firmware/fdt`: the
   exact tree U-Boot hands a kernel, after its fixups (`/memory`,
   `/chosen`, reservations, `no-map` regions). It becomes `libs/fdt`'s
   Ghost fixture if its licence allows, and the reference for AA7.

These answers fix AA7's USB stick layout and confirm or change decision 2.

## 5. Risks

| Risk | Mitigation |
|---|---|
| The stock U-Boot does not start an `Image` from USB as the Shadow Codex write-up suggests. | Steps 1 and 4 (`fw_printenv`, U-Boot's `printenv`) settle it on day one; a mainline U-Boot on a USB stick or in place of the vendor one (from maskrom, after the eMMC backup) is the fallback. |
| The Ghost's device tree differs from mainline RK3399 boards (regulators, pins, which UART is the console). | Everything comes from the tree U-Boot passes; step 6 saves it, and a Ghost tree can ship on the USB stick. |
| QEMU hides a hardware rule (cache and MMU state at entry, exclusives on device memory, a device's clock gated by the vendor kernel's choices). | Decision 3 turns the MMU on before the first lock; AA7 runs the suite on the board, not only on QEMU. |
| USB on the board is more than "xHCI in the SoC": the Type-C and USB 2 PHYs, their clocks and GRF bits, the VBUS regulators (GPIO4_D1, GPIO1_A3), and the EHCI/OHCI ports `usbd` does not drive. | AA8 starts from whatever state U-Boot leaves the controller it booted from (`usb start`), and reads the PHYs and regulators from the tree; which physical ports are DWC3 is found on the box. |
| 2 GiB is tight for the desktop with WebKit. | The kernel, the services and the small apps fit; the browser is measured when it gets there. |
| An aarch64 seam turns out x86-shaped. | Section 6 of the abstraction plan already checks each seam against aarch64; a stage that needs a seam changed changes it for x86 too, with x86 codegen compared. |
