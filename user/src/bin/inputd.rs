//! `inputd` (`/system/bin/inputd`): the input policy service (`docs/input-plan.md`).
//!
//! The kernel raw event bus carries physical, HID-coded key edges and nothing
//! else. `inputd` is the only task holding `CAP_INPUT_RAW` and owns everything
//! that used to be hard-wired in the kernel: the keymap (compiled-in US and FR,
//! chosen by `confd` key `sys/input/layout`, or the logged-in user's own as
//! the compositor names it: `inputd/layoutsel.rs`), modifier and lock state, key
//! repeat, hotkeys and the resync after a `Dropped` marker. It also owns the
//! one cursor every pointing device moves (`docs/usb-hid-plan.md`), which it
//! reports to the compositor alone, and the gamepads (`docs/usb-gamepad-plan.md`),
//! whose events and state page go to the focused session. (Not `keyd`: that
//! is the secrets and crypto service.)
//!
//! Boot lines: `INPUTD:READY layout=<name>`; with `trace=1` every decoded
//! event is echoed as `INPUTD:KEY`/`INPUTD:TEXT` for scripted verification.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::vec::Vec;
use core::panic::PanicInfo;

use inputmap::{Output, PointerOut};
use lazyos_sys::msg::Doorbell;
use user::messenger::input as api;
use user::messenger::waitset::{EndpointSlot, Ready, WaitSet, HANGUP};
use user::messenger::{self, errno, registry, Error};
use user::sys;

#[path = "inputd/clientcalls.rs"]
mod clientcalls;
#[path = "inputd/config.rs"]
mod config;
#[path = "inputd/console.rs"]
mod console;
#[path = "inputd/delivery.rs"]
mod delivery;
#[path = "inputd/gamepad.rs"]
mod gamepad;
#[path = "inputd/grants.rs"]
mod grants;
#[path = "inputd/held.rs"]
mod held;
#[path = "inputd/hub.rs"]
mod hub;
#[path = "inputd/keypages.rs"]
mod keypages;
#[path = "inputd/layoutsel.rs"]
mod layoutsel;
#[path = "inputd/pointer.rs"]
mod pointer;
#[path = "inputd/secret.rs"]
mod secret;
#[path = "inputd/settle.rs"]
mod settle;
#[path = "inputd/shellchan.rs"]
mod shellchan;
#[path = "inputd/shellout.rs"]
mod shellout;
#[path = "inputd/shellserve.rs"]
mod shellserve;
#[path = "inputd/source.rs"]
mod source;
#[path = "inputd/trace.rs"]
mod trace;

use source::Item;

/// Longest park while nothing is due (PIT ticks, 100 Hz): the raw bus, the
/// endpoints and the layout watch all wake the loop themselves (its wait
/// set), so this is only a safety net.
const IDLE_TICKS: u64 = 1000;
/// Wait-set tokens.
const SERVER: u64 = 1;
const SHELL: u64 = 2;
const RAW: u64 = 3;
const LAYOUT: u64 = 4;
/// Park while a client's backlog waits for room (it has no doorbell).
const BACKLOG_TICKS: u64 = 2;

user::entry! {
    sys::write_str("inputd: input policy service\n");
    match run() {
        Ok(()) => sys::exit(0),
        Err(what) => {
            sys::write_str(&format!("inputd: fatal: {what}\n"));
            sys::exit(1)
        }
    }
}

