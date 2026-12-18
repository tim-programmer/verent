# AI-native programming system
## Trial design specification and implementation roadmap — v0.1

**Status:** Draft for discussion and experimental implementation  
**Audience:** Language designers, compiler engineers and coding-agent developers  
**Scope:** Machine-first programming with a human-readable source representation

This document is a starting specification, not a claim that the proposed capabilities have been implemented or empirically validated. The trial is intended to falsify as well as support the design hypotheses. MUST, SHOULD and MAY indicate proposed normative requirements, recommendations and optional extensions respectively.

## 1. Design intent

Design a software engineering system for which an AI is the primary program author. The human-readable language is a faithful presentation and interchange format, not the central organising mechanism. Humans must retain the ability to inspect, review, export and, if desired, edit a program without relying on an AI.

The core question is not how to make it easier to generate code. It is how to make it easier to generate, inspect, modify and independently validate **correct** software.

### 1.1 Objectives

- **O1 — Local reasoning:** deliver the smallest sufficient semantic context for a task.
- **O2 — Precise intent:** record formal requirements, assumptions and non-formal design rationale.
- **O3 — Predictability:** define deterministic semantics without undefined behaviour in the safe core.
- **O4 — Structured mutation:** support identity-aware operations rather than arbitrary text replacement.
- **O5 — Independent checking:** make the compiler, verifier and test harness—not the authoring AI—the authorities for their respective checks.
- **O6 — Safe evolution:** identify invalidated evidence and behavioural changes before accepting a revision.
- **O7 — Human review:** provide canonical readable source, diagnostics, semantic diffs and reproducible exports.
- **O8 — Systems readiness:** retain a path to fixed-size types, explicit resources, target-specific behaviour and embedded deployment.

### 1.2 Hypotheses to test

| ID | Hypothesis | Measure |
|---|---|---|
| H1 | Semantic queries reduce irrelevant context | Input tokens and unrelated definitions retrieved |
| H2 | Structured edits reduce accidental multi-file changes | Incorrect edit operations and unrelated changed entities |
| H3 | Contracts and counterexamples increase correctness | Independent task acceptance; hidden-test failures |
| H4 | Transactional validation reduces accepted regressions | Revisions accepted with hidden regressions |
| H5 | Persistent evidence improves repeated repairs | Recurrence of previously recorded counterexamples |
| H6 | Human review remains practical | Text export round trips, review time and reviewer-rated clarity |

These benefits are hypotheses. Strong types cannot establish that the requirements themselves are right, and formal verification cannot justify assumptions about unmodelled hardware, environments or external code.

### 1.3 Non-goals for the trial

No native optimising compiler, production RTOS support, arbitrary C interoperability, garbage collector, self-modifying code, unrestricted metaprogramming, distributed repository, full natural-language requirement verification, or complete general-purpose theorem prover. Do not attempt Rust-level lifetime checking before the semantic workflow is proven valuable. Human-readable syntax is required; brevity and familiarity beyond readability are secondary.

## 2. Architecture

```mermaid
flowchart TD
    H[Human-readable source and review] <-->|Parse / render| I[Text interchange]
    A[AI agent] <-->|Query / typed edit operations| API[Semantic API]
    I <--> T[Transaction manager]
    API <--> T
    T <--> S[(Versioned semantic store)]
    T --> C[Type and effect checker]
    T --> V[Contract verifier]
    T --> R[Interpreter and test runner]
    V --> E[Evidence and counterexamples]
    R --> E
    C --> E
    E --> T
    T --> D[Semantic diff and validation report]
    T --> B[Accepted revision]
    B --> X[Future native / embedded backend]
```

The store holds authoritative structured definitions. Source export, diagnostics and code review are projections of a revision. An import is parsed into a proposed model and undergoes the same validation as API edits. The AI consumes an explicit query and transaction interface; it never requires direct write access to accepted storage.

Suggested host tooling: a single-process Rust implementation, SQLite for a durable local store, a thin JSON CLI, and an external SMT solver adapter such as Z3. These are replaceable implementation choices, not language requirements. The trial can start with an in-memory store plus deterministic snapshot files. An interpreter is the reference execution engine; an eventual C or LLVM backend is compared against it.

### 2.1 Modules

