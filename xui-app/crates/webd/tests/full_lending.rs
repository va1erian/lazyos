//! Slots lent to WebKit's thread (`events::canvas`, `service::canvas`) under every interleaving of
//! frames, deltas, releases, re-attaches, resizes, `DetachSlots`, visibility and destruction a
//! client can cause. The one rule this holds: a slot webd has lent is a slot the client has attached
//! and is not reading, so the engine never writes memory the client was promised or took back.

#![cfg(not(feature = "host"))]

mod support;

use std::collections::BTreeMap;

use fuzzkit::{for_seeds, Rng};
use messenger_generated::os_lazy_webd_view_v1 as wire;
use support::full::{data_only, FEv, Fx, Via};
use support::origin;
use xui_webd::engine::EngineEvents;
use xui_webd::events::Pixels;
use xui_webd::ident::Origin;
use xui_webd::mem::Shared;

const FRAME_SLOTS: u32 = 3;

/// What the client knows: its attached frame slots, the ones it is reading, the view's size.
struct Client {
    view: u64,
    events: u64,
    size: (u32, u32),
    attached: BTreeMap<u32, Shared>,
    busy: Vec<u32>,
    /// Every buffer ever attached: kept alive so a stray write lands in a live vector the check sees
    /// rather than in freed memory.
    kept: Vec<Shared>,
    /// The fill values painted so far (never 0, the value of a fresh buffer).
    painted: Vec<u8>,
    next_fill: u8,
}

impl Client {
    fn fill(&mut self) -> u8 {
        self.next_fill = self.next_fill.wrapping_add(1).max(1);
        self.painted.push(self.next_fill);
        self.next_fill
    }

    fn attach(&mut self, fx: &mut Fx, app: Origin, slot: u32) {
        let (w, h) = self.size;
        let (outcome, shared) = fx.attach_slot(app, self.view, slot, (w * h * 4) as usize);
        self.kept.push(shared.clone());
        if outcome.is_ok() {
            self.attached.insert(slot, shared);
        }
    }

    fn attach_all(&mut self, fx: &mut Fx, app: Origin) {
        self.attached.clear();
        self.busy.clear();
        for slot in 0..FRAME_SLOTS {
            self.attach(fx, app, slot);
        }
    }
}

/// The rule, checked after every step.
fn check_lent(fx: &Fx, client: &Client, step: &str) {
    if let Some(slot) = fx.queue.lent(client.view) {
        let slot = slot as u32;
        assert!(
            client.attached.contains_key(&slot),
            "{step}: slot {slot} is lent but the client has not attached it"
        );
        assert!(
            !client.busy.contains(&slot),
            "{step}: slot {slot} is lent while the client reads it"
        );
    }
}

/// Read what arrived as a client does: a frame's slot is the client's until it releases it, and it
/// holds pixels that were painted (a write into a buffer since detached would leave zeros here).
fn read_news(fx: &mut Fx, client: &mut Client) {
    for event in fx.news(client.events) {
        let FEv::Frame(frame) = event else {
            continue;
        };
        let slot = frame.slot;
        if slot >= FRAME_SLOTS {
            continue;
        }
        let shared = client
            .attached
            .get(&slot)
            .unwrap_or_else(|| panic!("a frame in slot {slot}, which is not attached"));
        assert!(!client.busy.contains(&slot), "slot {slot} handed out twice");
        client.busy.push(slot);
        if frame.whole && (frame.width, frame.height) == client.size {
            let bytes = (frame.width * frame.height * 4) as usize;
            let data = shared.borrow();
            assert!(
                data[..bytes]
                    .iter()
                    .all(|byte| client.painted.contains(byte)),
                "a whole frame in slot {slot} holds pixels nobody painted"
            );
        }
    }
}

fn picture(w: u32, h: u32, fill: u8) -> Vec<u8> {
    vec![fill; (w * h * 4) as usize]
}

