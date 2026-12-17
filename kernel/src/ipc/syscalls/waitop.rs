//! The notification and wait-set ops (issue #1047; `ipc::notify`,
//! `ipc::waitset`). Kernel ABI ops: words and fixed blocks cross, never a
//! parcel, so there is nothing for MIDL to describe.

use alloc::vec::Vec;

use super::*;
use crate::ipc::waitset::objects::{self, Control};

/// [`OP_NOTIFY_CREATE`].
pub(super) fn op_notify_create(_args: &MsgArgs) -> Result<MsgResult, i64> {
    let (wait, signal) = objects::notify_create()?;
    Ok(MsgResult {
        value: wait,
        aux: signal,
        ..MsgResult::default()
    })
}

/// [`OP_NOTIFY_SIGNAL`].
pub(super) fn op_notify_signal(args: &MsgArgs) -> Result<MsgResult, i64> {
    objects::notify_signal(args.handle, args.txn_id)?;
    Ok(MsgResult::default())
}

/// [`OP_NOTIFY_TAKE`].
pub(super) fn op_notify_take(args: &MsgArgs) -> Result<MsgResult, i64> {
    let value = objects::notify_take(args.handle, args.flags == NOTIFY_PEEK)?;
    Ok(MsgResult {
        value,
        ..MsgResult::default()
    })
}

/// [`OP_DOORBELL`].
pub(super) fn op_doorbell(args: &MsgArgs) -> Result<MsgResult, i64> {
    let value = objects::doorbell(args.txn_id)?;
    Ok(MsgResult {
        value,
        ..MsgResult::default()
    })
}

/// [`OP_WAITSET_CREATE`].
pub(super) fn op_waitset_create(_args: &MsgArgs) -> Result<MsgResult, i64> {
    let value = objects::set_create()?;
    Ok(MsgResult {
        value,
        ..MsgResult::default()
    })
}

/// [`OP_WAITSET_CTL`].
pub(super) fn op_waitset_ctl(args: &MsgArgs) -> Result<MsgResult, i64> {
    if args.parcel_len != WAIT_CONTROL_SIZE as u64 {
        return Err(errno::EINVAL);
    }
    let bytes = copy_in(args.parcel_ptr, WAIT_CONTROL_SIZE)?;
    let request = WaitControl::from_bytes(&bytes).ok_or(errno::EINVAL)?;
    let control = match request.op {
        1 => Control::Add,
        2 => Control::Modify,
        3 => Control::Remove,
        _ => return Err(errno::EINVAL),
    };
    objects::set_control(
        args.handle,
        control,
        request.kind,
        request.source,
        request.token,
        request.interest,
    )?;
    Ok(MsgResult::default())
}

/// [`OP_WAITSET_WAIT`].
pub(super) fn op_waitset_wait(args: &MsgArgs) -> Result<MsgResult, i64> {
    // A set never reports more than it holds, so an untrusted `buf_cap`
    // allocates nothing larger than the item cap.
    let max = (args.buf_cap as usize / WAIT_READY_SIZE).min(crate::limits::waitset_items());
    if max == 0 {
        return Err(errno::EINVAL);
    }
    // The caller's buffer is checked before the park, so a report never
    // fails for a bad pointer after the wait consumed nothing anyway.
    access_range(args.buf_ptr, max * WAIT_READY_SIZE, true)?;
    let deadline = (args.deadline != 0).then_some(args.deadline);
    let ready = objects::set_wait(args.handle, max, deadline)?;
    let bytes: Vec<u8> = ready
        .iter()
        .flat_map(|item| wait_ready_bytes(item.token, item.events))
        .collect();
    copy_out(args.buf_ptr, &bytes)?;
    Ok(MsgResult {
        value: ready.len() as u64,
        bytes: bytes.len() as u64,
        ..MsgResult::default()
    })
}

/// [`OP_CLOSE_HANDLE`].
pub(super) fn op_close_handle(args: &MsgArgs) -> Result<MsgResult, i64> {
    objects::close_handle(args.handle)?;
    Ok(MsgResult::default())
}
