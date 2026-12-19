# Architectural decisions

This log preserves the context for the [current specification](SPECIFICATION.md). Preserve previous decisions when superseding them and link each replacement. Accepted design decisions establish requirements. See [status](STATUS.md) for implementation and evidence.

## D001 · Semantic authority and scope

**Accepted for M0–M1.** The draft combines an end-to-end vision with staged deliverables. Source text as authority would require name reconstruction for a rename. Keep the versioned structured program authoritative and plan a readable, reversible view with a manifest. This assumes structured tools can retain IDs. M1 accepts typed candidates in memory only. The word “accepted” here does not confer the draft's future strict safety or commit status. This separation allows the requested unchecked add example.

## D002 · Host and storage

**Accepted.** Rust, one library crate, Cargo tests and a headless example suit the requested portable foundation. C++20, a workspace of crates, SQLite and a service introduce interfaces or deployment work beyond the first trial. Use serde with serde_json for interchange and sha2 for hashing to avoid custom parsers and cryptography. A snapshot must fit in memory. Rebuilding indexes on every acceptance is deliberate until measured workloads justify incremental maintenance.

## D003 · Identity and ownership

**Accepted.** Caller-assigned opaque ASCII IDs travel with definitions, parameters and locals. Name-derived IDs break rename and position-derived IDs break reordering. Random IDs are unnecessary for single-author fixtures. The caller must allocate fresh values and retain them on edits. Validate uniqueness across each entire graph. Bindings live inside the owning function's revision. Detecting ID reuse across independent histories requires future repository policy.

## D004 · Namespaces and dependencies

**Accepted.** The draft requires scope checks but leaves visibility and imports open. Modules provide namespaces, all members are exported and imports enable direct qualified access. This avoids transitive name merging and implicit shadowing. One namespace for types and functions per module, one for local bindings per function. Use typed direct edges and derive both directions from checked records, avoiding conflicting serialized indexes. Import cycles alone need no execution order. Reject cyclic calls because L0 forbids recursion. Future private visibility will need an explicit schema change.

## D005 · Scalar fragment and typing

**Accepted.** Draft §4 lists records and arrays while §§8 and 10 stage them later. Use §10 for scheduling. M1 handles all primitive tags, transparent aliases, immutable lets, returns, scalar operators and calls. Assume aliases mean equal representations. Nominal types, refinements, explicit conversions and branching need separate rules. Do not erase an ADC bound by modelling it as an alias. Store typed canonical decimal strings for integers to avoid JSON number precision loss. Check literal ranges and operand types now. Runtime range checks, short-circuit execution and conversion safety belong to M3.

## D006 · Canonical wire and revisions

**Accepted.** The abridged draft JSON omits details and its example syntax is illustrative. Freeze closed schema 1 and exact field order before implementing. Compact JSON preserves inspectability. A binary format or generic JSON canonicalizer adds unnecessary machinery for the restricted strings and numbers. Sort sets by ID and preserve sequences. SHA-256 with separate versioned domains distinguishes entity kinds and snapshots. Include names because lookup and public interfaces change. Exclude derived indexes, whitespace and host build versions. Semantics changes require a version change. Future proof reuse must additionally pin checkers and transitive assumptions. Assume collision resistance. Content identity cannot attest author, ancestry or equivalence.

## D007 · Validation boundary

**Accepted.** Decoding an accepted object directly or trusting precomputed edges would bypass validation. Use mutable input records with a single checked entry into immutable snapshots, including on restore. Return one structured error on failure. Cap incoming and normalized bytes at 8 MiB and expression depth at 32 for this in-memory trial. The limits allow small fixtures and leave headroom for nested JSON containers. They are acceptance bounds, not a total host memory or CPU sandbox. Aggregate diagnostics, recovery and hostile workload isolation remain separate tasks.

## D008 · L0 and trial policies

**Accepted design baseline for later work.** Use the limited fixture notation, explicit numeric and contract rules, UNKNOWN timeout handling, separate owner authorization and paired trial budgets in specification §§6–8. Alternatives include implicit promotions, unchecked arithmetic, unlimited solver time or author-controlled checks. Each would make outcomes hard to compare or weaken the acceptance boundary. Assume external supervision for authority and budgets. Changes must be recorded before experiments. No solver, authority service or measurement harness exists in M1.

