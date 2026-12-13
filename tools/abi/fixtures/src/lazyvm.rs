//! `lazyvm` — run the command list of `tools/lazyvm/run.py` and report each
//! command's stdout, stderr and exit status over the serial log, byte exact.
//!
//! The image (`LAZYOS_LAZYVM=1`, `LAZYOS_LAZYVM_COMMANDS`) holds LazyVM's stage
//! under `fhs::LAZYVM` and the list at `fhs::LAZYVM_COMMANDS`: one command per
//! line, `<timeout seconds> <argv[0] hex> <argv[1] hex> ...` (hex, so no
//! argument needs quoting). A timeout written `<seconds>&` starts the command
//! in the background, as a shell's `&` does: the next line starts at once, and
//! `DONE` waits for it (a service and its client, two processes at once; the
//! lines of each are told apart by their number). Each command runs in order with stdin closed, its
//! stdout and stderr on separate pipes, in a process group of its own; the
//! group is killed when the program outlives its timeout, and when its pipes
//! stay open [`GRACE`] after it exited (a grandchild holding them). Output is
//! sent while it is read, at most [`CAP`] bytes a stream. The lines, parsed by
//! `tools/lazyvm/judge.py`:
//!
//! - `LAZYVM:INIT:<count>` once the list is read;
//! - `LAZYVM:CMD:<n>:<line hex>`, the list's line, so the host can tell an
//!   image built for another list;
//! - `LAZYVM:DATA:<n>:<out|err>:<seq>:<hex>`, the output in chunks;
//! - `LAZYVM:SPAWN:<n>:<reason>` when the program cannot start (exit 127);
//! - `LAZYVM:END:<n>:<exit>:<stdout bytes>:<stderr bytes>:<timed out 0|1>:<truncated 0|1>:<incomplete 0|1>`,
//!   where a signal is reported as 128 + its number, a timeout as 124 and an
//!   exit status that never came (a failed `wait`, or none [`GRACE`] after the
//!   kill) as 125; truncated is 1 when a stream passed [`CAP`], incomplete is 1
//!   when a pipe was still open when the fixture stopped waiting (output may be
//!   missing);
//! - `LAZYVM:DONE` after the last, or `LAZYVM:FAIL:<reason>`.
//!
//! This fixture is the boot program, so nothing else starts the services; it
//! starts `messengerd`, `clipboardd` and `mimed` first, as `init` does, so a
//! program's topics reach the broker and `lazy.os` reaches the clipboard and
//! the file-type registry. An image without one runs the commands without it.

use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use lazyos_sys::spawn::{spawnv_stdio, Personality, SpawnCred};

/// Output bytes per `DATA` line (twice as many hex digits).
const CHUNK: usize = 256;
/// The most output of one stream the host is sent; the rest is read and dropped.
const CAP: usize = 8 << 20;
/// Reads the readers may queue before they wait for the main thread: what a slow serial
/// port holds back stays bounded, and the deadline is checked between any two of them.
const QUEUE: usize = 16;
/// How long the pipes may stay open after the exit, and how long the output may pause
/// after a kill before the rest is given up.
const GRACE: Duration = Duration::from_secs(5);
/// The longest the output may keep coming after a kill (a writer outside the group).
const DRAIN: Duration = Duration::from_secs(60);
const SIGKILL: i32 = 9;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// What the reader and waiter threads tell the main one.
enum Event {
    Data(usize, Vec<u8>),
    /// The stream passed [`CAP`]; the reader drops the rest.
    Truncated(usize),
    Eof(usize),
    Exit(Option<ExitStatus>),
}

/// One output stream's progress.
#[derive(Default)]
struct Stream {
    sent: usize,
    seq: usize,
    truncated: bool,
    closed: bool,
}

