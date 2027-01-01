//! The numbers in `lazyos-sys` against the kernel sources they mirror: the
//! native dispatch table (`kernel/src/process/gate.rs`), the Messenger op
//! table (`kernel/src/ipc/syscalls/abi.rs`) and the device syscall's ops
//! and `claim` arguments (`kernel/src/dev/syscall.rs`). A renumbering on
//! either side fails here instead of at runtime.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lazyos_sys::{dev, msg, nr};

fn kernel(path: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../kernel/src");
    // A Windows checkout may carry CRLF line ends; the patterns below are LF.
    std::fs::read_to_string(root.join(path))
        .unwrap_or_else(|e| panic!("reading {path}: {e}"))
        .replace("\r\n", "\n")
}

/// Every wait code the kernel's snapshot can carry (`kernel/src/sysinfo.rs`) is
/// one `lazyos_sys::sysinfo` can name.
#[test]
fn every_wait_code_has_a_name() {
    use lazyos_sys::sysinfo::WaitKind;
    let source = kernel("sysinfo.rs");
    let codes = source.split("pub mod wait {").nth(1).expect("the codes");
    let codes: Vec<u64> = codes[..codes.find("\n}").expect("their end")]
        .lines()
        .filter_map(|line| line.trim().strip_prefix("pub const "))
        .filter_map(|line| line.split(" = ").nth(1))
        .map(|value| value.trim_end_matches(';').parse().expect("a code"))
        .collect();
    assert!(codes.len() >= 11, "{codes:?}");
    for code in codes {
        assert_ne!(WaitKind::from_code(code), WaitKind::Unknown, "code {code}");
    }
}

/// The arms of the native routing table (`table`'s `match nr`): number -> the handler
/// text up to the next arm (comments dropped).
fn native_arms() -> BTreeMap<u64, String> {
    let source = kernel("process/gate.rs");
    let start = source
        .find("    match nr {")
        .expect("the routing table's match");
    let end = start
        + source[start..]
            .find("_ => u64::MAX")
            .expect("the default arm");
    let mut arms: BTreeMap<u64, String> = BTreeMap::new();
    let mut current: Vec<u64> = Vec::new();
    for line in source[start..end].lines().skip(1) {
        let line = line.trim();
        if line.starts_with("//") || line.is_empty() {
            continue;
        }
        if let Some((pattern, handler)) = line.split_once("=>") {
            let numbers = parse_pattern(pattern.trim());
            if !numbers.is_empty() {
                current = numbers;
                for number in &current {
                    arms.insert(*number, handler.trim().to_string());
                }
                continue;
            }
        }
        for number in &current {
            arms.get_mut(number).unwrap().push_str(line);
        }
    }
    arms
}

/// `7`, `15..=22`, `28 | 30 | 32` or a mix (`15..=22 | 28`); empty when
/// `pattern` is none of those.
fn parse_pattern(pattern: &str) -> Vec<u64> {
    let mut numbers = Vec::new();
    for part in pattern.split('|').map(str::trim) {
        if let Some((low, high)) = part.split_once("..=") {
            match (low.trim().parse::<u64>(), high.trim().parse::<u64>()) {
                (Ok(low), Ok(high)) => numbers.extend(low..=high),
                _ => return Vec::new(),
            }
        } else {
            match part.parse::<u64>() {
                Ok(number) => numbers.push(number),
                Err(_) => return Vec::new(),
            }
        }
    }
    numbers
}

#[test]
fn every_syscall_number_reaches_its_kernel_handler() {
    let arms = native_arms();
    assert!(arms.len() > 30, "parsed only {} arms", arms.len());
    for &(number, handler) in nr::ALL {
        if number == nr::EXIT {
            // `exit` is handled before the match.
            assert!(kernel("process/gate.rs").contains("if nr == 0 {\n        exit("));
            continue;
        }
        let arm = arms
            .get(&number)
            .unwrap_or_else(|| panic!("the kernel does not dispatch syscall {number}"));
        assert!(
            arm.contains(handler),
            "syscall {number} goes to `{arm}`, expected `{handler}`"
        );
    }
}

