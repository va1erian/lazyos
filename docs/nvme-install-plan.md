# Plan: install LazyOS on an NVMe drive (Intel N150 mini PC)

> **Status: N1 shipped (the kernel NVMe driver); the GPT reader of N2 shipped
> with the beside-Linux install. N0, the NVMe image, N3, N4 and N5 are
> proposed.** The driver is `kernel/src/block/nvme.rs` over `libs/nvme`; see N1
> below. A disk that already runs Linux is installed by `lazyos-install`
> ([`installing-beside-linux.md`](installing-beside-linux.md)); this plan is
> the whole-disk install. Builds on [`real-pc-boot-plan.md`](real-pc-boot-plan.md) (H0-H4,
> the USB stick), [`usb-stick.md`](usb-stick.md) (the stick image and its
> persistent `/home`), [`architecture/block-devices.md`](architecture/block-devices.md)
> (the block registry, MBR partitions, `lazyos.cfg` root selection),
> [`filesystem-plan.md`](filesystem-plan.md) (the OS volume layout, which
> lists AHCI/NVMe as "a later real-hardware track") and
> [`driver-plan.md`](driver-plan.md) D1 (block drivers are kernel drivers).
> Two sibling plans are dependencies, not part of this plan: the **update
> mechanism** ([`update-plan.md`](update-plan.md)) and the **N150 driver
> package** (NIC, graphics, sound, Wi-Fi). Where
> they meet this plan is said explicitly below.

## Goal and scope

A small Intel N150 mini PC runs LazyOS full time. Its internal NVMe SSD holds
the whole system: the firmware boots LazyOS from it with no stick plugged in,
`/` (programs, `/conf` settings, `/apps` packages, `/logs`) and `/home` are
persistent ext2 volumes on it, and power-off, reboot and an unexpected power
loss leave it bootable. The USB stick becomes the installer and the rescue
medium, not the way the machine runs.

**Out (v1):** dual boot with the Windows the box shipped with (the installer
takes the whole disk), Secure Boot signing, disk encryption, swap, SATA M.2 or
eMMC (some N150 boxes have them instead of NVMe; AHCI and SDHCI are separate
drivers), more than one NVMe namespace, NVMe interrupts (polled, like
virtio-blk), and resizing an existing installation. Each has a seam below.

## What exists, what is missing

