//! `netd` (`/system/bin/netd`): the network stack service
//! (`docs/networking-plan.md`, stage N2).
//!
//! `netd` runs smoltcp (through `libs/netstack`) in an ordinary ring-3 process
//! with **no capabilities**: it holds no device authority and no DMA, it is the
//! only client of the NIC drivers (`os.lazy.net.nic.v1`, one per card), and it parses every
//! frame the network sends it, so a bug in a parser is a restart of this
//! process and never a compromise of the device. Under `init` it runs as the
//! `_netd` user.
//!
//! **One wait.** The loop has a single blocking call: its wait set, holding
//! the service endpoint and the kernel's `AF_INET` doorbell, with the deadline
//! smoltcp's `poll_delay` gives. The NIC driver's `Notify` messages are
//! posted into that same endpoint (the notify endpoint handed to it is a
//! handle to this one), so client calls, NIC wake-ups, Linux programs'
//! socket activity and timers all come through one place. A `Ping` call is
//! parked and answered when the result is in.
//!
//! **Several cards.** The cards are the `os.lazy.net.nic/<ifname>` names in the
//! registry (`ports.rs`), appearing and vanishing at run time; each gets an
//! interface in a `netstack::Net` (`eth0`, `eth1`, ...), which picks the
//! interface for a connection, a datagram, a ping or a lookup by route and
//! metric (docs/wifi-prerequisites-plan.md section 3.1).
//!
//! **State** lives on retained topics (`system/net/<if>/addr`,
//! `system/net/interfaces`, `system/events/network/up`); `confd` supplies the
//! configuration under `sys/net/<if>/` (DHCP by default) and is a soft
//! dependency.
//!
//! Boot evidence (`demo=1`): `NETD:ADDR ...` when DHCP completes, then
//! `netctl`, `ping`, a hostile-input probe and a soak run as real clients. The
//! host side (`tools/net/run.py --netd`) judges the packet capture, never these
//! markers.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::vec;
use core::panic::PanicInfo;
use user::trace;

use netstack::Net;
use user::messenger::net::wire as nic_wire;
use user::messenger::netsock as sock_api;
use user::messenger::netstack::{self as api};
use user::messenger::waitset::{Doorbell, Ready, WaitSet, HANGUP};
use user::messenger::{self, registry, Error as MsgError};
use user::sys;

#[path = "netd/config.rs"]
mod config;
#[path = "netd/inet.rs"]
mod inet;
#[path = "netd/lists.rs"]
mod lists;
#[path = "netd/nic.rs"]
mod nic;
#[path = "netd/owners.rs"]
mod owners;
#[path = "netd/parked.rs"]
mod parked;
#[path = "netd/ports.rs"]
mod ports;
#[path = "netd/publish.rs"]
mod publish;
#[path = "netd/resolve.rs"]
mod resolve;
#[path = "netd/resolvfile.rs"]
mod resolvfile;
#[path = "netd/service.rs"]
mod service;
#[path = "netd/sock.rs"]
mod sock;

use nic::DRIVER_INTERFACE;
use service::Netd;

/// The registered service name.
const NAME: &str = api::NAME;

/// Longest park in the loop with nothing scheduled, ticks.
const IDLE_TICKS: u64 = 100;
/// Ticks the demo waits for an address before starting its clients anyway.
const DEMO_ADDRESS_TICKS: u64 = 2000;
/// Longest park while a `demo=1` client runs: its exit sends no message, so
/// the loop looks for it this often to start the next one without a gap.
const DEMO_REAP_TICKS: u64 = 2;