fn main() {
    let list = match std::fs::read_to_string(fhs::LAZYVM_COMMANDS) {
        Ok(list) => list,
        Err(error) => {
            println!("LAZYVM:FAIL:cannot read {}: {error}", fhs::LAZYVM_COMMANDS);
            std::process::exit(1);
        }
    };
    let lines: Vec<&str> = list.lines().filter(|line| !line.is_empty()).collect();
    start_services();
    println!("LAZYVM:INIT:{}", lines.len());
    let mut background = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let n = index + 1;
        println!("LAZYVM:CMD:{n}:{}", hex(line.as_bytes()));
        match parse(line) {
            Ok((timeout, argv, true)) => {
                background.push(thread::spawn(move || run(n, timeout, &argv)));
            }
            Ok((timeout, argv, false)) => run(n, timeout, &argv),
            Err(reason) => {
                println!("LAZYVM:FAIL:command {n}: {reason}");
                std::process::exit(1);
            }
        }
    }
    // Each `run` ends by its own timeout, so the joins end too.
    for command in background {
        let _ = command.join();
    }
    println!("LAZYVM:DONE");
}

/// The services a boot without `init` still gives LazyVM's programs, which
/// need no session: the topics broker, the clipboard and the file-type
/// registry (`lazy.msg` and `lazy.os` on LazyOS).
const SERVICES: [&str; 3] = [fhs::bin::MESSENGERD, fhs::bin::CLIPBOARDD, fhs::bin::MIMED];

/// Starts [`SERVICES`], which run for the rest of the boot: native programs,
/// so through LazyOS's own spawn, as `init` starts them (a Linux `execve`
/// leaves them without their heap). Their streams go to `/dev/null`: a line of
/// their own in the middle of a marker on the console would corrupt it. Each
/// registers its name within milliseconds, long before a VM has started.
fn start_services() {
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null");
    let Ok(null) = null else {
        println!("lazyvm: no /dev/null: no services started");
        return;
    };
    let stdio = [Some(null.as_raw_fd()); 3];
    for path in SERVICES {
        let cred = SpawnCred::Inherit;
        if let Err(code) = spawnv_stdio(path, &[path], &[], Personality::Native, cred, Some(stdio))
        {
            println!("lazyvm: no {path} ({code})");
        }
    }
}

/// A list line: the timeout, the decoded arguments, and whether it runs in the background.
fn parse(line: &str) -> Result<(Duration, Vec<Vec<u8>>, bool), String> {
    let mut words = line.split(' ');
    let first = words.next().ok_or("no timeout")?;
    let (first, background) = match first.strip_suffix('&') {
        Some(seconds) => (seconds, true),
        None => (first, false),
    };
    let seconds: u64 = first.parse().map_err(|_| "no timeout")?;
    let argv = words.map(unhex).collect::<Result<Vec<_>, _>>()?;
    if argv.is_empty() {
        return Err("no program".into());
    }
    Ok((Duration::from_secs(seconds), argv, background))
}

/// Run one command and print its markers.
fn run(n: usize, timeout: Duration, argv: &[Vec<u8>]) {
    use std::os::unix::ffi::OsStrExt;
    let arg = |bytes: &Vec<u8>| std::ffi::OsStr::from_bytes(bytes).to_os_string();
    let spawned = Command::new(arg(&argv[0]))
        .args(argv[1..].iter().map(arg))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            println!("LAZYVM:SPAWN:{n}:{error}");
            println!("LAZYVM:END:{n}:127:0:0:0:0:0");
            return;
        }
    };
    let pid = child.id() as i32;
    let (events, received) = mpsc::sync_channel(QUEUE);
    reader(
        child.stdout.take().map(|s| Box::new(s) as _),
        0,
        events.clone(),
    );
    reader(
        child.stderr.take().map(|s| Box::new(s) as _),
        1,
        events.clone(),
    );
    thread::spawn(move || {
        let _ = events.send(Event::Exit(child.wait().ok()));
    });
    let mut streams = [Stream::default(), Stream::default()];
    let (status, timed_out, incomplete) = follow(n, pid, timeout, &received, &mut streams);
    let code = match status {
        _ if timed_out => 124,
        Some(Some(status)) => exit_code(status),
        _ => 125,
    };
    let truncated = streams.iter().any(|stream| stream.truncated);
    println!(
        "LAZYVM:END:{n}:{code}:{}:{}:{}:{}:{}",
        streams[0].sent,
        streams[1].sent,
        u8::from(timed_out),
        u8::from(truncated),
        u8::from(incomplete)
    );
}

