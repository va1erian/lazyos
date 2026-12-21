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
//! The page's apps are not started here: `logind` shows the login screen
//! and opens LazyShell into the session (stage WA3b), and its Start menu
//! launches the core packages through `Launch` (`launch.rs`, `preopens.rs`).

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
