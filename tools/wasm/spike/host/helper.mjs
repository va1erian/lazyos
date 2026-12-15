// The two-memory copy helper, assembled by hand: no Rust or C compiler emits
// accesses to a second memory, and the module is nineteen instructions.
//
//   (import "k" "memory" (memory 1 65536 shared))   ;; memory 0: the kernel's
//   (import "u" "memory" (memory 1 65536 shared))   ;; memory 1: the program's
//   (func (export "copy_in")  (param kdst usrc len) memory.copy 0 1)
//   (func (export "copy_out") (param udst ksrc len) memory.copy 1 0)
//   (func (export "user_len") (result i32) memory.size 1 << 16)
//
// `user_len` is in bytes and so wraps at a full 4 GiB memory; the spike's
// programs stop at 64 MiB.

const str = (s) => [s.length, ...[...s].map((c) => c.charCodeAt(0))];
const section = (id, body) => [id, body.length, ...body];
const sharedMemory = [0x02, 0x03, 0x01, 0x80, 0x80, 0x04]; // min 1, max 65536 pages
const copy = (dst, src) => [0x00, 0x20, 0x00, 0x20, 0x01, 0x20, 0x02, 0xfc, 0x0a, dst, src, 0x0b];
const func = (body) => [body.length, ...body];

export function helperBytes() {
  const types = [0x02, 0x60, 0x03, 0x7f, 0x7f, 0x7f, 0x00, 0x60, 0x00, 0x01, 0x7f];
  const imports = [0x02, ...str("k"), ...str("memory"), ...sharedMemory, ...str("u"), ...str("memory"), ...sharedMemory];
  const funcs = [0x03, 0x00, 0x00, 0x01];
  const exports = [0x03, ...str("copy_in"), 0x00, 0x00, ...str("copy_out"), 0x00, 0x01, ...str("user_len"), 0x00, 0x02];
  const userLen = [0x00, 0x3f, 0x01, 0x41, 0x10, 0x74, 0x0b];
  const code = [0x03, ...func(copy(0, 1)), ...func(copy(1, 0)), ...func(userLen)];
  return new Uint8Array([
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    ...section(1, types), ...section(2, imports), ...section(3, funcs), ...section(7, exports), ...section(10, code),
  ]);
}
