# Topics catalog

Every Messenger topic is declared in a `topic` line of an `idl/*.midl` file, so
`midlc` generates its name, payload type and QoS (`docs/midl.md`). This page
lists them by the service that publishes them. The interface pages under
`docs/idl/` have the payload fields; the `.midl` file is authoritative.

`{x}` is a pattern segment (`{path...}` spans several levels). Retained topics
hand a late subscriber the live value; the others are events. QoS is the
default delivery class (`latest` keeps the newest value, `buffered` queues);
a subscriber may choose its own at subscribe time.

## Service and system state

| Topic | Payload | Retained | QoS | Declared in |
|---|---|---|---|---|
| `system/events/service/{name}` | `ServiceEvent`: one per supervision transition (`init`; `healthd` and `logd` subscribe) | yes | buffered | `idl/init.midl` |
| `system/events/app/{app}` | `AppFailure`: an app that failed to start or died; judge a retained value by `at` | yes | buffered | `idl/init.midl` |
| `system/power/state` | `PowerState`: one value per shutdown phase | yes | latest | `idl/init.midl` |
| `session/{session}/apps/resident` | `ResidentApps`: the session's running resident apps | yes | latest | `idl/init.midl` |
| `system/health/{name}` | `HealthRecord`: the per-service health row | yes | buffered | `idl/healthd.midl` |
| `system/health/summary` | `HealthRecord`: the whole-system row | yes | latest | `idl/healthd.midl` |
| `system/stats/memory` | `MemoryStats` | yes | latest | `idl/sysmond.midl` |
| `system/stats/tasks` | `TasksStats`: the live-task table | yes | latest | `idl/sysmond.midl` |
| `time/tick` | `Tick`: each minute and on any zone or clock change | yes | latest | `idl/timed.midl` |
| `system/devices/{id}` | `DeviceState`: one per device (`devd`) | yes | latest | `idl/devd.midl` |

## Configuration, accounts and packages

| Topic | Payload | Retained | QoS | Declared in |
|---|---|---|---|---|
| `system/confd/changed/{path...}` | `Change`: a committed `sys/` change; watch a subtree with `system/confd/changed/sys/#` | no | latest | `idl/confd.midl` |
| `user/{uid}/confd/changed/{path...}` | `Change`: a committed `user/<uid>/` change; only that uid and root may subscribe (`kernel/src/ipc/topics/private.rs`) | no | latest | `idl/confd.midl` |
| `system/events/login/start` | `LoginStart` | yes | latest | `idl/logind.midl` |
| `system/events/login/session/{id}` | `LoginSession`: one per session | yes | buffered | `idl/logind.midl` |
| `system/events/login/denied` | `LoginDenied`: the latest refusal | yes | latest | `idl/logind.midl` |
| `system/events/login/end` | `LoginEnd` | yes | buffered | `idl/logind.midl` |
| `system/events/elevd/request` | `Record`: every elevation request, whatever came of it; the journal (`/logs/elevd.log`) is the record | no | latest | `idl/elevd.midl` |
| `system/events/pkg/{op}` | `PkgEvent`: every install, removal, refused request and provisioning step | no | latest | `idl/pkgd.midl` |
| `system/events/open/{app}` | `OpenEvent`: `Open` resolved `<app>` for a path | no | latest | `idl/mimed.midl` |

## Session, desktop and clipboard

| Topic | Payload | Retained | QoS | Declared in |
|---|---|---|---|---|
| `session/{session}/clipboard/changed` | `OfferMeta`: the live offer, never its content | yes | latest | `idl/clipboard.midl` |
| `system/events/clipboard/paste` | `PasteEvent`: every allowed paste, for the audit trail | no | latest | `idl/clipboard.midl` |
| `system/events/security/clipboard` | `ClipboardDenial`: every refused cross-session paste | no | latest | `idl/clipboard.midl` |
| `session/{session}/selection` | `Selection`: the selection of a Files window | yes | latest | `idl/files.midl` |
| `session/{session}/shell/tray` | `Generation`: the shell of a session is serving the tray (call `Set` again on a new generation) | yes | latest | `idl/tray.midl` |

## Audio and network

| Topic | Payload | Retained | QoS | Declared in |
|---|---|---|---|---|
| `system/audio/{card}/event` | `AudioEvent`: `{card}` is `mixer` for the application streams `audiod` serves, or the driver's card name (`virtio-snd0`) for the card's own stream | no | buffered | `idl/audio.midl` |
| `system/net/{ifname}/link` | `LinkEvent`: published by the driver on every link change and once at start | yes | buffered | `idl/net.midl` |
| `system/net/interfaces` | `InterfaceList`: the interfaces `netd` drives and which is primary | yes | latest | `idl/net.midl` |
| `system/net/{ifname}/addr` | `AddressEvent`: the address `netd` holds on an interface | yes | buffered | `idl/net.midl` |
| `system/events/network/up` | `AddressEvent`: the stack first has an address (again after a lease is lost and regained) | no | latest | `idl/net.midl` |
| `system/net/{ifname}/wifi/state` | `WifiState` | yes | buffered | `idl/wifi.midl` |
| `system/net/{ifname}/wifi/scan` | `ScanEvent`: a scan completed and `Networks` changed | no | latest | `idl/wifi.midl` |

## Who may publish

`messengerd` admits `system/` publishes from uid 0, plus `_snd` and `_audio`
under `system/audio/` only (`sndpolicy::may_publish_audio_event`), and each
dedicated system uid under its own subtree (`messengerd/filter.rs`: `_devd`
`system/devices/`, `_elev` `system/events/elevd/`, `_net` and `_netd` their
link and stack topics). The `publish:` and `subscribe:` permission strings of a
package are in [security-model.md](security-model.md) section 6.

## Probe topics

`idl/topics.midl` declares three probes whose names are all that matter:
`demo/waitany` (`async_echo`'s wait-any check), `topics/depth`
(`messengerctl`'s hostile-depth test) and `system/events/selftest/forbidden`
(its security self-test, which expects the broker to refuse the publish).
Test fixtures that stay undeclared: `system/events/t<N>` and
`session/1/clipboard/changed` in `libs/generated/tests/*`, and the kernel
topic-gate fixtures in `kernel/src/tests/topics_*_suite.rs`.
`system/events/security/denial` and `system/events/audit/overflow` are journal
keys `logd` appends under (`logstore::source`), not topics.
