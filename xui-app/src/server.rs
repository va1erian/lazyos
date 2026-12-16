//! A Messenger *service* from an xui app: publish an endpoint under a name and
//! answer calls on it without blocking the UI loop.
//!
//! Native services (`user/src/bin/*`) block in `recv`; an xui app cannot,
//! because its event loop must keep painting. [`Server::poll`] therefore asks
//! the channel counters whether anything is queued first (instant, never
//! parks) and only then receives, so the app polls it from a UI timer for free.
//!
//! The registration is the same kernel op native services use
//! (`registry::register`, `REGISTRY_TARGET_SELF`): this task owns the name
//! until it exits, when the kernel reaps it. Request and reply bodies come
//! from the generated stubs of the service's interface; this module only
//! moves parcels. The replies are the generated `dispatch`'s
//! (`libmessenger::server`).

use std::cell::RefCell;

use libmessenger::{Object, Parcel};

use crate::sys::{self, errno, SenderId, EXPIRED_DEADLINE};

/// One received call (or one-way message). It owns the objects the kernel
/// installed for it (a channel end moved here, a buffer shared with this
/// task) until a generated decoder claims them ([`Request::decode`]);
/// whatever is still unclaimed when it drops is closed, so a request a
/// service refuses or ignores leaves nothing in its handle table.
#[derive(Debug)]
pub struct Request {
    /// The sender's task slot, kernel-stamped.
    pub sender: u64,
    /// Who sent it (uid, gid, label, session), stamped by the kernel when the
    /// message was queued: what a service authorizes the caller by. Reading
    /// it needs no capability, unlike `cred_get` on [`Request::sender`].
    pub origin: SenderId,
    /// The transaction to answer, or `None` for a one-way message.
    pub txn: Option<u64>,
    /// The parcel; its own object list holds the sender's numbers.
    pub parcel: Parcel,
    /// The objects as installed in this task's table, in object-list order.
    objects: RefCell<Vec<Object>>,
}

impl Request {
    /// Decode the request with a generated `decode_<method>_args` that takes
    /// the installed objects. On success the decoded value owns every
    /// object; on failure the request keeps them and closes them on drop.
    pub fn decode<T>(
        &self,
        decoder: impl FnOnce(&[u8], &[Object]) -> Result<T, libmessenger::Error>,
    ) -> Result<T, libmessenger::Error> {
        let mut objects = self.objects.borrow_mut();
        let value = decoder(&self.parcel.body, &objects)?;
        objects.clear();
        Ok(value)
    }
}

/// The std runtime's side of the generated servers (`libmessenger::server`):
/// a received request is what `dispatch` reads.
impl libmessenger::server::Incoming for Request {
    fn interface_id(&self) -> u64 {
        self.parcel.header.interface_id
    }

    fn method(&self) -> u32 {
        self.parcel.header.method
    }

    fn caller(&self) -> libmessenger::server::Caller {
        libmessenger::server::Caller {
            uid: self.origin.uid,
            gid: self.origin.gid,
            caps: self.origin.caps,
            label_id: self.origin.label_id,
            session: self.origin.session,
            sender: self.sender,
        }
    }

    fn decode<T>(
        &self,
        decoder: impl FnOnce(&[u8], &[Object]) -> Result<T, libmessenger::Error>,
    ) -> Result<T, libmessenger::Error> {
        Request::decode(self, decoder)
    }
}

impl Request {
    /// Take over the objects the kernel installed for this request, in object-list order, for a
    /// service that routes them itself (`webd` hands them to its `Service`, which keeps, maps or
    /// closes each). The request then closes nothing on drop.
    pub fn take_objects(&self) -> Vec<Object> {
        std::mem::take(&mut *self.objects.borrow_mut())
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        for object in self.objects.get_mut().drain(..) {
            let _ = match object {
                Object::Channel(handle) => sys::msg_release(handle),
                Object::Buffer(handle) => sys::buffer_close(handle),
                Object::Notify(handle) => sys::msg_close_handle(handle),
            };
        }
    }
}

/// A published service endpoint.
pub struct Server {
    /// The end this task receives calls on.
    endpoint: u64,
}

