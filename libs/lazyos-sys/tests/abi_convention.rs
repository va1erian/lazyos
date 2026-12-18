//! The native calling convention of each CPU, the `cpu` lines of
//! `abi/syscalls.abi`, against the two places that implement it: the
//! kernel's entry stub with the word table that reads its frame
//! (`kernel/src/arch/<cpu>/trap/`) and the gate in `src/raw/<cpu>.rs`. A program
//! built against one side and a kernel built from the other must agree, so a
//! register moved on either side fails here. Like the numbers, a CPU's lines
//! only grow: `LAZYOS_ABI_BASE` (a base branch's table, as `abi_freeze.rs`
//! reads it) must keep every one of its lines.

use std::collections::BTreeMap;
use std::path::PathBuf;

fn read(path: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(path))
        .unwrap_or_else(|e| panic!("reading {path}: {e}"))
        .replace("\r\n", "\n")
}

/// `(cpu, fact) -> words` of every `cpu <arch> <fact> <words...>` line.
fn conventions(text: &str) -> BTreeMap<(String, String), Vec<String>> {
    let mut found = BTreeMap::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap().trim();
        let Some(rest) = line.strip_prefix("cpu ") else {
            continue;
        };
        let words: Vec<String> = rest.split_whitespace().map(String::from).collect();
        assert!(words.len() >= 3, "bad cpu line `{line}`");
        let key = (words[0].clone(), words[1].clone());
        assert!(
            matches!(
                key.1.as_str(),
                "trap" | "number" | "args" | "result" | "clobbers"
            ),
            "unknown fact in `{line}`"
        );
        let value = words[2..].to_vec();
        assert!(
            found.insert(key, value).is_none(),
            "duplicate cpu line `{line}`"
        );
    }
    found
}

fn frozen() -> BTreeMap<(String, String), Vec<String>> {
    conventions(&read("abi/syscalls.abi"))
}

fn fact(table: &BTreeMap<(String, String), Vec<String>>, cpu: &str, name: &str) -> Vec<String> {
    table
        .get(&(cpu.to_string(), name.to_string()))
        .unwrap_or_else(|| panic!("abi/syscalls.abi has no `cpu {cpu} {name}` line"))
        .clone()
}

/// The registers the x86-64 stub pushes, in push order.
fn x86_64_pushes() -> Vec<String> {
    let stub = read("../../kernel/src/arch/x86_64/trap/native.rs");
    let start = stub.find("syscall_isr:").expect("the stub's label");
    let end = start
        + stub[start..]
            .find("call syscall_dispatch")
            .expect("the call");
    stub[start..end]
        .lines()
        .filter_map(|line| line.trim().strip_prefix("push "))
        .map(|reg| reg.trim().to_string())
        .collect()
}

/// The word table the kernel reads the native frame with: word 0 is the
/// number (and the result), words 1 to 6 the arguments.
fn x86_64_word_table() -> Vec<usize> {
    let frame = read("../../kernel/src/arch/x86_64/trap/frame.rs");
    let line = frame
        .lines()
        .find(|line| line.starts_with("const NATIVE_SYSCALL:"))
        .expect("NATIVE_SYSCALL");
    let list = line.split('=').nth(1).expect("a value");
    list.trim()
        .trim_end_matches(';')
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|n| n.trim().parse().expect("a word index"))
        .collect()
}

#[test]
fn the_x86_64_kernel_stub_reads_the_frozen_registers() {
    let table = frozen();
    let pushes = x86_64_pushes();
    // Word `i` of the frame is the `i`-th register from the last push.
    let word = |i: usize| pushes[pushes.len() - 1 - i].clone();
    let words = x86_64_word_table();
    assert_eq!(words.len(), 7, "number plus six arguments");
    assert_eq!(vec![word(words[0])], fact(&table, "x86_64", "number"));
    assert_eq!(vec![word(words[0])], fact(&table, "x86_64", "result"));
    let args: Vec<String> = words[1..].iter().map(|&i| word(i)).collect();
    assert_eq!(args, fact(&table, "x86_64", "args"));
    // The stub saves and restores the arguments; the clobbered registers are
    // the caller-saved ones it does not.
    for reg in fact(&table, "x86_64", "clobbers") {
        assert!(!pushes.contains(&reg), "{reg} is saved by the stub");
    }
    let idt = read("../../kernel/src/arch/x86_64/idt.rs");
    assert!(
        idt.contains("idt[0x80]") && idt.contains("syscall_gate()"),
        "the IDT no longer installs the gate at vector 0x80"
    );
    assert_eq!(fact(&table, "x86_64", "trap"), ["int", "0x80"]);
}

