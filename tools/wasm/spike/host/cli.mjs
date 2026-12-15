// Run the spike on Node or Bun and print its report as JSON.
import { runAll } from "./bench.mjs";

// Bun cannot end a Worker that spins, so each such kill costs two seconds.
const report = await runAll((line) => console.error(line), globalThis.Bun ? 128 : 512, globalThis.Bun ? 3 : 10);
delete report.kernel;
report.runtime = globalThis.Bun ? `bun ${Bun.version} (JavaScriptCore)` : `node ${process.version} (V8)`;
console.log(JSON.stringify(report, null, 2));
process.exit(0);
