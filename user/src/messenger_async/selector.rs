use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use lazyos_sys::msg::{self, Doorbell};

use crate::messenger::waitset::{Ready, WaitSet};
use crate::messenger::{errno, Endpoint, Error, Message, Result};

use super::executor::FlagWaker;
use super::future::{Call, Recv};
use super::Parcel;

// ---------------------------------------------------------------------------
// Select-style multiplexer
// ---------------------------------------------------------------------------

/// One completed operation reported by [`Selector::step`].
#[derive(PartialEq, Eq, Debug)]
pub enum Event {
    /// The call queued at `index` finished with this result.
    Call {
        /// Index returned by [`Selector::call`].
        index: usize,
        /// The reply parcel, or the error that ended the transaction.
        result: Result<Parcel>,
    },
    /// The receive queued at `index` delivered a message.
    Recv {
        /// Index returned by [`Selector::recv`].
        index: usize,
        /// The delivered message.
        message: Message,
    },
    /// Nothing is queued; there is nothing to wait for.
    Idle,
}

/// The selector's wait-set token for the call-completion doorbell; a
/// receive's token is its index.
const CALLS: u64 = u64::MAX;

/// A `select`-style multiplexer over pending calls and one-way receives.
///
/// Calls are registered as they are queued, so all of them are in flight
/// before the first wait. [`Selector::step`] first drains already-queued
/// one-way messages and finished calls without blocking, then parks once on
/// a wait set holding every queued receive's endpoint and the task's
/// call-completion doorbell, and reports whichever is ready first: a newer
/// call that finishes before an older one is reported first, and a message
/// on any endpoint wakes the task while calls are still in flight. The set
/// lives as long as the selector, holds any number of receives, and only
/// changes when one is queued or delivered.
#[derive(Default)]
pub struct Selector {
    calls: Vec<Option<Call>>,
    recvs: Vec<Option<Recv>>,
    waker: Option<Waker>,
    /// The set, made at the first wait, and its doorbell end.
    set: Option<(WaitSet, u64)>,
    /// The receive indices the set holds.
    watched: Vec<usize>,
}

impl Selector {
    /// An empty selector.
    pub fn new() -> Selector {
        Selector {
            calls: Vec::new(),
            recvs: Vec::new(),
            waker: Some(Waker::from(FlagWaker::new())),
            set: None,
            watched: Vec::new(),
        }
    }

    /// Queue a call and register it immediately; returns its index for
    /// [`Event::Call`] and [`Selector::cancel`].
    pub fn call(
        &mut self,
        endpoint: Endpoint,
        request: Parcel,
        deadline: Option<u64>,
    ) -> Result<usize> {
        let call = Call::begin(endpoint, request, deadline)?;
        self.calls.push(Some(call));
        Ok(self.calls.len() - 1)
    }

    /// Queue a one-way receive; returns its index for [`Event::Recv`].
    pub fn recv(&mut self, endpoint: Endpoint) -> usize {
        self.recvs.push(Some(Recv::new(endpoint)));
        self.recvs.len() - 1
    }

    /// Cancel the pending call at `index`. Calls that already completed are
    /// gone, so cancelling them is `-EINVAL`.
    pub fn cancel(&mut self, index: usize) -> Result<()> {
        match self.calls.get_mut(index).and_then(Option::as_mut) {
            Some(call) => call.cancel(),
            None => Err(Error::Errno(-errno::EINVAL)),
        }
    }

    /// Number of unfinished operations.
    pub fn pending(&self) -> usize {
        self.calls.iter().filter(|call| call.is_some()).count()
            + self.recvs.iter().filter(|recv| recv.is_some()).count()
    }

    /// Whether no operations are queued.
    pub fn is_empty(&self) -> bool {
        self.pending() == 0
    }

    /// Run one multiplexing pass, reporting exactly one event.
    ///
    /// 1. Any queued one-way message is delivered without blocking.
    /// 2. Otherwise the task parks on every in-flight call and queued receive
    ///    at once and reports the first that is ready: a finished call (its
    ///    await returns at once), or a delivered message.
    /// 3. With nothing queued, [`Event::Idle`].
    pub fn step(&mut self) -> Result<Event> {
        loop {
            if let Some(event) = self.take_queued_message()? {
                return Ok(event);
            }
            if let Some(event) = self.take_finished_call() {
                return Ok(event);
            }
            if self.is_empty() {
                return Ok(Event::Idle);
            }
            self.park()?;
        }
    }

    /// Park until a receive has a message or a call ends; the doorbell's
    /// word is taken before the next look, so a completion after it rings
    /// again.
    fn park(&mut self) -> Result<()> {
        self.sync_set()?;
        let Some((set, bell)) = self.set.as_ref() else {
            return Ok(());
        };
        let mut ready = [Ready::default(); 8];
        let count = set.wait(&mut ready, None)?;
        if ready[..count].iter().any(|item| item.token == CALLS) {
            let _ = msg::notify_take(*bell);
        }
        Ok(())
    }

    /// Make the set at the first park, then keep it holding exactly the
    /// queued receives.
    fn sync_set(&mut self) -> Result<()> {
        if self.set.is_none() {
            let mut set = WaitSet::new()?;
            let bell = set.add_doorbell(Doorbell::Calls, CALLS)?;
            self.set = Some((set, bell));
        }
        let Some((set, _)) = self.set.as_mut() else {
            return Ok(());
        };
        let recvs = &self.recvs;
        self.watched.retain(|&index| {
            let queued = recvs[index].is_some();
            if !queued {
                let _ = set.remove(index as u64);
            }
            queued
        });
        for (index, recv) in self.recvs.iter().enumerate() {
            let Some(recv) = recv else { continue };
            if !self.watched.contains(&index) {
                set.add_endpoint(recv.endpoint(), index as u64)?;
                self.watched.push(index);
            }
        }
        Ok(())
    }

    /// Report the first call that ended, without blocking: its check
    /// resolves at once with the reply or the error that ended it.
    fn take_finished_call(&mut self) -> Option<Event> {
        let waker = self
            .waker
            .clone()
            .unwrap_or_else(|| Waker::from(FlagWaker::new()));
        let mut context = Context::from_waker(&waker);
        for index in 0..self.calls.len() {
            let Some(call) = self.calls[index].as_mut() else {
                continue;
            };
            if let Poll::Ready(result) = Pin::new(call).poll(&mut context) {
                self.calls[index] = None;
                return Some(Event::Call { index, result });
            }
        }
        None
    }

    /// Deliver the first queued one-way message, without blocking.
    fn take_queued_message(&mut self) -> Result<Option<Event>> {
        for index in 0..self.recvs.len() {
            if let Some(event) = self.take_message(index)? {
                return Ok(Some(event));
            }
        }
        Ok(None)
    }

    /// Take receive `index`'s message if one is queued.
    fn take_message(&mut self, index: usize) -> Result<Option<Event>> {
        let Some(recv) = self.recvs[index].as_ref() else {
            return Ok(None);
        };
        let Some(message) = recv.poll_ready()? else {
            return Ok(None);
        };
        self.recvs[index] = None;
        Ok(Some(Event::Recv { index, message }))
    }
}
