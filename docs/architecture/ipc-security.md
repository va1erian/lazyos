# Messenger security: credentials, ACL, audit, quotas

**What it is.** The kernel security core around every Messenger call and every
metered resource: kernel-stamped identity, a default-deny ACL, the hash-chained
audit ring, and per-uid quotas. Spec: [security-model.md](../security-model.md).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/ipc/credentials.rs` | `Cred`, capability bits, audited transition gate (issue #68/#101) |
| `kernel/src/ipc/acl.rs` | Ordered default-deny rule list, verdicts, reason codes; label-keyed rule sets |
| `kernel/src/ipc/labels.rs` | Interned label table (`app:<id>`, `system:<name>`, `dev:<id>`, `app:<id>/<name>`, `tool:<id>`) |
| `kernel/src/ipc/tool.rs` | Developer-tool labels: the topic trees a `tool:` task may not use |
| `kernel/src/ipc/devspawn.rs` | A labelled task's spawn into a `dev:` label (issue #529) |
| `kernel/src/ipc/children.rs` | Child labels: an app's `execve` of a declared helper program takes a narrower label (issue #832) |
| `kernel/src/ipc/policy.rs` | Namespace rules for labelled tasks (`os.lazy.*`, `app.<id>.*`, `app/<id>/`) |
| `kernel/src/ipc/syscalls/aclop.rs` | The `acl_load` messenger op (`OP_ACL_LOAD = 18`) |
| `kernel/src/ipc/audit.rs` | 128-entry ring with an FNV-1a hash chain |
| `kernel/src/quota.rs` | Per-uid resource limits and usage (issue #103) |
| `kernel/src/ipc/mod.rs` | `authorize()`: the single policy choke point |

**Credentials** (`credentials.rs`)

| Capability | Meaning |
|---|---|
| `CAP_NET_BIND`, `CAP_NET_RAW` | privileged ports / raw sockets |
| `CAP_SYS_ADMIN`, `CAP_SYS_TIME`, `CAP_AUDIT_READ` | mounts/driver grants, clock, audit stream |
| `CAP_IPC_CONTROL` | manage other services' endpoints; registry proxy |
| `CAP_SETUID` | use the credential transition gate |
| `CAP_KILL` | signal tasks of another uid (`kill`/`tkill`/`tgkill`); otherwise only targets of the same user ([identity.md](identity.md), rule 7; and `SIGCONT` within a session) |
| `CAP_DEV_CLAIM` | list and claim devices through syscall 23 (the coarse gate; the class ACL rule `os.kernel.dev.<class>` and the `Device` handle rights bound what a claim can do) |
| `CAP_INPUT_RAW` | drain the raw input event bus through syscall 25 (`kernel/src/input/rawsys.rs`; every keystroke passes through it, so `init` stamps it onto `inputd` alone; see [../input-plan.md](../input-plan.md)) |
| `CAP_INPUT_SOURCE` | publish onto the raw input bus as a registered source (syscall 25 ops 4-6; `usbd`); grants no reading |
| `CAP_BLOCK_PROVIDER` | serve a block device to the kernel from user space (syscall 33; `usbd`) |
| `CAP_FS_PROVIDER` | serve a directory tree to the VFS and mount it under `/mnt` (syscall 35) |
| `CAP_INPUT_CONSOLE` | claim the login console's keyboard (syscall 25 ops 7-8; `logind`) |

- `Cred { uid, gid, caps, label_id, session }`; a program the kernel starts is
  `Cred::ROOT` (uid 0, all caps), and every task another task creates (`spawn`,
  `fork`, `clone`) starts with a copy of its creator's credentials
  (`credentials::inherit`; `inherit_program` for a new program, which gets no ids
  to come back to, [identity.md](identity.md)), so a child is never more privileged than its
  parent. State is keyed by task slot; userspace has no direct write.
- `transition(actor, target, cred)` is the one audited path: the actor needs
  `CAP_SETUID`, the request may never widen privilege (uid 0 only by root, caps
  only downward), the target must be the actor or a live task, and the kernel
  task may only restamp itself. `check` validates a spawn before the task exists;
  `read` lets a task read its own identity, or another's with `CAP_SETUID`. For
  both, a pid whose leader has ended names the thread the process goes on as.
  A stamp is judged first and written after; the hold of the credentials' lock
  that writes compares the label again and refuses with `LabelLocked` if it
  changed meanwhile, so a stamp never gives a task back the label its `execve`
  has just narrowed. For a stamp on oneself it compares the whole identity, so it
  does not undo another task's stamp either.
  A service never reads its caller's slot: it reads the credentials stamped on
  the message (`RECV_SENDER_ID`, [ipc-fabric.md](ipc-fabric.md)).
- **The stamped caller header** (issue #446). When a message is *queued*
  (`send`, `call`, `connect`), the kernel snapshots the sender's `uid`, `gid`,
  `caps`, `label_id` and `session` into the queued message
  (`channels::SenderId`); `recv` with `RECV_SENDER_ID` hands that snapshot to
  the receiver, and the userspace `Message::caller()` returns it as a
  `sys::Cred`. Authorizing from it needs no capability (reading another task's
  credentials with `cred_get` needs `CAP_SETUID`), and it cannot report a
  stale identity: a sender that exits, or transitions, after queueing leaves
  the snapshot unchanged, while its slot (`Message::sender`, an address, not
  an identity) may already belong to a new task. The kernel's own posts carry
  `Cred::ROOT`. `keyd`, `confd`, `clipboardd`, `xuid`, `init`, `messengerd`,
  `logd`, `mimed`, `pkgd`, `timed` and the lifecycle `Shutdown` check all
  authorize from it (not `cred_get` of the sender slot). `messengerd`'s topic ACL query (`AUTHORIZE_TOPIC`) still
  names the slot, which the kernel judges at the time of the call.
- **`spawnv` fails closed** (issue #446). The credential stamp of a new child
  is checked before the task exists and applied before it can run; if the
  application is ever refused, the child is ended and its slot freed at once
  (`task::abort_unstarted_child`, no `SIGCHLD`) and the spawn returns the
  gate's error, so no child ever runs with its creator's identity instead of
  the one asked for.
  Transition records use `AUDIT_INTERFACE = "os.cred."` / `AUDIT_METHOD_SET` with
  `reason` codes for allowed, not-privileged, widening, bad target and
  label-locked. `txn_id` names the target; for a stamp a thread puts on itself
  that is its process's pid, and `actor_slot` the thread. A task's change of its
  own ids has codes of its own, 7 to 10: an
  everyday move and a return to user 0 (both only while allowed calls are
  traced), a lasting change, and giving up user 0
  ([identity.md](identity.md)).
- **Labels.** `label_id` names an interned string (`labels.rs`): at most 160
  bytes, one of `app:<reverse.dns.name>` (an installed app),
  `system:<name>` (a platform service), `dev:<reverse.dns.name>` (an app run
  from an IDE under its own permissions), `tool:<reverse.dns.name>` (a
  *developer tool*, below; same charset and length as `app:`, no `/<child>`) or
  `app:<reverse.dns.name>/<name>` (a
  *child* of an installed app, below; the name is `[a-z0-9][a-z0-9_-]*`, at
  most 24 bytes, and its app label must be interned first, a link the slot
  records and `labels::parent_of` reads back), 256 labels, append-only (`0` =
  unlabelled; a full table refuses new labels rather than evicting). The label
  is write-once: `LabelStamp::Assign` (the labelled spawn, `spawnv` with
  `AsLabelled`) sets it on a new child for an unlabelled `CAP_SETUID` creator;
  every other stamp is `LabelStamp::Keep` and fails with
  `TransitionError::LabelLocked` if it would change it, apart from the two
  narrowing exceptions below (`dev:` and child labels). Children inherit their
  creator's label, so an app's helpers stay in its sandbox.
- **Spawning into `dev:`** (`devspawn.rs`, `LabelStamp::Develop`, issue #529).
  The one assignment without `CAP_SETUID`: a *labelled* caller's `spawnv`
  `AsLabelled` naming a `dev:` label is allowed when (1) the caller's label
  rules allow `os.lazy.process.label.spawn.v1` (`idl/policy.midl`) with
  `fnv1a32(<target label>)` as the method (a manifest's `develop = true`
  compiles to the wildcard method), (2) the target label already exists and
  holds rules (`pkgd` loads an approved set, always ending with a catch-all
  deny, and revokes by loading none; this path only looks labels up, never
  interns), and (3) the child keeps the caller's uid, gid and session with a
  subset of its capabilities. A refusal is `-EACCES`, audited on the scope's
  interface id with the hashed label as the method (and printed as a
  `LABEL:DENY ... spawn=<label>` line under `LAZYOS_LABEL_TRACE=1`); an
  `app:`/`system:` target from a labelled caller keeps the gate's `-EPERM`.
  Unlabelled callers are unchanged. The stamp is re-checked when applied.
  `spawnv`'s `personality::STDIO` flag hands the child three of the caller's
  descriptors as 0, 1 and 2 (nothing else), so the IDE keeps the run's pipes.
- **Child labels** (`children.rs`, `LabelStamp::Child`, issue #832). An app
  declares helper programs in its manifest (`[processes.<name>]`,
  [packages.md](../packages.md)); `pkgd` loads each as `app:<id>/<name>` with
  `LoadLabel`'s `program`. The kernel rule, in full:
  1. *Entering.* A task labelled `app:<id>` that `execve`s a program whose
     canonical path (the file that runs, or the path as spelled, which is how
     a bound script matches) equals the `program` bound to one of **its own
     label's** children takes that child's label, through the credential gate (audited
     as an allowed transition, uid, gid, capabilities and session unchanged).
     The lookup is keyed by the caller's label, so another app's child, a
     path nothing is bound to, an unlabelled task and a task already in a
     child are all left as they were. The match is on the ELF that runs (the
     end of a `#!` chain), and the stamp is applied after the image loaded and
     before it is committed: a refusal is a failed `execve`, never a process
     that runs wider than asked. `spawnv` and native `execve` keep inheriting
     the creator's label. Under `LAZYOS_LABEL_TRACE=1` an entry prints
     `LABEL:ENTER label=<child> pid=<slot> program=<path>`.
  2. *Holding.* A call by a child is allowed only when its own rules **and**
     its app's rules allow it (`acl::evaluate_label`), and `LoadLabel` refuses
     (`-EACCES`, audited `CHILD_WIDENS_APP`) a rule list the app's loaded
     rules do not cover (`acl::covered_by`). A child owns no `app.<id>.*` name
     and no `app/<id>/` topic; those belong to the `app:<id>` label alone.
  3. *Starting.* A task in a child label may not start a program: `execve`,
     `fork`, `vfork` and a vfork-style `clone`, and `spawnv`, are `-EPERM`,
     audited (`CHILD_MAY_NOT_START`, on the spawn scope with the call as the
     method) and printed as `LABEL:DENY ... start=<call>` under
     `LAZYOS_LABEL_TRACE=1`. Threads are not programs and stay allowed.
  4. *Leaving.* `LoadLabel` of a child with no rules and no program unbinds
     it, and so does an empty load for the app: the children go with it.
     Tasks still holding the label then have no rules.
  The binding table is bounded (64), an app may have at most 8 distinct child
  labels interned (the label table is append-only), and a program enters one
  child per app:
  binding it to another child of the same app (a table renamed in an upgrade)
  takes it over and clears the older child's rules. The tests are in
  `kernel/src/tests/label_suite/children/`: each clause, and a thousand-cycle
  soak.

