// The page's memory as the operating system counts it (stage WA5,
// `tools/wasm/perf.py`): every process of the browser the harness started
// (its first process, what descends from it, and whatever names its
// profile), each one's private resident bytes (pages only it holds, in
// RAM: what the page costs the machine) and private committed bytes (what
// it reserved and may touch). The kernel's 1 GiB shared memory and each
// program's are committed lazily or reserved: the resident figure is the
// one to read. Works for any page, the QEMU bundle's too.
//
// Windows reads the raw performance counters (`Win32_PerfRawData_PerfProc_Process`;
// the formatted class is refreshed lazily and missed new processes), Linux
// `/proc/<pid>/smaps_rollup`; elsewhere `null`. The sample says how many
// processes the tree had and how many were counted. A process older than
// the parent it names is left out: Windows reuses a dead parent's id. It runs as a child
// process the harness awaits, so its event loop keeps serving the page.

import { execFile } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { promisify } from "node:util";

const WINDOWS = `
$root = [int]$env:LAZYOS_ROOT_PID
$named = $env:LAZYOS_PROFILE
$all = Get-CimInstance Win32_Process
$ids = New-Object 'System.Collections.Generic.HashSet[int]'
foreach ($p in $all) { if ($p.ProcessId -eq $root -or ($p.CommandLine -and $named -and $p.CommandLine.Contains($named))) { [void]$ids.Add([int]$p.ProcessId) } }
$born = @{}
foreach ($p in $all) { $born[[int]$p.ProcessId] = $p.CreationDate }
# Windows keeps a dead parent's id, and may give it to a new process: a
# "child" older than its parent is someone else's (the user's own browser).
do {
  $grew = $false
  foreach ($p in $all) {
    $parent = [int]$p.ParentProcessId
    if ($ids.Contains($parent) -and $p.CreationDate -ge $born[$parent] -and $ids.Add([int]$p.ProcessId)) { $grew = $true }
  }
} while ($grew)
$rows = @(Get-CimInstance Win32_PerfRawData_PerfProc_Process |
  Where-Object { $ids.Contains([int]$_.IDProcess) } |
  ForEach-Object { [pscustomobject]@{ pid = [int]$_.IDProcess; name = $_.Name; resident = [int64]$_.WorkingSetPrivate; committed = [int64]$_.PrivateBytes } })
[pscustomobject]@{ tree = $ids.Count; rows = $rows } | ConvertTo-Json -Compress -Depth 4
`;

/** The tree under `pid` (and naming `profile`) on Windows: its size and
 * each process counted. */
async function windowsProcesses(pid, profile) {
  const { stdout } = await promisify(execFile)("powershell", ["-NoProfile", "-Command", WINDOWS], {
    env: { ...process.env, LAZYOS_ROOT_PID: String(pid), LAZYOS_PROFILE: profile || "" },
    encoding: "utf8",
    timeout: 60_000,
  });
  const parsed = JSON.parse(stdout.trim());
  const rows = parsed.rows === null || parsed.rows === undefined ? [] : parsed.rows;
  const processes = Array.isArray(rows) ? rows : [rows];
  if (!Number.isInteger(parsed.tree) || parsed.tree < 0) throw new Error(`memory: no process count: ${stdout.trim().slice(0, 200)}`);
  for (const row of processes) {
    const bytes = (n) => Number.isFinite(n) && n >= 0;
    if (!(row && bytes(row.resident) && bytes(row.committed))) {
      throw new Error(`memory: a process without its counters: ${JSON.stringify(row).slice(0, 200)}`);
    }
  }
  return { tree: parsed.tree, processes };
}

/** The same on Linux, from `/proc`. A process gone meanwhile is left out
 * of both counts; one that cannot be read is counted in the tree only, so
 * the sample says it was missed. */
function linuxProcesses(pid, profile) {
  const parents = new Map();
  const named = new Set([pid]);
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const stat = readFileSync(`/proc/${entry}/stat`, "utf8");
      parents.set(Number(entry), Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]));
      if (profile && readFileSync(`/proc/${entry}/cmdline`, "utf8").includes(profile)) named.add(Number(entry));
    } catch {
      // Gone meanwhile.
    }
  }
  for (let grew = true; grew; ) {
    grew = false;
    for (const [child, parent] of parents) {
      if (named.has(parent) && !named.has(child)) {
        named.add(child);
        grew = true;
      }
    }
  }
  const field = (text, name) => Number((new RegExp(`^${name}:\\s+(\\d+) kB`, "m").exec(text) || [0, 0])[1]) * 1024;
  let gone = 0;
  const processes = [...named].flatMap((id) => {
    try {
      const rollup = readFileSync(`/proc/${id}/smaps_rollup`, "utf8");
      const status = readFileSync(`/proc/${id}/status`, "utf8");
      return [{
        pid: id,
        name: (/^Name:\s+(.*)$/m.exec(status) || [0, "?"])[1],
        resident: field(rollup, "Private_Clean") + field(rollup, "Private_Dirty"),
        committed: field(status, "VmData"),
      }];
    } catch (error) {
      if (error.code === "ENOENT" || error.code === "ESRCH") gone += 1;
      return [];
    }
  });
  return { tree: named.size - gone, processes };
}

/** The browser's processes and their totals, or null where not known. */
export async function sample(pid, profile) {
  let tree;
  let processes;
  try {
    if (process.platform === "win32") ({ tree, processes } = await windowsProcesses(pid, profile));
    else if (process.platform === "linux") ({ tree, processes } = linuxProcesses(pid, profile));
    else return null;
  } catch (error) {
    return { error: String(error.message || error) };
  }
  const total = (key) => processes.reduce((sum, item) => sum + item[key], 0);
  const largest = processes.reduce((top, item) => (top === null || item.resident > top.resident ? item : top), null);
  return {
    tree,
    processes: processes.length,
    resident: total("resident"),
    committed: total("committed"),
    largest,
  };
}
