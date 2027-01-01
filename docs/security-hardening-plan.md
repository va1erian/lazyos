# Security hardening plan: from model to reality

Status: partly built. Done: the stamped caller header (#446), accounts with
Argon2id verifiers in `/accounts/db`, real homes, the graphical login with the
session running as the user with no capability, and `elevd` instead of
`uid == 0` checks (phase 3, through [`accounts-plan.md`](accounts-plan.md)
U0-U2). Open: most of phase 1 (per-method rules in MIDL, closing the service
doors), phase 2 (service accounts for the services that still run as uid 0),
and phase 4 (the uid policy that ends the bootstrap-allow window); phase 5 is
the account attack harness (`tools/accounts/run.py`) growing to cover them.
[security-model.md](security-model.md) section 0 has the enforced state.

Scope: make the [security model](security-model.md) true at runtime with the
smallest set of changes. Concretely: no program runs as root without a reason,
users are real accounts with a home directory, and Messenger calls are actually
authorized. This is a hobby OS; the plan deliberately skips the heavier parts
of the model (section 8).

Related: [security-model.md](security-model.md) (the target),
[architecture/ipc-security.md](architecture/ipc-security.md) (the kernel
mechanisms), [architecture/filesystem.md](architecture/filesystem.md),
[platform-plan.md](platform-plan.md).

## 1. Where it stands

The kernel mechanisms are real: kernel-stamped credentials (each message
carries a snapshot of its sender's `uid/gid/caps/session`), the audited
`CAP_SETUID` transition gate, VFS `rwx`/sticky checks, per-uid quotas and the
label ACL engine. What still makes the result pretend is how some of it is
wired:

1. **The services are root.** Every manifest service is uid 0 with all
   capabilities except `CAP_INPUT_RAW`; only the drivers and their stacks
   (`sndd`, `audiod`, `usbd`, `netdrv`, `netd`), `accountsd` and `elevd` have
   their own uids. The desktop session is the user's, with no capability.
2. **Services still authorize with `uid == 0`** in places (confd `sys/`,
   messengerd `system/` publish, the xuid shell role) instead of a capability
   or a service account.
3. **The kernel ACL never closes.** No uid policy is ever loaded, so every
   call from an unlabelled task is `BOOTSTRAP_ALLOW`
   (`kernel/src/ipc/acl.rs`). Installed apps are the exception: init spawns
   each one labelled `app:<system_name>` and `pkgd` loads that label's rules
   from its manifest, so a packaged app is default-deny on Messenger. Every
   unlabelled task (the services, `xuid`, LazyShell, the Terminal) is under
   bootstrap-allow. Any unlabelled process may register an unused `os.lazy.*`
   name (`kernel/src/ipc/policy.rs`; labelled apps may not), so a restarting
   keyd can be impersonated.
4. **Open doors in services.** Some services change global state or leak data
   for any caller (see the table in section 4), and anyone can subscribe to
   `#`.

## 2. Principles

- **uid 0 is init**, plus a short-lived elevated child later (section 6.6).
  Everyone else is a named account, so the VFS, quota and signal root bypasses
  stop mattering.
- **Services check capabilities or a service account, never `uid == 0`.** Map
  admin actions onto the capabilities that already exist:

  | Action | Required |
  |---|---|
  | accountsd `Create`, confd `sys/` writes, netd `Renew`/`Reattach` | `CAP_SYS_ADMIN` |
  | logd `Tail`, other users' sessions in logind `Sessions` | `CAP_AUDIT_READ` |
  | timed `SetZone` | `CAP_SYS_TIME` or `elevd` (done, review of #659) |
  | keyd `Provision` | caller is `_accounts` |

- **Per-method rules live in MIDL**, next to the method they protect, and are
  enforced by generated code.

## 3. Phase 0: blockers (done)

- The kernel snapshots the sender's `uid/gid/caps/session` into each message
  header at send time (#446), so services authorize without `CAP_SETUID` and
  slot reuse cannot misattribute a message.
- `/tmp` is mounted `1777`; homes are `/home/<user>` (0700); passwords are
  Argon2id verifiers in `/accounts/db` with no plaintext at rest.

## 4. Phase 1: capabilities instead of `uid == 0`

1. Replace every `uid == 0` check in services with the table in section 2,
   through small helpers on the stamped caller (`caller.has(CAP_X)`,
   `caller.is_service("_accounts")`).
2. midlc gains a per-method annotation, e.g.
   `@allow(any | session | cap SYS_TIME | service _accounts)`. The generated
   server dispatch checks it before the handler runs; a method without one is a
   compile error.
3. Close the open doors:

   | Service | Change |
   |---|---|
   | keyd `Verify`, accountsd `Authenticate` | only `_logind` (later `elevd`); per-user rate limit; same timing for unknown users |
   | healthd `Report` | only the service itself or init |
   | mimed `Register` | per user (stored in the caller's confd tree), not global |
   | logind `Sessions` | own sessions only, unless `CAP_AUDIT_READ` |
   | netd `Renew`/`Reattach` | `CAP_SYS_ADMIN` |
   | netdrv attach | `_netd` only |

## 5. Phase 2: service accounts

| Account | Caps | State dir |
|---|---|---|
| `_messenger` | `IPC_CONTROL` | none |
| `_keyd`, `_accounts`, `_confd`, `_logd`, `_clip`, `_mime`, `_health`, `_sysmon` | none | a per-service directory, `0700` |
| `_logind` | `SETUID` (it can only grant what it holds) | none |
| `_time` | `SYS_TIME` | none |
| `_input` | `INPUT_RAW` | none |
| `_xui` | `SYS_ADMIN` (display grant) | none |

- init stays root, creates the state directories at boot and starts each
  service through `spawnv` (`SpawnCred::As`).
- **Names are bound to owners.** init hands the kernel a table
  (`os.lazy.keyd -> _keyd`, ...) and the registry refuses `os.lazy.*` to any
  other uid, which ends name squatting.
- Quotas now apply to services (they are no longer uid 0); tune the limits.
  Services also stop being able to signal each other, which is the point.

## 6. Phase 3: real login and a real desktop session (done)

Built as [`accounts-plan.md`](accounts-plan.md) U0 and U2 (#623, #625): the
desktop boots to a login screen, `logind` authenticates, and the session
(autostart included, run by `init`) is the logged-in user with no capability.
`elevd` never spawns an elevated child: it performs a fixed table of
operations itself after an administrator types their name and password on
`xuid`'s trusted prompt.

## 7. Phase 4 and 5: close the kernel, then prove it

**Phase 4**

1. Once core services have registered, init loads a uid policy, which ends the
   bootstrap window. It stays small: who may register which names and publish
   which topic segments. Per-method rules stay in the services (phase 1).
2. The legacy unauthenticated topic brokers in init and healthd are removed;
   their topics move to messengerd.
3. Subscribing to `system/audit/#` and `system/security/#` needs
   `CAP_AUDIT_READ`.

**Phase 5.** A red-team session script logs in as `user` and tries, each of
which must be refused and audited: read `/home/admin`, register
`os.lazy.keyd`, call keyd `Provision`, subscribe to `#`, signal confd, call
timed `SetZone`, write `/conf`. It runs in CI, and the status table
in [security-model.md](security-model.md) section 0 is updated to match.

Kernel changes in every phase follow the AGENTS.md rule: correctness and stress
tests under `kernel/src/tests/`, and `python tools/test/run.py --accel none`
passes.

## 8. Deliberately skipped

A policy language and hot reload, mount namespaces, syscall allowlists,
setuid binaries, kernel supplementary groups and signed bundles. (Saved ids, once
on this list, came later: [`architecture/identity.md`](architecture/identity.md).)

Order of the open work: phases 1, 2, 4, 5, one PR each.
