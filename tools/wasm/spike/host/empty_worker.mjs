// A Worker that does nothing: the baseline for per-task memory.
try {
  const { parentPort } = await import("node:worker_threads");
  parentPort.on("message", () => {});
  parentPort.postMessage("up");
} catch {
  onmessage = () => {};
  postMessage("up");
}
