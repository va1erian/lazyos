//! The page's screen and input (stage WA3, `platform::web::{screen, input}`):
//! every framebuffer writer marks exactly the rows it wrote and wakes the
//! page once, writes elsewhere mark nothing, and a random churn of writes
//! marks the union of their rows; the input ring delivers keys and the
//! pointer to the raw bus as the PS/2 path does, refuses a record of no
//! port, lets every key go after a loss, survives a page that lies about
//! its head, wakes a sleeper at once, and holds over a long soak.
//!
//! Each write and its take run with the mask closed: the tick would
//! otherwise drain the ring, and the console draw, between them.

use super::*;
use crate::arch::irq;
use crate::gfx::{Color, FrameBufferInfo, Framebuffer, Layout, PixelFormat};
use crate::input::bus::{self, kind, pointer, value, RawEvent};
use crate::input::{keyboard, mouse};
use crate::platform::{input, screen};

pub const CASES: &[(&str, Test)] = &[
    ("wasm_page_damage_marks_written_rows", marks_written_rows),
    ("wasm_page_damage_every_writer", every_writer),
    (
        "wasm_page_damage_ignores_other_buffers",
        ignores_other_buffers,
    ),
    ("wasm_page_damage_wakes_once", wakes_once),
    ("wasm_page_damage_random_soak", damage_soak),
    ("wasm_page_input_keys_reach_the_bus", keys_reach_the_bus),
    ("wasm_page_input_pointer_is_absolute", pointer_is_absolute),
    ("wasm_page_input_refuses_bad_records", refuses_bad_records),
    ("wasm_page_input_loss_releases_keys", loss_releases_keys),
    (
        "wasm_page_input_lying_head_is_bounded",
        lying_head_is_bounded,
    ),
    (
        "wasm_page_input_sleep_wakes_on_records",
        sleep_wakes_on_records,
    ),
    ("wasm_page_input_soak", input_soak),
];

/// A framebuffer over the page's screen.
fn screen_fb() -> Framebuffer {
    let (base, width, height) = screen::geometry_for_test();
    Framebuffer::new(
        base,
        FrameBufferInfo {
            byte_len: width * height * 4,
            width,
            height,
            pixel_format: PixelFormat::Bgr,
            bytes_per_pixel: 4,
            stride: width,
        },
    )
}

/// The rows `write` marks, taken alone (the mask closed).
fn rows_of(write: impl FnOnce()) -> Vec<usize> {
    irq::without(|| {
        screen::take_for_test();
        write();
        screen::take_for_test()
    })
}

/// `first..end` as a list.
fn span(first: usize, end: usize) -> Vec<usize> {
    (first..end).collect()
}

const RED: Color = Color::rgb(200, 30, 30);

fn marks_written_rows() -> Result<(), String> {
    let mut fb = screen_fb();
    let rows = rows_of(|| fb.fill_rect(10, 100, 50, 3, RED));
    check!(rows == span(100, 103), "fill_rect marked {rows:?}");
    let (pending, _) = screen::pending_for_test();
    check!(!pending, "the take left the page woken");
    Ok(())
}

fn every_writer() -> Result<(), String> {
    let mut fb = screen_fb();
    let (_, width, height) = screen::geometry_for_test();
    let rows = rows_of(|| fb.write_pixel(5, 700, RED));
    check!(rows == [700], "write_pixel marked {rows:?}");
    let rows = rows_of(|| fb.blend_pixel(6, 701, RED, 128));
    check!(rows == [701], "blend_pixel marked {rows:?}");
    let source = [0x40u8; 8 * 4 * 4];
    let rows = rows_of(|| fb.blit_region(&source, Layout::Bgra, 8, 4, 0, 0, 3, 40, 8, 2));
    check!(rows == span(40, 42), "blit_region marked {rows:?}");
    // Clipped at the right and the bottom edge: only the rows on screen.
    let rows = rows_of(|| {
        fb.blit_region(
            &source,
            Layout::Bgra,
            8,
            4,
            0,
            0,
            width - 2,
            height - 2,
            8,
            4,
        )
    });
    check!(
        rows == span(height - 2, height),
        "clipped blit marked {rows:?}"
    );
    let rows = rows_of(|| fb.fill_rect(width, 10, 5, 5, RED));
    check!(
        rows.is_empty(),
        "a rect right of the screen marked {rows:?}"
    );
    let mut view = fb.view(100, 300, 50, 50);
    let rows = rows_of(|| view.fill_rect(0, 0, 10, 2, RED));
    check!(rows == span(300, 302), "a view's fill marked {rows:?}");
    let rows = rows_of(|| fb.scroll_up(16, RED));
    check!(
        rows == span(0, height),
        "scroll_up marked {} rows",
        rows.len()
    );
    let rows = rows_of(|| fb.clear(Color::rgb(0, 0, 0)));
    check!(rows == span(0, height), "clear marked {} rows", rows.len());
    Ok(())
}

