//! `netdrv` (`/system/bin/netdrv`): the NIC userspace driver
//! (`docs/networking-plan.md`, stage N1; driver stages D5 and D7).
//!
//! The driver is an ordinary ring-3 program. It claims a NIC through the
//! device syscall (23), maps its BARs, allocates one DMA block for its rings
//! and every packet slot, and serves `os.lazy.net.nic.v1` (`idl/net.midl`)
//! under `os.lazy.net.nic/<ifname>` ([`api::service_name`]). Two cards, one engine: a virtio-net function through
//! the transport in `libs/virtio` and the wire definitions in `libs/virtio-net`,
//! or an Intel 8254x (QEMU's `e1000`) through `libs/e1000`, both under the
//! host-tested core in `libs/nicdrv` (issue #497: the second card needed no new
//! `dev_*` op). One client attaches two frame rings and a notify endpoint, and
//! the driver copies frames between those rings and its own DMA slots,
//! dropping and counting anything outside the frame-length policy. The driver
//! never parses a payload.
//!
//! `devd` starts it with `dev=<id>`, the device it matched, and `ifname=<name>`,
//! the interface name it gave the card (`eth0`, `eth1`, ... in enumeration
//! order; one driver instance per card). Without them (the kernel booting it
//! directly) it takes the first card it knows and calls it `eth0`.
//!
//! Interrupts: the claim names the service endpoint, so the kernel's interrupt
//! messages and client calls arrive in the one receive loop. The line may be
//! shared with the polled virtio-blk, so the claim opts in to sharing; a line
//! that is not routable (or `irq_mode=poll`) falls back to polling.
//!
//! Boot evidence (`demo=1`):
//!
//! 1. `NETDRV:CARD` describes the device;
//! 2. the driver broadcasts an ARP request for the gateway *through its own
//!    engine* and prints `NET:NIC:PASS` once the reply arrived, then
//!    `NET:IRQ:PASS delivered=N` (or `NETDRV:IRQ:POLLING`);
//! 3. it registers the service (`NETDRV:READY`) and spawns `nicctl`, real
//!    clients: info, an ARP exchange, a hostile-input probe and a soak.
//!
//! The host side (`tools/net/run.py`, `--nic e1000` for the 8254x) captures
//! the wire with QEMU's `filter-dump`, so the markers alone are never the proof.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use core::panic::PanicInfo;
use user::trace;

use user::central;
use user::messenger::net::{self as api, wire};
use user::messenger::{self, registry, Endpoint, Error as MsgError};
use user::sys;
use virtio_net::settings::Settings;

#[path = "netdrv/card.rs"]
mod card;
#[path = "netdrv/config.rs"]
mod config;
#[path = "netdrv/device.rs"]
mod device;
#[path = "netdrv/dma.rs"]
mod dma;
#[path = "netdrv/e1000_card.rs"]
mod e1000_card;
#[path = "netdrv/error.rs"]
mod error;
#[path = "netdrv/rings.rs"]
mod rings;
#[path = "netdrv/rtl8168_card.rs"]
mod rtl8168_card;
#[path = "netdrv/selftest.rs"]
mod selftest;
#[path = "netdrv/service.rs"]
mod service;
#[path = "netdrv/virtio_card.rs"]
mod virtio_card;

use card::Card;
use error::Error;
use service::Service;

/// The evidence clients `demo=1` runs, one after another, once the service is
/// up. See `user/src/bin/nicctl.rs`.
const DEMO_CLIENTS: [(&str, &[&str]); 4] = [
    (fhs::bin::NICCTL, &[]),
    (fhs::bin::NICCTL, &["arp"]),
    (fhs::bin::NICCTL, &["probe=1"]),
    (fhs::bin::NICCTL, &["soak=40"]),
];

/// Ticks the self-test waits for an interrupt message after its exchange.
const SETTLE_TICKS: u32 = 30;

/// Longest park in the serve loop with interrupts armed. Nothing needs a
/// timer then (docs/performance-plan.md P4.5): a received frame or a
/// finished transmit raises the line, the client's frames come with a kick,
/// and the transmit pump only stops early on a full device ring, whose
/// completions interrupt. The timeout only paces the link poll, the
/// client's keep-alive and the configuration refresh.
const IDLE_TICKS: u64 = 20;
/// Park while a `demo=1` evidence client runs: a child's exit sends no
/// message, so the loop looks for it this often to reap it and start the
/// next one without a gap (the harness's sequence keeps its old pace).
const DEMO_REAP_TICKS: u64 = 2;

