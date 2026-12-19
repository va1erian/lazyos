//! syscall 31: `spawnv`, the argv-vector spawn (fs F3, issue #507).
//!
//! One entry point starts a native or Linux program as a child of the caller,
//! with an `argv` vector, an environment and, optionally, a credential stamp.
//! Paths and arguments may contain spaces: nothing is split or re-joined.
//! `rdi` points at a [`REQ_WORDS`]-word request block (little-endian `u64`s):
//!
//! | word | field |
//! |------|-------|
//! | 0, 1 | `path_ptr`, `path_len` (no NUL; at most [`PATH_MAX`] bytes) |
//! | 2, 3, 4 | `argv_ptr`, `argv_len`, `argc`: `argc` NUL-terminated strings, `argv[0]` included |
//! | 5, 6, 7 | `envp_ptr`, `envp_len`, `envc`: `envc` NUL-terminated `KEY=VALUE` strings |
//! | 8 | `personality`: [`personality::NATIVE`] or [`personality::LINUX`] |
//! | 9 | `cred`: [`cred_mode::INHERIT`], [`cred_mode::AS`] or [`cred_mode::AS_LABELLED`] |
//! | 10..=14 | the credential block (`uid`, `gid`, `caps`, `label_id`, `session`), read for `AS`/`AS_LABELLED` |
//! | 15, 16 | `label_ptr`, `label_len`, read for `AS_LABELLED` |
//! | 17, 18, 19 | only with [`personality::STDIO`]: the caller's descriptors that become the child's 0, 1 and 2 ([`STDIO_TERMINAL`] keeps the terminal) |
//! | 20, 21, 22 | only with [`personality::PREOPENS`]: `preopens_ptr`, `preopens_len`, `preopens_count`, the WASI child's directories ([`super::preopens`]) |
//!
//! Without [`personality::STDIO`] a child starts on the terminal, as always.
//! With it, the block is [`REQ_WORDS_STDIO`] words and the child gets exactly
//! those three descriptors of the caller (shared like `dup`), nothing else: an
//! IDE keeps the pipes of a program it runs under a `dev:` label (issue
//! #529). A descriptor that is out of range or closed is `-EBADF`.
//! [`personality::PREOPENS`] makes the block [`REQ_WORDS_FULL`] words
//! (17-19 are read, and used only with `STDIO`); it is only for a Linux
//! child on WebAssembly, whose `std` personality is WASI (stage WA4a), and
//! `-EINVAL` anywhere else.
//!
//! Everything is validated before anything is allocated or loaded: an
//! overlong path is `-ENAMETOOLONG`; an overlong block or count `-E2BIG`; a
//! zero `argc`, a count that does not match the NULs, a block not ending in
//! NUL, an `envp` entry without `=`, a NUL in the path, non-UTF-8 text a
//! native program could not read, or an unknown selector `-EINVAL`; memory
//! that is not readable user memory `-EFAULT`. The credential modes are the
//! credential gate's `SPAWN`/`SPAWN_LABELLED` (syscall 10) with the same
//! checks and errors. Returns the child's pid (its slot).
//!
//! A native child reads its blocks through syscall 9 ([`super::argstore`]);
//! a Linux child receives them unchanged on its start stack.

use alloc::string::String;
use alloc::vec::Vec;

use super::argstore;
use super::creds::ENOMEM;
use super::creds::{approve_labelled, syscall_error, transition_error, EFAULT, EINVAL, ENOENT};
use super::image::VfsFile;
use super::spawn::{check_exec, intern_service_name};
use crate::fs;
use crate::ipc::credentials::{self, Cred, LabelStamp};
use crate::task;
use crate::user_ptr;

/// `E2BIG`: an argument block or count over its limit.
pub const E2BIG: i64 = 7;
/// `ENAMETOOLONG`: a path over [`PATH_MAX`].
pub const ENAMETOOLONG: i64 = 36;