- **Developer tools** (`tool:<id>`, `tool.rs`, `docs/devtool-packages-plan.md`).
  The fifth label form, for an app whose calls the user chooses at run time (a
  scripting window, an inspector). *Rules:* loaded like any label's (first match
  wins); `pkgd` loads explicit denies for the credential-class interfaces, then
  `allow ANY_INTERFACE/ANY_METHOD`, so nothing in `acl.rs` is new (the denies
  win, `label_allowed_ids` stops at the wildcard, no confinement marker, so the
  label is unconfined). *Names:* a `tool:<id>` task owns `app.<id>.<name>` and
  `app/<id>/` like `app:<id>`; it may also `Register` any name that is not
  reserved (not `os.lazy.*`, not another app's `app.<id>.*`, not the NIC and
  Wi-Fi namespaces, whose rules come first) with verdict `ALLOWED_BY_NAMESPACE`
  (an unlabelled user task gets `BOOTSTRAP_ALLOW` there), and the
  interface-domain rule of issue #495 does not apply to it, though a
  registration whose names do not hash to its ids is still refused. Both
  grants beyond an `app:` label's (the free names, the domain waiver) hold
  **only while rules are loaded** for the label (`tool::holds_rules`, rule
  count > 0): before `pkgd` loads them, and again after its revoke (an empty
  list), the label is an `app:` label of the same id, so a still-running tool
  process gets `OUTSIDE_NAMESPACE` for a free name and `FOREIGN_INTERFACE` for
  a foreign one, and keeps what every `app:` label has implicitly (its own
  `app.<id>.<name>` with the domain rule, its own `app/<id>/` topics). A
  revoke does not unregister a name the process already holds; `pkgd` ends the
  process (`Remove`, and an upgrade that changes the package's class, `retire`). Resolving is judged by its rules. *Topics:* `user/<uid>/` is checked first and is the
  uid's alone; the tool's own `app/<id>/` is granted; any other `app/...` is
  refused (`RESERVED_NAMESPACE`), a filter starting with a wildcard is refused
  (it reaches `app/`), and publishing under `system/` is refused (a tool must
  not forge the platform's events), and so is publishing under `time/` (`timed`'s
  retained tick); everything else goes to the label's rules. What a tool can
  still publish is its own user's and session's topics and names nobody reserved.
  *Sockets:* a tool is not confined, but `confine::may_open_inet` judges its
  `socket(AF_INET)` by the label's rules for `os.lazy.net.socket.v1` (the
  explicit deny a tool without `network` carries), for its children too.
  *Children:* spawn, fork and `execve` children keep the label; there are no
  child labels of a tool (`tool:<id>/<name>` is malformed, `parent_of` is
  `None`, no `[processes.*]` binding can match its `execve`). *Dev-spawn:* as
  for an app, the tool's rules must allow the spawn scope (the deny list refuses
  it unless the package declared `develop`). Tests:
  `kernel/src/tests/label_suite/tool*.rs` (`label_tool_*`).

