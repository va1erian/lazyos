//! What wakes the heartbeat between its slow beats: the endpoints the shell
//! answers on.
//!
//! The heartbeat used to run every 30 ms to look at four queues that are
//! empty almost always: the compositor's shell events and the three services
//! (`os.lazy.shell`, notifications, the tray). Each look is cheap, but the
//! wake-up around it is not, and thirty of them a second kept an idle desktop
//! busy. So the queues are watched instead: every endpoint gets a descriptor
//! (`endpoint_fd`), the descriptors sit in one `epoll` set, and the window
//! loop parks on that set (`LazyOSBackend::watch_fd`), which runs the
//! heartbeat the moment any of them has a message.
//!
//! Readiness is level-triggered, so a queue the heartbeat did not empty (more
//! requests than one beat serves, a service backing off, a peer that closed)
//! would wake the loop again at once, for ever. [`Wake::settle`] therefore
//! looks at the set after every beat: while something is still queued the
//! loop stops watching and the fast timer carries the work, exactly as before;
//! once the set is quiet it is watched again.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use xui_core::app::Ui;
use xui_core::backend::TimerId;

use crate::backend::LazyOSBackend;

/// The heartbeat's period while something moves or is queued: a toast slides,
/// a tray item pulses, a tooltip waits for its delay, a service is not up yet.
pub const FAST_MILLIS: u32 = 30;
/// The period of an idle desktop, whose endpoints wake the loop themselves:
/// what is left is the clock and the deadlines counted in seconds.
pub const SLOW_MILLIS: u32 = 250;

/// One watched endpoint: its handle and the descriptor that reports it.
struct Watched {
    handle: u64,
    /// Held so the descriptor stays in the set; closing it removes it.
    _fd: OwnedFd,
}

/// The set the window loop parks on.
pub struct Wake {
    epoll: Option<OwnedFd>,
    watched: Vec<Watched>,
    /// Whether the window loop is parking on the set now.
    armed: bool,
    /// The loop refused the set (it dropped it at a park): nothing is
    /// watched, and the heartbeat keeps its fast timer.
    refused: bool,
}

impl Wake {
    /// An empty set; without `epoll` nothing is watched and the heartbeat
    /// keeps its fast timer.
    pub fn new() -> Wake {
        // SAFETY: a plain syscall with a constant argument.
        let raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        // SAFETY: a non-negative `raw` is a fresh descriptor nothing else owns.
        let epoll = (raw >= 0).then(|| unsafe { OwnedFd::from_raw_fd(raw) });
        Wake {
            epoll,
            watched: Vec::new(),
            armed: false,
            refused: false,
        }
    }

    /// Watch every endpoint of `handles` not watched yet (a service registers
    /// late, and again after a retry). An endpoint that cannot be watched is
    /// left to the timer.
    pub fn follow(&mut self, handles: &[Option<u64>]) {
        // An endpoint the heartbeat no longer reads (a service that lost its
        // registration) leaves the set: closing its descriptor removes it.
        self.watched
            .retain(|entry| handles.contains(&Some(entry.handle)));
        for handle in handles.iter().flatten() {
            if self.watched.iter().all(|entry| entry.handle != *handle) {
                if let Ok(fd) = self.add(*handle) {
                    self.watched.push(Watched {
                        handle: *handle,
                        _fd: fd,
                    });
                }
            }
        }
    }

    fn add(&self, handle: u64) -> io::Result<OwnedFd> {
        let epoll = self.epoll.as_ref().ok_or(io::ErrorKind::Unsupported)?;
        let raw = lazyos_sys::msg::endpoint_fd(handle, true)
            .map_err(|code| io::Error::from_raw_os_error(i32::try_from(-code).unwrap_or(0)))?;
        // SAFETY: the kernel just opened `raw` for this call; nothing else owns it.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut event = libc::epoll_event {
            events: libc::EPOLLIN as u32,
            u64: handle,
        };
        // SAFETY: both descriptors are open and `event` outlives the call.
        let status = unsafe {
            libc::epoll_ctl(
                epoll.as_raw_fd(),
                libc::EPOLL_CTL_ADD,
                fd.as_raw_fd(),
                &mut event,
            )
        };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }

    /// Whether every endpoint the heartbeat reads is in the set: only then
    /// may the timer slow down.
    pub fn covers(&self, handles: &[Option<u64>]) -> bool {
        !self.refused
            && handles.iter().all(|handle| {
                handle.is_some_and(|handle| self.watched.iter().any(|entry| entry.handle == handle))
            })
    }

    /// Whether a watched endpoint has something queued (or a closed peer).
    fn pending(&self) -> bool {
        let Some(epoll) = &self.epoll else {
            return false;
        };
        let mut event = libc::epoll_event { events: 0, u64: 0 };
        // SAFETY: `event` is one entry, the maximum asked for; a zero timeout
        // never blocks.
        unsafe { libc::epoll_wait(epoll.as_raw_fd(), &mut event, 1, 0) > 0 }
    }

    /// After a beat: park on the set when it is quiet, stop when it is not.
    /// Returns whether work is still queued (the caller keeps the fast timer).
    pub fn settle(&mut self, backend: &LazyOSBackend) -> bool {
        let Some(epoll) = &self.epoll else {
            return false;
        };
        // The loop drops a descriptor its wait refuses; then every request
        // would wait for the slow timer, so say so once and stay fast.
        if self.armed && !self.refused && backend.watched_fd() != Some(epoll.as_raw_fd()) {
            self.refused = true;
            self.armed = false;
            crate::trace::line!(crate::trace::Channel::Shell, "WAKE:REFUSED");
        }
        let pending = self.pending();
        let arm = !pending && !self.watched.is_empty() && !self.refused;
        if arm != self.armed {
            backend.watch_fd(if arm { epoll.as_raw_fd() } else { -1 });
            self.armed = arm;
        }
        pending
    }
}

impl Default for Wake {
    fn default() -> Wake {
        Wake::new()
    }
}

/// The heartbeat's timer, fast or slow.
pub struct Pace {
    wake: Wake,
    timer: (TimerId, u32),
}

impl Pace {
    /// Start the heartbeat, fast until its first beat settles it.
    pub fn start<M: 'static>(ui: &Ui<M>) -> Pace {
        Pace {
            wake: Wake::new(),
            timer: (ui.set_timer(FAST_MILLIS), FAST_MILLIS),
        }
    }

    /// After a beat that read `handles`: watch them, and beat fast only while
    /// `lively` (something on screen moves by the clock), an endpoint is not
    /// watched, or a watched one still has work queued.
    pub fn settle<M: 'static>(
        &mut self,
        ui: &Ui<M>,
        backend: &LazyOSBackend,
        handles: &[Option<u64>],
        lively: bool,
    ) {
        self.wake.follow(handles);
        let pending = self.wake.settle(backend);
        let fast = lively || pending || !self.wake.covers(handles);
        let millis = if fast { FAST_MILLIS } else { SLOW_MILLIS };
        if self.timer.1 != millis {
            ui.kill_timer(self.timer.0);
            self.timer = (ui.set_timer(millis), millis);
        }
    }
}