| Component | Responsibility |
|---|---|
| core-model | Entity schemas, type IDs, expression and statement trees, stable IDs |
| resolver | Namespaces, scope, symbols, dependency graph |
| text | Lexer, parser, formatter, source-to-entity mapping |
| checker | Typing, ranges, exhaustiveness, effects, semantic validation |
| evaluator | Deterministic interpreter with execution budget |
| verifier | Generate verification conditions, obtain evidence or counterexamples |
| repository | Snapshots, transactions, content hashes, proof-cache metadata |
| query | Symbol search, contracts, dependencies, scoped context extraction |
| diagnostics | Structured errors, repair hints, semantic diffs |
| test | Examples, properties, replayable counterexamples, hidden test harness |
| cli | Headless automation and human-readable review |
| benchmark | Fixed tasks, baseline adapters, measurements and run manifests |

## 3. The semantic program model

### 3.1 Entity kinds

| Kind | Required information |
|---|---|
| Module | ID, name, imports, exported members |
| Type | ID, representation, constraints, constructors |
| Function | ID, signature, body, effects, contract, visibility |
| Requirement | ID, owner, statement, formal predicate when available, trace links |
| Decision | ID, rationale, scope, status, supersedes link |
| Test | ID, target, inputs or generator, oracle, seed if relevant |
| Evidence | ID, obligation, outcome, assumptions, revision fingerprint, tool versions |
| Counterexample | ID, obligation, concrete input/state, expected and observed behaviour |

Each entity MUST carry a stable logical ID and a schema version. A revision hash identifies immutable content, not identity. A rename preserves the logical ID but can alter the public interface and revision hash. Replacing an implementation preserves its identity. Creating a semantically different abstraction normally creates a new identity. Duplicate names within a scope are rejected.

An entity may contain symbolic references by logical ID. The repository resolves them against a pinned snapshot. A caller need not change when a callee's body changes, but any affected conclusions must be invalidated and rechecked.

Example (abridged; type objects and expression node schemas are versioned):

```json
{
  "schema": 1,
  "kind": "function",
  "id": "fn_01",
  "module": "mod_metrology",
  "name": "adc_to_mv",
  "params": [{"id": "arg_01", "name": "sample", "type": "type_adc12"}],
  "result": "type_u32",
  "effects": [],
  "requires": [],
  "ensures": [
    {"op": "le", "lhs": {"ref": "result"}, "rhs": {"u32": 3300}}
  ],
  "body": {
    "return": {
      "op": "div",
      "lhs": {
        "op": "mul",
        "lhs": {"op": "widen_u32", "arg": {"ref": "arg_01"}},
        "rhs": {"u32": 3300}
      },
      "rhs": {"u32": 4095}
    }
  }
}
```

Names are for display, source resolution and public interfaces; internal references use IDs. Canonical serialisation MUST be deterministic. Use a specified ordering and encoding rather than relying on database row order. Hash content and relevant tool versions; exclude volatile timestamps and formatting trivia from semantic fingerprints. Do not equate matching fingerprints with proof of general behavioural equivalence.

### 3.2 Relationships and dependency classes

Track calls, type references, reads/writes, contract references, requirement trace links, evidence assumptions and test coverage separately. Maintain both forward and reverse edges.

The verifier may reuse a caller proof when a changed callee still satisfies the exact contract relied on, but only if the dependency fingerprint records that contract and all relevant semantic assumptions. An interface or effect change invalidates affected callers; implementation-dependent tests are rerun. Initially be conservative and recheck the full transitive closure. Optimise invalidation after correctness is demonstrated.

### 3.3 Snapshot and interchange rules

- Accepted revisions are immutable and addressable by snapshot ID. Drafts are separate.
- Source export includes a machine-readable identity manifest. Import of an existing export MUST reconcile IDs from that manifest and reject duplicate or ambiguous matches; newly authored standalone source receives new IDs.
- Identity must survive rename and reordering; formatting-only changes must not alter semantic fingerprints.
- Export source, manifest, schema version and relevant requirements. A clean restore must preserve semantics and identities.
- Importing untrusted source or a structured graph never imports trustworthy verification status automatically; evidence must be independently validated or regenerated.

## 4. Trial language: core semantics (L0)

