//! Real, effective and saved ids (docs/architecture/identity.md): a task may
//! lower itself and come back, and never holds more than it started with.

use super::*;
use crate::fs::vfs::Id;
use crate::ipc::credentials::{self, reason, Change, Cred, Ids, Whose, CAP_SETUID};
use crate::ipc::{audit, channels, handles};
use crate::quota::{self, Resource};
use crate::task::signal::{self, SigInfo, SignalError};
use crate::tests::vfs_client::{with_services, Direct};
use messenger_generated::os_lazy_identity_v1 as wire;

const SYS_OPEN: u64 = 2;
const SYS_ACCESS: u64 = 21;
const SYS_SETUID: u64 = 105;
const SYS_SETREUID: u64 = 113;
const SYS_SETREGID: u64 = 114;
const SYS_SETRESUID: u64 = 117;
const SYS_SETRESGID: u64 = 119;
const SYS_GETRESUID: u64 = 118;
const SYS_FACCESSAT2: u64 = 439;

const NONE: u64 = u32::MAX as u64;
const EPERM: u64 = (-1i64) as u64;
const EACCES: u64 = (-13i64) as u64;
const NOBODY: u32 = 65534;

fn call(nr: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    process::linux::dispatch_for_test(nr, a1, a2, a3)
}

fn now() -> Cred {
    credentials::of(task::current())
}

/// The calling task's real, effective and saved id.
pub(super) fn three(whose: Whose) -> [u32; 3] {
    let Ids {
        real,
        effective,
        saved,
    } = credentials::ids_of(task::current(), whose);
    [real, effective, saved]
}

fn become_task(cred: Cred) -> Result<(), String> {
    fresh()?;
    credentials::set(task::current(), cred);
    Ok(())
}

fn lower(slot: usize, to: u32) -> Result<(), String> {
    credentials::change_ids(slot, Whose::User, Change::Each(None, Some(to), None))
        .map_err(|error| format!("lower: {error:?}"))
}

/// `seteuid` down and back: the files, the capabilities and the stamped
/// identity are the lowered ones meanwhile, and what was there before returns.
pub fn ids_lower_and_return() -> Result<(), String> {
    become_task(Cred::ROOT)?;
    crate::fs::install_abi_ramfs_for_test();
    let path = b"/tmp/roots-own\0";
    let name = "/tmp/roots-own";
    crate::fs::abi_create(Id::ROOT, name, 0o600).map_err(|error| error.message())?;
    let at = path.as_ptr() as u64;
    check!(call(SYS_SETRESUID, NONE, 65534, NONE) == 0, "lower");
    check!(now().uid == NOBODY && now().caps == 0, "{:?}", now());
    check!(call(SYS_OPEN, at, 0, 0) == EACCES, "open while lowered");
    // `access` asks for the real user, `AT_EACCESS` for the effective one.
    check!(call(SYS_ACCESS, at, 4, 0) == 0, "access: real ids");
    let eaccess =
        process::linux::dispatch_args_for_test(SYS_FACCESSAT2, (-100i64) as u64, at, 4, 0x200);
    check!(eaccess == EACCES, "AT_EACCESS: {eaccess:#x}");
    // Every step of the way: a link in a directory only one of the two reads.
    let (dir, link) = ("/tmp/roots-dir", "/tmp/roots-dir/link");
    crate::fs::abi_mkdir(Id::ROOT, dir, 0o700).map_err(|error| error.message())?;
    crate::fs::abi_create(Id::ROOT, "/tmp/open", 0o644).map_err(|error| error.message())?;
    crate::fs::abi_symlink(Id::ROOT, "/tmp/open", link).map_err(|error| error.message())?;
    let linked = b"/tmp/roots-dir/link\0".as_ptr() as u64;
    check!(call(SYS_ACCESS, linked, 4, 0) == 0, "a link: real root");
    check!(call(SYS_SETRESUID, NONE, 0, NONE) == 0, "return");
    check!(call(SYS_SETREUID, 65534, 0, 0) == 0, "real nobody");
    check!(call(SYS_OPEN, linked, 0, 0) < 64, "open as root");
    let refused = call(SYS_ACCESS, linked, 4, 0);
    check!(refused == EACCES, "a link: real nobody: {refused:#x}");
    check!(call(SYS_SETRESUID, 0, 65534, NONE) == 0, "lower");
    // No third user and no capability to fetch one.
    check!(call(SYS_SETUID, 1000, 0, 0) == EPERM, "a user it never had");
    let mut ids = [7u32; 3];
    let [r, e, s] = [0, 1, 2].map(|i| &raw mut ids[i] as u64);
    check!(call(SYS_GETRESUID, r, e, s) == 0, "getresuid");
    check!(ids == [0, NOBODY, 0], "getresuid: {ids:?}");
    check!(call(SYS_SETRESUID, NONE, 0, NONE) == 0, "return");
    check!(now() == Cred::ROOT, "came back as {:?}", now());

    // Given up in all three, or by a stamp from outside: no way back.
    check!(call(SYS_SETRESUID, NONE, 65534, NONE) == 0, "lower again");
    check!(
        call(SYS_SETRESUID, 65534, 65534, 65534) == 0,
        "give up while lowered"
    );
    for (nr, a1, a2, a3) in [
        (SYS_SETUID, 0, 0, 0),
        (SYS_SETREUID, 0, NONE, 0),
        (SYS_SETRESUID, NONE, 0, NONE),
    ] {
        check!(call(nr, a1, a2, a3) == EPERM, "{nr} undid it");
    }
    check!(now().caps == 0, "caps {:#x}", now().caps);
    credentials::set(task::current(), Cred::ROOT);
    lower(task::current(), NOBODY)?;
    credentials::set(task::current(), Cred::new(NOBODY, 0, 0, 0, 0));
    check!(call(SYS_SETUID, 0, 0, 0) == EPERM, "past a stamp");
    credentials::set(task::current(), Cred::ROOT);
    Ok(())
}

