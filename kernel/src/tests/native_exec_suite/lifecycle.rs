//! Spawn, descriptor/argument inheritance, reaping, failure paths and the `&`
//! lifecycle of `execve`d native programs (see the parent module).

use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::ipc::{audit, channels, handles, pipe};
use crate::task::{signal, FdKind, TaskState};

const SYS_READ: u64 = 0;
const SYS_PIPE: u64 = 22;
const SYS_DUP2: u64 = 33;
const SYS_WAIT4: u64 = 61;
const SYS_EXECVE: u64 = 59;

const ENOENT: i64 = 2;
const ENOEXEC: u64 = 8;
const EAGAIN: u64 = 11;

/// The spawned program is a child of the caller, gets the caller's
/// descriptors (but not `FD_CLOEXEC` ones), its `argv`, and its exit
/// status is what the waiting caller reads; the slot and address space are
/// released by that reap.
pub fn spawn_inherits_fds_args_and_reports_status() -> Result<(), String> {
    fresh();
    let sh = shell()?;
    let mut fds = [0i32; 2];
    let ret = process::linux::dispatch_for_test(SYS_PIPE, fds.as_mut_ptr() as u64, 0, 0);
    check!(ret == 0, "pipe returned {ret:#x}");
    let (read_end, write_end) = (fds[0] as usize, fds[1] as usize);
    // `sh` semantics for `cmd > pipe`: the write end becomes fd 1, the spare
    // read end is close-on-exec.
    let ret = process::linux::dispatch_for_test(SYS_DUP2, write_end as u64, 1, 0);
    check!(ret == 1, "dup2 returned {ret:#x}");
    check!(
        task::fd_set_cloexec(read_end, true),
        "could not mark cloexec"
    );

    let frames_before = mem::frame_stats().live();
    let child = native::spawn(
        fhs::bin::TOP,
        &service_suite::minimal_elf(),
        &["top", "-a", "x y"],
    )
    .map_err(|e| format!("spawn errno {e}"))?;
    check!(
        task::process::ppid_of(child) == sh,
        "native child's ppid is {} (expected the caller {sh})",
        task::process::ppid_of(child)
    );
    check!(task::is_child(child), "is_child() is false for the child");
    check!(
        task::harness::fd_kind_at(child, 0) == FdKind::Terminal,
        "stdin not inherited"
    );
    check!(
        task::harness::fd_kind_at(child, 1) == FdKind::Pipe,
        "stdout did not follow the caller's redirection"
    );
    check!(
        task::harness::fd_kind_at(child, read_end) == FdKind::Closed,
        "an FD_CLOEXEC descriptor leaked into the native child"
    );
    check!(
        task::harness::fd_kind_at(child, write_end) == FdKind::Pipe,
        "an ordinary descriptor was not inherited"
    );

    // Its `argv` reaches it as the block syscall 9 returns, item for item:
    // an argument with a space stays one item.
    task::harness::switch_current(child);
    let mut buf = [0u8; 32];
    let len = process::dispatch_for_test(9, buf.as_mut_ptr() as u64, buf.len() as u64, 0);
    let want = b"top\0-a\0x y\0";
    check!(
        len == want.len() as u64 && &buf[..want.len()] == want,
        "native argv block was {len} bytes: {:?}",
        &buf[..(len as usize).min(32)]
    );
    // Its output follows fd 1 into the pipe instead of the terminal.
    let text = b"hello\n";
    let wrote = process::dispatch_for_test(1, text.as_ptr() as u64, text.len() as u64, 0);
    check!(
        wrote == text.len() as u64,
        "native write returned {wrote:#x}"
    );
    task::harness::switch_current(sh);
    let mut got = [0u8; 16];
    let n =
        process::linux::dispatch_for_test(SYS_READ, read_end as u64, got.as_mut_ptr() as u64, 16);
    check!(
        n == 6 && &got[..6] == text,
        "the pipe read returned {n:#x} / {:?}",
        &got[..6]
    );

    check!(
        task::reap_child_slot(child).is_none(),
        "a running child was reaped"
    );
    task::harness::finish(child, 42);
    check!(
        task::reap_child_slot(child) == Some(42),
        "the exit status did not propagate"
    );
    check!(
        task::reap_child_slot(child).is_none() && !task::is_child(child),
        "the child was reaped twice"
    );
    check!(
        task::snapshot(child).is_none(),
        "the child's slot was not freed"
    );
    check!(
        mem::frame_stats().live() <= frames_before,
        "the native child's address space leaked ({} -> {})",
        frames_before,
        mem::frame_stats().live()
    );
    check!(
        task::fd_close(read_end) && task::fd_close(write_end) && task::fd_close(1),
        "cleanup failed"
    );
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::reset();
    check!(
        pipe::Pipe::live() == 0,
        "{} pipes leaked",
        pipe::Pipe::live()
    );
    Ok(())
}

