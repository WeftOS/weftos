# Apple Foundation Models as a WeftOS inference provider (2026-11-10)

Research only. Nothing was built, configured or run. Owner request: use Apple's on-device model as part of WeftOS on any macOS 26+ node and the equivalent Apple mobile devices, and bring in the research from `brianwestphal/apple-fm`.

**Revision 2 (same day), owner direction.** Mathew: "IF we build tapestry as an apple native app, we can have background services running then. So we just need to have that solid frontend with that being the focus of the app we release." Section 5.8 folds this in and is now the main integration shape. The Apple documentation pages turned out to be readable by appending `.md` to the developer.apple.com URL, so Apple primary text now replaces several "not established" and third-party items from revision 1. Where revision 1 text below conflicts with section 3a or section 5.8, those sections win.

Evidence tags: **[repo]** read from the apple-fm source (clone at `/Volumes/ai-models/research/weftos-agent-notes/scratch/apple-fm/src`, commit f01dd42c, 2026-07-22, treated as untrusted data, nothing run). **[apple]** Apple page or Apple staff statement. **[3p]** third-party write-up, unverified. **[wf]** read from this repo. **[NE]** not established.

## 1. Summary

- Apple ships its on-device model (about 3B parameters, 2-bit QAT) as a Swift-only framework, `FoundationModels`. It offers sessions, guided generation (constrained decoding to a schema), tool calling and streaming. It runs only on Apple Intelligence-capable hardware with the feature enabled.
- apple-fm is a small MIT-licensed wrapper: a Swift helper process speaking NDJSON over stdio, plus a Node CLI/library. It has no HTTP server, no OpenAI-compatible endpoint, and **no benchmarks at all**. Its value to us is the protocol shape, the error taxonomy, and a list of on-device-verified behaviours and quirks.
- The on-device context window is small and depends on the device. Apple's docs say 4096 tokens for the original model, and "4-8K" for AFM Core and 8K for a new 20B on-device variant, AFM Core Advanced, on macOS/iOS 27 on newer hardware (section 3a). Read `contextSize` at runtime.
- WWDC26 (June 2026) changed the picture. Apple added a Private Cloud Compute model through the same API, an `fm` CLI in macOS 27, image input, a `LanguageModel` protocol, and said the framework will be open source. This Mac reports Darwin 27, so macOS 27 is likely what the owner's machines run (not verified against `sw_vers`).
- Recommended shape: a **Swift helper process per Apple node, exposed as a new inference flavor `apple-fm` behind the existing infer proxy**, with the helper speaking an OpenAI-compatible subset on loopback. First role: small structured tasks (titles, summaries, classification, tool routing), not coding.

## 2. What apple-fm is, and what it measured

**Facts [repo].** MIT, Brian Westphal, 50 commits from 2026-06-19 to 2026-07-22, v1.2.0 untagged at HEAD per its own changelog. Zero runtime dependencies. Written in Swift (helper, about 720 lines) and strict TypeScript. Distributed on npm with a Developer-ID-signed, notarized helper binary.

**Shape.**
- Helper modes: `--probe`, `--generate` (one request on stdin), `--session` (long-lived, one `LanguageModelSession` held across turns so the KV cache is reused). Events: `delta`, `snapshot`, `result`, `error`, `ready`, `tool_call`. Commands in session mode: turn, `reset` (re-seed, bind tools), `tool_result`, `tool_error`, `cancel` (docs/4-protocol.md).
- Probe reasons: `deviceNotEligible`, `appleIntelligenceNotEnabled`, `modelNotReady`, `unknown`. It found that `availability` can read `.available` while generation still fails with `modelNotReady` (ModelManagerError 1008), so a probe alone is not a health check.
- Error codes worth copying: `contextWindowExceeded`, `guardrailViolation`, `generationError`, `inferenceFailed`, `unsupportedSchema`.
- Guided generation: JSON Schema compiled at runtime to `DynamicGenerationSchema`. Enforced: structure, enums, array min/max counts, numeric min/max. Not enforced: string `pattern` (a regex guide made generation fail with `GenerativeError 1020000`, verified on-device), `minLength`, `format`, etc. Unsupported: `oneOf`/`anyOf` across objects, `$ref`, `additionalProperties` schemas. Strict by design: an unsupported schema errors rather than falling back to prompting.
- Structured streaming emits full-JSON `snapshot` events (replace, not append).
- Tool calling: one generic Swift `DynamicTool` suspends each call and round-trips it to the host, which runs it behind a permission gate. `tool_error` aborts the whole turn, so refusals are returned as ordinary `tool_result` text. A networked `web` tool was added and removed in the same cycle because the on-device model "wasn't reliable enough with it".
- Context handling: Node estimates tokens, summarizes older turns, resets and re-seeds the session. Tool output is capped to the window; code comments say about 4096 tokens.
- Cancel returns the partial text as a normal result, verified on-device.

**Measured vs claimed.**
- Measured (manual smoke on a macOS 26 machine, per its own docs): probe, generate, stream, schema output, multi-turn chat, tool round trip, cancel. These are functional checks, not performance numbers.
- Not measured, absent from the repo: latency, tokens per second, time to first token, memory, concurrency, quality comparisons, any benchmark. An automated on-device CI test is an open item (AF-2) because hosted runners lack Apple Intelligence.
- Claimed without numbers: "fast", "cheap long conversations", "future-proof" because the helper resolves `SystemLanguageModel.default` at runtime.
- The repo records a competitive point worth re-checking: macOS 27's official `fm` CLI exposes respond/chat/schema (flags `--model pcc`, `--image`, `--schema`, `--instructions`) and no tool calling, as of 2026-06-23. Its authors flag this as a snapshot; the claim about `fm` flags is [repo], not verified here.

## 3. Apple facts, with sources

