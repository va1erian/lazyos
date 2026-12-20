# Dyon on LazyOS: feasibility assessment

_Target: [dyon 0.51.3](https://crates.io/crates/dyon). Outcome: not adopted. LazyOS scripting is Rhai ([`rhai-plan.md`](rhai-plan.md), [`rhai/index.md`](rhai/index.md))._

## Question

Could a scripting language based on [Dyon](https://github.com/PistonDevelopers/dyon)
run on LazyOS?

## What Dyon is

A dynamically typed scripting language written in Rust. Numbers are `f64`;
values include arrays, objects, booleans, options/results, 4D vectors and
matrices; it supports functions, closures, loops, a lifetime/mutability checker,
`go`/`in` coroutines, and dynamic module loading.

Facts checked against the crate:

- `dyon` 0.51.3, MIT/Apache-2.0.
- Runtime dependencies: `lazy_static`, `piston_meta` (its parser), `range`,
  `read_color`, `read_token`, `vecmath`, `advancedresearch-tree_mem_sort`;
  optional `rand`, `tokio`/`reqwest`.
- Default features: `debug_lookup`, `dynload`, `file`, `http` (pulls
  `reqwest`), `rand`, `stdio`, `threading`.
- No `no_std` feature, and the dependency set is `std`-oriented
  (collections, threads, time, I/O).

## Options

- **Port Dyon and its dependencies to `no_std` + `alloc`.** Possible in
  principle (pure Rust), but it means forking `dyon`, `piston_meta`,
  `lazy_static` and `vecmath`, replacing `std` collections, I/O, threads and
  time, and providing `f64` math through `libm`. Upstream does not target
  `no_std`, so the fork would need keeping in sync.
- **Run it as a `std` program through the Linux ABI personality.** A
  static-musl `std` program runs on LazyOS today, so Dyon could be built that
  way, with default features trimmed (no `http`, no `dynload`). This was not
  pursued: Rhai already covers the scripting need and integrates with
  Messenger (`libs/rhai-lazy`).
- **Run Dyon on the host and drive LazyOS over QMP.** Easy, but the
  interpreter would not run in the OS.

## Outcome

LazyOS picked Rhai for scripting. Dyon stays a possible `std` program if its
semantics are ever wanted specifically.
