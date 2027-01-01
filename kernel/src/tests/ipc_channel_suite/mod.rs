//! Messenger channels and transactions (#66).

use super::*;
use crate::ipc::channels::{self, Error as ChannelError};
use crate::ipc::handles;
use crate::task::{TaskState, WaitKind, WakeReason};
use libmessenger::{flags, Decoder, Encoder, Header, Kind, Parcel, VERSION};

/// Each channel test starts from an empty task table, an empty handle
/// table, an empty channel registry, and a runnable kernel task with no
/// stale wake reason.
fn fresh() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    handles::reset_for_task(task::current());
    channels::reset();
    let me = task::current();
    let _ = task::harness::take_wake_reason(me);
    check!(
        task::harness::state(me) == Some(TaskState::Runnable),
        "kernel task is not runnable after reset: {:?}",
        task::harness::state(me)
    );
    Ok(())
}

/// Friendly-message adapter for `Result` plumbing.
fn reason(error: ChannelError) -> String {
    error.message().into()
}

/// Encode a complete parcel whose body carries one string field.
fn parcel(method: u32, parcel_flags: u16, text: &str) -> Result<Vec<u8>, String> {
    let mut body = Encoder::new();
    body.string(1, text).map_err(|error| error.message())?;
    let parcel = Parcel {
        header: Header {
            version: VERSION,
            flags: parcel_flags,
            interface_id: 0x1a2b_3c4d,
            method,
            txn_id: 0,
            reply_to: 0,
            deadline_ns: 0,
        },
        body: body.finish(),
        objects: Vec::new(),
    };
    let mut bytes = Vec::new();
    parcel.encode(&mut bytes).map_err(|error| error.message())?;
    Ok(bytes)
}

/// Decode the first string field of a parcel body.
fn payload(bytes: &[u8]) -> Result<String, String> {
    let parcel = Parcel::decode(bytes).map_err(|error| error.message())?;
    let mut decoder = Decoder::new(&parcel.body);
    while let Some(field) = decoder.next().map_err(|error| error.message())? {
        if field.kind == Kind::String {
            return Ok(field.as_str().map_err(|error| error.message())?.into());
        }
    }
    Err("parcel body has no string field".into())
}

fn blocked_call(slot: usize, deadline: Option<u64>) -> bool {
    matches!(
        task::harness::state(slot),
        Some(TaskState::Blocked {
            wait: WaitKind::Sleep,
            deadline: expected,
        }) if expected == deadline.map(task::ticks_to_ns)
    )
}

/// Spawn `count` client tasks, each holding its own handle to the callable
/// side `shared` of one channel, as `registry::resolve` hands every client
/// of a service an alias of the same endpoint. Returns `(slot, handle)`
/// pairs; `current()` is the kernel task again on return.
fn shared_clients(shared: u64, count: usize) -> Result<Vec<(usize, u64)>, String> {
    let entry = handles::get(shared).map_err(|error| error.message())?;
    let mut clients = Vec::new();
    for index in 0..count {
        task::harness::switch_current(task::KERNEL_TASK);
        let slot = task::spawn_fork().map_err(|error| format!("client {index}: {error}"))?;
        handles::reset_for_task(slot);
        let handle = handles::open_for_task(slot, entry.kind, entry.rights, entry.object_id)
            .map_err(|error| error.message())?;
        clients.push((slot, handle));
    }
    task::harness::switch_current(task::KERNEL_TASK);
    Ok(clients)
}

mod dropped;
mod echo_and_calls;
mod indexed;
mod leaks;
mod poll;
mod quota;
mod release;
mod reply_auth;
mod resilience;
mod served;
mod targeted_wake;
mod waiters;

pub(super) use dropped::*;
pub(super) use echo_and_calls::*;
pub(super) use indexed::*;
pub(super) use leaks::*;
pub(super) use poll::*;
pub(super) use quota::*;
pub(super) use release::*;
pub(super) use reply_auth::*;
pub(super) use resilience::*;
pub(super) use served::*;
pub(super) use targeted_wake::*;
pub(super) use waiters::*;