/// Longest path, in bytes.
pub const PATH_MAX: usize = 255;
/// Largest `argv` block, in bytes (NULs included).
pub const ARGV_MAX: usize = 4096;
/// Largest `envp` block, in bytes (NULs included).
pub const ENVP_MAX: usize = 4096;
/// Most `argv` strings.
pub const ARGC_MAX: u64 = 64;
/// Most `envp` strings.
pub const ENVC_MAX: u64 = 64;
/// Words in the request block.
pub const REQ_WORDS: usize = 17;
/// Words in a request block with [`personality::STDIO`].
pub const REQ_WORDS_STDIO: usize = 20;
/// Words in a request block with [`personality::PREOPENS`].
pub const REQ_WORDS_FULL: usize = 23;
/// A stdio word that leaves the child's descriptor on the terminal.
pub const STDIO_TERMINAL: u64 = u64::MAX;
/// `EBADF`: a stdio word naming no open descriptor of the caller.
pub const EBADF: i64 = 9;

/// Whether a Linux-personality child finds its blocks on its start stack:
/// not on WebAssembly, whose `std` personality is WASI (WA4a), where the
/// child asks for them (`args_get`), so they are kept as a native child's.
const LINUX_START_STACK: bool = !cfg!(target_arch = "wasm32");

/// The `personality` word.
pub mod personality {
    /// A native LazyOS program (arguments through syscall 9).
    pub const NATIVE: u64 = 0;
    /// A Linux-ABI (static musl) program (arguments on the start stack).
    pub const LINUX: u64 = 1;
    /// Flag: the block carries the child's standard streams (words 17-19).
    pub const STDIO: u64 = 1 << 8;
    /// Flag: the block carries a WASI child's preopens (words 20-22).
    pub const PREOPENS: u64 = 1 << 9;
    /// Every flag.
    pub const FLAGS: u64 = STDIO | PREOPENS;
}

/// The `cred` word.
pub mod cred_mode {
    /// The child inherits the caller's credentials.
    pub const INHERIT: u64 = 0;
    /// The child is stamped with the request's credential block.
    pub const AS: u64 = 1;
    /// The child is stamped with the credential block and the label string.
    pub const AS_LABELLED: u64 = 2;
}

/// The credential half of a request.
enum CredReq {
    Inherit,
    As(Cred),
    AsLabelled(Cred, String),
}

/// A validated request, copied into the kernel.
struct Request {
    path: String,
    linux: bool,
    argv: Vec<u8>,
    envp: Vec<u8>,
    cred: CredReq,
    /// The caller's descriptors for the child's 0, 1 and 2 (`None`: the
    /// terminal), when the request asked for them.
    stdio: Option<[Option<usize>; 3]>,
    /// The WASI child's preopen block, validated (`super::preopens`).
    preopens: Option<Vec<u8>>,
}

/// syscall 31: see the module docs.
pub(super) fn sys_spawnv(req_ptr: u64) -> u64 {
    match spawnv(req_ptr) {
        Ok(slot) => slot as u64,
        Err(code) => code,
    }
}

/// The body of [`sys_spawnv`]; the error is the syscall return value.
fn spawnv(req_ptr: u64) -> Result<usize, u64> {
    // A task in a child label (`app:<id>/<name>`, issue #832) never starts a
    // program, by any personality or credential mode.
    // A confined label (`ipc::confine`) starts no process, whatever the
    // personality or credential mode it asks for.
    if !crate::ipc::children::may_start(task::current(), "spawnv")
        || !crate::ipc::confine::may_spawn()
    {
        return Err(syscall_error(super::creds::EPERM));
    }
    let words = read_words(req_ptr)?;
    let mut request = read_request(&words)?;
    let stamp = approve(core::mem::replace(&mut request.cred, CredReq::Inherit))?;
    let elf = load(&request.path, request.linux)?;
    start(&request, &elf, stamp)
}

