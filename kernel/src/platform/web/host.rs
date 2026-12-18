//! The host's functions: what the page (or Node) gives the kernel module as
//! its `lazyos` imports (`tools/wasm/host/kernel.mjs`). Each wrapper here is
//! the one place that calls its import; nothing else in the kernel names
//! the host.

use core::sync::atomic::{AtomicU32, AtomicU64};

#[link(wasm_import_module = "lazyos")]
extern "C" {
    /// Write `len` bytes at `ptr` to the console.
    #[link_name = "console_write"]
    fn host_console_write(ptr: *const u8, len: usize);
    /// The host's monotonic clock, in nanoseconds.
    #[link_name = "now_ns"]
    fn host_now_ns() -> u64;
    /// The host's wall clock, in Unix seconds.
    #[link_name = "wall_seconds"]
    fn host_wall_seconds() -> i64;
    /// 64 bits from the host's random generator.
    #[link_name = "random_u64"]
    fn host_random_u64() -> u64;
    /// The run is over: `code` 0 passed, anything else failed.
    #[link_name = "exit"]
    fn host_exit(code: u32);
    /// The index of the first suite case to run (a run resumed after a case
    /// that stopped the kernel).
    #[link_name = "first_case"]
    fn host_first_case() -> u32;
    /// Sleep this Worker until the word at `turn` holds `frame`, then
    /// swap it to 0 and return; leave instead (the Worker ends, never
    /// returning here) once the word at `generation_word` no longer holds
    /// `generation`. The loop runs in the host, so a Worker woken for
    /// another frame runs no WebAssembly.
    #[link_name = "take_turn"]
    fn host_take_turn(turn: *const u32, frame: u32, generation_word: *const u32, generation: u32);
    /// Wake every Worker sleeping on the word at `addr` (`Atomics.notify`).
    #[link_name = "notify32"]
    fn host_notify32(addr: *const u32);
    /// Run task `slot` on a Worker (a recycled one, or a new instance on this
    /// memory): its stack below `frame`, entering
    /// `lazyos_thread(slot, frame, generation)`.
    #[link_name = "start_thread"]
    fn host_start_thread(slot: u32, frame: u32, generation: u32);
    /// The Worker the host runs for `slot` is retired: it leaves its wait
    /// (the slot's word was notified) and the host may give it another task;
    /// with `kill` nonzero it is running its program's code, and the host
    /// ends it.
    #[link_name = "end_thread"]
    fn host_end_thread(slot: u32, kill: u32);
    /// The task this Worker was started for, `generation << 32 | slot`;
    /// all ones on a Worker started for none (the boot's, the timer's).
    #[link_name = "self_task"]
    fn host_self_task() -> u64;
    /// Start the deadline timer's Worker: a kernel instance with its stack
    /// below `stack_top` that calls `wasm_preempt` and sleeps as it says,
    /// waiting on the word at `bell` when it says to wait for one.
    #[link_name = "start_timer"]
    fn host_start_timer(stack_top: u32, bell: *const u32);
    /// Record where a program's way into the kernel finds its words
    /// (`enter_words` below).
    #[link_name = "enter_words"]
    fn host_enter_words(
        user: *const u64,
        state: *const u64,
        taken_at: *const u32,
        turn: *const u32,
        generation: *const u32,
    );
    /// The bytes of the boot volume the host holds for this run (0: none).
    #[link_name = "ramdisk_len"]
    fn host_ramdisk_len() -> u32;
    /// Copy the boot volume's first `len` bytes to `dst`.
    #[link_name = "ramdisk_read"]
    fn host_ramdisk_read(dst: *mut u8, len: u32);
    /// Compile the `len` module bytes at `module` (copied out first) for
    /// this Worker, a program of `wasi` 0 (native) or 1 (WASI, its shared
    /// memory of `min_pages` to `max_pages` made now). Returns 0 when done,
    /// 1 when the module did not compile. Runs no program code.
    #[link_name = "load_program"]
    fn host_load_program(
        module: *const u8,
        len: u32,
        wasi: u32,
        min_pages: u32,
        max_pages: u32,
    ) -> u32;
    /// Instantiate the loaded program (a native one's `lazyos.syscall`
    /// bound to this instance's `syscall` export, a WASI one's imports to
    /// its `wasi_<name>` exports and that gate, nothing else), which runs
    /// its start function, then call its `_start`: all of it program code.
    /// Returns 0 when `_start` returned, 1 when no program is loaded or it
    /// did not instantiate, 2 when the program trapped.
    #[link_name = "start_program"]
    fn host_start_program() -> u32;
    /// Hand this Worker's compiled program and its memory to the Worker
    /// the host will start for thread `slot` of it (stage WA4b): sent in
    /// the run's order, so the host has it before that Worker starts.
    #[link_name = "share_program"]
    fn host_share_program(slot: u32);
    /// Instantiate the program shared with this Worker for its task on the
    /// program's memory and call `wasi_thread_start(tid, arg)`. Returns as
    /// `start_program` does (1 when none was shared).
    #[link_name = "start_thread_program"]
    fn host_start_thread_program(tid: u32, arg: u32) -> u32;
    /// Let go of this Worker's program and its memory, once it has ended.
    #[link_name = "drop_program"]
    fn host_drop_program();
    /// The bytes of this Worker's program memory now (0: no program).
    #[link_name = "user_bytes"]
    fn host_user_bytes() -> u64;
    /// Copy `len` bytes at offset `src` of this Worker's program memory to
    /// `dst`; 0 when done, nonzero (nothing copied) when out of its bounds.
    #[link_name = "user_read"]
    fn host_user_read(dst: *mut u8, src: u32, len: u32) -> u32;
    /// Copy `len` bytes at `src` to offset `dst` of this Worker's program
    /// memory; as `user_read`.
    #[link_name = "user_write"]
    fn host_user_write(dst: u32, src: *const u8, len: u32) -> u32;
    /// Grow this Worker's program memory to at least `bytes`; 0 when done.
    #[link_name = "user_grow"]
    fn host_user_grow(bytes: u64) -> u32;
    /// Sync the `count` pages at offset `va` of this Worker's program
    /// memory with the frames listed at `frames` (`count` addresses, each
    /// at its address plus `offset` in this memory): copy each page that
    /// differs to its frame (`push` nonzero), or every frame to its page.
    /// 0 when nothing differed, 1 when a page did (a push), 2 (nothing
    /// done) when the pages are not inside the program's memory.
    #[link_name = "user_sync"]
    fn host_user_sync(va: u32, frames: *const u64, count: u32, offset: u64, push: u32) -> u32;
    /// Sleep this Worker until the word at `addr` no longer holds `value`
    /// (a notify), or for up to `ns` nanoseconds (`Atomics.wait`).
    #[link_name = "wait32"]
    fn host_wait32(addr: *const u32, value: u32, ns: u64);
    /// The screen (stage WA3): `width` x `height` pixels of 4 bytes at
    /// `base`, rows `width * 4` apart; its damage map is `words` words at
    /// `dirty` (bit `y % 32` of word `y / 32` per row), and the word at
    /// `pending` is set to 1 and notified when damage waits.
    #[link_name = "screen"]
    fn host_screen(
        base: u32,
        width: u32,
        height: u32,
        dirty: *const u32,
        words: u32,
        pending: *const u32,
    );
    /// The input ring (stage WA3): four header words at `ring` (the head,
    /// the tail, the lost flag, the bell), then `slots` record words.
    #[link_name = "input_ring"]
    fn host_input_ring(ring: *const u32, slots: u32);
    /// Frames of the machine stack the gate spends before a program's call
    /// enters the kernel (`arch::wasm::probe`): what this host's Workers
    /// can spare.
    #[link_name = "stack_reserve"]
    fn host_stack_reserve() -> u32;
}