pub(super) const CASES: &[(&str, Test)] = &[
    ("ipc_channel_echo_roundtrip", echo_roundtrip),
    ("ipc_channel_served_calls", served_calls_answer_at_once),
    ("ipc_channel_served_refusals", served_refusals),
    ("ipc_channel_served_quota", served_quota_comes_first),
    ("ipc_channel_served_large_reply", served_large_reply),
    ("ipc_channel_served_connections", served_connections),
    ("ipc_channel_served_soak", served_soak),
    (
        "ipc_channel_one_way_order_and_limits",
        one_way_order_and_limits,
    ),
    ("ipc_channel_deadline_timeout", deadline_timeout),
    ("ipc_channel_deadline_reply_race", deadline_reply_race),
    ("ipc_channel_call_deadline_zero", call_deadline_zero),
    ("ipc_channel_poll_answered", poll_answered_in_service_turn),
    (
        "ipc_channel_poll_abandoned",
        poll_unanswered_ends_on_next_recv,
    ),
    ("ipc_channel_poll_grace", poll_grace_bounds_unreceived),
    (
        "ipc_channel_poll_received_outlives_grace",
        poll_received_outlives_grace,
    ),
    ("ipc_channel_poll_soak", poll_soak),
    ("ipc_channel_cancel_wakes", cancel_wakes),
    ("ipc_channel_peer_died", peer_died),
    (
        "ipc_channel_release_keeps_the_side_while_others_hold_it",
        release_keeps_the_side_while_others_hold_it,
    ),
    (
        "ipc_channel_close_ends_the_side_for_everyone",
        close_ends_the_side_for_everyone,
    ),
    (
        "ipc_channel_release_refuses_what_it_cannot_release",
        release_refuses_what_it_cannot_release,
    ),
    ("ipc_channel_release_soak", release_soak),
    (
        "ipc_channel_reply_refuses_non_receivers",
        reply_refuses_non_receivers,
    ),
    (
        "ipc_channel_receiver_death_ends_its_calls",
        receiver_death_ends_its_calls,
    ),
    (
        "ipc_channel_receiver_without_a_handle_replies",
        receiver_without_a_handle_replies,
    ),
    ("ipc_channel_reply_forgery_soak", reply_forgery_soak),
    ("ipc_channel_deadlock_refused", deadlock_refused),
    (
        "ipc_channel_concurrent_clients_allowed",
        concurrent_clients_allowed,
    ),
    (
        "ipc_channel_concurrent_clients_soak",
        concurrent_clients_soak,
    ),
    (
        "ipc_channel_send_wakes_only_destination",
        send_wakes_only_destination,
    ),
    (
        "ipc_channel_reply_wakes_only_caller",
        reply_wakes_only_caller,
    ),
    (
        "ipc_channel_peer_close_wakes_peer_waiter",
        peer_close_wakes_peer_waiter,
    ),
    ("ipc_channel_targeted_wake_soak", targeted_wake_soak),
    ("ipc_channel_waiter_bits_exact", waiter_bits_exact),
    (
        "ipc_channel_waiter_set_registrations",
        waiter_set_registrations,
    ),
    ("ipc_channel_waiter_set_soak", waiter_set_soak),
    ("ipc_channel_slot_mask_walk", slot_mask_walk),
    ("ipc_channel_signal_slot_list_walk", signal_slot_list_walk),
    ("ipc_channel_wake_spans_words", wake_spans_words),
    (
        "ipc_channel_self_call_stays_runnable",
        self_call_stays_runnable,
    ),
    ("ipc_channel_self_call_soak", self_call_soak),
    ("ipc_channel_index_reuse_soak", index_reuse_soak),
    (
        "ipc_channel_million_calls_quota_exact",
        million_calls_quota_exact,
    ),
    (
        "ipc_channel_caller_dies_mid_call_soak",
        caller_dies_mid_call_soak,
    ),
    (
        "ipc_channel_oversized_request_dropped",
        oversized_request_dropped,
    ),
    (
        "ipc_channel_dropped_message_releases_objects",
        dropped_message_releases_objects,
    ),
    ("ipc_channel_oversized_drop_soak", oversized_drop_soak),
    ("ipc_channel_oversized_poll_dropped", oversized_poll_dropped),
    (
        "ipc_channel_undo_delivery_releases_everything",
        undo_delivery_releases_everything,
    ),
    (
        "ipc_channel_reclaim_on_task_teardown",
        reclaim_on_task_teardown,
    ),
    ("ipc_channel_three_cycle_reclaimed", three_cycle_reclaimed),
    (
        "ipc_channel_self_moved_end_reclaimed",
        self_moved_end_reclaimed,
    ),
    (
        "ipc_channel_moved_end_ring_reclaimed",
        moved_end_ring_reclaimed,
    ),
    (
        "ipc_channel_reclaim_spares_ends_in_flight",
        reclaim_spares_ends_in_flight,
    ),
    (
        "ipc_channel_full_registry_reclaims",
        full_registry_reclaims_and_spares_kernel_sides,
    ),
    (
        "ipc_channel_uncollected_outcomes_count",
        uncollected_outcomes_count,
    ),
    (
        "ipc_channel_uncollected_outcomes_soak",
        uncollected_outcomes_soak,
    ),
    ("ipc_channel_quota_caps_one_uid", channel_quota_caps_one_uid),
    (
        "ipc_channel_quota_reclaims_leaks",
        channel_quota_reclaims_leaks,
    ),
    (
        "ipc_channel_quota_returns_to_the_creator",
        channel_quota_returns_to_the_creator,
    ),
    (
        "ipc_channel_quota_connect_charges_the_client",
        channel_quota_connect_charges_the_client,
    ),
    ("ipc_channel_quota_soak", channel_quota_soak),
];