struct Args {
    /// Run the ARP self-test and then the evidence clients.
    demo: bool,
    /// Run the ARP self-test only (`netd` holds the one attachment, so no
    /// client can attach); implied by `demo`.
    selftest: bool,
    /// `irq=poll`: never arm the interrupt line, whatever `confd` says.
    poll: bool,
    /// `dev=<id>`: the device `devd` matched this driver to.
    dev: Option<u64>,
    /// `ifname=<name>`: the interface name `devd` gave the card; the service
    /// is registered as `os.lazy.net.nic/<name>`. Booted without one (the
    /// kernel starting the driver directly), the card is `eth0`.
    ifname: String,
}

impl Args {
    fn from_service() -> Args {
        let mut buffer = [0u8; 128];
        let len = sys::service_args(&mut buffer).min(buffer.len());
        let text = core::str::from_utf8(&buffer[..len]).unwrap_or("");
        let has = |word: &str| text.split_whitespace().any(|part| part == word);
        Args {
            demo: has("demo=1"),
            selftest: has("demo=1") || has("selftest=1"),
            poll: has("irq=poll"),
            dev: text
                .split_whitespace()
                .find_map(|part| part.strip_prefix("dev="))
                .and_then(|id| id.parse().ok()),
            ifname: text
                .split_whitespace()
                .find_map(|part| part.strip_prefix("ifname="))
                .filter(|name| devmatch::valid_ifname(name))
                .map_or_else(|| String::from("eth0"), String::from),
        }
    }
}

