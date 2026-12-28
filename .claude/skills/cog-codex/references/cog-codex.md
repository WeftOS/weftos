# The cog codex

**Normative.** This page defines what a cog is, where its boundary lies, how cogs compose into an app, and how an
app is rebundled with a different interface without touching its cogs. The decision record is
[ADR-134](../adr/adr-134-cog-codex.md). The `cog-codex` skill loads this page, and the `cog-spotter`,
`cog-gap-scan` and `cog-library` helpers grade code against its checklist (section 7).

The codex builds on these records rather than restating them:

| Record | What this page takes from it |
|---|---|
| [ADR-100](../adr/adr-100-cog-workload-kind.md) | A cog is a workload kind: a signed package, a `cog.toml`, placed by governance. |
| [ADR-122](../adr/adr-122-cog-data-plane-broker.md) | Cogs talk only through the cogbus: `<kind>/<source>` topics with a registered schema and a class (`reading`, `stream`, `blob`), plus services. |
| [ADR-104](../adr/adr-104-sensor-guides-ship-with-sensor-cogs.md) | Every sensor cog ships its guide. |
| Compositional UI symposium ADR-015, ADR-016, ADR-017 (`.planning/symposiums/compositional-ui/adrs/`) | An app is a manifest (`weftos-app.toml`) of surfaces, subscriptions and influences; a surface is a declarative tree of canon primitives bound to topics; an ontology adapter publishes data into topics. |
| `.planning/ontology/ADOPTION.md` section 6 | Data shape defines the interface: the shape of a value picks its viewer (`SubstrateViewer::matches`). |

The words MUST, MUST NOT and SHOULD are used in their RFC 2119 sense.

## 1. What a cog is

A cog is **one job between streams**, packaged so that governance can place it anywhere.