## D009 · Demonstration and independent oracle

**Accepted.** The draft proposes ADC first, while the M1 assignment asks for addition. Use addition for representation and rename. Preserve W1 as a versioned public task with an integer inequality oracle independent of the proposed division algorithm. It assumes ideal linear conversion and truncation. Endpoints alone miss interior defects, so check the entire finite domain and monotonicity separately. A published calibration oracle cannot serve as a hidden M7 qualification suite.

## D010 · Verent

**Accepted by project owner during M0.** The project is Verent. Use `verent` for the Rust crate and the v1 hash domain prefix. This supersedes the provisional ANL working name before the first release. The unchanged v0.1 draft uses illustrative `anl` CLI commands. They carry no compatibility promise. Further naming details follow in D011.

## D011 · Project identity and command line

**Accepted by project owner during M0.** Extends D010. The language and project are Verent, version 0.1.0, with the tagline “Designed for machines. Readable by humans.” The repository, executable and crate use `verent`. Use `.vrn` for source. The executable exposes the M1 demonstration through `verent demo add` so that a Cargo example is optional. This replaces an example-only entry point as the primary usage. The checkout directory may have a different local name. M2 will define import and export.

## D012 · One source projection of schema 1

**Accepted design for M2.** The M0 grammar does not cover every legal kernel name or specify a canonical spelling. Extend it only as needed for the existing scalar model. Use backticks to distinguish user names from reserved tokens, explicit integer suffixes on export, qualification for external references and parentheses to preserve the operator tree. Comments and formatting may be discarded. Storing raw source as a second authoritative representation could let it disagree with the snapshot. This decision assumes semantic recovery is required and byte-for-byte recovery of an author's original text is unnecessary.

## D013 · Reconcile identity within a closed set

**Accepted design for M2.** A reviewer must be able to reorder declarations or rename a function without seeing an ID on every line. Position matching fails on reordering. Pure name matching fails on rename. Similarity scoring cannot reliably distinguish two equally plausible edits. Export a versioned sidecar keyed by logical owner, declaration kind and spelling. Match exact names before allowing one remaining pair per group. Preserve IDs across owner renames by resolving the owner first. Reject unmatched counts and ambiguous residuals. A simultaneous deletion and insertion in the same group is indistinguishable from one rename. Swapping names changes the contents assigned to those names. For those cases, edit the sidecar explicitly to express the intended mapping. The manifest is supplied identity data, without provenance or authentication.

## D014 · Standalone import and persistence

**Accepted design for M2.** Standalone source has no repository history. Allocate IDs in a fresh program-local space deterministically, so formatting-only changes do not create spurious hash differences. Repeated ID strings in unrelated standalone programs imply no shared history. Use the manifest to retain identities across edits. This extends D003 without changing caller-assigned IDs in the Rust kernel. Explicit input paths avoid silently picking up an unrelated sidecar. The CLI stores no implicit state. It emits portable snapshots, renders source and a manifest to new files, and inspects through the same checked restore path. No transaction, publication or persistent identity service is assumed.

## D015 · Additive model versioning

**Accepted design for M3.** D006 requires versioning semantic changes while M1 and M2 require reproducible existing fingerprints. A global migration would rewrite every fixture. Give schema 2 only to records carrying new syntax and to a root containing any such record. Keep the original domain for every unchanged shape. The old decoder can reject new programs unambiguously. The identity manifest still describes the same declaration kinds. A callee's refined result can change the caller's execution while leaving the caller's local revision alone, so execution must always pin the full snapshot.

## D016 · Refinements and conversions

**Accepted design for M3.** Introduce inclusive integer intervals as the smallest refinement supporting W1, deferring general predicates to later work. Keep scalar representation equality and attach runtime checks to every parameter, let and return boundary. Invalid inputs become explicit result errors at the first failed check. Neither dropping the predicate into an alias nor assuming the input fits would enforce it. A widening conversion must cover the entire primitive source range, even when a specific input would fit. Other conversions check the actual value. No implicit numeric conversions. Old source identifiers colliding with M3 keywords require backticks. The older semantic records can be rendered with the escapes automatically.