#[test]
fn every_dispatched_number_has_a_name() {
    for number in native_arms().keys() {
        assert!(
            nr::ALL.iter().any(|&(known, _)| known == *number),
            "the kernel dispatches syscall {number}, which lazyos_sys::nr does not name"
        );
    }
}

/// `pub const NAME: TYPE = VALUE;` lines of `source`, by name.
fn constants(source: &str) -> BTreeMap<String, String> {
    source
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("pub const ")?;
            let (name, rest) = rest.split_once(':')?;
            let (_, value) = rest.split_once('=')?;
            Some((
                name.trim().to_string(),
                value.trim().trim_end_matches(';').to_string(),
            ))
        })
        .collect()
}

fn value_of(text: &str) -> u64 {
    let text = text.trim();
    if text == "u64::MAX" {
        return u64::MAX;
    }
    if let Some((base, less)) = text.split_once(" - ") {
        return value_of(base) - value_of(less);
    }
    if let Some((base, shift)) = text.split_once("<<") {
        return value_of(base) << value_of(shift);
    }
    text.parse()
        .unwrap_or_else(|_| panic!("unparsed constant `{text}`"))
}

#[test]
fn the_messenger_ops_match_the_kernel_abi() {
    let table = constants(&kernel("ipc/syscalls/abi.rs"));
    let ours = [
        ("OP_CALL", msg::op::CALL),
        ("OP_REPLY", msg::op::REPLY),
        ("OP_SEND", msg::op::SEND),
        ("OP_RECV", msg::op::RECV),
        ("OP_CANCEL", msg::op::CANCEL),
        ("OP_CLOSE_ENDPOINT", msg::op::CLOSE_ENDPOINT),
        ("OP_CREATE_PAIR", msg::op::CREATE_PAIR),
        ("OP_STATS", msg::op::STATS),
        ("OP_BOOTSTRAP", msg::op::BOOTSTRAP),
        ("OP_CALL_BEGIN", msg::op::CALL_BEGIN),
        ("OP_CALL_AWAIT", msg::op::CALL_AWAIT),
        ("OP_TOTALS", msg::op::TOTALS),
        ("OP_REGISTER", msg::op::REGISTER),
        ("OP_RESOLVE", msg::op::RESOLVE),
        ("OP_UNREGISTER", msg::op::UNREGISTER),
        ("OP_LIST", msg::op::LIST),
        ("OP_AUTHORIZE_TOPIC", msg::op::AUTHORIZE_TOPIC),
        ("OP_ACL_LOAD", msg::op::ACL_LOAD),
        ("OP_CONNECT", msg::op::CONNECT),
        ("OP_ENDPOINT_FD", msg::op::ENDPOINT_FD),
        ("OP_BUFFER_CREATE", msg::op::BUFFER_CREATE),
        ("OP_BUFFER_MAP", msg::op::BUFFER_MAP),
        ("OP_BUFFER_CLOSE", msg::op::BUFFER_CLOSE),
        ("OP_CALL_CHECK", msg::op::CALL_CHECK),
        ("OP_CALL_DRAIN", msg::op::CALL_DRAIN),
        ("OP_WAIT_FOR", msg::op::WAIT_FOR),
        ("OP_NOTIFY_CREATE", msg::op::NOTIFY_CREATE),
        ("OP_NOTIFY_SIGNAL", msg::op::NOTIFY_SIGNAL),
        ("OP_NOTIFY_TAKE", msg::op::NOTIFY_TAKE),
        ("OP_DOORBELL", msg::op::DOORBELL),
        ("OP_WAITSET_CREATE", msg::op::WAITSET_CREATE),
        ("OP_WAITSET_CTL", msg::op::WAITSET_CTL),
        ("OP_WAITSET_WAIT", msg::op::WAITSET_WAIT),
        ("OP_CLOSE_HANDLE", msg::op::CLOSE_HANDLE),
        ("NOTIFY_PEEK", msg::op::NOTIFY_PEEK),
        ("ENDPOINT_FD_CLOEXEC", msg::op::ENDPOINT_FD_CLOEXEC),
        ("CLOSE_RELEASE", msg::op::CLOSE_RELEASE),
        ("RECV_SENDER_ID", msg::op::RECV_SENDER_ID),
        ("REGISTRY_TARGET_SELF", msg::REGISTRY_TARGET_SELF),
    ];
    for (name, value) in ours {
        let theirs = table
            .get(name)
            .unwrap_or_else(|| panic!("kernel has no {name}"));
        assert_eq!(value_of(theirs), value, "{name}");
    }
    let op_count = table.keys().filter(|name| name.starts_with("OP_")).count();
    assert_eq!(op_count, 34, "a new kernel op needs a name in msg::op");
}

