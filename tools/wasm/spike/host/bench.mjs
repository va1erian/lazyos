// The WA0a cases (docs/arch-abstraction-plan.md, section 5.3): each returns
// plain data; `runAll` collects them into one report.

import { boot, spawn, stats, sleep, now } from "./rig.mjs";

const NOP = 0, NOP_JS = 1, NOP_NOLOCK = 2, PING = 3, PONG = 4, COPY_IN = 5, COPY_OUT = 6;
const PRESENT = 7, PRESENT_RECT = 8, COMPOSE = 9, SPIN = 10, BLOCK = 11, LOOP = 12, KILL = 13;
const GETTID = 14, BAD_COPY = 15, PATTERN = 16, KILL_RANGE = 17;
const USER = 1, KERNEL = 2;

async function run(m, args) {
  const t = spawn(m, args);
  const r = await t.done;
  await t.gone;
  if (r.error) throw new Error(r.error);
  return r;
}

const timed = async (m, args) => stats((await run(m, args)).samples);

// Kill `victim` from a fresh task; resolves with how the kernel caught it
// and when the victim was really gone, on the shared clock.
async function kill(m, victim) {
  const killer = await run(m, [KILL, 0, 0, victim.task, 0]);
  const caught = killer.value;
  let goneAt;
  if (caught === USER) goneAt = (await victim.terminated).goneAt;
  else if (caught === KERNEL) goneAt = (await victim.exited).at;
  else throw new Error(`task ${victim.task} was already gone`);
  await victim.gone;
  return { caught, ms: goneAt === null ? null : goneAt - killer.startedAt };
}

async function correctness(m) {
  const ids = await Promise.all([0, 1, 2].map(async () => {
    const t = spawn(m, [GETTID, 0, 0, 0, 0]);
    const r = await t.done;
    await t.gone;
    return r.value === t.task;
  }));
  let sum = 0;
  for (let i = 0; i < 4096; i++) sum += i % 251;
  return {
    identity_is_per_instance: ids.every(Boolean),
    out_of_range_copy_refused: (await run(m, [BAD_COPY, 0, 0, 0, 0])).value === -14,
    presented_bytes_arrive: (await run(m, [PATTERN, 0, 0, 0, 0])).value === sum,
  };
}

async function gate(m) {
  const out = {
    direct_ns: await timed(m, [NOP, 200, 100000, 0, 0]),
    through_javascript_ns: await timed(m, [NOP_JS, 200, 100000, 0, 0]),
    without_entry_lock_ns: await timed(m, [NOP_NOLOCK, 200, 100000, 0, 0]),
  };
  const four = await Promise.all([0, 1, 2, 3].map(() => timed(m, [NOP, 100, 50000, 0, 0])));
  out.four_tasks_contending_ns = four.map((s) => s.median);
  return out;
}

async function wake(m) {
  const server = spawn(m, [PONG, 0, 0, 0, 1]);
  await server.ready;
  const round_trip_ns = await timed(m, [PING, 300, 200, 0, 1]);
  const killed = await kill(m, server);
  return { round_trip_ns, server_killed: killed };
}

async function copies(m) {
  const out = {};
  for (const len of [64, 4096, 65536, 1 << 20]) {
    const per = Math.max(20, Math.min(20000, Math.floor(4e8 / len / 50)));
    out[len] = {
      in_wasm_ns: (await timed(m, [COPY_IN, 60, per, len, 0])).median,
      in_javascript_ns: (await timed(m, [COPY_IN, 60, per, len, 1])).median,
      out_wasm_ns: (await timed(m, [COPY_OUT, 60, per, len, 0])).median,
      out_javascript_ns: (await timed(m, [COPY_OUT, 60, per, len, 1])).median,
    };
  }
  return out;
}

async function surfaces(m) {
  const out = {};
  for (const [w, h] of [[1920, 1080], [2560, 1440]]) {
    const ms = (s) => ({ median_ms: Math.round(s.median / 1e3) / 1e3, p99_ms: Math.round(s.p99 / 1e3) / 1e3 });
    out[`${w}x${h}`] = {
      present_full: ms(await timed(m, [PRESENT, 60, 5, w, h])),
      present_400x300_rect: ms(await timed(m, [PRESENT_RECT, 60, 200, w, h])),
      compose_in_kernel: ms(await timed(m, [COMPOSE, 60, 5, w * h * 4, 0])),
    };
  }
  return out;
}