fn ignores_other_buffers() -> Result<(), String> {
    let mut memory = alloc::vec![0u8; 64 * 32 * 4];
    let mut fb = Framebuffer::new(
        memory.as_mut_ptr() as usize,
        FrameBufferInfo {
            byte_len: memory.len(),
            width: 64,
            height: 32,
            pixel_format: PixelFormat::Bgr,
            bytes_per_pixel: 4,
            stride: 64,
        },
    );
    let (rows, woke) = irq::without(|| {
        screen::take_for_test();
        let (_, before) = screen::pending_for_test();
        fb.clear(RED);
        let (pending, after) = screen::pending_for_test();
        (screen::take_for_test(), pending || after != before)
    });
    check!(
        rows.is_empty() && !woke,
        "a heap buffer marked {rows:?}, woke {woke}"
    );
    Ok(())
}

fn wakes_once() -> Result<(), String> {
    let mut fb = screen_fb();
    let (woke, rows) = irq::without(|| {
        screen::take_for_test();
        let (_, before) = screen::pending_for_test();
        for row in [3, 9, 9, 20] {
            fb.write_pixel(1, row, RED);
        }
        let (pending, after) = screen::pending_for_test();
        (pending.then_some(after - before), screen::take_for_test())
    });
    check!(woke == Some(1), "four writes woke the page {woke:?} times");
    check!(rows == [3, 9, 20], "marked {rows:?}");
    Ok(())
}

/// Thousands of random rects and pixels, a few at a time, each batch
/// marking exactly the union of its rows.
fn damage_soak() -> Result<(), String> {
    let mut fb = screen_fb();
    let (_, width, height) = screen::geometry_for_test();
    let mut seed = 0x2545_f491_u32;
    let mut next = |bound: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % bound
    };
    for round in 0..3_000 {
        let mut wanted = alloc::vec![false; height];
        let mut writes = Vec::new();
        for _ in 0..1 + next(4) {
            let (x, y) = (next(width + 40), next(height + 40));
            let (w, h) = (next(64), next(48));
            writes.push((x, y, w, h));
            for row in y..(y + h).min(height) {
                wanted[row] |= x < width && w > 0;
            }
        }
        let rows = rows_of(|| {
            for &(x, y, w, h) in &writes {
                if w == 1 && h == 1 {
                    fb.write_pixel(x, y, RED);
                } else {
                    fb.fill_rect(x, y, w, h, RED);
                }
            }
        });
        let wanted: Vec<usize> = (0..height).filter(|&row| wanted[row]).collect();
        check!(
            rows == wanted,
            "round {round}: {writes:?} marked {rows:?}, not {wanted:?}"
        );
    }
    Ok(())
}

/// Start from a clean keyboard, pointer and bus, the suite's task a
/// consumer; returns its consumer id.
fn fresh_input() -> Result<usize, String> {
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
    bus::reset();
    keyboard::reset();
    crate::input::mouse_tap::TAP.lock().reset();
    mouse::set_wheel_mode(true);
    mouse::set_bounds(1024, 768);
    irq::without(input::drain);
    bus::open(task::KERNEL_TASK).map_err(|e| format!("{e:?}"))
}

/// Push `records` and drain them, the mask closed; then every bus record.
fn feed(consumer: usize, records: &[u32]) -> Result<Vec<RawEvent>, String> {
    let pushed = irq::without(|| {
        let pushed = input::push_for_test(records);
        input::drain();
        pushed
    });
    check!(pushed, "{} records did not fit", records.len());
    let mut out = Vec::new();
    bus::drain(consumer, task::KERNEL_TASK, usize::MAX, &mut out).map_err(|e| format!("{e:?}"))?;
    Ok(out)
}

/// `(kind, code, value)` of the records of `kinds`.
fn shape(records: &[RawEvent], kinds: &[u8]) -> Vec<(u8, u16, i32)> {
    records
        .iter()
        .filter(|r| kinds.contains(&r.kind))
        .map(|r| (r.kind, r.code, r.value))
        .collect()
}