All syntax is provisional. It is designed to be boring and readable. The typed model is authoritative for operators, types and evaluation order.

### 4.1 Supported subset

| Feature | L0 decision |
|---|---|
| Integers | u8/u16/u32/u64, i8/i16/i32/i64; Bool; Unit |
| Value types | Fixed records and fixed-size arrays, then tagged unions and Option/Result |
| Refinements | Value bounds and predicates over supported scalar operations |
| Bindings | Immutable let; explicitly typed public interfaces; local inference optional |
| Functions | Named, monomorphic, first-order, non-recursive; no overloading |
| Control | if/else, exhaustive match, return, local immutable bindings |
| Loops | No unbounded loops or recursion in L0; bounded loops and invariants in L1 |
| Memory | Value semantics; no exposed pointer or heap operations |
| Concurrency | None in L0 |
| Effects | Pure computation in L0; later explicit state, I/O and resource capabilities |
| Errors | Option/Result for expected failure; interpreter reports explicit faults |
| Numeric rules | Fixed width, explicit widening/narrowing, defined arithmetic |
| Verification | Preconditions, postconditions, assertions and range checks |

Array indexing, narrowing, division and ordinary integer arithmetic generate safety obligations. Signed division truncates toward zero; division by zero and signed minimum divided by -1 are invalid. Ordinary arithmetic MUST NOT silently wrap. A separate wrapping or saturating operator/library primitive can define alternate behaviour explicitly in a later increment. Boolean evaluation short-circuits left to right. Arguments evaluate left to right. There are no implicit numeric promotions.

A function with unmet obligations stays in a draft in strict mode. The interpreter checks faults deterministically in exploratory mode. A well-typed program need not be verified; the status must say which properties were checked. For L0, strict verification means every required safety and declared contract obligation in the selected scope was established under stated assumptions.

### 4.2 Source example: verified ADC conversion

```text
module metrology;

type Adc12 = u16 where value <= 4095;

public fn adc_to_mv(sample: Adc12) -> u32
    effects []
    ensures result <= 3300
    ensures sample == 0 implies result == 0
    ensures sample == 4095 implies result == 3300
{
    return (widen<u32>(sample) * 3300) / 4095;
}

property adc_monotonic(a: Adc12, b: Adc12)
    requires a <= b
{
    ensures adc_to_mv(a) <= adc_to_mv(b);
}

test adc_endpoints {
    expect adc_to_mv(0) == 0;
    expect adc_to_mv(4095) == 3300;
}
```

Integer literals in this example are contextually typed only if representable; this is not implicit promotion of typed values. A value entering a refined type must be statically established or validated with a checked constructor, which returns an explicit result. The property is universally quantified over its parameters and is not established merely by the two example tests. L0 proof support may return UNKNOWN for nonlinear expressions or solver limitations.

In future, structured intent may attach the assumed ADC transfer function, units and rounding policy to the function. The arithmetic model here assumes an ideal linear conversion and integer truncation; it does not guarantee calibration accuracy.

### 4.3 Minimal surface grammar (illustrative EBNF)

```text
module_def  := "module" identifier ";" declaration*
declaration := type_def | function | property | test
type_def    := "type" identifier "=" type_expr ["where" expr] ";"
function    := ["public"] "fn" identifier "(" params ")" "->" type_expr
               "effects" "[" effect_list "]" contract* block
contract    := "requires" expr | "ensures" expr
block       := "{" statement* "}"
statement   := "let" identifier [":" type_expr] "=" expr ";"
             | "return" expr ";" | "assert" expr ";"
             | "if" expr block ["else" block]
```

Expressions use an explicitly specified precedence table; parentheses override precedence. The canonical renderer inserts parentheses where needed. The trial starts with scalar expressions and if/else; record, array, match, property and test grammar is completed at the relevant milestone. The fragment is deliberately not a complete parser specification.

## 5. Verification, evidence and trust

### 5.1 Verification conditions

Generate obligations for well-defined execution, preservation of refinements, preconditions at call sites and postconditions at returns. In later versions, generate invariant initiation/preservation and termination obligations for supported loops.