/// `52:54:00:12:34:56`.
fn mac_text(mac: &[u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    sys::write_str("netdrv: NIC driver (virtio-net, Intel 8254x, Realtek RTL8168)\n");
    // The identity the kernel stamped on this task: `_net` with only
    // `CAP_DEV_CLAIM` under `init`, root when the kernel boots it directly.
    match sys::cred_get(None) {
        Ok(cred) => trace::line!(
            trace::Channel::Netdrv,
            "CRED uid={} caps={:#x}",
            cred.uid,
            cred.caps
        ),
        Err(errno) => trace::line!(trace::Channel::Netdrv, "CRED unavailable (errno {errno})"),
    }
    let mut args = Args::from_service();
    match run(&mut args) {
        Ok(()) => sys::exit(0),
        Err(Error::Unsupported(reason)) => {
            // A device this driver cannot drive will not become drivable by a
            // restart: say so once and park, as for no device.
            trace::line!(trace::Channel::Netdrv, "UNSUPPORTED {reason}");
            idle()
        }
        Err(Error::NoDevice) => {
            trace::line!(
                trace::Channel::Netdrv,
                "NODEV no supported NIC on this machine"
            );
            idle()
        }
        Err(error) => {
            trace::line!(trace::Channel::Net, "NIC:FAIL {}", error.describe());
            sys::exit(1)
        }
    }
}

/// With no device there is nothing to serve, and exiting would make a
/// supervisor restart a driver that can only fail the same way again: park
/// quietly instead.
fn idle() -> ! {
    loop {
        let _ = sys::wait(sys::clock() + 6000);
    }
}

/// The simulated radio's air card (`LAZYOS_WIFI_SIM=1` images only): the
/// card the harness gave [`netpolicy::SIM_AIR_MAC`] is served as
/// `os.lazy.net.nic/air0`, which `netd` leaves to `wifisim`
/// (docs/wifi-prerequisites-plan.md section 3.6), whatever `eth` name `devd`
/// counted it as.
#[cfg(lazyos_wifi_sim)]
fn air_card(mac: [u8; 6]) -> bool {
    mac == netpolicy::SIM_AIR_MAC
}

#[cfg(not(lazyos_wifi_sim))]
fn air_card(_mac: [u8; 6]) -> bool {
    false
}

fn run(args: &mut Args) -> Result<(), Error> {
    let (row, kind) = device::find(args.dev)?;
    let (mut config, mut settings) = config::Config::load(config::prefix(kind));
    if args.poll {
        settings.irq_mode = virtio_net::settings::IrqMode::Poll;
    }
    let fail = |error: MsgError| Error::Messenger(error.message());
    let (published, server) = messenger::create_pair().map_err(fail)?;
    let mut card = Card::open(&settings, row, kind)?;
    trace::line!(
        trace::Channel::Netdrv,
        "CARD model={} device={} mac={} link={} mtu={} rx_entries={} tx_entries={} irq={}",
        card.model,
        row.id,
        mac_text(&card.engine.mac()),
        card.engine.link(),
        card.mtu,
        card.queue_sizes.0,
        card.queue_sizes.1,
        if card.irq_armed() { "armed" } else { "polling" }
    );
    if air_card(card.engine.mac()) {
        args.ifname = String::from(netpolicy::SIM_AIR_IFNAME);
        // Nothing answers ARP on the air: no self-test, no evidence clients.
        args.selftest = false;
        args.demo = false;
        trace::line!(trace::Channel::Netdrv, "AIR ifname={}", args.ifname);
    }
    if args.selftest {
        // Boot evidence (issue #481): `_net` cannot claim another class.
        user::dev::inspect::cross_class_probe("net");
        selftest_and_report(&mut card, &server);
    }
    let name = api::service_name(&args.ifname);
    registry::register(&name, &published, &[api::INTERFACE], 0).map_err(fail)?;
    trace::line!(
        trace::Channel::Netdrv,
        "READY name={name} interface={:#x}",
        api::INTERFACE
    );
    // Unreadable credentials leave no "own uid": then only `_netd` (or
    // `_wifisim` on the air, or root) may own the card.
    let own_uid = sys::cred_get(None).map_or(u32::MAX, |cred| cred.uid);
    let service = Service::new(card, &args.ifname, own_uid);
    serve(service, &server, &mut config, settings, args)
}

/// Run the ARP self-test and print its verdict and the interrupt evidence.
fn selftest_and_report(card: &mut Card, server: &Endpoint) {
    match selftest::run(card, server) {
        Ok(()) => {}
        Err(error) => trace::line!(trace::Channel::Net, "NIC:FAIL {}", error.describe()),
    }
    // Interrupt evidence: when the line was armed, the exchange must have
    // raised interrupts; an unroutable line just means polling alone. The
    // reply can be found by polling before its interrupt message has been
    // read, so give the message a few ticks to arrive.
    for _ in 0..SETTLE_TICKS {
        if !card.irq_armed() || card.engine.stats().interrupts > 0 {
            break;
        }
        wait_event(card, server);
    }
    let delivered = card.engine.stats().interrupts;
    match (card.irq_armed(), delivered) {
        (false, _) => {
            trace::line!(
                trace::Channel::Netdrv,
                "IRQ:POLLING line not routable or disabled, polling only"
            )
        }
        (true, 0) => trace::line!(
            trace::Channel::Net,
            "IRQ:FAIL armed but no interrupt arrived"
        ),
        (true, n) => trace::line!(trace::Channel::Net, "IRQ:PASS delivered={n}"),
    }
}

/// Wait up to one tick for an interrupt and handle what arrived. Used while no
/// client can be calling yet (the self-test).
fn wait_event(card: &mut Card, server: &Endpoint) {
    park_on(card, server, sys::clock() + 1);
    card.drain_interrupts();
}

/// Park until the service endpoint or the card's interrupt channel has
/// something, or `deadline` (ticks) passes.
fn park_on(card: &mut Card, server: &Endpoint, deadline: u64) {
    let parked = match card.irq_channel() {
        Some(irq) => card.waits.wait(&[*server, irq], Some(deadline)),
        None => card.waits.wait(&[*server], Some(deadline)),
    };
    // Never spin on a refused set: sit the deadline out.
    if parked.is_err() {
        sys::sleep_ns(deadline.saturating_sub(sys::clock()) * sys::TICK_NS);
    }
}

/// Publish the retained link topic under the card's interface name (two cards
/// of one model share `card.name`), connecting to the broker on first use;
/// whether the broker took it (the caller tries again on its refresh tick,
/// since the link may never change again to give it another chance).
fn publish_link(bus: &mut Option<central::Bus>, service: &Service, ifname: &str) -> bool {
    if bus.is_none() {
        *bus = central::Bus::connect().ok();
    }
    let Some(broker) = bus.as_mut() else {
        return false;
    };
    let event = wire::LinkEvent {
        up: service.card.engine.link(),
        changes: service.card.engine.stats().link_changes,
    };
    if wire::publish_system_net_link(broker, ifname, &event).is_ok() {
        return true;
    }
    // A broker that went away is looked up again next time.
    *bus = None;
    false
}

/// Serve `os.lazy.net.nic.v1` for the life of the driver.
fn serve(
    mut service: Service,
    server: &Endpoint,
    config: &mut config::Config,
    mut settings: Settings,
    args: &Args,
) -> Result<(), Error> {
    let fail = |error: MsgError| Error::Messenger(error.message());
    let mut bus = None;
    let mut link_published = publish_link(&mut bus, &service, &args.ifname);
    let mut published_changes = service.card.engine.stats().link_changes;
    let poll_ticks = u64::from(settings.poll_interval_ms).div_ceil(10).max(1);
    let irq = service.card.irq_armed();
    let mut next_refresh = sys::clock() + config::REFRESH_TICKS;
    let mut next_demo = if args.demo { 0 } else { DEMO_CLIENTS.len() };
    let mut demo_child: Option<u64> = None;
    // One receive buffer for the life of the service (per-call buffers of the
    // bump region are never reclaimed).
    let mut buffer = vec![0u8; messenger::DEFAULT_BUFFER];
    let mut dropped = 0u64;
    loop {
        let park = match (irq, next_demo < DEMO_CLIENTS.len() || demo_child.is_some()) {
            (true, false) => IDLE_TICKS,
            (true, true) => DEMO_REAP_TICKS,
            (false, _) => poll_ticks,
        };
        park_on(&mut service.card, server, sys::clock() + park);
        service.card.drain_interrupts();
        match server.poll_recv_with(&mut buffer) {
            Ok(None) => {}
            Ok(Some(message)) => {
                let reply = service.dispatch(&message);
                if let Some(txn) = message.txn {
                    server.reply_or_drop(txn, &reply).map_err(fail)?;
                }
            }
            // One bad message, not a broken endpoint: a parcel that does not
            // decode cannot be answered; its sender's deadline ends the wait.
            // (A request bigger than the buffer never gets here: the receive
            // itself drops it.) Exiting here would let anyone who can resolve
            // the card take it down.
            Err(MsgError::Parcel(_)) => dropped = note_dropped(dropped, "malformed"),
            Err(error) => return Err(fail(error)),
        }
        service.housekeeping()?;
        let changes = service.card.engine.stats().link_changes;
        if changes != published_changes {
            published_changes = changes;
            link_published = publish_link(&mut bus, &service, &args.ifname);
        }
        if sys::clock() >= next_refresh {
            next_refresh = sys::clock() + config::REFRESH_TICKS;
            if !link_published {
                link_published = publish_link(&mut bus, &service, &args.ifname);
            }
            if let Some(mut new) = config.refresh() {
                // The command-line override outranks `confd`, so it never
                // looks like a setting change.
                if args.poll {
                    new.irq_mode = virtio_net::settings::IrqMode::Poll;
                }
                if settings.needs_restart(&new) {
                    trace::line!(
                        trace::Channel::Netdrv,
                        "RESTART a restart-class setting changed"
                    );
                    return Ok(());
                }
                service
                    .card
                    .engine
                    .set_max_frame(usize::from(new.mtu) + virtio_net::ETH_HEADER);
                settings = new;
            }
        }
        run_demo(&mut demo_child, &mut next_demo);
    }
}

/// Count a request dropped unread and say so at powers of two (a flood
/// cannot flood the log); the new count.
fn note_dropped(dropped: u64, why: &str) -> u64 {
    let dropped = dropped.saturating_add(1);
    if dropped.is_power_of_two() {
        trace::line!(
            trace::Channel::Netdrv,
            "DROPPED {why} request, {dropped} dropped in all"
        );
    }
    dropped
}

/// Start the evidence clients one at a time and reap them.
fn run_demo(child: &mut Option<u64>, next: &mut usize) {
    if child.is_some() {
        if let Some((pid, status)) = sys::wait(sys::clock()) {
            trace::line!(
                trace::Channel::Netdrv,
                "DEMO:EXIT pid={pid} status={status}"
            );
            *child = None;
        }
    } else if *next < DEMO_CLIENTS.len() {
        let (program, args) = DEMO_CLIENTS[*next];
        let pid = sys::spawn_native(program, args);
        match pid {
            Some(pid) => trace::line!(trace::Channel::Netdrv, "DEMO:SPAWN pid={pid}"),
            None => trace::line!(
                trace::Channel::Netdrv,
                "DEMO:SPAWN failed ({} missing?)",
                fhs::bin::NICCTL
            ),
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

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys::exit(1)
}