fn key(byte: u32) -> u32 {
    input::record(input::KEYBOARD, byte)
}

fn mouse_byte(byte: u32) -> u32 {
    input::record(input::MOUSE, byte)
}

fn place(x: u32, y: u32) -> u32 {
    input::record(input::POINTER, x | y << 12)
}

fn finish() {
    bus::reset();
    keyboard::reset();
}

fn keys_reach_the_bus() -> Result<(), String> {
    let consumer = fresh_input()?;
    // A down and up, then the extended Up arrow down and up.
    let records = feed(
        consumer,
        &[
            key(0x1e),
            key(0x9e),
            key(0xe0),
            key(0x48),
            key(0xe0),
            key(0xc8),
        ],
    )?;
    let keys = shape(&records, &[kind::KEY]);
    let wanted = [
        (kind::KEY, 0x04, value::PRESS),
        (kind::KEY, 0x04, value::RELEASE),
        (kind::KEY, 0x52, value::PRESS),
        (kind::KEY, 0x52, value::RELEASE),
    ];
    finish();
    check!(keys == wanted, "the bus has {keys:?}");
    Ok(())
}

fn pointer_is_absolute() -> Result<(), String> {
    let consumer = fresh_input()?;
    // Somewhere else first, so the place below is a move.
    feed(consumer, &[place(1, 1)])?;
    let records = feed(
        consumer,
        &[
            place(600, 200),
            mouse_byte(0x09),
            mouse_byte(0),
            mouse_byte(0),
            mouse_byte(0),
        ],
    )?;
    let more = feed(
        consumer,
        &[
            place(600, 200),
            mouse_byte(0x08),
            mouse_byte(0),
            mouse_byte(0),
            mouse_byte(0),
        ],
    )?;
    let corner = feed(consumer, &[place(4095, 4095)])?;
    let state = mouse::state();
    finish();
    // What `inputd` makes of it (`inputmap::pointer::scale`).
    let pixel = |at: u16, pixels: i64| (i64::from(at) * (pixels - 1) / 0xFFFF) as i32;
    let shaped = shape(&records, &[kind::ABS_MOTION, kind::BUTTON]);
    check!(shaped.len() == 2, "a place and a press gave {shaped:?}");
    let (x, y) = pointer::unpack_abs(shaped[0].2);
    check!(
        shaped[0].0 == kind::ABS_MOTION && (pixel(x, 1024), pixel(y, 768)) == (600, 200),
        "the place reads as ({}, {})",
        pixel(x, 1024),
        pixel(y, 768)
    );
    check!(
        shaped[1] == (kind::BUTTON, pointer::button::LEFT, value::PRESS),
        "{shaped:?}"
    );
    // The same place again, then the release.
    let shaped = shape(&more, &[kind::ABS_MOTION, kind::BUTTON]);
    let again = shape(&records, &[kind::ABS_MOTION]);
    check!(
        shaped.len() == 2
            && shaped[0] == again[0]
            && shaped[1] == (kind::BUTTON, pointer::button::LEFT, value::RELEASE),
        "{shaped:?}"
    );
    let shaped = shape(&corner, &[kind::ABS_MOTION]);
    check!(
        shaped.len() == 1 && pointer::unpack_abs(shaped[0].2) == (0xFFFF, 0xFFFF),
        "a place past the screen gave {shaped:?}"
    );
    check!(
        (state.x, state.y) == (1023, 767),
        "the kernel's pointer is at ({}, {})",
        state.x,
        state.y
    );
    Ok(())
}

fn refuses_bad_records() -> Result<(), String> {
    let consumer = fresh_input()?;
    let (_, refused, _) = input::counts_for_test();
    let records = feed(
        consumer,
        &[
            input::record(3, 0x1e),
            key(0x1ff),
            mouse_byte(0x100),
            0xffff_ffff,
        ],
    )?;
    let (_, after, _) = input::counts_for_test();
    finish();
    check!(after - refused == 4, "refused {} of 4", after - refused);
    check!(
        records.is_empty(),
        "refused records reached the bus: {records:?}"
    );
    Ok(())
}