## D017 · Bounded exploratory interpretation

**Accepted design for M3.** Evaluate an immutable snapshot by ID using explicit frames and a work stack. Rust call recursion could overflow the process stack on long legal call chains. Give the whole invocation shared fuel based on semantic operations so a nested call cannot reset it. Checked i128 operations and a second range check cover all primitive widths, including multiplication too large even for the carrier. Short-circuit boolean operators and conditional choice skip unused work. The depth limit and cooperative deadline provide additional safeguards. Scheduling can affect timeouts, while step accounting for a given evaluation path is deterministic. Assume an available host clock, sufficient process memory and validated inputs. No OS isolation, proof or trusted evidence is produced.

## D018 · Concrete sequence-counter workload

**Accepted design for M3.** The draft defines W2's policies without a width. Use u8 for a complete finite input sweep and implement both policies through branch selection. This avoids adding exceptional arithmetic primitives or permitting implicit overflow. At the upper endpoint the saturating function stays at 255 and the wrapping function returns 0. Ordinary addition of one must still fault there. Separate arithmetic boundary cases cover larger widths.

## D019 · CLI execution invocation and error classification

**Accepted during M3.** Specification §11 leaves several CLI and widening edge cases open; fix them explicitly rather than relying on implicit behaviour.

- Accept `--steps N` only immediately after `MODULE.FUNCTION`, with `N` a canonical unsigned decimal within `u64`. Values above `1_000_000` are accepted and clamped per §11.2. `N = 0` produces a `budget` fault at 0 steps. Missing or malformed `--steps` values produce a `usage` diagnostic. Other flag placements and spellings are unspecified and not supported.
- Emit CLI setup failures as closed `Diagnostic` JSON on stderr (exit status 1) with `/run/...` paths: malformed target or flag (`usage`), unresolvable or non-function `MODULE.FUNCTION` (`unknown_reference`), wrong argument count (`arity`), non-canonical or wrong-kind argument spelling (`invalid_literal`), non-UTF-8 arguments (`decode`) and file or write failures (`io`).
- Classify integer CLI arguments by spelling, not carrier width. Any canonically spelled integer (`0|-?[1-9][0-9]*`) for an integer parameter is forwarded to `execute`; values outside the primitive domain — including magnitudes beyond `i128` — report `Fault` (`invalid_value` at step 1 after entry charge). Refinement violations report `Fault` (`refinement`).
- Write `verent run` success output as compact JSON followed by one LF to stdout, flushed explicitly (matching `inspect` and M2-D02). Emit `Fault` JSON on stderr in §11.2 field order (`code`, `function`, `steps`, `message`) with one LF.
- Interpret §11.1 domain containment for `widen<T>(expr)` inclusively so identity widening (`widen<T>(x: T)`) is accepted.

## D020 · Additive schema 3 for function contracts

**Accepted design for M4.** Extending D015, add optional trailing `requires` and `ensures` predicate arrays to `Function`. Empty arrays are omitted from canonical JSON so all schema 1 and schema 2 records keep their exact bytes and hashes. A function with at least one `requires` or `ensures` clause has record schema 3; the root program schema is the maximum record schema across all top-level entities. Use the record's own schema in the §4 hash domain prefix (`verent:function:3\0`, `verent:snapshot:3\0`). Keep the identity manifest at schema 1 because contracts belong to existing function IDs.

## D021 · Pure-Rust exact verifier plus pluggable SMT-LIB 2 adapter

**Accepted design for M4.** No external SMT solver is installed in the baseline environment. Provide both:

- A zero-dependency pure-Rust verifier (`verent-exact:1`) combining sound integer interval propagation (for safety and range obligations across arbitrary widths) and exact finite-domain enumeration (when the product of parameter domain sizes is at most 65,536, matching M3 evaluation semantics exactly).
- A pure-Rust `QF_BV` SMT-LIB 2 encoder and subprocess solver adapter (`src/smt.rs`) that invokes a caller-supplied solver binary (or `z3` when found in `PATH` under `Auto`) with a 5-second default per-obligation timeout.