/// Copy the request block out of user memory: [`REQ_WORDS`] words, or
/// [`REQ_WORDS_STDIO`] when the personality word asks for stdio, or
/// [`REQ_WORDS_FULL`] for preopens where they are allowed.
fn read_words(req_ptr: u64) -> Result<Words, u64> {
    if req_ptr == 0 {
        return Err(syscall_error(EFAULT));
    }
    let mut words = [STDIO_TERMINAL; REQ_WORDS_FULL];
    read_into(req_ptr, &mut words[..REQ_WORDS])?;
    if words[8] & personality::PREOPENS != 0 {
        // Refused before the longer copy: where preopens are not allowed
        // the six words past the 17 are never read, so a short block at the
        // end of a page is `-EINVAL`, not `-EFAULT`.
        if !preopens_allowed(words[8]) {
            return Err(syscall_error(EINVAL));
        }
        read_into(req_ptr, &mut words)?;
    } else if words[8] & personality::STDIO != 0 {
        read_into(req_ptr, &mut words[..REQ_WORDS_STDIO])?;
    }
    Ok(words)
}

/// A request block as read: unread words are [`STDIO_TERMINAL`].
type Words = [u64; REQ_WORDS_FULL];

/// Fill `words` from the user block at `ptr`.
fn read_into(ptr: u64, words: &mut [u64]) -> Result<(), u64> {
    for (index, word) in words.iter_mut().enumerate() {
        *word = user_ptr::try_read_at::<u64>(ptr, index).map_err(|_| syscall_error(EFAULT))?;
    }
    Ok(())
}

/// The stdio words of a request: each a caller descriptor that is open, or
/// [`STDIO_TERMINAL`]. `-EBADF` otherwise.
fn read_stdio(words: &Words) -> Result<Option<[Option<usize>; 3]>, u64> {
    if words[8] & personality::STDIO == 0 {
        return Ok(None);
    }
    let mut map = [None; 3];
    for (slot, word) in map.iter_mut().zip(&words[REQ_WORDS..REQ_WORDS_STDIO]) {
        if *word == STDIO_TERMINAL {
            continue;
        }
        let fd = usize::try_from(*word).unwrap_or(usize::MAX);
        // Out of range reads as closed: `fd_kind` looks the slot up.
        if task::fd_kind(fd) == task::FdKind::Closed {
            return Err(syscall_error(EBADF));
        }
        *slot = Some(fd);
    }
    Ok(Some(map))
}

/// Validate the request words: every length and selector first (no copy, no
/// allocation), then the strings themselves.
fn read_request(words: &Words) -> Result<Request, u64> {
    let [path_ptr, path_len, argv_ptr, argv_len, argc, envp_ptr, envp_len, envc, personality, cred, ..] =
        *words;
    let fail = |code| Err(syscall_error(code));
    let linux = match personality & !personality::FLAGS {
        personality::NATIVE => false,
        personality::LINUX => true,
        _ => return fail(EINVAL),
    };
    if cred > cred_mode::AS_LABELLED {
        return fail(EINVAL);
    }
    if path_len == 0 {
        return fail(ENOENT);
    }
    if path_len > PATH_MAX as u64 {
        return fail(ENAMETOOLONG);
    }
    if argc > ARGC_MAX
        || envc > ENVC_MAX
        || argv_len > ARGV_MAX as u64
        || envp_len > ENVP_MAX as u64
    {
        return fail(E2BIG);
    }
    if argc == 0 || argv_len == 0 || (envc == 0) != (envp_len == 0) {
        return fail(EINVAL);
    }
    let path = copy_in(path_ptr, path_len)?;
    let argv = copy_in(argv_ptr, argv_len)?;
    let envp = if envc == 0 {
        Vec::new()
    } else {
        copy_in(envp_ptr, envp_len)?
    };
    // A native program reads its blocks as `&str`; Linux takes any bytes.
    let text_ok = |block: &[u8]| linux || core::str::from_utf8(block).is_ok();
    if !block_matches(&argv, argc)
        || !block_matches(&envp, envc)
        || !env_entries_ok(&envp)
        || !text_ok(&argv)
        || !text_ok(&envp)
    {
        return fail(EINVAL);
    }
    let Ok(path) = String::from_utf8(path) else {
        return fail(EINVAL);
    };
    if path.contains('\0') {
        return fail(EINVAL);
    }
    let cred = read_cred_req(cred, words)?;
    let stdio = read_stdio(words)?;
    let preopens = read_preopens(words, linux)?;
    Ok(Request {
        path,
        linux,
        argv,
        envp,
        cred,
        stdio,
        preopens,
    })
}