fn loss_releases_keys() -> Result<(), String> {
    let consumer = fresh_input()?;
    feed(consumer, &[key(0x1e)])?;
    let (_, _, losses) = input::counts_for_test();
    let too_many = alloc::vec![key(0); input::SLOTS + 1];
    // Nothing passes a loss the kernel has not taken; a key after it stays.
    let (fitted, frozen, taken) = irq::without(|| {
        let fitted = input::push_for_test(&too_many);
        (fitted, input::push_for_test(&[key(0x30)]), input::drain())
    });
    let mut out = Vec::new();
    bus::drain(consumer, task::KERNEL_TASK, usize::MAX, &mut out).map_err(|e| format!("{e:?}"))?;
    out.extend(feed(consumer, &[key(0x30)])?);
    let (_, _, after) = input::counts_for_test();
    finish();
    check!(
        !fitted && !frozen && taken == 0,
        "past the ring: fitted {fitted}, then {frozen}, took {taken}"
    );
    check!(after == losses + 1, "losses went {losses} -> {after}");
    let keys = shape(&out, &[kind::KEY]);
    let b_down = (kind::KEY, 0x05, value::PRESS);
    check!(
        keys == [(kind::KEY, 0x04, value::RELEASE), b_down],
        "after the loss: {keys:?}"
    );
    Ok(())
}

fn lying_head_is_bounded() -> Result<(), String> {
    let consumer = fresh_input()?;
    // Slots of a key, so a drain that read them would show.
    feed(consumer, &vec![key(0x1e); input::SLOTS])?;
    feed(consumer, &[key(0x9e)])?;
    let (_, _, losses) = input::counts_for_test();
    let (ahead, behind) = irq::without(|| {
        input::bump_head_for_test(3 * input::SLOTS as u32);
        let ahead = [input::drain(), input::drain()];
        // A head behind the tail reads as billions waiting.
        input::bump_head_for_test(u32::MAX);
        (ahead, input::drain())
    });
    let (_, _, after) = input::counts_for_test();
    let pending = input::pending();
    let mut out = Vec::new();
    bus::drain(consumer, task::KERNEL_TASK, usize::MAX, &mut out).map_err(|e| format!("{e:?}"))?;
    finish();
    // Nothing read, a loss each, the tail at the head at once.
    check!(
        ahead == [0, 0] && behind == 0,
        "drains took {ahead:?} then {behind}"
    );
    check!(after == losses + 2, "losses went {losses} -> {after}");
    check!(!pending, "records still pending");
    let keys = shape(&out, &[kind::KEY]);
    check!(keys.is_empty(), "the lie delivered {} keys", keys.len());
    Ok(())
}

fn sleep_wakes_on_records() -> Result<(), String> {
    fresh_input()?;
    let slept = irq::without(|| {
        input::push_for_test(&[key(0)]);
        let started = crate::arch::time::monotonic_ns();
        input::sleep(10_000_000_000);
        let slept = crate::arch::time::monotonic_ns() - started;
        input::drain();
        slept
    });
    let started = crate::arch::time::monotonic_ns();
    input::sleep(2_000_000);
    let idle = crate::arch::time::monotonic_ns() - started;
    finish();
    check!(
        slept < 100_000_000,
        "a sleep with records waiting took {slept} ns"
    );
    check!(idle >= 1_000_000, "an idle 2 ms sleep took {idle} ns");
    Ok(())
}

/// 100,000 records in batches: every one taken, none lost, the keyboard
/// balanced, the pointer where the last place put it.
fn input_soak() -> Result<(), String> {
    let consumer = fresh_input()?;
    let (taken, _, losses) = input::counts_for_test();
    let mut presses = 0usize;
    let mut out = Vec::new();
    for round in 0..1_000u32 {
        let mut batch = Vec::with_capacity(100);
        for step in 0..48 {
            batch.push(key(if step % 2 == 0 { 0x1e } else { 0x9e }));
        }
        for step in 0..52 {
            batch.push(place((round * 7 + step) % 1024, (round + step * 3) % 768));
        }
        out.extend(feed(consumer, &batch)?);
        presses += shape(&out, &[kind::KEY])
            .iter()
            .filter(|k| k.2 == value::PRESS)
            .count();
        out.clear();
    }
    let (after, _, lost) = input::counts_for_test();
    let state = mouse::state();
    finish();
    check!(after - taken == 100_000, "took {} records", after - taken);
    check!(lost == losses, "{} losses", lost - losses);
    check!(presses == 24_000, "{presses} presses on the bus");
    let last = ((999 * 7 + 51) % 1024, (999 + 51 * 3) % 768);
    check!(
        (state.x, state.y) == last,
        "pointer at ({}, {})",
        state.x,
        state.y
    );
    Ok(())
}