/// The clients `demo=1` runs, one after another. See `netctl.rs`, `ping.rs`,
/// `nslookup.rs` and `nc.rs`. The socket clients talk to the harness's echo
/// servers on the gateway (`tools/net/run.py`): TCP 47771, UDP 47772, an FTP
/// server on 47780, and a guest listener on 47773 the harness reaches through
/// a port forward. Each is `(Linux personality, program, arguments)`.
const DEMO_CLIENTS: [(bool, &str, &[&str]); 14] = [
    (false, fhs::bin::NETCTL, &[]),
    (false, fhs::bin::PING, &["10.0.2.2", "4"]),
    (false, fhs::bin::NETCTL, &["probe=1"]),
    (false, fhs::bin::NETCTL, &["soak=40"]),
    (false, fhs::bin::NSLOOKUP, &["localhost"]),
    // The text is one `argv` item; `nc` reads its arguments joined.
    (
        false,
        fhs::bin::NC,
        &["-x", "10.0.2.2", "47771", "hello from lazyos"],
    ),
    (
        false,
        fhs::bin::NC,
        &["-x", "-g", "200000", "10.0.2.2", "47771"],
    ),
    (
        false,
        fhs::bin::NC,
        &["-x", "-u", "10.0.2.2", "47772", "a datagram"],
    ),
    (false, fhs::bin::NETCTL, &["sockprobe=1"]),
    (false, fhs::bin::NETCTL, &["socksoak=40"]),
    (
        false,
        fhs::bin::FTP,
        &[
            "10.0.2.2:47780",
            "user=lazy",
            "pass=os",
            "pwd ; cd pub ; cd / ; ls ; get hello.txt ! ; get big.bin ! ; \
             put -g 150000 up.bin ; size up.bin ; get up.bin ! ; quit",
        ],
    ),
    (false, fhs::bin::NC, &["-l", "-x", "-w", "20", "47773"]),
    (false, fhs::bin::NETCTL, &["sockets"]),
    // A Linux `std::net` program over the kernel's `AF_INET` shim (stage N5),
    // when the image has the fixture; it listens on 47774 for the harness.
    (true, fhs::bin::NETFIX, &[]),
];

struct Args {
    demo: bool,
    /// Runs only the `netfix` fixture, the last client: `tools/lazyvm/run.py --net`
    /// puts its own program there to get a network without the evidence clients.
    fixture: bool,
}