**ACL** (`acl.rs`)

- `Rule { actor, interface_id, method, allow }` with `ANY_*` wildcards; first
  match wins, so exact denies can precede broad allows. Empty policy = the
  bootstrap window (allow, `BOOTSTRAP_ALLOW`); once loaded, no match = deny
  (`DEFAULT_DENY`). `load`, `is_loaded`, `rule_count`, `evaluate`,
  `evaluate_verdict` (with machine-readable reason).
- `authorize(actor_slot, interface_id, method, txn_id)`
  (`kernel/src/ipc/mod.rs`) reads kernel-stamped credentials, evaluates the
  policy, and records an audit event on denial (and on allows while tracing).
  A task with a label is judged by its label's rules (`policy::evaluate_labelled`),
  never its uid; unlabelled tasks keep the uid rules and the bootstrap window.
- **Label rules** (`acl::load_label`): a second, separate rule set whose actor is
  a label id. A labelled task is default-deny from its first call (no bootstrap
  window); rules are first-match, at most 256 per label and 4096 in total.
  `load_label` replaces every rule of one label, so revoking an app is loading
  an empty list. The only implicit grants are the registry's
  register/unregister/resolve calls (checked per name, below) and the app's
  own namespaces.
- **Per-uid topics** (`topics/private.rs`, issue #407): `user/<uid>/...` is
  that uid's. A non-root task may publish or subscribe there only with its
  own uid (canonical decimal) as the second segment, and no non-root filter
  may reach into another uid's subtree (`user/+/...`, `user/#`, or a leading
  `#`/`+`). Root may use any. The rule is checked before the per-segment
  policy and no rule overrides it; a refusal is audited as
  `PRIVATE_NAMESPACE` (12). `confd` announces `user/<uid>/<path>` changes
  there (`user/<uid>/confd/changed/<path>`).
