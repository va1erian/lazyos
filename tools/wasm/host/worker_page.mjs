// A kernel Worker's entry in a page (stage WA3, `port.mjs`): its first
// message names the module to run and that module's start data, kept where
// `port.mjs` reads it, before the module is imported. A page cannot hand a
// Worker its data at creation as Node's `workerData` does, and a module
// that awaited its first message at the top level and then blocked in
// `Atomics.wait` is what this avoids.

self.addEventListener(
  "message",
  (event) => {
    globalThis.lazyosWorkerData = event.data.data;
    import(event.data.entry).catch((error) => {
      // Not `port.mjs`'s `errorText`: importing it reads the start data.
      const stack = error && typeof error.stack === "string" ? error.stack : "";
      self.postMessage({ op: "trap", error: `${String(error)}\n${stack}` });
    });
  },
  { once: true },
);
