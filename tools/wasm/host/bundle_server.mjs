// The `/try/` bundle served to a headless browser (`try_page.mjs`): an
// unpacked copy of it, on 127.0.0.1 only, cross-origin isolated (COOP/COEP,
// as its nginx and its service worker do), nothing outside it.

import { createServer } from "node:http";
import { existsSync, readFileSync, realpathSync, statSync } from "node:fs";
import { extname, relative, resolve, sep } from "node:path";

// The page asks for these three; the bundle holds them gzipped, and its
// nginx serves them with `Content-Encoding: gzip`, as this does.
const GZIPPED = new Set(["out.js", "qemu-system-x86_64.wasm", "qemu-system-x86_64.data"]);
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".wasm": "application/wasm",
};

/** The bundle's file a request path names, or null: nothing outside it,
 * through `..` or a link. */
export function servable(bundle, urlPath) {
  let wanted;
  try {
    wanted = resolve(bundle, "." + decodeURIComponent(urlPath));
  } catch {
    return null;
  }
  const rel = relative(bundle, wanted);
  if (rel === "" || rel.startsWith("..") || rel.split(sep).includes("..")) return null;
  const name = rel.split(sep).pop();
  const file = GZIPPED.has(name) ? `${wanted}.gz` : wanted;
  if (!existsSync(file) || !statSync(file).isFile()) return null;
  const real = relative(realpathSync(bundle), realpathSync(file));
  if (real.startsWith("..") || real.split(sep).includes("..")) return null;
  return { file, gzipped: GZIPPED.has(name), name };
}

/** The server, listening on a free port of 127.0.0.1. */
export function serve(bundle) {
  const server = createServer((request, response) => {
    const found = servable(bundle, new URL(request.url, "http://localhost").pathname);
    if (found === null) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, {
      "Content-Type": MIME[extname(found.name)] || "application/octet-stream",
      ...(found.gzipped ? { "Content-Encoding": "gzip" } : {}),
      "Cross-Origin-Opener-Policy": "same-origin",
      "Cross-Origin-Embedder-Policy": "require-corp",
      "Cross-Origin-Resource-Policy": "same-origin",
      "Cache-Control": "no-store",
    });
    response.end(readFileSync(found.file));
  });
  return new Promise((done) => server.listen(0, "127.0.0.1", () => done(server)));
}
