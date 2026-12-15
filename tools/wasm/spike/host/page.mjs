// The page-only half of the spike: can the kernel's framebuffer reach a
// canvas without another copy, and what does the copy cost if not?

function time(frames, f) {
  const t = [];
  for (let i = 0; i < frames; i++) {
    const t0 = performance.now();
    f();
    t.push(performance.now() - t0);
  }
  t.sort((a, b) => a - b);
  return Math.round(t[Math.floor(t.length / 2)] * 1000) / 1000;
}

export function blit(memory, offset) {
  const out = { cross_origin_isolated: globalThis.crossOriginIsolated === true };
  for (const [w, h] of [[1920, 1080], [2560, 1440]]) {
    const canvas = Object.assign(document.createElement("canvas"), { width: w, height: h });
    document.body.append(canvas);
    const ctx = canvas.getContext("2d");
    const shared = new Uint8ClampedArray(memory.buffer, offset, w * h * 4);
    shared.fill(0x80);
    const r = {};
    try {
      ctx.putImageData(new ImageData(shared, w, h), 0, 0);
      r.image_data_accepts_shared_memory = true;
    } catch (e) {
      r.image_data_accepts_shared_memory = false;
      r.refusal = String(e).slice(0, 120);
    }
    const local = new Uint8ClampedArray(w * h * 4);
    const image = new ImageData(local, w, h);
    r.copy_out_of_shared_ms = time(40, () => local.set(shared));
    r.put_image_data_ms = time(40, () => ctx.putImageData(image, 0, 0));
    r.copy_and_put_400x300_ms = time(40, () => {
      for (let y = 100; y < 400; y++) local.set(shared.subarray((y * w + 100) * 4, (y * w + 500) * 4), (y * w + 100) * 4);
      ctx.putImageData(image, 0, 0, 100, 100, 400, 300);
    });
    out[`${w}x${h}`] = r;
    canvas.remove();
  }
  return out;
}

// Chrome's whole-page memory measure, which waits for a collection; give up
// after 25 seconds.
export async function memoryMb() {
  if (!performance.measureUserAgentSpecificMemory) return null;
  // Some embedded browsers expose the function and then refuse the call.
  const limit = new Promise((r) => setTimeout(() => r(null), 25000));
  const m = await Promise.race([performance.measureUserAgentSpecificMemory(), limit]).catch(() => null);
  return m ? m.bytes / 1048576 : null;
}