For fixed-width values, use exact bit-vector semantics or integer translations with proven range constraints. Do not let a mathematical-integer proof accidentally justify overflowing machine arithmetic. A solver counterexample must be replayed with the interpreter when it represents an executable input.

A contract can be inconsistent. Detect unsatisfiable preconditions and flag vacuous proofs/unused behaviours. Postcondition strength is a requirement judgement, not a solver judgement. Tests and review remain necessary.

### 5.2 Evidence model

| Status | Meaning |
|---|---|
| VERIFIED | Named obligation established by the selected sound checker under recorded assumptions |
| DISPROVED | Counterexample or failing evidence established |
| UNKNOWN | Unsupported feature, timeout or inconclusive solver result |
| NOT_RUN | No evidence has been produced |
| STALE | Relevant semantic data or tool assumptions changed |
| ASSUMED | Trusted boundary; not formally established by this system |

Record the obligation kind, formula hash, entity/revision, dependency assumptions, solver/checker identity and version, and result. A proof cache hit requires identical relevant fingerprints. Default to conservative invalidation. Solver-based verification is conditional on the encoding and solver correctness; independently checkable certificates are a later enhancement, not a trial guarantee.

Tests have separate statuses and do not turn UNKNOWN verification outcomes into VERIFIED. A passing transaction is only scoped to its explicit acceptance policy. No global correctness badge is permitted without stating coverage and assumptions.

### 5.3 Trust boundary and governance

AI authors may propose implementation, contract, test or requirement edits, but the trial's protected acceptance requirements and hidden oracle are not editable by the agent. Changes to public contracts, safety policy, approved assumptions or trusted boundaries require a separate explicit approval operation. Weakening a contract, adding an assumption, disabling a test or changing a verification budget cannot silently bypass the acceptance gate.

Untrusted programs run with bounded steps, memory and wall time. No network, filesystem, raw hardware or arbitrary host execution is exposed by the L0 interpreter. The verifier is invoked with bounded resources. Do not execute strings embedded in program metadata as host commands.

## 6. Agent-facing protocol

Use JSON request/response envelopes over the CLI initially, then expose the same commands via an optional service. The API is versioned. Responses carry snapshot IDs and stable entity IDs; no internal database format is part of the API.

| Operation | Function |
|---|---|
| list_symbols(scope, filters) | Discover available definitions |
| describe(id, snapshot) | Type, contract, body, effects, requirement links |
| get_context(id, goal, budget) | Relevant context with explicit omissions and continuation tokens |
| dependencies(id, direction, classes) | Forward or reverse references |
| impact(operations, base) | Project edit consequences without committing |
| begin(base_snapshot, policy) | Open a draft transaction |
| apply(transaction, operations) | Structured create, rename, replace body, amend signature |
| validate(transaction) | Check candidate, run required proofs and tests, produce diff |
| abort(transaction) | Discard draft |
| commit(transaction, validation_id) | Publish only if exact validated draft and base are still current |
| export(snapshot, format) | Render source, manifest, evidence summary and semantic diff |
| replay(counterexample_id) | Rerun recorded failing input against selected revision |

Example candidate edit:

```json
{
  "api_version": 1,
  "base_snapshot": "rev_42",
  "operations": [
    {
      "op": "replace_body",
      "entity": "fn_01",
      "expected_entity_revision": "sha256:example",
      "body": {"return": {"u32": 0}}
    }
  ],
  "policy": "strict"
}
```

This intentionally incorrect edit is well-typed but will violate the endpoint contract. A good response identifies the offending entity, the obligation, actual and expected values, an executable example and candidate revision. Repair suggestions are hints, not instructions to weaken requirements. The actual body schema must be formally versioned before implementation.

### 6.1 Context extraction contract

Context retrieval MUST indicate what was excluded, including whether dependencies were summarised through contracts rather than implementation bodies. Budget truncation MUST NOT silently omit material assumptions, type definitions or outstanding obligations. If a required context exceeds budget, return a blocker or continuation rather than a misleadingly complete package.

### 6.2 Transaction protocol

1. Begin on an immutable base snapshot.
2. Apply operations to an isolated candidate using expected entity revisions.
3. Resolve names, types and references; calculate a semantic diff.
4. Check contracts, effects, safety and acceptance policy. Run required tests.
5. Produce a validation record bound to exact candidate, tools and policy.
6. Atomically commit only if base and candidate still match validation; otherwise reject stale commit.
7. Retain accepted parent revision and reproducible evidence; abort leaves it unchanged.