- **Namespaces** (`policy.rs`, issue #308): `register` of `os.lazy.*` needs a
  `system:*` label, or no label plus uid 0, `CAP_IPC_CONTROL` or `CAP_DEV_CLAIM`
  (a provisioned driver); any other unlabelled task falls back to the uid rules
  (bootstrap-allow until a uid policy is loaded), so `init`'s capability-less
  services such as `netd` still register. No labelled app can claim `os.lazy.*`.
  One namespace inside it is stricter than any of that: `os.lazy.net.nic` and
  `os.lazy.net.nic/*` go only to a NIC driver identity (`netpolicy`: `_net`,
  `_wifi`, `_wifisim`, no label, no session), whatever the caller's uid rules or
  capabilities, because `netd` hands the holder its frame rings
  (`docs/architecture/networking.md`, "Who may be a card").
  `app.<id>.<name>` needs label `app:<id>` (`<name>` is
  one dot-free segment so a name names exactly one id); a labelled task may
  register nothing else. A topic at or under `app/<id>/` (publish or subscribe)
  is allowed for `app:<id>`. `dev:<id>` owns exactly the same names and topics
  as `app:<id>`, so a development run behaves like the installed app. A
  labelled app's `Register` must also name every interface it advertises
  (`interface_names`, one per id; `fnv1a64(name)` must equal the id) and every
  name must lie in its domain, `<id>.<name>.v<N>`
  (`policy::check_interfaces`, `policy::interface_in_domain`); `system:*` and
  unlabelled tasks are not limited, but names they send must match. Refusals
  are audited as `UNNAMED_INTERFACE` (10) or `FOREIGN_INTERFACE` (11) with the
  offending interface id as `txn_id` (issue #495). Resolving any other name (checked as
  `os.lazy.messenger.names.resolve.v1` with `fnv1a32(name)` as the method, so a
  rule grants one exact name), calling any interface and every other topic
  segment need an allow rule for the label. In a per-session topic
  (`session/<id>/...`, issue #488) the `<id>` segment of a labelled task must
  be its own kernel-stamped session and is checked as `+`, so the rule a
  manifest's `session/+/...` compiles to reaches the app's own session only
  (`topics::policy_segment`). Checks run against the *client's*
  slot when `messengerd` proxies, and before the registry lookup, so a refusal
  reveals nothing about which names exist. Every refusal is audited with the
  label id and a reason (`LABEL_DEFAULT_DENY`, `RESERVED_NAMESPACE`,
  `OUTSIDE_NAMESPACE`, ...); `policy::explain(label, reason)` renders the
  friendly sentence naming the namespace the app may use. (A `tool:` label is
  the exception to "a labelled task may register nothing else": see
  *Developer tools* above.)
- **Loading policy** (`OP_ACL_LOAD`, `idl/policy.midl`): the request parcel's
  body is the generated `LoadLabelArgs { label, rules: Array<LabelRule>,
  program: Option<String> }` (`program` only for a child label);
  the caller needs `CAP_IPC_CONTROL` (`-EPERM`, audited) and must itself pass
  `authorize` (a labelled task is refused). Replace-all per label; a malformed
  label or more than 256 rules is `-EINVAL`, a full table or rule budget
  `-ENOMEM`, and a failed load changes nothing. Userspace: `user::messenger::policy`.

**Audit ring** (`audit.rs`)

- `AUDIT_CAPACITY = 128`; the oldest event is overwritten, so a denial flood
  cannot allocate. `AuditEvent` carries ticks, actor slot/uid/label,
  interface/method, allow flag, reason code and `txn_id`.
- Every record extends `chain(prev, event)` (FNV-1a 64 from `GENESIS_HASH`), so
  `auditd` can detect removed, reordered or edited records. `recent`, `count`,
  `total`, `denials`, `allows`, `last_hash` are the read surface;
  `set_trace(true)` also records allows (off by default). The ring is never
  cleared on a running system; `reset` is test-only.

**Quotas** (`quota.rs`, issue #103)

| Resource | Default limit | Enforced at |
|---|---|---|
| `KernelMemory` | `limit.quota_kernel_memory` (32 MiB at least; [limits.md](limits.md)) | shared buffers (frames) |
| `UserMemory` | `limit.quota_user_memory` (256 MiB at least; [limits.md](limits.md)) | `sbrk`/`mmap` VMA growth, and a program's ELF segments at load (charged to the uid that runs it, refunded when the space is freed; #265) |
| `Handles` | 1024 | handle open/duplicate |
| `Fds` | `4 * limit.fd_max` | every open descriptor slot (open, dup, dup2, fork, spawn copies); `EMFILE` at the cap (#483) |
| `QueueBytes` / `QueueDepth` | 4 MiB / 1024 messages | channel enqueue, charged to the user who pays for the sender ([identity.md](identity.md), "Home") |
| `CpuTicks` | 2^32 | every timer tick, booked to the user who pays for the running task ([identity.md](identity.md), "Home"); past the limit its tasks pay 8x the stride (#483) |
| `DeviceClaims` | 8 | `dev::claim` |
| `Channels` | a quarter of `MAX_CHANNELS` | channel create / connect |
| `DmaMemory` | half the DMA pool, at least 8 MiB | `dev::dma_alloc` contiguous pool bytes |

- `DEFAULT_LIMITS` applies to regular uids; uid 0 gets `ROOT_LIMITS`. Limits are
  kernel policy (`set_limit`); syscall 11 (`process::sys_quota`) is read-only and
  copies `usage/limit` pairs in `Resource::ALL` order.
- `charge`/`charge_many` are atomic (all-or-nothing); `release` is saturating and
  counts accounting errors. Entries are created on first charge and remember peak
  usage. `QUOTAS` is a leaf lock (credentials -> quotas order).
- `UserMemory` is also ledgered per address space (`SpaceCharge`): a release only
  returns what that space charged, and `forget_address_space` gives the rest
  back when the space is freed, so an exiting task cannot strand its uid's
  quota.

**Task teardown** (`ipc::teardown_task`)

- `task::reap_child` and `task::reclaim_pending` call it for every slot they free,
  *before* the address space is released: names owned by the slot are dropped,
  each channel endpoint is closed (a side is only marked dead when no other
  handle still names it, so one client exiting does not fail its siblings'
  calls), each buffer handle is closed and its mapping unmapped from the still
  live page table, transactions the slot started are forgotten, and the handle
  table is emptied (returning the per-uid handle charge). The next task to reuse
  the slot starts with nothing.

**Status.** Working: stamped identity, audited transitions, default-deny policy,
hash-chained audit, quotas on handles, buffers, queues, descriptors, channels
and user memory. Open: policy compiler/hot reload, withholding uid 0 by
default.

**Device claims** (`kernel/src/dev/`, issue #240). `dev_*` authorizes `claim`
against the class-specific id `os.kernel.dev.<class>` (`dev/class.rs`), so a
rule for one class never covers another. Every claim, release, denial,
DMA-enable attempt and interrupt-ack timeout is one audit record whose
`interface_id` is the class id, `method` says what happened, `txn_id` is
`1 << 40 | device id` (`dev/report.rs`), and `reason_code` uses codes from 0x10
up (a granted claim carries the rights in bits 8 and up). `Device` handles are
never duplicable or transferable, and `ipc::teardown_task` releases every claim
the dying task holds before it touches the handle table.
