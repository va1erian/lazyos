//! The clock ids, and whom a clock may be read by.

use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::ipc::kernel_services::process;
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_process_v1 as wire;

const GETTIME: u64 = 228;
const GETRES: u64 = 229;
const NANOSLEEP: u64 = 230;

/// A tick, which is as much as a stranger is told.
const TICK: u64 = 10 * MS;

/// `clock_gettime(id)` in nanoseconds, or the errno.
pub(super) fn gettime(id: u64) -> Result<u64, u64> {
    let mut out = [0u64; 2];
    match sys(GETTIME, [id, out.as_mut_ptr() as u64, 0, 0]) {
        0 => Ok(out[0] * 1_000_000_000 + out[1]),
        errno => Err(errno),
    }
}

/// The id of the processor time of `number`, as the C library makes it.
pub(super) fn clock_of(number: usize, thread: bool, counted: u32) -> u64 {
    u64::from(!(number as u32) << 3 | u32::from(thread) << 2 | counted)
}

/// Every id there is can be read and has a resolution; no other can.
pub fn ids() -> Result<(), String> {
    const EOPNOTSUPP: u64 = (-95i64) as u64;
    const BAD: u64 = 0xffff_8000_0000_0000;
    fresh();
    let pid = fork()?;
    let thread = thread_of(pid)?;
    run(thread, MS);
    task::harness::switch_current(pid);
    for id in (0..=9).chain([11]) {
        let (time, again) = (gettime(id), gettime(id));
        check!(time.is_ok() && time <= again, "{id}: {time:x?}, {again:x?}");
        check!(sys(GETRES, [id, 0, 0, 0]) == 0, "{id}: no resolution");
    }
    let wall = gettime(0).map_err(|e| format!("{e:#x}"))?;
    let tai = gettime(11).map_err(|e| format!("{e:#x}"))?;
    check!(tai - wall < 1_000 * MS, "TAI is {} ns off", tai - wall);
    let no_device = clock_of(3, false, 3);
    for id in [10, 12, 16, 17, 9999, u64::from(u32::MAX), no_device] {
        check!(gettime(id) == Err(EINVAL), "clock {id:#x} exists");
        check!(sys(GETRES, [id, 0, 0, 0]) == EINVAL, "{id:#x} has a res");
    }
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let faults: Vec<u64> = [0, 1, 2, 3, 4, 7]
        .map(|id| sys(GETTIME, [id, BAD, 0, 0]))
        .into();
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    check!(faults.iter().all(|&e| e == EFAULT), "{faults:x?}");
    // The caller's own by number, by 0 and by name are one.
    for (named, numbers) in [(2, [0, pid]), (3, [0, pid])] {
        for number in numbers {
            let id = clock_of(number, named == 3, 2);
            let times = [gettime(named), gettime(id), gettime(named)];
            check!(
                times[0].is_ok() && times.is_sorted(),
                "{number} by {id:#x}: {times:x?}"
            );
        }
    }
    let user = gettime(clock_of(0, false, 1)).map_err(|e| format!("{e:#x}"))?;
    let all = gettime(2).map_err(|e| format!("{e:#x}"))?;
    check!(user <= all, "{user} in the program, {all} in all");
    // A thread's is less than the process's, and only its own process has it.
    let one = gettime(clock_of(thread, true, 2)).map_err(|e| format!("{e:#x}"))?;
    check!((MS - 1_000..all).contains(&one), "{one} of {all}");
    let as_process = gettime(clock_of(thread, false, 2));
    check!(as_process == Err(EINVAL), "a thread as a process");
    // Nobody waits on them, and other ids are as wrong there as here.
    let nap = [0u64, 1];
    for (id, errno) in [
        (2, EOPNOTSUPP),
        (3, EOPNOTSUPP),
        (4, EOPNOTSUPP),
        (10, EINVAL),
    ] {
        let got = sys(NANOSLEEP, [id, 0, nap.as_ptr() as u64, 0]);
        check!(got == errno, "clock_nanosleep({id}) = {got:#x}");
    }
    end(&[pid, thread])
}

/// A process's time is there for its own user exactly, for another in whole ticks,
/// and for a confined program only if it is its own.
pub fn of_others() -> Result<(), String> {
    fresh();
    let (me, target) = (fork()?, fork()?);
    let stranger = thread_of(target)?;
    run(target, 13 * MS);
    let id = clock_of(target, false, 2);
    for (uid, same) in [(1000, true), (1001, false)] {
        credentials::set(me, Cred::new(1000, 1000, 0, 0, 0));
        credentials::set(target, Cred::new(uid, uid, 0, 0, 0));
        task::harness::switch_current(me);
        let time = gettime(id).map_err(|e| format!("{uid}: {e:#x}"))?;
        let whole = of(Whose::Process(target))?;
        let exact = whole.total();
        if same {
            check!(time == exact, "{time} of {exact}");
        } else {
            let coarse = whole.user / TICK * TICK + whole.system / TICK * TICK;
            check!(time == coarse && time != exact, "{time} of {exact}");
        }
        let other = gettime(clock_of(stranger, true, 2));
        check!(other == Err(EINVAL), "another's thread: {other:x?}");
        task::harness::switch_current(task::KERNEL_TASK);
    }
    task::harness::finish(target, 0);
    task::harness::finish(stranger, 0);
    end(&[me, target, stranger])?;
    check!(gettime(id) == Err(EINVAL), "a pid that is gone has a clock");
    check!(process::cpu_time(Whose::Process(target)).is_none(), "gone");
    Ok(())
}

/// `os.lazy.process.v1` tells the same times.
pub fn service() -> Result<(), String> {
    fresh();
    published(|| {
        let client = wire::Client::try_connect(Direct).map_err(|e| format!("{e:?}"))?;
        let said = |e| format!("{:#x}", code::<()>(Err(e)));
        let pid = fork()?;
        let thread = thread_of(pid)?;
        run(pid, MS);
        run(thread, 2 * MS);
        let whole = of(Whose::Process(pid))?;
        let info = client.describe(pid as u32).map_err(said)?;
        check!(
            (info.time.user, info.time.system) == (whole.user, whole.system),
            "{:?}, {whole:?}",
            info.time
        );
        let one = client
            .describe_thread(pid as u32, thread as u32)
            .map_err(said)?;
        let own = of(Whose::Thread(thread))?;
        check!(
            (one.time.user, one.children_time.user) == (own.user, 0),
            "{:?}, {own:?}",
            one.time
        );
        task::harness::finish(thread, 0);
        task::harness::finish(pid, 0);
        let news = client
            .wait_child(pid as u32, false, false, 0)
            .map_err(said)?;
        check!(news.time.user >= whole.user, "{:?}, {whole:?}", news.time);
        let me = client.describe(0).map_err(said)?;
        check!(
            me.children_time.user >= news.time.user,
            "{:?}, {:?}",
            me.children_time,
            news.time
        );
        Ok(())
    })?;
    end(&[])
}
