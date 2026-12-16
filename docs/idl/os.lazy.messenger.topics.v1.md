# `os.lazy.messenger.topics.v1`

Interface id: `0xc5734f978fef7231`

The Messenger publish/subscribe broker (issue #92, `docs/messenger.md`
section 7.2), served by `messengerd` as `os.lazy.messenger.topics`.

Topics are hierarchical (`a/b/c`); a subscription filter may use `+` for one
segment and a trailing `#` for the tail. `Publish` carries an opaque payload
parcel (at most 8 KiB). Events reach a subscriber through its own event
ring (`Subscribe`), never through a call: the broker writes them into the
ring and signals the subscriber's notification when it asked for a wake
(`docs/architecture/event-rings-and-wait-sets.md`). Every call is checked against the
kernel-stamped sender and, for `Publish`/`Subscribe`, against the kernel
topic ACL (see `os.lazy.messenger.topics.publish.v1` and `.subscribe.v1`).
Failures reply with a structured error field (id 15, errno-style code plus
friendly text) instead of the declared reply fields, which never use that
id.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Publish | 1818372520 | sync | `(topic: String, payload: Bytes, retained: Bool) -> (matched: U64)` |
| Subscribe | 6992035 | sync | `(filter: String, qos: U32, depth: U32, events: Ring<Events>, notify: Notify) -> (subscription: U64)` |
| Unsubscribe | 2099666486 | sync | `(subscription: U64) -> ()` |
| Kick | 754690623 | oneway | `(subscription: U64) -> ()` |
| ListTopics | 225427937 | sync | `() -> (topics: Array<TopicInfo>)` |
| Stats | 267161228 | sync | `(subscription: U64) -> (stats: Stats)` |
| Ping | 2142761129 | sync | `() -> ()` |

## Service

- Served under the registry name `os.lazy.messenger.topics`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Publish | this interface | - | 500 ms | never |
| Subscribe | this interface | - | 500 ms | never |
| Unsubscribe | this interface | - | 5000 ms | never |
| ListTopics | this interface | - | 5000 ms | safe |
| Stats | this interface | - | 5000 ms | safe |
| Ping | this interface | - | 5000 ms | safe |

## Objects

Kernel objects a request carries, in the order of the parcel's
object list (the index each field must hold).

| Method | Field | Type | Object |
|---|---|---|---|
| Subscribe | `events` | `Ring<Events>` | `objects[0]`, a shared buffer holding the rings `Events` back to back |
| Subscribe | `notify` | `Notify` | `objects[1]`, a notification end (it moves to the receiver) |

## Topics

| Topic | Payload | QoS | Retained | Permissions |
|---|---|---|---|---|
| `demo/waitany` | `Probe` | latest | no | `publish:demo/waitany`, `subscribe:demo/waitany` |
| `topics/depth` | `Probe` | buffered | no | `publish:topics/depth`, `subscribe:topics/depth` |
| `system/events/selftest/forbidden` | `Probe` | latest | no | `publish:system/events/selftest/forbidden`, `subscribe:system/events/selftest/forbidden` |

## Rings

| Ring | Layout | Producer | Doorbell / advance | |
|---|---|---|---|---|
| `Events` | events | server | doorbell `notify` | A subscription's events, broker to subscriber. |

## struct `Event`

- `topic: String`
- `publisher: U64`
- `sequence: U64`
- `retained: Bool`
- `payload: Bytes`

## struct `TopicInfo`

- `topic: String`
- `subscribers: U64`
- `retained: Bool`

## struct `Stats`

- `qos: U32`
- `depth: U32`
- `queued: U64`
- `delivered: U64`
- `matched: U64`
- `drops: U64`

## struct `Probe`

- `note: String`

## enum `Qos`

- Latest, Buffered
