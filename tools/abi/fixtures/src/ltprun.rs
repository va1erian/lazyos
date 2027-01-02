//! `ltprun`: runs the Linux Test Project's tests, one process each, for
//! `tools/ltp/run.py`. Tests crash, hang and leave children behind; it must
//! outlive every one of them.
//!
//! It is the image's `abi-init`, so it owns the boot. `tests.list` under the
//! LTP root holds one `ID<TAB>PROGRAM ARG...` per line; `run.cfg` says which
//! lines to run and for how long (the host rewrites that file in the disk
//! image between boots, so one image serves every shard). Per test it prints
//!
//! ```text
//! LTP:BEGIN:<line>:<id>
//! LTP:LOG:<line>:<text>       a few lines of output, when it did not exit 0
//! LTP:END:<line>:<id>:rc=<n>:sig=<n>:timeout=<0|1>:ms=<n>
//! ```
//!
//! and `LTP:DONE` at the end. It judges nothing: what an exit code means is
//! each suite's own convention, known to `tools/ltp/judge.py`.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// The LTP tree on the image (LTP calls it `LTPROOT`).
const ROOT: &str = fhs::share::LTP;
/// Where tests run and leave their files; emptied after each one.
const WORK: &str = "/tmp/ltp";
/// The running test's output, outside [`WORK`] so a test cannot see it there.
const OUTPUT: &str = "/tmp/ltp.out";
const SIGKILL: i32 = 9;
const WNOHANG: i32 = 1;
const IPC_RMID: i32 = 0;
/// How long a killed test may take to be reaped before the guest is given up.
const REAP: Duration = Duration::from_secs(10);
/// The most output lines repeated on the serial port, and their length.
const LOG_LINES: usize = 4;
const LOG_CHARS: usize = 180;
/// Output read back per test: a test that floods its log must not cost the
/// runner its memory.
const LOG_BYTES: u64 = 256 * 1024;

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn msgctl(id: i32, command: i32, argument: *mut u8) -> i32;
    fn semctl(id: i32, semaphore: i32, command: i32, ...) -> i32;
    fn shmctl(id: i32, command: i32, argument: *mut u8) -> i32;
}

/// What `run.cfg` asks for.
struct Config {
    /// Inclusive 1-based line ranges of `tests.list`.
    pick: Vec<(usize, usize)>,
    limit: Duration,
}

/// Parse `key=value` lines; anything else (the magic line, padding) is skipped.
fn parse_config(text: &str) -> Option<Config> {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
    };
    let pick = value("pick")?
        .split(',')
        .map(|range| {
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            Some((first.parse().ok()?, last.parse().ok()?))
        })
        .collect::<Option<Vec<_>>>()?;
    let limit = Duration::from_secs(value("limit")?.parse().ok()?);
    Some(Config { pick, limit })
}

/// One serial line, in a single write so kernel lines cannot split it.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(format!("{line}\n").as_bytes());
    let _ = out.flush();
}

/// Start `program`, looked up in LTP's `testcases/bin` unless it has a slash.
fn start(program: &str, args: &[&str], limit: Duration) -> std::io::Result<Child> {
    let bin = format!("{ROOT}/testcases/bin");
    let path = match program.contains('/') {
        true => format!("{ROOT}/{program}"),
        false => format!("{bin}/{program}"),
    };
    let _ = fs::remove_file(OUTPUT);
    let output = File::create(OUTPUT)?;
    let errors = output.try_clone()?;
    Command::new(path)
        .args(args)
        .env_clear()
        .env("LTPROOT", ROOT)
        .env("PATH", format!("{bin}:{}:/bin", fhs::SYSTEM_BIN))
        .env("TMPDIR", WORK)
        .env("HOME", "/tmp")
        .env("USER", "root")
        .env("KCONFIG_PATH", format!("{ROOT}/kconfig"))
        .env("LTP_COLORIZE_OUTPUT", "0")
        // LTP kills a test after 30 s of its own; scale that to our limit.
        .env("LTP_TIMEOUT_MUL", (limit.as_secs() / 30).max(1).to_string())
        .current_dir(WORK)
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(errors)
        // Its own group, as a shell would give it: some tests signal theirs.
        .process_group(0)
        .spawn()
}

/// Kill every process but this one: what a test started may have left its
/// process group, and as the image's first program the runner has no neighbours.
/// `false` when nothing was left to kill.
fn kill_everything() -> bool {
    // SAFETY: `kill` takes no pointers; -1 spares the caller.
    unsafe { kill(-1, SIGKILL) == 0 }
}

