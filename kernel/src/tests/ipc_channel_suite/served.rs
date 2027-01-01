//! Channels the kernel serves (`channels::served`): the call paths, what is
//! refused, private connections, and that clients coming and going leave
//! nothing behind.

use super::*;
use crate::ipc::channels::harness::live_transactions;
use crate::ipc::credentials::{self, Cred};
use crate::ipc::{connect, registry};
use crate::quota::{self, Resource};
use core::sync::atomic::{AtomicU64, Ordering};
use libmessenger::ParcelView;

const NAME: &str = "os.example.served";
const USER: u32 = 48_410;

/// How often [`serve`] ran.
static SERVED: AtomicU64 = AtomicU64::new(0);

/// Echo the request, with the caller's uid as the method.
fn serve(request: &ParcelView<'_>) -> Vec<u8> {
    SERVED.fetch_add(1, Ordering::Relaxed);
    let mut decoder = Decoder::new(request.body());
    let text = match decoder.next() {
        Ok(Some(field)) => field.as_str().unwrap_or(""),
        _ => "",
    };
    parcel(credentials::of(task::current()).uid, 0, text).unwrap_or_default()
}

/// An empty fabric with [`serve`] registered as [`NAME`]; put back after.
fn with_served(body: impl FnOnce(u64) -> Result<(), String>) -> Result<(), String> {
    let clear = || {
        credentials::set(task::KERNEL_TASK, Cred::ROOT);
        registry::reset();
        let done = fresh();
        quota::reset();
        // Calls of earlier cases, which nobody asked about.
        channels::completion::forget(task::KERNEL_TASK);
        done
    };
    clear()?;
    let kept = channels::open_served(task::KERNEL_TASK, serve, handles::rights::ALL);
    let entry = handles::get(kept.map_err(reason)?).map_err(|e| String::from(e.message()))?;
    registry::register(
        task::KERNEL_TASK,
        NAME,
        entry.kind,
        entry.rights,
        entry.object_id,
        &[],
        0,
    )
    .map_err(|e| String::from(e.message()))?;
    let handle = resolve()?;
    let result = body(handle);
    clear()?;
    result
}

fn resolve() -> Result<u64, String> {
    registry::resolve(task::current(), NAME).map_err(|e| e.message().into())
}

fn as_user() {
    credentials::set(task::KERNEL_TASK, Cred::new(USER, USER, 0, 0, 0));
}

fn method_of(reply: &[u8]) -> Result<u32, String> {
    Ok(Parcel::decode(reply)
        .map_err(|error| error.message())?
        .header
        .method)
}

/// A call, a begun call and a polled one all find their answer waiting, and
/// each was answered as whoever made it.
pub fn served_calls_answer_at_once() -> Result<(), String> {
    with_served(|handle| {
        let request = parcel(1, 0, "ping")?;
        let reply = channels::call(handle, 1, &request, None).map_err(reason)?;
        check!(
            payload(&reply)? == "ping" && method_of(&reply)? == 0,
            "root"
        );
        as_user();
        let polled = channels::call(handle, 1, &request, Some(channels::POLL_DEADLINE));
        check!(
            method_of(&polled.map_err(reason)?)? == USER,
            "not the caller"
        );
        // Out of order, and through the check that never parks. Calls nobody
        // drained left their ends in this task's queue.
        channels::completion::forget(task::current());
        let first = channels::begin_call(handle, 1, &request, None).map_err(reason)?;
        let second = channels::begin_call(handle, 1, &request, None).map_err(reason)?;
        channels::await_reply_now(second).map_err(reason)?;
        channels::await_reply(first).map_err(reason)?;
        let mut ended = [0u64; 8];
        let count = channels::completion::take(task::current(), &mut ended);
        check!(
            ended[..count].contains(&first) && ended[..count].contains(&second),
            "the completion queue has {:?}",
            &ended[..count]
        );
        check!(live_transactions() == 0, "a transaction was left");
        check!(quota::usage(USER, Resource::QueueBytes) == 0, "a charge");
        let stats = channels::channel_stats(handle).map_err(reason)?;
        check!(
            (stats.calls, stats.replies, stats.outstanding) == (4, 4, 0),
            "counted {stats:?}"
        );
        Ok(())
    })
}

/// A caller with no room for the reply is refused before the service runs.
pub fn served_quota_comes_first() -> Result<(), String> {
    with_served(|handle| {
        as_user();
        let request = parcel(1, 0, "x")?;
        quota::set_limit(USER, Resource::QueueBytes, 1024);
        let before = SERVED.load(Ordering::Relaxed);
        let refused = channels::begin_call(handle, 1, &request, None);
        check!(
            refused == Err(ChannelError::QuotaExceeded),
            "without room: {refused:?}"
        );
        check!(
            SERVED.load(Ordering::Relaxed) == before,
            "the service ran for a refused call"
        );
        check!(quota::usage(USER, Resource::QueueBytes) == 0, "a charge");
        Ok(())
    })
}

