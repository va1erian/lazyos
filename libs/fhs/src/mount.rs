//! Mount points of the VFS.

/// The root: the FAT boot volume. Written by the image build.
/// Target (F1): the ext2 OS volume.
pub const ROOT: &str = "/";

/// The ramfs for temporary files. Written by anyone. Target (F1): the
/// `/transient` ramfs (`TRANSIENT`); the Linux ABI keeps `/tmp` as its alias.
pub const TMP: &str = "/tmp";

/// The ramfs of POSIX shared memory objects: `shm_open("/name")` opens the
/// file `name` here (`docs/architecture/shared-memory.md`).
pub const SHM: &str = "/dev/shm";

/// Where Linux shows its message queues. Nothing is mounted here; a sandbox's
/// file rules name the queue `name` by the file `name` in it
/// (`docs/architecture/message-queues.md`).
pub const MQUEUE: &str = "/dev/mqueue";

/// Where Linux lists the System V IPC objects (`ipc::sysv`). Nothing is mounted
/// here: the files are made up, and a label's file rules name the objects by it.
pub const SYSVIPC: &str = "/proc/sysvipc";

/// The transitional `/data` tree (a directory on the OS volume, or the
/// optional data disk). Nothing new is written there since F4 but `lazyrad`'s
/// files (until it moves to the home); `confd` reads
/// `state::LEGACY_DATA_CONFD` once as a seed. Target (F7): gone; its contents
/// move to `/conf`, `/apps`, `/logs` and `/home`.
pub const DATA: &str = "/data";

/// The boot partition. Target (F1): `"/boot"`. Not used yet.
#[doc(hidden)]
pub const BOOT: &str = "/boot";

/// The home volume, one directory per user (`state::HOME_ROOT`); without one,
/// the OS volume's own `/home` directories.
pub const HOME: &str = "/home";

/// The ramfs for temporary files and runtime state. Target (F1):
/// `"/transient"`. Not used yet.
#[doc(hidden)]
pub const TRANSIENT: &str = "/transient";

/// Where user-space filesystems mount (docs/smb-plan.md F1): a provider of
/// syscall 35 serves `/mnt/<name>`, and nothing else may mount here.
pub const MNT: &str = "/mnt";

/// Where removable media mount (docs/usb-hotplug-plan.md): a volume of a USB
/// stick is served at `/media/<label>` by a user-space filesystem daemon
/// (`fatfuse`) through the same syscall 35 as [`MNT`], started by `mountd`
/// when its automount policy asks for it.
pub const MEDIA: &str = "/media";