/// Whether a request with `personality` may carry preopens: only a Linux
/// child on WebAssembly, whose `std` personality is WASI.
fn preopens_allowed(personality: u64) -> bool {
    cfg!(target_arch = "wasm32") && personality & !personality::FLAGS == personality::LINUX
}

/// The preopen words of a request: a block of absolute paths in normal
/// form, for a WASI child only (a Linux child on WebAssembly).
fn read_preopens(words: &Words, linux: bool) -> Result<Option<Vec<u8>>, u64> {
    if words[8] & personality::PREOPENS == 0 {
        return Ok(None);
    }
    let [ptr, len, count] = [words[20], words[21], words[22]];
    if !linux || !preopens_allowed(words[8]) {
        return Err(syscall_error(EINVAL));
    }
    if count > super::preopens::COUNT_MAX || len > super::preopens::BLOCK_MAX {
        return Err(syscall_error(E2BIG));
    }
    let block = copy_in(ptr, len)?;
    if !super::preopens::valid(&block, count) {
        return Err(syscall_error(EINVAL));
    }
    Ok(Some(block))
}

/// Copy `len` (already bounded) bytes of user memory.
fn copy_in(ptr: u64, len: u64) -> Result<Vec<u8>, u64> {
    user_ptr::try_read_vec(ptr, len as usize).map_err(|_| syscall_error(EFAULT))
}

/// Whether `block` is exactly `count` NUL-terminated strings.
fn block_matches(block: &[u8], count: u64) -> bool {
    let nuls = block.iter().filter(|byte| **byte == 0).count() as u64;
    nuls == count && block.last().is_none_or(|last| *last == 0)
}

/// Whether every `envp` entry is `KEY=VALUE` with a non-empty key.
fn env_entries_ok(envp: &[u8]) -> bool {
    entries(envp).all(|entry| {
        entry
            .iter()
            .position(|byte| *byte == b'=')
            .is_some_and(|eq| eq > 0)
    })
}

/// The strings of a NUL-terminated block, without their NULs.
fn entries(block: &[u8]) -> impl Iterator<Item = &[u8]> {
    block
        .split_inclusive(|byte| *byte == 0)
        .map(|entry| &entry[..entry.len() - 1])
}

/// Read the credential half of the request.
fn read_cred_req(mode: u64, words: &Words) -> Result<CredReq, u64> {
    let cred = Cred::from_words([words[10], words[11], words[12], words[13], words[14]]);
    match mode {
        cred_mode::INHERIT => Ok(CredReq::Inherit),
        cred_mode::AS => Ok(CredReq::As(cred)),
        _ => {
            let (label_ptr, label_len) = (words[15], words[16]);
            if label_len == 0 || label_len > crate::ipc::labels::MAX_LABEL_BYTES as u64 {
                return Err(syscall_error(EINVAL));
            }
            let label = String::from_utf8(copy_in(label_ptr, label_len)?)
                .map_err(|_| syscall_error(EINVAL))?;
            Ok(CredReq::AsLabelled(cred, label))
        }
    }
}

/// The stamp an approved credential request applies to the child: the
/// credential and its label rule (`None` for `Keep`: the label the child
/// inherited, read once it exists).
type Stamp = Option<(Cred, Option<LabelStamp>)>;

