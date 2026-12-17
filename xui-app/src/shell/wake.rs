//! What wakes the heartbeat between its slow beats: the endpoints the shell
//! answers on, and the topic feeds it follows.
//!
//! The heartbeat used to run every 30 ms to look at four queues that are
//! empty almost always: the compositor's shell events and the three services
//! (`os.lazy.shell`, notifications, the tray). Each look is cheap, but the
//! wake-up around it is not, and thirty of them a second kept an idle desktop
//! busy. So the window loop watches them instead: they sit in the thread's
//! wait set beside the windows (`LazyOSBackend::watch_endpoints`), and so do
//! the notifications of its feeds (theme, failures, tray), so a message or an
//! event runs the heartbeat the moment it arrives (`FD_TIMER`).
//!
//! Readiness is level-triggered, so a queue the heartbeat did not empty (more
//! requests than one beat serves, a service backing off, a peer that closed)
//! would wake the loop again at once, for ever. [`Pace::settle`] therefore
//! looks at the queues after every beat: while something is still queued the
//! loop stops watching and the fast timer carries the work, exactly as before;
//! once they are quiet they are watched again.

use xui_core::app::Ui;
use xui_core::backend::TimerId;

use crate::backend::LazyOSBackend;
use crate::sys;

/// The heartbeat's period while something moves or is queued: a toast slides,
/// a tray item pulses, a tooltip waits for its delay, a service is not up yet.
pub const FAST_MILLIS: u32 = 30;
/// The period of an idle desktop, whose endpoints wake the loop themselves:
/// what is left is the clock and the deadlines counted in seconds.
pub const SLOW_MILLIS: u32 = 250;

/// The heartbeat's timer, fast or slow.
pub struct Pace {
    timer: (TimerId, u32),
}

impl Pace {
    /// Start the heartbeat, fast until its first beat settles it.
    pub fn start<M: 'static>(ui: &Ui<M>) -> Pace {
        Pace {
            timer: (ui.set_timer(FAST_MILLIS), FAST_MILLIS),
        }
    }

    /// After a beat that read `handles`: watch them, and beat fast only while
    /// `lively` (something on screen moves by the clock), an endpoint is not
    /// there yet (a service not up), or one still has work queued.
    pub fn settle<M: 'static>(
        &mut self,
        ui: &Ui<M>,
        backend: &LazyOSBackend,
        handles: &[Option<u64>],
        lively: bool,
    ) {
        let present: Vec<u64> = handles.iter().flatten().copied().collect();
        // Queued, or a closed peer: either would wake every park.
        let pending = present
            .iter()
            .any(|&handle| !matches!(sys::msg_queued(handle), Ok(0)));
        backend.watch_endpoints(if pending { &[] } else { &present });
        backend.beat_on_follows(true);
        let fast = lively || pending || present.len() != handles.len();
        let millis = if fast { FAST_MILLIS } else { SLOW_MILLIS };
        if self.timer.1 != millis {
            ui.kill_timer(self.timer.0);
            self.timer = (ui.set_timer(millis), millis);
        }
    }
}