/// Who may take which id: the three calls' rules without privilege, and user 0
/// for nobody who has not got it.
pub fn ids_rules() -> Result<(), String> {
    // A holder of the capability that is not root may be any user but root.
    become_task(Cred::new(5, 5, CAP_SETUID, 0, 0))?;
    check!(call(SYS_SETRESUID, NONE, 0, NONE) == EPERM, "minted root");
    check!(call(SYS_SETRESUID, 6, 7, 8) == 0, "three users");
    check!(now().caps == CAP_SETUID, "caps: {:#x}", now().caps);
    // The same three without it.
    credentials::drop_caps(task::current(), CAP_SETUID);
    check!(three(Whose::User) == [6, 7, 8], "{:?}", three(Whose::User));
    check!(call(SYS_SETUID, 7, 0, 0) == EPERM, "gave up nothing");
    // `setreuid` takes no saved id for the real one, `setresuid` does.
    check!(call(SYS_SETREUID, 8, NONE, 0) == EPERM, "setreuid(8, -1)");
    check!(call(SYS_SETREUID, 7, 6, 0) == 0, "swap");
    check!(three(Whose::User) == [7, 6, 6], "{:?}", three(Whose::User));
    check!(call(SYS_SETRESUID, 9, NONE, NONE) == EPERM, "user 9");
    check!(call(SYS_SETUID, 7, 0, 0) == 0, "setuid to the real id");
    check!(three(Whose::User) == [7, 7, 6], "{:?}", three(Whose::User));
    check!(call(SYS_SETREUID, NONE, 7, 0) == 0, "no change");
    check!(three(Whose::User) == [7, 7, 6], "{:?}", three(Whose::User));

    // Capabilities withheld while they are put away stay withheld.
    credentials::set(task::current(), Cred::ROOT);
    lower(task::current(), NOBODY)?;
    credentials::drop_caps(task::current(), credentials::CAP_INPUT_RAW);
    check!(call(SYS_SETRESUID, NONE, 0, NONE) == 0, "return");
    check!(
        now().caps == Cred::ROOT.caps & !credentials::CAP_INPUT_RAW,
        "caps {:#x}",
        now().caps
    );
    credentials::set(task::current(), Cred::ROOT);
    Ok(())
}

/// A lowered task is not in the hands of the user it lowered itself to; a fork
/// runs on with what its parent held, a new program does not.
pub fn ids_of_others() -> Result<(), String> {
    become_task(Cred::ROOT)?;
    let fork = || task::spawn_fork().map_err(|error| format!("fork: {error}"));
    let (service, stranger) = (fork()?, fork()?);
    lower(service, NOBODY)?;
    credentials::set(stranger, Cred::new(NOBODY, NOBODY, 0, 0, 0));
    let kill = |from: usize, to: usize| {
        signal::kill(from, to as i64, 0, SigInfo::user(from, signal::SI_USER))
    };
    check!(
        kill(stranger, service) == Err(SignalError::NotPermitted),
        "nobody signals a lowered service"
    );
    check!(kill(service, stranger).is_ok(), "its effective user's task");

    lower(task::current(), NOBODY)?;
    let share = task::ThreadShare {
        files: false,
        fs: false,
    };
    let thread = task::spawn_thread_sharing("ids", process::USER_STACK_TOP, 0, 0, share)
        .map_err(|error| format!("thread: {error}"))?;
    let child = fork()?;
    let program = service;
    credentials::inherit_program(task::current(), program);
    let back = |slot| credentials::change_ids(slot, Whose::User, Change::One(0));
    check!(back(child).is_ok(), "a fork lost its parent's ids");
    check!(credentials::of(child) == Cred::ROOT, "the fork's caps");
    check!(back(thread).is_ok(), "a thread lost its maker's ids");
    check!(back(program).is_err(), "a program found the way up");
    credentials::settle(task::current());
    check!(back(task::current()).is_err(), "after settling");
    credentials::set(task::current(), Cred::ROOT);
    task::harness::reset();
    Ok(())
}

