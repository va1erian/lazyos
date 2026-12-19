// The page's fetches of the kernel and the boot volume (`page.mjs`): an
// answer that is not a success is the page's failure, named, not a 404
// page compiled as a module or copied in as a disk.

/** `response` when it is a success; else an error naming `what`. */
export function ok(response, what) {
  if (!response.ok) throw new Error(`${what}: HTTP ${response.status} ${response.statusText}`);
  return response;
}