/// Run the credential gate's checks for the request, before a task exists.
fn approve(cred: CredReq) -> Result<Stamp, u64> {
    match cred {
        CredReq::Inherit => Ok(None),
        CredReq::As(cred) => {
            credentials::check(task::current(), cred).map_err(transition_error)?;
            Ok(Some((cred, None)))
        }
        CredReq::AsLabelled(cred, label) => {
            let (cred, rule) = approve_labelled(cred, &label)?;
            Ok(Some((cred, Some(rule))))
        }
    }
}

/// Open the program after the gate every spawn path shares
/// ([`check_exec`]: `noexec`, then `EXECUTE` on a regular file, root
/// included). A Linux program may then be a BusyBox applet alias, a native one
/// is always a real file. The file is streamed into the child, never read
/// whole into the kernel.
fn load(path: &str, linux: bool) -> Result<VfsFile, u64> {
    // `check_exec` answers a negative errno; as `u64` it is the syscall value.
    check_exec(path, linux).map_err(|errno| errno as u64)?;
    let native = || VfsFile::native(fs::vfs::Id::current(), path).ok();
    let elf = if linux {
        super::linux::open_executable(path).or_else(native)
    } else {
        native()
    };
    elf.ok_or(syscall_error(ENOENT))
}

/// Stamp the new, not-yet-run child in `slot` with its approved identity.
///
/// `approve` ran the same checks before the spawn, so this should not fail.
/// If it ever does, the child must not run with the identity it inherited from
/// the caller: it is ended and its slot freed before it runs (fail closed,
/// issue #446), and the gate's error is the spawn's.
pub fn stamp_child(slot: usize, cred: Cred, rule: Option<LabelStamp>) -> Result<(), u64> {
    let label = rule.unwrap_or(LabelStamp::Keep {
        current: credentials::of(slot).label_id,
    });
    credentials::transition_with(task::current(), slot, cred, label)
        .map(|_| ())
        .map_err(|error| {
            task::abort_unstarted_child(slot);
            transition_error(error)
        })
}

/// Create the child, stamp it and record its blocks. Interrupts are off in
/// the syscall gate, so the child cannot run before the stamp and the blocks
/// are in place.
fn start(request: &Request, elf: &VfsFile, stamp: Stamp) -> Result<usize, u64> {
    let name = intern_service_name(&request.path);
    let started = if request.linux {
        let argv: Vec<&[u8]> = entries(&request.argv).collect();
        let envp: Vec<&[u8]> = entries(&request.envp).collect();
        match &request.preopens {
            // Kept before the child can run, as its argument blocks are.
            Some(block) => task::spawn_linux_child_preopens(name, elf, &argv, &envp, block.clone()),
            None => task::spawn_linux_child_env(name, elf, &argv, &envp),
        }
    } else {
        task::spawn_child(name, elf)
    };
    let slot = started.map_err(|_| syscall_error(ENOMEM))?;
    // Who the child is by program (`/proc/self/exe`, and the few operations
    // gated on it: a raw claim on a disk, `block::provider::rawsys`). A Linux
    // child records the file that was loaded, as `execve` does, never the
    // name asked for: an applet alias runs BusyBox and must not pass for the
    // program it is named after.
    let program = if request.linux {
        super::linux::exe_path(&request.path)
    } else {
        request.path.clone()
    };
    task::linuxstate::record_program(slot, &program);
    if let Some((cred, rule)) = stamp {
        stamp_child(slot, cred, rule)?;
    }
    if let Some(map) = &request.stdio {
        // Validated in `read_stdio` and nothing ran since (interrupts are off
        // in the gate), so the descriptors are still open.
        let _ = task::give_stdio(slot, map);
    }
    if request.linux && LINUX_START_STACK {
        // The start stack holds them; nothing for syscall 9 to keep.
        argstore::forget(slot);
    } else {
        argstore::set(slot, request.argv.clone(), request.envp.clone());
    }
    Ok(slot)
}