fn run() -> Result<(), &'static str> {
    let mut hub = hub::Hub::new(config::default_layout());
    // Who is a pad is the kernel's to say: read its table before the bus is
    // opened and apply it at once, so pads already plugged in are known to the
    // first record. (A `SOURCE` record from before the open is not in the
    // ring.) A second read right after the open is held and applied in step
    // with the stream: it covers what changed between the first and the open.
    hub.gamepads.start();
    let mut source = source::Source::open().map_err(|_| "cannot open the raw input bus")?;
    hub.gamepads.opened();
    // One endpoint serves both interfaces. The loop parks on it, the raw
    // bus's doorbell, the compositor's channel and the layout watch in one
    // wait set, so a request is answered and a key or a pointer move handled
    // the moment it arrives (docs/performance-plan.md P1.3).
    let (published, server) = messenger::create_pair().map_err(|_| "no service channel")?;
    let interfaces = [api::INTERFACE, api::SHELL_INTERFACE];
    registry::register(api::NAME, &published, &interfaces, 0)
        .map_err(|_| "cannot register os.lazy.input.v1")?;
    registry::register(api::SHELL_NAME, &published, &interfaces, 0)
        .map_err(|_| "cannot register os.lazy.input.shell.v1")?;
    // Serving: the autostart waits for this before opening app windows, so an
    // app's one-shot input session open cannot race the registration above
    // (init.Ready, P7.3).
    user::messenger::services::init::notify_ready();
    let mut set = WaitSet::new().map_err(|_| "no wait set")?;
    set.add_endpoint(server, SERVER)
        .map_err(|_| "cannot wait on the service channel")?;
    let raw = set
        .add_doorbell(Doorbell::RawInput, RAW)
        .map_err(|_| "cannot wait on the raw input bus")?;
    let mut shell_slot = EndpointSlot::default();
    let mut config = config::Config::new();
    let mut trace = trace::Trace::from_args();
    let mut outputs: Vec<Output> = Vec::new();
    let mut pointer_outputs: Vec<PointerOut> = Vec::new();
    let mut buffer = alloc::vec![0u8; messenger::DEFAULT_BUFFER];
    let mut shell_buffer = alloc::vec![0u8; messenger::DEFAULT_BUFFER];
    user::trace::line!(
        user::trace::Channel::Inputd,
        "READY layout={} interfaces={:#x},{:#x}",
        hub.engine.layout().name(),
        api::INTERFACE,
        api::SHELL_INTERFACE
    );

    loop {
        if let Some(layout) = config.poll() {
            if hub.set_machine_layout(layout) {
                trace.layout(layout);
            }
        }
        let now = sys::clock();
        source.drain(|item| match item {
            Item::Key(raw) => hub.engine.feed(raw, now, &mut outputs),
            Item::Pointer(raw) => {
                hub.gamepads
                    .route(raw, &mut hub.pointer.engine, &mut pointer_outputs)
            }
            Item::Axis(raw) => hub.gamepads.axis(raw),
            Item::Source(raw) => hub.gamepads.source(raw),
            Item::Device {
                device,
                vendor,
                info,
            } => hub.gamepads.device(device, vendor, info),
            Item::Dropped { ts_ns, seq, lost } => {
                trace::dropped(seq, lost);
                hub.engine.resync(ts_ns, seq, &mut outputs);
                hub.pointer.engine.resync(ts_ns, seq, &mut pointer_outputs);
                hub.gamepads.dropped(ts_ns, seq);
            }
        });
        // The drain ran dry: a source table read during it covers everything
        // that was queued, so it applies now if no record reached it.
        hub.gamepads.settle();
        // One coalesced move per drain, after the edges it carried.
        hub.pointer.engine.flush(&mut pointer_outputs);
        trace.pointer(&pointer_outputs);
        hub.deliver_pointer(&pointer_outputs);
        pointer_outputs.clear();
        // Pads: edges went into the queue as they came, axes join it now.
        hub.gamepads.flush();
        trace.pads(&hub.gamepads.out);
        hub.deliver_pads();
        hub.engine.tick(now, &mut outputs);
        trace.outputs(&outputs, hub.secret.holds(hub.router.focused_session()));
        // Backlogs first, so this pass's keys queue behind older ones.
        hub.flush();
        hub.deliver_keys(&mut outputs, now);
        // The polled view follows the events just sent (I3).
        hub.publish_key_pages();
        hub.publish_pad_pages();
        // Evidence lines last, a bounded chunk at a time: the bus is never
        // left waiting on the serial port (issue #400).
        trace.flush();

        let idle = if hub.backlogged() {
            BACKLOG_TICKS
        } else {
            IDLE_TICKS
        };
        let wake = hub
            .engine
            .next_due()
            .into_iter()
            .chain(hub.keys_due())
            .chain(config.due())
            .fold(now + idle, u64::min)
            .max(now + 1);
        // Trace lines waiting: only look for work, never park (a `trace=1`
        // debug image), so they drain at the serial port's own pace.
        let mut wake = if trace.pending() { now } else { wake };
        // The compositor's private channel too (`shellchan.rs`).
        shell_slot.sync(&mut set, SHELL, hub.shell_endpoint());
        config.watch(&mut set, LAYOUT);
        let mut ready = [Ready::default(); 8];
        let count = match set.wait(&mut ready, Some(wake)) {
            Ok(count) => count,
            // Never spin on a refused wait: fall back to a receive timed
            // like the old poll, so keys on the bus still drain each pass.
            Err(_) => {
                ready[0] = Ready::default();
                ready[0].token = SERVER;
                wake = wake.min(now + BACKLOG_TICKS);
                1
            }
        };
        let mut request = false;
        for item in &ready[..count] {
            match item.token {
                SERVER => request = true,
                SHELL if item.events & HANGUP != 0 => shell_slot.hang_up(&mut set, SHELL),
                SHELL => {
                    shell_slot.live();
                    shellchan::serve(&mut hub, &mut shell_buffer);
                }
                // The drain at the top of the pass reads the records.
                RAW => {
                    let _ = lazyos_sys::msg::notify_take(raw);
                }
                LAYOUT => config.woke(),
                _ => {}
            }
        }
        if !request {
            continue;
        }
        // Ready means queued: this returns at once (the deadline only bounds
        // the fallback after a refused wait).
        match server.recv_with(&mut buffer, Some(wake)) {
            Ok(message) => {
                // Whatever the compositor sent before this request was even
                // queued (a surface noted before its client's `Open`) is
                // handled first.
                shellchan::serve(&mut hub, &mut shell_buffer);
                let reply = hub.handle(&message);
                if let Some(txn) = message.txn {
                    // A caller that gave up is not our problem.
                    let _ = server.reply(txn, &reply);
                }
            }
            Err(Error::Errno(code)) if code == -errno::ETIMEDOUT => {}
            Err(_) => {}
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys::exit(1)
}
