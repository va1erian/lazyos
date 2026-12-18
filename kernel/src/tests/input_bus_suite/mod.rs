//! The raw input event bus: HID translation, per-consumer rings, the
//! `input.raw` capability gate, and the syscall front end
//! (`docs/input-plan.md`, phase I0), and pointer records with tail merging
//! (`docs/usb-hid-plan.md`, phase P0).

use super::*;
use crate::input::bus::{self, kind, RawEvent, RING_CAP};
use crate::input::hid::{Set1Decoder, Step};

mod console;
mod gamepad;
mod hid_table;
mod lost_release;
mod pointer;
mod pointer_stress;
mod ps2_intake;
mod ring;
mod source;
mod source_priority;
mod source_records;
mod source_stress;
mod source_table;
mod stress;
mod syscall;

/// Reset every piece of global state the bus tests share.
fn fresh() {
    bus::reset();
    crate::input::keyboard::reset();
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    crate::ipc::credentials::reset_for_task(task::KERNEL_TASK);
}

/// A live scratch task slot (each is a distinct consumer owner).
fn scratch() -> Result<usize, String> {
    task::spawn_fork().map_err(to_string)
}

/// Drain every record `owner` has, in batches of `batch`.
fn drain_all(owner: usize, batch: usize) -> Result<Vec<RawEvent>, String> {
    let id = bus::consumer_of(owner).ok_or("no consumer")?;
    let mut out = Vec::new();
    loop {
        let before = out.len();
        bus::drain(id, owner, batch, &mut out).map_err(|e| format!("{e:?}"))?;
        if out.len() == before {
            return Ok(out);
        }
    }
}

/// Check `records` continue a gapless sequence from `expected`: a `Dropped`
/// marker's `seq` is the first lost number and its `value` the span it covers.
/// Returns `(next expected seq, events lost)`.
fn gapless(records: &[RawEvent], mut expected: u64) -> Result<(u64, u64), String> {
    let mut lost = 0u64;
    for record in records {
        check!(
            record.seq == expected,
            "seq {} where {expected} was due",
            record.seq
        );
        if record.kind == kind::DROPPED {
            check!(record.value > 0, "empty Dropped marker at {}", record.seq);
            expected += record.value as u64;
            lost += record.value as u64;
        } else {
            expected += 1;
        }
    }
    Ok((expected, lost))
}