/// 16 KiB of payload come back, charged in full until collected; a longer
/// reply is no reply, and its caller owes nothing.
pub fn served_large_reply() -> Result<(), String> {
    with_served(|handle| {
        as_user();
        let text = "x".repeat(16 * 1024);
        let request = parcel(1, 0, &text)?;
        let too_long = parcel(1, 0, &"x".repeat(20 * 1024))?;
        for _ in 0..200 {
            let txn = channels::begin_call(handle, 1, &request, None).map_err(reason)?;
            let held = quota::usage(USER, Resource::QueueBytes);
            let reply = channels::await_reply(txn).map_err(reason)?;
            check!(held == reply.len() as u64, "{held} charged");
            check!(payload(&reply)? == text, "another reply");
            let refused = channels::begin_call(handle, 1, &too_long, None);
            check!(
                refused == Err(ChannelError::QuotaExceeded),
                "too long: {refused:?}"
            );
            check!(quota::usage(USER, Resource::QueueBytes) == 0, "a charge");
        }
        check!(live_transactions() == 0, "a transaction was left");
        Ok(())
    })
}

/// Nothing can be queued into the kernel's side, a caller that never collects
/// meets the same cap as anywhere, and a client cannot end the service.
pub fn served_refusals() -> Result<(), String> {
    with_served(|handle| {
        let one_way = parcel(1, flags::ONE_WAY, "x")?;
        check!(
            channels::send(handle, &one_way) == Err(ChannelError::MissingRight),
            "a one-way message was taken"
        );
        let request = parcel(1, 0, "x")?;
        let mut open = Vec::new();
        for index in 0..channels::MAX_PENDING_PER_SENDER {
            let txn = channels::begin_call(handle, 1, &request, None);
            open.push(txn.map_err(|e| format!("call {index}: {}", e.message()))?);
        }
        check!(
            channels::begin_call(handle, 1, &request, None) == Err(ChannelError::Quota),
            "uncollected replies are not capped"
        );
        for txn in open {
            channels::await_reply(txn).map_err(reason)?;
        }
        check!(
            channels::call(handle, 1, b"not a parcel", None) == Err(ChannelError::BadParcel),
            "a malformed parcel"
        );
        // Closing a resolved handle is the client's own affair.
        channels::close_endpoint(handle).map_err(reason)?;
        let again = resolve()?;
        channels::call(again, 1, &request, None).map_err(reason)?;
        Ok(())
    })
}

/// `Connect` gives a private channel the kernel serves too; closing it frees
/// it, and the one behind the name stays.
pub fn served_connections() -> Result<(), String> {
    with_served(|shared| {
        let request = parcel(1, 0, "mine")?;
        as_user();
        let own = connect::connect(task::current(), NAME).map_err(|e| String::from(e.message()))?;
        check!(quota::usage(USER, Resource::Channels) == 1, "not charged");
        let reply = channels::call(own, 1, &request, None).map_err(reason)?;
        check!(payload(&reply)? == "mine", "the private channel's reply");
        // One uncollected reply goes with the channel.
        channels::begin_call(own, 1, &request, None).map_err(reason)?;
        channels::close_endpoint(own).map_err(reason)?;
        check!(
            quota::usage(USER, Resource::Channels) == 0,
            "the channel stayed"
        );
        check!(
            quota::usage(USER, Resource::QueueBytes) == 0,
            "a charge stayed"
        );
        channels::call(shared, 1, &request, None).map_err(reason)?;
        Ok(())
    })
}

/// Clients by the thousand, each with calls it collects and one it does not.
pub fn served_soak() -> Result<(), String> {
    with_served(|shared| {
        let request = parcel(1, 0, "soak")?;
        let before = channels::counts();
        as_user();
        for round in 0..3000 {
            let own = connect::connect(task::current(), NAME)
                .map_err(|e| format!("round {round}: {}", e.message()))?;
            for handle in [own, shared] {
                channels::call(handle, 1, &request, None)
                    .map_err(|e| format!("round {round}: {}", e.message()))?;
            }
            channels::begin_call(own, 1, &request, None).map_err(reason)?;
            channels::close_endpoint(own).map_err(reason)?;
        }
        check!(channels::counts() == before, "{:?}", channels::counts());
        check!(live_transactions() == 0, "transactions were left");
        check!(
            quota::usage(USER, Resource::QueueBytes) == 0
                && quota::usage(USER, Resource::Channels) == 0,
            "charges were left"
        );
        Ok(())
    })
}