| Piece | State today | Needed for an NVMe install |
|---|---|---|
| Firmware boot | `target/lazyos-usb.img` boots UEFI (OVMF, a real Z890 board) from `\EFI\BOOT\BOOTX64.EFI` on an MBR FAT partition; the `bootloader` 0.11 UEFI stage loads `kernel-x86_64` (and an optional ramdisk) from the partition it was started from | the same loader and kernel on an ESP of the internal disk; the removable-media path also works on fixed disks on AMI Aptio, which N150 boxes use (inferred from the Z890 run and common practice; checked on the real box in N0) |
| NVMe | `kernel/src/block/nvme.rs` over `libs/nvme` drives QEMU's `-device nvme` (namespace 1, 512-byte LBAs, polled); the dev image boots from it alone | served as is; a 4 KiB-formatted SSD needs the block layer to learn other sector sizes (open question 1) |
| Kernel MMIO and DMA | `mem::mmio::map_mmio` maps BAR pages uncached (used by the LAPIC); `block::virt_to_phys` and the virtio bounce region show the DMA pattern; PCI walks bridges and sizes 64-bit BARs | reused as is |
| Partition tables | MBR (`block/partition.rs`) and GPT (`block/gpt.rs` over `libs/gpt`: a protective MBR sends the disk to the GPT reader, which checks both header copies); partitions register as `<disk>p<n>` | reused as is |
| Root selection | `fs::mounts::build` finds a FAT volume carrying `lazyos.cfg`, mounts the ext2 `root=UUID=...` at `/` (on any device), `/boot` read-only, `home=` at `/home` | reused as is: the NVMe layout is the dev image's layout on another disk |
| FAT | FAT12/16 read-only in the kernel; FAT32 refused (#248) | the ESP is formatted FAT16 so the kernel can read `lazyos.cfg` from it (risk 2) |
| ext2 on a real disk | read/write through the block cache, with an optional JBD2 journal (`LAZYOS_JOURNAL=1`, [`architecture/journal.md`](architecture/journal.md)), a 5 s flusher (`fs/flusher.rs`), sync on poweroff/reboot (`process/power.rs`), unclean volumes detected and mounted with a log line | a recovery story for power loss (N4) |
| Image builder | `build_support/os_disk.rs` (fixed geometry OS volume), `usb_image.rs` / `usb_ramdisk.rs` / `usb_stick.rs` (the stick), `libs/ext2fs::format` (host and `no_std`) | `target/lazyos-nvme.img` (N2) |
| Writing a disk | `tools/boot/write_stick.py` writes removable/USB disks from a host | an installer that runs on the mini PC (N3) |
| Timer, input, display, power | LAPIC timer calibrated from ACPI (`arch/lapic.rs`, `timer_cal.rs`), xHCI handoff and hubs (H3), the logical screen and WC framebuffer (H1), ACPI S5 shutdown (`process/power.rs`) | nothing new for install; the N150's own quirks belong to the driver-package exploration |

The one hard missing piece is the NVMe driver. Everything else is a reuse of
what the stick already proved, plus a GPT reader and an installer.

## Key decisions

1. **NVMe is a kernel driver.** Driver-plan D1 puts block drivers in the
   kernel because the filesystem needs them before `init`. A user-space
   `nvmed` behind the block provider (the way `usbd` serves a stick) could
   only serve volumes mounted late, so `/` would stay a RAM root reloaded at
   every boot and `/conf` and `/apps` would be lost on power-off: fine for a
   stick, wrong for a machine that runs full time. The driver follows
   `virtio.rs`: polled, one I/O queue pair, one request in flight, a static
   bounce region of 64 KiB, every page translated with `virt_to_phys`.
2. **The installed layout is the dev image's layout, not the stick's.** The
   root is a real ext2 partition (`root=UUID=`), not a ramdisk, so nothing
   reloads at boot and writes to `/` persist. No ramdisk is handed over, so the
   ramdisk-wins rule never applies.
3. **GPT, one whole disk.** A fixed internal disk is where firmware is least
   forgiving about MBR in UEFI mode, and a 1 TB-plus SSD would need GPT
   anyway. The kernel learns to read GPT (header CRC, entry array CRC, backup
   header when the primary is bad), registering `nvme0p<n>` exactly as MBR
   entries are today.
4. **Install by streaming a tested image.** The build writes
   `target/lazyos-nvme.img`; the installer copies it to the disk byte for
   byte and then fits it to the disk (backup GPT header, a fresh home volume
   filling the rest). The bytes that boot the mini PC are the bytes CI booted
   under OVMF on an emulated NVMe, instead of a file-by-file copy that only
   the real machine ever runs.
5. **The update mechanism needs nothing from the layout.** Updates keep
   release directories on the one system volume, with the kernel inside each
   release and a `bootctl` file ([`update-plan.md`](update-plan.md)), so a
   whole-disk install has no slot B, `lazyboot` or `state` partition, and the
   updater needs no raw partition writes.

## Disk layout

GPT, 1 MiB aligned, sizes for a 256 GB or larger SSD:

| # | Type | Size | Format, label | Content |
|---|---|---|---|---|
| 1 | ESP `C12A7328-...` | 256 MiB | FAT16, `LAZYOS` | `EFI/BOOT/BOOTX64.EFI`, `kernel-x86_64`, `lazyos.cfg` (`root=UUID=<p2>`, `home=UUID=<p3>`) |
| 2 | Linux fs `0FC63DAF-...` | 8 GiB | ext2, `lazyos` | the OS volume, `/conf`, `/apps` and `/logs` included |
| 3 | Linux fs | the rest | ext2, `home` | `/home` (last, so it can grow) |

The ESP holds the plain `bootloader` UEFI stage, which loads `kernel-x86_64`
from the ESP, and the kernel reads `lazyos.cfg` there too (so the ESP is
FAT16: the kernel reads FAT12/16 only, risk 2).

`home=` names a UUID and the label is not `lazyhome`: the stick names its
home `LABEL=lazyhome` and searches every disk for it, so with N1 a stick
booted on the installed machine would otherwise mount the SSD's home, and an
installed machine booted with the stick plugged in could pick the stick's.
The stick build should move to `home=UUID=` too (one line in
`usb_ramdisk.rs`).

Boot chain:

```
 UEFI firmware ─► ESP: \EFI\BOOT\BOOTX64.EFI (bootloader UEFI stage)
                   └─ loads kernel-x86_64 from the ESP (no ramdisk)
 kernel: PCI ─► nvme0 attached (N1) ─► GPT: nvme0p1..p3
         ─► FAT nvme0p1 carries lazyos.cfg ─► / = ext2 nvme0p2 (rw)
         ─► /boot = nvme0p1 (ro), /home = nvme0p3 ─► init ─► desktop
```

## Phases

Each is shippable alone and testable in QEMU, which has an NVMe controller
(`-device nvme`). Kernel phases ship correctness and stress suites under
`kernel/src/tests/` and pass `python tools/test/run.py --accel none`
(AGENTS.md).

| Phase | Deliverable | Tests and evidence |
|---|---|---|
| **N0** Recon on the real box | Boot the existing stick on the N150 and record its `hwreport` in a compatibility row: the NVMe controller (PCI id, `CAP.MQES`, `MDTS`, LBA format), firmware boot menu key, whether Secure Boot can be turned off, whether the desktop and USB input come up. No code. Shared with the driver-package exploration, which needs the same inventory | a photo and the `hwreport` text |
| **N1** Kernel NVMe driver | `kernel/src/block/nvme.rs` (+ `nvme/` submodules under 500 lines each): match class `01:08:02`, map BAR0 with `map_mmio`, enable bus mastering, controller reset (`CC.EN=0`, wait `CSTS.RDY=0` bounded by `CAP.TO`), admin queue (`AQA/ASQ/ACQ`), Identify controller and namespace 1, one I/O completion and submission queue (Create I/O CQ/SQ, polled, phase bit), Read/Write with PRP1 and a PRP list for up to 64 KiB (capped by `MDTS`), Flush when the controller reports a volatile write cache, normal shutdown notification (`CC.SHN`, wait `CSTS.SHST`) from the power path after the filesystem sync. Doorbell stride from `CAP.DSTRD`. Every wait bounded; a controller that times out or reports `CSTS.CFS` is detached and logged, never hangs boot. Only 512-byte LBA formats are served (the block layer is 512 everywhere); a 4 KiB-formatted namespace is refused with a log line naming it. Registered in the device-core driver table after virtio, never displacing an earlier boot device | `nvme_suite`: identify parsing and a refused 4 KiB format against a fake register file (host-testable core in a pure module, seeded fuzz for the identify and completion parsers); in QEMU: read/write/flush round trips, every PRP shape (1 page, 2 pages, a list, an unaligned buffer), a 64 KiB vectored ext2 writeback, a soak of random reads and writes checked against a shadow copy, a controller that never becomes ready. `tools/boot/run.py --media nvme` |
| **N2** GPT and the NVMe image | (The GPT reader and boot-volume discovery on a GPT disk landed with the beside-Linux install; what remains is the image.) `build_support/nvme_image.rs` behind `LAZYOS_NVME_IMAGE=1`: writes `target/lazyos-nvme.img` in the layout above from the same kernel and OS file list, with the `bootloader` UEFI application copied as `usb_image.rs` does and the ESP formatted FAT16  | `cargo test -p build-support-tests nvme` checks the layout with the ext2 checker and `fsck.fat -n`. `tools/boot/run.py --firmware uefi --media nvme`: OVMF with the image on `-device nvme` and nothing else; `FS:ROOT:nvme0p2` and the home volume `nvme0p3` at `/home` required (both chosen through `lazyos.cfg`, not the legacy order), the desktop judged by `pngstats.py`. A persistence run modelled on `persist.py`: a file written to `/conf` and `/home`, poweroff, second boot reads both, `e2fsck -fn` on partitions 2 and 3 |
| **N3** The installer | A `lazyinstall` command on the stick, run as an admin from the Terminal. It lists non-removable disks only (never the boot stick, never a disk with a mounted volume), shows model, serial and size, asks twice (the second time the user types the model back, like `write_stick.py`), streams the NVMe image from a fourth partition of the stick (`lazyinst`, written by the stick build when `LAZYOS_NVME_IMAGE=1`) to the disk, verifies it by reading back and comparing SHA-256, writes the backup GPT header at the disk's end, grows entry 3 (home) to fill the disk and formats it with `ext2fs::format`, and offers to copy the stick's `/home` across. Raw disk writes need a new kernel interface: a `CAP_BLOCK_RAW` grant naming the devices or partitions it covers, given by `init` only to `lazyinstall` (the whole disk) and N4's `ext2check` (only the root and home partitions it is asked to repair), refused on any device with a mounted volume or a partition of one, every write bounds-checked against the device | QEMU: the stick on `usb-storage` plus an empty `-device nvme` disk; a scripted session runs `lazyinstall`, then the VM reboots from the NVMe disk alone and must reach the desktop with the copied home. Refusal paths: the stick itself, a disk with a mounted volume, a wrongly typed model, a disk smaller than the image |
| **N4** Living on the disk | Firmware notes for the N150 (boot order, Secure Boot off, Fast Boot off) in a `docs/nvme-install.md` user guide; an on-screen warning when `/` mounted unclean, and a rescue path: boot the stick, which mounts nothing from the NVMe disk (its `lazyos.cfg` names its own UUIDs), and run an `ext2check` built from the host's offline repair (`build_support/os_recover.rs`) against `nvme0p2`/`p3`. Measured: boot time to desktop from NVMe, sustained write throughput, and what an unexpected power cut costs (at most the flusher's 5 s, by design) | the persistence harness with a hard `quit` from QEMU's monitor instead of a poweroff, repeated: the next boot must mount, report unclean, and `ext2check` must leave a clean volume |
| **N5** Graphical installer (later) | An "Install LazyOS on this PC" flow in the desktop, on top of `lazyinstall`'s logic (the Installer app today installs packages; a separate app is fine), showing the disk, the layout and progress | screenshots of each step in QEMU, read |