/// Write `bytes` to the host's console.
pub fn write(bytes: &[u8]) {
    // SAFETY: the import reads `len` bytes at `ptr` of this memory, which
    // `bytes` holds, and keeps nothing.
    unsafe { host_console_write(bytes.as_ptr(), bytes.len()) }
}

/// The host's monotonic clock in nanoseconds.
pub fn now_ns() -> u64 {
    // SAFETY: the import takes nothing and returns a number.
    unsafe { host_now_ns() }
}

/// The host's wall clock in Unix seconds.
pub fn wall_clock() -> i64 {
    // SAFETY: as `now_ns`.
    unsafe { host_wall_seconds() }
}

/// 64 bits from the host's random generator.
pub fn random() -> u64 {
    // SAFETY: as `now_ns`.
    unsafe { host_random_u64() }
}

/// End the run with `code`.
pub fn finish(code: u32) {
    // A panic's tail may end without a newline: it reaches the log too.
    super::pio::flush_console();
    // SAFETY: the import records the code and stops the Worker.
    unsafe { host_exit(code) }
}

/// Park this Worker until `turn` names `frame`, and take the turn (the
/// word goes back to 0). A Worker whose `generation` word moves on first
/// leaves for good: the host unwinds it to its pool, or, with a program's
/// frames under the call, stops it there and ends it.
pub fn take_turn(turn: &AtomicU32, frame: u32, generation_word: &AtomicU32, generation: u32) {
    // SAFETY: the import reads and swaps the two words named, live statics
    // of the shared memory, with atomic operations, and blocks this Worker.
    // When it leaves it throws through this frame and runs no Rust drop,
    // which is sound because the caller (a parked Worker) holds nothing.
    unsafe { host_take_turn(turn.as_ptr(), frame, generation_word.as_ptr(), generation) }
}