Every obligation that cannot be soundly proved or disproved yields `UNKNOWN`. Every `DISPROVED` outcome MUST carry a concrete counterexample confirmed by replaying the M3 evaluator (`execute`) against the exact snapshot; unreplayable solver models downgrade to `UNKNOWN`. Vacuous preconditions are detected via a separate `precondition_sat` obligation and flag dependent obligations with `vacuous: true`.

## D022 · Retain D013 rename heuristic for M4

**Accepted by project owner during M4 planning.** Keep D013's single-pair rename heuristic in the identity manifest. M4 evidence binds `snapshot_hash`, `entity_revision`, `formula_hash`, and `verifier` identity, so any content change marks prior evidence `STALE` even when a logical ID is reused. Revisit rename provenance before M6 strict publication if needed.

## D023 · M4 contract and replay clarifications

**Accepted during M4.** Resolve minor edge cases surfaced during independent test design:

- `implies` (`==>`) is short-circuit `!left || right`; therefore `x != 0u8 ==> 1u8 / x == 0u8` is safe, whereas `x == 0u8 ==> 1u8 / x == 0u8` evaluates `1u8 / 0u8` at `x = 0` and faults.
- Reject explicit empty `"requires": []` and `"ensures": []` arrays in input JSON (closed schema; omitted when empty).
- `!=` lowers to `!(a == b)` and is permitted on any equal types (`Op::Eq`), not only integers. `ensures` before `requires` in source is rejected.
- When `precondition_sat` is `DISPROVED`, dependent `safety`, `ensures:<i>:safety` and `ensures:<i>` obligations carry `vacuous: true`.
- `replay_counterexample` validates entry parameter types/refinements and `requires`, and for fault counterexamples requires both matching `fault.code` and `fault.function`. It replays via M3 `execute` (which does not evaluate contracts directly).
- `solve_with_smtlib` avoids blocking on inherited grandchild pipes on timeout by skipping thread joins after `child.kill()` + `child.wait()`; grandchild cleanup is best-effort without OS process-group kill or `unsafe`.

## D024 · Stateless M5 semantic agent interface

**Accepted design for M5.** Build the M5 query, context, impact and structured-edit layer entirely on top of existing immutable `Snapshot` (schemas 1–3) with no wire changes to program records. Keep operations stateless: `apply_edits` and `impact` produce detached candidate snapshots and leave the base snapshot untouched. Transactions, commit/abort, policy gates and persistent storage belong to M6.

- Extend the §8 `api_version: 1` closed JSON envelope with `list_symbols`, `describe`, `dependencies`, `get_context`, `impact` and `apply`. Every request pins the base `snapshot` hash and rejects stale or unknown hashes.
- Require `expected_entity_revision` on every edit targeting an existing entity, checked against the base snapshot. Reject duplicate edits to the same existing entity in a single batch. Automatically compute record and root schemas (1/2/3) before `Snapshot::accept`.
- `get_context` enforces deterministic byte budgets (`default 4096`), includes the target, referenced type definitions and callee contract summaries before bodies, and explicitly lists every omission (`budget_exceeded`, `summarized_contract_only`, `depth_limit`), `truncated`, `blocked` (when a material dependency or the target itself could not fit) and an opaque `continuation` token. Never silently truncate required definitions or contracts.
- Add [W7](../benchmarks/w7_refactor.json) as a multi-caller shared-utility refactor fixture proving rename preserves logical IDs and leaves caller revisions untouched while flagging transitive impact and invalidated obligations.

## D025 · M5 API envelope and query shape decisions

**Accepted during M5.** Fix minor API and query shapes surfaced during independent testing (including M5-D01):

