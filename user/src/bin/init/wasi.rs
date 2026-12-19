//! The WASI spawn self-test of the WebAssembly boot (stage WA4a,
//! docs/arch-abstraction-plan.md 5.3): start the `std` fixture
//! `stdcheck` the way a session starts an app, as the `user` account
//! (a credential stamped on the child before it runs), with arguments, an
//! environment and `/tmp` as its one preopen. The fixture prints its own
//! `WASI:STDCHECK:*` lines; this prints `INIT:WASI:SPAWN:PASS pid=<n>`
//! once the kernel took the request. Its exit is reaped as any child's.
//! Then `threadcheck` (stage WA4b), threads in a `std` program, started
//! the same way with no preopen: `INIT:WASI:THREADS:PASS pid=<n>`.
//!
//! On the page's volume the apps are packages (stage WA4c): `pkgd`
//! installs the core packages the volume ships (`arch = "wasm32"`), and
//! once its pass is over this starts the launcher, `messengerctl
//! launch-core`, as `user` (`INIT:WASI:LAUNCHER:PASS pid=<n>`). It asks
//! this supervisor's `Launch` for every core app, the call the start menu
//! makes, so each is started through the launch path with its package's
//! label and preopens (`launch.rs`, `preopens.rs`). The services volume
//! has no `pkgd`, so its pass never ends and no launcher starts.

use core::sync::atomic::{AtomicBool, Ordering};

use user::messenger::errno;
use user::sys::{self, Cred, Personality, SpawnCred};
use user::trace;

/// The `user` account of the default database (`accountsd`'s seed).
const USER_UID: u32 = 1000;
const USER_GID: u32 = 1000;

/// Start `stdcheck` and report whether the kernel took it.
pub(super) fn selftest_wasi() {
    let cred = Cred::new(USER_UID, USER_GID, 0, 0, 0);
    let started = sys::spawnv_preopens(
        fhs::bin::STDCHECK,
        &["stdcheck", "--check", "two words"],
        &["STDCHECK=yes"],
        Personality::Linux,
        SpawnCred::As(cred),
        None,
        &[fhs::mount::TMP],
    );
    match started {
        Ok(pid) => trace::line!(trace::Channel::Init, "WASI:SPAWN:PASS pid={pid}"),
        Err(errno) => trace::line!(
            trace::Channel::Init,
            "WASI:SPAWN:FAIL errno={errno} stdcheck was refused"
        ),
    }
    let started = sys::spawnv_preopens(
        fhs::bin::THREADCHECK,
        &["threadcheck"],
        &[],
        Personality::Linux,
        SpawnCred::As(cred),
        None,
        &[],
    );
    match started {
        Ok(pid) => trace::line!(trace::Channel::Init, "WASI:THREADS:PASS pid={pid}"),
        Err(errno) => trace::line!(
            trace::Channel::Init,
            "WASI:THREADS:FAIL errno={errno} threadcheck was refused"
        ),
    }
}

/// Whether the launcher was started (once per boot).
static LAUNCHER: AtomicBool = AtomicBool::new(false);

/// Start the launcher as `user` once `pkgd` provisioned the core packages.
/// Called on every pass of the supervision loop; `pkgd`'s `done`
/// announcement wakes it.
pub(super) fn step_launcher() {
    if !super::provisioning::done() || LAUNCHER.swap(true, Ordering::Relaxed) {
        return;
    }
    let cred = Cred::new(USER_UID, USER_GID, 0, 0, 0);
    let started = sys::spawnv(
        fhs::bin::MESSENGERCTL,
        &[fhs::bin::name(fhs::bin::MESSENGERCTL), "launch-core"],
        &[],
        Personality::Native,
        SpawnCred::As(cred),
    );
    match started {
        Ok(pid) => trace::line!(trace::Channel::Init, "WASI:LAUNCHER:PASS pid={pid}"),
        Err(errno) => {
            trace::line!(
                trace::Channel::Init,
                "WASI:LAUNCHER:FAIL errno={errno} the launcher was refused"
            );
            // No task slot or memory yet, while the apps' services come
            // up: the next pass of the loop tries again. Nothing is polled:
            // a slot or memory comes back when a child exits, and a child's
            // exit rings the loop's doorbell (`Doorbell::Child`).
            if errno == -errno::EAGAIN || errno == -errno::ENOMEM {
                LAUNCHER.store(false, Ordering::Relaxed);
            }
        }
    }
}
