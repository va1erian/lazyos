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
//! On the page's volume (stage WA4b2) the first app follows: the xui app
//! at `fhs::bin::XAPP`, a WASI program built from `xui-app`, started as
//! `user` with `--client` (a compositor client, as a desktop session
//! starts an app) and no preopen, since its package's manifest declares
//! no files (`INIT:WASI:APP:PASS pid=<n>`). Its window waits for `xuid` in
//! the kernel (the registry's `WaitFor`), so the order of the two starts
//! does not matter. The services volume carries no app: the spawn's
//! `ENOENT` is told as `INIT:WASI:APP:NONE`, not as a failure.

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
    start_app(cred);
}

/// Start the page volume's xui app as `user`, if the volume carries one.
fn start_app(cred: Cred) {
    let started = sys::spawnv_preopens(
        fhs::bin::XAPP,
        &[fhs::bin::name(fhs::bin::XAPP), "--client"],
        &[],
        Personality::Linux,
        SpawnCred::As(cred),
        None,
        &[],
    );
    match started {
        Ok(pid) => trace::line!(trace::Channel::Init, "WASI:APP:PASS pid={pid}"),
        Err(errno) if errno == -lazyos_sys::errno::ENOENT => trace::line!(
            trace::Channel::Init,
            "WASI:APP:NONE this volume carries no app"
        ),
        Err(errno) => trace::line!(
            trace::Channel::Init,
            "WASI:APP:FAIL errno={errno} the app was refused"
        ),
    }
}