If merging is needed in the trial, require rebase and revalidation. Automatic conflict resolution is deferred.

## 7. Human-readable views

The canonical renderer MUST show contracts, effects, type refinements and unsafe/trusted boundaries; these cannot be hidden by default. A human should see familiar identifiers, control structures and expressions without needing to inspect JSON. Keep internal IDs in the manifest or an optional annotation view rather than visual clutter.

A review should show the normal source diff and a semantic diff: changed IDs, signature/contract changes, effect changes, impacted callers, invalidated evidence, test results and any unverified properties. Source is a portable export and recovery path. Provide textual import and export even when the internal repository is the authoritative representation.

## 8. Architecture beyond L0

| Increment | Feature | Design principle |
|---|---|---|
| L1 | Bounded arrays, loops, invariants, tagged unions, checked results | Structured control and provable bounds |
| L2 | Mutable state and parameterised read/write effects | No hidden global mutation |
| L3 | Resource ownership, borrowing, lifetimes, region allocation | Explicit authority and safe memory |
| L4 | Embedded target model, register/interrupt/DMA capabilities | Hardware access is explicit and auditable |
| L5 | Native backend, C ABI subset, target validation | Define representation and trusted interop |
| L6 | Concurrency, state-machine protocols, scheduling constraints | Specify shared resources and synchronization |
| L7 | Specification-guided synthesis and alternative optimisation | Verify independent candidates and compare resources |

Example future embedded contract:

```text
@interrupt
fn uart_rx(port: borrow mut UartRx) -> Unit
    effects [ReadRegister(port), WriteQueue(rx_queue)]
    forbids [Allocate, Block, Sleep]
{
    ...
}
```

Effect inference must eventually propagate transitive effects; the capability model must distinguish operation authority, memory aliases and execution context. WCET and stack budgets require target, toolchain and analysis assumptions; unsupported constraints remain UNKNOWN or estimated, never formally VERIFIED by declaration alone. DMA and interrupts create aliasing and hardware concurrency challenges that ordinary ownership alone does not solve.

## 9. Experimental workload

Build small, realistic, deterministic tasks. Seed inputs and save expected behaviour independently of the AI producing implementations.

| ID | Workload | Main capability |
|---|---|---|
| W1 | ADC scaling and fixed-width arithmetic | Refinements, conversion, overflow |
| W2 | Sequence counter with saturation and explicit wrap policy | Bounds, arithmetic semantics |
| W3 | Packet header validation | Tagged results, exhaustive cases |
| W4 | Fixed-length sample-window processing | Array bounds, loop invariants (L1) |
| W5 | Energy accumulator with overflow policy | Changed requirements, regressions |
| W6 | Firmware update state machine, simulated | State transitions, rejection of invalid sequence |
| W7 | Rename/refactor shared utility across callers | Stable identity and semantic editing |
| W8 | Change a public precondition and repair callers | Impact analysis and contract governance |
| W9 | Repair a deliberately faulty function twice across sessions | Counterexample persistence |
| W10 | Deterministic ring buffer, simulated | State, bounds and future ownership |

Tasks W1–W2 and simple W7 cover L0. W3–W6, W8–W9 require the staged features appropriate to the workload; W10 is a post-L0/L1 extension. No live meter firmware or hardware programming is part of this trial.

### 9.1 Controlled comparison

Use the same model version, task brief, independent oracle, tool permissions, time/token budgets and starting program in the comparison. Repeat paired tasks with independent sessions. Record model, parameters, tool calls, revisions and seeds where available. Avoid exposing hidden tests to the agent. Treat runs as exploratory until sample sizes justify statistical conclusions.

Run these conditions where supported:

- A: human-readable source + conventional text search/edit + interpreter/checker/test CLI.
- B: identical language and validators + structured semantic queries and mutations.
- C: B + contracts/counterexamples/context extraction and transaction-specific automation, isolating additions through ablations where possible.
- D (optional external comparison): comparable Rust or C++ implementations and available validation tools. Report differences in ecosystems; do not attribute every difference to language design.