/// Wake every Worker sleeping on `word`.
pub fn notify(word: &AtomicU32) {
    // SAFETY: the import only wakes the waiters of the word `word` names,
    // a live static of the shared memory; it writes nothing.
    unsafe { host_notify32(word.as_ptr()) }
}

/// Start a Worker for task `slot` at the fresh context `frame`.
pub fn start_thread(slot: usize, frame: u32, generation: u32) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: the import only asks the host for a Worker; the new instance
    // waits for its turn before it touches memory, and instantiating it
    // writes none (a shared memory's data segments are passive, laid once
    // by the first instance's `__wasm_init_memory`).
    unsafe { host_start_thread(slot, frame, generation) }
}

/// The Worker the host runs for `slot` is retired (`threads::retire`);
/// `kill` when it runs its program's code still, which the host ends.
pub fn end_thread(slot: usize, kill: bool) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: the import only tells the host that Worker is retired; it
    // holds nothing and runs no kernel code again for this slot.
    unsafe { host_end_thread(slot, u32::from(kill)) }
}

/// The task this Worker was started for and its slot's generation then;
/// `None` on a Worker started for none.
pub fn self_task() -> Option<(usize, u32)> {
    // SAFETY: as `now_ns`.
    let word = unsafe { host_self_task() };
    (word != u64::MAX).then_some(((word & 0xffff_ffff) as usize, (word >> 32) as u32))
}

/// Tell the host where the words of a program's way into the kernel are
/// (`arch::wasm::preempt`, `enter.mjs`): `USER`, and the per-slot states,
/// taken frames, turns and generations, each array by its first word.
pub fn enter_words(
    user: &AtomicU64,
    state: &AtomicU64,
    taken_at: &AtomicU32,
    turn: &AtomicU32,
    generation: &AtomicU32,
) {
    // SAFETY: the import records the five addresses, of statics that live
    // for the whole run; the host reads and swaps those words (and the
    // per-slot words after them) with atomics only.
    unsafe {
        host_enter_words(
            user.as_ptr(),
            state.as_ptr(),
            taken_at.as_ptr(),
            turn.as_ptr(),
            generation.as_ptr(),
        )
    }
}

