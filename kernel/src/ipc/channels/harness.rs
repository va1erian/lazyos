//! Test-only hooks for the kernel suite (issue #62 pattern), compiled only
//! with `LAZYOS_TESTS=1`.
//!
//! The channel tests need to park a task exactly where `recv` parks it,
//! without entering the scheduler (the suite runs with interrupts disabled),
//! and to observe the per-endpoint waiter lists behind targeted wakeups
//! (issue #338).

use super::*;

/// Park `slot` on the messenger wait queue without switching context.
pub fn park(slot: usize, deadline: Option<u64>) {
    MESSENGER.park(slot, deadline);
}

/// Park `slot` as if it had called `recv` on `handle` (a handle in the
/// *current* task's table) and found the inbox empty: register it on the
/// endpoint and block it on the messenger queue, without switching context.
pub fn park_receiver(slot: usize, handle: u64, deadline: Option<u64>) -> Result<(), Error> {
    let (channel_id, side) = endpoint_of(handle, rights::CALL)?;
    {
        let mut channels = CHANNELS.lock();
        let channel = find_channel(&mut channels, channel_id)?;
        add_waiter(&mut channel.endpoints[side], slot);
    }
    MESSENGER.park(slot, deadline);
    Ok(())
}

/// Park `slot` on the Messenger queue with no endpoint registration, as a
/// [`WAIT_FD`](super::WAIT_FD) wait on a descriptor alone does.
pub fn park_on_messenger(slot: usize) {
    MESSENGER.park(slot, None);
}

/// Register (`on`) or unregister `slot` on `handle`'s endpoint without
/// parking anything: the waiter set alone, so a test can drive its bit
/// walk over every slot number, live task or not.
pub fn set_waiter(handle: u64, slot: usize, on: bool) -> Result<(), Error> {
    let (channel_id, side) = endpoint_of(handle, rights::CALL)?;
    let mut channels = CHANNELS.lock();
    let endpoint = &mut find_channel(&mut channels, channel_id)?.endpoints[side];
    if on {
        add_waiter(endpoint, slot);
    } else {
        endpoint.waiters.remove(slot);
    }
    Ok(())
}

/// The task slots registered as parked on `handle`'s endpoint.
pub fn endpoint_waiters(handle: u64) -> Result<Vec<usize>, Error> {
    let (channel_id, side) = endpoint_of(handle, rights::CALL)?;
    let channels = CHANNELS.lock();
    let channel = find_channel_ref(&channels, channel_id)?;
    Ok(channel.endpoints[side].waiters.iter().collect())
}

/// Registrations across every live endpoint (a leak never returns to 0).
pub fn total_waiters() -> usize {
    CHANNELS
        .lock()
        .iter()
        .flat_map(|channel| channel.endpoints.iter())
        .map(|endpoint| endpoint.waiters.len())
        .sum()
}

/// Transactions across every live channel, in any state (a terminal one
/// stays until its caller awaits it, so a leak never returns to 0).
pub fn live_transactions() -> usize {
    CHANNELS
        .lock()
        .iter()
        .map(|channel| channel.txns.len())
        .sum()
}

/// Entries on the messenger wait queue, duplicates included.
pub fn queued_waiters() -> usize {
    MESSENGER.len()
}

/// Whether `slot` is enqueued on the messenger wait queue.
pub fn is_queued(slot: usize) -> bool {
    MESSENGER.contains(slot)
}