- Use nested `"filter": { ... }` on `list_symbols` inside the `api_version: 1` envelope (reusing `ListSymbolsFilter` and keeping top-level envelope fields disjoint). Flat filter fields such as top-level `"kind"` are rejected with `decode`.
- `list_symbols` with `module: Some(<id|name>)` and `kind: None` returns the module record itself alongside its member types and functions; pass `kind` to restrict to a single kind.
- `ContextRequest.budget_bytes` is `Option<usize>` (default `4096`). `list_symbols` returns `Vec<SymbolSummary>`, `query_dependencies` takes `Option<&[EdgeKind]>`, and `handle_api_json` takes `(&Snapshot, &[u8]) -> ApiResponse`.
- `EntityRecord` serializes as a single-key object (`{"module":{...}}`, `{"type":{...}}`, `{"function":{...}}`).
- `verent api` accepts `-` to read the request JSON from stdin as well as a file path. `verent apply` writes canonical candidate snapshot JSON to stdout.

## D026 · M6 in-memory transactions, strict governance, and owner approvals

**Accepted design for M6.** Implement transactions, preview diffs, strict commit/abort, policy checks, evidence invalidation and regression replay as a stateless-snapshot-backed `Repository` in `src/tx.rs` with zero changes to program schemas (1–3) and zero new crate dependencies. Persistent on-disk store locking and remote identity services remain future work.

- Keep D013/D022's manifest rename heuristic unchanged; M6 strict commit NEVER trusts imported or prior evidence and requires a fresh `ValidationRecord` bound to the exact `base_snapshot_hash`, `candidate_snapshot_hash`, `policy_hash` and `tx_id`.
- Under `PolicyMode::Strict`, any change to `requires`/`ensures`, function signature, type bounds, removal of an entity, rename of a protected entity, or weakening of repository policy (`allow_unknown: true`, `require_non_vacuous: false`, or switching to `Exploratory`) requires a separate `Approval` binding both `base_snapshot_hash` and `candidate_snapshot_hash` and naming every affected entity ID. `approval.approver` MUST be non-empty and MUST differ from `tx.author` (rejecting self-approval with `self_approval_forbidden`).
- Changing only a function body does not require owner approval when contracts, signature and bounds are unchanged, provided all changed and transitively impacted obligations are freshly `VERIFIED` and non-vacuous and all required regression tests pass.
- Commit checks `tx.status == Open`, `repo.current_hash == tx.base_snapshot_hash == expected_base_hash`, exact `validation.id`, recomputed candidate hash, `validation.policy_hash == hash(repo.policy)` and `validation.passed` before updating `repo`. Abort discards the draft and leaves base, history and stored evidence untouched.

## D027 · M6 repository API and policy-weakening approval decisions

**Accepted during M6.** Pin concrete `src/tx.rs` API shapes and governance details confirmed during independent testing:

- `RegressionTest` uses `{ id, function, args, expected }`. `Repository` and `Transaction` keep fields private behind explicit accessors and mutators (`register_test`, `record_counterexample`, `evidence_for`, `set_evidence`, `begin(&mut self, author)`, `preview`, `validate`, `validate_with_policy`, `commit`, `abort`). `ValidationRecord.evidence_status` maps prior base evidence IDs to their `check_evidence` status against the candidate.
- Unapproved policy weakening fails closed with `policy_weakened` (or `approval_required` when entities also need approval). `commit` allows a validated policy-weakened transaction (`policy_hash != hash(repo.policy)`) only when `diff.policy_weakened` is backed by a valid non-self owner `Approval` bound to exact base and candidate hashes and `passed == true`.
- Any `update_bounds` op triggers `requires_approval`, including identical bounds, because it edits a type boundary.
- `policy_weakened` currently checks `mode`, `allow_unknown` and `require_non_vacuous`; shrinking `protected_entities` in `validate_with_policy` is recorded as a limitation to address before multi-user governance.

## D028 · M7 deterministic benchmark harness and live-LLM honesty boundary

**Accepted design for M7.** Build a reproducible paired benchmark harness (`src/bench.rs`, `verent bench`) comparing `text` (exported `.vrn` + manifest search/replace + re-import) and `semantic` (`api_version: 1` local queries + `EditOp`) arms across 10 frozen variants of W1, W2 and W7 (`3` paired repetitions each = `60` attempts) with separated task briefs (`benchmarks/m7_variants.json`) and hidden oracles (`benchmarks/oracles/m7_oracles.json`).

