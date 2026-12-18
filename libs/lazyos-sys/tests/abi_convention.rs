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

/// The parameters of a wasm32 gate signature `fn <name>(<p0>: u64, ...)`,
/// as `(name, type)` pairs, from the first line of `text` that declares it.
fn wasm32_params(text: &str, decl: &str) -> Vec<(String, String)> {
    let at = text
        .find(decl)
        .unwrap_or_else(|| panic!("no `{decl}` declaration"));
    let open = at + decl.len();
    let close = open + text[open..].find(')').expect("the parameter list ends");
    text[open..close]
        .split(',')
        .filter(|param| !param.trim().is_empty())
        .map(|param| {
            let (name, ty) = param.split_once(':').expect("`name: type`");
            (name.trim().to_string(), ty.trim().to_string())
        })
        .collect()
}

/// `paramN` of the frozen words, as an index.
fn param_index(word: &str) -> usize {
    word.strip_prefix("param")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("`{word}` is not a parameter word"))
}

/// The program's side: `raw/wasm32.rs` imports `lazyos.syscall` with the
/// number and six arguments as 64-bit parameters in the frozen order, the
/// result as the return value, and `syscall5` passes its words there.
#[test]
fn the_wasm32_gate_in_raw_rs_follows_the_frozen_words() {
    let table = frozen();
    assert_eq!(fact(&table, "wasm32", "trap"), ["call", "lazyos.syscall"]);
    assert_eq!(fact(&table, "wasm32", "result"), ["return"]);
    assert_eq!(fact(&table, "wasm32", "clobbers"), ["none"]);
    let file = read("src/raw/wasm32.rs");
    assert!(
        file.contains("#[link(wasm_import_module = \"lazyos\")]")
            && file.contains("#[link_name = \"syscall\"]"),
        "raw/wasm32.rs does not import lazyos.syscall"
    );
    let params = wasm32_params(&file, "fn lazyos_syscall(");
    assert_eq!(params.len(), 7, "the number and six arguments");
    assert!(params.iter().all(|(_, ty)| ty == "u64"), "{params:?}");
    assert!(
        file.contains(") -> i64;"),
        "raw/wasm32.rs's import does not return the result"
    );
    let number = param_index(&fact(&table, "wasm32", "number")[0]);
    assert_eq!(params[number].0, "nr");
    let args = fact(&table, "wasm32", "args");
    assert_eq!(args.len(), 6);
    for (index, word) in args.iter().enumerate() {
        assert_eq!(
            params[param_index(word)].0,
            format!("a{}", index + 1),
            "{word}"
        );
    }
    // `syscall5` hands its five words over in place, the sixth as 0.
    assert!(
        file.contains("lazyos_syscall(nr, a1, a2, a3, a4, a5, 0)"),
        "raw/wasm32.rs's syscall5 passes its words out of order"
    );
}

/// The kernel's side: the WebAssembly backend exports `syscall` (the link
/// line and the function), reads the number and the arguments from the
/// frozen parameters and returns the result.
#[test]
fn the_wasm32_kernel_export_reads_the_frozen_words() {
    let table = frozen();
    let build = read("../../kernel/build.rs");
    assert!(
        build.contains("\"--export=syscall\""),
        "kernel/build.rs no longer exports `syscall` on wasm32"
    );
    let gate = read("../../kernel/src/arch/wasm/program.rs");
    assert!(
        gate.contains("#[no_mangle]\npub extern \"C\" fn syscall("),
        "the WebAssembly backend's `syscall` export is gone"
    );
    let params = wasm32_params(&gate, "pub extern \"C\" fn syscall(");
    assert_eq!(params.len(), 7, "the number and six arguments");
    assert!(params.iter().all(|(_, ty)| ty == "u64"), "{params:?}");
    let number = param_index(&fact(&table, "wasm32", "number")[0]);
    let args: Vec<String> = fact(&table, "wasm32", "args")
        .iter()
        .map(|word| params[param_index(word)].0.clone())
        .collect();
    // The export hands its words, in the frozen order, to the gate both
    // personalities share (the WASI exports enter it too, stage WA4a).
    let call = format!(
        "call(Gate::Native, {}, [{}])",
        params[number].0,
        args.join(", ")
    );
    assert!(
        gate.contains(&call),
        "the export does not hand `{call}` to the gate"
    );
    assert!(
        gate.contains("UserContext::call(RESUME, nr, args)"),
        "the shared gate no longer frames the call's words as they came"
    );
    assert!(
        gate.contains("a6: u64) -> u64 {"),
        "the export does not return the result"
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