#[test]
fn the_device_ops_match_the_kernel() {
    let table = constants(&kernel("dev/syscall.rs"));
    let ours = [
        ("OP_LIST", dev::op::LIST),
        ("OP_CLAIM", dev::op::CLAIM),
        ("OP_MAP_BAR", dev::op::MAP_BAR),
        ("OP_PIO", dev::op::PIO),
        ("OP_CFG_READ", dev::op::CFG_READ),
        ("OP_CFG_WRITE", dev::op::CFG_WRITE),
        ("OP_IRQ_ENABLE", dev::op::IRQ_ENABLE),
        ("OP_IRQ_ACK", dev::op::IRQ_ACK),
        ("OP_RELEASE", dev::op::RELEASE),
        ("OP_DMA_ALLOC", dev::op::DMA_ALLOC),
        ("OP_INVENTORY", dev::op::INVENTORY),
        ("OP_POLICY", dev::op::POLICY),
        ("OP_DENIALS", dev::op::DENIALS),
        ("OP_DBG_CONFIG_READ", dev::op::DBG_CONFIG_READ),
        ("OP_DBG_MMIO_READ", dev::op::DBG_MMIO_READ),
        ("FLAG_SHARED_IRQ", dev::FLAG_SHARED_IRQ),
        ("NO_ENDPOINT", dev::NO_ENDPOINT),
        ("KERNEL_CHANNEL", dev::KERNEL_CHANNEL),
        ("ROW_WORDS", dev::ROW_WORDS as u64),
    ];
    for (name, value) in ours {
        let theirs = table
            .get(name)
            .unwrap_or_else(|| panic!("kernel has no {name}"));
        assert_eq!(value_of(theirs), value, "{name}");
    }
    let op_count = table.keys().filter(|name| name.starts_with("OP_")).count();
    assert_eq!(op_count, 15, "a new kernel op needs a name in dev::op");
}

/// The value `const NAME: TYPE = VALUE;` gives in `source`.
fn constant(source: &str, name: &str) -> u64 {
    let at = source
        .find(&format!("const {name}: "))
        .unwrap_or_else(|| panic!("no constant {name}"));
    let value = source[at..].split_once('=').expect("a value").1;
    let value = value.split_once(';').expect("an end").0.trim();
    match value.strip_prefix("1 << ") {
        Some(shift) => 1 << shift.parse::<u32>().expect("a shift"),
        None => value.parse().unwrap_or_else(|_| panic!("{name} = {value}")),
    }
}

#[test]
fn the_spawn_preopen_limits_match_the_kernel() {
    use lazyos_sys::spawn;
    let preopens = kernel("process/preopens.rs");
    let spawnv = kernel("process/spawnv.rs");
    assert_eq!(
        constant(&preopens, "COUNT_MAX"),
        spawn::SPAWN_PREOPENS_MAX as u64
    );
    assert_eq!(
        constant(&preopens, "BLOCK_MAX"),
        spawn::SPAWN_PREOPENS_BLOCK_MAX as u64
    );
    assert_eq!(
        constant(&spawnv, "REQ_WORDS_FULL"),
        spawn::REQUEST_WORDS as u64
    );
    assert_eq!(constant(&spawnv, "PREOPENS"), spawn::PERSONALITY_PREOPENS);
}