/// Send the output as it comes until the program exited and both pipes closed;
/// `(exit, timed out, incomplete)`. The group is killed at `timeout`, or [`GRACE`] after
/// the exit while a pipe is still open (a grandchild holding it). Killing loses nothing:
/// what is queued is still sent, and the wait ends only once nothing arrived for
/// [`GRACE`] after the kill, or [`DRAIN`] after it at the latest. Incomplete is true when
/// a pipe was still open then, so output may be missing.
fn follow(
    n: usize,
    pid: i32,
    timeout: Duration,
    received: &mpsc::Receiver<Event>,
    streams: &mut [Stream; 2],
) -> (Option<Option<ExitStatus>>, bool, bool) {
    let mut kill_at = Instant::now() + timeout;
    let (mut status, mut timed_out, mut killed_at) = (None, false, None);
    while status.is_none() || streams.iter().any(|stream| !stream.closed) {
        // Checked on every turn: a stream that never pauses must not hold the kill off.
        let now = Instant::now();
        if killed_at.is_none() && now >= kill_at {
            timed_out = status.is_none();
            kill_group(pid);
            killed_at = Some(now);
        }
        let wait = match killed_at {
            Some(at) if now >= at + DRAIN => break,
            Some(at) => GRACE.min(at + DRAIN - now),
            None => kill_at - now,
        };
        match received.recv_timeout(wait) {
            Ok(Event::Data(which, bytes)) => send(n, which, &mut streams[which], &bytes),
            Ok(Event::Truncated(which)) => streams[which].truncated = true,
            Ok(Event::Eof(which)) => streams[which].closed = true,
            Ok(Event::Exit(exit)) => {
                status = Some(exit);
                kill_at = kill_at.min(Instant::now() + GRACE);
            }
            // Nothing for `GRACE` after the kill: the queue is empty and nobody writes.
            Err(RecvTimeoutError::Timeout) if killed_at.is_some() => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let incomplete = streams.iter().any(|stream| !stream.closed);
    (status, timed_out, incomplete)
}

/// Kill the program's process group (it leads it), or the program alone if that fails.
fn kill_group(pid: i32) {
    // SAFETY: `kill` takes no pointers; a stale id at worst fails with ESRCH.
    unsafe {
        if kill(-pid, SIGKILL) != 0 {
            kill(pid, SIGKILL);
        }
    }
}

/// A thread sending what `pipe` reads as `Data`, at most [`CAP`] bytes, then one
/// `Truncated` if there was more (read on and dropped, so the program never blocks on a
/// full pipe), then `Eof`. A send fails once the main thread stopped listening.
fn reader(pipe: Option<Box<dyn Read + Send>>, which: usize, events: SyncSender<Event>) {
    thread::spawn(move || {
        let mut buffer = vec![0; CHUNK * 16];
        let (mut sent, mut truncated) = (0, false);
        if let Some(mut pipe) = pipe {
            while let Ok(read @ 1..) = pipe.read(&mut buffer) {
                if truncated {
                    continue;
                }
                let take = read.min(CAP - sent);
                if take > 0 {
                    let data = Event::Data(which, buffer[..take].to_vec());
                    if events.send(data).is_err() {
                        return;
                    }
                    sent += take;
                }
                if take < read {
                    truncated = true;
                    if events.send(Event::Truncated(which)).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = events.send(Event::Eof(which));
    });
}

/// Print `bytes` as `DATA` lines of `stream` (the reader keeps it within [`CAP`]).
fn send(n: usize, which: usize, stream: &mut Stream, bytes: &[u8]) {
    let name = ["out", "err"][which];
    for chunk in bytes.chunks(CHUNK) {
        println!("LAZYVM:DATA:{n}:{name}:{}:{}", stream.seq, hex(chunk));
        stream.seq += 1;
        stream.sent += chunk.len();
    }
}

/// The shell's convention: the exit code, or 128 + the signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(125)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err(format!("odd hex {text:?}"));
    }
    let digit = |pair: &[u8]| {
        let pair = std::str::from_utf8(pair).ok()?;
        u8::from_str_radix(pair, 16).ok()
    };
    text.as_bytes()
        .chunks(2)
        .map(|pair| digit(pair).ok_or_else(|| format!("bad hex {text:?}")))
        .collect()
}
