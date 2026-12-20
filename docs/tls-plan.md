# TLS and modern web services — exploration

Status: **T0 to T3 and T5 built**: `curl`, `wget` and `fetch` fetch HTTPS pages
with verified certificates (`LAZYOS_TLS=1`, `run_demo.py --tls`, judged by
`tools/net/tls_run.py`); SNTP runs in `timed` ([`ntp-plan.md`](ntp-plan.md));
the Mail app ([`mail.md`](mail.md), `LAZYOS_MAIL=1`) covers the IMAP goal G2,
so the planned `imapc` tool (T4) was not built. The TLS stack must be
**GPLv2-compatible**, which ruled out `ring` in favour of a pure-Rust
RustCrypto provider (§3.2). It builds on the networking stages
([networking-plan.md](networking-plan.md) §10.1,
[architecture/networking.md](architecture/networking.md)).
Scope: the path from plaintext TCP to two concrete goals:

1. **G1, the web:** fetch a page over HTTPS from a modern public server (for
   example `https://www.google.com/` or `https://en.wikipedia.org/`), with the
   certificate checked properly.
2. **G2, mail:** log in to Gmail's IMAP service (`imap.gmail.com:993`) with an
   **app password**, list the mailboxes and read the headers of the newest
   messages in `INBOX`.

This is the "TLS" item of platform stage S6 stage 3
([platform-plan.md](platform-plan.md) §4.7) and the TLS non-goal of
[networking-plan.md](networking-plan.md) §12. Serving TLS (server keys held in
`keyd`), HTTP/2 and later, OAuth, and a web browser are out of scope (§11).

Related: [networking-plan.md](networking-plan.md),
[architecture/networking.md](architecture/networking.md),
[security-model.md](security-model.md) §5 and §8,
[linux-abi-plan.md](linux-abi-plan.md), [rust-std.md](rust-std.md),
[rhai-plan.md](rhai-plan.md), [packages.md](packages.md).

## 1. Summary of recommendations

| Question | Recommendation |
|---|---|
| Where TLS runs | **In the client process**, as on every other OS. No `tlsd`: a TLS service would see the plaintext of every application's traffic and parse every server's certificates in one place. `keyd` gets involved only when LazyOS *serves* TLS (§11) |
| Which programs first | **Static musl `std` programs** on the Linux personality (like `rhai`, LazyRAD and the XUI apps). They already have `std::net` over the N5 `AF_INET` shim, so a TLS client is a library choice, not an OS port. Native `no_std` tools come later, if at all (§4.3) |
| TLS library | **rustls 0.23** (TLS 1.2 and 1.3, client, Apache-2.0/MIT/ISC). Crypto provider: **`nettls-crypto`**, a small in-tree rustls provider over the pure-Rust RustCrypto crates (MIT), so the whole stack is GPLv2-compatible and needs no C compiler (§3.2) |
| Trust anchors | One PEM bundle at **`/system/etc/ssl/certs/ca-certificates.crt`**, generated at build time from a pinned Mozilla root list, and visible to Linux programs at `/etc/ssl/certs/ca-certificates.crt` (§5.2) |
| HTTP | **`ureq` 3** (blocking HTTP/1.1, rustls inside, redirects, chunked, gzip). No async runtime (§4.2). Its roots are configured explicitly from the system bundle, never its built-in `webpki-roots` (§5.2) |
| IMAP | The Mail app's IMAP core (`esmail`); implicit TLS on port 993 only; no `STARTTLS` (§6) |
| Tools | `fetch`, also installed as `curl` and `wget` with their usual options, static musl, embedded in `/system/bin` (§7) |
| OS work this needs | Name resolution for musl (`/etc/resolv.conf`), the CA bundle at `/etc/ssl`, socket receive/send timeouts in the shim, and a trustworthy wall clock (SNTP). No TLS code in the kernel (§5) |
| Verification | `tools/net/run.py --tls`: host TLS servers under a test CA, judged from what the servers recorded and the capture, including negative cases a correct client must refuse; an opt-in `--live` run against real sites (§8) |

## 2. What exists

