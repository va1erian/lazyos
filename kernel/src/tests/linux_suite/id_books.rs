//! Who pays for a task that changes its ids, and what the audit ring gets of it
//! (docs/architecture/identity.md, "Home").

use super::ids::{become_task, call, lower, NOBODY, SYS_SETRESUID};
use super::*;
use crate::ipc::credentials::{self, reason, Change, Cred, Whose, CAP_SETUID};
use crate::ipc::{audit, channels, handles};
use crate::quota::{self, Resource};
use libmessenger::{flags, Encoder, Header, Parcel, VERSION};

/// A message with nothing in it.
fn parcel(flags: u16) -> Result<Vec<u8>, String> {
    let parcel = Parcel {
        header: Header {
            version: VERSION,
            flags,
            interface_id: 0x0102_0304,
            method: 1,
            txn_id: 0,
            reply_to: 0,
            deadline_ns: 0,
        },
        body: Encoder::new().finish(),
        objects: Vec::new(),
    };
    let mut bytes = Vec::new();
    parcel.encode(&mut bytes).map_err(|error| error.message())?;
    Ok(bytes)
}

/// One user pays for a task for as long as it can come back to that user:
/// taking while lowered and giving back afterwards, or the other way round,
/// leaves nobody with another's bill.
pub fn ids_keep_the_books() -> Result<(), String> {
    become_task(Cred::ROOT)?;
    let me = task::current();
    handles::reset_for_task(me);
    let held = |uid| {
        let of = |resource| quota::usage(uid, resource);
        [
            Resource::Handles,
            Resource::UserMemory,
            Resource::Fds,
            Resource::QueueBytes,
            Resource::QueueDepth,
            Resource::Channels,
        ]
        .map(of)
    };
    let before = (held(0), held(NOBODY));
    let root_again = || {
        credentials::change_ids(me, Whose::User, Change::Each(None, Some(0), None))
            .map_err(|error| format!("return: {error:?}"))
    };
    let open = || {
        handles::open(handles::HandleKind::Object, handles::rights::ALL, 7)
            .map_err(|error| error.message())
    };
    let memory = |bytes: u64| {
        quota::charge_for_slot(me, Resource::UserMemory, bytes).map_err(|error| error.message())
    };
    let (note, request) = (parcel(flags::ONE_WAY)?, parcel(0)?);
    for round in 0..3_000u32 {
        memory(8192)?;
        let high = open()?;
        lower(me, NOBODY)?;
        memory(4096)?;
        let low = open()?;
        let mut files = [0i32; 2];
        check!(call(22, files.as_mut_ptr() as u64, 0, 0) == 0, "pipe");
        let (mine, theirs) = channels::create().map_err(|error| error.message())?;
        channels::send(mine, &note).map_err(|error| error.message())?;
        let asked =
            channels::begin_call(mine, 1, &request, None).map_err(|error| error.message())?;
        check!(held(NOBODY) == before.1, "{round}: nobody was billed");
        root_again()?;
        quota::release_for_slot(me, Resource::UserMemory, 4096);
        for _ in 0..2 {
            channels::recv(theirs, None).map_err(|error| error.message())?;
        }
        // Answered as root, collected as nobody, with the end of the channel.
        channels::reply(asked, &request).map_err(|error| error.message())?;
        lower(me, NOBODY)?;
        check!(
            held(NOBODY) == before.1,
            "{round}: nobody got the reply's bill"
        );
        channels::await_reply(asked).map_err(|error| error.message())?;
        root_again()?;
        for end in [mine, theirs] {
            channels::close_endpoint(end).map_err(|error| error.message())?;
        }
        handles::close(low).map_err(|error| error.message())?;
        call(3, files[0] as u64, 0, 0);
        lower(me, NOBODY)?;
        quota::release_for_slot(me, Resource::UserMemory, 8192);
        handles::close(high).map_err(|error| error.message())?;
        call(3, files[1] as u64, 0, 0);
        root_again()?;
        let now = (held(0), held(NOBODY));
        check!(now == before, "{round}: {before:?} became {now:?}");
    }

    // CPU time and its standing are the payer's too.
    quota::set_limit(0, Resource::CpuTicks, 1);
    quota::cpu::charge_ticks(me, 5);
    lower(me, NOBODY)?;
    check!(quota::cpu::over_cap(me), "lowering wiped it");
    quota::cpu::charge_ticks(me, 5);
    check!(
        quota::usage(NOBODY, Resource::CpuTicks) == 0,
        "nobody was billed for time"
    );

    // Given up for good, the next bill is the new user's, and what root paid
    // for goes back to root.
    let handle = open()?;
    check!(call(SYS_SETRESUID, 65534, 65534, 65534) == 0, "give up");
    check!(!quota::cpu::over_cap(me), "root's standing");
    memory(4096)?;
    check!(held(NOBODY)[1] == before.1[1] + 4096, "the new payer");
    quota::release_for_slot(me, Resource::UserMemory, 4096);
    handles::close(handle).map_err(|error| error.message())?;
    let now = (held(0), held(NOBODY));
    check!(now == before, "{before:?} became {now:?}");
    credentials::set(me, Cred::ROOT);
    quota::reset();
    Ok(())
}