/// Start the deadline timer's Worker (see the import).
pub fn start_timer(stack_top: u64, bell: &AtomicU32) {
    let top = u32::try_from(stack_top).unwrap_or(0);
    // SAFETY: the import starts a Worker whose stack is the `stack_top`
    // region the caller leaked for it, and that only waits on `bell`, a
    // live static of the shared memory.
    unsafe { host_start_timer(top, bell.as_ptr()) }
}

/// The index of the first suite case this run executes.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn resume_at() -> usize {
    // SAFETY: as `now_ns`.
    unsafe { host_first_case() as usize }
}

/// The bytes of the boot volume the host holds (0: none).
pub fn ramdisk_len() -> usize {
    // SAFETY: as `now_ns`.
    unsafe { host_ramdisk_len() as usize }
}

/// Copy the boot volume into `dst` (its first `dst.len()` bytes).
pub fn ramdisk_read(dst: &mut [u8]) {
    let len = u32::try_from(dst.len()).unwrap_or(u32::MAX);
    // SAFETY: the import writes at most `len` bytes at `dst`, which `dst`
    // holds, and keeps nothing.
    unsafe { host_ramdisk_read(dst.as_mut_ptr(), len) }
}

/// How a program the host ran on this Worker ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// `_start` (a thread's `wasi_thread_start`) returned.
    Returned,
    /// The module did not instantiate (or none was loaded).
    Refused,
    /// The program trapped.
    Trapped,
}

/// Compile `module`, which the loader found to be `program`, as this
/// Worker's program (see the import); false when it did not compile. The
/// host keeps a copy: `module` may go before the program runs.
pub fn load_program(module: &[u8], program: wasmprog::Program) -> bool {
    let Ok(len) = u32::try_from(module.len()) else {
        return false;
    };
    let wasi = u32::from(program.kind == wasmprog::Kind::Wasi);
    // SAFETY: the import copies `len` bytes at `module`, which `module`
    // holds, before it compiles them, and keeps no pointer into them. It
    // runs no program code: instantiation is `start_program`'s.
    unsafe {
        host_load_program(
            module.as_ptr(),
            len,
            wasi,
            program.min_pages,
            program.max_pages,
        ) == 0
    }
}

/// Run the program `load_program` loaded on this Worker (see the import).
pub fn start_program() -> Ran {
    // SAFETY: the import instantiates the program and calls its `_start`,
    // which enter the kernel only through the `syscall`, `wasi_*` and
    // `lazyos_atomic_*` exports; it takes no pointer.
    ran(unsafe { host_start_program() })
}

/// Share this Worker's program with the Worker of its new thread `slot`.
pub fn share_program(slot: usize) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: as `now_ns`: the import only posts the host's own objects.
    unsafe { host_share_program(slot) }
}

/// Run thread `tid` of the program shared with this Worker (see the
/// import).
pub fn start_thread_program(tid: u32, arg: u32) -> Ran {
    // SAFETY: as `start_program`: program code from `wasi_thread_start`.
    ran(unsafe { host_start_thread_program(tid, arg) })
}

/// The answer of a program's run.
fn ran(code: u32) -> Ran {
    match code {
        0 => Ran::Returned,
        1 => Ran::Refused,
        _ => Ran::Trapped,
    }
}

/// Let go of the program that ran on this Worker: its memory (up to
/// 1 GiB) goes with it, now rather than when the Worker is next reused.
pub fn drop_program() {
    // SAFETY: as `now_ns`: the import takes and returns nothing.
    unsafe { host_drop_program() }
}

/// The bytes of this Worker's program memory (0: none).
pub fn user_bytes() -> u64 {
    // SAFETY: as `now_ns`.
    unsafe { host_user_bytes() }
}