/// A process that execs a native program waits under its pid as the user the
/// program runs as, for good, whoever its threads were: the other threads end,
/// the pid is that user's and no other's to signal, and the change is recorded
/// once. A launch that fails changes nothing.
pub fn a_launch_settles_the_pid() -> Result<(), String> {
    use crate::ipc::credentials::{change_ids, ids_of, payer_of, reason, Change, Whose};
    let become_uid = |slot, uid| {
        credentials::set(slot, Cred::ROOT);
        change_ids(slot, Whose::User, Change::Each(None, Some(uid), None))
            .map_err(|error| format!("lower: {error:?}"))
    };
    // The effective uid of the leader and of the thread that execs.
    let pairs = [(1000, 1000), (1000, 0), (0, 1000), (0, 0)];
    let mut frames = 0;
    for (round, (leads, execs)) in (0..40).zip(pairs.into_iter().cycle()) {
        fresh();
        let leader = shell()?;
        let thread =
            task::spawn_thread("exec", process::USER_STACK_TOP, 0, 0).map_err(String::from)?;
        become_uid(leader, leads)?;
        become_uid(thread, execs)?;
        task::harness::switch_current(thread);
        check!(
            native::launch(fhs::bin::TOP, b"no ELF image", &["top"]) == Err(ENOEXEC),
            "a corrupt image started"
        );
        check!(
            payer_of(thread) == 0 && task::harness::state(leader) != Some(TaskState::Done),
            "a failed launch cost the way back, or a thread"
        );
        // The leader serves somebody, who must hear that it is gone.
        task::harness::switch_current(leader);
        channels::create().map_err(|error| error.message())?;
        task::harness::switch_current(thread);
        audit::reset();
        let child = native::launch(fhs::bin::TOP, &service_suite::minimal_elf(), &["top"])
            .map_err(|errno| format!("launch errno {errno}"))?;
        check!(
            task::harness::state(leader) == Some(TaskState::Done),
            "the other thread runs on"
        );
        check!(
            handles::entries_for_task(leader).is_empty(),
            "the dead leader keeps its channel"
        );
        for slot in [leader, thread, child] {
            let ids = ids_of(slot, Whose::User);
            check!(
                [ids.real, ids.effective, ids.saved, payer_of(slot)] == [execs; 4],
                "round {round}: slot {slot} has {ids:?}"
            );
        }
        let gave_up = |event: &&audit::AuditEvent| event.reason_code == reason::IDS_GAVE_UP_ROOT;
        let records = audit::recent(8).iter().filter(gave_up).count();
        check!(
            records == usize::from(execs != 0),
            "round {round}: {records} records"
        );
        task::harness::switch_current(task::KERNEL_TASK);
        let other = task::spawn_child("other", &service_suite::minimal_elf()).map_err(to_string)?;
        credentials::set(other, Cred::new(1000, 1000, 0, 0, 0));
        let info = signal::SigInfo::user(other, signal::SI_USER);
        let allowed = signal::kill(other, leader as i64, 0, info).is_ok();
        check!(
            allowed == (execs == 1000),
            "round {round}: user 1000 may signal the pid: {allowed}"
        );
        task::harness::switch_current(thread);
        task::harness::finish(child, 0);
        check!(
            task::reap_child_slot(child) == Some(0),
            "the child's status"
        );
        // Away with all of it, so that the soaks after this one start clean.
        task::harness::finish(thread, 0);
        task::harness::switch_current(task::KERNEL_TASK);
        task::harness::finish(other, 0);
        check!(
            task::reap_child_slot(leader).is_some() && task::reap_child_slot(other).is_some(),
            "round {round}: not reaped"
        );
        task::harness::simulate_tick();
        task::harness::switch_current(task::KERNEL_TASK);
        task::reclaim_pending();
        check!(
            task::snapshot(thread).is_none(),
            "the thread's slot is kept"
        );
        if round == 3 {
            frames = mem::frame_stats().live();
        }
    }
    check!(
        mem::frame_stats().live() <= frames + 8,
        "leaked frames: {frames} -> {}",
        mem::frame_stats().live()
    );
    fresh();
    signal::harness::reset();
    Ok(())
}

