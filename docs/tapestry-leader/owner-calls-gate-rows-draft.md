# Draft diff-gate rows for the WeftOS owner-calls branch

Status: **draft. Nothing is written to `config/diff-gate-approvals.toml`.** A row may be written only on the owner's specific and clear approval of that exact row.

Branch `w2/owner-calls`, base `488d93a2a`. Gate result: 364 findings, all `sensitive-crate`, all in clawft-weave; no net, unsafe, process, ffi, dependency or CI-file findings. Evidence: `owner-calls-progress.md` (targeted tests on weftos-ci: store_view 21, store_drive 10, store_error 5, store_cmd 8, store_caller 30, user_daemon 19, scope_gate 38; clippy clean for clawft-weave). Each row is one file at one blob.

```toml
[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/commands/store_cmd.rs"
pattern     = "*"
blob        = "2719338ef60a26d8e87e413db2d12deabcf1a4f9"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/daemon.rs"
pattern     = "*"
blob        = "b69b18e8c6eec208c5b73ef9786b26c4221c5646"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/lib.rs"
pattern     = "*"
blob        = "54eda7dea75a2c0d21d68bdc76b30e94bf95c857"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/scope_gate.rs"
pattern     = "*"
blob        = "5def9677ae300b68952c20a75e99905a52d28222"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/scope_gate_journal.rs"
pattern     = "*"
blob        = "43fbd4a9059b308176425ef1c774a5e9802295d8"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/store_drive.rs"
pattern     = "*"
blob        = "76639e74285461c4de6b334fba99207ed3c9d063"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/store_error.rs"
pattern     = "*"
blob        = "285d787ab4058da209c2342a78fbf25de1ba21d8"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/store_view.rs"
pattern     = "*"
blob        = "b3bfe752786754fe35a4551cf6c860c43331b4d6"
reason      = "owner calls 2026-12-11: stable store.view error payload and chain.append for session-journal kinds outside a project; reviewed file version"
approved_by = "owner"
```
