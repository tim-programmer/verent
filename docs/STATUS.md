# Verent 0.1.0 session status

Updated 2026-12-19, Pacific/Auckland. **Designed for machines. Readable by humans.**

## 1. State and authorized scope

**M0, M1, M2 and M3 accepted.** The primary accepted M3 on 2026-12-19 after independent verification recommended acceptance and final integration checks passed. No known M3 defect remains open. Stop after M3. M4 and later milestones need explicit authorization. Because `.codex/agents/*.toml` pins `code_worker` and `tester` to `gpt-6.2-sol` (unavailable in Antigravity), M3 ran with explicit user-approved model substitutions: `code_worker` ran on Claude Opus 5.5 for M3-A01 and Gemini Pro for M3-A02 (after Claude hit the 5-hour third-party usage limit), and `tester` ran on Gemini Pro for M3-T01–T04. There is no configured Git remote. The repository name is `verent` regardless of local checkout directory. No published release is implied.

Start a new session with [AGENTS](../AGENTS.md), this record, the [roadmap](ROADMAP.md), the [current specification](SPECIFICATION.md), [decisions](DECISIONS.md) and [architecture](ARCHITECTURE.md). Inspect the working tree, rerun the checks below and verify current scope. The initial checkout had no Cargo manifest, code, test suite or living status records. The initial Cargo test attempt therefore had no project to run. The unchanged [historical draft](AI_NATIVE_LANGUAGE_SPEC_v0.1.md) has SHA-256 `d02ca3df7cffb7061e3fd5071f1cc1c0ecc0c6b3055d2c15a990a26acc693d05` before and after the work.

## 2. M0 and M1 evidence