#[test]
fn the_x86_64_gate_in_raw_rs_follows_the_frozen_registers() {
    let table = frozen();
    // Only `syscall5`'s body: the file also holds `linux_uname`, whose own
    // operands would hide a `syscall5` that lost one.
    let file = read("src/raw/x86_64.rs");
    let start = file
        .find("unsafe fn syscall5(")
        .expect("raw/x86_64.rs defines syscall5");
    let body = &file[start..];
    let raw = &body[..body.find("\n}\n").expect("syscall5 ends")];
    let trap = fact(&table, "x86_64", "trap").join(" ");
    assert!(
        raw.contains(&format!("\"{trap}\"")),
        "raw/x86_64.rs does not issue {trap}"
    );
    let number = &fact(&table, "x86_64", "number")[0];
    assert!(
        raw.contains(&format!("inlateout(\"{number}\") nr => code")),
        "raw/x86_64.rs passes the number elsewhere than {number}"
    );
    // `syscall5` passes the first five arguments.
    for (index, reg) in fact(&table, "x86_64", "args").iter().take(5).enumerate() {
        let operand = format!("in(\"{reg}\") a{}", index + 1);
        assert!(raw.contains(&operand), "raw/x86_64.rs has no `{operand}`");
    }
    for reg in fact(&table, "x86_64", "clobbers") {
        let operand = format!("lateout(\"{reg}\") _");
        assert!(
            raw.contains(&operand),
            "raw/x86_64.rs does not clobber {reg}"
        );
    }
}

/// wasm32's convention is pending until stage WA2b: its lines are frozen
/// with the kernel's `syscall` export, once both halves exist. Until then
/// the table has none, and `raw/wasm32.rs` keeps the shape they will
/// freeze (the number and six argument words as 64-bit parameters, the
/// result as an i64 return).
#[test]
fn the_wasm32_gate_is_pending_until_wa2b() {
    let table = frozen();
    assert!(
        !table.keys().any(|(cpu, _)| cpu == "wasm32"),
        "cpu wasm32 lines are frozen: hold raw/wasm32.rs and the kernel's \
         `syscall` export to them here, replacing this pending check (WA2b)"
    );
    let file = read("src/raw/wasm32.rs");
    assert!(
        file.contains("#[link(wasm_import_module = \"lazyos\")]")
            && file.contains("#[link_name = \"syscall\"]"),
        "raw/wasm32.rs does not import lazyos.syscall"
    );
    assert!(
        file.contains(
            "fn lazyos_syscall(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64;"
        ),
        "raw/wasm32.rs declares the import with other parameters"
    );
    assert!(
        file.contains("lazyos_syscall(nr, a1, a2, a3, a4, a5, 0)"),
        "raw/wasm32.rs's syscall5 passes its words out of order"
    );
}

#[test]
fn every_cpu_states_every_fact() {
    let table = frozen();
    let cpus: Vec<&String> = table.keys().map(|(cpu, _)| cpu).collect();
    assert!(cpus.contains(&&"x86_64".to_string()), "no x86_64 lines");
    for cpu in cpus {
        for name in ["trap", "number", "args", "result", "clobbers"] {
            fact(&table, cpu, name);
        }
        assert_eq!(fact(&table, cpu, "args").len(), 6, "{cpu}: six arguments");
    }
}

/// Only against a base (`LAZYOS_ABI_BASE`, as in `abi_freeze.rs`): every
/// `cpu` line of the base is still there, unchanged. A base from before the
/// section has none.
#[test]
fn the_conventions_only_grow_relative_to_the_base() {
    let Ok(path) = std::env::var("LAZYOS_ABI_BASE") else {
        return;
    };
    let base = conventions(
        &std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
            .replace("\r\n", "\n"),
    );
    let head = frozen();
    for (key, words) in &base {
        assert_eq!(
            head.get(key),
            Some(words),
            "cpu {} {}: a frozen calling-convention line changed",
            key.0,
            key.1
        );
    }
}