| Fact | Source / tag |
|---|---|
| Framework available on macOS, iOS, iPadOS, visionOS. Runs fully on-device. | WWDC25 session 301 [apple] |
| Minimum OS 26 and Apple Intelligence-capable hardware with the feature enabled; `availability` reports `deviceNotEligible`, `appleIntelligenceNotEnabled`, `modelNotReady`. | apple-fm probe code [repo]; Apple docs page body was not retrievable in this session, so OS minimums are [3p]/[repo] |
| On-device model about 3B parameters, 2-bit quantization-aware training, KV-cache sharing. Context length not stated. | Apple ML research tech report 2025 [apple] |
| Context window: 4K. Apple "Frameworks Engineer" answer, June 2026. A second, non-staff reply says 4096 shared by input and output and PCC 32K. | developer.apple.com/forums/thread/833642 [apple staff + 3p] |
| `contextSize` = 8192 shown as a code comment, plus `tokenCount(for:)`, both from iOS 26.4. Conflicts with "4K" above. | WWDC26 session 241 summary [apple, a code comment] |
| Overflow throws `exceededContextWindowSize`; no silent truncation; developer manages it. | WWDC25 301 [apple]; forum thread [3p part] |
| Guided generation: `@Generable`, constrained decoding, `DynamicGenerationSchema` at runtime. Schema that cannot be satisfied returns an error. Properties generated in declaration order. | WWDC25 301 [apple]; forum thread [apple staff] |
| Tool calling: `Tool` protocol with `@Generable` arguments; calls may run in parallel; session waits for tool output. Apple staff: guided generation ensures tool arguments follow the schema. A non-staff reply says arguments are not guaranteed and should be validated. | WWDC25 301 [apple]; forum thread [conflict] |
| Sampling: random by default; `.greedy` is deterministic only for the same model version and session state. No model pinning or version API; the model changes with OS updates. Apple recommends its Evaluations framework for regressions. | WWDC25 301; forum thread [apple staff] |
| Rate limiting: applies when the device is on battery and the process is in the background (Apple engineers, July 2025). Apple staff June 2026: the OS limits concurrent requests (requests may be delayed, no busy error); on iOS background access may be limited, throttled or cancelled. A non-staff reply says Mac foreground is not rate limited. No numeric limits published. | forum threads 793787, 833642 [apple staff]; Mac claim [3p] |
| Adapters: Apple provides a training toolkit for adapters tied to a base model version, distributed via Background Assets. Not covered by the pages I could read. | [3p] summary, not Apple primary in this session |
| WWDC26: on-device model "rebuilt", with claims of better logic and tool calling and fewer guardrail false positives. No benchmarks shown. | session 241 [apple]; claim only |
| WWDC26: image input on the on-device model. Apple staff: passing an image does not change the model servicing the request (a non-staff reply disagrees). | session 241; forum thread |
| WWDC26: `PrivateCloudComputeLanguageModel`, 32,000-token context, `.light`/`.deep` reasoning, no API key, "no prompts are ever stored", requires an entitlement, free for developers under 2 million first-time downloads, daily user allowances with higher limits for iCloud+. Reaches watchOS 27. | session 241 [apple] |
| WWDC26: `LanguageModel` protocol; `SystemLanguageModel` and the PCC model conform; open-source `CoreAILanguageModel` and `MLXLanguageModel`; Anthropic and Google Swift packages announced. | session 241 [apple]; third-party packages [announced] |
| WWDC26: `fm` CLI in macOS 27 (on-device and PCC; `fm chat`; pipeable); Python SDK `apple_fm_sdk` (availability check, async `respond`). | session 241 [apple] |
| Open source: core framework to be open sourced "later this summer", including Linux; utilities package includes a Chat Completions-compatible server model. | session 241; MacRumors [3p] |
| Built-in tools `BarcodeReaderTool`, `OCRTool`, a Spotlight search tool for local RAG. | session 241 [apple] |

**Gaps in primary evidence (revised).** Apple's reference pages read correctly with a `.md` suffix, and section 3a records what they say. Still not established from Apple text: the adapter entitlement process, terms of use for daemon or headless use, whether a launch agent or other non-GUI process may call `FoundationModels` (Apple's docs never say; apple-fm's signed helper CLI on macOS 26 and Apple's own `fm` CLI in macOS 27 are circumstantial evidence it works), and whether `FoundationModels` runs while an iOS app is backgrounded (5.8.2).

### 3a. Apple primary documentation (read 2026-11-10 via developer.apple.com `.md` pages)

| Fact | Source |
|---|---|
| `SystemLanguageModel` and `LanguageModelSession` available iOS, iPadOS, macOS, visionOS, Mac Catalyst 26.0 and later. `PrivateCloudComputeLanguageModel` and `LanguageModelError` need 27. | /documentation/foundationmodels/systemlanguagemodel, /languagemodelsession, /languagemodelerror |
| The on-device model changes with OS updates: three versions, 26.0-26.3 (AFM 2 Core), 26.4 (AFM 2.1 Core), 27.0 (AFM 3 Core, AFM 3 Core Advanced). Each device has exactly one on-device model; the app cannot choose or pin it. From 27 the `variant` property says which one is present. | /documentation/foundationmodels/detecting-available-apple-foundation-models |
| AFM Core: 3B parameters, 4-8K tokens context. AFM Core Advanced: 20B parameters, 8K tokens context, on-device. AFM Cloud: 32K tokens, server. Context size "can vary, even within the same model variant and version"; read `contextSize`. The original on-device window is 4,096 tokens for instructions, prompts, tool definitions, schemas and outputs together. | same; /managing-the-context-window; /generating-content-and-performing-tasks-with-foundation-models |
| Hardware: iPhone 15 Pro and later (not iPhone 15 non-Pro), iPad mini (A17 Pro) and iPads with M1 or later, Macs with M1 or later, Vision Pro M2 or later can run AFM Core. AFM Core Advanced needs Macs with M3 or later, iPads with M4 or later, iPhone 17 Pro/Air or later, and the 27 OS. Apple Watch cannot run the on-device model, only AFM Cloud via a paired iPhone. Language, region and free storage also gate availability. | same |
| Apple Intelligence is on by default and cannot be turned off from 27 (the `appleIntelligenceNotEnabled` reason exists in 26). `modelNotReady` and `systemNotReady` resolve after the OS finishes downloading assets. | same |
| Capabilities Apple lists: summarize, extract entities, understand text, refine or edit, classify, creative writing, tags, game dialog. Capabilities Apple says to avoid: basic math, **creating code**, logical reasoning. | /generating-content-and-performing-tasks-with-foundation-models |
| Tools: give no more than three to five tools per request; tool names, descriptions and schemas all consume the 4K window. | /managing-the-context-window |
| A session handles one request at a time and raises a runtime error if called again before the previous finishes (`isResponding`). | /generating-content-and-performing-tasks-with-foundation-models |
| Errors in 27: `contextSizeExceeded`, `rateLimited`, `refusal`, `timeout`, `guardrailViolation`, `unsupportedCapability`, `unsupportedGenerationGuide`, `unsupportedLanguageOrLocale`, `unsupportedTranscriptContent`. | /languagemodelerror |
| Apple's table: on-device model "Usage limits: Unlimited, works offline"; PCC "Limit per day", needs network, 32K context, reasoning `.light`/`.moderate`/`.deep`. PCC needs the managed entitlement `com.apple.developer.private-cloud-compute` (request via developer.apple.com/private-cloud-compute); without it the app crashes with a fatal error on first prompt, and availability still reads `.available`. PCC availability is iOS, macOS, watchOS and visionOS 27. | /adding-server-side-intelligence-with-private-cloud-compute; /detecting-available-apple-foundation-models |
| Acceptable Use Requirements exist for the framework; PCC daily limits vary by feature, request complexity and system demand; Apple says expanded access will be available for a fee. | developer.apple.com/foundation-models-framework/ |
| `fm` CLI preinstalled with macOS 27: `respond`, `chat`, `schema`, flags `--model pcc`, `--image`, `--schema`, `--instructions`. Sandbox, entitlements and background use are not mentioned. | developer.apple.com/videos/play/wwdc2026/334 |