/// `os.lazy.identity.v1`: the same rules, for the caller, and audited.
pub fn ids_through_messenger() -> Result<(), String> {
    become_task(Cred::ROOT)?;
    audit::reset();
    let result = with_services(|_| {
        let client = wire::Client::try_connect(Direct).map_err(|_| "connect")?;
        let ids = |real, effective, saved| wire::Ids {
            real,
            effective,
            saved,
        };
        let get = || client.get().map_err(|error| format!("get: {error:?}"));
        check!(get()?.user == ids(0, 0, 0), "root: {:?}", get()?.user);
        let group = client.set_group(None, Some(5), None);
        check!(group.is_ok(), "group: {group:?}");
        check!(client.set_user(None, Some(NOBODY), None).is_ok(), "lower");
        check!(get()?.user == ids(0, NOBODY, 0), "{:?}", get()?.user);
        check!(audit::allows() == 0, "an everyday move was recorded");
        check!(get()?.group == ids(0, 5, 0), "{:?}", get()?.group);
        let denials = audit::denials();
        let refused = client.set_user(Some(1000), None, None);
        check!(refused.is_err(), "a third user");
        check!(
            audit::denials() == denials + 1,
            "the refusal is not audited"
        );
        check!(
            client.set_user(Some(u32::MAX), None, None).is_err(),
            "no such user"
        );
        check!(client.set_user(None, Some(0), None).is_ok(), "return");
        check!(now().caps == Cred::ROOT.caps, "caps {:#x}", now().caps);
        let all = Some(1000);
        check!(client.set_user(all, all, all).is_ok(), "give up");
        let last = audit::recent(1).first().map(|event| event.reason_code);
        check!(
            last == Some(reason::IDS_GAVE_UP_ROOT),
            "audited as {last:?}"
        );
        check!(client.set_user(None, Some(0), None).is_err(), "regained");
        check!(get()?.user == ids(1000, 1000, 1000), "{:?}", get()?.user);
        Ok(())
    });
    credentials::set(task::current(), Cred::ROOT);
    channels::reset();
    result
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
        [Resource::Handles, Resource::UserMemory, Resource::Fds].map(of)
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
    for round in 0..3_000u32 {
        memory(8192)?;
        let high = open()?;
        lower(me, NOBODY)?;
        memory(4096)?;
        let low = open()?;
        let mut files = [0i32; 2];
        check!(call(22, files.as_mut_ptr() as u64, 0, 0) == 0, "pipe");
        check!(held(NOBODY) == before.1, "{round}: nobody was billed");
        root_again()?;
        quota::release_for_slot(me, Resource::UserMemory, 4096);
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
    credentials::set(me, Cred::ROOT);
    Ok(())
}

/// Soak: random changes of user and group from root and from a plain user,
/// against what must hold
/// whatever the order: no id from nowhere, no capability beyond the first, none
/// while the effective user is not root, and nothing back once root is gone.
pub fn ids_soak() -> Result<(), String> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let caps = Cred::ROOT.caps & !credentials::CAP_KILL;
    fresh()?;
    let me = task::current();
    let (mut returned, mut gave_up) = (0, 0);
    for round in 0..2_000u32 {
        let root = round % 4 != 0;
        let start = if root {
            Cred::new(0, 0, caps, 0, 0)
        } else {
            Cred::new(1000, 100, 0, 0, 0)
        };
        credentials::set(me, start);
        let mut had_root = root;
        for step in 0..20 {
            let mut pick = || match next() % 5 {
                0 => NONE,
                1 | 2 => 0,
                3 => 1000,
                _ => 2000 + next() % 2,
            };
            let (a, b, c) = (pick(), pick(), pick());
            let before = (now(), three(Whose::User));
            let nr = [SYS_SETUID, SYS_SETREUID, SYS_SETRESUID][(next() % 3) as usize];
            let got = call(nr, a, b, c);
            let (cred, ids) = (now(), three(Whose::User));
            let at = || {
                format!(
                    "{round}.{step}: {nr}({a:#x},{b:#x},{c:#x}) on {before:?}: {cred:?} {ids:?}"
                )
            };
            check!(
                got == 0 || (cred, ids) == before,
                "{} refused, yet changed",
                at()
            );
            let has_root = ids.contains(&0);
            check!(had_root || !has_root, "{} root from nowhere", at());
            let want = if cred.uid == 0 { caps } else { 0 };
            check!(cred.caps == want, "{} caps", at());
            check!(root || ids == [1000; 3], "{} a plain user moved", at());
            // Groups: any while there is the capability, else among one's own.
            let groups = three(Whose::Group);
            let group = [SYS_SETREGID, SYS_SETRESGID][(c % 2) as usize];
            let got = call(group, a, b, c);
            let after = three(Whose::Group);
            check!(
                now().caps == cred.caps && three(Whose::User) == ids,
                "{} user",
                at()
            );
            check!(
                got == 0 || after == groups,
                "{} group refused, yet changed",
                at()
            );
            let foreign = after.iter().any(|id| !groups.contains(id));
            check!(cred.caps != 0 || !foreign, "{} group {after:?}", at());
            returned += u32::from(before.0.uid != 0 && cred.uid == 0);
            gave_up += u32::from(had_root && !has_root);
            had_root = has_root;
        }
    }
    check!(returned > 500 && gave_up > 500, "{returned} and {gave_up}");
    credentials::set(me, Cred::ROOT);
    Ok(())
}