- Because no external LLM API is available in this offline environment, scripted calibration runs MUST be labeled `"model_id": "scripted-reference-workflow"` with byte-derived token estimates (`bytes.div_ceil(4)`) explicitly marked as estimates. They measure real Verent structural properties (context bytes, tool calls, unrelated entity edits, round-trip integrity, stale-evidence rejection, counterexample replay and elapsed time), NOT live LLM accuracy, real tokenizer counts or human review time.
- Support ingesting external live-LLM JSONL logs via `verent bench summarize RUNS.jsonl` so real paired trials can be scored under identical all-attempt distributions (including failures, denominators, medians, min/max and IQR).
- Record an explicit proceed/redesign/stop decision separating what the structural pilot demonstrates from what still requires live LLM trials before committing to M8.

## D029 · M7 statistics, acceptance formula, and report labeling

**Accepted during M7.** Pin exact benchmark harness statistics and reporting rules confirmed during independent verification:

- `DistributionStats` uses R-7 linear interpolation over sorted values (`p25`, `p75`, `median` averaging the two middle values for even `n`, `iqr = p75 - p25`).
- Strict `accepted_attempts` requires `failure_mode.is_none() && oracle_passed && round_trip_ok && stale_rejected`. Every attempt — including failures — remains in byte/token/tool-call/elapsed distributions and denominators.
- `AttemptRecord` stores `usize` byte/token/tool/unrelated counts, `u64` `seed`/`elapsed_ms`, and `changed_entities: Vec<String>`. `format_markdown_report(&BenchmarkSummary, &[AttemptRecord])` emits sorted unique `model_id` and `token_count_source` values from the attempts (e.g., `scripted-reference-workflow`, `estimated_bytes_div_4`) and labels combined I/O tokens explicitly.
- `verent bench run --pairs 0` fails closed with a `Diagnostic` on stderr (exit 1).

## D030 · Live M7 pilot decision: redesign semantic API before M8

**Recorded 2026-12-19.** Executed 20 live isolated Antigravity subagent trials (10 variants × 1 pair × 2 arms) on `gemini-4-hydrogen-tiered-high` with real provider-reported tokens ([raw JSONL](../reports/m7_live_raw.jsonl), [analysis](../reports/m7_live_analysis.md)). Both arms achieved `10/10` accepted, `0` unrelated edits, `10/10` round-trip integrity, `10/10` stale rejection and `3/3` counterexample replay. However, **Text beat Semantic on 9/10 variants** (`24,332.5` vs `38,813.0` median uncached tokens, `+59.5%`; `17.0s` vs `38.5s`, `+126.5%`), driven by `9/10` semantic runs hitting 1–4 JSON/API `decode` retries (including probing serde error messages with dummy variants) and raw JSON AST verbosity.

**Decision:** Keep M8 on hold and redesign the semantic API surface first (compact `.vrn` body/contract views & edits backed by IDs, discoverable `schema` op, larger W7 scale fixture, and `provider_reported` report banner fix), then re-run paired live trials at `pairs = 3`.

## D031 · M7.1 semantic API ergonomics and compact `.vrn` edit surface

**Accepted design for M7.1 (addressing D030 live-trial findings).** Add five backwards-compatible improvements without altering program schemas (1–3), existing M1–M7 hashes, or the frozen 10-variant `benchmarks/m7_variants.json`:

1. **Compact `.vrn` edits & views (`EditOp::ReplaceBodyVrn`, `EditOp::ReplaceContractsVrn`, `format: "compact"`):** Parse `.vrn` function bodies and contract predicates against the target function's existing module imports, parameters, return type and logical IDs, so agents can author concise Verent syntax while keeping logical ID authority underneath. Expose single-entity canonical `.vrn` rendering via `describe` / `get_context` (`format: "compact"`).
2. **Discoverable schema (`verent schema` CLI & `api` `op: "schema"`):** Return a compact JSON describing `api_version: 1`, operations, `EditOp` variants, `Expr`/`Pred` variants, and concise `.vrn` / `verent run` syntax tips so agents do not probe serde errors.
3. **Read-only API ergonomics:** Allow read-only `api` ops (`schema`, `list_symbols`, `describe`, `dependencies`, `get_context`) to omit `snapshot` (while still rejecting any mismatched explicit hash with `stale_snapshot`), and resolve `entity` by either logical ID or `MODULE.MEMBER` qualified name. Mutating/impact ops (`impact`, `apply`) continue requiring an exact matching `snapshot` hash.
4. **Large-scale W7 fixture (`verent bench scale-fixture OUT_DIR`):** Generate a realistic 25-module / 250+-function W7 rename fixture (~25 KB `.vrn`, ~60 KB manifest) separately from frozen `benchmarks/m7_variants.json` to measure where local semantic extraction overtakes full-file text reads.
5. **Live-trial report banner fix:** When all scored attempts carry `token_count_source == "provider_reported"`, `format_markdown_report` emits a live-trial notice and labels provider-reported tokens accurately instead of the offline-calibration banner.