All comparison arms must meet a common hidden acceptance oracle. Conditions A and B should have access to the same declared contracts/checking capabilities; differing agent tooling is the independent variable. C's incremental features should be tested individually if resources permit.

### 9.2 Trial scorecard

| Metric | Definition | Provisional target |
|---|---|---|
| Hidden acceptance | Fully correct submissions / attempts | B no worse than A; aim +10 percentage points |
| Context efficiency | Median input tokens per accepted task | B at least 25% lower than A |
| Unrelated edits | Changed entities outside authorised task scope | B lower than A |
| Regression escape | Accepted revisions failing hidden regression oracle | Zero in curated qualification cases |
| Resource use | End-to-end time, tokens and validator time | Record; no fixed early target |
| Round-trip integrity | Export/import semantic and identity match | 100% in fixture suite |
| Stale evidence rejection | Known stale proof records not accepted | 100% in adversarial fixtures |
| Counterexample replay | Replayable executable counterexamples reproduced | 100% for supported fixtures |
| Human review | Time and clarity against source-only review | No material loss; collect feedback |

Targets are proposed engineering goals, not forecasts. Start with at least 10 representative task variants and 3 independent paired repetitions per variant where feasible; report raw denominators, medians, spread and incomplete runs. Token efficiency among accepted tasks can hide failures, so report the all-attempt token distribution as well. Separate timeouts, tool errors and logical failures. Do not infer general superiority from a small corpus.

## 10. Milestone plan

Milestones are gated by observable deliverables, not calendar dates. M0–M6 constitute the minimum useful software trial; M7 measures its value. Later milestones are conditional on the evidence.

| Milestone | Deliverables | Exit criteria |
|---|---|---|
| **M0 — Specification freeze** | Versioned L0 semantics, fixture grammar, entity schemas, API envelope, initial benchmark task/oracle | At least 12 agreed valid/invalid sample programs; numeric rules and policies unambiguous |
| **M1 — Semantic kernel** | Core entities, logical IDs, references, typed scalar expressions, immutable snapshots, deterministic hashing | Scope/type errors rejected; rename preserves ID; reproducible serialisation; no dangling references |
| **M2 — Human-readable view** | Minimal parser, canonical renderer, manifest and source import/export, CLI inspection | 100% semantic + identity round trips for fixtures; formatting does not change semantic hash; malformed imports diagnosed |
| **M3 — Execution and safety** | Reference interpreter, checked integer arithmetic, conditionals, pure calls, refinements, explicit error model | W1–W2 execute; boundary and invalid arithmetic fixtures pass; faults never silently wrap; execution budget works |
| **M4 — Contracts and verifier** | Safety obligations, requires/ensures, solver adapter, structured statuses, counterexample replay | Correct ADC proof or explicit UNKNOWN; wrong constant implementation rejected with concrete endpoint counterexample; vacuity and stale evidence tests pass |
| **M5 — Semantic agent interface** | Queries, context packages, dependency/impact reports, typed edit operations | An agent can discover, update and rename a function without reading/replacing an entire source file; budget omissions reported; W7 passes |
| **M6 — Transactions and governance** | Preview diffs, strict commit/abort, policy checks, evidence invalidation, regression replay | Invalid, stale or policy-weakening candidates cannot commit; abort preserves accepted revision; export/restore reproduces results |
| **M7 — Controlled experiment** | Benchmark harness, text/semantic workflows, paired runs, report with metrics | Publish reproducible raw results and discuss failure modes; make explicit proceed/redesign/stop decision |
| **M8 — Practical language subset** | L1 arrays, records, Option/Result, exhaustive matching, bounded loops/invariants, expanded workloads | W3–W6 and W8–W9 run under supported features; bounds/state violations rejected or explicitly UNKNOWN |
| **M9 — Systems and embedded pilot** | Effects, state, ownership design, simulator hardware adapters, selected backend, differential tests | One simulated metrology or packet-processing workflow; interpreter/backend agreement on qualification tests; explicit unverified target constraints |
| **M10 — Advanced AI-native tooling** | Requirement/decision graph, semantic compatibility checks, proof certificates where feasible, synthesis candidate ranking | Demonstrate one governed requirement change across several functions and one independently verified optimisation; measure benefit against previous version |