pub(super) const CASES: &[(&str, Test)] = &[
    ("input_hid_table_round_trips", hid_table::table_round_trips),
    ("input_hid_known_keys", hid_table::known_keys),
    (
        "input_hid_printscreen_and_pause",
        hid_table::printscreen_and_pause,
    ),
    (
        "input_hid_unknown_and_recovery",
        hid_table::unknown_and_recovery,
    ),
    ("input_bus_order_and_fields", ring::order_and_fields),
    ("input_bus_ring_wraparound", ring::wraparound),
    ("input_bus_overflow_marker", ring::overflow_marker),
    (
        "input_bus_marker_accumulates_and_resets",
        ring::marker_resets,
    ),
    (
        "input_bus_consumers_independent",
        ring::consumers_independent,
    ),
    ("input_bus_dead_owner_reclaimed", ring::dead_owner_reclaimed),
    ("input_raw_typematic_suppressed", ring::typematic_suppressed),
    (
        "input_raw_stale_repress_releases_first",
        lost_release::stale_repress_releases_first,
    ),
    (
        "input_raw_stale_boundary_and_normal_release",
        lost_release::boundary_and_normal_release,
    ),
    (
        "input_raw_stress_lost_releases_balance",
        lost_release::soak_lost_releases_balance,
    ),
    ("input_raw_ps2_reaches_bus", syscall::ps2_reaches_bus),
    ("input_raw_capability_gate", syscall::capability_gate),
    (
        "input_raw_drop_caps_only_removes_the_named_bits",
        syscall::drop_caps_only_removes_the_named_bits,
    ),
    (
        "input_raw_poll_bounds_and_faults",
        syscall::poll_bounds_and_faults,
    ),
    (
        "input_raw_display_owner_reports_the_compositor",
        syscall::display_owner_reports_the_compositor,
    ),
    (
        "input_raw_legacy_display_path_unchanged",
        syscall::legacy_path_unchanged,
    ),
    ("input_console_capability_gate", console::capability_gate),
    ("input_console_claim_lifecycle", console::lifecycle),
    (
        "input_console_stale_holders_hold_nothing",
        console::stale_holders_hold_nothing,
    ),
    (
        "input_console_claimed_keys_stay_off_the_terminal",
        console::claimed_keys_stay_off_the_terminal,
    ),
    ("input_console_stress_claims", console::soak_claims),
    (
        "input_ps2_fifo_order_and_capacity",
        ps2_intake::fifo_order_and_capacity,
    ),
    (
        "input_ps2_controller_bytes_collected_in_order",
        ps2_intake::controller_bytes_collected_in_order,
    ),
    (
        "input_ps2_overflow_counted_and_releases_held",
        ps2_intake::overflow_is_counted_and_releases_held_keys,
    ),
    (
        "input_ps2_stress_interrupts_off_bursts",
        ps2_intake::soak_interrupts_off_bursts_lose_nothing,
    ),
    ("input_bus_stress_no_silent_loss", stress::no_silent_loss),
    ("input_bus_stress_many_producers", stress::many_producers),
    ("input_raw_stress_scancode_storm", stress::scancode_storm),
    (
        "input_pointer_encoding_round_trips",
        pointer::encoding_round_trips,
    ),
    ("input_pointer_tail_merging", pointer::tail_merging),
    ("input_pointer_merge_boundaries", pointer::merge_boundaries),
    (
        "input_pointer_no_merge_after_drain",
        pointer::no_merge_after_drain,
    ),
    (
        "input_pointer_merge_is_all_or_nothing",
        pointer::merge_is_all_or_nothing,
    ),
    (
        "input_pointer_turns_are_not_merged",
        pointer::turns_are_not_merged,
    ),
    (
        "input_pointer_turns_merge_under_pressure",
        pointer::turns_merge_under_pressure,
    ),
    (
        "input_pointer_motion_flood_keeps_keys",
        pointer::motion_flood_keeps_keys,
    ),
    (
        "input_pointer_ps2_mouse_reaches_bus",
        pointer::ps2_mouse_reaches_bus,
    ),
    (
        "input_pointer_tap_edges_only",
        pointer::mouse_tap_edges_only,
    ),
    (
        "input_pointer_place_publishes_absolute",
        pointer::place_publishes_absolute,
    ),
    (
        "input_pointer_place_round_trips_every_pixel",
        pointer::place_round_trips_every_pixel,
    ),
    (
        "input_pointer_stress_mixed_producers",
        pointer_stress::mixed_producers,
    ),
    ("input_source_capability_gate", source::capability_gate),
    (
        "input_source_device_ids_are_stamped",
        source::device_ids_are_stamped,
    ),
    (
        "input_source_class_and_ranges_enforced",
        source::class_and_ranges_enforced,
    ),
    (
        "input_source_ownership_and_stale_ids",
        source::ownership_and_stale_ids,
    ),
    (
        "input_source_close_releases_held",
        source::close_releases_held,
    ),
    (
        "input_source_task_death_releases_held",
        source::task_death_releases_held,
    ),
    (
        "input_source_table_bound_and_reclaim",
        source::table_bound_and_reclaim,
    ),
    ("input_source_rate_limited", source::rate_limited),
    ("input_gamepad_class_and_ranges", gamepad::class_and_ranges),
    (
        "input_gamepad_device_record_from_every_class",
        gamepad::device_record_is_accepted_from_every_class,
    ),
    (
        "input_gamepad_close_releases_all_32_buttons",
        gamepad::close_releases_all_32_buttons,
    ),
    (
        "input_gamepad_close_centres_held_axes",
        gamepad::close_centres_held_axes,
    ),
    (
        "input_gamepad_axis_tail_merges_by_replacing",
        gamepad::axis_tail_merges_by_replacing,
    ),
    (
        "input_source_register_raises_driver",
        source_priority::register_raises_driver,
    ),
    (
        "input_source_closing_one_source_keeps_the_input_share",
        source_priority::closing_one_source_keeps_the_input_share,
    ),
    (
        "input_source_register_and_close_announce",
        source_records::register_and_close_announce,
    ),
    (
        "input_source_task_teardown_announces",
        source_records::task_teardown_announces,
    ),
    (
        "input_source_dead_owner_reclaim_announces",
        source_records::dead_owner_reclaim_announces,
    ),
    (
        "input_source_driver_cannot_forge_source",
        source_records::driver_cannot_forge_source,
    ),
    (
        "input_source_records_never_merge",
        source_records::source_records_never_merge,
    ),
    (
        "input_source_table_capability_gate",
        source_table::capability_gate,
    ),
    ("input_source_table_contents", source_table::contents),
    (
        "input_source_table_dead_owner_listed_until_released",
        source_table::dead_owner_stays_listed_until_released,
    ),
    (
        "input_source_table_header_cuts_the_stream",
        source_table::header_cuts_the_stream,
    ),
    (
        "input_source_table_bounds_and_faults",
        source_table::bounds_and_faults,
    ),
    (
        "input_source_priority_stress_generations",
        source_priority::priority_stress_generations,
    ),
    (
        "input_source_stress_generations",
        source_stress::generations,
    ),
    (
        "input_source_stress_many_producers",
        source_stress::many_producers,
    ),
];
