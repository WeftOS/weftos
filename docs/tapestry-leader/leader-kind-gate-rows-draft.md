# Draft diff-gate rows for the tapestry-leader workload kind

Status: **draft. Nothing is written to `config/diff-gate-approvals.toml`.** A row may be written only on the owner's specific and clear approval of that exact row.

Branch `w2/leader-workload-kind` at the commit that holds this file; base `488d93a2a`. Gate result at that tree: 41 files, 3,399 findings: 3,398 `sensitive-crate` (whole-file additions in the workload files of clawft-kernel and clawft-weave) and 1 `net` (`use tokio::net::UnixStream;` in `leader_probe.rs:15`). No `unsafe`, `process`, `ffi` or new-dependency findings. Each row below is scoped to one file path and one blob (the reviewed file version) with `pattern = "*"`, so any later edit to the file is judged again.

Evidence: independent review in `leader-kind-review.md`; findings 1 to 10, 12 and 13 fixed (`leader-kind-progress.md`); targeted tests on weftos-ci (kernel leader 60, workload_ctl 224, workload_kind 38, workload_governance 37, weave leader 10, workload_place 21, workload_host_serve 4); mutation checks fail the covering tests.

Open: three of the 60 kernel `leader` tests were load-sensitive (they use real 1 to 5 s windows) and failed once under load average about 30; they passed 60 of 60 when rerun alone.

```toml
[[approval]]
rule        = "net"
path        = "crates/clawft-kernel/src/workload_runtime/leader_probe.rs"
pattern     = "*"
blob        = "d03456ad183a7822aa38b53bc5125cb6997f6c83"
reason      = "tapestry-leader adapter probes its own leader over a unix socket and checks the listener pid (review finding 1); reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/gate.rs"
pattern     = "*"
blob        = "2d64c64d868a908820dbc7afffa3396eab85d60d"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/host_leader.rs"
pattern     = "*"
blob        = "93cb928dd8ec8535a2be42a192d5f0afd0e094b8"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/host_service.rs"
pattern     = "*"
blob        = "302702f899ee2d948475d1fbc7bc66bb423842ea"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/mod.rs"
pattern     = "*"
blob        = "d0b5709113e6879c8a7b0d7a9ca40c675dd93665"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/plane_place.rs"
pattern     = "*"
blob        = "7b7b2766260341cacc0b232dcde40df70d34dfbc"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/tests_computer_place.rs"
pattern     = "*"
blob        = "fba44f036f79448a674492e22e64d463e9192b6c"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/tests_leader.rs"
pattern     = "*"
blob        = "ac806ffc9610fae1af482ae8dd2aee35542eb265"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_ctl/tests_restart.rs"
pattern     = "*"
blob        = "3739839a1346b3ca8ef711cef46a33da9c8b7f11"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_governance/gate.rs"
pattern     = "*"
blob        = "8479292fdbd50fc77141897fcd84f059cf5a0e32"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_governance/mod.rs"
pattern     = "*"
blob        = "d04c3ce0d230f00bb56852508d99f8bd133ec825"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_governance/policy.rs"
pattern     = "*"
blob        = "eea42df11366290636c4c6925939bb35f524c7a7"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_governance/tests_computer.rs"
pattern     = "*"
blob        = "76ecd1463d3db4b2e99c02e583f4a70997a20038"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_kind/leader.rs"
pattern     = "*"
blob        = "ddd6da49be0b97598959e0c66f821dcad1e9fcbf"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_kind/mod.rs"
pattern     = "*"
blob        = "b666c05664182dec0ca6ff75929b70e66ce698df"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/cog_spec.rs"
pattern     = "*"
blob        = "1732d110282781639e81d78e72525acaeb935b53"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/host.rs"
pattern     = "*"
blob        = "dbf10086a9005a7c4fee2797dc47e2e7272fec39"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader.rs"
pattern     = "*"
blob        = "cde126a8256f886ea2dffbcc05e68b01c23c0ab1"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader_admit.rs"
pattern     = "*"
blob        = "7ccf180d70ff3183f944a7a87206418d657c775d"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader_config.rs"
pattern     = "*"
blob        = "557c3d733a68dc25517cbeda2ea0b2da08c16d4c"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader_fs.rs"
pattern     = "*"
blob        = "3485772c71984d9a4a93d45370da0960bcecd1f6"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader_probe.rs"
pattern     = "*"
blob        = "d03456ad183a7822aa38b53bc5125cb6997f6c83"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader_proc.rs"
pattern     = "*"
blob        = "db631f816276ba86ce6290a251f246d95a52ea8b"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/leader_stub.rs"
pattern     = "*"
blob        = "8467871fc2d9a585758f380c5607836e16f54429"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/mod.rs"
pattern     = "*"
blob        = "0fa8da6c0da15178e883993e8e336984fff3b53f"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/tests_leader.rs"
pattern     = "*"
blob        = "374079a3a1c62f18fedf1f4da2190b5be52d0173"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/tests_leader_hardening.rs"
pattern     = "*"
blob        = "baa76cca679dbd36a9e292f56ecbc542e556332b"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-kernel/src/workload_runtime/types.rs"
pattern     = "*"
blob        = "752c6580b5c45dce3dae03f6f05c1317bb830edf"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/daemon.rs"
pattern     = "*"
blob        = "2f6747dbbfca82e29c70d40d3cb54d03b16fc096"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/lib.rs"
pattern     = "*"
blob        = "d32f33b18fbe07414062cd2e1e947c0bcf1c8cfe"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/workload_host_serve.rs"
pattern     = "*"
blob        = "b2c5e48c089686388150e976125c05901304dd58"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/workload_leader.rs"
pattern     = "*"
blob        = "08a43f4f6e3d5cbee874cd63538b73db8e44ec1e"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"

[[approval]]
rule        = "sensitive-crate"
path        = "crates/clawft-weave/src/workload_place_rpc.rs"
pattern     = "*"
blob        = "7ae83f342d7a30b62ada85e6537fa930d51a4a8b"
reason      = "tapestry-leader workload kind (engine-shape option B) and its review fixes; reviewed file version"
approved_by = "owner"
```