/// Copy `len` bytes of program memory at `src` to `dst`; false (nothing
/// copied) when the range is not inside it.
///
/// # Safety
///
/// `dst` is valid for writes of `len` bytes (it may be uninitialized: the
/// host writes it, never reads it).
pub unsafe fn user_read(dst: *mut u8, src: u32, len: usize) -> bool {
    let Ok(len) = u32::try_from(len) else {
        return false;
    };
    // SAFETY: the caller's contract: `dst` takes `len` bytes; the import
    // writes at most those and checks the program side's range itself.
    unsafe { host_user_read(dst, src, len) == 0 }
}

/// Copy `src` into program memory at `dst`; false (nothing copied) when the
/// range is not inside it.
pub fn user_write(dst: u32, src: &[u8]) -> bool {
    let Ok(len) = u32::try_from(src.len()) else {
        return false;
    };
    // SAFETY: the import reads `len` bytes at `src`, which `src` holds; it
    // checks the program side's range itself.
    unsafe { host_user_write(dst, src.as_ptr(), len) == 0 }
}

/// Sync the copy at `va` of this Worker's program memory with `frames`,
/// whose kernel views are each frame plus `offset` (see the import): a push
/// (`push`) or a pull. Whether a pushed page differed; `None` (nothing
/// done) when the copy is not inside the program's memory.
pub fn user_sync(
    va: u64,
    frames: &[crate::mem::PhysAddr],
    offset: u64,
    push: bool,
) -> Option<bool> {
    let va = u32::try_from(va).ok()?;
    let count = u32::try_from(frames.len()).ok()?;
    // SAFETY: `PhysAddr` is a transparent `u64`, so the import reads
    // `count` addresses from the slice; it reads and writes only the
    // frames' pages, which the caller holds (a buffer it keeps under the
    // registry's lock), and the program's pages, which it checks itself.
    let done =
        unsafe { host_user_sync(va, frames.as_ptr().cast(), count, offset, u32::from(push)) };
    match done {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Grow this Worker's program memory to at least `bytes`.
pub fn user_grow(bytes: u64) -> bool {
    // SAFETY: as `now_ns`: the import grows a memory the kernel's does not
    // share.
    unsafe { host_user_grow(bytes) == 0 }
}

/// Sleep this Worker until `word` moves from `value` or `ns` pass.
pub fn wait32(word: &AtomicU32, value: u32, ns: u64) {
    // SAFETY: the import waits on the word `word` names, a live static of
    // the shared memory, with an atomic wait; it writes nothing.
    unsafe { host_wait32(word.as_ptr(), value, ns) }
}

/// Tell the host where the screen and its damage words are (`screen`).
pub fn screen(
    base: usize,
    width: usize,
    height: usize,
    dirty: &AtomicU32,
    words: usize,
    pending: &AtomicU32,
) {
    let narrow = |value: usize| u32::try_from(value).unwrap_or(0);
    // SAFETY: the import records the addresses of statics that live for
    // the whole run (`dirty` the first of `words` of them) and of the
    // framebuffer the handoff laid out; the host reads and clears the words
    // with atomics only and reads the framebuffer's bytes.
    unsafe {
        host_screen(
            narrow(base),
            narrow(width),
            narrow(height),
            dirty.as_ptr(),
            narrow(words),
            pending.as_ptr(),
        )
    }
}

/// Tell the host where the input ring is: its first header word, then
/// `slots` records (`input::Ring`).
pub fn input_ring(head: &AtomicU32, slots: usize) {
    // SAFETY: `head` is the first word of the `#[repr(C)]` static ring,
    // which lives for the whole run; the host writes its slots, head, lost
    // flag and bell with atomics only.
    unsafe { host_input_ring(head.as_ptr(), u32::try_from(slots).unwrap_or(0)) }
}

/// Frames the gate's stack probe spends on this host (`arch::wasm::probe`).
pub fn stack_reserve() -> u32 {
    // SAFETY: as `now_ns`.
    unsafe { host_stack_reserve() }
}