/// A launch that loses against another thread's `execve` fails before the
/// program starts. One that loses while the program starts abandons it: the
/// slot comes back, whether the program still ran or had finished, and the
/// process has no child to wait for.
pub fn a_lost_launch_leaves_no_child() -> Result<(), String> {
    fresh();
    let top = || native::launch(fhs::bin::TOP, &service_suite::minimal_elf(), &["top"]);
    let leader = shell()?;
    let thread = task::spawn_thread("exec", process::USER_STACK_TOP, 0, 0).map_err(String::from)?;
    let free = task::free_slots();
    for round in 0..64 {
        let child = native::spawn(fhs::bin::TOP, &service_suite::minimal_elf(), &["top"])
            .map_err(|errno| format!("spawn errno {errno}"))?;
        // The later half finished first, which the process was told.
        let finished = round >= 32;
        if finished {
            task::harness::finish(child, 0);
        }
        task::abandon_child(child);
        check!(!task::has_children(), "round {round}: it is still a child");
        check!(
            finished || signal::pending(leader) & signal::bit(signal::SIGCHLD) == 0,
            "round {round}: SIGCHLD"
        );
        task::harness::switch_current(task::KERNEL_TASK);
        task::harness::simulate_tick();
        task::harness::switch_current(task::KERNEL_TASK);
        task::reclaim_pending();
        task::harness::switch_current(leader);
        check!(
            task::free_slots() == free,
            "round {round}: the slot is kept"
        );
    }
    // The thread is inside its `execve` when the leader's gets there first.
    task::harness::set_kernel_frame(thread).ok_or("no frame")?;
    let aspace = task::harness::aspace(leader).ok_or("no address space")?;
    signal::begin_exec(aspace, leader).map_err(|race| format!("{race:?}"))?;
    task::harness::switch_current(thread);
    check!(top() == Err(EAGAIN), "the loser started a program");
    check!(task::free_slots() == free, "the loser left a child");
    fresh();
    signal::harness::reset();
    Ok(())
}

/// Only the awaited child is reaped, and a task that is not the parent cannot
/// reap it.
pub fn reap_is_specific_to_the_child() -> Result<(), String> {
    fresh();
    let sh = shell()?;
    let first = native::spawn(fhs::bin::TOP, &service_suite::minimal_elf(), &["x"])
        .map_err(|e| format!("spawn errno {e}"))?;
    let second = native::spawn(fhs::bin::CONFCTL, &service_suite::minimal_elf(), &["x"])
        .map_err(|e| format!("spawn errno {e}"))?;
    task::harness::finish(first, 1);
    task::harness::finish(second, 2);
    check!(
        task::reap_child_slot(second) == Some(2),
        "the wrong child was reaped for the second slot"
    );
    check!(
        task::reap_child_slot(second).is_none(),
        "a reaped slot reaped again"
    );
    // The first child is still waiting for its parent to collect it.
    check!(
        task::is_child(first),
        "the unrelated finished child vanished"
    );
    task::harness::switch_current(task::KERNEL_TASK);
    check!(
        task::reap_child_slot(first).is_none(),
        "a task that is not the parent reaped the child"
    );
    task::harness::switch_current(sh);
    check!(
        task::reap_child_slot(first) == Some(1),
        "the parent could not reap its finished child"
    );
    task::harness::reset();
    Ok(())
}

/// Failure paths report the right errno and release everything: a corrupt
/// image is `ENOEXEC`, a full task table `EAGAIN`, an image that is not on the
/// boot volume `ENOENT` through the real `execve` entry point.
pub fn failures_report_errno_without_leaking() -> Result<(), String> {
    fresh();
    shell()?;
    let frames_before = mem::frame_stats().live();
    let slots_before = task::free_slots();
    for attempt in 0..8 {
        let result = native::spawn(fhs::bin::TOP, b"this is not an ELF image", &["x"]);
        check!(
            result == Err(ENOEXEC),
            "attempt {attempt}: corrupt image gave {result:?}, expected ENOEXEC"
        );
    }
    check!(
        task::free_slots() == slots_before,
        "a refused image consumed a task slot"
    );
    check!(
        mem::frame_stats().live() == frames_before,
        "refused images leaked {} frames",
        mem::frame_stats().live() as i64 - frames_before as i64
    );

    // The harness boots without a FAT volume, so the named file is missing.
    let path = b"/bin/top\0";
    let code = process::linux::dispatch_for_test(SYS_EXECVE, path.as_ptr() as u64, 0, 0);
    check!(
        code == failed(ENOENT),
        "execve of a program missing from the volume -> {code:#x}, expected -ENOENT"
    );

    // The kernel heap only grows: the first fill takes the frames it needs
    // from the allocator for good (more or fewer depending on what ran
    // before). A leak is what a second, identical fill still adds.
    //
    // Frames can hide a leak inside heap the first fill already grew, and the
    // heap's bytes in use drift a little with what the task table keeps
    // (caches, free lists). A leak grows with every fill: so the third fill
    // may not leave more behind than the second did (plus a small noise).
    fill_the_table()?;
    let frames_before = mem::frame_stats().live();
    let heap_one = mem::heap_stats().used;
    fill_the_table()?;
    let heap_two = mem::heap_stats().used;
    fill_the_table()?;
    let heap_three = mem::heap_stats().used;
    check!(
        mem::frame_stats().live() <= frames_before,
        "filling the table leaked frames: {frames_before} -> {}",
        mem::frame_stats().live()
    );
    let second = heap_two.saturating_sub(heap_one);
    let third = heap_three.saturating_sub(heap_two);
    crate::trace::test!(
        "native_exec_failures_report_errno_without_leaking:INFO:heap_in_use={heap_one},{heap_two},{heap_three}"
    );
    check!(
        third <= second + 8 * 1024,
        "each fill leaves more behind: {second} then {third} bytes of heap ({heap_one} -> {heap_three})"
    );
    check!(
        third <= 16 * 1024,
        "a fill leaves {third} bytes of heap in use: about 16 bytes a task is already a leak"
    );
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::reset();
    Ok(())
}

