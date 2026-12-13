# Progress: MQ-COGBUS (2026-12-13)

Status at last write: in progress. Only FU-5 has been worked in this session.

## Tickets

| Ticket | Outcome | Evidence |
|---|---|---|
| FU-5 (25e7de1c) Debug-derived structs with plain-String credentials | partial: 5 structs fixed, tests pending result | Hand-written redacting `Debug` on `WebSearchConfig`, `ClawHubConfig`, `IpcTcpConfig`, `BraketConfig`, `PasqalConfig`; one test each (`debug_redacts_*`). Test run: see "Not verified". |
| B6 follow-ups (4ebc1e9c) | not started | |
| FU-14 (a1dde499) | not started | |
| FU-10 (61442eb2) | not started | |
| `[mesh_limits]` (10cf5ca2) | not started | |
| Shared ingest client (55e48f5e) | not started | |
| Vision 4 (778ca81a), Vision 6 (419fd134) | not started | |
| Mesh bots Phase A (734e1b92) | not started | |

## Owner approvals needed
None so far (no unsafe, dependency, build.rs, or CI changes).

## Dead ends
- The board CLI (`node scripts/dashboard-board.mjs claim|note|done`) is refused by the sandbox permission prompt in this non-interactive session, so no ticket has been claimed or noted on the board. The lead needs to claim/note/done these tickets, or grant the command.
- `reports/review-br-secrets-20261117.md` named in FU-5 does not exist in the worktree or in `~/weftos`. Candidates were found by grep for credential-named `String` fields in structs that derive `Debug`.

## FU-5 candidates found but not yet fixed
`HostPair.token` (clawft-android-edge), Discord `IdentifyPayload`/`ResumePayload.token`, `SlackEventPayload.token`, `XaiRealtimeConnectParams.api_key`, `ToolPermitToken.gate_token`, `IssuedToken.token_id`, `Receiver.token` (clawft-weave store_ingest), `TtsProviderInfo.api_key`. Reachability not yet checked for any of them.

## Not verified
- FU-5: all 5 `debug_redacts_*` tests pass (clawft-types, clawft-tools, clawft-services; clawft-kernel needs `--features ecc,quantum-braket,quantum-pasqal`). I did not write tests that fail before the fix (the old derived Debug would leak, but I did not run them against it). No clippy or fmt run. No reachability check beyond "held inside a parent that derives Debug".
- Nothing else in the ticket list was started.

LANE: MQ-COGBUS
MQ-COGBUS: PARTIAL (1 of 9 tickets partly done: FU-5 fixed 5 structs and 8 candidates left; board CLI and shell env/heredoc commands were blocked by permissions in this session; remaining 8 tickets not started)