## D032 · M7.1 live re-trial findings and architecture decision

**Recorded 2026-12-19.** Executed 22 live isolated Antigravity subagent runs (10 frozen variants + 267-function `w7_xlarge_267fn_rename`, × 1 pair × 2 arms) on `gemini-4-hydrogen-tiered-high` with provider-reported tokens ([raw JSONL](../reports/m7_live_v2_raw.jsonl), [summary](../reports/m7_live_v2_report.md), [analysis](../reports/m7_live_v2_analysis.md)).

- **Outcome:** Both arms achieved `11/11` accepted, `0` unrelated edits, `11/11` round-trip, `11/11` stale rejection and `3/3` counterexample replay. `verent schema` cut `w1_repair_const_zero` [text] tokens by `-64.2%` (`62,440 → 22,362`, `4 → 0` retries), and semantic beat text on `input_bytes` for both `w7_large_context_rename` (`-14.9%`) and `w7_xlarge_267fn_rename` (`-4.8%`). However, semantic median uncached tokens remained higher (`38,766.0` vs `23,311.0`, `+66.3%`) — partly due to a disclosed prompt confound (all `11/11` semantic runs hit `missing field api_version` on their first `verent api` call) and partly due to multi-step JSON envelope / `ops.json` overhead compared with `edit_file` + `grep`/`sed` on `.vrn`.
- **Decision:** Keep `.vrn` as a first-class editing surface alongside the semantic kernel (logical IDs, verification, counterexample replay and strict transactions). Keep M8 on hold until explicitly authorized; consider concise one-call semantic CLI verbs (`verent rename`, `verent edit-body`, `verent edit-contracts`) and clean `pairs = 3` multi-model replication if continuing the H1 experiment.

## D033 · Additive schema 4 for L1 composite types, matching, and bounded loops

**Accepted design for M8 (authorized 2026-12-19).** Extend Verent additively to schema 4 without changing schemas 1–3 or any existing M1–M7.1 canonical bytes, hashes, or tests:

- Add optional trailing `l1: Option<L1Type>` on `TypeDef` (`Record { fields }`, `Array { elem, len }`, `Enum { variants }`, omitted when `None`; requires `repr: Primitive::Unit` and `bounds: None`). One unified `Enum` covers `Option<T>`, `Result<T, E>`, and state-machine enums.
- Add L1 `Expr` variants (`ArrayLit`, `Index`, `RecordLit`, `Field`, `Variant`, `Match`) with mandatory exhaustive matching on `Enum`, plus pure bounded loop `Stmt::ForRange { index, start, end, acc, init, invariant, step }` (capped at `MAX_LOOP_ITERS = 1_024`, charging step fuel every iteration, checking optional `invariant` at entry and after each step).
- Remove `Copy` from `Value` (retain `Clone`) and add `Array`, `Record`, and `Variant` runtime values. Report explicit `out_of_bounds`, `invariant`, and `loop_limit` faults.
- In `src/verify.rs` and `src/smt.rs`, return explicit `Status::Unknown` for schema-4 L1 functions/types until formal composite/loop proof rules exist (never falsely claim `VERIFIED`).
- Execute M8 in two verified phases: **M8a** (schema 4 kernel, evaluator, `.vrn` round trips, honest `UNKNOWN` verifier guard) and **M8b** (expanded workloads W3–W6, W8–W9, benchmarks, final docs).

## D034 · M9 effects/ownership model, C11 backend, and simulated metrology pilot