| Piece | State | Evidence |
|---|---|---|
| TCP/UDP, DNS for native tools | built (N3): `netd` over smoltcp, `Resolve` on `stack.v1` | [architecture/networking.md](architecture/networking.md) |
| `std::net` for musl programs | built (N5): kernel `InetSock` objects pumped by `netd` | `kernel/src/ipc/inet/`, `netfix` fixture |
| Reaching the internet | QEMU user networking (slirp) NATs the guest through the host; DNS at 10.0.2.3 forwards to the host's resolver | `tools/net/run.py`; `run_demo.py --net` |
| `/etc` for Linux programs | `resolv.conf` from `netd`'s `/transient/net/resolv.conf`, `hosts` and `ssl/certs/ca-certificates.crt` from `/system/etc`, read-only | `kernel/src/process/linux/etcmap.rs` |
| musl's resolver | works through `/etc/resolv.conf`; `netfix` resolves a real name | `tools/abi/fixtures/src/netfix_names.rs` |
| Socket options | `SO_RCVTIMEO`/`SO_SNDTIMEO` honoured on `AF_INET` sockets (read, write, `accept`, `connect`) | `kernel/src/process/linux/sockopt.rs`, `kernel/src/ipc/inet/timeout.rs` |
| Sockets across threads | `CLONE_FILES` threads share the descriptor table, so a socket opened before `thread::spawn` is visible in the new thread | `kernel/src/process/linux/procctl.rs` |
| Throughput and latency | `netd` is woken by a kernel doorbell instead of its tick: a `connect` takes 0.5-1 ms on the local link; bulk TCP measures about 70 MB/s out and 130-190 MB/s in under WHPX (`tools/net/bulk.py`, `docs/perf/network.md`) | `kernel/src/ipc/inet/bell.rs`, `user/src/bin/netd/inet/flow.rs` |
| Entropy | kernel ChaCha20 pool behind Linux `getrandom` (seeded from `RDRAND` and timing) and native syscall 26 | `kernel/src/entropy.rs` |
| Wall clock | RTC read once at boot plus PIT uptime, stepped by `timed`'s SNTP client when the network is up ([ntp-plan.md](ntp-plan.md)); `clock_settime` with `CAP_SYS_TIME`. A garbage RTC falls back to 2026-01-01 | `kernel/src/wallclock.rs` |
| FPU/SIMD state | `XSAVE`/`XRSTOR` per task (x87, SSE, AVX; `CR4.OSXSAVE` and `XCR0` set at boot when the CPU has them, issue #822), `FXSAVE` otherwise; AES-NI, `PCLMULQDQ` and AVX/AVX2 code work | `kernel/src/task/fpu.rs`, `kernel/src/arch/x86_64/cpu.rs` |
| Crypto in tree | `libs/crypto` (SHA-256, HMAC, HKDF, Argon2id; `keyd`'s primitives). No AEAD, no public-key | `libs/crypto/src/lib.rs` |
| `keyd` | `Verify`, `Sign` (HMAC), `Wrap`/`Unwrap`, `Random`, `Generate`, `List`, and per-app sealed secrets (`os.lazy.keyd.appsecret.v1`); no asymmetric keys | `idl/keyd.midl`, [security-model.md](security-model.md) §8 |
| musl cross builds | `tools/abi/build.py`, `tools/rhai/build.py`, `tools/xui/build.py` (rust-lld, no C); `tools/doom/build.py` and the Docs app compile C/C++ with zig | `tools/xui/zig.py` |

What G1 and G2 need from a TLS client on the wire:

| Need | Why |
|---|---|
| TLS 1.2 and 1.3 | 1.3 is what Google and most CDNs negotiate; 1.2 is still the floor many servers run |
| SNI | Mandatory in practice: shared front ends (Google, Cloudflare, Fastly) pick the certificate by name and refuse or misroute without it |
| ECDHE over X25519 and P-256 | The groups modern servers offer first |
| AES-128/256-GCM and ChaCha20-Poly1305 | The only suites a modern server enables |
| ECDSA P-256/P-384 and RSA (PKCS#1 v1.5, PSS) signatures | Leaf and chain signatures in public PKI; Google serves both ECDSA and RSA chains |
| X.509 path building and name checking against a root store | Without it TLS protects against nobody |
| ALPN `http/1.1` | Lets an HTTP/2-preferring server fall back cleanly |
| A wall clock within the certificates' validity | Leaf certificates now live 90 days or less |

## 3. TLS libraries

### 3.1 Survey

| Candidate | What it is | Fit | Verdict |
|---|---|---|---|
| **[rustls](https://github.com/rustls/rustls) 0.23** | Memory-safe TLS 1.2/1.3 in Rust, with `webpki` for path validation; pluggable crypto providers; `std` or `no_std` + `alloc` | Builds unchanged for `x86_64-unknown-linux-musl`; everything in §2's table is supported; the default in `ureq`, `reqwest` and most of the Rust ecosystem; audited | **Use this** |
| rustls + **`ring`** provider | `ring` 0.17: BoringSSL-derived primitives, Rust with C and pre-generated assembly | Fast (AES-NI, `PCLMULQDQ`), the most deployed rustls configuration. Needs a C compiler for the musl target: zig, which Doom and `xui-docs` already depend on | Was the default; ruled out by licence (§3.2) |
| rustls + `aws-lc-rs` | rustls's own default provider | Needs CMake and a large C build; adds FIPS and post-quantum key exchange we do not need yet | No |
| rustls + `rustls-rustcrypto` | Pure-Rust provider over the RustCrypto crates | No C at all, builds with rust-lld like `rhai`; younger and marked experimental, slower without hand-written assembly | Considered; an alpha (§3.2) |
| rustls + `graviola` | Pure Rust plus Rust-embedded assembly, fast | Its x86_64 code assumes AVX2-class CPUs; LazyOS saves AVX state (§2) | Not now |
| [embedded-tls](https://crates.io/crates/embedded-tls) | `no_std`, no allocator, TLS 1.3 client only | Certificate verification is partial; no TLS 1.2. Good for a microcontroller talking to one known server, not for the public web | No (for G1/G2) |
| BusyBox `wget` / `ssl_client` | BusyBox's own TLS (`tls.c`) | Does not verify certificates at all; TLS 1.2 with a handful of suites | No; never treat it as secure |
| mbedTLS, BearSSL, OpenSSL through zig | Mature C libraries | A C parser of hostile input in every client, against the code standards in `README.md`; OpenSSL is also large | No |
| Write our own | | A TLS stack is a multi-year security liability | No |

`webpki` (rustls's verifier) is the piece that matters most for security: it is
used by everything above and is the reason not to hand-roll anything here.

### 3.2 The crypto provider: pure Rust, GPLv2-compatible

`ring` (Apache-2.0 AND ISC) and `aws-lc` are not available under a
GPLv2-compatible licence, and the TLS stack must be, so the provider is in
tree:

- **`nettls/crypto`** (`nettls-crypto`, MIT so a GPLv2 binary can link it): a
  rustls `CryptoProvider` modelled on rustls's `provider-example`, over
  `aes-gcm`, `chacha20poly1305`, `sha2`, `hmac`, `x25519-dalek`, `p256`,
  `p384`, `ed25519-dalek` and `rsa` (verification only, 2048 to 8192-bit
  keys), with `getrandom` for randomness. It covers everything in §2's table.
  `rustls-rustcrypto` was considered and passed over: an alpha that pulls
  signing, PKCS#5 and QUIC code a client does not need.
- **A licence gate:** `python tools/nettls/licenses.py` walks every crate
  linked into the musl build (`cargo tree -e normal`) and fails on one with no
  GPLv2-compatible licence choice. It caught `x509-cert`'s `flagset`
  (Apache-2.0 only); the `-v` certificate details use a small DER reader
  instead.
- **No C, no zig:** the tools build with rust-lld like `rhai`.
- **AVX:** the RustCrypto crates pick SIMD paths through `cpufeatures`, which
  checks `XSAVE` and `OSXSAVE` and reads `XCR0` before choosing AVX. LazyOS
  enables x87, SSE and AVX state and saves it (issue #822), so on a CPU with
  AVX the AVX/AVX2 backends run. The `tlsfix` fixture reports what the dispatch sees
  on every bench run.
- **Cost:** our provider glue has had no outside audit (the RustCrypto
  crates under it have), and it is slower than `ring`'s assembly; under TCG a
  handshake is noticeably slower, invisible with KVM.

## 4. Where TLS runs

### 4.1 In-process, not a service

```
  fetch     Mail app     a LazyRAD form           (musl std programs)
    │         │              │
    └── ureq / esmail ┴──────┘  rustls + webpki + nettls-crypto ─  in the caller's process
                       │ std::net::TcpStream
                       ▼
             kernel AF_INET shim (N5) ⇄ netd ⇄ netdrv        (unchanged)
```

| Option | For | Against | Verdict |
|---|---|---|---|
| **A. Library in each client** | The model of every mainstream OS; plaintext never leaves the process that owns it; a compromised client exposes only its own connections | Every client carries its own copy (a few hundred KiB) | **Chosen** |
| B. A `tlsd` service clients hand sockets to | One copy of the code; could hold client certificates | One process sees every application's plaintext and parses every server's certificates: the worst place to have a bug. Needs sockets passed between tasks, which neither Messenger replies nor the shim support | Rejected for clients |
| C. TLS in `netd` | | `netd` already parses hostile frames; adding certificates and every plaintext to it removes the split that justified it | Rejected |
| D. Kernel TLS (kTLS) | Fast record layer | A record decryptor in ring 0, for a throughput the link pump could not use (the link pump measures 70-190 MB/s; the argument from privilege stands alone) | Rejected |

`keyd` stays the home of *long-term secrets*. A TLS client has none (its
session keys are ephemeral), so `keyd` is not on the client path. It is for
serving TLS (§11) and for sealing saved passwords (§6.3).

### 4.2 Blocking, single-threaded clients

Threads share the descriptor table, so async runtimes would work in principle,
but a blocking, single-threaded client is the simplest thing to reason about
(`ureq`; `reqwest` and tokio's blocking DNS pool are not used).

### 4.3 Native `no_std` programs

Native tools (`nc`, `ftp`) use Messenger sockets and have no `std`. rustls does
build `no_std` + `alloc` (with a custom time provider), so a native TLS client
is possible, but there is no reason to build one: every program a user
would point at a web service (Terminal tools, Rhai scripts, LazyRAD forms, XUI
apps) is already a musl `std` program. Revisit if a native service needs TLS.

## 5. What the OS needs

Each item names the smallest change and where it lives.

### 5.1 Name resolution for musl (blocker for both goals)

`TcpStream::connect("imap.gmail.com:993")` calls musl's `getaddrinfo`, which
reads `/etc/resolv.conf` and queries the listed servers over UDP itself. The
options were:

| Option | How | Verdict |
|---|---|---|
| **R1. `netd` writes the file** | When DHCP gives resolvers, `netd` writes `/transient/net/resolv.conf` (path from `libs/fhs`); the Linux personality serves `/etc/resolv.conf` from it, as `/etc` is synthesised | **Chosen, built**: musl's own resolver over the N5 UDP path, which the `netfix` fixture already exercises (its `sendto`/`recvfrom`/`poll` are what musl uses) |
| R2. Static file in the image | `nameserver 10.0.2.3` | Right only under QEMU slirp; wrong on a real LAN |
| R3. An NSS-like hook into `stack.v1` `Resolve` | | musl has no NSS; would need a patched libc |

`/etc/hosts` (`127.0.0.1 localhost`) is served too. `netd` writes the file only
with resolver addresses it has validated, not whatever a DHCP server sent.

AAAA answers: slirp forwards the host's DNS, so `imap.gmail.com` resolves to
IPv6 addresses as well. musl sorts them by trying a UDP `connect` per family;
`socket(AF_INET6)` fails with `EAFNOSUPPORT`, so IPv4 sorts first, and `std`
tries the remaining addresses in order anyway. Worth a fixture, not a change.

### 5.2 Trust anchors

- **Source:** the Mozilla root program (CCADB), through the pinned
  `webpki-root-certs` crate (or a checked-in `cacert.pem` with its SHA-256 in
  the build). A build step writes it to `/system/etc/ssl/certs/ca-certificates.crt`
  on the OS volume.
- **Path for Linux programs:** `/etc/ssl/certs/ca-certificates.crt`, served
  from the file above by the same `/etc` mapping as §5.1. Programs that look
  there by convention (`rustls-native-certs`, `SSL_CERT_FILE`, OpenSSL-based
  tools) find it; nothing is compiled into each tool.
- **How our clients use it:** the mapping only makes the file exist; it does
  not configure any client. `ureq` with rustls defaults to its compiled-in
  `webpki-roots`, so `fetch` uses a small `roots` module that
  reads the bundle (`SSL_CERT_FILE` if set, else the path above), builds a
  rustls `RootCertStore` from it, and hands that to `ureq`'s TLS config
  (`RootCerts::Specific`). The
  `webpki-roots` feature is not enabled, so there is no silent second root
  set; a missing or empty bundle is a hard error, never a fallback.
- **Test roots:** the harness (§8) does not override anything in the tools.
  A test image built with `LAZYOS_TLS_TEST_CA` appends the test CA to the same
  bundle, so `--tls` exercises the production path; `--live` runs on a normal
  image and verifies against the Mozilla roots alone.
- **Size and cost:** about 150 roots, roughly 200 KiB of PEM, parsed per
  process start. Acceptable; a pre-parsed DER bundle is an optimisation.
- **Updates:** roots change a few times a year; a rebuild refreshes them.
- **Local roots:** `/system/etc/ssl/certs/local/*.pem` for a user-added CA,
  root-writable only. Not needed for G1/G2.
- **Revocation:** none, as in browsers' default for most certificates
  (short-lived leaves, CRLite and similar are browser-side). Stated, not solved.

G2's chain: Gmail's certificates chain to Google Trust Services roots (GTS Root
R1/R4, also cross-signed by a GlobalSign root), all in the Mozilla list.

### 5.3 A trustworthy wall clock

Certificate validity is checked against `SystemTime::now()`. Under QEMU the RTC
starts at host time, so G1/G2 work in the harness. Elsewhere:

- A machine with a wrong RTC fails every handshake ("certificate not valid
  yet/expired"). The fallback base (2026-01-01) is *before* most current leaves
  were issued, so a dead RTC breaks TLS outright.
- **Built ([ntp-plan.md](ntp-plan.md)):** an SNTP client in the `timed` service
  (it owns time policy and, as a child of `init`, holds `CAP_SYS_TIME`), on
  when there is a network and switchable with `sys/time/ntp/enabled`. It
  steps the clock through the native wall-clock syscall under a narrow
  policy (the first sync of a boot may step by any amount, later ones by at
  most 1000 s, never to before the floor). Plain SNTP is unauthenticated; it
  is a correctness aid, not a security control. A sanity floor (a checked-in
  build date, `sntp::CLOCK_FLOOR_UNIX`) catches a dead RTC at `timed`'s
  start, without any network.
- Clients report a clock error clearly ("system clock is 2026-01-01, the
  certificate is valid from 2026-09-12"), because otherwise the failure looks
  like an attack.

### 5.4 Socket timeouts

`ureq` and the IMAP client rely on `set_read_timeout`/`set_write_timeout`
(`SO_RCVTIMEO`/`SO_SNDTIMEO`). Both are honoured on `AF_INET` sockets
(`kernel/src/process/linux/sockopt.rs`), with kernel correctness tests (a
blocking read times out with `EAGAIN`, a timeout of zero means none, hostile
`timeval`s) and a soak in `kernel/src/tests/linux_suite/`.

### 5.5 Things that are already good enough

- **Entropy:** `getrandom` from the kernel CSPRNG is what rustls needs for
  nonces and key shares. If `RDRAND` is missing on a real
  machine, early-boot seeding is weaker; TLS clients start long after boot.
- **Throughput:** the socket path is no longer the limit (P4 measures
  70-190 MB/s of plain TCP); the record layer's own cost is.
- **Latency:** a TLS 1.3 handshake is one round trip plus `connect`, which
  costs under a millisecond on the local link, invisible next to the WAN.
- **Memory:** a static rustls + RustCrypto + ureq binary is about 1.7 MiB; record
  buffers are 16–32 KiB per connection.

## 6. Gmail IMAP with an app password (G2)

The Mail app ([`mail.md`](mail.md)) reaches this goal; the sections below keep
what Google requires and the handling rules for the password.

### 6.1 What Google requires

- **Endpoint:** `imap.gmail.com`, port **993, implicit TLS** (TLS from the
  first byte). Port 143 with `STARTTLS` exists but is not worth supporting.
- **Authentication:** an **app password** is a 16-letter credential Google
  generates for one application; it requires 2-Step Verification on the
  account. It is used with `LOGIN user app-password` or `AUTHENTICATE PLAIN`
  over TLS. Google displays it in four groups separated by spaces; the client
  should strip the spaces before sending.
- **Availability caveat:** Google has been retiring password-based access for
  third-party apps. Personal accounts with 2-Step Verification can still create
  app passwords; Google Workspace accounts may have them disabled by their
  administrator, in which case only OAuth 2.0 (`AUTHENTICATE XOAUTH2`) works.
  OAuth needs a browser-based consent flow and a registered client id, which is
  out of scope here (§11); `XOAUTH2` would be a second authentication variant.
- **Limits:** Gmail caps simultaneous IMAP connections per account (about 15)
  and bandwidth per day; one connection per command run is fine.

### 6.2 The client

The Mail app's IMAP core (`esmail`, a fuzzed IMAP4rev1 parser and encoder) runs
over the rustls stream with `nettls-crypto`; implicit TLS on 993, no
`STARTTLS`. An encoder, not string splicing, quotes a password or mailbox name
holding `"`, `\` or CRLF, so one never injects a second command. Server text
that reaches the UI is sanitised first.

### 6.3 Where the app password lives

The app password is a real credential: anyone holding it can read the mailbox.
It is never in argv (visible in `/proc`), an environment variable, the serial
log, on screen or in a crash message. Mail keeps it in memory for the session
and, when the user ticks *Remember this password*, sealed by `keyd`'s app
secrets (`os.lazy.keyd.appsecret.v1`, scoped to Mail and the user;
[security-model.md](security-model.md) §8). A general secrets service for a
second application is not needed yet.

### 6.4 Typing the password: the keyboard path

The live test types the password the way a user does: QMP key events into the
desktop. `qemu_session.py` has a `type_secret` step that reads the named host
environment variable and types it with `QmpClient.type_text`; the value is
never in the session script or its JSON record (recorded as
`type_secret <name> (<length> chars)`), and the step fails if the variable is
unset. The Terminal runs its child on a real pty (`TCSETS` and `ECHO` work), so
a password prompt that turns echo off behaves as on Linux.

## 7. The tools

`fetch` is a static musl program in the standalone `nettls/` workspace (built by
`tools/nettls/build.py`), embedded as `/system/bin/fetch` (names from
`libs/fhs`) and installed as `curl` and `wget` with their usual options, which
replaces BusyBox's `wget` applet when `LAZYOS_TLS=1`. The switch has `--tls` in
`run_demo.py` and the GUI launcher. It is not a desktop app, so no core
package is needed.

| Tool | Does | Notes |
|---|---|---|
| `fetch [-I] [-o FILE] [-L] [--max-redirs N] [--timeout S] [-v] URL` | `GET` over HTTP or HTTPS; prints the body (or headers with `-I`); `-v` prints the negotiated TLS version, cipher suite, ALPN and the chain's subjects | `ureq` 3 with rustls; sends `Accept-Encoding: gzip`, decodes it (`flate2` with the pure-Rust backend); refuses `https`→`http` redirects; a body cap (say 64 MiB) |
| `TLS:*` serial markers | `TLS:HANDSHAKE version=… suite=… sni=…`, `TLS:FAIL reason=…` | so the harness knows when to judge; never the evidence on their own |

Possible later consumers, each a thin layer over the same crates (none built):

- **Rhai:** an `http` module in `libs/rhai-lazy` (`http::get(url)` returning
  status, headers and body; `http::post`) behind a permission, so scripts and
  LazyRAD forms can call web APIs.
- **XUI apps:** a feed reader. The Docs app could open `https://` Markdown.

## 8. Verification

As with networking: serial markers say *when*, the evidence is what the peers
saw and what crossed the wire.

**Harness peers** (`tools/net/tlspeers.py`, Python `ssl`):

- A **test CA** and leaf certificates generated by the harness at run time
  (with the `cryptography` package, or a small Rust host tool using `rcgen`),
  appended to the image's CA bundle through a test-only build switch
  (`LAZYOS_TLS_TEST_CA=path`), never in a normal image; the tools load roots
  exactly as in production (§5.2).
- An **HTTPS server** that records the SNI, ALPN, TLS version and cipher suite
  of every handshake and every request line and header; serves a fixed page, a
  chunked page, a gzip page, a 301 chain and a large body.

The Mail app's own IMAPS and SMTPS harness is `tools/mail/tlsproxy.py`
([`mail.md`](mail.md)).

| Layer | What | Run |
|---|---|---|
| Host unit | The tool's own logic against in-memory transports: URL and redirect rules, body caps, response handling | `cargo test --manifest-path nettls/Cargo.toml` |
| ABI fixture | `tlsfix`: one rustls handshake against the harness server, plus a CPU-feature report | `python tools/abi/run.py` |
| End to end | `python tools/net/run.py --tls`: `fetch` of every page (body hashes equal what the server served), the server saw SNI = the name and ALPN `http/1.1` | `tools/net/tls_run.py` |
| Negative | The client **must refuse**: an expired leaf, a not-yet-valid leaf, a wrong host name, a self-signed leaf, an unknown CA, a TLS 1.0-only server, a server offering only CBC/RC4 suites, a truncated record, an `https`→`http` redirect. For each, the server's record shows no application data from the client | in `--tls` |
| Wire | From the pcap: every flow to the TLS ports starts with a ClientHello carrying the expected SNI and nothing is plaintext after the handshake | `tools/net/tls_pcap.py` + `test_tls_pcap.py` (the judge fails when it should) |
| Kernel | `SO_RCVTIMEO`/`SO_SNDTIMEO` and the `/etc` mappings: correctness + soak | `python tools/test/run.py --accel none` |
| Live (opt-in) | `python tools/net/run.py --tls --live`: `fetch https://www.google.com/` and `https://en.wikipedia.org/` (status 200, handshake markers). Never in CI | manual |

## 9. Staged delivery

| Stage | Deliverable | Status |
|---|---|---|
| **T0** | Library choices pinned; `tlsfix` on the bench (`ABI:tlsfix:PASS`) | built |
| **T1** | `/etc/resolv.conf`, `/etc/hosts`, CA bundle at `/system/etc/ssl` and `/etc/ssl` | built (kernel suite, `netfix`) |
| **T2** | `SO_RCVTIMEO`/`SO_SNDTIMEO` in the shim | built (kernel suite) |
| **T3** | `fetch`/`curl`/`wget`, `LAZYOS_TLS=1`, `--tls`, harness HTTPS peer and negative cases; G1 with `--live` | built (`tools/net/tls_run.py`) |
| **T4** | `imapc` and a Terminal secret-input mode | dropped: the Mail app covers G2, and the Terminal has a real pty |
| **T5** | SNTP in `timed` with a build-date floor ([ntp-plan.md](ntp-plan.md), `python tools/ntp/run.py`); `keyd`-sealed saved password (Mail) | built; an `http` module for Rhai is not |

## 10. Risks and open questions

1. **Gmail app passwords may disappear** for some accounts (Workspace policy,
   future Google changes). Then G2 needs OAuth 2.0 and a consent flow, which
   needs either a browser or the device-code flow on another machine.
2. **Clock trust.** SNTP is spoofable; a network attacker who can move the
   clock back can make an expired, compromised certificate acceptable again.
   Roughtime or NTS would fix it; not needed for the goals.
3. **Network permission.** Any Linux program can open `AF_INET` sockets today
   (the socket rules allow everyone, [architecture/networking.md](architecture/networking.md)).
   TLS adds no new authority, but tools that hold credentials make it more
   pressing to land N6's per-profile rules.
4. **A secret leaking through a log nobody thought of** during a live run; the
   password must never be in a committed file or a CI log.
5. **Certificate bundle freshness.** An image built today and booted in two
   years may lack a new root that a server switched to. Accept; document how to
   rebuild.

## 11. Non-goals

Serving TLS (and with it asymmetric keys in `keyd`, TLS server sessions through
`keyd` as [security-model.md](security-model.md) §8 envisages), mutual TLS for
remote Messenger ([messenger.md](messenger.md)), HTTP/2 and HTTP/3/QUIC,
OAuth 2.0 and `XOAUTH2`, `STARTTLS`, certificate revocation,
post-quantum key exchange, a web browser (LazyWeb on WebKit, [`lazyweb.md`](lazyweb.md), brings its own TLS), and
BusyBox's TLS. Each has a seam above; none is needed for G1 or G2.
