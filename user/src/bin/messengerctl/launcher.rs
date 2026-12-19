//! `messengerctl launch-core`: open every core app the image ships, through
//! `init`'s `Launch`, the call the start menu makes (stage WA4c of
//! docs/arch-abstraction-plan.md).
//!
//! The WebAssembly page has no session shell yet (that is WA3b), so `init`
//! starts this as `user` once `pkgd` provisioned the core packages
//! (`user/src/bin/init/wasi.rs`), in place of a person opening each app
//! from the menu. It lists the registry (`ListApps`) and asks for each app
//! the package manager installed from the image (`installed`, origin
//! `core`), in the order the registry lists them, into this task's own
//! session: `init` then stamps each with its package's label and, on WASI,
//! its preopens, exactly as for a launch from the menu. It never spawns an
//! app itself.
//!
//! Serial: `MSGCTL:LAUNCH:CORE:PASS app=<id> pid=<n>` per app,
//! `MSGCTL:LAUNCH:CORE:FAIL app=<id> <why>` for one `init` refused, and
//! `MSGCTL:LAUNCH:CORE:DONE launched=<n> failed=<n>` at the end.

use alloc::string::String;
use alloc::vec::Vec;
use user::messenger::client::Native;
use user::messenger::services::init::Client as InitClient;
use user::sys;
use user::trace;

/// What the registry calls an app the image ships (`AppInfo.origin`).
const CORE: &str = "core";

/// Launch every installed core app and exit. Its lines are the command's
/// result (`trace::print!`, as the rest of `messengerctl`'s): the page's
/// judge reads them whatever the trace mask.
pub(crate) fn launch_core() -> ! {
    let init = match InitClient::try_connect(Native) {
        Ok(init) => init,
        Err(error) => {
            trace::print!(
                trace::Channel::Msgctl,
                "LAUNCH:CORE:FAIL app=- init: {}",
                error.message()
            );
            sys::exit(1);
        }
    };
    let ids: Vec<String> = match init.list_apps() {
        Ok(apps) => apps
            .into_iter()
            .filter(|app| app.installed && app.origin == CORE)
            .map(|app| app.id)
            .collect(),
        Err(error) => {
            trace::print!(
                trace::Channel::Msgctl,
                "LAUNCH:CORE:FAIL app=- ListApps: {}",
                error.message()
            );
            sys::exit(1);
        }
    };
    let (mut launched, mut failed) = (0usize, 0usize);
    for id in &ids {
        match init.launch(id, "", 0) {
            Ok(result) => {
                launched += 1;
                trace::print!(
                    trace::Channel::Msgctl,
                    "LAUNCH:CORE:PASS app={id} pid={}",
                    result.pid
                );
            }
            Err(error) => {
                failed += 1;
                trace::print!(
                    trace::Channel::Msgctl,
                    "LAUNCH:CORE:FAIL app={id} {}",
                    error.message()
                );
            }
        }
    }
    trace::print!(
        trace::Channel::Msgctl,
        "LAUNCH:CORE:DONE launched={launched} failed={failed}"
    );
    sys::exit(if failed == 0 { 0 } else { 1 })
}
