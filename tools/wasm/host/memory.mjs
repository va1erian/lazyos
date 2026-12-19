// The page's memory as the operating system counts it (stage WA5,
// `tools/wasm/perf.py`): every process of the browser the harness started
// (its first process, what descends from it, and whatever names its
// profile), each one's private resident bytes (pages only it holds, in
// RAM: what the page costs the machine) and private committed bytes (what
// it reserved and may touch). The kernel's 1 GiB shared memory and each
// program's are committed lazily or reserved: the resident figure is the
// one to read. Works for any page, the QEMU bundle's too.
//
// Windows reads the performance counters (`Win32_PerfFormattedData_PerfProc_Process`),
// Linux `/proc/<pid>/smaps_rollup`; elsewhere `null`.

import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";

const WINDOWS = `
$root = [int]$env:LAZYOS_ROOT_PID
$profile = $env:LAZYOS_PROFILE
$all = Get-CimInstance Win32_Process
$ids = New-Object 'System.Collections.Generic.HashSet[int]'
foreach ($p in $all) { if ($p.ProcessId -eq $root -or ($p.CommandLine -and $profile -and $p.CommandLine.Contains($profile))) { [void]$ids.Add([int]$p.ProcessId) } }
do {
  $grew = $false
  foreach ($p in $all) { if ($ids.Contains([int]$p.ParentProcessId) -and $ids.Add([int]$p.ProcessId)) { $grew = $true } }
} while ($grew)
Get-CimInstance Win32_PerfFormattedData_PerfProc_Process |
  Where-Object { $ids.Contains([int]$_.IDProcess) } |
  ForEach-Object { [pscustomobject]@{ pid = [int]$_.IDProcess; name = $_.Name; resident = [int64]$_.WorkingSetPrivate; committed = [int64]$_.PrivateBytes } } |
  ConvertTo-Json -Compress
`;

/** Each process of the tree under `pid` (and naming `profile`) on Windows. */
function windowsProcesses(pid, profile) {
  const out = execFileSync("powershell", ["-NoProfile", "-Command", WINDOWS], {
    env: { ...process.env, LAZYOS_ROOT_PID: String(pid), LAZYOS_PROFILE: profile || "" },
    encoding: "utf8",
    timeout: 60_000,
  }).trim();
  if (!out) return [];
  const parsed = JSON.parse(out);
  return Array.isArray(parsed) ? parsed : [parsed];
}

/** The same on Linux, from `/proc`. */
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
  return [...named].flatMap((id) => {
    try {
      const rollup = readFileSync(`/proc/${id}/smaps_rollup`, "utf8");
      const status = readFileSync(`/proc/${id}/status`, "utf8");
      return [{
        pid: id,
        name: (/^Name:\s+(.*)$/m.exec(status) || [0, "?"])[1],
        resident: field(rollup, "Private_Clean") + field(rollup, "Private_Dirty"),
        committed: field(status, "VmData"),
      }];
    } catch {
      return [];
    }
  });
}

/** The browser's processes and their totals, or null where not known. */
export function sample(pid, profile) {
  let processes;
  try {
    if (process.platform === "win32") processes = windowsProcesses(pid, profile);
    else if (process.platform === "linux") processes = linuxProcesses(pid, profile);
    else return null;
  } catch (error) {
    return { error: String(error.message || error) };
  }
  const total = (key) => processes.reduce((sum, item) => sum + item[key], 0);
  const largest = processes.reduce((top, item) => (top === null || item.resident > top.resident ? item : top), null);
  return {
    processes: processes.length,
    resident: total("resident"),
    committed: total("committed"),
    largest,
  };
}