**N1 as built.** The protocol is the host-tested `libs/nvme` crate (a
model controller covers bring-up, PRP shapes, media errors, stray
completions, a hung command and a controller that never comes ready; seeded
fuzz covers Identify, completions, the PRP planner and a fully hostile
controller), and `kernel/src/block/nvme.rs` is its machine side. Two
departures from the row above: BAR0 is mapped with a new
`mem::mmio::map_kernel` (4 KiB uncached pages in a kernel window, since OVMF
places 64-bit BARs above the physical-memory map and `map_mmio` is for user
tables), and the kernel takes the boot slot for NVMe only when no other disk
did. A controller with a 4 KiB namespace still initialises in the library;
the kernel refuses it with the log line. CI: `kernel-tests (nvme)` runs
`nvme_suite` against a scratch `-device nvme`, and `nvme-boot (bios)` boots
the dev image from NVMe alone and requires `FS:ROOT:nvme0p3`.

**Suggested order:** N0 now (one evening with the stick). N1 is the critical
path and the only new kernel subsystem; N2 follows and already gives a manual
install route (below). N3 and N4 make it something a person can repeat
without a host computer; N5 is polish.

### A manual install before N3

Once N2 lands, `target/lazyos-nvme.img` can reach the SSD without an
installer, by either:

1. putting the SSD in a USB M.2 NVMe enclosure, which `write_stick.py` already
   accepts as a USB disk, writing the image, and putting the SSD back; or
2. booting any Linux live stick on the mini PC and running
   `dd if=lazyos-nvme.img of=/dev/nvme0n1 bs=4M conv=fsync`, then
   `sgdisk -e /dev/nvme0n1` to move the backup GPT header to the disk's end.

Either leaves the home partition at the image's size (`LAZYOS_NVME_HOME_SIZE`
picks it at build time, as `LAZYOS_USB_HOME_SIZE` does for the stick).

## Dependencies on the sibling explorations

- **Update mechanism.** Updates need nothing from this layout beyond one
  system volume with room for release directories ([`update-plan.md`](update-plan.md)).
  The NVMe driver is what lets a release's kernel and volume live on the SSD.
- **N150 driver package.** That exploration owns the shared driver
  infrastructure (MSI through the LAPIC, PCIe ECAM from the ACPI MCFG table)
  and AHCI as the fallback for SATA M.2 boxes; this plan owns the NVMe
  controller driver (N1), polled first, moving to MSI once that lands. The
  install needs nothing else from that package: the GOP framebuffer, the
  LAPIC timer and USB input already work on real PCs. Networking (Intel
  I226-V or Realtek RTL8125 on most N150 boxes, inferred) matters for
  updates, not for the install.

