# ADR-128 T6: compose a role pack and project memory, retrieve on two nodes

Date: 2026-11-11. Verdict: **T6 is not passed.** Determinism passes. Recall does not meet the bar as written: 10 of 12 expected facts were found. The exact scan over the composed view misses the same two, so the cause is the embedder and query wording, not RVF or HNSW (see "Exact scan diagnostic").

Code: `crates/clawft-cow-memory/tests/t6_compose_retrieval.rs` (test only; no library change). The T3 spike crate (`weftos-compose-spike`) is not in the tree, so T6 uses the shipped `BranchableMemory` directly.

## Method

- **Role pack**: its own lineage. `create`, ingest 10 role facts plus 1,040 generated filler lines, `promote`. 1,050 vectors in `base`, above the `rvf-runtime` 0.5.0 HNSW floor (`INDEX_MIN_VECTORS` = 1,024).
- **Composition**: `role.branch(dir)`, then ingest 10 project facts plus 1,040 filler lines into the branch's working node. Queries go through `BranchableMemory::query`, which chain-walks working, base and the inherited role pack.
- **Ids**: pinned and dense (role 1.., project 100,000..). Auto-assigned ids come from a process-wide counter and would differ per node.
- **Embedder**: deterministic hashed bag of words, 1,024 dimensions, small stop-word list, no stemming. Lexical, not semantic. Filler lines share ordinary words ("release", "deploy", "port", "commit") with the facts, not their distinctive terms.
- **Two nodes**: the test binary re-runs itself as two child processes, each with its own temp dir and cwd. Each writes `id:distance-bits` for the top 10 of every query. The parent asserts the lines are byte-identical, and equal to an in-process build.
- **HNSW check**: the role base file is opened read-only and queried with `query_with_envelope`. `layers_used.layer_a` must be true, and the top 5 is compared with `force_exact`.
- Runs on xpc (weftos-ci), nextest, `--no-capture`. Runs t6a to t6c were debug builds (about 100 s per test); t6d and t6e used `CARGO_PROFILE_{TEST,DEV}_OPT_LEVEL=3` (the full file in about 2 min).

## Recall (run t6e, SHA 28b40f0d)

Top-3 (top-5 for the two-layer query). Rank list shows the keys; `#n` is a filler id.

| Query | Expected | Result | Found |
|---|---|---|---|
| what must I check about the signing key before I tag a release | R1 | P4, R1, #706 | yes |
| may I commit my fix directly to master or must the change go through a topic branch and review | R2 | R2, #861, #100130 | yes |
| how long is the soak window before promoting a release candidate to stable | R5 | R5, #100564, #100199 | yes |
| rollback procedure for a bad deploy | R4 | #98, #100985, #925 | **no** |
| which port does the atlas hub listen on | P1 | #100531, #275, #478 | **no** |
| where does atlas CI run and how many job slots does it have | P2 | P2, ... | yes |
| what embedding dimension and HNSW parameters does the atlas search index use | P7 | P7, ... | yes |
| tests keep dialing the voice gateway, what should they use instead | P9 | P9, ... | yes |
| why are overlay directory listings stale | P8 | P8, ... | yes |
| what chunk size and hashing does the atlas object store use | P6 | P6, ... | yes |
| signing key for an atlas release (both layers) | R1 and P4 | P4, #706, #822, R1, #100086 | yes, both in top 5 |

The two-layer query found a role-pack fact and a project fact in one result, so the composition does supply both layers. The role pack alone returns no project ids (asserted).

HNSW arm on the role base: `layer_a` true for every query (HNSW served it). Top-5 overlap with the exact scan: 48/55 in t6d (87 percent); per query in t6e it ranged from 3/5 to 5/5. This is approximate search, and the filler distances are flat.

## Exact scan diagnostic (run t6f, `exact_vs_composed_ranking_diagnostic`)

A brute-force L2 ranking over every vector in the composed view (role pack plus project memory, ordered by distance then id) compared with the composed `query` (HNSW arms) at k = 50. No query or embedder change.

- **Recall at the bar depth (top 3, top 5 for the two-layer query): exact 10/12, composed 10/12.**
- Rank of every expected fact is identical in both: R1 2 (and 4 in the two-layer query), R2 1, R5 1, **R4 26**, **P1 5**, P2 1, P7 1, P9 1, P8 1, P6 1, P4 1.
- Both misses are therefore not HNSW approximation. R4 ranks 26 and P1 ranks 5 under exact search too. The cause is the lexical embedder and the query wording: "listen" does not match "listens" (no stemming), and "port" and "deploy" are common filler words.
- The earlier 48/55 HNSW-vs-exact overlap was measured on the role base alone at k = 5, where ties among flat filler distances reorder the tail. It does not affect the expected facts here.

## Determinism

