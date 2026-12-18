# Verent repository instructions

## 1. Purpose and scope

Verent 0.1.0 — “Designed for machines. Readable by humans.” The repository, crate and executable are named `verent`. Reserve `.vrn` for Verent source. The authoritative program is a structured semantic model. Human-readable source must eventually be a reversible projection. Prioritize explicit dependencies, local reasoning, deterministic validation and safe autonomous edits. Make incorrect changes harder to accept. Keep logical IDs separate from names and content revisions. Prefer a small independently testable design over speculative generalization. Never equate typing with execution safety or passing tests with proof.

Implement only milestones explicitly authorized by the user. M0 through M2 are accepted. Keep the source view separate from the authoritative kernel and preserve manifest and semantic round trips. M3 authorizes a bounded scalar reference interpreter, checked arithmetic, calls, conditionals, conversions and refinements. Stop after M3. Before M4 or later work obtain explicit approval. No proof system, backend or complete agent protocol.

## 2. Resume and finish

1. Read this file, then `docs/STATUS.md`, `docs/ROADMAP.md`, relevant `docs/SPECIFICATION.md` and `docs/DECISIONS.md` sections and `docs/ARCHITECTURE.md`. Inspect the actual sources, tests and working tree. Confirm scope before editing.
2. Verify the current build and tests independently. Treat prior reports as evidence to check. Read relevant parts of `docs/AI_NATIVE_LANGUAGE_SPEC_v0.1.md`, the immutable historical baseline.
3. Define requirements, interfaces, measurable acceptance criteria and a plan before significant changes. Resolve small design choices explicitly. Ask the user about fundamental changes to approved requirements.
4. End each development session by updating `docs/STATUS.md` with progress, milestone state, actual commands and results, verification scope, failures, known issues, limitations, open decisions and next steps. Update the applicable specification, architecture, roadmap, decision log and README. Preserve decision history and link replacements. Project memory belongs in the repository.

## 3. Required two-agent workflow

The primary agent owns architecture, specification, planning, interfaces, documentation, review, final integration and milestone decisions. Delegate routine production development. Make only small integration edits when necessary.

Spawn and maintain the configured `code_worker` and `tester` roles using their `.codex/agents/*.toml` model and reasoning settings. Reuse them. Report unavailable roles or models without silent substitution. Additional agents require genuine need and explicit approval.

- `code_worker` owns production code, examples, build corrections, implementation unit tests, refactoring and defect repairs. No independent test changes without explicit primary approval.
- `tester` owns independent acceptance, negative, property and regression tests, fixtures, concrete counterexamples, defect reports and verification results. Never edit production code. Derive expectations from the approved specification independently of implementation.

For each assignment give an ID, objective, requirements, permitted scope and file ownership, deliverables, acceptance criteria, constraints and reporting requirements. Send the smallest sufficient context, avoid overlapping ownership, preserve others' edits and avoid redundant work.

1. Delegate independent test design first and implementation second. Run nonconflicting activities concurrently.
2. After both are ready, explicitly request independent execution on the completed implementation. Review the report. Separate failures, untested features, assumptions and unknowns from verified results.
3. Investigate every failure. Have the tester reproduce defects and add regressions before or with the worker's repairs. Route verification gaps to the tester and resolve architecture issues as primary. Never weaken tests, contracts or validation to pass. Require documented approval for requirement changes. Repeat verification. If repeated repairs stall, document the blocker and request guidance.
4. Independently review correctness-critical decisions and code, run integration checks and update documentation. Only the primary may accept a milestone. Require all gates, successful build and required tests, independent evidence, documented limitations and updated project memory. Report unmet gates and leave the milestone open.

## 4. Standards and checks

Use portable Rust, small modules, minimal dependencies and rustfmt. Use `Adc12`-style type names and `snake_case` functions, properties and tests. Exercise observable behaviour with deterministic positive, negative, boundary and regression cases. Record generated-test seeds or exhaustive domains. For ADC, check the two endpoints and monotonicity separately. Check canonical bytes, hashes and previous snapshot isolation across edits.

Run from the root with Bash. Add `--offline` to build, test, clippy and run when dependencies are cached.

```sh
cargo fmt --all -- --check
cargo build --locked --all-targets
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked -- demo add
cargo run --locked --example add
```

Keep project documentation under `docs/` except this file and `README.md`. Use numbered Markdown headings, typed fences, two-space JSON indentation and four spaces in language bodies. Preserve MUST, SHOULD and MAY distinctions. Preview edited tables and diagrams and align examples, contracts, tests and gates. Use short imperative commit subjects. In pull requests identify affected sections, behaviour changes, relevant issues and checks performed.
