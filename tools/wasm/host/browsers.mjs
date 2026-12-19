// Where the harnesses find a browser to drive (`browser.mjs` for the
// native page, `try_page.mjs` for the `/try/` bundle).

import { existsSync } from "node:fs";

/** Where each browser is commonly installed, per platform; `chrome` (the
 * default) takes an Edge when no Chrome is found, as before. */
const BROWSERS = {
  chrome: {
    win32: [
      "C:/Program Files/Google/Chrome/Application/chrome.exe",
      "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
    ],
    linux: ["/usr/bin/google-chrome", "/usr/bin/google-chrome-stable", "/usr/bin/chromium", "/usr/bin/chromium-browser"],
    darwin: ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"],
  },
  edge: {
    win32: [
      "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
      "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
    ],
    linux: ["/usr/bin/microsoft-edge", "/usr/bin/microsoft-edge-stable"],
    darwin: ["/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
  },
  firefox: {
    win32: ["C:/Program Files/Mozilla Firefox/firefox.exe", "C:/Program Files (x86)/Mozilla Firefox/firefox.exe"],
    linux: ["/usr/bin/firefox", "/usr/lib/firefox/firefox", "/snap/bin/firefox"],
    darwin: ["/Applications/Firefox.app/Contents/MacOS/firefox"],
  },
};

/** The browser to drive: `given`, else the first installed one of
 * `kind`. */
export function findBrowser(kind, given) {
  if (given) return given;
  const kinds = kind === "chrome" ? ["chrome", "edge"] : [kind];
  const found = kinds.flatMap((name) => BROWSERS[name][process.platform] || []).find((path) => existsSync(path));
  if (!found) throw new Error(`no ${kind} found: pass --browser`);
  return found;
}