/// A memory file made while lowered is the lowered user's, at the home user's
/// cost.
pub fn ids_memfd() -> Result<(), String> {
    become_task(Cred::ROOT)?;
    let me = task::current();
    let held = |uid| quota::usage(uid, Resource::UserMemory);
    let before = (held(0), held(NOBODY));
    lower(me, NOBODY)?;
    let fd = call(319, c"books".as_ptr() as u64, 0, 0);
    check!((fd as i64) >= 0, "memfd_create: {fd:#x}");
    check!(call(1, fd, b"x".as_ptr() as u64, 1) == 1, "write");
    check!(
        (held(0), held(NOBODY)) == (before.0 + mem::PAGE_SIZE, before.1),
        "who paid for the page"
    );
    let mut stat = [0u32; 36];
    check!(call(5, fd, stat.as_mut_ptr() as u64, 0) == 0, "fstat");
    check!(stat[7] == NOBODY, "st_uid is {}", stat[7]);
    credentials::settle(me);
    call(3, fd, 0, 0);
    check!(
        (held(0), held(NOBODY)) == before,
        "the page was not paid back"
    );
    credentials::set(me, Cred::ROOT);
    Ok(())
}

/// What the audit ring gets: refusals and lasting changes, each told apart, and
/// of everyday moves only a trace.
pub fn ids_audited() -> Result<(), String> {
    use Whose::{Group, User};
    fresh()?;
    let me = task::current();
    let holder = Cred::new(5, 5, CAP_SETUID, 0, 0);
    let plain = Cred::new(1000, 100, 0, 0, 0);
    let each = |r, e, s| Change::Each(r, e, s);
    let all = |id| each(Some(id), Some(id), Some(id));
    let to = |id| each(None, Some(id), None);
    let re = |id| Change::RealEffective(None, Some(id));
    let (moved, returned, changed, gave_up) = (
        reason::IDS_MOVED,
        reason::IDS_RETURNED,
        reason::IDS_CHANGED,
        reason::IDS_GAVE_UP_ROOT,
    );
    let refused = reason::TRANSITION_NOT_PRIVILEGED;
    type Step = (Whose, Change, u32);
    let cases: &[(Cred, &[Step])] = &[
        (Cred::ROOT, &[(User, to(7), moved), (User, to(0), returned)]),
        (Cred::ROOT, &[(User, to(7), moved), (User, all(7), gave_up)]),
        // Two steps are no way around the record.
        (holder, &[(User, to(7), moved), (User, all(7), changed)]),
        (
            Cred::ROOT,
            &[(Group, to(7), moved), (Group, all(7), changed)],
        ),
        // `setregid(-1, x)` takes the saved id along, and is as everyday.
        (Cred::ROOT, &[(Group, re(7), moved), (Group, re(0), moved)]),
        (holder, &[(User, to(0), reason::TRANSITION_WIDENING)]),
        (plain, &[(User, to(7), refused), (Group, to(7), refused)]),
    ];
    for traced in [false, true] {
        for (row, (start, steps)) in cases.iter().enumerate() {
            credentials::set(me, *start);
            for (step, &(whose, change, code)) in steps.iter().enumerate() {
                audit::reset();
                audit::set_trace(traced);
                let result = credentials::change_ids(me, whose, change);
                let events = audit::recent(8);
                audit::set_trace(false);
                let codes: Vec<u32> = events.iter().map(|event| event.reason_code).collect();
                let everyday = code == moved || code == returned;
                let want: &[u32] = if everyday && !traced { &[] } else { &[code] };
                check!(
                    codes == want,
                    "{row}.{step}: recorded {codes:?}, not {want:?}"
                );
                let refusal = code <= reason::TRANSITION_DEV_NOT_ALLOWED;
                check!(result.is_err() == refusal, "{row}.{step}: {result:?}");
            }
        }
    }
    // Starting a program while lowered is lasting too, unless nothing was held.
    for (lowered, records) in [(false, 0), (true, 1)] {
        credentials::set(me, Cred::ROOT);
        if lowered {
            lower(me, NOBODY)?;
        }
        audit::reset();
        credentials::settle(me);
        let codes: Vec<u32> = audit::recent(8).iter().map(|e| e.reason_code).collect();
        check!(codes == [gave_up][..records], "settling: {codes:?}");
    }
    // And a child that is a program: recorded by its maker, about the child.
    credentials::set(me, Cred::ROOT);
    lower(me, NOBODY)?;
    let child = crate::tests::parked::task()?;
    audit::reset();
    credentials::inherit_program(me, child);
    let events = audit::recent(8);
    check!(
        events.len() == 1
            && events[0].reason_code == gave_up
            && (events[0].actor_slot, events[0].txn_id) == (me, child as u64),
        "a program started while lowered: {events:?}"
    );
    check!(credentials::payer_of(child) == NOBODY, "the child's payer");
    credentials::set(me, Cred::ROOT);
    task::harness::reset();
    Ok(())
}