/// Fill the task table: the next spawn is `EAGAIN`, and freeing one slot
/// fixes it; then reap everything through the parent so the address spaces
/// are released (`harness::reset` only drops the task entries).
fn fill_the_table() -> Result<(), String> {
    let mut fillers = Vec::new();
    while let Ok(slot) = task::spawn_child("fill", &service_suite::minimal_elf()) {
        fillers.push(slot);
    }
    check!(task::free_slots() == 0, "the table did not fill");
    let result = native::spawn(fhs::bin::TOP, &service_suite::minimal_elf(), &["x"]);
    check!(
        result == Err(EAGAIN),
        "a full table gave {result:?}, expected EAGAIN"
    );
    let last = fillers.pop().ok_or("no filler tasks")?;
    task::harness::finish(last, 0);
    check!(
        task::reap_child_slot(last) == Some(0),
        "could not free a slot"
    );
    let slot = native::spawn(fhs::bin::TOP, &service_suite::minimal_elf(), &["x"])
        .map_err(|e| format!("spawn after freeing a slot: errno {e}"))?;
    check!(task::is_child(slot), "the retry did not start a child");
    fillers.push(slot);
    for slot in fillers {
        task::harness::finish(slot, 0);
        check!(
            task::reap_child_slot(slot).is_some(),
            "could not reap {slot}"
        );
    }
    Ok(())
}

/// `top &`: the shell forks a child, the child runs the native program and
/// waits for it, the shell keeps going without waiting and collects the
/// forked child (and the program's status) later with `wait4`. Nothing may
/// linger afterwards.
pub fn background_program_is_reaped_through_the_shell() -> Result<(), String> {
    fresh();
    let sh = shell()?;
    let slots_before = task::free_slots();
    let frames_before = mem::frame_stats().live();

    // The forked child (shell -> P) runs the program (P -> N).
    let forked = task::spawn_child("fork", &service_suite::minimal_elf()).map_err(to_string)?;
    task::harness::switch_current(forked);
    let program = native::spawn(fhs::bin::TOP, &service_suite::minimal_elf(), &["x"])
        .map_err(|e| format!("spawn errno {e}"))?;
    task::harness::switch_current(sh);

    // The prompt is back: the shell has not blocked, does not own N, and
    // `wait4(-1, WNOHANG)` finds nothing to collect while N still runs.
    check!(
        !task::is_child(program),
        "the shell owns the program directly"
    );
    let mut status = 0u32;
    let ret = process::linux::dispatch_args_for_test(
        SYS_WAIT4,
        u64::MAX,
        &mut status as *mut u32 as u64,
        1,
        0,
    );
    check!(ret == 0, "WNOHANG wait4 with a live job returned {ret:#x}");

    // The program exits and its waiting parent forwards the status.
    task::harness::finish(program, 7);
    task::harness::switch_current(forked);
    let code = task::reap_child_slot(program).ok_or("the program was not reapable")?;
    check!(code == 7, "program status {code}");
    task::harness::finish(forked, code);
    task::harness::switch_current(sh);

    // `wait` in the shell returns the program's status via the forked child.
    let ret = process::linux::dispatch_args_for_test(
        SYS_WAIT4,
        u64::MAX,
        &mut status as *mut u32 as u64,
        0,
        0,
    );
    check!(
        ret == forked as u64,
        "wait4 returned {ret:#x}, expected {forked}"
    );
    check!(
        status >> 8 == 7,
        "wait4 status {status:#x}, expected exit code 7"
    );
    check!(
        task::free_slots() == slots_before,
        "slots leaked: {} free, {} before",
        task::free_slots(),
        slots_before
    );
    check!(
        mem::frame_stats().live() <= frames_before,
        "frames leaked: {} -> {}",
        frames_before,
        mem::frame_stats().live()
    );
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::reset();
    Ok(())
}