impl Server {
    /// Publish a fresh endpoint as `name`, implementing `interfaces` (with
    /// their names, `INTERFACE_NAME` of each generated module). Fails with
    /// the registry's errno (`-EEXIST` while a previous owner's name is still
    /// registered, `-EACCES` for an app serving outside its own domain);
    /// nothing stays open on failure.
    pub fn register(
        name: &str,
        interfaces: &[u64],
        interface_names: &[&str],
    ) -> Result<Server, i64> {
        let (published, endpoint) = sys::msg_create_pair()?;
        if let Err(code) = sys::msg_register(name, published, interfaces, interface_names) {
            let _ = sys::msg_close(published);
            let _ = sys::msg_close(endpoint);
            return Err(code);
        }
        Ok(Server { endpoint })
    }

    /// The next queued request, or `None` when nothing is waiting. Never
    /// parks when the queue is empty. A message too large for `buf` is
    /// dropped by the kernel (`-EMSGSIZE`, which is `None` here, not an
    /// error: the sender was told); one that is not a parcel is skipped. The
    /// objects the sender's request carried are the request's
    /// ([`Request::decode`]).
    pub fn poll(&self, buf: &mut [u8]) -> Result<Option<Request>, i64> {
        if sys::msg_queued(self.endpoint)? == 0 {
            return Ok(None);
        }
        let (result, origin) = match sys::msg_recv_from(self.endpoint, buf, EXPIRED_DEADLINE) {
            Ok(received) => received,
            Err(code) if code == -errno::ETIMEDOUT || code == -errno::EMSGSIZE => return Ok(None),
            Err(code) => return Err(code),
        };
        let txn = (result.value != 0).then_some(result.value);
        let installed = result.delivered();
        let parcel = match Parcel::decode(&buf[..result.bytes as usize]) {
            // The kernel installs exactly the list it validated.
            Ok(parcel) if parcel.objects.len() == installed.len() => parcel,
            _ => {
                for &handle in installed {
                    // The kinds are unknown here: a channel end, or else a
                    // notification end.
                    let _ = sys::msg_release(handle).or_else(|_| sys::msg_close_handle(handle));
                }
                // Answer a malformed call so its sender does not wait forever.
                if let Some(txn) = txn {
                    let _ = self.reply(txn, &libmessenger::server::bad_request(0, 0));
                }
                return Ok(None);
            }
        };
        let objects = parcel
            .objects
            .iter()
            .zip(installed)
            .map(|(object, &handle)| object.with_handle(handle))
            .collect();
        Ok(Some(Request {
            sender: result.aux,
            origin,
            txn,
            parcel,
            objects: RefCell::new(objects),
        }))
    }

    /// The endpoint calls arrive on, to wait on together with other handles and a descriptor
    /// (`webd` parks on this, its lifecycle line and a doorbell at once).
    pub fn endpoint(&self) -> u64 {
        self.endpoint
    }

    /// Park until a request is queued or the absolute PIT `deadline` passes
    /// (`0` waits forever), for a service with no UI loop to poll from
    /// (`printd`). Nothing is received: [`Server::poll`] takes it.
    pub fn wait(&self, deadline: u64) -> Result<(), i64> {
        let deadline_ns = (deadline != 0).then(|| {
            let ahead = deadline.saturating_sub(sys::clock_ticks());
            sys::monotonic_ns().saturating_add(ahead.saturating_mul(lazyos_sys::time::TICK_NS))
        });
        let item = crate::park::Item::Endpoint(self.endpoint);
        let parked = crate::park::park(&[item], deadline_ns)?;
        // A refused endpoint can never wake the park: say so rather than
        // sleep through every request.
        if parked.refused.contains(&item) {
            return Err(-errno::EBADF);
        }
        Ok(())
    }

    /// Answer `txn`. A caller that gave up (deadline, cancel, exit) leaves no
    /// transaction and the kernel answers `-ENOENT`: an ordinary race, not an
    /// error of the service, so it is swallowed.
    pub fn reply(&self, txn: u64, reply: &Parcel) -> Result<(), i64> {
        match sys::msg_reply(txn, reply) {
            Err(code) if code == -errno::ENOENT => Ok(()),
            other => other,
        }
    }
}