| # | Rule |
|---|---|
| C1 | **One job.** The job fits in one sentence with no "and". If it needs "and", it is two cogs. |
| C2 | **Typed topics in, typed topics out.** Every input and output is declared in `cog.toml` (`[[inputs]]`, `[[outputs]]`) with a kind, a schema id from `contracts/cogs/`, and a class. A cog MAY also talk to **one** outside system (a device, a broker, a socket, an object store); that edge is the only external I/O it has. |
| C3 | **No interface.** A cog renders nothing. It does not draw egui, serve HTML pages for people, speak, or print anything for a person to read. It publishes data; an interface (section 4) renders that data. Health and status go out as `telemetry` readings, not as UI. |
| C4 | **No hidden state.** All state the cog keeps across a restart lives in stores it declares: its data dir (`COGNITUM_COG_DATA_DIR`), its ring, or its blob quota. It does not write to another process's files, a shared database, or global paths. |
| C5 | **Config is not data.** Config is the typed `[config.*]` table, fixed for the life of the run and set at place time. Anything that changes while the cog runs is data and arrives on a topic, including profiles, rules and thresholds a person edits (see `gamepad-map`'s `input.gamepad.profile` topic). |
| C6 | **Governed placement.** It runs where `weaver workload place` puts it, as an unprivileged workload. It does not assume a host, a port it did not declare, or a peer address. |
| C7 | **Portable core.** The job lives in a library that builds for `wasm32` (no sockets, files, threads or clocks in the core; the host passes bytes and time in). A thin native binary does the I/O. Mobile is always in scope. |
| C8 | **Run contract.** `--once` and `--interval N`; one health line per window (`ok`, `no_source` or `no_frames`, with nulls for missing values); `--version`; `--manifest`. It fails honestly and never invents data. |

What is **not** a cog:

- **An app.** An app composes cogs and has an interface (section 3).
- **The platform.** The daemon, cogbus, ingest bridge, workload runtime, cog host, chain and governance are not
  cogs. They hold keys and authority that no cog may hold.
- **A library.** A parser, a DSP routine or a cron parser is a library. It becomes a cog when it runs between
  topics.
- **Firmware.** An MCU leaf is a node. Its host-side owner (for example `mcu-bridge`) is the cog.
- **Glue.** Two lines that rename a field do not need a process. Use `schema-adapter` or call the library.

## 2. Boundary rules

| # | Rule |
|---|---|
| B1 | **Logic stops where the interface starts.** Everything that decides, transforms, filters or stores is in a cog or a library. The interface only subscribes, renders, and sends influences (WSP verbs, ADR-005) or command topics back. |
| B2 | **No reaching in.** A cog or interface MUST NOT read another cog's files, memory, database or device. It reads that cog's topics or calls its declared service. Two processes opening the same device is a boundary bug; the device has exactly one owner cog. |
| B3 | **Schema ownership.** The cog that first publishes a kind owns its schema in `contracts/cogs/`. Consumers adapt to it; they do not fork it. A new version is a new schema id. A consumer that needs another shape puts a `schema-adapter` cog in the path. |
| B4 | **One owner per external edge.** One cog owns each device, broker connection or port. Everyone else uses its topics. |
| B5 | **Commands are topics too.** Changes flow in on a declared command topic (for example `radio.t8l.cmd`), are opt-in, and default to sending nothing (sensor-cog rule 5). |
| B6 | **Placement-blind.** A cog MUST NOT care whether its peers are on the same node. Cross-node traffic uses `weftos://` names and `[mesh_limits]` (ADR-122 section 14). |

## 3. Apps are compositions

An **app** is three layers, each declared, none hidden:

1. **Cogs.** The cog ids and versions the app needs, with their config.
2. **Wiring.** Which output topic feeds which input topic. Wiring is data (the manifest), not code.
3. **Interface.** One or more surfaces (ADR-016) or panels (section 4) that subscribe to topics and send
   influences back.

The app manifest is ADR-015's `weftos-app.toml`, extended with a `[[cogs]]` table and a `[[wiring]]` table:

```toml
id = "app://weftos.fleet-console"
name = "Fleet console"
version = "0.1.0"
supported_modes  = ["desktop", "single-app"]
supported_inputs = ["pointer", "touch"]
surface_refs = ["surfaces/fleet-main.toml"]   # ADR-015 text says `surfaces`; the code (clawft-app manifest.rs) reads `surface_refs`
subscriptions = ["fleet.state/*", "event/fleet-anomaly"]

[[cogs]]                       # what must be placed for this app to work
id = "gateway"
version = "^0.1"
config = { port = 7100 }

[[cogs]]
id = "dedup"
version = "^0.1"

[[wiring]]                     # output -> input, by topic
from = "fleet.state/*"         # gateway output
to   = "dedup"                 # dedup input
```

An app holds no logic of its own. If the interface layer needs a computed value that no cog publishes, the
answer is a new cog or a binding expression (ADR-016), not code in the interface.

## 4. Rebundling: the same cogs, another interface

Because the logic is all in cogs and the interface only subscribes, one composition can ship with any interface:

| Interface | How it binds |
|---|---|
| egui (desktop) | Panels (below), hosted in a `ui://dock` shell or alone. |
| Web | The same egui panels compiled to wasm (eframe web), or a surface rendered by the web canon. |
| Mobile | The same manifest; the host shell renders panels as tabs or a stack instead of a dock. |
| CLI | Subscribes to the same topics and prints them (no CLI command does this yet); influences become subcommands. |
| Voice | The narration contract (symposium ADR-019 Part C) renders the same topics to speech; influences become intents. |
| Data-driven | `SubstrateViewer` dispatch (`crates/clawft-gui-egui/src/explorer/viewers/mod.rs`): the shape of the value picks the viewer, so a new topic gets a default view with no interface code (ADOPTION section 6). Surfaces from `clawft-surface` (ADR-016) promote that default to a declared layout. |

Rebundling changes the interface layer and the manifest's `surface_refs`. It does not change a cog, a schema or the
wiring. If it does, a boundary rule was broken.

### 4.1 egui panels and bundles in one window

| # | Rule |
|---|---|
| P1 | **A panel, not an app.** Each egui interface exposes a panel: a type with `fn ui(&mut self, ui: &mut egui::Ui)` and a declared list of topic subscriptions (and influences it may send). |
| P2 | **No `eframe::App`, no `main`, in the panel crate's library.** The panel does not own the window, the event loop or the frame. `eframe::App::update` in a host calls `panel.ui(ui)` and nothing else. |
| P3 | **Data in by topics.** A panel reads cogbus topics (or the substrate) through the host. It does not open devices, sockets or files, and does not hold a cog's state. |
| P4 | **Standalone through a thin `main`.** A `bin/` (or a separate host crate) wraps one panel in `eframe::run_native` for desktop, and in `eframe::WebRunner` for web. That shim is the only code that knows it is alone. |
| P5 | **Bundles are manifests.** A bundle lists panels (`[[panels]] id, title, default_split`). One host shell builds a single `egui_dock` `DockState` from that list, using `ui://dock` (`crates/clawft-canon/src/dock.rs`), and opens every panel as a tab or split in one window. The host owns the `DockState`, so the layout persists. Here `ui://dock` means the `egui_dock` workspace primitive of ADR-001. DESIGN.md uses the same IRI for an app-level navigation bar; that clash is unresolved. |
| P6 | **Mobile is the same manifest.** On a narrow or touch host, the shell renders the bundle's panels as tabs or a stack instead of a dock. Panels do not know which. |

So "several egui apps in one window" is a bundle manifest of panels, opened by the dock host. It works once each
app is a panel (P1 to P3).

### 4.2 The panel manifest (draft)

A panel is declared in its own `panel.toml`, beside the panel crate, **not** in `cog.toml`: a cog has no
interface (C3). A cog may ship a companion panel in the same repository (for example an `ld6004-radar` cog with an
`ld6004-scope` panel), but as a separate crate and manifest, never inside the cog process.

```toml
# panel.toml
id      = "panel://weftos.ld6004-scope"
title   = "LD6004 scope"
version = "0.1.0"

reads   = ["radar.ld6004.targets/*", "telemetry/ld6004-*"]   # cogbus kinds (ADR-122), schema ids from contracts/cogs
influences = ["op:radar.ld6004.probe"]                       # ops the panel may ask for; never a direct call
requires   = ["cap:sensors.read"]                            # the host refuses to mount without these
size    = { min = [320, 240], preferred = [640, 480] }
targets = ["native", "wasm"]                                 # egui desktop, egui web
surface = "surfaces/ld6004-scope.toml"                       # optional ADR-016 description for non-egui hosts
standalone = "bin/ld6004-scope.rs"                           # thin main (P4)
```

| # | Rule |
|---|---|
| P7 | **Actions are influences.** A panel never calls a cog, a tool or an API directly. It asks for an operation by id (ADR-005 verbs, or an op id in the host's ops table). The host routes it through the governed ops path, so permissions and the ledger apply the same as for MCP and HTTP callers. |
| P8 | **Capabilities gate mounting.** `requires` lists the capabilities the panel needs. The host maps roles to capabilities and does not mount a panel whose `requires` it cannot grant. Removing a grant unmounts the panel. |

The app (bundle) manifest lists `[[panels]]` by id, next to its `[[cogs]]` and `[[wiring]]`. It states what
must run. It does not place anything: placement stays with `weaver workload place` and governance. A web host
mounts a panel through its `wasm` target, or renders its `surface` description natively. Both read the same
`reads` and send the same `influences`.

### 4.3 Panels and the primitive canon (domain model to GUI)

The compositional-UI symposium (`.planning/symposiums/compositional-ui/adrs/`) already defines how a domain model becomes a GUI. A panel's `surface` is that work applied to cog topics. It adds no second vocabulary. Every one of those ADRs is still **Proposed**, so these rules are only as firm as they are.

| # | Rule | Depends on |
|---|---|---|
| P9 | **A surface is a tree of canon primitives.** `surface` points at an ADR-016 surface description (TOML, or the Rust builder in `crates/clawft-surface`). Its nodes are canon primitives only (`ui://…`; 25 with ADR-013, -014 and -020, which is the ceiling). A panel never invents a widget type. Anything the canon lacks goes in a Tier-B `ForeignSurface` and follows the promotion path. | ADR-001, -002, -013, -014, -016, -020 |
| P10 | **Pick primitives by the reverse-DDD mapping.** Read a cog's contract as a domain model and map it with ADR-010. A cog's live state (the thing you drill into) is the aggregate root, so `ui://surface`. A reading's fields are value objects, so `ui://field` or `ui://gauge`. Repeated readings are a collection: `ui://list`, `ui://table`, `ui://tree` or `ui://plot`, chosen by shape. The input topic is the repository: `subscribe` to the topic's IRI. Events the cog emits are domain events: `observe`. An influence (P7) is an action: `ui://pressable` bound to the op id. Precondition checks are invariants: the `AffordanceGate` on the primitive head. A view across two bounded contexts renders `ui://context-map` and translates IRIs at the boundary. Note: ADR-009 and ADR-010 call `ui://context-map` Tier-A, but ADR-001's canon table does not list it; that is unresolved in the symposium set. | ADR-010, -009 |
| P11 | **Sensor I/O cogs use the sensor primitives.** A presence, radar, ToF or environmental ingress cog (section 8.3) renders with the ADR-020 primitives (`ui://radar-sensor` and the rest), driven by the cog's own reading topic. It never uses a bespoke plot. The radar primitive keeps `range-m` nullable: a Doppler-only part (the ADR-020 correction) must not show a range. | ADR-020 |
| P12 | **Topics reach the surface through one adapter.** `reads` are cogbus topics. The host turns them into substrate state through an ADR-017 `OntologyAdapter` (`crates/clawft-substrate/src/adapter.rs`), whose deltas feed the ADR-004 state-diff tree. That adapter declares its topics, and its permissions are checked by governance. **No cogbus adapter exists yet** (the adapters in `clawft-substrate` cover kernel, mesh, chain, network, presence, mic and similar). It is the one missing piece between cogs and surfaces, and the first thing to build for P9 to P11. | ADR-017, -004 |
| P13 | **Heads, returns and witnesses carry over.** Every primitive frame carries the six head fields (ADR-006). An interaction emits a `CanonResponse` on `ux/returns` (ADR-007). An influence carries the `goal_id` it serves and is witnessed (ADR-008, ADR-009 seat and witness rules). The governed ops path in P7 is where this happens. | ADR-006, -007, -008, -009 |
| P14 | **Capture lives in a cog, not a panel.** A panel never opens a microphone, a camera or a screen. Capture belongs to an ingress I/O cog (`audio-in`, `camera`; ADR-011 calls it the capture sidecar). The panel shows what it gets through topics, under the ADR-012 privacy flags and the kernel-composed tray chip. | ADR-011, -012 |

The two panel forms, the egui crate (native and wasm) and the `surface` description, must show the same primitives for the same topics. The egui form uses the canon's egui mappings (ADR-001's egui column). This is what lets a bundle be rebundled under a web, mobile, IDE (ADR-018) or voice host without rewriting the domain logic.

## 5. Anti-patterns, with real examples

| Anti-pattern | Breaks | Example in the repos (2026-12-11) | Fix |
|---|---|---|---|
| The interface owns the device | B2, B4, P3 | `weftos-cogs/crates/cog-ld6004-scope/src/link.rs` opens the LD6004's serial port itself, while the `ld6004-radar` cog owns the same part. The same scope also exists on WeftOS branch `wip/main-checkout-2026-10-28` as `crates/weftos-ld6004-scope`. | The scope subscribes to `ld6004-radar`'s topics. Probe and config commands go through a command topic owned by the cog. |
| The app owns `eframe::App` | P1, P2, P5 | `cog-ld6004-scope/src/app.rs:257`, `cog-t8l-scope/src/app.rs:469` and WeftOS `crates/weftos-room-scope/src/lib.rs:353` each implement `eframe::App` with their logic in `update`. None exposes a panel, so none can share a window. | Move the body of `update` into `Panel::ui`, put a thin `main` beside it, and register the panel in a bundle. |
| A cog without a manifest | C2, C6 | WeftOS branch `w2/venq-xensiv-cog`: the commit calls `crates/weftos-venq-xensiv` an "owner cog", but it has no `cog.toml`, and it does three jobs (router RPC in, SenML to mesh, MQTT mirror out). | Split it: router ownership goes to `mcu-bridge` (one owner per edge, B4), and the MQTT mirror becomes `mqtt-bridge`. Each gets a manifest. |
| Two jobs in one process | C1 | The seed store's `ring.rs` (branch `rup8/importer`) both buffers durably and uploads segments to a bucket. | `durable-ring` (being built) and `segment-uploader`. |
| State through the side door | C4, B2 | Tests and tools that write into a real `~/.weftos` rather than the cog's data dir. | Use the declared data dir; never a global path. |
| Config that changes at run time | C5 | (Avoided in the repo: `gamepad-map` takes profiles on a topic rather than rereading a config file.) | Keep doing it that way. |
| Logic in the interface | B1, section 3 | An interface that computes the "healthy" count itself rather than binding `count(...)` (ADR-016) or reading a cog's summary topic. | A binding expression, or a `window-aggregate` cog. |

## 6. Grades

Every candidate, library entry and finding gets one grade:

| Grade | Meaning |
|---|---|
| `fits` | Passes every applicable check in section 7 as it stands, or would with packaging only (a manifest, a thin binary). |
| `split` | Holds one or more cogs, but has more than one job, an interface mixed in, or reaches into another's state. Name the pieces. |
| `not-a-cog` | Platform, library, firmware, app, interface or glue (section 1, "What is not a cog"). |

## 7. Checklist

The spotter and the scanner apply these checks to a candidate, in this order. Record the failing check ids.

| Id | Check | Fail means |
|---|---|---|
| K1 | Can you state the job in one sentence with no "and"? | `split` (two jobs) or `not-a-cog` (no job) |
| K2 | Is it between streams: a topic or one outside system in, a topic out (or the reverse)? | `not-a-cog` (library or glue) |
| K3 | Does it draw, serve pages, speak or print for people? | `split` (separate the interface) |
| K4 | Does it hold daemon keys, chain, governance or placement authority? | `not-a-cog` (platform) |
| K5 | Does it run on an MCU or in firmware? | `not-a-cog` (firmware; its host owner may be a cog) |
| K6 | Does it read another component's files, memory, database or device, or open a device another cog owns? | `split` (B2/B4) |
| K7 | Does all durable state sit in stores it would declare? | `split` if not |
| K8 | Is run-time change on topics, not rereads of config? | `split` if not |
| K9 | Can the core build for wasm32 with I/O pushed to a thin host? | `fits` with work: note the effort |
| K10 | Does an existing or building cog already do this job (library)? | Reuse it; do not propose a new cog |
| K11 (egui) | Is the logic inside `eframe::App::update`, or does the app read cog state directly instead of topics? | `split` (P1 to P3) |
| K12 (I/O) | Does an I/O cog declare `direction`, its outside edge (`interfaces` or `[[devices]]`), and its credentials only as `secret_refs`? | `split` if a secret sits in `[config.*]` or argv; otherwise fix the manifest |

A candidate that passes K1 to K8, K11 and K12 is `fits`. K9 sizes the work. K10 decides between building and reusing.


## 8. Input/output cogs

An **I/O cog** owns exactly one outside edge: a device, a bus, a protocol endpoint or an outside service. It is the only component that touches that edge (B4). Everything else in an app reaches the edge through the I/O cog's topics. A cog with no outside edge is a **transform** (topic in, topic out) and is not an I/O cog.

### 8.1 Direction

`direction` is a new key in `[cog]`. It sits beside `category`; it does not replace it.

| `direction` | Meaning | Topics |
|---|---|---|
| `ingress` | Reads the outside edge and publishes onto cogbus | outputs only (plus control inputs) |
| `egress` | Subscribes on cogbus and writes or calls out to the outside edge | inputs only (plus status outputs) |
| `both` | Owns a two-way edge: a link, a bridge or a request/response service | inputs and outputs |
| `none` | Transform; no outside edge (the default when the key is absent) | inputs and outputs |

`category` stays the **domain** axis already used by every cog on cogs.weavelogic.ai: `ai`, `signal`, `presence`, `health`, `industrial`, `network`, `developer`, `wearable`. Do not put `egress` or `ingress` in `category`: one key would then carry two meanings, and the catalog groups by domain. A hub egress such as the platform `cp` client is `category = "network"`, `direction = "egress"`.

### 8.2 The I/O manifest

An I/O cog uses the ADR-100 `cog.toml` unchanged, plus three optional `[cog]` keys:

```toml
[cog]
id = "mqtt-bridge"
name = "MQTT bridge"
version = "0.1.0"
category = "network"
direction = "both"                 # 8.1
interfaces = ["net"]               # the outside edge: uart, i2c, can, camera, audio-in, audio-out,
                                   # sdr, npu, mcu, keyboard-out, net, none
secret_refs = ["mqtt/broker-cred"] # names only; values never appear in this file
requires_caps = ["cap:mqtt.publish"]   # what a caller or wiring needs to use this cog
twin = "crates/…/mqtt.rs"          # optional: the in-tree code this cog duplicates or replaces

[[devices]]                        # device edges only: path=, netdev=, socket=, access=ro
netdev = "can*"

[config.broker_url]                # config is a table per key (ADR-100), not a [[config]] array
type = "string"
label = "Broker URL"
description = "mqtts://host:8883"

[[inputs]]
topic = "telemetry"
schema = "telemetry.v1"
policy = "drop-oldest"

[[outputs]]
topic = "mqtt.msg"
schema = "mqtt.msg.v1"

[[allowed_commands]]               # control verbs the host may send
```

Rules:

- **I1, one edge.** One I/O cog per outside edge. Two cogs never open the same device (B4); a second reader subscribes to the owner's topics. `spectrum` reads `sdr-pluto-rx`'s `iq.cs16`, and never opens the radio itself.
- **I2, declare the edge.** `interfaces` names the edge and `[[devices]]` the exact nodes. `interfaces = ["none"]` on a cog that opens a device or a socket is a manifest bug.
- **I3, secrets are references.** A credential is a name in `secret_refs`. The node host resolves it from its secret store at start and hands the value over as an environment variable or a 0600 file. A secret never sits in a `[config.*]` default, a config value, argv or a topic. A cog that takes a token as config fails K12. The deprecated `bridge` `config.token` is the known case, and the manifest itself already marks it deprecated.
- **I4, caps are requested, not taken.** `requires_caps` lists the `cap:` names a caller needs. Governance grants a cog its own caps at place time (`weaver workload place`, ADR-100). The cog never escalates at run time. The cap name space is ADR-134 open question 3. The platform-infra cp caps (`card.read`, `github.read` and so on) match the planned weavemesh ledger caps, so the codex uses the same names under `cap:`.
- **I5, governed and signed.** An I/O cog ships as a signed package (COG-008: signed-only install, pinned release key). It runs only where governance placed it. An egress additionally needs a human approval of where it may call out: on cp that is the owner or admin role, and every grant and removal is recorded on the cogbus signed ledger. A cog never holds the signing key or the ledger (K4).
- **I6, a loss is counted.** An ingress reports what it dropped (for example `spectrum` and `sdr-pluto-rx` loss fields). An egress reports what it could not deliver. When that matters, put the durable ring cog in front (8.4).

### 8.3 Inventory: cogs in weftos-cogs

The catalogue source for cogs.weavelogic.ai is `weftos-cogs/src/cogs`. In the status column, "main" means on `origin/main` and in the v0.1.3 release; "branch" names the only branch it is on.

The `Topics` column gives cogbus topics as in → out. "api" means a pre-ADR-122 cog that serves readings on its own HTTP `[api]` and declares no `[[inputs]]`/`[[outputs]]` yet (follow-up: give each an `[[outputs]]` reading topic).

| id | status | direction | domain | outside edge | topics (in → out) | manifest keys beyond the base |
|---|---|---|---|---|---|---|
| audio-in | exists, main | ingress | signal | ALSA capture `/dev/snd/pcmC*D*c` (ro) | → `audio.pcm`, `telemetry` | `[[devices]]` |
| audio-out | exists, main | egress | signal | ALSA playback `/dev/snd/pcmC*D*p` | `audio.pcm` → `telemetry` | `[[devices]]` |
| camera | exists, main | ingress | signal | V4L2 `/dev/video*` | → `video.frame-ref`, `video.frame`, `telemetry` | `[[devices]]` |
| can-fd | exists, main | ingress | industrial | SocketCAN `can*` | → `can.frame`, `telemetry` | `[[devices]] netdev` |
| sdr-pluto-rx | exists, main | both | industrial | PlutoSDR (IIO) | → `iq.cs16`, `sdr.status`, `svc.sdr` | service topic `svc.sdr` |
| npu-infer | exists, main | both | industrial | NPU runtime | → `svc.infer`, `telemetry` | `[resources]`, service topic |
| mcu-bridge | exists, main | both | industrial | MCU router socket `/run/arduino-router.sock` | → `svc.mcu`, `telemetry` | `[[devices]] socket` |
| bridge | exists, main | both | network | HTTP to a Seed / peer relay | api | `config.key_file` (Ed25519); `config.token` deprecated (fails I3) |
| board-telemetry | exists, main | ingress | industrial | sysfs | api | |
| bme280 | exists, main | ingress | signal | I2C | api | |
| sen0213-ecg | exists, main | ingress | health | I2C | api | |
| sen0628-tof | exists, main | ingress | presence | I2C | api | |
| sound-detect | exists, main | ingress | presence | I2C | api | |
| hlk-as201 | exists, main | ingress | presence | UART | api | |
| ld1040c-motion | exists, main | ingress | presence | UART + GPIO | api | |
| ld2450-radar | exists, main | ingress | presence | UART | api | |
| ld6002-radar | exists, main | ingress | health | UART | api (no `[api]` table) | |
| ld6004-radar | exists, main | ingress | presence | UART | api | |
| rd-03e | exists, main | ingress | presence | UART | api | |
| mentra-live | exists, main | both | wearable | ADB / network to the glasses | api | `interfaces = ["none"]` (fails I2) |
| catalog | exists, main | egress (serves HTTP) | developer | HTTP listener | api | an interface; see K3 |
| bme680 | building, branch `feat/bme680-cog` | ingress | signal | I2C | api | |
| ld1125h-radar | building, branch `feat/ld1125h-radar-cog` | ingress | presence | UART | api | |
| t8l-link | building, branch `feat/t8l-radio-cogs` | both | industrial | UART radio link | `radio.t8l.cmd` → `radio.t8l.state`, `radio.t8l.event`, `input.gamepad.frame` | |
| gamepad-in | building, branch `feat/t8l-radio-cogs` | ingress | developer | gamepad device (`config.device`) | → `input.gamepad.frame` | `interfaces = ["none"]` (fails I2) |
| virtual-pad-out | building, branch `feat/t8l-radio-cogs` | egress | developer | virtual gamepad device | `input.gamepad.mapped` → | `interfaces = ["none"]` (fails I2) |
| key-out | building, uncommitted | egress | developer | keyboard injection | `input.gamepad.frame`, `input.gamepad.profile`, `input.key.ctl` → `input.key.out` | `interfaces = ["keyboard-out"]` |

Transforms (`direction = "none"`), listed so nobody adds an edge to them: `asr`, `assistant`, `tts`, `wake-word`, `vision-detect`, `spectrum`, `can-anomaly`, `npu-consumer`, `gamepad-map`, `key-in` (building, uncommitted; reads `input.key.event`, which a host-side ingress has to feed).

### 8.4 Inventory: software I/O cogs (new)

These come from the software cog library (`weftos-cogs/docs/cogs/software-cogs.toml`). Only the ring is being built; the rest are designed only.

| id | status | direction | outside edge | topics | where |
|---|---|---|---|---|---|
| ring (durable ring) | building | both (intake mode owns a TCP NDJSON endpoint; relay and output modes are transforms) | TCP NDJSON intake | `<in>` → `<out>`, passthrough body | core `crates/cog-ring` (uncommitted, worktree `cogs-ring`); cog `src/cogs/ring` not yet written; WeftOS `weftos-ring` branch superseded |
| gateway | candidate (spike only) | ingress | TCP/HTTP intake from field devices | → `<kind>/<source>` | fleet-messaging spike (private notes) |
| collector | candidate (spike only) | egress | store or upstream sink | `<kind>/<source>` → | fleet-messaging spike |
| mqtt-bridge | candidate | both | MQTT broker | `mqtt.msg` ↔ topics | lift from `weftos-venq-xensiv` `mqtt.rs` (branch `w2/venq-xensiv-cog`) |
| segment-uploader | candidate | egress | object store (S3/GCS) | `blob` segments → | lift from `tools/weftos-seed-store` uploaders (branch `rup8/importer`) |
| mqtt-ingress | candidate | ingress | MQTT 3.1.1/5 server endpoint (devices connect with no outside broker) | → `<kind>/<device>` | new; same job as the spike gateway for MQTT |
| kafka-bridge, nats-bridge, amqp-bridge, vda5050, opcua-bridge, modbus-bridge, serial-bridge, object-upload, http-export, notify | idea | per row in the library | AGV master, OPC UA, Modbus, serial, object store, HTTP, chat | not fixed yet | `software-cogs.toml` |
| cp egress (platform-infra hub) | designed | egress, `category = "network"` | forwarded-bearer HTTP to an environment's cp | n/a (in-process trait, v1) | `platform-infra/docs/mcp/CONTRACT.md` |

Protocol bridges share one topic-map contract (topics, direction, schema mapping, QoS and ack mapping, `secret_refs`; no wildcard mirroring by default), described in the software cog library. cogbus itself is not MQTT, Kafka or NATS compatible.

Known gap: the ring cog needs per-edge topics. ADR-100 fixes `[[inputs]]` and `[[outputs]]` in the signed manifest, so today each edge is packed as its own small package. A place-time topic parameter needs an ADR-100 amendment (owner decision).
