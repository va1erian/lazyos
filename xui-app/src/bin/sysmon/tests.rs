//! The sysmon layout on the host: mounted on xui's offscreen backend with a
//! sample snapshot, checked for placement and saved as light and dark
//! screenshots (`target/snapshots/sysmon-{light,dark}.png`).

use std::cell::RefCell;
use std::rc::Rc;

use xui_app::sysinfo::{
    ProcessMemory, ProcessTable, Snapshot, TaskClass, TaskRow, TaskState, VERSION, WORDS,
    decode_words, header,
};
use xui_canvas::OffscreenBackend;
use xui_canvas::snapshot::Gallery;
use xui_core::app::{App, Ui};
use xui_core::backend::Backend;
use xui_core::{Rect, Theme};

use super::load::Load;
use super::view::Widgets;
use super::{Msg, WINDOW};

struct Shown;

impl App for Shown {
    type Msg = Msg;

    fn update(&mut self, _msg: Msg, _ui: &mut Ui<Msg>) {}
}

fn task(pid: u64, name: &str, state: TaskState, cpu_ticks: u64) -> TaskRow {
    let mut short_name = [0; 8];
    short_name[..name.len()].copy_from_slice(name.as_bytes());
    TaskRow {
        present: true,
        pid,
        ppid: 1,
        state,
        class: TaskClass::Normal,
        weight: 1024,
        cpu_ticks,
        short_name,
        ..TaskRow::EMPTY
    }
}

/// `snapshot` `seconds` later: the CPU swings between busy and idle, and
/// `xuid` and `sysmon` are charged most of the busy time.
fn later(snapshot: &Snapshot, seconds: u64) -> Snapshot {
    const BUSY: [u64; 10] = [20, 35, 60, 45, 15, 10, 30, 80, 55, 25];
    let busy: u64 = (1..=seconds).map(|s| BUSY[s as usize % 10]).sum();
    let mut words = snapshot.raw_words().to_vec();
    words[header::TICKS] += seconds * 100;
    words[header::IDLE_TICKS] += seconds * 100 - busy;
    let mut next = decode_words(&words).expect("a version-5 block");
    next.tasks = snapshot.tasks.clone();
    next.tasks[1].cpu_ticks += busy * 2 / 3;
    next.tasks[3].cpu_ticks += busy / 4;
    next
}

fn sample() -> Snapshot {
    let mut words = vec![0u64; WORDS];
    for (index, value) in [
        (header::VERSION, VERSION),
        (header::TICKS, 360_000),
        (header::IDLE_TICKS, 300_000),
        (header::TASKS_LIVE, 4),
        (header::FRAMES_TOTAL, 65_536),
        (header::FRAMES_LIVE, 21_000),
        (header::FRAMES_FREE, 44_536),
        (header::FRAMES_ALLOCATED, 90_000),
        (header::FRAMES_FREED, 69_000),
        (header::FRAMES_RESERVED, 64),
        (header::SLAB_LIVE, 3 << 20),
        (header::SLAB_PEAK, 4 << 20),
        (header::SLAB_OVERSIZED, 1 << 16),
        (header::SLAB_OVERSIZED_PEAK, 1 << 17),
        (header::HEAP_TOTAL, 16 << 20),
        (header::HEAP_USED, 9 << 20),
        (header::HEAP_FREE, 7 << 20),
        (header::CACHE_FRAMES, 4_000),
        (header::SLAB_FRAMES, 900),
    ] {
        words[index] = value;
    }
    let mut snapshot = decode_words(&words).expect("a version-5 block");
    for (slot, (name, state)) in [
        ("init", TaskState::Blocked),
        ("xuid", TaskState::Runnable),
        ("healthd", TaskState::Blocked),
        ("sysmon", TaskState::Runnable),
    ]
    .into_iter()
    .enumerate()
    {
        snapshot.tasks[slot] = task(slot as u64 + 1, name, state, 1200 * (slot as u64 + 1));
    }
    snapshot
}