| Gate | Evidence |
|---|---|
| M0 versioned model, numerical and policy choices | Specification §§1–4 and §§6–8, decision log D001–D011. The fixture notation is provisional. The API envelope and later L0 policies are design only. |
| M0 fixture and benchmark readiness | [Six valid and nine invalid programs](SPECIFICATION.md#9-diagnostic-vocabulary-and-sample-corpus) tested through both entry points. [W1 task](../benchmarks/w1_adc.json) includes an independent mathematical oracle. |
| M1 model and validation | [Records](../src/model.rs) and [checker](../src/check.rs) cover namespaces, typed declarations, lets, returns, calls and scalar expressions. Independent checks include all 800 operator/operand-type combinations and eight integer widths/signedness combinations with boundaries. |
| Scope, references and diagnostics | [Independent suite](../tests/m1_acceptance.rs) exercises duplicate IDs and names, all reference classes, direct import rules, local scope, forward calls, recursion, wrong types, closed JSON shapes, malformed input and resource limits. All 512 directed call graphs on three functions matched an independent reachability oracle. Both reviewed defects below have regressions. |
| Logical identity, revisions and dependencies | Rename and body-edit tests preserve IDs, change local revisions, keep unaffected callers stable and check exact forward and reverse edges. Dangling candidates fail. |
| Canonical bytes and hashes | Two exact wire vectors, independent SHA-256 constants, formatting and escape variants, 5,184 exhaustive permutations of four unordered collections, and order-sensitive expression and body checks. No randomized seeds. |
| Immutable acceptance | Private [snapshot](../src/snapshot.rs) fields, borrowed access, a compile-fail mutation test and tests for isolation after detached edits, failed candidates and restore. |
| Demonstration and continuity | [CLI tests](../tests/cli.rs), repeated demo output, [README](../README.md), living architecture, decisions, roadmap and this handoff. |

Independent fixture expectations came from the specification. The primary reviewed the validation phases, edge construction, call cycle check, hash inputs, closed decoding, resource handling, snapshot ownership, tests and demonstration. These are scoped checks, with no general correctness or performance claim.

## 3. Reproduction and M1 baseline

Tested locally with Rust and Cargo 1.72.1 on Linux, locked dependencies already cached. From the repository root, use a fresh Cargo target directory for an independent clean build if desired. Omit `--offline` when populating a new cache.

```sh
cargo fmt --all -- --check
cargo build --offline --locked --all-targets
cargo test --offline --locked
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --release --offline --locked
cargo run --offline --locked --quiet -- demo add
cargo run --offline --locked --quiet --example add
sha256sum docs/AI_NATIVE_LANGUAGE_SPEC_v0.1.md
```

**M1 results.** The locked all-target build, formatting check and Clippy with warnings denied passed. Integration started with a clean target directory. After two final tests were added, the full rerun passed **49 tests in each of debug and release**, with zero failures or ignored tests. The count includes six unit tests, 40 independent kernel tests, two CLI tests and one compile-fail doctest. CLI and example output matched byte for byte across repeat runs and debug/release CLI builds. The documentation links, fenced JSON, rendered tables, architecture diagram and Rust lookup snippet were checked. The baseline digest matched.

The headless demo constructs `arithmetic.add` using stable module, function and parameter IDs, checks the membership and read edges and restores the original canonical bytes. The detached edit changes only the name to `sum`. Both definitions retain `fn_add`. The original bytes and lookup remain intact. The primary recomputed the printed SHA-256 values independently with Python hashlib over the specified domain, NUL and JSON.

| Record | Original | Renamed |
|---|---|---|
| Snapshot | `7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093` | `9bc9f75c3747a81d60473ca9284d5b7d1ab11058b86cf1e481be7c7abd418ac5` |
| Function | `88f582293359c4ef3b2f94ee97789a48c77cefe7ffc26d9286ea6621cec057f9` | `21299dc93a3d6c93b5b61a10c649783e794d22a06f1129118e911a82338dfed1` |

For W1, direct integer calculation met the published inequality at all 4,096 samples, matched seven public vectors including both endpoints, and separately passed all 4,095 adjacent monotonicity checks. This checks the public oracle's consistency. No Verent ADC program ran.

## 4. Failures and repairs

- **M1-D01, incorrect entity attribution.** In a graph with `z` calling itself and `a`, an earlier cycle diagnostic implicated acyclic `a`. Independently reproduced. The cycle check now reports the graph without guessing an entity. Regression `recursion_diagnostic_does_not_blame_cycle_dependency` passes.
- **M1-D02, incorrect submitted path.** With modules `z` (schema 2) and `a` (schema 1), sorting before validation reported `/modules/1/schema`. Independently reproduced. Validation now precedes sorting. Regression `rejected_candidates_report_paths_in_submitted_order` checks `/modules/0/schema` on construction and decode.

Both cases rejected the invalid graph even before repair. The incorrect diagnostic locations mattered for targeted machine edits.

- **M2-D01, grouping limit.** The initial parser counted the expression root and right-operand recursion against the grouping limit. Exactly 64 groups around `1` failed independently. The corrected parser tracks explicit nesting separately from traversal and AST depth. Regression `grouping_and_expression_depth_limits_are_independent` exercises both sides of the limits.
- **M2-D02, missing write failure.** Redirecting the small add import to Linux `/dev/full` returned success because standard output buffered the bytes until exit. Import and inspect now flush explicitly. The tester reproduced the original failure, and `cli_import_reports_buffered_stdout_flush_failure` now confirms a nonzero exit and `io` diagnostic for the import.
- **M3-D01, beyond-`i128` integer argument classification.** In `verent run`, canonically spelled integers exceeding `i128` (for example `99999999999999999999999999999999999999999`) initially produced an `invalid_literal` diagnostic with an inaccurate message instead of an `invalid_value` fault, inconsistent with smaller out-of-range integers such as `-1` or `65536`. Independently reproduced in `cli_run_setup_failures_unknown_targets_bad_args_and_bad_steps`. Repaired in [src/run_args.rs](../src/run_args.rs) by saturating out-of-`i128` canonical decimals to `i128::MIN`/`i128::MAX` before calling `execute` (both sentinels lie outside every supported `<= 64`-bit integer primitive). Both positive and negative regressions pass in debug and release.

## 5. M2 evidence

The starting M1 build and 49 tests were rerun successfully before source work. D012–D014 and specification §10 define the source contract. See [source implementation](../src/text/mod.rs), [independent source tests](../tests/m2_acceptance.rs), [CLI tests](../tests/m2_cli.rs) and [documented walkthrough](../README.md#2-round-trip-a-verent-program).

- The independent suite compares programs, canonical bytes, hashes, revisions, identities, forward and reverse edges and deterministic re-exports of the six valid M0 fixtures. It also covers all 18 reserved spellings, integer boundaries, 504 well-typed operator nesting cases, type inference, scope, manifest ambiguity and malformed inputs.
- The primary reviewed parsing, identity reconciliation, type inference, rendering, the shared validation boundary and CLI file handling. The README commands reproduced both original M1 demo snapshots byte for byte, including the two hashes in §3. An export reproduced the checked-in source and manifest. The architecture example round-tripped two modules and a forward reference. Renaming `counts.step` to `counts.increment` and updating its call left the stored `app.next` record and revision unchanged.

The primary reran the commands in §3 on Linux with Rust 1.72.1. The all-target debug build, formatting and Clippy with warnings denied passed. **87 tests passed in each of debug and release**, with zero failures or ignored tests. The count comprises ten unit tests, 40 M1 and 29 M2 independent library tests, two M1 and five M2 CLI tests and one compile-fail doctest. The new tests are deterministic. The output error regression uses Linux `/dev/full`. Both M2 regressions pass. In separate release CLI checks, the primary padded the example source to 128 MiB and its manifest to 32 MiB with spaces, one input at a time. Each reproduced the original bytes at the limit and returned a resource diagnostic with no snapshot at one byte over. All six valid fixtures passed the source and identity round trip. M1 demo output and the historical draft digest were unchanged. A stale roadmap anchor found during documentation checking was corrected.

## 6. M3 evidence

D015–D019 and specification §11 define the M3 contract. See [evaluator](../src/evaluator.rs), [CLI argument parsing](../src/run_args.rs), [CLI entry point](../src/main.rs), [ADC example](../examples/adc.vrn) ([manifest](../examples/adc.manifest.json)), [counter example](../examples/counter.vrn) ([manifest](../examples/counter.manifest.json)), [execution tests](../tests/m3_execution.rs), [CLI run tests](../tests/m3_cli.rs) and [schema-2 syntax tests](../tests/m3_syntax.rs).

- **W1 (ADC scaling):** `metrology.adc_to_mv` passed all 4,096 inputs against the [W1 oracle](../benchmarks/w1_adc.json) inequality, both endpoints (`0 -> 0`, `4095 -> 3300` at 8 steps), all 4,095 adjacent monotonicity pairs and all seven public vectors. Input `4096` and other outside-domain inputs produced `refinement` or `invalid_value` faults.
- **W2 (sequence counter):** `sequence.next_saturating` and `sequence.next_wrapping` passed all 256×2 inputs against [W2](../benchmarks/w2_counter.json) (7 steps at `255`, 9 steps for `0..=254`). Ordinary `u8` addition at `255` faulted with `overflow` at 5 steps.
- **Evaluator and schema-2 round trips:** Independent suites verified checked arithmetic and comparison matrices across all integer widths, exhaustive 8-bit arithmetic/comparison/conversion, all 26 valid widening pairs (18 strictly widening plus 8 identity widenings) and all 38 rejected non-containing widenings, lazy `&&`/`||`/`if`, left-to-right operand and argument ordering, refinement checks on parameters/lets/returns, exact step budgets and the `1_000_000` global cap, call-depth limit `1_024` without host stack overflow, schema 1/2 versioning and domain hashes, backtick escaping of `if`/`else`/`where`/`widen`/`convert`, contextual `value`, depth limit `32`/`33` and CLI round trips of `examples/adc.vrn` and `examples/counter.vrn` with and without manifests.
- **Verification commands and counts:** Independent tester verification (M3-T04) and primary integration checks ran `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, `cargo test --offline --locked` and `cargo test --release --offline --locked`. All passed with **126 tests in each of debug and release**, zero failures or ignored tests: 12 lib unit, 8 bin unit, 2 M1 CLI, 40 M1 acceptance, 29 M2 acceptance, 5 M2 CLI, 10 M3 CLI, 13 M3 execution, 6 M3 syntax and 1 compile-fail doctest. `demo add` and `--example add` matched byte for byte with all four §3 hashes unchanged. The [README §4](../README.md#4-run-a-function) commands produced the documented outputs (`3300`/8 steps, `255`/7 steps, `0`/7 steps and `refinement` fault for `4096`). The historical draft SHA-256 matched `d02ca3df7cffb7061e3fd5071f1cc1c0ecc0c6b3055d2c15a990a26acc693d05`.

## 7. Limitations and open work

- Structure, scalar typing and bounded scalar execution (checked arithmetic, explicit conversions, conditionals, pure calls and integer interval refinements) are implemented and run. Contracts, formal verification, solver integration and strict publication are **not implemented**. Execution is exploratory and establishes only observed evaluations.
- Version 1 limits identifiers to 64 ASCII characters, snapshot JSON to 8 MiB and expression depth to 32. Acceptance may allocate multiple representations. It is single-process and rebuilds the full checked model. No hostile resource isolation, exhaustive malformed-input proof, performance benchmark or cross-platform qualification has been performed.
- Standalone source allocates program-local IDs. For continuing identity use the sidecar. A single unmatched pair per owner and kind is treated as a rename, including a same-group removal and insertion. Multiple unmatched names require explicit mapping. Manifest provenance and continuity across histories remain caller responsibilities. Snapshot retention, trusted provenance, persistence, transactions and proof invalidation remain future work. A hash assumes collision resistance and does not establish behavioural equivalence.
- The source view covers the accepted scalar fragment. Comments and original formatting are discarded. The source and manifest limits are 128 MiB and 32 MiB. Syntax errors carry one-based line and byte column. Some semantic failures use a general source or structured record path. Export refuses existing files but provides no crash-atomic pair publication. No hidden benchmark or empirical AI productivity claim exists.
- **M3 limitations:** The 5-second cooperative `timeout` deadline is not deterministically testable via the public API within the `1_000_000`-step cap (covered by unit test `expired_deadline_is_deterministic`). Reserved or backtick-escaped identifiers in CLI `MODULE.FUNCTION` are untested. Alternative `--steps` placements or spellings (`--steps` after `ARG`, `--steps=N`, repeated `--steps`) are unsupported. `run_args::parse_argument` saturates canonical integers beyond `i128` to `i128::MIN`/`i128::MAX` (sound while primitives remain `<= 64`-bit; revisit if wider primitives are added). Parser grouping depth `64` was not separately exercised wrapping M3 `if`/`widen`/`convert`. Linux `/dev/full` flush tests are Linux-only. Execution is single-process with no OS sandbox, no proof claim and no `demo add` broken-pipe handling.

## 8. Next decision

Await explicit M4 approval. M4 will introduce contract predicates, `requires`/`ensures`, a solver adapter, structured statuses and counterexample replay. Before binding proof evidence to logical IDs in M4/M6, revisit D013's single-pair rename heuristic so a simultaneous delete-and-add cannot silently inherit prior evidence.
