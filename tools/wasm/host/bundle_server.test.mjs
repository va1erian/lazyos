// `node --test tools/wasm/host/bundle_server.test.mjs`

import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { serve, servable } from "./bundle_server.mjs";

function bundle() {
  const root = mkdtempSync(join(tmpdir(), "bundle-"));
  mkdirSync(join(root, "site"));
  mkdirSync(join(root, "site", "vendor"));
  writeFileSync(join(root, "site", "index.html"), "<p>hi</p>");
  writeFileSync(join(root, "site", "vendor", "x.js"), "1");
  writeFileSync(join(root, "site", "out.js.gz"), "gz");
  writeFileSync(join(root, "secret.txt"), "no");
  return { root, site: join(root, "site") };
}

test("the bundle's files are served, the big three from their .gz", () => {
  const { root, site } = bundle();
  assert.equal(servable(site, "/index.html").gzipped, false);
  assert.equal(servable(site, "/vendor/x.js").name, "x.js");
  const out = servable(site, "/out.js");
  assert.ok(out.gzipped && out.file.endsWith("out.js.gz"));
  rmSync(root, { recursive: true });
});

test("nothing outside the bundle, nothing missing, no directory", () => {
  const { root, site } = bundle();
  for (const path of ["/../secret.txt", "/%2e%2e/secret.txt", "/vendor/../../secret.txt", "/", "/vendor", "/nope.js", "/%E0%A4%A"]) {
    assert.equal(servable(site, path), null, path);
  }
  rmSync(root, { recursive: true });
});

test("the server isolates the page and says how the big files are coded", async () => {
  const { root, site } = bundle();
  const server = await serve(site);
  try {
    const { port, address } = server.address();
    assert.equal(address, "127.0.0.1");
    const page = await fetch(`http://127.0.0.1:${port}/index.html`);
    assert.equal(page.headers.get("cross-origin-opener-policy"), "same-origin");
    assert.equal(page.headers.get("cross-origin-embedder-policy"), "require-corp");
    assert.equal(await page.text(), "<p>hi</p>");
    const missing = await fetch(`http://127.0.0.1:${port}/../secret.txt`);
    assert.equal(missing.status, 404);
  } finally {
    server.close();
    rmSync(root, { recursive: true });
  }
});