impl Args {
    fn from_service() -> Args {
        let mut buffer = [0u8; 128];
        let len = sys::service_args(&mut buffer).min(buffer.len());
        let text = core::str::from_utf8(&buffer[..len]).unwrap_or("");
        Args {
            demo: text.split_whitespace().any(|part| part == "demo=1"),
            fixture: text.split_whitespace().any(|part| part == "fixture=1"),
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    sys::write_str("netd: network stack\n");
    // The identity the kernel stamped on this task: `_netd` with no
    // capabilities under `init`, root when the kernel boots it directly.
    match sys::cred_get(None) {
        Ok(cred) => trace::line!(
            trace::Channel::Netd,
            "CRED uid={} caps={:#x}",
            cred.uid,
            cred.caps
        ),
        Err(errno) => trace::line!(trace::Channel::Netd, "CRED unavailable (errno {errno})"),
    }
    let args = Args::from_service();
    match run(&args) {
        Ok(()) => sys::exit(0),
        Err(message) => {
            trace::line!(trace::Channel::Netd, "FAIL {message}");
            sys::exit(1)
        }
    }
}

/// Eight random bytes for smoltcp's sequence numbers and transaction ids,
/// from the kernel CSPRNG (native syscall 26).
fn seed() -> Result<u64, alloc::string::String> {
    let mut bytes = [0u8; 8];
    sys::random(&mut bytes).map_err(|code| format!("no entropy (errno {})", -code))?;
    Ok(u64::from_le_bytes(bytes))
}

fn run(args: &Args) -> Result<(), alloc::string::String> {
    let mut config = config::Config::load();
    let fail = |error: MsgError| alloc::string::String::from(error.message());
    let (published, server) = messenger::create_pair().map_err(fail)?;
    registry::register(NAME, &published, &[api::INTERFACE, sock_api::INTERFACE], 0)
        .map_err(fail)?;
    trace::line!(
        trace::Channel::Netd,
        "READY name={NAME} interface={:#x}",
        api::INTERFACE
    );

    let mut netd = Netd::new(Net::new(seed()?));
    let mut next_refresh = sys::clock() + config::REFRESH_TICKS;
    let started = sys::clock();
    let mut next_demo = match (args.demo, args.fixture) {
        (true, _) => 0,
        (false, true) => DEMO_CLIENTS.len() - 1,
        (false, false) => DEMO_CLIENTS.len(),
    };
    let mut demo_child: Option<u64> = None;
    let mut resolv = resolvfile::ResolvFile::new();
    // One receive buffer for the life of the service (per-call buffers of the
    // bump region are never reclaimed). Room for a full 16 KiB `Send` and its
    // framing.
    let mut buffer = vec![0u8; sock_api::MAX_CHUNK + 4096];
    let mut next_sweep = sys::clock() + sock::SWEEP_TICKS;
    let mut waits = WaitSet::of(&[server], &[]).map_err(fail)?;

    loop {
        let tick = sys::clock();
        let now_ms = sys::monotonic_ms() as i64;

        // The cards: find them, give each an interface, attach the rings,
        // and rebuild an attachment when asked to, when the ring broke, or
        // when the driver went quiet.
        let rebuild = core::mem::take(&mut netd.reattach);
        netd.ports.scan(&mut netd.net, &mut config, tick);
        netd.ports
            .maintain(&mut netd.net, seed_or_clock, tick, now_ms, rebuild);

        // The work: the stack, the answers it produced, what it announces.
        netd.net.poll(now_ms);
        netd.finish_pings(&server);
        netd.finish_lookups(&server);
        netd.service_parked(&server, now_ms);
        let inet_moved = netd.inet.pump(&mut netd.net, tick, now_ms);
        for (txn, parcel) in core::mem::take(&mut netd.outbox) {
            let _ = server.reply_or_drop(txn, &parcel);
        }
        // A client that exited leaves its sockets behind; take them back.
        if tick >= next_sweep {
            next_sweep = tick + sock::SWEEP_TICKS;
            if netd.net.socket_open_count() > 0 {
                netd.sweep_owners(tick, now_ms);
            }
        }
        netd.publish_if_changed();
        resolv.sync(&netd.net.dns_servers(), tick);
        // Tell the drivers about frames queued for them and ask each to wake
        // us, then look once more so a frame that landed in between is not
        // missed.
        let pending = netd.ports.pump(&mut netd.net);

        if tick >= next_refresh {
            next_refresh = tick + config::REFRESH_TICKS;
            netd.ports.refresh_config(&mut netd.net, &mut config);
        }
        run_demo(
            &netd,
            &mut demo_child,
            &mut next_demo,
            tick.saturating_sub(started) >= DEMO_ADDRESS_TICKS,
        );

        // The single wait.
        let mut wait = match netd.net.poll_delay_ms(now_ms) {
            Some(ms) => ms.div_ceil(10).min(IDLE_TICKS),
            None => IDLE_TICKS,
        };
        if let Some(ms) = netd.parked_delay_ms(now_ms) {
            wait = wait.min(ms.div_ceil(10));
        }
        if netd.net.socket_open_count() > 0 {
            wait = wait.min(next_sweep.saturating_sub(tick));
        }
        if demo_child.is_some() {
            wait = wait.min(DEMO_REAP_TICKS);
        }
        if inet_moved {
            wait = 0;
        }
        // Park on the endpoint and, once attached, the kernel's `AF_INET`
        // doorbell (an application wrote, read, closed or asked for
        // something), so neither a client nor a Linux socket waits for a
        // timer (docs/performance-plan.md P4.1).
        follow_inet(&mut waits, &mut netd.inet, tick);
        let ready = if pending || wait == 0 {
            1
        } else {
            let mut found = [Ready::default(); 2];
            let count = waits.wait(&mut found, Some(tick + wait)).map_err(fail)?;
            let mut mask = 0;
            for item in &found[..count] {
                if item.token == INET && item.events & HANGUP != 0 {
                    // Another stack attached to the AF_INET table: the kernel
                    // hung this doorbell up. Stop serving it (the pump
                    // attaches again later, as after any loss).
                    waits.remove_doorbell(INET);
                    netd.inet.lost(tick);
                } else if item.token == INET {
                    waits.take_doorbell(INET);
                }
                mask |= 1 << item.token;
            }
            mask
        };
        let received = if ready & 1 != 0 {
            server.poll_recv_with(&mut buffer)
        } else {
            Ok(None)
        };
        let message = match received {
            Ok(message) => message,
            Err(error) => return Err(fail(error)),
        };
        let Some(message) = message else { continue };

        if message.interface_id() == DRIVER_INTERFACE {
            // Only a driver identity speaks for a card: anyone can send to
            // this endpoint, and a forged keep-alive would hold a dead
            // driver's rings open.
            let caller = message.caller();
            if !netpolicy::may_register_nic_name(caller.uid, caller.label_id, caller.session) {
                continue;
            }
            // A link change is worth a look at the card; everything else in a
            // notice is only a reason to run the loop again.
            let mut link_change = false;
            if message.method() == nic_wire::METHOD_NOTIFY {
                if let Ok(args) = nic_wire::decode_notify_args(&message.parcel.body) {
                    link_change = args.events & ports::LINK_CHANGE != 0;
                }
            }
            netd.ports
                .heard(&mut netd.net, message.sender, link_change, sys::clock());
            continue;
        }
        let reply = netd.dispatch(&message, sys::monotonic_ms() as i64);
        // A one-way message has nobody to answer, and a parked call is
        // answered later.
        if let (Some(txn), Some(reply)) = (message.txn, reply) {
            server.reply_or_drop(txn, &reply).map_err(fail)?;
        }
    }
}

/// A seed for a new interface's stack: the kernel CSPRNG, or the clock if it
/// fails (a seed only spreads sequence numbers and ports).
fn seed_or_clock() -> u64 {
    seed().unwrap_or_else(|_| sys::clock())
}

/// `52:54:00:12:34:56`.
fn mac_text(mac: &[u8; 6]) -> alloc::string::String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Start the evidence clients one at a time once there is an address (or
/// after a generous wait) and reap them.
fn run_demo(netd: &Netd, child: &mut Option<u64>, next: &mut usize, waited_enough: bool) {
    if child.is_some() {
        if let Some((pid, status)) = sys::wait(sys::clock()) {
            trace::line!(trace::Channel::Netd, "DEMO:EXIT pid={pid} status={status}");
            *child = None;
        }
    } else if *next < DEMO_CLIENTS.len()
        && (netd
            .net
            .units()
            .any(|(_, u)| u.stack.state().addr.is_some())
            || waited_enough)
    {
        let (linux, program, args) = DEMO_CLIENTS[*next];
        let pid = if linux {
            sys::spawn_linux(program, args)
        } else {
            sys::spawn_native(program, args)
        };
        match pid {
            Some(pid) => trace::line!(trace::Channel::Netd, "DEMO:SPAWN pid={pid}"),
            None => trace::line!(trace::Channel::Netd, "DEMO:SPAWN failed (client missing?)"),
        }
        *child = pid;
        // A client that cannot start ends the sequence: the harness then
        // reports the missing marker instead of waiting for a later one.
        *next = if pid.is_some() {
            *next + 1
        } else {
            DEMO_CLIENTS.len()
        };
    }
}

/// The wait-set token of the `AF_INET` doorbell (the server is token 0).
const INET: u64 = 1;

/// Hold the `AF_INET` doorbell exactly while the pump is attached; a
/// doorbell the kernel will not open (another stack is the owner now) is a
/// loss.
fn follow_inet(waits: &mut WaitSet, inet: &mut inet::Inet, tick: u64) {
    if inet.attached() == waits.has_doorbell(INET) {
        return;
    }
    if !inet.attached() {
        waits.remove_doorbell(INET);
    } else if waits.add_doorbell(Doorbell::Inet, INET).is_err() {
        inet.lost(tick);
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys::exit(1)
}
