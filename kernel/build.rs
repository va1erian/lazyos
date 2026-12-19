//! Kernel build script: rasterize a real monospace font into an anti-aliased
//! glyph atlas and emit it as Rust source + a raw coverage blob in `OUT_DIR`.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let font_path = manifest_dir.join("../assets/fonts/JetBrainsMono-Regular.ttf");

    println!("cargo:rerun-if-changed={}", font_path.display());
    println!("cargo:rerun-if-changed=build.rs");
    emit_revision();
    wasm_link_args();

    // Kernel test harness switch (issue #62): `LAZYOS_TESTS=1` compiles the
    // in-kernel suite and makes `kernel_main` run it before normal boot.
    // `rerun-if-env-changed` forces a rebuild when the mode is toggled.
    println!("cargo:rerun-if-env-changed=LAZYOS_TESTS");
    println!("cargo:rustc-check-cfg=cfg(lazyos_tests)");
    if env::var_os("LAZYOS_TESTS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=lazyos_tests");
    }
    // `LAZYOS_DEV_FUZZ_SEED=<n>` replays one seed of the `dev_*` syscall fuzz
    // (`tests/dev_suite/fuzz.rs`, issue #497) instead of the built-in set.
    println!("cargo:rerun-if-env-changed=LAZYOS_DEV_FUZZ_SEED");
    // `LAZYOS_CHAOS_SEED=<n>`: a test image whose preemption points
    // reschedule at seeded random (`task::chaos`, docs/smp-plan.md).
    println!("cargo:rerun-if-env-changed=LAZYOS_CHAOS_SEED");

    // Desktop profile (issue #217): one `LAZYOS_DESKTOP=1` switch that expands
    // to the desktop recipe — a services session (`LAZYOS_SERVICES`), the
    // compositor (`LAZYOS_XUID`) and the embedded xui apps (the root build
    // script supplies the default app list when `LAZYOS_XUI_APPS` is unset).
    // It also marks the image as a user-facing desktop so `init` keeps the
    // demo/evidence-only programs (the crash test, the clipboard demo pair, the
    // `top` launch self-test) out of the boot. The user crate's `build.rs`
    // re-reads the same switch to compile `init` without them.
    println!("cargo:rerun-if-env-changed=LAZYOS_DESKTOP");
    println!("cargo:rustc-check-cfg=cfg(lazyos_desktop)");
    let desktop = env::var_os("LAZYOS_DESKTOP").as_deref() == Some(std::ffi::OsStr::new("1"));
    if desktop {
        println!("cargo:rustc-cfg=lazyos_desktop");
    }

    // Latency instrumentation (docs/performance-plan.md P0): `LAZYOS_PERF=1`
    // records wake, input and interrupts-off latencies and prints them as
    // `PERF:` serial lines (`tools/perf/run.py` parses them). Off, every hook
    // compiles to nothing.
    println!("cargo:rerun-if-env-changed=LAZYOS_PERF");
    println!("cargo:rustc-check-cfg=cfg(lazyos_perf)");
    if env::var_os("LAZYOS_PERF").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=lazyos_perf");
    }

    // Tracing (docs/tracing-plan.md, T1): every evidence line goes through
    // `kernel/src/trace.rs`. `LAZYOS_TRACE=0` compiles the macros out (their
    // arguments stay type-checked); unset or `1` keeps them. The old switches
    // are aliases that imply it: `LAZYOS_LABEL_TRACE=1` (issue #509: every
    // call a labelled task is refused, so a package's permissions can be
    // derived from a run) adds the `label` channel to the mask the image
    // build writes (`build_support/trace_cfg.rs`), and so do
    // `LAZYOS_USB_TRACE` and `LAZYOS_UI_PROBE`. Diagnostics an operator needs
    // (`HW:`, `EXCEPTION:`, `IRQOFF:`) never go through it.
    println!("cargo:rerun-if-env-changed=LAZYOS_TRACE");
    println!("cargo:rustc-check-cfg=cfg(lazyos_trace)");
    let flag = |name: &str| {
        println!("cargo:rerun-if-env-changed={name}");
        env::var_os(name).as_deref() == Some(std::ffi::OsStr::new("1"))
    };
    // Every switch is read (each registers its rerun trigger), so no `any`.
    let switches = ["LAZYOS_LABEL_TRACE", "LAZYOS_USB_TRACE", "LAZYOS_UI_PROBE"].map(flag);
    let aliased = switches.contains(&true);
    let trace_off = env::var_os("LAZYOS_TRACE").as_deref() == Some(std::ffi::OsStr::new("0"));
    if aliased || !trace_off {
        println!("cargo:rustc-cfg=lazyos_trace");
    }

    // Tick source (docs/real-pc-boot-plan.md H2): `LAZYOS_TIMER=lapic` uses the
    // local APIC timer even where the PIT ticks, so the path a PIT-less PC
    // takes can be tested under QEMU; unset (or `pit`), the PIT stays the tick
    // wherever it works. `arch::timer` reads it with `option_env!`.
    // `LAZYOS_X2APIC=1` makes the kernel switch the APIC to x2APIC mode itself
    // (when the CPU has it) to test the MSR path firmware may leave on.
    println!("cargo:rerun-if-env-changed=LAZYOS_TIMER");
    match env::var("LAZYOS_TIMER").as_deref() {
        Ok("lapic") | Ok("pit") | Ok("") | Err(_) => {}
        Ok(other) => println!("cargo:warning=LAZYOS_TIMER={other} is not pit or lapic; ignored"),
    }
    // `LAZYOS_TIMER_REF=hpet|none` narrows the reference clocks (`platform::refclock`)
    // so the HPET and PIT-only calibrations can be tested under QEMU.
    println!("cargo:rerun-if-env-changed=LAZYOS_TIMER_REF");
    // `LAZYOS_EVENT_TIMER=0` leaves out the one-shot deadline timer
    // (`arch::event_timer`, P2.2): deadlines expire at 100 Hz ticks only.
    // `oneshot` keeps an APIC tick (`arch::tick_timer`) out of TSC-deadline
    // mode, to test the one-shot fallback on a CPU that has it.
    println!("cargo:rerun-if-env-changed=LAZYOS_EVENT_TIMER");
    println!("cargo:rerun-if-env-changed=LAZYOS_X2APIC");
    // Interrupt routing (issue #616): `LAZYOS_IRQCHIP=pic` keeps the 8259 for
    // the legacy lines (unset or `ioapic`: the I/O APIC when the MADT has
    // one), `LAZYOS_MSI=0` keeps every claim on INTx. `arch::irqchip` and
    // `dev::msi` read them with `option_env!`.
    println!("cargo:rerun-if-env-changed=LAZYOS_IRQCHIP");
    match env::var("LAZYOS_IRQCHIP").as_deref() {
        Ok("pic") | Ok("ioapic") | Ok("") | Err(_) => {}
        Ok(other) => println!("cargo:warning=LAZYOS_IRQCHIP={other} is not pic or ioapic; ignored"),
    }
    println!("cargo:rerun-if-env-changed=LAZYOS_MSI");
    println!("cargo:rustc-check-cfg=cfg(lazyos_x2apic)");
    if env::var_os("LAZYOS_X2APIC").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=lazyos_x2apic");
    }

    // SMP (docs/smp-plan.md): `LAZYOS_SMP=1` sets `cfg(lazyos_smp)`, which
    // S8.3's entry lock will key on; nothing reads it yet (the per-CPU areas
    // and the AP bring-up are in every build, and `limit.cpu_max`, default 1,
    // decides whether APs start). `LAZYOS_SMP_SOAK=1` builds the SMP suite's
    // long soaks too (`tools/test/run.py --soak`); the suite reads it with
    // `option_env!` from S8.3 on.
    println!("cargo:rerun-if-env-changed=LAZYOS_SMP");
    println!("cargo:rustc-check-cfg=cfg(lazyos_smp)");
    if env::var_os("LAZYOS_SMP").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=lazyos_smp");
    }
    println!("cargo:rerun-if-env-changed=LAZYOS_SMP_SOAK");

    // Fabric observability demo switch (issue #70): `LAZYOS_MESSENGERCTL=1`
    // boots the `messengerctl` tool (`/system/bin/messengerctl`) in the hello window
    // instead of `hello`.
    println!("cargo:rerun-if-env-changed=LAZYOS_MESSENGERCTL");
    println!("cargo:rustc-check-cfg=cfg(messengerctl_demo)");
    if env::var_os("LAZYOS_MESSENGERCTL").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=messengerctl_demo");
    }

    // virtio-sound driver switch (docs/driver-plan.md D6): `LAZYOS_SOUND=1`
    // makes the kernel boot `sndd` (`/system/bin/sndd`) when no supervisor runs; under
    // `LAZYOS_SERVICES=1` `init` starts it from its manifest instead.
    println!("cargo:rerun-if-env-changed=LAZYOS_SOUND");
    println!("cargo:rustc-check-cfg=cfg(sound_demo)");
    if env::var_os("LAZYOS_SOUND").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=sound_demo");
    }

    // virtio-net driver switch (docs/networking-plan.md N1): `LAZYOS_NET=1`
    // makes the kernel boot `netdrv` (`/system/bin/netdrv`) when no supervisor runs;
    // under `LAZYOS_SERVICES=1` `init` starts it from its manifest instead.
    // `LAZYOS_NETD=1` adds the stack service `netd` (docs/networking-plan.md
    // N2) and implies the driver.
    println!("cargo:rerun-if-env-changed=LAZYOS_NET");
    println!("cargo:rerun-if-env-changed=LAZYOS_NETD");
    // `LAZYOS_NETD_ARGS` replaces `netd`'s `demo=1` (an interactive boot).
    println!("cargo:rerun-if-env-changed=LAZYOS_NETD_ARGS");
    println!("cargo:rustc-check-cfg=cfg(net_demo)");
    println!("cargo:rustc-check-cfg=cfg(netd_demo)");
    let netd = env::var_os("LAZYOS_NETD").as_deref() == Some(std::ffi::OsStr::new("1"));
    if netd || env::var_os("LAZYOS_NET").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=net_demo");
    }
    if netd {
        println!("cargo:rustc-cfg=netd_demo");
    }

    // Remote inspection (docs/dbgd-plan.md, issue #701): `LAZYOS_DBGD=1`
    // compiles in the one kernel hook `dbgd` needs, the boot-log read of
    // the system-stats syscall (op 2). Without it that op is an unknown op
    // (`-EINVAL`) and none of its code, or its tests, is in the kernel.
    println!("cargo:rerun-if-env-changed=LAZYOS_DBGD");
    println!("cargo:rustc-check-cfg=cfg(lazyos_dbgd)");
    if env::var_os("LAZYOS_DBGD").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=lazyos_dbgd");
    }

    // CLI mode switch: `LAZYOS_CLI=1` boots only the system shell (BusyBox
    // `sh`) in a single mux window, dropping the `hello` demo window.
    // Ignored in services mode, where `init` owns the session.
    println!("cargo:rerun-if-env-changed=LAZYOS_CLI");
    println!("cargo:rustc-check-cfg=cfg(cli_mode)");
    if env::var_os("LAZYOS_CLI").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=cli_mode");
    }

    // BusyBox bench switch (issue #254): `LAZYOS_BUSYBOX_TEST=1` makes the
    // kernel boot the embedded BusyBox with `sh -c "echo ABI:busybox:PASS"`
    // (instead of an interactive shell), so `tools/abi/run.py` can classify
    // the BusyBox row from the serial log.
    println!("cargo:rerun-if-env-changed=LAZYOS_BUSYBOX_TEST");
    println!("cargo:rustc-check-cfg=cfg(busybox_test)");
    if env::var_os("LAZYOS_BUSYBOX_TEST").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=busybox_test");
    }

    // Registry daemon switch (issue #89): `LAZYOS_MESSENGERD=1` makes the
    // normal demo boot `messengerd` (`/system/bin/messengerd`), which claims the
    // bootstrap channel and serves registry requests.
    println!("cargo:rerun-if-env-changed=LAZYOS_MESSENGERD");
    println!("cargo:rustc-check-cfg=cfg(messengerd_service)");
    if env::var_os("LAZYOS_MESSENGERD").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=messengerd_service");
    }

    // Service supervision mode (issue #93): `LAZYOS_SERVICES=1` boots the
    // userspace `init` supervisor (`/system/bin/init`) instead of the two-window
    // demo. `init` then starts `messengerd`, `logd`, `healthd` and the
    // crash-test service from its manifest, over the native spawn/wait
    // syscalls.
    println!("cargo:rerun-if-env-changed=LAZYOS_SERVICES");
    println!("cargo:rustc-check-cfg=cfg(services_mode)");
    if desktop || env::var_os("LAZYOS_SERVICES").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=services_mode");
    }

    // Display protocol demo switch (issue #113): `LAZYOS_XUID=1` boots the
    // userspace compositor (`xuid`) and its demo app (`xdemo`), which
    // claim the display device grant from the kernel mux.
    println!("cargo:rerun-if-env-changed=LAZYOS_XUID");
    println!("cargo:rustc-check-cfg=cfg(xuid_demo)");
    if desktop || env::var_os("LAZYOS_XUID").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:rustc-cfg=xuid_demo");
    }

    // xui app switch (issue #114): with `LAZYOS_XUID=1` and a built app at
    // `LAZYOS_XUI_APP`, the kernel boots the app instead of the `xuid` demo
    // session. The app binds the display grant itself, so both cannot own the
    // screen at once; the default `xuid` demo is unchanged without the hook.
    println!("cargo:rerun-if-env-changed=LAZYOS_XUI_APP");
    println!("cargo:rustc-check-cfg=cfg(xui_app)");
    if env::var_os("LAZYOS_XUID").as_deref() == Some(std::ffi::OsStr::new("1"))
        && env::var_os("LAZYOS_XUI_APP").is_some()
    {
        println!("cargo:rustc-cfg=xui_app");
    }

    // Shell-protocol evidence client (issue #167): with `LAZYOS_XUID=1` and
    // the `LAZYOS_SHELLPROBE=1` demo hook, the kernel also boots `shellprobe`
    // (`shellprobe`), which exercises the S5.0 display additions. The hook
    // keeps the default compositor sessions byte-identical.
    println!("cargo:rerun-if-env-changed=LAZYOS_SHELLPROBE");
    println!("cargo:rustc-check-cfg=cfg(shellprobe_demo)");
    if env::var_os("LAZYOS_XUID").as_deref() == Some(std::ffi::OsStr::new("1"))
        && env::var_os("LAZYOS_SHELLPROBE").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        println!("cargo:rustc-cfg=shellprobe_demo");
    }

    // xui client switch (issue #168): with `LAZYOS_XUID=1`,
    // `LAZYOS_XUI_APP` and `LAZYOS_XUI_CLIENT=1`, the kernel boots `xuid`
    // *and* the app, which runs as a compositor client in a decorated window
    // (`xui-client`). Owner mode (no `LAZYOS_XUI_CLIENT`) is unchanged.
    println!("cargo:rerun-if-env-changed=LAZYOS_XUI_CLIENT");
    println!("cargo:rustc-check-cfg=cfg(xui_client)");
    if env::var_os("LAZYOS_XUID").as_deref() == Some(std::ffi::OsStr::new("1"))
        && env::var_os("LAZYOS_XUI_APP").is_some()
        && env::var_os("LAZYOS_XUI_CLIENT").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        println!("cargo:rustc-cfg=xui_client");
    }

    // Desktop session (issue #215/#216): with `LAZYOS_XUID=1`,
    // `LAZYOS_XUI_CLIENT=1` and `LAZYOS_XUI_APPS` (a list of xui app binaries
    // the root build script embeds), the kernel boots only `xuid`; the
    // supervisor (`init`, `LAZYOS_SERVICES=1`) launches the embedded apps as
    // its clients. No `xdemo`/`dragdemo` demo clients share the screen. The
    // legacy single-app switch (`LAZYOS_XUI_APP`) wins when both are set, so
    // `xapp` is never started alongside `init`'s apps.
    println!("cargo:rerun-if-env-changed=LAZYOS_XUI_APPS");
    println!("cargo:rustc-check-cfg=cfg(xui_desktop)");
    // The desktop profile always embeds the app list (the root build script
    // defaults it), so it boots `xuid` and lets `init` open the clients.
    let desktop_apps = desktop
        || (env::var_os("LAZYOS_XUID").as_deref() == Some(std::ffi::OsStr::new("1"))
            && env::var_os("LAZYOS_XUI_CLIENT").as_deref() == Some(std::ffi::OsStr::new("1"))
            && env::var_os("LAZYOS_XUI_APPS").is_some());
    if desktop_apps && env::var_os("LAZYOS_XUI_APP").is_none() {
        println!("cargo:rustc-cfg=xui_desktop");
    }

    let font_bytes = fs::read(&font_path).expect("read JetBrainsMono-Regular.ttf");
    let atlas = font_atlas::build(&font_bytes, 20.0);

    fs::write(out_dir.join("font_atlas.bin"), &atlas.coverage).expect("write coverage blob");

    let mut src = String::new();
    src.push_str("// @generated by kernel/build.rs -- do not edit by hand.\n");
    src.push_str(&format!(
        "pub const FIRST_CHAR: u8 = {};\n",
        font_atlas::FIRST_CHAR
    ));
    src.push_str(&format!(
        "pub const LAST_CHAR: u8 = {};\n",
        font_atlas::LAST_CHAR
    ));
    src.push_str(&format!("pub const ASCENDER: i32 = {};\n", atlas.ascender));
    src.push_str(&format!(
        "pub const DESCENDER: i32 = {};\n",
        atlas.descender
    ));
    src.push_str(&format!(
        "pub const LINE_HEIGHT: i32 = {};\n",
        atlas.line_height
    ));
    src.push_str(&format!("pub const ADVANCE: u32 = {};\n", atlas.advance));
    src.push_str("pub const GLYPHS: &[Glyph] = &[\n");
    for g in &atlas.glyphs {
        src.push_str(&format!(
            "    Glyph {{ width: {}, height: {}, left: {}, top: {}, offset: {} }},\n",
            g.width, g.height, g.left, g.top, g.offset
        ));
    }
    src.push_str("];\n");
    src.push_str(
        "pub static COVERAGE: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/font_atlas.bin\"));\n",
    );

    fs::write(out_dir.join("font_atlas.rs"), src).expect("write generated atlas source");
}