/// What the kernel says each of the sample's programs holds, in pages of 4 KiB
/// and proportional bytes; `healthd` (pid 3) has no row, like a thread.
fn processes() -> ProcessTable {
    // The proportional bytes are split into code, heap and data, stacks, shared
    // buffers and mapped files, in the kernel's order.
    let row = |pid, resident_pages, private_pages, split: [u64; 5]| {
        let pss: u64 = split.iter().map(|pages| pages * 4096).sum();
        ProcessMemory {
            pid,
            threads: 1,
            resident_pages,
            private_pages,
            pss,
            table_pages: 12,
            class_pages: split,
            class_pss: split.map(|pages| pages * 4096),
            ..ProcessMemory::default()
        }
    };
    ProcessTable {
        ticks: 360_000,
        total: 3,
        rows: vec![
            row(1, 900, 300, [250, 300, 8, 0, 40]),
            row(2, 6_000, 5_000, [300, 3_900, 16, 1_100, 90]),
            row(4, 2_100, 400, [380, 420, 12, 70, 18]),
        ],
    }
}

#[test]
fn the_dashboard_lays_out_and_renders_light_and_dark() {
    let backend = Rc::new(OffscreenBackend::new());
    let placed: Rc<RefCell<Vec<Rect>>> = Rc::default();
    let seen = Rc::clone(&placed);
    let capture = Rc::clone(&backend);
    xui_core::app("sysmon")
        .size(WINDOW.0, WINDOW.1)
        .backend(Rc::clone(&backend) as Rc<dyn Backend>)
        .run(move |ui| {
            let mut widgets = Widgets::new();
            ui.root(widgets.layout())?;
            let mut load = Load::default();
            let memory = processes();
            let first = sample();
            let (cpu, programs) = load.update(&first, Some(&memory));
            assert_eq!(cpu, None, "one snapshot has no interval yet");
            widgets.show_snapshot(&first, cpu, &programs, Some(&memory));
            widgets.show_status(360_000, 3, None, 1);
            widgets.set_compact(ui, false);
            ui.relayout();
            assert_eq!(
                widgets.advanced.tasks.get().len(),
                4,
                "the sample's live tasks"
            );
            assert_eq!(widgets.overview.programs.get().len(), 4);
            assert_eq!(
                widgets.memory.processes.get().len(),
                3,
                "one row per process the kernel reported"
            );
            widgets.show_unavailable(5);
            assert!(
                widgets.advanced.tasks.get().is_empty()
                    && widgets.overview.programs.get().is_empty()
                    && widgets.memory.processes.get().is_empty(),
                "a failed read clears the tables"
            );
            for second in 1..=40 {
                let next = later(&first, second);
                let (cpu, programs) = load.update(&next, Some(&memory));
                widgets.show_snapshot(&next, cpu, &programs, Some(&memory));
            }
            seen.borrow_mut().extend([
                ui.bounds(widgets.tabs.get().id()),
                ui.bounds(widgets.status.get().id()),
            ]);
            let ui = ui.clone();
            let tabs = widgets.tabs.clone();
            capture.set_run_hook(move || {
                let gallery = Gallery::parse(None, Some("target/snapshots"));
                for (tab, name) in [(0, "sysmon"), (1, "sysmon-memory"), (3, "sysmon-advanced")] {
                    tabs.get().select(tab);
                    for (variant, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
                        ui.set_theme(theme);
                        let image = ui.capture().expect("a render");
                        gallery.save(name, variant, &image).expect("saved");
                    }
                }
            });
            Ok(Shown)
        })
        .expect("the dashboard ran");

    let placed = placed.borrow();
    let (tabs, status) = (placed[0], placed[1]);
    let client = Rect::new(0, 0, WINDOW.0, WINDOW.1);
    assert!(
        tabs.height() > 300,
        "the tabs take the free height: {tabs:?}"
    );
    assert!(
        status.top >= tabs.bottom,
        "the status bar is below the tabs"
    );
    assert!(status.bottom <= client.bottom && status.right <= client.right);
}
