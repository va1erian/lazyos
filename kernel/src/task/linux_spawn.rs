//! Creating Linux-ABI tasks from a static ELF image: the kernel's own
//! start-up path ([`spawn_linux`]) and the supervised-child path
//! ([`spawn_linux_child`], [`spawn_linux_child_env`]) that `spawnv` takes for
//! the Linux personality.
//!
//! Split out of `task/mod.rs` so the two variants share one body instead of
//! growing that file.

use super::*;
use crate::process::image::Image;

/// Create a Linux task from a static ELF image. Returns its slot index.
///
/// The program is started by the kernel: it has no parent, leads its own
/// process group and session, and runs as root.
pub fn spawn_linux<I: Image + ?Sized>(
    name: &'static str,
    elf: &I,
    argv0: &str,
) -> Result<usize, &'static str> {
    spawn_linux_in(name, elf, &[argv0.as_bytes()], &[], None, None)
}

/// Create a kernel-started Linux task with a full `argv` (BusyBox's `sh -c`,
/// used by the ABI bench to run one command and print its result).
pub fn spawn_linux_args<I: Image + ?Sized>(
    name: &'static str,
    elf: &I,
    argv: &[&str],
) -> Result<usize, &'static str> {
    spawn_linux_in(name, elf, &as_bytes(argv), &[], None, None)
}

/// Create a Linux task that is a child of the calling task, with `argv`.
///
/// This is how the userspace `init` supervises a musl program (a desktop app):
/// the child inherits the supervisor's credentials, process group and session,
/// and its exit is reaped with `reap_child` exactly like a native child.
/// The harness's `&str` shorthand; `spawnv` uses [`spawn_linux_child_env`].
#[cfg(lazyos_tests)]
pub fn spawn_linux_child<I: Image + ?Sized>(
    name: &'static str,
    elf: &I,
    argv: &[&str],
) -> Result<usize, &'static str> {
    spawn_linux_in(name, elf, &as_bytes(argv), &[], Some(current()), None)
}

/// [`spawn_linux_child`] with byte-string `argv` and an environment (`spawnv`):
/// both reach the start stack exactly as given, one item per entry, without
/// their NUL terminators (the loader adds them).
pub fn spawn_linux_child_env<I: Image + ?Sized>(
    name: &'static str,
    elf: &I,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Result<usize, &'static str> {
    spawn_linux_in(name, elf, argv, envp, Some(current()), None)
}

/// [`spawn_linux_child_env`] for a WASI child given `preopens`, a block
/// `process::preopens::valid` accepted: kept for the child before it can
/// run, as its argument blocks are.
pub fn spawn_linux_child_preopens<I: Image + ?Sized>(
    name: &'static str,
    elf: &I,
    argv: &[&[u8]],
    envp: &[&[u8]],
    preopens: Vec<u8>,
) -> Result<usize, &'static str> {
    spawn_linux_in(name, elf, argv, envp, Some(current()), Some(preopens))
}

/// The bytes of each `&str` item.
fn as_bytes<'a>(items: &[&'a str]) -> Vec<&'a [u8]> {
    items.iter().map(|item| item.as_bytes()).collect()
}

/// Shared body: load `elf` into a fresh address space and register the task.
/// The image is loaded before the task table is locked (it may be streamed
/// from disk); a failure frees the partial address space through the guard.
fn spawn_linux_in<I: Image + ?Sized>(
    name: &'static str,
    elf: &I,
    argv: &[&[u8]],
    envp: &[&[u8]],
    parent: Option<usize>,
    preopens: Option<Vec<u8>>,
) -> Result<usize, &'static str> {
    let aspace = mem::new_user_table().ok_or("out of memory")?;
    let guard = mem::UserTableGuard::new(aspace);
    // A WASI program has no start stack: it asks for its blocks (WA4a).
    #[cfg(target_arch = "wasm32")]
    let blocks = (argv.to_vec(), envp.to_vec());
    let argv = user_process::linux::nul_terminated(argv);
    let envp = user_process::linux::nul_terminated(envp);
    // A kernel-started program is root; a supervised child's auxiliary
    // vector reports root too (its credentials are stamped after loading).
    // The segments are charged to the uid the child inherits (#265).
    let uid = parent.map_or(0, |slot| credentials::of(slot).uid);
    let started = user_process::linux::load_image(guard.table(), elf, &argv, &envp, (0, 0), uid)
        .map_err(|error| error.message())?;

    let mut tasks = TASKS.lock();
    let (index, stack) = kstack::claim_slot(&tasks).map_err(kstack::ClaimError::message)?;
    // Resolve the parent before the slot is filled, so a bad parent cannot
    // leave a half-registered task.
    let (parent_slot, pgid, sid) = match parent {
        Some(parent) => {
            let parent_task = tasks[parent].as_ref().ok_or("no parent task")?;
            (parent, parent_task.pgid, parent_task.sid)
        }
        // A kernel-started program leads its own group and session.
        None => (0, index, index),
    };
    guard.commit();

    let top = stack.top();
    // SAFETY: `top` is the new slot's own kernel stack, which no task runs on.
    let rsp = unsafe { crate::arch::exec::new_context(top, started.entry, started.sp) };
    let class = PriorityClass::Normal;
    let starter = parent.and_then(|at| tasks[at].as_ref());
    let (sched, weight) = linuxstate::program_sched(starter, false, class);
    let pass = virtual_now(&tasks);

    // A supervised child starts with its supervisor's credentials, a
    // kernel-started program with the root default: the slot may still hold a
    // dead task's identity.
    match parent {
        Some(parent) => credentials::inherit_program(parent, index),
        None => credentials::reset_for_task(index),
    }
    // A new program starts with clean x87/SSE registers.
    fpu::reset(index);
    signal::thread_born(index, None);
    tasks[index] = Some(Task {
        name,
        kind: Kind::Linux,
        aspace,
        kstack_top: top,
        kstack: Some(stack),
        frame: rsp,
        state: TaskState::Runnable,
        class,
        weight,
        pass,
        cpu_ticks: 0,
        wake_reason: None,
        clear_child_tid: 0,
        parent: parent_slot,
        pgid,
        sid,
        exit_status: 0,
        // On WebAssembly a WASI program's native break starts past its
        // initial memory, as a native program's does (`started.brk`), never
        // over its data at offset 0: what `sbrk(0)` answers. Its libc grows
        // the memory itself, so its buffer copies go at the memory's end
        // (`ipc::shared::copies::place_at_end`) and a native `sbrk` that
        // would move the break is refused (`arch::aspace::grow_private`).
        heap_break: if cfg!(target_arch = "wasm32") {
            started.brk
        } else {
            0
        },
        tls: 0,
        fds: FdTable::standard(),
        cwd: None,
        linux: LinuxExtras {
            sched,
            ..LinuxExtras::default()
        },
        output: Vec::new(),
        input: VecDeque::new(),
        guard: guard::State::new(),
    });
    // Before the task can run: it reads them in its first calls.
    #[cfg(target_arch = "wasm32")]
    user_process::set_task_blocks(index, &blocks.0, &blocks.1);
    if let Some(block) = preopens {
        user_process::preopens::set(index, block);
    }
    super::runq::sync(&tasks, index);
    // A CPU with nothing to do may start it now (S8.3c).
    super::kick::place(&tasks, index);
    register_bumps(aspace, started.brk, user_process::linux::MMAP_BASE);
    Ok(index)
}
