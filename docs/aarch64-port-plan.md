# LazyOS on aarch64: QEMU `virt` and the Shadow Ghost (RK3399)

How LazyOS gets a real 64-bit ARM backend, developed on QEMU's `virt`
machine and run on one real board: the Shadow Ghost, a fanless streaming
box built on the Rockchip RK3399. It builds on the seams of
[`arch-abstraction-plan.md`](arch-abstraction-plan.md) (step 1, stages A0
to A9) and follows the order the WebAssembly backend took (step 2, WA1 to
WA5): suite first, then programs, then services, then the desktop.

Status: plan only (stage AA0). No aarch64 code runs yet; the `null`
backend type-checks the neutral kernel for `aarch64-unknown-none` in CI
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

The Shadow Codex author boots a mainline Linux 7.3 kernel with his own
device tree **from a USB stick, without opening the box**: the stock
U-Boot on the eMMC already looks for a system on USB. He used a serial
console during bring-up, so the board has UART pins; where they are is not
published. His device tree and image are behind a paid area and this plan
does not depend on them.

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
   Ghost's USB stick reaches) both load that format. The entry accepts EL2
   (U-Boot behind ARM Trusted Firmware) and EL1, and drops from EL2 to
   EL1. No UEFI: nobody has seen whether the Ghost's U-Boot offers it.
3. **The kernel is position independent until it maps itself.** `booti`
   may move the image; the entry applies its own `R_AARCH64_RELATIVE`
   relocations, then builds an identity map (normal memory for the device
   tree's `memory` nodes in 2 MiB blocks, device memory for the rest of the
   first 4 GiB) and turns on the MMU and caches before any Rust code takes
   a lock: on a real Cortex-A, exclusive loads and stores need cacheable
   memory. Moving the kernel to the high half is stage AA5's, with the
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
   hook. On QEMU the machine gets `ramfb` (a framebuffer the firmware
   configuration interface sets up); on the Ghost the first boots have no
   screen, so AA4 decides between a memory framebuffer that only the serial
   console reports and keeping U-Boot's own screen. Any neutral change
   there leaves x86-64 identical.

## 3. Stages

One PR each, each verified before the next. x86-64 code is identical
after every stage (codegen compared as in step 1).

| Stage | What | Verification |
|---|---|---|
| **AA0** Plan | This page. | Review. |
| **AA1** Device tree | `libs/fdt`: a `no_std` reader of flattened device trees (header, structure and strings blocks, nodes by path, `compatible`, `reg` with `#address-cells`/`#size-cells`, `memory` nodes, `chosen/stdout-path`, aliases). Untrusted bytes: every offset and length checked, no panic on any input. | Host tests on QEMU's `virt` blob and a hand-built RK3399 tree; a soak over every truncation and every byte flip, as `libs/wasmprog` has. |
| **AA2** Backend skeleton | `arch/aarch64` and `platform/dt` with the facade wiring; the target tables move the kernel to the softfloat triple; the `null` check moves to riscv64. Functions not yet written are `unimplemented!()` as in `null`. | `check_targets.py` for aarch64 (the real backend) and riscv64 (`null`); the leak lint; x86 codegen identical. |
| **AA3** First boot | The `Image` header, the entry (EL2 to EL1, relocations, identity map, MMU on), the exception vectors (a fault prints `ESR_EL1`, `FAR_EL1`, `ELR_EL1` and stops), the hand-off from the device tree, PL011 and DesignWare UART consoles. `tools/aarch64/build.py` builds the `Image`; `tools/aarch64/run.py` boots it on QEMU; a judge reads serial. | `LazyOS: kernel entered` on QEMU at EL1 and at EL2; the UART drivers against fakes; a CI step. |
| **AA4** Suite | GICv3, the ARM generic timer, the cycle counter (`CNTVCT_EL0` with `CNTFRQ_EL0`), `TPIDR_EL1` CPU-local state, the framebuffer of decision 7, memory from the device tree. The kernel suite runs on QEMU with a skip list (`kernel/src/tests/aarch64_skip.txt`) like wasm's. | The suite on QEMU, judged like `tools/wasm/run.py`; skips named with reasons. |
| **AA5** Address space and tasks | Page tables (two roots: `TTBR0_EL1` for user, `TTBR1_EL1` for the kernel, moved to the high half), `TLBI` flushes, the saved frame, the context switch, FP/SIMD state. | The address-space contract suite and the task-switch cases; skips fall. |
| **AA6** Programs | `svc` gates, `raw/aarch64.rs` in `lazyos-sys` with its `cpu aarch64` lines frozen in `syscalls.abi`, `user/` built for aarch64, ELF loading. | The program cases of the suite; `init` and the services on QEMU, judged as `tools/wasm/boot.py` judges them. |
| **AA7** The Ghost | The USB stick layout (`extlinux.conf`, `Image`, the device tree) from `tools/aarch64/usbkey.py`; the first boot on the board over its serial pins. | `LazyOS: kernel entered` on the Ghost's serial console; the suite on the board. |
| **AA8** Devices | DWC3 into `usbd` (keyboard, mouse, USB storage), then the eMMC (SDHCI), Ethernet (GMAC), display (VOP and HDMI). Each its own stage, ordered by what the board needs first. | Each device's existing harness or a new one; pixels read for the display. |

Later and out of this plan: SMP through PSCI (the six cores), the Linux
personality's aarch64 system-call table, and Wi-Fi.

## 4. What the box needs on arrival

Before any LazyOS boot, from the stock system:

1. Find the debug UART pins (uart2, 3.3 V, 1500000 baud, 8N1) and connect a
   3.3 V USB-to-serial adapter. Never a 5 V or RS-232 one.
2. Interrupt U-Boot at power-on and save the output of `version`,
   `printenv` (above all `boot_targets`, `bootcmd`, `fdtfile`,
   `kernel_addr_r`, `fdt_addr_r`) and `bdinfo`.
3. Find whether U-Boot has `booti`, `bootefi`, `usb` and `extlinux`
   support (`help`), and how it is entered into maskrom (the recovery mode
   in the SoC's ROM) on this board.
4. Save the device tree U-Boot hands over (`fdt addr $fdtcontroladdr; fdt
   print`), and the stock Linux's `/proc/device-tree` and `dmesg` if the
   stock system gives a shell.
5. Back up the whole eMMC (from maskrom with `rkdeveloptool`, or from a
   Linux booted on USB) before anything writes to it.

These answers fix AA7's USB stick layout and confirm or change decision 2.

## 5. Risks

| Risk | Mitigation |
|---|---|
| The stock U-Boot does not start an `Image` from USB as the Shadow Codex write-up suggests. | Step 4's `printenv` settles it on day one; a mainline U-Boot on a USB stick or in place of the vendor one (from maskrom, after the eMMC backup) is the fallback. |
| The Ghost's device tree differs from mainline RK3399 boards (regulators, pins, which UART is the console). | Everything comes from the tree U-Boot passes; step 4 saves it, and a Ghost tree can ship on the USB stick. |
| QEMU hides a hardware rule (cache and MMU state at entry, exclusives on device memory, a device's clock gated by the vendor kernel's choices). | Decision 3 turns the MMU on before the first lock; AA7 runs the suite on the board, not only on QEMU. |
| 2 GiB is tight for the desktop with WebKit. | The kernel, the services and the small apps fit; the browser is measured when it gets there. |
| An aarch64 seam turns out x86-shaped. | Section 6 of the abstraction plan already checks each seam against aarch64; a stage that needs a seam changed changes it for x86 too, with x86 codegen compared. |
