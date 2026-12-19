# Verent 0.1.0 architecture

## 1. System boundary

Verent is a single-process Rust library with a command-line interface. [The CLI](../src/main.rs) and [Cargo example](../examples/add.rs) share [one demo](../examples/add/demo.rs). Programs are structured values with explicit references. Human-readable `.vrn` files and their manifests are projections. Source import proposes ordinary kernel records. Acceptance checks the model. Execution is a separate, explicit operation on an accepted snapshot.

```text
source + optional manifest
             |
    parse and resolve names ----+
                                |
caller-owned Program -----------+
                                |
untrusted JSON → checked decode +
                                v
                      size and depth checks
                                |
                    declarations and scopes
                                |
                  signatures and typed bodies
                                |
                  call graph and dependencies
                                |
                 canonical records and hashes
                                |
                                v
                       immutable Snapshot
                         |      |       |
             name/edge queries  |    canonical JSON
                                |
                     detached Program clone
                                |
                      edit and validate again
```

## 2. Records and resolution

[src/model.rs](../src/model.rs) declares public candidate records, expressions, statements, edges and diagnostics. The [base schema](SPECIFICATION.md#2-version-1-data-grammar) and [M3 extensions](SPECIFICATION.md#111-representation-and-source) specify exact field order and variants. A module defines a namespace. Each top-level identity is distinct from its local content revision. Parameters and immutable locals have globally unique IDs owned by a function. Primitive types are intrinsic. Type definitions attach names and optional checked integer intervals to primitives.

[src/check.rs](../src/check.rs) establishes the invariants in phases. Registration checks record versions and unique definitions before any uses are resolved. Membership and direct imports establish visibility. Signatures resolve before bodies so declaration order has no effect. Type checking derives primitive types while checking each expression, taking local scope from the statement prefix. It checks call arguments against resolved signatures. Repeated references are checked at every use site even when they produce a single edge. Kahn's algorithm checks the call graph without recursively traversing call chains.

A caller can ask for dependencies of a changed function or reverse dependencies of a type. The edge always points from user to target in either query. For example, a function whose result uses a named type has a type-use edge to that type. Its caller has a call edge to the function. The caller may need review when the type changes even if the caller's own record hash remains constant. No impact analysis or proof reuse is inferred from a local hash.

## 3. Acceptance and access

[src/snapshot.rs](../src/snapshot.rs) owns validation entry points, normalization, hashing and read-only access. Use the public re-exports from `verent`.

- `Snapshot::accept(program)` consumes detached records. `Snapshot::from_json(bytes)` restores through the same semantic checks. These return a snapshot or a structured diagnostic. A deserialized `Program` alone has no validity guarantee.
- `program()` borrows checked records. Clone the records to edit them independently and call `accept` on the candidate. The original never becomes writable through this API. The caller retains any historical snapshots it needs.
- `resolve(module_name, member_name)` returns a member ID if found. `dependencies(id)` and `dependents(id)` return direct edges. The program stores actual ID references. Lookup results and indexes are projections.
- `canonical_json()` returns owned portable bytes. `hash()` identifies the whole normalized program. `revision(id)` selects a top-level record fingerprint. The [hash contract](SPECIFICATION.md#4-snapshots-revisions-and-diagnostics) defines inclusions, exclusions and domain separation.

A function rename changes its name index, local revision and program fingerprint. It leaves existing ID-based call edges intact. Replacing its body may change outgoing dependencies, which are reconstructed. A removed referenced entity rejects the candidate. No parent revision, branch or transaction is implied by this procedure.

A client can inspect a single definition by ID without rendering the rest of the program. For example, the normalized function array is sorted by logical ID.

```rust
fn find_function<'a>(snapshot: &'a verent::Snapshot, id: &str) -> Option<&'a verent::Function> {
    let functions = &snapshot.program().functions;
    let index = functions.binary_search_by_key(&id, |f| f.id.as_str()).ok()?;
    functions.get(index)
}
```

## 4. Source interchange

[The source contract](SPECIFICATION.md#10-human-readable-view-v1-m2) distinguishes two operations.

- `export_source(&snapshot)` projects one accepted graph to readable text and a versioned manifest. Source carries names, types, operations and order. The manifest carries IDs and structural ownership. No expressions or inferred results are restored from the manifest.
- `import_source(text, manifest)` parses names, reconciles declaration identities, resolves named references, supplies literal type tags and passes the candidate through `Snapshot::accept`. Supplying `None` starts a separate program. A manifest error never silently changes the import mode.

The source layer is separate from the kernel. [Parsing](../src/text/parser.rs) produces unresolved names and expression trees. [Identity allocation](../src/text/identity.rs) checks the manifest's structure, ownership, ID uniqueness and namespace constraints before matching names. Resolving owners first allows a rename of a module and one of its functions in the same edit. Declaration order plays no role in matching.

[Resolution](../src/text/resolve.rs) indexes imported modules, members and signatures before lowering bodies. A bottom-up pass collects known primitive types from literals, bindings and calls. A top-down pass uses the expected result and argument types to materialize unsuffixed integers. For example, `1 < 2` lacks an integer width even when the result must be bool. In `1 < 2u16` both operands are u16. Final validation uses the same ID-based kernel checks as constructed candidates. [Rendering](../src/text/render.rs) indexes accepted records by ID and owner, maps reads to local spellings and groups nested binary operators to preserve the exact tree.

The parser reads one token ahead. It bounds grouped syntax, checks expression height during construction and charges a lower bound on JSON size for retained nodes. This limits intermediate expansion on malformed input. The authoritative byte count remains the actual canonical encoding. No total memory quota or CPU isolation is implied.

For example, both modules below are in one input. The first declaration refers forward to an alias and a function. Resolution uses the imported module's namespace. The argument to `step` denotes the ID of `count`, and the unsuffixed literal inherits u16 from its operand. The return type of `step` names the alias. That use survives a round trip even though the operator checks primitive types.

```text
module app;
import counts;

fn next(count: counts.Count) -> counts.Count {
    return counts.step(count);
}

module counts;
type Count = u16;

fn step(value: Count) -> Count {
    return value + 1;
}
```

With a manifest, renaming `step` to `increment` requires updating the call spelling in the text as well. The function ID and call edge remain the same. Consequently the caller's **semantic record** can remain identical even though the rendered call text changes. On export the increment is spelled `1u16` so readers and parsers can recover its width without type inference.

## 5. Bounded execution

The library entry point `execute` selects a function by ID in one accepted snapshot. The `run` command resolves a qualified name to that ID. Both use the same interpreter. Execution state belongs to the invocation and cannot modify the program. The call graph is acyclic, but a legal function can call a shared subgraph repeatedly. This makes the execution budget necessary even for a language without loops.

```text
checked snapshot + function ID + typed arguments
                    |
       start shared step budget and deadline
                    |
         enter frame and check parameters
                    |
         evaluate statements and expressions
            |                        |
   selected branch only       call another frame
            |                 with the same budget
            +------------+-----------+
                         |
              check and return value
                         |
             typed result or explicit fault
```

Primitive compatibility is static. For example, an expression of representation u16 can be passed to a parameter of refined type `Adc12`. The callee checks its interval before executing the body. Every assignment to an immutable local and every return also checks its declared interval. An arithmetic result has the underlying primitive type and receives a refinement check when it crosses a declared boundary.

The interpreter charges before each function, statement and expression. In the ADC endpoint example the operations are function entry, return, division, multiplication, widening, parameter read and two literal visits. At seven steps the interpreter cannot visit the divisor. A fault interrupts evaluation and carries its function ID and consumed steps. No value is published for an interrupted evaluation.

## 6. Contracts and verification

[src/verify.rs](../src/verify.rs) derives deterministic obligations (`PREDICATE_SAFETY`, `PRECONDITION_SAT`, `SAFETY`, `POSTCONDITION`) for one function in a validated snapshot. Each `Evidence` record binds `snapshot_hash`, `entity_revision`, `formula_hash` (`verent:obligation:1\0`) and `verifier` identity. `check_evidence` marks evidence `STALE` whenever any of those bindings diverges from the current snapshot. `replay_counterexample` validates entry parameter types/refinements and `requires` before invoking the M3 evaluator (`execute`), and `verify_function` downgrades any unreplayable solver model to `UNKNOWN`.

`SolverOption::BuiltInOnly` runs `verent-exact:1`: exact finite-domain enumeration (using checked `i128` arithmetic and truncation-toward-zero division matching M3) up to `max_exact_domain` (default `65_536`), and sound integer interval propagation with antecedent narrowing on larger domains. `SolverOption::SmtLib(path)` uses [src/smt.rs](../src/smt.rs) to emit exact double-width `QF_BV` SMT-LIB 2 scripts, invoke the solver subprocess with a `timeout_ms` deadline (default `5_000`), and replay any `sat` model before reporting `DISPROVED`. `SolverOption::Auto` tries the built-in verifier first and falls back to `z3` on `PATH` when present for `UNKNOWN` obligations. [src/verify_cli.rs](../src/verify_cli.rs) exposes `verent verify`, `verent replay` and `verent check-evidence`.

## 7. Semantic agent interface

[src/query.rs](../src/query.rs), [src/edit.rs](../src/edit.rs) and [src/api.rs](../src/api.rs) layer stateless local queries, budget-bounded context packaging, typed edits, impact projection and the closed `api_version: 1` envelope on top of immutable `Snapshot` (schemas 1–3) with zero changes to program records.

- Queries (`list_symbols`, `describe_entity`, `query_dependencies`, `get_context`) read normalized snapshot slices and indexes directly without rendering whole `.vrn` files. `get_context` orders required material items (target, referenced `TypeDef` records, callee contract summaries) before optional caller summaries, measures compact JSON byte usage, records every exclusion (`summarized_contract_only`, `budget_exceeded`), flags `truncated`/`blocked`, and emits deterministic `offset:<N>` `continuation` tokens.
- Edits (`apply_edits`) clone a detached `Program`, verify `expected_entity_revision` against the base snapshot (`stale_revision`), reject same-entity duplicate edits in a batch (`duplicate_edit`), recompute record and root schemas (`1`/`2`/`3`), and validate through `Snapshot::accept`. `analyze_impact` computes entity changes, transitive reverse-dependency impact (including unchanged callers whose callee changed), and sorted `invalidated_obligations`.
- `handle_api_json` enforces the closed `api_version: 1` envelope, allows read-only ops (`schema`, `list_symbols`, `describe`, `dependencies`, `get_context`) to omit `snapshot` and resolve `entity` by logical ID or `MODULE.MEMBER`, requires exact matching `snapshot` hashes for `impact` and `apply` (rejecting mismatched explicit hashes with `stale_snapshot`), and supports `format: "compact"` on `describe`/`get_context` using single-entity `.vrn` rendering. `EditOp::ReplaceBodyVrn` and `EditOp::ReplaceContractsVrn` parse `.vrn` bodies and contracts against the target function's existing logical IDs. The CLI exposes `verent schema`, `verent api` (file or `-` stdin) and `verent apply`.

## 8. Transactions and governance

[src/tx.rs](../src/tx.rs) adds an in-memory `Repository`, draft `Transaction`, governance `Policy`, separate owner `Approval`, `SemanticDiff` and `ValidationRecord` (`verent:validation:1\0`) without altering program schemas (1–3).

- `Repository` retains accepted snapshots by hash, ordered `history`, per-snapshot `Evidence`, `RegressionTest` cases and recorded `Counterexample` values. `begin` creates an isolated `Transaction` pinned to `current_hash`. `apply` / `apply_batch` append typed `EditOp`s and clear any stale `last_validation`.
- `preview` returns a `SemanticDiff` (wrapping `analyze_impact` plus `requires_approval`, `protected_changes` and `policy_weakened`). `validate` / `validate_with_policy` rebuild the candidate, freshly verify every changed and transitively impacted function, check prior base evidence via `check_evidence`, run regression tests, replay recorded counterexamples, enforce strict policy and separate non-self owner approval, and bind the resulting `ValidationRecord` to exact base/candidate/policy hashes.
- `commit` rechecks open status, base head, validation ID, recomputed candidate hash, policy match (or approved weakening) and empty blockers before updating the repository. `abort` marks the transaction aborted and leaves repository state unchanged. [examples/adc_slice/demo.rs](../examples/adc_slice/demo.rs) (`verent demo adc-slice`) runs the complete 10-step §10.1 vertical slice end to end.

## 9. Controlled experiment harness

[src/bench.rs](../src/bench.rs) runs reproducible paired comparisons (`Arm::Text` vs `Arm::Semantic`) across the 10 frozen variants in [benchmarks/m7_variants.json](../benchmarks/m7_variants.json) against separated hidden oracles in [benchmarks/oracles/m7_oracles.json](../benchmarks/oracles/m7_oracles.json). It invokes the real Verent engine (`export_source`, `import_source`, `handle_api_json`, `apply_edits`, `analyze_impact`, `verify_function`, `execute`, `check_evidence`, `replay_counterexample`) and records `AttemptRecord` JSONL logs (`reports/m7_raw.jsonl`), R-7 order statistics over **all** attempts including failures, and Markdown reports (`reports/m7_report.md`). External live-LLM JSONL logs plug into the same scoring path via `verent bench summarize`.

## 10. L1 composite types and bounded loops

Additive schema 4 (D033, [SPECIFICATION §16](SPECIFICATION.md#16-practical-language-subset-l1-m8)) extends `TypeDef` with optional `l1: Option<L1Type>` (`record`, `array` up to `MAX_ARRAY_LEN = 256`, unified `enum` for `Option`/`Result`/state enums), `Expr` with `ArrayLit`/`Index`/`RecordLit`/`Field`/`Variant`/exhaustive `Match`, and `Stmt` with pure bounded `ForRange` (`MAX_LOOP_ITERS = 1_024`, optional `invariant` checked on entry and each step). Schemas 1–3 bytes and hashes remain unchanged. `Value` drops `Copy` (retains `Clone`) and adds `Array`, `Record` and `Variant`. The evaluator reports explicit `out_of_bounds`, `invariant` and `loop_limit` faults. `verify_function` returns honest `Status::Unknown` and `emit_smt2` returns `unsupported` for schema-4 L1 functions (and callers transitively calling them) until formal L1 proof rules exist.

## 11. Effects, C11 backend, and simulator

Three orthogonal M9 modules (D034, [SPECIFICATION §17](SPECIFICATION.md#17-systems-and-embedded-pilot-m9)) layer on top of immutable schemas 1–4 without altering program records, canonical bytes or hashes:

- [src/effects.rs](../src/effects.rs) validates sidecar `FunctionEffects` declarations (`EffectKind`, `OwnershipMode::{Owned, BorrowShared, BorrowMut}`, `forbids`) over the acyclic call graph. `check_effects` propagates transitive effects bottom-up, rejects `undeclared_effect`, direct or transitive `forbidden_effect`, and call-site `borrow_alias`, and always returns `default_unverified_target_constraints()` (`wcet`, `stack_budget`, `mmio_memory_ordering`, `dma_aliasing`, `interrupt_latency`) marked `UNKNOWN`.
- [src/backend_c.rs](../src/backend_c.rs) (`emit_c`, `emit_c_harness`) emits portable C11 (`-std=c11 -Wall -Wextra -Werror`) covering schemas 1–4 scalar and L1 constructs, using `__extension__ __int128` / `unsigned __int128` for overflow-safe checked math and matching `verent::execute` fault codes (`overflow`, `division_by_zero`, `conversion`, `refinement`, `out_of_bounds`, `invariant`, `loop_limit`). Every emitted file carries a header comment listing unverified target constraints.
- [src/backend_llvm.rs](../src/backend_llvm.rs) (`emit_llvm`, `emit_llvm_harness`, D036, [SPECIFICATION §19](SPECIFICATION.md#19-optional-textual-llvm-ir-backend)) provides an optional zero-dependency textual LLVM IR backend using opaque pointers (`ptr`), native `@llvm.{s,u}{add,sub,mul}.with.overflow.*` intrinsics (no `__int128` workaround), C-linkable `@verent_fn_<id>(ptr noalias %fault_slot, ...)` exports, and identical fault codes and harness JSON format (`{"value":...}` / `{"code":"...","function":"..."}`) to `src/backend_c.rs`.
- [src/sim.rs](../src/sim.rs) provides a deterministic host simulator (`RingBuffer<T>` with `OverflowPolicy::{DropOldest, RejectWhenFull}`, `run_metrology_pilot`) gated by `check_effects`, feeding 12-bit samples and an out-of-range `4096` fault through `metrology.adc_to_mv` into a fixed-capacity W10 ring buffer and output queue. [src/main.rs](../src/main.rs) exposes `verent emit-c`, `verent emit-llvm` and `verent demo m9-pilot`.

## 12. Requirement graph, certificates, and synthesis

Three orthogonal M10 modules (D035, [SPECIFICATION §18](SPECIFICATION.md#18-advanced-ai-native-tooling-m10)) layer on top of immutable schemas 1–4 without altering program records, canonical bytes or hashes:

- [src/req_graph.rs](../src/req_graph.rs) maintains a sidecar `RequirementGraph` (schema 1) linking requirements and governing decisions to snapshot entity IDs (`validate_req_graph`, `impact_of_requirement`, canonical `hash()`). `governed_requirement_change` requires separate owner approval on both the `Decision` and strict `Transaction`, committing or rolling back both `Repository` and `RequirementGraph` atomically. `check_compatibility` classifies removed entities, renames (`id_preserved`), type representation/L1/bounds changes, signature changes, and contract strengthening/weakening vs non-trivial (`Unknown`) modifications.
- [src/cert.rs](../src/cert.rs) (`emit_certificates`, `verify_certificate`) issues deterministic schema-1 `ProofCertificate` records carrying domain-separated `witness_digest` (`verent:witness:1\0`) and `certificate_id` (`verent:cert:1\0`), independently re-verifying into `VALID`, `STALE`, `TAMPERED`, `UNVERIFIED`, or `FAILED`. `UNKNOWN` (including schema-4 L1) and `DISPROVED` obligations are never marked `ExhaustiveFiniteDomain` or `VERIFIED`.
- [src/synth.rs](../src/synth.rs) (`rank_candidates`) evaluates `CandidateSpec` edits against compatibility, verification, certificate validity, exact `execute` equivalence over `bench_inputs`, and optional C11 harness differential checks (`cc -std=c11 -Wall -Wextra -Werror -O1`), ranking accepted candidates deterministically by lowest `total_steps`, lowest `max_steps`, then `id`. [src/main.rs](../src/main.rs) exposes `verent compat`, `verent certify`, `verent verify-cert` and `verent demo m10-pilot`.

## 13. Trust and future extension

The validation boundary trusts Rust, the locked serialization and digest libraries, local validation logic and available host resources. Wire input is untrusted. Computed indexes and fingerprints never come from a document. The library gives no tamper authentication, persistent ID registry, concurrency control, remote isolation or storage durability. All author-supplied IDs require checking in each candidate. Programs can only select the interpreter’s scalar operations. They cannot issue host commands or access files, devices or network resources. The CLI reads the requested files before evaluation.

The manifest binds a view to caller-provided identity data across sessions. Structural checks can reject conflicting entries, but cannot authenticate an externally supplied mapping. Each import fully rechecks the graph. New source files and manifests are written separately, without an atomic two-file commit. Schema 3 adds scalar `requires`/`ensures` contracts without changing schema 1 or 2 fingerprints. External SMT solvers are untrusted witnesses for `sat` (counterexamples must replay) and trusted backends for `unsat` (recorded in `Evidence.verifier`). General predicates, effects, ownership rules, transactions and proof reuse remain future work. Unknown fields fail closed.
