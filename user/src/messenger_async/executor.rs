use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::task::Wake;
use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::task::{Context, Poll, Waker};

use lazyos_sys::msg::{self, Doorbell, Ready, Source, READABLE};

// ---------------------------------------------------------------------------
// Minimal executor and waker
// ---------------------------------------------------------------------------

/// Waker state: a single "someone asked to be rescheduled" flag.
pub(super) struct FlagWaker {
    woken: AtomicBool,
}

impl FlagWaker {
    pub(super) fn new() -> Arc<FlagWaker> {
        Arc::new(FlagWaker {
            woken: AtomicBool::new(false),
        })
    }

    /// Whether a `wake` landed since the flag was last cleared.
    fn take(&self) -> bool {
        self.woken.swap(false, Ordering::AcqRel)
    }
}

impl Wake for FlagWaker {
    fn wake(self: Arc<Self>) {
        self.woken.store(true, Ordering::Release);
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Release);
    }
}

/// How long [`block_on`] and [`Executor::run`] park when nothing can notice
/// their work (no tracked call, and the wait of one was refused): they look
/// again after this rather than spinning the CPU (P7.4).
const IDLE_PARK_NS: u64 = 1_000_000;

/// The task's call park: a wait set holding the kernel's call-completion
/// doorbell, made at the first park and kept for the process (`user`
/// programs are single-threaded, and the doorbell is the task's).
static CALLS_SET: AtomicU64 = AtomicU64::new(0);
static CALLS_BELL: AtomicU64 = AtomicU64::new(0);

fn calls_park() -> Option<(u64, u64)> {
    let (set, bell) = (
        CALLS_SET.load(Ordering::Relaxed),
        CALLS_BELL.load(Ordering::Relaxed),
    );
    if set != 0 {
        return Some((set, bell));
    }
    let set = msg::waitset_create().ok()?;
    let Ok(bell) = msg::doorbell(Doorbell::Calls) else {
        let _ = msg::close_handle(set);
        return None;
    };
    if msg::waitset_add(set, Source::Notify(bell), 0, READABLE).is_err() {
        let _ = msg::close_handle(bell);
        let _ = msg::close_handle(set);
        return None;
    }
    CALLS_SET.store(set, Ordering::Relaxed);
    CALLS_BELL.store(bell, Ordering::Relaxed);
    Some((set, bell))
}

/// Park until one of the task's calls ends: the completion doorbell rings
/// for every reply, cancellation and expired deadline (the kernel bounds a
/// set holding it by the task's call deadlines), so the tracked leaf
/// futures are re-polled the moment one can resolve. `false` when nothing
/// is tracked or no park could be made, so the caller naps instead.
fn park_pending() -> bool {
    if super::future::pending::is_empty() {
        return false;
    }
    let Some((set, bell)) = calls_park() else {
        return false;
    };
    let mut ready = [Ready::default(); 1];
    match msg::waitset_wait(set, &mut ready, None) {
        // Taken before the re-poll: a reply landing after it rings again.
        Ok(_) => {
            let _ = msg::notify_take(bell);
            true
        }
        Err(_) => false,
    }
}

/// Run one future to completion on the current task.
///
/// This is the whole executor: poll, and on `Pending` wait for what it can
/// join with. A leaf [`Call`](super::future::Call) parks nothing while it
/// polls (`OP_CALL_CHECK`), so this loop parks on the *kernel* wake the
/// completion queue provides instead of a timer, and re-polls the moment a
/// transaction ends. A composed future that wakes its waker is re-polled at
/// once; one that returns `Pending` without a wake and without a tracked
/// call is waiting on something no waker reports, so the task parks
/// [`IDLE_PARK_NS`] before looking again instead of spinning.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let flag = FlagWaker::new();
    let waker = Waker::from(flag.clone());
    let mut context = Context::from_waker(&waker);
    let mut future = core::pin::pin!(future);
    loop {
        match Future::poll(future.as_mut(), &mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending if flag.take() => {}
            Poll::Pending => {
                if !park_pending() {
                    crate::sys::sleep_ns(IDLE_PARK_NS);
                }
                flag.take();
            }
        }
    }
}

/// A single-task executor: spawn `Future<Output = ()>` jobs and poll them
/// round-robin until every job finishes.
///
/// Jobs are expected to block in the kernel when they have nothing to do;
/// see [`block_on`] for the motivation. [`Executor::poll_ready`] is a single
/// pass, [`Executor::run`] drains the queue.
#[derive(Default)]
pub struct Executor {
    tasks: Vec<Pin<Box<dyn Future<Output = ()>>>>,
}

impl Executor {
    /// An executor with no jobs.
    pub fn new() -> Executor {
        Executor { tasks: Vec::new() }
    }

    /// Queue a job. `run` polls it until it resolves.
    pub fn spawn<F>(&mut self, future: F)
    where
        F: Future<Output = ()> + 'static,
    {
        self.tasks.push(Box::pin(future));
    }

    /// Number of unfinished jobs.
    pub fn pending(&self) -> usize {
        self.tasks.len()
    }

    /// Whether no jobs are queued.
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Poll every job once, removing the ones that completed. Returns how many
    /// jobs resolved during this pass.
    pub fn poll_ready(&mut self) -> usize {
        self.pass().0
    }

    /// One pass: how many jobs resolved, and whether any asked to be polled
    /// again (woke its waker).
    fn pass(&mut self) -> (usize, bool) {
        let flag = FlagWaker::new();
        let waker = Waker::from(flag.clone());
        let mut context = Context::from_waker(&waker);
        let mut completed = 0;
        let mut index = 0;
        while index < self.tasks.len() {
            match self.tasks[index].as_mut().poll(&mut context) {
                Poll::Ready(()) => {
                    drop(self.tasks.swap_remove(index));
                    completed += 1;
                }
                Poll::Pending => index += 1,
            }
        }
        (completed, flag.take())
    }

    /// Poll the queue until every job has completed. A pass that finished
    /// nothing and woke nothing parks on its pending call completions (the
    /// kernel's call-completion doorbell, issue #725), or for a tick when
    /// nothing can report one (see [`block_on`]).
    pub fn run(&mut self) {
        while !self.tasks.is_empty() {
            let (completed, woken) = self.pass();
            if completed == 0 && !woken && !self.tasks.is_empty() && !park_pending() {
                crate::sys::sleep_ns(IDLE_PARK_NS);
            }
        }
    }
}
