//! What the compositor's loop parks on (issue #1047, E4): one wait set, kept
//! for the compositor's life, holding the request endpoint, `inputd`'s event
//! endpoints, the kernel's display-key doorbell and the notifications of the
//! feeds (theme, keyboard layout, power, logins). A change of theme or a
//! shutdown reaches the screen the moment it is published, and an idle
//! compositor wakes once a second (the dead-client probe) instead of ten
//! times to look at its feeds.

use user::messenger::waitset::{EndpointSlot, Ready, WaitSet, HANGUP};
use user::messenger::Endpoint;
use user::sys;

use super::compositor::Compositor;
use super::reap::PROBE_INTERVAL_TICKS;

const SERVER: u64 = 1;
const INPUT: u64 = 2;
const PROMPT: u64 = 3;
const KEYS: u64 = 4;
pub(super) const THEME: u64 = 5;
pub(super) const USER_THEME: u64 = 6;
pub(super) const LAYOUT: u64 = 7;
pub(super) const POWER: u64 = 8;
pub(super) const LOGIN: u64 = 9;

/// The park while something animates: the open zoom (a frame per pass is
/// paced by its own one tick), the placeholder spinner, the busy cursor.
const ANIM_TICKS: u64 = 10;

pub(super) struct Sources {
    set: WaitSet,
    /// The display-key doorbell's wait end, whose word a wake takes.
    keys: Option<u64>,
    /// `inputd`'s event endpoints, which change when it restarts.
    input: EndpointSlot,
    prompt: EndpointSlot,
}

/// What woke a park.
#[derive(Default)]
pub(super) struct Woke {
    /// A request is queued on the server endpoint.
    pub request: bool,
}

impl Sources {
    pub(super) fn new(server: Endpoint) -> user::messenger::Result<Sources> {
        let mut set = WaitSet::new()?;
        set.add_endpoint(server, SERVER)?;
        // Without it, keys on the kernel queue wait for the next pass.
        let keys = set
            .add_doorbell(lazyos_sys::msg::Doorbell::DisplayKeys, KEYS)
            .ok();
        Ok(Sources {
            set,
            keys,
            input: EndpointSlot::default(),
            prompt: EndpointSlot::default(),
        })
    }

    /// Bring the set up to date with the compositor: `inputd`'s endpoints
    /// as the link has them, and every feed subscribed since the last pass.
    pub(super) fn follow(&mut self, comp: &mut Compositor) {
        self.input.sync(&mut self.set, INPUT, comp.input_events());
        self.prompt
            .sync(&mut self.set, PROMPT, comp.prompt_key_events());
        comp.themefeed.watch(&mut self.set);
        comp.layoutfeed.watch(&mut self.set);
        comp.powerfeed.watch(&mut self.set);
        comp.loginfeed.watch(&mut self.set);
    }

    /// Park until a source is ready or `deadline` (ticks); a feed that woke
    /// is told so, and reads its ring on this pass.
    pub(super) fn park(&mut self, comp: &mut Compositor, deadline: u64) -> Woke {
        let mut ready = [Ready::default(); 16];
        let count = match self.set.wait(&mut ready, Some(deadline)) {
            Ok(count) => count,
            // Never spin on a refused wait: a short nap, then a pass.
            Err(_) => {
                sys::sleep_ns(20_000_000);
                return Woke { request: true };
            }
        };
        let mut woke = Woke::default();
        for item in ready.iter().take(count) {
            match item.token {
                SERVER => woke.request = true,
                KEYS => {
                    if let Some(keys) = self.keys {
                        let _ = lazyos_sys::msg::notify_take(keys);
                    }
                }
                INPUT if item.events & HANGUP != 0 => self.input.hang_up(&mut self.set, INPUT),
                PROMPT if item.events & HANGUP != 0 => self.prompt.hang_up(&mut self.set, PROMPT),
                INPUT => self.input.live(),
                PROMPT => self.prompt.live(),
                token => comp.feed_woke(token),
            }
        }
        woke
    }
}

impl Compositor {
    /// How long the loop may park: short while something animates or the
    /// pointer comes from the kernel's queue (no doorbell rings for a move
    /// there), else until the next timed chore.
    pub(super) fn park_deadline(&self, now: u64, fallback: u64) -> u64 {
        if self.opening() {
            return now + 1;
        }
        if !self.input.owns_pointer {
            return now + fallback;
        }
        if self.cursor.animates(self.cursor.look().shape) || self.spinner_waiting() {
            return now + ANIM_TICKS;
        }
        let feeds = [
            self.themefeed.due(),
            self.layoutfeed.due(),
            self.powerfeed.due(),
            self.loginfeed.due(),
            self.prompt_deadline(),
        ];
        feeds
            .into_iter()
            .flatten()
            .fold(self.next_probe.max(now + 1), u64::min)
            .min(now + PROBE_INTERVAL_TICKS)
            .max(now + 1)
    }

    /// A feed's notification woke the park: it reads its ring this pass.
    fn feed_woke(&mut self, token: u64) {
        match token {
            THEME | USER_THEME => self.themefeed.woke(),
            LAYOUT => self.layoutfeed.woke(),
            POWER => self.powerfeed.woke(),
            LOGIN => self.loginfeed.woke(),
            _ => {}
        }
    }
}