/// Poll until the child ends or `limit` passes.
fn wait_until(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if started.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Kill and reap what the test left behind, until nothing is left or [`REAP`]
/// passes, and say whether nothing is. Killing cannot wait for a child to show up here: LazyOS hands an
/// orphan to the kernel, not to this process.
fn clear_strays() -> bool {
    let started = Instant::now();
    while started.elapsed() < REAP {
        let killed = kill_everything();
        // SAFETY: a null status pointer is allowed; WNOHANG never blocks.
        while unsafe { waitpid(-1, std::ptr::null_mut(), WNOHANG) } > 0 {}
        if !killed {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// Remove the System V objects a killed test left. They outlive it, and a test
/// that took its user's whole share would leave none for the ones after it.
fn clear_objects() {
    let ids = |kind: &str| -> Vec<i32> {
        let list = fs::read_to_string(format!("/proc/sysvipc/{kind}")).unwrap_or_default();
        list.lines()
            .filter_map(|line| line.split_whitespace().nth(1)?.parse().ok())
            .collect()
    };
    for id in ids("msg") {
        // SAFETY: removing an object reads no argument.
        unsafe { msgctl(id, IPC_RMID, std::ptr::null_mut()) };
    }
    for id in ids("sem") {
        // SAFETY: as above.
        unsafe { semctl(id, 0, IPC_RMID) };
    }
    for id in ids("shm") {
        // SAFETY: as above.
        unsafe { shmctl(id, IPC_RMID, std::ptr::null_mut()) };
    }
}

/// Give the next test an empty, world-writable directory (LTP tests drop to
/// `nobody` and still create files there).
fn fresh_work_dir() {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::remove_dir_all(WORK);
    let _ = fs::create_dir_all(WORK);
    let _ = fs::set_permissions(WORK, fs::Permissions::from_mode(0o1777));
}

/// Whether an output line says what went wrong (LTP's closing counts do not).
fn names_problem(line: &str) -> bool {
    const WORDS: [&str; 9] = [
        "TFAIL",
        "TBROK",
        "TWARN",
        "TCONF",
        "FAIL",
        "UNRESOLVED",
        "UNSUPPORTED",
        "rror",
        "nexpected",
    ];
    WORDS.iter().any(|word| line.contains(word))
}

/// The lines of the test's output worth repeating: the ones that name a
/// problem, else its last ones.
fn log_lines() -> Vec<String> {
    let Ok(file) = File::open(OUTPUT) else {
        return Vec::new();
    };
    let lines: Vec<String> = BufReader::new(file.take(LOG_BYTES))
        .split(b'\n')
        .map_while(Result::ok)
        .map(|line| {
            String::from_utf8_lossy(&line)
                .chars()
                .map(|c| if c.is_ascii_graphic() { c } else { ' ' })
                .take(LOG_CHARS)
                .collect::<String>()
        })
        .filter(|line| !line.trim().is_empty())
        .collect();
    let named: Vec<String> = lines
        .iter()
        .filter(|line| names_problem(line))
        .take(LOG_LINES)
        .cloned()
        .collect();
    if !named.is_empty() {
        return named;
    }
    lines[lines.len().saturating_sub(LOG_LINES)..].to_vec()
}

/// Run line `number` of the list. `false` when the guest cannot go on.
fn run_one(number: usize, entry: &str, limit: Duration) -> bool {
    let Some((id, command)) = entry.split_once('\t') else {
        say(&format!("LTP:ERROR:line {number} is malformed"));
        return false;
    };
    let words: Vec<&str> = command.split_whitespace().collect();
    let Some((program, args)) = words.split_first() else {
        say(&format!("LTP:ERROR:line {number} names no program"));
        return false;
    };
    fresh_work_dir();
    say(&format!("LTP:BEGIN:{number}:{id}"));
    let started = Instant::now();
    let mut child = match start(program, args, limit) {
        Ok(child) => child,
        Err(error) => {
            say(&format!("LTP:LOG:{number}:cannot start: {error}"));
            say(&format!(
                "LTP:END:{number}:{id}:rc=127:sig=0:timeout=0:ms=0"
            ));
            return true;
        }
    };
    let mut status = wait_until(&mut child, limit);
    let timeout = status.is_none();
    if timeout {
        kill_everything();
        status = wait_until(&mut child, REAP);
    }
    let ms = started.elapsed().as_millis();
    // Also after a normal end: a child the test forgot would run into the next.
    let clean = clear_strays();
    clear_objects();
    let (Some(status), true) = (status, clean) else {
        say(&format!("LTP:STUCK:{number}:{id}"));
        return false;
    };
    if !status.success() {
        for line in log_lines() {
            say(&format!("LTP:LOG:{number}:{line}"));
        }
    }
    say(&format!(
        "LTP:END:{number}:{id}:rc={}:sig={}:timeout={}:ms={ms}",
        status.code().unwrap_or(-1),
        status.signal().unwrap_or(0),
        u8::from(timeout),
    ));
    true
}

fn main() {
    let read = |name: &str| fs::read_to_string(Path::new(ROOT).join(name));
    let (config, list) = match (read("run.cfg"), read("tests.list")) {
        (Ok(config), Ok(list)) => (config, list),
        (config, list) => {
            say(&format!("LTP:ERROR:{:?} {:?}", config.err(), list.err()));
            return;
        }
    };
    let Some(config) = parse_config(&config) else {
        say("LTP:ERROR:run.cfg does not parse");
        return;
    };
    let tests: Vec<&str> = list.lines().collect();
    say("LTP:READY");
    for (first, last) in config.pick {
        for number in first.max(1)..=last.min(tests.len()) {
            if !run_one(number, tests[number - 1], config.limit) {
                return;
            }
        }
    }
    say("LTP:DONE");
}