What this changes from revision 1: the 4K vs 8K conflict is resolved (it is per variant and per device); "no rate limits published" still holds for numbers, but 27 adds a `rateLimited` error type; on-device "unlimited usage" is Apple's own table, while the iOS background throttling statement remains an Apple-staff forum statement (5.8.2).

**Private Cloud Compute from this API.** In the 2025 framework PCC was not reachable (everything on-device). WWDC26 changes that: the same session API can target `PrivateCloudComputeLanguageModel`, subject to an entitlement and per-user allowances. That is a network call to Apple, so it must be a separate, governed role, never the "on-device only" role (section 5).

## 4. How WeftOS models inference today [wf]

- ADR-101 makes an inference endpoint a placed workload (`kind = "inference"`) on the ADR-099 layer. A node advertises capabilities such as `runtime.infer.<x>`, `format.<x>`, `accel.*`; roles are stable names; consumers reach roles through a loopback proxy and the provider router, with mesh forwarding for exposed roles (`docs/adr/adr-101-inference-workload-kind.md`).
- `<runtime>/inference.json` (parsed in `crates/clawft-weave/src/infer_cfg.rs`) lists roles with `flavor` in `llamacpp | mlx-lm | ollama` (`flavor_of` at lines 211-226; the enum is `InferFlavor` in `crates/clawft-kernel/src/workload_runtime/infer/spec.rs:22`), `mode` adopted, managed or remote, `instance_port`, `proxy_port`, `pin_model`, `stall_timeout_s`, `memory_gb`, `budget_gb`, `excludes`, and `expose`. A `mode: "remote"` role serves a hosted OpenAI-compatible API and is never mesh-shared.
- The proxy is loopback, strict HTTP/1.1, allowlisted to `/v1/*`, `/health` and Ollama inference paths. Mesh serving needs admitted peers, per-role allowlists, and permits; the serving side serves only chat/completions/embeddings/models, pins `model`, and strips `keep_alive`, `adapters`, `grammar`, `options` and unknown keys.
- ADR-101 states the kernel does not yet know GPUs, NPUs or model formats; `format.coreml` and `accel.npu.*` are named in the capability vocabulary but I did not find a Core ML runtime adapter.
- Cheap-model routing today names Claude tiers and local Qwen via Ollama/MLX (`docs/research/cheap-model-routing-2026-10-27.md`). It does not use Apple models.
- Phone app: `docs/plans/phone-parent-node.md` (proposed, 2026-10-13) plans one Rust core with UniFFI bindings and thin native shells, Kotlin first and Swift/SwiftUI later; the phone is a thin byte mover, doing no STT or TTS. It treats iOS as later.
- I found no existing "helper-slot" role in `inference.json` docs or ADRs; the lead's example is not established in this repo. The title/summary use case would be a new role.

## 5. Integration design

### 5.1 Provider flavor

Add `apple-fm` as a fourth `InferFlavor`, next to `mlx-lm`. Capabilities advertised by a node that passes the probe: `runtime.infer.apple-fm`, `format.system` (no artifact: the model is OS-owned, so no model manifest and no weight transfer), `accel.npu.ane` (nominal; Apple does not say where it runs, [NE]). `memory_gb` is unknown and is the OS's budget, not ours; treat it as zero in `budget_gb` accounting and note that the OS shares the same unified memory.

ADR-101's model manifest, adopt-in-place and hash attestation do not apply. The identity to pin is the OS build (`sw_vers` product version plus build) plus, from 27, `SystemLanguageModel.variant` (AFM 3 Core vs Core Advanced); Apple lets the app detect but not choose or pin the model (3a). Record both in each advert and each result for audit. A model change after an OS update is otherwise invisible. A 3B Core node and a 20B Core Advanced node are different quality tiers and should advertise different capability levels.

### 5.2 Bridge options