## Risks and open questions

1. **The SSD's LBA format.** Consumer NVMe drives ship formatted with 512-byte
   LBAs almost always; a 4 KiB-only namespace is refused in v1, and serving it
   means teaching the block layer a sector size other than 512. N0 reads it.
   Reformatting a namespace (Format NVM) is destructive and stays out.
2. **A FAT16 ESP in v1.** The kernel reads FAT12/16 only, so
   while `lazyos.cfg` sits on the ESP the ESP must be FAT16. The UEFI
   specification names FAT32 for system partitions; EDK2-derived firmware
   (AMI Aptio included) reads FAT12/16/32 on any disk, and the stick's FAT
   partition already boots that way, but a fixed-disk FAT16 ESP is unproven
   on the N150. If the firmware refuses FAT16, the fallback is FAT32 read
   support in the kernel's FAT driver (#248).
3. **No boot entry is written.** The `bootloader` UEFI stage exits boot
   services, so LazyOS cannot add an NVRAM boot entry; it relies on the
   firmware listing the disk's `\EFI\BOOT\BOOTX64.EFI` as "UEFI OS". The user
   sets the boot order once in setup, and the guide says how.
4. **Power loss on a machine that never stops.** ext2 has an optional
   JBD2 metadata journal (`LAZYOS_JOURNAL=1`; its commit barriers reach the
   disk through the NVMe driver's Flush), off by default. The
   flusher bounds the loss to about 5 s and writeback is phase ordered, but a
   cut during a commit can leave a volume that needs repair; v1's answer is
   the rescue stick (N4). A journal or a boot-time check is the next step
   after N4 and belongs in the filesystem plan.
5. **NVMe power management.** Firmware may leave Autonomous Power State
   Transitions on; a polled driver that issues commands rarely may see first
   request latency from deep states. The driver does not touch APST in v1;
   N4 measures it.
6. **Raw disk access is new authority.** `CAP_BLOCK_RAW` is the first way for
   user space to write a whole disk; only `init` grants it, and only to
   `lazyinstall` (the whole disk) and N4's `ext2check` (the root and
   home partitions it repairs); every grant is logged and mounted devices are refused. The
   security model gets a section for it in N3.
7. **SATA or eMMC instead of NVMe.** Some N150 boxes ship either. N0 tells; if
   the box is one of them this plan's N1 becomes AHCI or SDHCI, and N2 to N5
   are unchanged.