**Accepted design for M9.** Keep program schemas 1–4 and all 225 M1–M8 tests/bytes/hashes completely unchanged. Add three orthogonal modules:

- **`src/effects.rs` (effects, borrows & unverified target constraints):** Sidecar `FunctionEffects` declarations (`ReadRegister`, `WriteRegister`, `ReadQueue`, `WriteQueue`, `Allocate`, `Block`, `Sleep`; `forbids` lists; `Owned`/`BorrowShared`/`BorrowMut` parameter ownership). Propagate effects transitively over the acyclic call graph, reject undeclared or forbidden effects (direct or transitive) and aliased mutable borrows at call sites, and explicitly emit `unverified_target_constraints` (WCET, stack depth, MMIO ordering, DMA aliasing) with status `UNVERIFIED` / `UNKNOWN` — never claiming target proof from declarations alone.
- **`src/backend_c.rs` (checked C11 backend):** Emit portable, warning-clean C11 (`-std=c11 -Wall -Wextra -Werror`) covering schemas 1–4 scalar and L1 constructs with explicit checked arithmetic (no signed-overflow UB), division-by-zero and `MIN / -1` guards, refinement checks, `out_of_bounds`, `invariant`, and `loop_limit` fault reporting. Include explicit unverified target constraint headers. Differential tests compile with the host C compiler (`cc`) and assert agreement with `verent::execute`.
- **`src/sim.rs` (simulated metrology & W10 ring-buffer pilot):** Deterministic host simulator combining a mock 12-bit ADC register, fixed-capacity W10 ring buffer, and millivolt output queue, gated by `check_effects`, driving both the interpreter and the compiled C11 backend over the same waveform (plus fault injection at `4096`). No live hardware, MMIO, or RTOS programming is included.

## D035 · M10 requirement graph, compatibility checks, proof certificates, and candidate ranking

**Accepted design for M10.** Keep program schemas 1–4 and all 237 M1–M9 tests/bytes/hashes completely unchanged. Add three orthogonal modules:

- **`src/req_graph.rs` (requirement/decision graph & semantic compatibility):** Sidecar `RequirementGraph` (schema 1) linking requirements and governing decisions to snapshot entity IDs, with cycle/dangling validation, transitive multi-function impact, atomic `governed_requirement_change` backed by strict `Transaction` approval rules (rolling back both `repo` and `graph` on failure), and `check_compatibility` classifying removed entities, renames (`id_preserved`), type bounds/repr/L1 changes, signature changes and contract strengthening/weakening.
- **`src/cert.rs` (feasible proof certificates):** Deterministic schema-1 `ProofCertificate` records carrying domain-separated `witness_digest` (`verent:witness:1\0`) and `certificate_id` (`verent:cert:1\0`), independently re-checked by `verify_certificate` into `VALID`, `STALE`, `TAMPERED`, `UNVERIFIED`, or `FAILED`. Obligations that are `UNKNOWN` (such as schema-4 L1) or `DISPROVED` are never issued as `ExhaustiveFiniteDomain` or `VERIFIED`.
- **`src/synth.rs` (synthesis candidate ranking & verified optimisation):** Evaluates `CandidateSpec` edits against compatibility, full verification, proof certificate validation, exact interpreter equivalence over `bench_inputs`, and optional differential C11 harness verification, ranking accepted candidates deterministically by lowest `total_steps`, lowest `max_steps`, then `id`. Demonstrated end to end in `verent demo m10-pilot`.

## D036 · Dual code-generation backends (C11 and optional textual LLVM IR)

**Accepted post-M10 direction.** Retain the checked C11 backend (`src/backend_c.rs`) for human auditability and non-LLVM/embedded C toolchains, and add an optional zero-dependency textual LLVM IR backend (`src/backend_llvm.rs`, `verent emit-llvm`) using modern opaque-pointer (`ptr`) IR, native `@llvm.*.with.overflow.*` intrinsics (eliminating the `__int128` requirement), and explicit `ptr noalias %fault_slot` fault propagation. Both backends preserve exact fault-code parity with `verent::execute` and emit explicit unverified target constraint headers.