async function kills(m, rounds) {
  const out = { spinning_in_program: [], blocked_in_receive: [], looping_on_syscalls: [] };
  for (let i = 0; i < rounds; i++) {
    for (const [name, mode] of [["spinning_in_program", SPIN], ["blocked_in_receive", BLOCK], ["looping_on_syscalls", LOOP]]) {
      const victim = spawn(m, [mode, 0, 0, 40, 0]);
      await victim.ready;
      await sleep(5);
      out[name].push(await kill(m, victim));
    }
  }
  const summary = {};
  for (const [name, runs] of Object.entries(out)) {
    const ms = runs.map((r) => r.ms).filter((x) => x !== null).sort((x, y) => x - y);
    const r2 = (x) => (x === undefined ? null : Math.round(x * 100) / 100);
    summary[name] = {
      caught_in_program: runs.filter((r) => r.caught === USER).length,
      caught_in_kernel: runs.filter((r) => r.caught === KERNEL).length,
      worker_not_ended_within_2s: runs.length - ms.length,
      median_ms: r2(ms[Math.floor(ms.length / 2)]), max_ms: r2(ms[ms.length - 1]),
    };
  }
  // A task marked killed must park at the gate, not enter.
  const parked = spawn(m, [LOOP, 0, 0, 0, 0]);
  await parked.ready;
  await sleep(20);
  // The swap only lands while the task is between two syscalls.
  let marked = false;
  for (let i = 0; i < 1e7 && !marked; i++) marked = m.k0.k_force_killed(parked.task) === 1;
  await sleep(20);
  const before = m.entries(parked.task);
  await sleep(100);
  summary.killed_task_stays_out = marked && m.entries(parked.task) === before && before > 0;
  await parked.terminate();
  // The kernel must still work: nothing was left holding the entry lock.
  summary.kernel_alive_after = (await run(m, [NOP, 1, 1000, 0, 0])).value === 1;
  summary.reaped = m.reaped();
  return summary;
}

// Start tasks one at a time, each blocked in a receive, until `limit` or the
// first one the engine refuses; report the cost along the way.
async function scale(m, limit) {
  // Resident memory on Node and Bun; in a page, whatever the host passed in.
  const memory = m.memoryMb ?? (async () => (globalThis.process?.memoryUsage ? process.memoryUsage().rss / 1048576 : null));
  const out = { asked: limit, spawn_ms_at: {} };
  const before = await memory();
  const t0 = now();
  const tasks = [];
  while (tasks.length < limit) {
    const t = spawn(m, [BLOCK, 0, 0, 41, 0]);
    try {
      await t.ready;
    } catch (e) {
      out.refused_after = tasks.length;
      out.refusal = String(e.message || e).slice(0, 120);
      break;
    }
    tasks.push(t);
    if ([64, 128, 256, 512].includes(tasks.length)) out.spawn_ms_at[tasks.length] = Math.round(now() - t0);
  }
  out.running = tasks.length;
  out.ms_per_task = Math.round(((now() - t0) / tasks.length) * 100) / 100;
  await sleep(200);
  const after = await memory();
  out.mb_per_task = before === null || after === null ? null : Math.round(((after - before) / tasks.length) * 100) / 100;
  // One task kills them all: they are consecutive task numbers.
  if (tasks.length) {
    const killer = await run(m, [KILL_RANGE, 0, 0, tasks[0].task, tasks[tasks.length - 1].task]);
    out.killed = killer.value;
    await Promise.all(tasks.map((t) => Promise.race([t.exited, t.terminated]).then(() => t.gone)));
  }
  out.kernel_alive_after = (await run(m, [NOP, 1, 1000, 0, 0])).value === 1;
  return out;
}

export async function runAll(log = () => {}, limit = 512, rounds = 10, page = {}) {
  const m = Object.assign(await boot(), page);
  const report = { multi_memory: m.helper !== null };
  for (const [name, fn] of [["correctness", correctness], ["gate", gate], ["wake", wake], ["copies", copies],
    ["surfaces", surfaces], ["kills", (mm) => kills(mm, rounds)], ["scale", (mm) => scale(mm, limit)]]) {
    log(`running ${name}`);
    report[name] = await fn(m);
  }
  report.tasks_used = m.next - 1;
  report.kernel = { memory: m.kmem, framebuffer: m.layout.framebuffer };
  return report;
}