Dependency order: M0 → M1 → M2/M3 → M4 → M5 → M6 → M7. M2 and M3 can proceed independently against M1. No need to build M8–M10 unless the M7 results justify the complexity.

### 10.1 First vertical slice (M0–M6 demonstration)

1. Import an ADC conversion function and its endpoint requirements.
2. Query its public contract and available types by ID.
3. Ask the AI to optimise or repair the implementation.
4. Intentionally replace the body with a constant zero.
5. Verify that type analysis succeeds but contract verification fails with sample 4095, expected 3300.
6. Replay that counterexample and inspect the semantic diff.
7. Replace the implementation with a correct one.
8. Validate against the contract, tests and policy; commit the exact candidate.
9. Rename the function and show that its ID and appropriate dependency relationships persist.
10. Export and restore readable source with its identity manifest, then reproduce evidence.

This proves the architecture works end to end without requiring a production language.

### 10.2 Suggested repository layout

```text
/spec
  semantics.md
  schema/
  protocol.md
/core
/text
/checker
/evaluator
/verifier
/repository
/query
/diagnostics
/cli
/examples
/fixtures
  valid/
  invalid/
  counterexamples/
/benchmarks
  tasks/
  oracles/           # inaccessible to the evaluated agent
  harness/
/reports
```

Suggested initial shell interface (proposed, not existing commands):

```sh
anl init
anl import examples/adc.anl
anl query --symbol metrology.adc_to_mv --json
anl check --strict
anl transaction begin
anl transaction apply edit.json
anl transaction validate --json
anl transaction commit
anl export --format text
anl bench --condition semantic --manifest trial.json
```

## 11. Risk register and open design decisions

| Risk | Mitigation |
|---|---|
| Semantic database becomes another opaque proprietary format | Open versioned schema, deterministic portable snapshots, text export, identity manifest |
| Existing models prefer text | Permit source-level operations through same transaction pipeline; compare text and semantic conditions |
| Formal verification is too slow or difficult | Small bounded fragment, configurable budgets, explicit UNKNOWN, conservative fallback |
| AI games weak contracts or tests | Independent hidden oracles, protected requirements and approval gates |
| Incorrect proof encoding | Golden cases, differential interpreter/solver checks, explicit trust base |
| Semantic diff gives false confidence | Label structural/contract changes separately from proven equivalence |
| Too much context from graph expansion | Contract summaries, exact dependency classes, budget and omission reporting |
| Scope grows into full language too early | Gate ownership, generics, concurrency and native code behind trial evidence |
| Human-readable view loses meaning | Canonical rendering, round-trip tests, review of effects and assumptions |
| Embedded claims exceed target evidence | Simulator first, explicit target assumptions and differential testing |

Decisions to settle at M0:

- Choose provisional language name and syntax conventions.
- Freeze integer literal typing, expression precedence and safe arithmetic details.
- Choose canonical snapshot/hash encoding and logical ID generation.
- Define the exact L0 admitted contract expression fragment and solver timeout policy.
- Decide on host language (Rust suggested; C++20 is also viable) and test runner.
- Define what qualifies as an approved requirement or public contract change.
- Agree benchmark budgets, baseline workflow and pilot tasks before measuring.
- Decide whether the first store is in-memory + snapshots or SQLite immediately.

## 12. Criteria for continuing beyond the trial

Proceed if the end-to-end vertical slice is robust, stale or invalid evidence is not accepted in the qualification suite, human-readable round trips work, and the controlled experiment shows a meaningful improvement in correctness, context efficiency or safe editing without unacceptable runtime or review cost.

Redesign if structured mutation is cumbersome for current models, semantic extraction loses required assumptions, or the verifier/invalidation system consumes more effort than it saves. Retain useful components (contracts, structured diagnostics, query API) even if a database-first source model proves unnecessary.

A negative trial is valuable. The aim is to determine whether a machine-native engineering system earns its added complexity, not to demonstrate a predetermined conclusion.

---

**Proposed next action:** implement M0 and the scalar fragment of M1 around the ADC example before writing a general parser or embedded backend. Keep the specification and benchmark oracle versioned alongside the code, and update this document as design decisions become explicit.
