# Verent milestone roadmap

The historical [§10 plan](AI_NATIVE_LANGUAGE_SPEC_v0.1.md#10-milestone-plan) defines the gates. Current authorization extends through M3. The [status record](STATUS.md) holds reproducible evidence, limitations and follow-up work. M0 and M1 also require a passing build, required tests, independent verification, a successful add demonstration and updated project memory. Later stages below are planned and have no implementation evidence.

## M0 · Specification freeze

**Accepted 2026-12-19.** Initial design, no prerequisite. Resolve ambiguities and fix versioned L0 rules, fixture grammar, entity schemas, API envelope and a benchmark task with oracle. Deliver an M1 plan, explicit validation policy and acceptance tests. Exit with at least 12 agreed valid and invalid sample programs and unambiguous numeric and policy decisions. Evidence in [specification](SPECIFICATION.md), [decisions](DECISIONS.md), [W1](../benchmarks/w1_adc.json) and the [15 independent fixtures](../tests/support/mod.rs).

## M1 · Semantic kernel

**Accepted 2026-12-19.** Depends on M0 design. Establish a directly manipulable scalar semantic model. Deliver modules, namespaces, types, functions, typed expressions and statements, stable ID references, revision hashes, bidirectional dependencies, structured diagnostics, immutable snapshots and deterministic JSON restore. Exit when scope, type, duplicate and dangling reference errors are rejected, a rename preserves ID, bytes and hashes reproduce and the original survives edits. Require the add example and independent tests of these behaviours. See [acceptance plan](SPECIFICATION.md#5-m1-implementation-and-acceptance-plan) and [verified results](STATUS.md#2-m0-and-m1-evidence). All 49 tests passed in debug and release.

## M2 · Human-readable view

**Accepted 2026-12-19.** Depends on M1. Make structured programs inspectable and recoverable by humans. Deliver minimal parser, canonical renderer, identity manifest, `.vrn` import/export and `verent` CLI inspection. Require 100% semantic and identity round trips for fixtures, stable semantic hashes across formatting changes and diagnostic rejection of malformed imports. [M2 evidence](STATUS.md#5-m2-evidence) records 6/6 exact fixture round trips and all 87 tests passing in both debug and release.

## M3 · Execution and safety

**Accepted 2026-12-19.** Depends on M1. M2 is complete. Deliver a bounded reference interpreter, checked integer arithmetic, conditionals, pure calls, refinements and explicit faults. Require W1 and W2 execution, passing boundary and invalid arithmetic fixtures, no silent wrap and a working execution budget. [M3 evidence](STATUS.md#6-m3-evidence) records W1 and W2 end-to-end execution, `verent run`, schema-2 round trips and all 126 tests passing in both debug and release.

## M4 · Contracts and verifier

**Accepted 2026-12-19.** Depends on M2 and M3. Deliver safety obligations, requires/ensures, a solver adapter, structured statuses and counterexample replay. Require a correct ADC proof or explicit UNKNOWN, a concrete endpoint failure for the constant-zero body and passing vacuity and stale-evidence tests. [M4 evidence](STATUS.md#7-m4-evidence) records schema-3 round trips, `adc_verified.vrn` proof (`verent-exact:1`), constant-zero counterexample replay, vacuity/staleness checks, mock SMT-LIB 2 adapter tests and all 169 tests passing in both debug and release.

## M5 · Semantic agent interface

**Accepted 2026-12-19.** Depends on M4. Enable local inspection and structured edits through queries, context packages, dependency and impact reports and typed operations. Require discovery, update and rename without reading or replacing a whole source file, explicit budget omissions and W7 passing. [M5 evidence](STATUS.md#8-m5-evidence) records `list_symbols`, `describe`, `dependencies`, budget-bounded `get_context`, typed `EditOp`, `analyze_impact`, `api_version: 1` CLI (`verent api`/`verent apply`), W7 round trips and all 186 tests passing in both debug and release.

## M6 · Transactions and governance

**Accepted 2026-12-19.** Depends on M5. Protect accepted revisions through preview diffs, strict commit/abort, policy checks, evidence invalidation and regression replay. Require rejection of invalid, stale or policy-weakening candidates, an unchanged base on abort and reproducible export/restore results. Demonstrate the complete ADC workflow in draft §10.1. [M6 evidence](STATUS.md#9-m6-evidence) records `src/tx.rs`, `verent demo adc-slice` (all 10 §10.1 steps), governance/approval/staleness gates and all 195 tests passing in both debug and release.

## M7 · Controlled experiment

**Accepted 2026-12-19 (live re-trial decision: keep dual `.vrn` + semantic kernel; M8 held pending authorization).** Depends on M6. Test whether the architecture helps using a benchmark harness, paired text and semantic workflows, measured metrics and a report. Publish reproducible raw results, discuss failures and explicitly decide whether to proceed, redesign or stop. [M7 evidence](STATUS.md#10-m7-evidence) records `src/bench.rs`, 60 offline calibration runs ([raw](../reports/m7_raw.jsonl), [report](../reports/m7_report.md)), 20 M7 live runs ([analysis](../reports/m7_live_analysis.md)), M7.1 API redesign (`D031`, 210/210 tests), and 22 M7.1 live re-trial runs ([raw](../reports/m7_live_v2_raw.jsonl), [report](../reports/m7_live_v2_report.md), [analysis](../reports/m7_live_v2_analysis.md)).

## M8 · Practical language subset

**Accepted 2026-12-19.** Depends on M7 authorization. Extend the validated trial with L1 arrays, records, Option/Result, exhaustive matching, bounded loops, invariants and expanded workloads. Require W3–W6 and W8–W9 under supported features and rejection or explicit UNKNOWN for bounds and state violations. [M8 evidence](STATUS.md#11-m8-evidence) records schema 4 L1 types/expressions/`for_range`, honest `UNKNOWN` verifier/SMT guards, W3–W6 byte-for-byte round trips, W8/W9 governance & persistence workflows and all 225 tests passing in both debug and release.

## M9 · Systems and embedded pilot

**Accepted 2026-12-20.** Depends on M8. Evaluate effects, state, ownership design, simulator adapters and one selected backend with differential tests. Require one simulated metrology or packet-processing workflow, agreement between interpreter and backend on qualification tests and explicit unverified target constraints. [M9 evidence](STATUS.md#12-m9-evidence) records `src/effects.rs` (transitive effect propagation, forbidden effects, borrow aliasing, explicit `UNKNOWN` target constraints), `src/backend_c.rs` (checked C11 matching `verent::execute` differentially across W1–W6 and arithmetic/loop faults under `cc -std=c11 -Wall -Wextra -Werror`), `src/sim.rs` (`verent demo m9-pilot` with W10 ring buffer and `4096 -> refinement`), and all 237 tests passing in both debug and release.

## M10 · Advanced AI-native tooling

**Accepted 2026-12-20.** Explore a requirement/decision graph, semantic compatibility checks, feasible proof certificates and synthesis candidate ranking. Require a governed requirement change across several functions, one independently verified optimisation and measured benefit against previous versions. [M10 evidence](STATUS.md#13-m10-evidence) records `src/req_graph.rs` (validated `RequirementGraph`, transitive impact, atomic `governed_requirement_change`, semantic `check_compatibility`), `src/cert.rs` (deterministic `ProofCertificate` issuance and independent verification), `src/synth.rs` (verified candidate ranking with C11 differential checks), `verent demo m10-pilot` (`baseline_steps=55 -> winner_steps=30`, `45.45%` reduction, `4/4` valid certs, `c11_differential_ok=Some(true)`), and all 250 tests passing in both debug and release.