/// Embed the source revision as `LAZYOS_REVISION` (the full SHA-1), which
/// `uname`'s version field reports to the About page. `LAZYOS_REVISION=<sha>`
/// overrides it for builds outside a checkout; otherwise `git rev-parse HEAD`,
/// or `unknown`. The build reruns when HEAD or the branch it names moves.
fn emit_revision() {
    println!("cargo:rerun-if-env-changed=LAZYOS_REVISION");
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    // The files that move with a commit or a branch switch. Only the ones that
    // exist: cargo takes a path that is missing (a worktree has no reflog until
    // its first commit, a packed ref has no file) for "changed", and the kernel
    // and the image were then built again by every `cargo build`.
    let mut watched = vec![
        String::from("HEAD"),
        String::from("logs/HEAD"),
        String::from("packed-refs"),
    ];
    watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for what in watched {
        if let Some(path) = git(&["rev-parse", "--git-path", &what]) {
            if std::path::Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    let revision = env::var("LAZYOS_REVISION")
        .ok()
        .filter(|rev| !rev.trim().is_empty())
        .or_else(|| git(&["rev-parse", "HEAD"]))
        .unwrap_or_else(|| String::from("unknown"));
    println!("cargo:rustc-env=LAZYOS_REVISION={}", revision.trim());
}

/// The WebAssembly kernel (stage WA1b, `arch::wasm`) links as a module the
/// host instantiates: no `main`, the entry `lazyos_start` exported, and a
/// kernel-sized stack (the suite recurses deep; the layout keeps the image
/// and stack below `arch::wasm::layout::FRAMEBUFFER`).
///
/// Stage WA2 runs a Worker per task, each an instance of this module on one
/// shared memory the host makes (1 GiB, `arch::wasm::layout::MEMORY_BYTES`):
/// the memory is imported and shared (the objects need the `atomics` and
/// `bulk-memory` features, which `tools/wasm/run.py` turns on), a task's
/// Worker enters at `lazyos_thread`, and the host points each instance's
/// `__stack_pointer` at its task's kernel stack. Stage WA2b exports
/// `syscall`, the gate a program module's one import (`lazyos.syscall`,
/// the `cpu wasm32` lines of `libs/lazyos-sys/abi/syscalls.abi`) is bound
/// to on the task's Worker (`arch::wasm::program`). Stage WA4a exports one
/// `wasi_<name>` per WASI function (`libs/wasiabi`'s table, `-` spelled
/// `_`), which a WASI program's imports are bound to (`arch::wasm::wasi`).
/// Stage WA4b exports `lazyos_atomic_wait32`, `_wait64` and `_notify`,
/// and `lazyos_memory_grow`, which the loader routes a WASI program's
/// waits and grows to (`wasmprog::waits`).
fn wasm_link_args() {
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        return;
    }
    for arg in [
        "--no-entry",
        "--export=lazyos_start",
        "--export=lazyos_thread",
        "--export=syscall",
        "--export=lazyos_atomic_wait32",
        "--export=lazyos_atomic_wait64",
        "--export=lazyos_atomic_notify",
        "--export=lazyos_memory_grow",
        "--export=__stack_pointer",
        "--import-memory",
        "--shared-memory",
        "--max-memory=1073741824",
        "-zstack-size=16777216",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    for func in wasiabi::FUNCS {
        let name = func.name.replace('-', "_");
        println!("cargo:rustc-link-arg-bins=--export=wasi_{name}");
    }
}