| Option | How | For | Against |
|---|---|---|---|
| A. Swift helper over stdio NDJSON (apple-fm's shape) | Rust daemon spawns the helper, speaks the protocol | Proven in apple-fm; process isolation; crash contained; cancel, tools, guided streaming already designed | New process lifecycle per node; need our own signed binary; the helper must be supervised |
| B. Swift helper exposing a loopback OpenAI-compatible HTTP endpoint | Same Swift code behind `/v1/chat/completions` on an instance port | Fits the existing proxy, `adopted` mode and mesh serving with no new transport; one `flavor` change in infer_cfg | An HTTP server in Swift (use Network.framework or the planned open-source utilities package's Chat Completions server, if it ships); response_format and tool mapping need care |
| C. FFI from Rust (swift-bridge or a C shim) | Link a Swift static lib into the weave daemon | No extra process | Swift concurrency and async across FFI is fragile; couples daemon build to the macOS 26 SDK; crash takes the daemon down; conflicts with the diff-gate rules on new FFI and build changes |
| D. Wrap apple-fm (npm) | Spawn its CLI | Fastest to try | Node dependency, v1.x one-person project, no HTTP, extra layer; only acceptable as a spike |
| E. Wait for Apple's `fm` CLI or open-source server | Use `fm` pipes, or Apple's Chat Completions-compatible server model | No Swift to own | Features unknown, CLI has no tools (per [repo]), release timing [NE] |

**Recommendation: B**, built by reusing the protocol and quirks from A. The stable interface WeftOS already governs is an OpenAI-compatible loopback server (`adopted` mode first, `managed` later), so the proxy, serve gate, pinning and audit work unchanged. Keep the helper small and stateless per request at first; add a session mode only if a measured need appears. Do not take option C (daemon fragility and build-gate friction), and treat D as a throwaway spike.

Mapping to implement in the helper: `messages` to instructions plus prompt; `response_format: json_schema` to guided generation (reject unsupported keywords loudly, as apple-fm does); `stream` to SSE; `max_tokens`/`temperature` to `GenerationOptions`; context overflow to a 400-class error with a stable code the router can act on. No `tools` pass-through to peers in v1 (see 5.5).

### 5.3 Mesh advertisement and placement

An Apple node advertises role `apple-fm-small` (name proposed) with `runtime = apple-fm`, `latency_class = interactive`, plus the OS build, probe state, and a measured context size from `contextSize`/`tokenCount` where the OS has them (iOS 26.4+ per Apple). Availability must come from a real probe call (a one-token generation), not only `availability`, per apple-fm's `modelNotReady` finding. Gate peers by the existing `expose_to_mesh`, `allow_mesh_peer` and `allow_remote_node` controls. Placement should treat the role as non-movable: it exists only where the hardware is, so it is a node capability, not a workload that can relocate. Concurrency should be set low (one or two) because Apple says the OS limits concurrent requests.

### 5.4 iOS and iPadOS

Revision 2: the owner direction in 5.8 (native Tapestry app) governs; 5.8.2 has the Apple-documented background rules and supersedes the Apple-staff-forum-only statements below.

- The model API is the same, so an iOS WeftOS node can host it natively in the planned Swift shell (`docs/plans/phone-parent-node.md` section 1, item 5). No helper process is possible or needed on iOS: the Swift shell calls `FoundationModels` directly and exposes it to the Rust core over UniFFI, or serves the same OpenAI-subset on a loopback socket inside the app.
- Background limits are the main constraint. Apple staff: on iOS, background access may be limited, throttled or cancelled; rate limiting applies when on battery and backgrounded (July 2025 statement); no numbers. Design consequence: a phone is a foreground-or-charging worker, advertised with a `battery`/`foreground` flag, never a dependable always-on tier. Do not stream in the background (Apple engineer advice in a lab summary [3p]); use whole-response calls.
- iOS apps cannot run arbitrary long-lived daemons; the node's mesh link itself will have the same background issues the phone plan already lists as risk (c). Apple FM on the phone is therefore best for on-the-spot, user-initiated tasks (summarize, classify a note, route a voice command locally) rather than serving the mesh.
- watchOS 27 gets PCC per Apple, not necessarily the on-device model; treat watch as out of scope.
- Eligibility depends on the iPhone/iPad model and the setting; the node must advertise `deviceNotEligible` as "no capability", and never fail jobs onto it.

### 5.5 Governance and privacy

- Two roles, never merged. `apple-fm-local` (on-device `SystemLanguageModel`): no network, may handle data classes that stay on the node, and its advert says so. `apple-fm-pcc` (Private Cloud Compute): a network call to Apple, entitlement required, per-user daily allowance; model it like `mode: remote`, never mesh-shared, off by default, with its own permit, and excluded from any workload whose data class forbids egress. Apple's "no prompts are ever stored" is Apple's claim [apple] and is not independently verified; do not rely on it for client-confidential data without an owner decision.
- No tool calling over the mesh in v1. apple-fm shows tool results fed into a 4K window and the model unreliable with a network tool; the mesh policy strips unknown body keys anyway.
- Guardrails: Apple's safety layer can refuse content (`guardrailViolation`). Callers must treat a refusal as a normal outcome, not an error to retry elsewhere with the same data.
- Output validation: never trust the model for tool arguments or schema values without validating; Apple staff and a non-staff reply disagree on whether arguments are guaranteed.
- Versioning: no pinning API. Record OS build per result; schedule an evaluation set (Apple's Evaluations framework or our own) after each OS update before changing role defaults.

### 5.6 What it is good and bad for

Good for (reasoned from size, window and verified behaviours, not benchmarked): titles, one-line summaries of short text, classification into a fixed label set via guided enums, field extraction to a small schema, tool or intent routing among a handful of options, rewriting short strings, short-text embeddings are not offered by this API ([NE]). Its structured output is the strongest feature: constrained decoding means schema-valid output without retries.

Bad for: coding, multi-file reasoning, long documents (4K to 8K window, shared with the output), long agent loops, anything needing a pinned reproducible model, tasks with high-stakes correctness, high concurrency, and non-English text outside `supportedLanguages`. Our own measurements show small models (Qwen3-4B) failing tool calls half the time against large tool lists; assume a 3B model shares that weakness until tested, and keep tool counts to a handful.

### 5.7 Which WeftOS role it could take

- Best fit: a new, narrow "small structured task" role for titles, summaries and classification on Apple nodes, where the alternative is spending Haiku-tier cloud tokens or loading a local Qwen. Benefits: free, private, always loaded by the OS, no memory budget from our pool. It slots into the cheap-model routing table as a tier 2a candidate for work that can be checked mechanically (schema-valid output plus a validator).
- Possible: intent and tool routing in the voice loop (short utterance in, enum out) as a fast first hop, with fallback to the Hermes role. Needs a latency measurement before any claim.
- Not a replacement for `coder-daily`, `hard-task` or the planner roles.

### 5.8 Native Tapestry app for macOS and iOS/iPadOS (owner direction 2026-11-10)

The idea: one Apple-native app is the product we release. It is a solid frontend, and it hosts the background pieces: the Apple FM service and the WeftOS node. This supersedes the "standalone Swift shim plus manual launch" of 5.2; the shim becomes a module of the app.

#### 5.8.1 macOS: persistent background helper, no window open

What Apple documents:
- `SMAppService` (macOS 13 and later) registers helper executables that live inside the app bundle: login items, launch agents and launch daemons. Agent and daemon property lists go in `Contents/Library/LaunchAgents` and `Contents/Library/LaunchDaemons`; the helper executable sits in the bundle (for example `Contents/Resources`) and the plist uses `BundleProgram`. (/documentation/servicemanagement/smappservice, /updating-helper-executables-from-earlier-versions-of-macos)
- The user controls it. Registration only "begin[s] launching subject to user approval"; each service has a switch in System Settings, Login Items, and the app is told to explain the helper's purpose and check authorization at launch (`status`, `.requiresApproval`, `openSystemSettingsLoginItems()`). A launch daemon (system level, root) needs user authentication; if it is authorized the system approves the other helpers in the bundle.
- App Sandbox: an embedded command-line helper in a sandboxed app inherits the sandbox with `com.apple.security.inherit`, and Apple warns that giving such a helper other entitlements can make it crash at launch; the app and tool must both be signed, and the guidance says the same steps work for Developer ID. Listening on a socket needs the `com.apple.security.network.server` entitlement and connecting out needs `network.client`; file access is limited to the container plus user-selected locations. (/documentation/xcode/configuring-the-macos-app-sandbox, /embedding-a-helper-tool-in-a-sandboxed-app)
- The Background Modes capability "isn't available for macOS apps"; a Mac app has no iOS-style suspension, so a login item or launch agent simply keeps running. (/documentation/xcode/configuring-background-execution-modes)
- Mac App Store guideline 2.4.5(iii): apps "may not auto-launch or have other code run automatically at startup or login without consent nor spawn processes that continue to run without consent after a user has quit the app." Guideline 2.4.5(ii) and 2.5.2: self-contained bundles, no installing code in shared locations, no downloading or executing code that changes features. (App Store Review Guidelines)

Answer: **Yes for the helper, with a user switch.** A signed, notarized app can register a login item or launch agent that keeps a Swift helper (and the Rust daemon) running with no window, and the local WeftOS node reaches it over loopback. Use a **launch agent or login item, not a launch daemon**: Apple Intelligence and the model are per-user, and a root daemon is a heavier approval; this per-user reasoning is mine, not an Apple statement [NE].

Not established: whether `FoundationModels` works from a launch agent or login item with no GUI session attached, whether it needs any entitlement from a sandboxed helper (Apple's docs list no entitlement for the on-device model; only PCC has one), and whether a sandboxed helper may serve a loopback port to a non-sandboxed process (needs `network.server`; interactions with the sandbox are untested). Circumstantial support: Apple ships a CLI (`fm`) and a Python SDK that use the model outside an app, and apple-fm's signed CLI helper does so on macOS 26. A 30-minute spike on the owner's Mac answers it (plan, phase 0).

#### 5.8.2 iOS and iPadOS 26: what background execution allows

What Apple documents:
- Apps are suspended in the background except for a "limited number of background execution modes": audio/AirPlay/Picture in Picture, location, Voice over IP, external accessory, Bluetooth LE central and peripheral, screen capture, background fetch, remote notifications, background processing, nearby interaction, push to talk. Apple says to use them sparingly, and App Store guideline 2.5.4 says background services are for their intended purposes. None of these is "serve requests as a mesh node". (/documentation/xcode/configuring-background-execution-modes; guidelines)
- `BGAppRefreshTask` and `BGProcessingTask` run when the system decides. Refresh is for short work, processing for longer work such as syncing; the app cannot depend on timing. (/documentation/uikit/using-background-tasks-to-update-your-app, /backgroundtasks/bgtaskscheduler). The documented numeric limits are not on these pages; the "about 30 seconds" figure for refresh comes from a third-party summary [3p].
- `BGContinuedProcessingTask` (iOS and iPadOS 26.0 and later): must **start in the foreground in response to a person's action** such as a button tap, can then continue after the app is backgrounded, shows progress in a Live Activity the person can cancel, may be terminated abruptly under resource pressure, and is cancelled without notice if the person closes the app in the app switcher. It can use the network and CPU, and the GPU on supported devices if the app has the `com.apple.developer.background-tasks.continued-processing.gpu` entitlement. Apple's session says it is not for automatic work like maintenance or backups, and tasks that report no progress are expired. (/documentation/backgroundtasks/bgcontinuedprocessingtask, /performing-long-running-tasks-on-ios-and-ipados; WWDC25 session 227)
- Apple Developer Forums, Apple staff, June 2026: "On iOS, background access may be limited, throttled, or canceled" for the on-device model. July 2025 Apple engineers: rate limiting applies on battery while backgrounded. Apple's own table calls on-device usage unlimited, with no mention of background. 27 adds `LanguageModelError.rateLimited`.

Answer, stated plainly. Whether `FoundationModels` runs at all in the background is **not documented**; Apple staff say to expect throttling or cancellation. Treat it as foreground-only. While backgrounded the iOS app **cannot** be a dependable mesh node: it cannot hold an open server socket or a persistent mesh link, cannot be woken on demand, and cannot promise to answer an inference request. While backgrounded it **can**: run short system-scheduled refresh or processing tasks at the system's discretion, finish a user-started long job under `BGContinuedProcessingTask`, and use the narrow modes tied to a real purpose (for example Bluetooth LE for a paired accessory, remote notification as a wake signal). A silent-push wake that then runs the model is plausible but not established by anything I read [NE]. Force-quitting cancels pending background tasks.

Design consequence: the iPhone or iPad node is **foreground-or-user-initiated**. It advertises itself as intermittent. It acts as a client and an on-demand worker (the user taps something, the app runs the model locally or dispatches to the mesh), not as an always-available server. iPads and phones that stay foreground and charging (a kiosk iPad) are the exception. The always-on pieces live on the Mac and the servers.

#### 5.8.3 How the app relates to the Rust Tapestry and WeftOS code [wf]

Facts from `docs/grok-build-fork/`: Tapestry is a hard fork of grok-build (about 2M lines of Rust, 108 crates). The TUI crate `xai-grok-pager` (551k lines) is an ACP client that by default runs the agent engine (`xai-grok-shell`) **in-process on a thread**, or reaches a "leader" process over a Unix socket; the binary also has `agent stdio | headless | serve | leader` modes, and `serve` binds a loopback WebSocket with a shared secret. There is no stdio-subprocess or WebSocket ACP client mode in the pager today (research/01-pager-tui.md). The plan keeps the engine in-process and reviews the engine shape at the end of Phase 2 (plan.md); the owner has since approved "engine shape b" (what b is I did not re-derive). A WeftOS hub service inside the daemon is the owner's Phase 3 decision (D1, 2026-11-09). The phone plan already proposes one Rust core with UniFFI and thin native shells, Swift/SwiftUI later (`docs/plans/phone-parent-node.md`), with `crates/clawft-android-edge` as the seed.

Options for the native app:
1. **Native frontend as an ACP client, Rust as bundled helpers (macOS).** SwiftUI app plus the Tapestry binary and the WeftOS daemon as bundle helpers registered as launch agents; the app talks ACP to the agent over the existing `serve` WebSocket or leader socket, and to the daemon over its loopback interfaces. Fits the grok-build seams (ACP is already the boundary) and keeps process isolation. Cost: a Swift ACP client has to be written against a namespace of about 300 `x.ai/*` methods that the fork is renaming (the silent-wire-break risk in plan.md), and the `serve` path is not the default path today.
2. **Embed the Rust core as a library (UniFFI).** One core for macOS and iOS; the app calls it in-process. Required on iOS, where the app cannot rely on bundled helper processes (my understanding of iOS process rules, [experience], not verified here). Cost: the engine was built as a TUI-hosted binary; making it a clean library is the engine-shape work already scheduled, and a crash takes down the app.
3. **Hybrid (recommended).** macOS: option 1, because a coding agent needs real processes and a shell. iOS and iPadOS: option 2 for the WeftOS node core only (identity, mesh client, FM service call-outs), with the agent engine staying on a Mac or server and the iOS app acting as a client of it. This mirrors the phone plan (thin node, UniFFI core) and does not need the TUI engine on iOS at all.

Frontend focus (what "solid frontend" should mean, proposed): a native ACP client for conversations and sessions; streaming transcript with tool calls and diffs; per-action permission prompts (the R9 asks) as native notifications and sheets, which matters because a background agent needs a way to reach the person; mesh and role status (nodes, the hub roster, which models and which Apple FM variant each node offers); the governance and audit view; and settings for the helpers (the Login Items state, approvals). The TUI stays the power-user surface; the app does not need to re-implement the pager's 551k lines, only the client side of ACP and the views above. This is a product decision for the owner, not something Apple's docs answer.

#### 5.8.4 Release: Developer ID direct download vs the App Store

- **Developer ID, notarized, direct download (macOS).** Apple's distribution doc offers "Direct Distribution", notarize all software distributed outside the App Store, and says the embedded-helper steps work the same for Developer ID. The Mac App Store sandbox is an App Store requirement ("com.apple.security.app-sandbox ... is an App Store requirement for any app that you submit to the Mac App Store"), so direct distribution is not forced into it. This permits launch agents and daemons, bundled Rust binaries, unsandboxed shell tools, mounting and listening, and the agent's whole job. Cost: notarization and a Developer ID certificate, our own updater (GBF-001 already replaces upstream's updater with a signed-release check), and Gatekeeper UX.
- **Mac App Store.** Requires the App Sandbox. Guideline 2.4.5 restricts login-time launching and lingering processes to consented cases, and 2.5.2 forbids downloading or executing code that changes features. A coding agent that runs arbitrary commands, mounts a scoped filesystem and installs tools does not fit that model; it would be a different, reduced product. I did not find an Apple statement that blocks a sandboxed login item per se, so the conflict is the agent's behaviour, not the helper mechanism. [reasoned]
- **iOS and iPadOS.** App Store (TestFlight for beta) is the practical route; direct installation of a general app is not offered (alternative marketplaces in some regions were not researched). The iOS app is therefore the thin client and on-demand FM node of 5.8.2, and App Review rules 2.5.2 and 2.5.4 apply. Enterprise distribution is for in-house apps only (Apple Developer Enterprise Program) and is not a public route.
- **PCC under either route.** The managed entitlement `com.apple.developer.private-cloud-compute` must be requested from Apple and eligibility rules apply (Small Business Program under 2 million first-time downloads for no-cost access, per Apple pages); whether a Developer ID app can receive it, and under what terms, is [NE].

Recommendation: **macOS direct, notarized; iOS and iPadOS through TestFlight then the App Store as a client.** Build the macOS app first because that is where background services and the agent matter; use the iOS app to prove the client role and the foreground FM node.

#### 5.8.5 Updated integration shape

- macOS app bundle contains: SwiftUI frontend; Swift FM service helper (loopback OpenAI-compatible subset per 5.2 option B, registered as a launch agent); the Tapestry agent binary; the WeftOS daemon. All signed with one Developer ID team identity and notarized as one product. The FM helper is no longer a separately distributed binary.
- The FM role is advertised by the daemon to the mesh from the helper's real-generation probe, with OS build and `variant` (5.1, 5.3). The helper runs only while the user session exists and the user has approved it in Login Items; the node advert reflects an absent or disabled helper as "unavailable", not a failure.
- iOS app: foreground FM node and client, advertised as intermittent; no mesh serving while backgrounded.
- Governance is unchanged (5.5): on-device and PCC stay separate roles; the app is the single place the PCC entitlement lives.

## 6. Risks and unknowns

1. Window size varies by device and OS (3a). Probe `contextSize` and `variant` per node before sizing prompts. Apple also says on-device code generation is something to avoid, which matches the "not for coding" call.
2. Daemon use terms and entitlements. Whether a launchd or non-App-Store process may use `FoundationModels`, and what PCC entitlement requires, are [NE].
3. Rate limiting is undocumented numerically; Mac foreground freedom is a non-staff claim. Measure sustained throughput from a headless helper, including when the Mac is on battery and when no app is frontmost.
4. Silent model change on OS update with no version API; no pinning.
5. No performance data anywhere: latency, tokens per second, time to first token, memory pressure alongside our MLX models on the same unified memory. apple-fm has none; Apple published none that I could retrieve. We must produce our own.
6. Open-source framework timing (Linux, Chat Completions server) is "later this summer" per Apple (WWDC26, 2026-06); I did not verify it has shipped as of 2026-11-10. If it has, option B may reduce to configuring Apple's server.
7. Third-party packages in the WWDC26 announcement (Anthropic, Google) raise a separate question: they route through the same Swift API to external servers. They are out of scope here and would need their own governance.
8. Diff gate: a helper adds a new Swift build, a signed binary and process spawn. Agents must not add approvals; the owner decides. Using the existing `adopted` mode (someone else runs the server) avoids touching the gate in phase 1.
9. (Revision 1 said the Apple pages could not be read; they can, via `.md`. OS minimums and the hardware list are now Apple primary, section 3a. Device eligibility still has to be checked per node.)

## 7. Phased plan

Revision 2 note (5.8): with the native-app direction the phases below still apply, but Phase 1 builds the Swift FM helper as a target inside the future macOS app, and Phase 3 becomes the iOS client app. Phase 0 gains two checks: call `FoundationModels` from a launch agent registered with `SMAppService` and no window open (and from a sandboxed and an unsandboxed helper), and read `contextSize` and `variant` on every Apple device in scope.

**Phase 0, probe and measure (owner's Mac only, no code in the daemon).** Check `sw_vers`; run Apple's `fm` if present, and build apple-fm into a scratch dir (with the owner's approval; this session did neither) to record: availability, `contextSize`, latency for 20-token and 200-token outputs, tokens per second, concurrency behaviour, behaviour while an MLX model is loaded, guided-schema success rate on 5 realistic schemas (title, summary, classify). Output: a numbers table appended to this doc. Success: the owner decides go or no-go from measured data.

**Phase 1, loopback shim, adopted mode.** A small Swift binary exposing `/v1/chat/completions` and `/health` on loopback with guided output mapped from `response_format`; run by hand. Add `apple-fm` as a flavor in `inference.json` and the router with a unit test for config parsing. Role `apple-fm-local`, no mesh exposure. Verify: schema-valid output over 100 runs, stable error codes, loopback-only bind.

**Phase 2, governed and advertised.** Managed mode via `serve_programs`, a real-generation health check, OS build in adverts, per-role permit and audit, concurrency cap, exposure to the mesh through the existing allowlists. Add a routing rule in the cheap-model table for mechanical-checkable small tasks, with `hooks_model-verify`-style validation and escalation on failure.

**Phase 3, iOS node.** In the Swift shell of the phone node, call `FoundationModels` natively; advertise foreground-only. Measure background behaviour on a real device. Depends on the phone-node plan reaching an iOS shell.

**Phase 4, optional PCC role.** Separate, off-by-default, remote-style role with its own permit and an owner decision on data classes; only after Apple's terms and the entitlement are read.

## 8. Open questions for the owner

1. Run Phase 0 now on this Mac (build apple-fm in the scratch dir, run `fm`), or wait?
2. Is Private Cloud Compute acceptable as a role at all, given client-data rules, or is Apple FM strictly on-device only for WeftOS?
3. Should the first consumer be cost-saving (replace Haiku for titles/summaries) or the voice loop's intent routing?
4. Which Apple devices should be in scope first: only Macs, or also the owner's phone/iPad (and which models)?
5. Option B (own Swift shim) versus waiting for Apple's open-source Chat Completions server: preference?
6. Native app: confirm macOS direct (Developer ID, notarized) first, iOS and iPadOS as a client later through TestFlight and the App Store? Mac App Store is not recommended for the agent.
7. Is the native frontend an ACP client over the existing Tapestry `serve` and leader paths (option 1), or does the engine become a library for the app (option 2)? This ties to the engine-shape decision.
8. Is it acceptable that iOS is foreground-only for the Apple FM node and not a mesh server while backgrounded?
9. May I spend 30 minutes on the Phase 0 launch-agent spike on the owner's Mac (a small Swift tool registered with `SMAppService`, calling the model with no window)?

## Phase 0 results (2026-11-10, branch feat/apple-shim)

Built and measured, nothing wired into Rust. The shim is `platform/apple/WeftAppleShim` (SwiftPM, no dependencies, macOS and iOS 26 minimum): `WeftAppleCore` (portable capability providers: `text.generate`, `image.describe/classify/ocr`, `audio.transcribe/classify`, each with a real-operation health probe), `WeftAppleServer` (loopback OpenAI-subset HTTP), and the `weft-apple-shim` executable. `@Generable` macros are not available with Command Line Tools only, so guided generation maps JSON Schema to `DynamicGenerationSchema` at runtime. Machine: M5 Max, macOS 27.0.1 (26A434), model AFM 3 Core Advanced, context 8192. Full tables, dataset sources and licences: `/Volumes/ai-models/research/weftos-agent-notes/scratch/apple-shim/results.md` (raw data and scripts beside it).

| Capability | Result (public sets, n 20 to 60, through the HTTP API) | Latency p50 |
|---|---|---|
| audio.transcribe | WER 2.7% LibriSpeech clean; 21.5% on 8 kHz telephony (MInDS-14) | 110 ms per clip (about 50x real time) |
| audio.classify | ESC-50 top-1 90%; UrbanSound8K top-1 38% (hand-mapped labels) | 38 ms |
| image.ocr (Vision) | CORD receipts word recall 91.8%; clean synthetic text CER 0.08% | 68 to 116 ms warm, 25 s first use |
| image.classify with labels (FM) | imagenette 96% (10 classes), STL-10 100% (7 classes) | 550 to 600 ms |
| image.describe (FM) | right subject 63% and 82% | 620 to 820 ms |
| text, guided enum (banking77, 77 intents) | 44% on served items, 28% refused | 552 ms |
| text, extractive QA (SQuAD) | F1 80% on served items, 40% refused | 382 ms |
| text, summarisation (CNN/DM) | ROUGE-1 0.36, 0 refused | 2.5 s |

Findings that change the plan:

1. **Guardrail refusals are the main risk.** Benign requests were refused deterministically (28% of banking intents, 40% of SQuAD items). Rewording only the instruction moved banking77 from 28% to 3% refusals. A role on this model must treat `guardrail_violation` (HTTP 422) as an ordinary outcome and fall back, and eval sets must report refusal as a column. See 5.5.
2. **Structured output holds.** Every served guided output (67 of 67) was valid for its schema. Constrained decoding is the strongest feature; accuracy over a 77-label list is not.
3. **Speech, sound and OCR are the clear fits**, better than the text model: fast, no refusals, no memory budget of ours. These could be advertised as separate capabilities of an `apple` node, not only as an `apple-fm` inference role.
4. **First-use cost.** OCR needs a warm-up call (25 s first use, one 14 s stall). Text and the other frameworks were under 1.3 s cold.
5. The 8K window and the OS-chosen variant (AFM 3 Core Advanced here) are confirmed on this machine; the OS build and variant are in every response (`x_weft`).

### Wiring sketch for an `apple-fm` flavor (proposal, not implemented)

- `InferFlavor::AppleFm` next to `MlxLm` in `clawft_kernel::workload_runtime::infer`; `flavor_of` accepts `"apple-fm"`, `flavor_key` returns it (`crates/clawft-weave/src/infer_cfg.rs`).
- `adopted` mode first: the owner starts `weft-apple-shim --port N`; the role is `{ "role": "apple-fm-local", "flavor": "apple-fm", "instance_port": N, "pin_model": true }`. `pin_model` is needed because the shim ignores the request `model`.
- `managed` mode later: `serve_programs["apple-fm"]` = path to the signed binary, launched with `--port <instance_port>`; the existing launcher governance and stall timeout apply.
- Health: poll `GET /health?deep=1` (real one-token generation, real transcription of silence); `ready` and per-capability `state` map to the advert. `GET /v1/capabilities` carries the OS build and variant for the advert (record both with each result).
- The router acts on error `code`: `guardrail_violation` and `context_window_exceeded` are 4xx outcomes to route around, `model_not_ready`, `device_not_eligible`, `assets_not_installed` are 503 (capability absent), `busy` is 429.
- Concurrency cap 2 at the shim (`--max-concurrency`); latency class interactive; role non-movable.
- Not needed for v1: no new crates, no FFI, no build.rs; the Rust side only gains a flavor string and a launcher entry. The diff gate on this branch reports 19 files changed, 0 findings (it only inspects Rust-style patterns, so it says nothing about the Swift package).

## Sources

- apple-fm repo: https://github.com/brianwestphal/apple-fm (docs/1 to 11, `apple-fm-helper/*.swift`, `src/`), commit f01dd42c
- Apple, WWDC26 session 241, What's new in the Foundation Models framework: https://developer.apple.com/videos/play/wwdc2026/241
- Apple, WWDC25 session 301, Deep dive into the Foundation Models framework: https://developer.apple.com/videos/play/wwdc2025/301/
- Apple Machine Learning Research, Apple Foundation Models 2025 tech report: https://machinelearning.apple.com/research/apple-foundation-models-tech-report-2025
- Apple Developer Forums: https://developer.apple.com/forums/thread/833642 (on-device model capabilities, limits, versioning, June 2026), https://developer.apple.com/forums/thread/793787 (rate limit, July 2025)
- MacRumors, Platforms State of the Union summary: https://macrumors.com/2026/06/09/apple-outlines-major-ai-and-developer-tool-updates
- DEV Community, WWDC26 framework summary (third party): https://dev.to/hariharanjagan/whats-new-in-apples-foundation-models-framework-at-wwdc-2026-5227
- Apple documentation, read as `.md` pages on developer.apple.com: /documentation/foundationmodels (and /systemlanguagemodel, /languagemodelsession, /languagemodelerror, /managing-the-context-window, /adding-server-side-intelligence-with-private-cloud-compute, /detecting-available-apple-foundation-models, /generating-content-and-performing-tasks-with-foundation-models, /updating-prompts-for-new-model-versions); /documentation/servicemanagement/smappservice and /updating-helper-executables-from-earlier-versions-of-macos; /documentation/backgroundtasks/bgcontinuedprocessingtask, /performing-long-running-tasks-on-ios-and-ipados, /bgtaskscheduler; /documentation/uikit/using-background-tasks-to-update-your-app; /documentation/xcode/configuring-background-execution-modes, /configuring-the-macos-app-sandbox, /embedding-a-helper-tool-in-a-sandboxed-app, /distributing-your-app-for-beta-testing-and-releases
- Apple, WWDC25 session 227 (Finish tasks in the background) https://developer.apple.com/videos/play/wwdc2025/227/; WWDC26 session 334 (fm CLI) https://developer.apple.com/videos/play/wwdc2026/334/; Foundation Models landing page https://developer.apple.com/foundation-models-framework/
- Apple, App Store Review Guidelines (2.4.2, 2.4.5, 2.5.2, 2.5.4) https://developer.apple.com/app-store/review/guidelines/
- WeftOS (Tapestry): `docs/grok-build-fork/plan.md`, `docs/grok-build-fork/adr/gbf-001-hard-fork-seams.md`, `docs/grok-build-fork/research/01-pager-tui.md`
- WeftOS: `docs/adr/adr-101-inference-workload-kind.md`, `docs/adr/adr-099-governed-workload-placement.md`, `crates/clawft-weave/src/infer_cfg.rs`, `docs/plans/phone-parent-node.md`, `docs/research/cheap-model-routing-2026-10-27.md`