- **Two processes, separate dirs and cwds: identical.** Same ids, same order, same f32 distance bits for all 11 queries (t6a to t6e all passed this test, in debug and opt-3 builds). Equal to the in-process build.
- **Stepped build: identical.** A node that builds in two steps (1,030 items, then a query that builds the HNSW graph, then the rest, with a promote between for the role pack) gives the same lines as a one-pass node.
- **Why it holds**: `rvf-runtime` 0.5.0 `VectorIndex::build` inserts ids in ascending order, with level chosen by `level_rng(id)`, a fixed hash of the id. There is no random seed. `promote` replays a `HashMap` in random order, but the graph does not depend on it. The one precondition is pinned ids; auto-assigned ids are per-process and would break equality.

## What is not established

- **Recall at the bar.** Two of 12 expected facts missed, and the exact scan misses the same two. A pass needs a better embedder (stemming or a real model) or query wording, decided before the next run.
- A real embedding model; here the embedder is lexical.
- A second physical host. Two processes on one machine, not two nodes.
- The project-memory arm is a working node's own slab (1,050 vectors); only the role base was checked with `query_with_envelope`.
- Loading a role pack from a signed, published RVF layer (T4/T5 path); here it is built locally.

## Tests

| Test | Result (t6e) |
|---|---|
| composed_memory_retrieves_expected_facts | FAIL (2 misses, above) |
| role_pack_arm_is_served_by_hnsw_and_agrees_with_exact | PASS (floor set at 0.8) |
| exact_vs_composed_ranking_diagnostic | PASS (reports only) |
| two_nodes_give_identical_retrieval | PASS |
| stepped_build_does_not_change_retrieval | PASS |

## Rerun with a real embedder (2026-11-11, owner decision: no fake or hashing embedder judges recall)

Model: `nomic-ai/nomic-embed-text-v1.5`, ONNX export from the local HF cache (`~/.cache/huggingface/hub/models--nomic-ai--nomic-embed-text-v1.5/snapshots/e9b67630.../onnx/model.onnx`, 547,310,275 bytes), 768-dim, copied to xpc by scp, no download. Run in-process through `ort` (rc.12, CPU, 4 intra-op threads) with the model's own `tokenizer.json`, masked mean pooling, L2 normalisation (the in-tree `OnnxEmbeddingProvider` pooling; its WordPiece path is hard-wired to MiniLM, so the test uses `tokenizers` directly). Nomic task prefixes applied by the embedder wrappers: `search_document: ` on stored text, `search_query: ` on queries, as the model card requires. Query strings, pinned ids, filler and depths are unchanged. Gate: `--features t6-real-embedder` plus `T6_EMBED_MODEL_DIR`; otherwise skipped with a printed reason, no hashing fallback. Branch `w2/ba2-t6-real-embedder`, run `t6all` on xpc, opt-level 3.

Recall, composed (HNSW arms) = exact scan, 11/12:

| query | expected | depth | composed rank | exact rank |
|---|---|---|---|---|
| what must I check about the signing key before I tag a release | R1 | 3 | 1 | 1 |
| may I commit my fix directly to master ... topic branch and review | R2 | 3 | 1 | 1 |
| how long is the soak window before promoting a release candidate to stable | R5 | 3 | 1 | 1 |
| rollback procedure for a bad deploy | R4 | 3 | 1 | 1 |
| which port does the atlas hub listen on | P1 | 3 | 1 | 1 |
| where does atlas CI run and how many job slots does it have | P2 | 3 | 1 | 1 |
| what embedding dimension and HNSW parameters does the atlas search index use | P7 | 3 | 1 | 1 |
| tests keep dialing the voice gateway, what should they use instead | P9 | 3 | 1 | 1 |
| why are overlay directory listings stale | P8 | 3 | 1 | 1 |
| what chunk size and hashing does the atlas object store use | P6 | 3 | 1 | 1 |
| signing key for an atlas release | R1 | 5 | 8 | 8 |
| signing key for an atlas release | P4 | 5 | 1 | 1 |

The single miss (R1 on the two-layer query, rank 8 under both) is the model's ranking of a four-word query against short filler lines, not HNSW: exact scan ranks it the same. The earlier R4 and P1 misses are gone with a real embedder. HNSW arm on the role base: top-5 overlap with exact 55/55. T6 recall is NOT passed as written (`composed_memory_retrieves_expected_facts` fails on that one slot); queries were not retuned.

Determinism: two separate OS processes produced bit-identical embeddings (FNV over f32 bits of all facts, queries and 100 filler lines: `4b2cc4cfed8a6f3b` in both, pids differ) and identical ids, order and distance bits; the stepped build also matches. Holds for this CPU, thread count (4) and ort build; a different CPU or ORT build is not tested.

Owner decision 2026-11-12 (item 6): accept nomic-embed-text-v1.5's ranking as the baseline. The two-layer query's depth is raised from 5 to 8 (R1 ranks 8th; the decision pack's "top-2" cannot cover a rank-8 slot), so `composed_memory_retrieves_expected_facts` now expects all 12 slots. Queries and facts are unchanged.