fn step(fx: &mut Fx, rng: &mut Rng, app: Origin, client: &mut Client, now: &mut u64) {
    let (w, h) = client.size;
    let view = client.view;
    match rng.below(10) {
        0 | 1 => {
            // A whole frame; now and then at a size the view no longer has.
            let (fw, fh) = if rng.one_in(6) { (w + 2, h) } else { (w, h) };
            let fill = client.fill();
            fx.queue.frame(
                view,
                Pixels::Rgba(&picture(fw, fh, fill)),
                fw as i32,
                fh as i32,
            );
        }
        2 => {
            let fill = client.fill();
            let rect = [0, rng.below(u64::from(h)) as i32, w as i32, 1];
            let shift = rng.one_in(2).then_some([0, 0, w as i32, h as i32, 0, -1]);
            let pixels = picture(w, h, fill);
            fx.queue.frame_delta(
                view,
                Pixels::Rgba(&pixels),
                w as i32,
                h as i32,
                shift,
                &[rect],
            );
        }
        3 | 4 => {
            *now += 1 + rng.below(40);
            fx.set_clock(1000 + *now);
            fx.pump(*now);
            read_news(fx, client);
        }
        5 => {
            if !client.busy.is_empty() {
                let at = rng.below(client.busy.len() as u64) as usize;
                let slot = client.busy.remove(at);
                fx.release_slot(app, view, slot).unwrap();
            }
        }
        6 => {
            // Attach over a slot (a new buffer for it): refused while the client reads it.
            let slot = rng.below(u64::from(FRAME_SLOTS)) as u32;
            if !client.busy.contains(&slot) {
                client.attach(fx, app, slot);
            }
        }
        7 => {
            let size = if rng.one_in(2) { (4, 4) } else { (6, 3) };
            fx.resize_view(app, view, size.0, size.1).unwrap();
            client.size = size;
            client.attach_all(fx, app);
        }
        8 => {
            fx.detach_slots(app, view).unwrap();
            client.attach_all(fx, app);
        }
        _ => {
            let body = wire::encode_set_visible_args(&wire::SetVisibleArgs {
                view,
                visible: !rng.one_in(3),
            })
            .unwrap();
            fx.call(app, wire::METHOD_SETVISIBLE, body).unwrap();
        }
    }
}

#[test]
fn a_lent_slot_is_always_one_the_client_attached_and_is_not_reading() {
    // Why: the engine writes a lent slot from WebKit's thread without asking the service; if the
    // service lent one the client was reading, or kept it lent across a detach, the client would
    // see a picture change under it or webd would write memory it no longer maps.
    for_seeds("webd_lending", |_, rng| {
        let mut fx = Fx::new("lending");
        let app = origin(7);
        let config = wire::ViewConfig {
            deltas: rng.one_in(2),
            ..data_only()
        };
        let (view, events) = fx.view(app, Via::View, config, 4, 4);
        let mut client = Client {
            view,
            events,
            size: (4, 4),
            attached: BTreeMap::new(),
            busy: Vec::new(),
            kept: Vec::new(),
            painted: Vec::new(),
            next_fill: 0,
        };
        client.attach_all(&mut fx, app);
        let mut now = 0;
        let mut lent_steps = 0;
        for i in 0..200 {
            step(&mut fx, rng, app, &mut client, &mut now);
            check_lent(&fx, &client, &format!("step {i}"));
            lent_steps += usize::from(fx.queue.lent(view).is_some());
        }
        assert!(lent_steps > 0, "the case never lent a slot");
        fx.destroy_view(app, view).unwrap();
        fx.pump(now + 1);
        assert_eq!(
            fx.queue.lent(view),
            None,
            "a destroyed view keeps no slot lent"
        );
        assert_eq!(fx.fabric.open_handles(), 0, "every slot was closed");
        assert_eq!(fx.fabric.double_closes(), 0);
        drop(client.kept);
    });
}
