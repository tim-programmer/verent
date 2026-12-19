# Verent 0.1.0 · scalar kernel specification

**Designed for machines. Readable by humans.** The project and language are Verent. The repository, crate and CLI use `verent`. Source files use `.vrn`. Snapshot schemas 1 and 2 are versioned independently of the package.

## 1. Authority and scope

This is the M0 contract for M1. The kernel implements §§2–4 and §9. Section 5 records the completed plan. Section 10 specifies the M2 source projection of this kernel, refining §6. Section 11 extends the model and source view for M3 under the numeric policy in §7. The remaining verification and agent policies in §§7–8 are future requirements. The [original draft](AI_NATIVE_LANGUAGE_SPEC_v0.1.md) remains historical. MUST denotes a requirement, SHOULD a recommendation and MAY an option. Implementation evidence belongs in [STATUS](STATUS.md). The authoritative program is a validated semantic graph. A reversible source and manifest pair is required for the supported scalar model. Other syntax remains provisional.

An accepted M1 snapshot MUST be structurally well formed, resolved and statically typed. Acceptance says nothing about arithmetic safety, contracts or execution. Strict verification and publication are separate future gates. No imported document can assert validation, evidence or a trusted hash.

## 2. Version 1 data grammar

The following closed records give **canonical field order**. Each field is required exactly once. Lists use JSON arrays. A variant `name(T)` means a one-key object with that key and payload T. Lowercase bare alternatives are JSON strings. No extension fields. All records are objects. The root schema also versions embedded nodes. Every top-level entity carries schema 1 independently.

```text
Program   = {schema:1, modules:[Module], types:[TypeDef], functions:[Function]}
Module    = {schema:1, id:Id, name:Name, imports:[Id]}
TypeDef   = {schema:1, id:Id, module:Id, name:Name, repr:Primitive}
Function  = {schema:1, id:Id, module:Id, name:Name, params:[Binding], result:TypeRef, body:[Stmt]}
Binding   = {id:Id, name:Name, ty:TypeRef}
Primitive = u8 | u16 | u32 | u64 | i8 | i16 | i32 | i64 | bool | unit
TypeRef   = primitive(Primitive) | named(Id)
Stmt      = let({binding:Binding, value:Expr}) | return(Expr)
Expr      = read(Id) | int({ty:Primitive, value:String}) | bool(Boolean) | unit
          | binary({op:Op, left:Expr, right:Expr}) | call({function:Id, args:[Expr]})
Op        = add | sub | mul | div | eq | lt | and | or
```

IDs and names MUST match ASCII `[A-Za-z_][A-Za-z0-9_]{0,63}` in full, case sensitive. The M1 caller allocates opaque IDs once and retains them independently of spelling, location and list order. All module, type, function and binding IDs share one uniqueness domain per program. Bindings are owned nodes with stable IDs, versioned inside their function. A new abstraction SHOULD receive a fresh unused ID. Tracking lineage or reuse across unrelated snapshots is outside M1.

## 3. Resolution and type rules

- Modules occupy one root namespace. Within each module, types and functions share one namespace. A module imports a set of other module IDs, with no duplicates or self imports. All members are exported in v1. Cross-module uses require a direct import. Imports allow qualified access only and do not merge scopes. Module import cycles alone are harmless. A qualified lookup selects a module and one member by name. Stored references MUST use IDs, resolve to the expected kind and obey scope even when a name matches.
- Function parameters and lets form a distinct local namespace without duplicates or shadowing within it. Parameters are in scope from entry. Each immutable let initializer sees only parameters and preceding lets of that function. A body is zero or more lets followed by exactly one return. Empty programs and modules are legal. Functions are first-order, pure, monomorphic and non-recursive, including indirectly.
- Type definitions are transparent names for a primitive. Named references MUST resolve to accessible type definitions. Type equality compares underlying primitives. Substitution of an alias still changes the recorded reference. No promotions. Reads inherit their binding type. Calls MUST match accessible function signatures in arity and positional types and have the result type. Let and return expressions MUST match the declared type. Expression types are checked by derivation, with no trusted type annotations on operators.
- An integer literal carries an integer primitive and a canonical decimal **string** matching `0|-?[1-9][0-9]*` in full. Reject negative zero, plus signs, leading zeroes and values outside 0 through 2^N−1 (unsigned) or −2^(N−1) through 2^(N−1)−1 (signed). Boolean and unit literals have their respective primitive types.
- Binary operands MUST have the same underlying type. Arithmetic requires integers and yields that type. Less-than requires integers, equality accepts any equal types, both yield bool. And/or require and yield bool. No constant folding or execution is needed for acceptance.
- Direct dependency classes are membership (member → module), import (module → module), type use (function → named type in parameter, result or let), call (function → function), read (function → local binding). Queries MUST provide both directions, with duplicates collapsed per source, target and class. Rebuild on acceptance. Primitive tags have no entity edge.

## 4. Snapshots, revisions and diagnostics

Construction and decoding MUST pass the same validation before yielding an immutable snapshot. Editing a detached program and revalidating MUST leave all previous bytes, IDs, lookups and edges intact. No mutable accepted access. Rejected candidates yield at least one machine-readable diagnostic carrying a stable code, path, explanatory message and optional entity ID. A single failure suffices. Decode errors include invalid UTF-8, malformed JSON, duplicate or unknown fields, wrong shapes and trailing data. Unsupported schema versions MUST be rejected. Version 1 limits both incoming and canonical JSON to 8 MiB (8,388,608 bytes) each. Every expression tree is limited to 32 nodes along any root-to-leaf path, counting the root as one. Reject larger inputs. The host must provide sufficient memory and stack for ordinary Rust operations. Diagnostics are outside the program.

Sort modules, types, functions and each import list in ascending ASCII ID order. Preserve parameter, statement, argument and operand order. Canonical JSON is compact UTF-8, with the field order in §2, no BOM, whitespace or final newline, minimal decimal versions, lowercase booleans and unescaped permitted ASCII strings. Input member order, whitespace and equivalent JSON escapes are insignificant.

Hashes are SHA-256 rendered as 64 lowercase hex digits. Concatenate the following ASCII domain (ending with one zero byte) and canonical JSON bytes, without a newline.

```text
verent:snapshot:1\0   Program
verent:module:1\0     Module
verent:type:1\0       TypeDef
verent:function:1\0   Function
```

The snapshot ID is its semantic content hash. Each entity revision covers exactly its own record, including logical ID, name, schema, references and ordered substructure. Module membership is stored on members. Referenced records, derived indexes, inferred types, formatting, chronology, host tool versions and timestamps are excluded from local revisions. A rename changes the entity revision and snapshot ID, preserving the logical ID and unchanged callers' local revisions. Referent changes affect the snapshot even when a caller's local revision is unchanged. Reverting content reproduces the same ID. Schema and hash domains pin semantic rules. Future evidence MUST additionally bind dependency assumptions and checker versions. Neither equivalence nor verification follows from a hash.

## 5. M1 implementation and acceptance plan

1. Define Rust records, checked versioned JSON and structured diagnostics. Establish independent positive and negative fixtures against §§2–4.
2. Index IDs and namespaces, resolve references, derive typed scalar expressions, check bodies and the call graph, build both dependency directions.
3. Freeze normalized validated data behind shared access, derive revisions, expose lookup, detached editing, encoding and checked decoding. Exercise creation, rejection, mutation isolation and deterministic bytes.
4. Build a headless `verent demo add` example, round-trip and rename it. Verify IDs, types, hashes, immutable originals and visible changes. Independently run the full suite, inspect critical code, repeat the demonstration and record evidence against the roadmap. No execution or parser.

Required fixture cases include empty, add, scalar aliases, locals, qualified calls and same names in distinct modules, plus duplicate ID, duplicate name, dangling type, wrong kind, out-of-scope read, mismatched return, bad arity, recursion and malformed body. Freeze these as executable program constructions. Test boundaries and deterministic permutations in addition. M0 and M1 acceptance also require a successful build, independent review, passing tests and documented limitations.

## 6. Fixture notation and language policy

The executable M0 fixtures are instances of §2, including deliberately invalid candidates. This reading grammar from M0 fixes the meaning of simple examples. Apply §10 for the M2 subset, including escaped names and identity recovery. Quoted tokens are literal, whitespace separates adjacent words, brackets denote optional phrases, braces denote repetition and comma lists have no trailing comma.

```text
file      = { "module" name ";" { "import" name ";" } { alias | function } }
alias     = "type" name "=" primitive ";"
function  = "fn" name "(" [ param { "," param } ] ")" "->" type
            "{" { "let" param "=" expr ";" } "return" expr ";" "}"
param     = name ":" type
type      = primitive | qualified
qualified = [ name "." ] name
expr      = atom { operator atom }
atom      = name | decimal | "true" | "false" | "(" ")" | "(" expr ")"
          | qualified "(" [ expr { "," expr } ] ")"
operator  = "*" | "/" | "+" | "-" | "<" | "==" | "&&" | "||"
```

Names follow §2. Fixture names avoid grammar keywords, primitive names and boolean literals. A qualified reference without a module selects the current module. A bare value name denotes a local. A decimal is the §3 spelling, optionally immediately suffixed by an integer primitive, with the minus sign part of a negative literal only in operand position. From tightest to loosest, use calls and grouping, then multiply/divide, add/subtract, comparison, equality, conjunction, disjunction. Binary groups associate left except comparisons and equality, which require parentheses for chains. An unsuffixed literal needs one unambiguous integer type from a binding, return, argument or same-type operand constraint and must fit it. Otherwise require a suffix. No default integer type. The model always records the chosen primitive. Section 10 governs the representation of reserved names and reconciliation of manifests after edits.

## 7. Later L0 requirements frozen for planning

These are requirements on subsequent milestones. **None of these operations run in M1.**

- M3 uses value semantics and left-to-right evaluation, with short-circuit boolean operators and only the selected conditional branch evaluated. Mathematical add, subtract and multiply must fit the declared width. Division truncates toward zero. Division by zero or signed minimum divided by −1 faults. No silent wrapping or saturation. Explicit widening requires the target to contain the entire source domain. Other integer conversions require a representability check. Refinements require proof or a checked constructor. Invalid operations are safety obligations and checked exploratory execution reports faults. For nonnegative ADC inputs, truncation is floor. The public pilot is [W1](../benchmarks/w1_adc.json).
- Initial M4 contract predicates use boolean literals, typed integer literals, parameters, postcondition result, refinement value, §2 operators, derived comparisons, negation, implication and explicit lossless integer widening. No heap, effects, recursion, quantifiers inside predicates or arbitrary calls. Parameters range universally over their declared domains. Implication is right associative below disjunction and means short-circuit `!p || q`. Separate property harnesses may compare two pure evaluations. Check well-definedness and satisfiability of assumptions. Exact bit-vectors or justified bounded translations only. Default budget is 5 seconds per obligation. Unsupported cases, timeouts and inconclusive outcomes yield UNKNOWN. Replay executable counterexamples before treating them as confirmed failures. NOT_RUN, STALE and ASSUMED remain distinct from VERIFIED and DISPROVED.
- M6 strict publication requires all selected safety and contract obligations established and required tests passing against the exact candidate and current base. An explicit, separate owner approval must bind the old and new revisions for any change to protected requirements, public contracts, trust assumptions, budget or safety policy. Authors cannot approve their own weakening. Hidden oracles are outside the author's write authority.
- M7 pilot compares text search/edit with structured operations on W1, W2 and W7. Freeze identical starting snapshots, task brief, model/settings, validator access, independent hidden oracle and limits for both arms. Initial budget per attempt is 30 minutes and 32,000 combined model input/output tokens. Record tool calls, actual consumption, failures and seeds. Plan at least ten variants and three independent pairs per variant before drawing comparisons. No measurement has been made.

## 8. Versioned API envelope (design only)

The minimal future inspection request binds a snapshot and logical entity. Responses echo both IDs, carry a diagnostic list and have exactly one outcome. Success has a record for `result` and no diagnostics. Failure has null result and at least one diagnostic. Require JSON objects, integer version 1, the literal operation below, §2 IDs and a §4 snapshot hash. Unknown versions or fields fail closed. Example using a placeholder digest and member-free module record for illustration only.

```json
{
  "api_version": 1,
  "op": "describe",
  "snapshot": "0000000000000000000000000000000000000000000000000000000000000000",
  "entity": "m"
}
```

```json
{
  "api_version": 1,
  "snapshot": "0000000000000000000000000000000000000000000000000000000000000000",
  "entity": "m",
  "result": {
    "schema": 1,
    "id": "m",
    "name": "math",
    "imports": []
  },
  "diagnostics": []
}
```

The edit example in draft §6 is a separate future transaction request. No network, CLI service or edit protocol is implemented here.

## 9. Diagnostic vocabulary and sample corpus

Serialize diagnostics as JSON objects with `code`, `path`, `message` and `entity` (ID string or null). Clients SHOULD branch on code. Messages are for explanation and may change. Paths use slash-separated field names and zero-based indices in the **submitted** candidate. A single slash denotes the document. A graph-level error may refer to a collection without singling out an entity. No precedence between multiple independent failures is promised.

- `decode`, `encode`, `schema`, `resource_limit` cover wire, version or size/depth failures.
- `invalid_id`, `invalid_name`, `duplicate_id`, `duplicate_name` cover identity and namespace failures.
- `unknown_reference`, `wrong_kind`, `invalid_import`, `inaccessible_reference`, `out_of_scope` cover resolution.
- `invalid_body`, `invalid_literal`, `type_mismatch`, `arity`, `recursion` cover structural and type errors.

The agreed version 1 corpus consists of these [named constructions](../tests/support/mod.rs). The [acceptance suite](../tests/m1_acceptance.rs) exercises each through both in-memory and JSON entry points.

| Accept | Required feature |
|---|---|
| `empty` | Empty program |
| `add` | Two parameters, typed reads and addition |
| `scalar_aliases` | Two transparent names for u32 |
| `locals` | Ordered let visibility and repeated reads |
| `qualified_calls` | Imports, named return and positional call |
| `distinct_module_names` | Same member spelling in different modules |

| Reject | Violation |
|---|---|
| `duplicate_id` | Parameter reuses a module ID |
| `duplicate_name` | Function and type share a module member name |
| `dangling_type` | Result references an absent type |
| `wrong_kind` | Function ID used as type |
| `out_of_scope_read` | Read of another function's parameter |
| `mismatched_return` | Boolean expression returned as u32 |
| `bad_arity` | No arguments for a two-parameter function |
| `recursion` | Self-call |
| `malformed_body` | Missing terminal return |

## 10. Human-readable view v1 (M2)

### 10.1 Source and API

Use §6 as the minimal `.vrn` grammar with these clarifications. Input is UTF-8, with ASCII identifiers and spaces, tabs, CR and LF as separators. Line comments from `//` to LF or end are trivia. Escape any identifier with backticks around its §2 spelling. Unescaped grammar keywords, primitive tags and boolean literals are reserved. Escaping distinguishes a user type named `u32` from the intrinsic. The minus token in operand position can prefix a decimal literal only. Preserve the §6 precedence, non-associative comparisons and equality, positional calls and contextual integer typing, including across nested arithmetic. Reject ambiguous unsuffixed literals. No unary expression operators. Require full consumption. Resolve forward module, type and function declarations before bodies. Apply §§2–4 on every import through `Snapshot::accept`.

Public Rust functions at the crate root:

```rust
pub fn import_source(source: &str, manifest: Option<&[u8]>) -> Result<Snapshot, Diagnostic>;
pub fn export_source(snapshot: &Snapshot) -> Result<(String, Vec<u8>), Diagnostic>;
```

Export deterministic human-readable text and a separate JSON manifest. Use normalized snapshot order for modules, imports and declarations (types before functions within a module). Use local spellings in the same module, module qualification elsewhere. Escape reserved names. Render explicit integer suffixes, four-space body indentation, LF, one final LF on nonempty files and empty text for the empty program. Parenthesize each binary operand that is itself a binary expression. No additional grouping is necessary at the top of an initializer, return or argument. Canonical output for the add demo must match `examples/add.vrn`. Strip comments. No IDs or trusted assertions as annotations.

### 10.2 Identity

A manifest is a closed JSON object `{schema:1,entries:[Entry]}`. Each closed entry has `kind` (one of `module`, `type`, `function`, `param`, `let`), `owner` (empty string for modules, otherwise immediate owner ID), `name` (unescaped) and `id`. All fields required exactly once. Require valid names and globally unique IDs, correct owner kinds, unique names per §3 scope, no unused or missing entries. Reject wrong shapes, duplicate keys, invalid versions and ambiguity. No trusted hashes. Export compact UTF-8 JSON in the field order given here. Emit modules, then types, then functions in normalized order. Follow each function immediately with its parameters in signature order and then lets in statement order. Entry order is insignificant on input.

For example, a module with a single type alias can be represented by the following source and manifest. JSON is expanded here for readability.

```text
module counts;

type Count = u16;
```

```json
{
  "schema": 1,
  "entries": [
    {
      "kind": "module",
      "owner": "",
      "name": "counts",
      "id": "mod_counts"
    },
    {
      "kind": "type",
      "owner": "mod_counts",
      "name": "Count",
      "id": "type_count"
    }
  ]
}
```


For each owner and kind, match exact names first, independent of position. One remaining entry and one remaining declaration constitute a rename. Resolve owners first. Reject other residuals. This is a closed-set restore policy. A single removal plus addition in one group is interpreted as rename. Name swaps mean the declarations at those names changed content. For multiple intentional renames supply a manifest with the desired updated names and unchanged IDs. Ambiguous edits MUST NOT fall back to a new import.

Standalone import without a manifest creates a new independent identity space. Allocate fresh program-local IDs `id_1`, `id_2` and so on in decimal without padding. Assign all module IDs first. Visit modules in ascending ASCII name order, assigning type IDs then function IDs. Before visiting the next module, visit the current module’s functions in name order and assign parameter IDs then let IDs for each. Within each group assign in ascending ASCII name order. This does not reorder the parameters or statements themselves. No correspondence to previous programs is implied. Use the exported manifest for continuing identity across edits. Program and hash formats stay at schema 1.

### 10.3 CLI and gates

```sh
verent import SOURCE.vrn [MANIFEST.json]
verent export SNAPSHOT.json SOURCE.vrn MANIFEST.json
verent inspect SNAPSHOT.json
```

Import writes canonical snapshot bytes to stdout. Export writes both files, refusing to overwrite existing destinations. Inspect prints JSON including `hash` and `program` (full §2 record). Revalidate snapshot input. Fail nonzero with a machine-readable diagnostic on stderr for input and I/O failures. Syntax errors should identify source location. Limit parser nesting safely before recursion, reject over-depth expressions, long malformed chains and malformed input without panics. Preserve M1 limits on resulting snapshots.

Acceptance requires identical program, IDs, canonical bytes, hashes and re-export after export/import of every valid fixture, stable fingerprints under formatting and comments, rename/reorder reconciliation, precise rejection of bad syntax, semantic errors and ambiguous or malformed manifests, working CLI and unchanged M1 tests. No execution or features outside schema 1.

### 10.4 Resource and diagnostic policy

Version 1 permits up to 128 MiB of source and 32 MiB of manifest, measured independently in bytes. These limits allow names and owner IDs to repeat in the projections. The resulting semantic program still has the 8 MiB canonical limit. At most 64 nested grouping and call contexts are permitted. Extra grouping does not change the 32-node semantic expression path limit.

Use `syntax` for surface syntax errors with paths of the form `/source/line/column` using one-based line numbers and byte columns. Use `manifest` for identity or manifest structure errors, `io` for file errors and `resource_limit` for exceeded budgets. Lowering and kernel diagnostics can carry §9 semantic codes. M2 diagnostic locations do not imply a complete token-to-entity source map.

## 11. Execution and safety (M3)

### 11.1 Representation and source

This extends the snapshot model without rewriting earlier records. All previously representable programs retain their schema 1 bytes and hashes. A type with bounds or a function containing a new expression anywhere in its body has record schema 2. A function that only refers to a refined type by ID can retain record schema 1. The program schema is 2 exactly when any such record exists. Other records remain schema 1. Reject inconsistent versions. Use the record's own schema number as the domain version in §4, including for the root. The identity manifest stays at 1. Its structure is unchanged. Type definitions gain an optional final `bounds` field, omitted when absent. Refined types retain the same type-use edges as aliases.

```text
Bounds = {min:String, max:String}
Expr  += if({condition:Expr, then_branch:Expr, else_branch:Expr})
       | widen({ty:Primitive, value:Expr})
       | convert({ty:Primitive, value:Expr})
```

Bounds are inclusive, canonical §3 decimal strings in the integer representation with min ≤ max. Source accepts `type T = u16 where value <= 4095;` (lower bound is the primitive minimum) and `type T = i16 where -10 <= value <= 20;`. Render explicit closed intervals. Bounds are unsuffixed. Only integer intervals are included in M3. A value entering a refined parameter (including external input), let or return MUST pass a checked construction against the declared bounds or yield an explicit refinement fault. Operators work on underlying primitives. Refinement satisfaction is checked dynamically, with no static proof claim.

Conditional atoms use `if condition { expression } else { expression }`. Require bool condition and equal underlying branch types. Propagate contextual integer types between the branches and from the enclosing expression. Both branches must be well typed and contribute dependencies, even when a condition is constant. Evaluate only the selected one. Conversion atoms use `widen<u32>(expr)` and `convert<u8>(expr)`. Require integer operands with independently known source types and integer targets. Widen requires containment of the entire source primitive domain at validation. Convert checks representability at execution. Backtick-escape names colliding with new keywords `if`, `else`, `where`, `widen`, `convert`. The spelling `value` is contextual in a refinement. Preserve the M2 round-trip, scope, depth and safety rules including for new expressions.

### 11.2 Reference evaluator

Public Rust interface at crate root (fields public). Interpret a validated immutable snapshot by function ID. Value integers use i128 as a carrier for all supported widths. Reject noninteger tags, out-of-range external values, incompatible primitive tags, unknown functions and wrong arities without panics.

```rust
pub enum Value { Int { ty: Primitive, value: i128 }, Bool(bool), Unit }
pub struct Execution { pub value: Value, pub steps: u64 }
pub struct Fault { pub code: String, pub function: String, pub steps: u64, pub message: String }
pub fn execute(snapshot: &Snapshot, function: &str, args: &[Value], budget: u64)
    -> Result<Execution, Fault>;
```

Use the numeric semantics in §7 including signed truncation, short-circuit booleans, checked add/subtract/multiply and division. Detect intermediate host overflow including u64 products. Evaluate operands and call arguments left to right. Validate a callee's parameters after evaluating all its arguments. Immutable locals are per invocation. No program I/O, host calls, recursion or general loops.

An unknown entry ID fails before any steps. Check the call depth before charging entry. Entry failures name the attempted callee. For a known entry, charge entry before checking arity and parameter values. Charge one step before entering a function (including the entry point), each statement and each visited expression node. No extra charge for a branch choice, parameter or refinement check. The first operation without fuel faults immediately. One global budget spans the call tree. Use the smaller of requested steps and 1,000,000. Limit active calls to 1,024 including entry and avoid host stack growth with call depth. Enforce a cooperative 5-second wall deadline during evaluation. Bound auxiliary memory by the snapshot, active-call and step limits. Resource guards may stop execution earlier. No hard OS sandbox is claimed.

Stable fault codes are `unknown_function`, `arity`, `type_mismatch`, `invalid_value`, `refinement`, `overflow` (including signed minimum divided by −1), `division_by_zero`, `conversion`, `budget`, `call_depth`, `timeout`. Report the affected function ID and consumed steps. Execution is exploratory. A successful result establishes only the observed evaluation.

### 11.3 Command and gates

```sh
verent run SNAPSHOT.json MODULE.FUNCTION [--steps N] [ARG ...]
```

Default 100,000 steps. Arguments use canonical unsuffixed decimal, true, false or () according to signature. Emit JSON `{"value":{"int":{"ty":"u32","value":"3300"}},"steps":8}` for ADC input 4095. In general encode the actual step count and use §2 literal shapes including bool and unit. Faults use JSON on stderr and nonzero status. CLI setup failures may use diagnostics. Revalidate the snapshot. No verification or state publication.

Plan and acceptance order: extend checker, wire and source projections, implement evaluator and CLI, then run W1 and W2 end to end. [W1](../benchmarks/w1_adc.json) uses `examples/adc.vrn`, `metrology.adc_to_mv` and the ADC equation from the draft. [W2](../benchmarks/w2_counter.json) uses `examples/counter.vrn`, `sequence.next_saturating` and `sequence.next_wrapping` with explicit conditionals at 255. Require all 4,096 ADC inputs, both endpoints, 4,095 adjacent pairs, outside-domain rejection and all 512 counter results. Independently check all widths, faults, conversions, lazy paths, calls, refinement boundaries, precise budgets, deep call chains, malformed candidates and round trips. Preserve all prior gates. No contracts, solver or M4 work.

## 12. Contracts and verifier (M4)

### 12.1 Contract representation and schema 3

This extends the snapshot model additively per D020. All schema 1 and schema 2 programs keep their exact canonical bytes and hashes. `Function` gains optional trailing fields `requires:[Pred]` and `ensures:[Pred]`, omitted from JSON when empty. A `Function` with non-empty `requires` or `ensures` has record schema 3; otherwise schema 2 (if its body uses M3 expressions) or 1. The root `Program` schema is the maximum record schema across all top-level entities. Hash domains use the record's own schema (`verent:function:3\0`, `verent:snapshot:3\0`). Reject inconsistent schemas. The identity manifest stays at schema 1.

```text
Function += requires:[Pred], ensures:[Pred]   // omitted when empty
Pred      = param(Id) | result | int({ty:Primitive, value:String}) | bool(Boolean) | unit
          | not(Pred) | implies({left:Pred, right:Pred})
          | binary({op:Op, left:Pred, right:Pred})
          | widen({ty:Primitive, value:Pred})
```

Validation rules for `Pred`:
- `param(Id)` MUST reference one of the owning function's parameters (no locals or other functions' parameters).
- `result` is allowed only inside `ensures` and has the owning function's declared return type.
- `not` requires and yields `bool`. `implies` requires and yields `bool` with short-circuit semantics `!left || right`.
- `binary` follows §3 operand and result typing rules (equal underlying primitives, arithmetic/lt require integers, eq accepts equal types, and/or require bool).
- `widen` requires an integer operand and integer target whose domain contains the entire source primitive domain (inclusive, per D019).
- Every top-level `requires` and `ensures` predicate MUST have underlying type `bool`.
- No calls, conditionals, narrowing conversions, locals, heap, effects or quantifiers inside predicates.
- Enforce `MAX_EXPRESSION_DEPTH` (32) along every root-to-leaf path in `Pred`.

### 12.2 Source view for contracts

In `.vrn`, `requires` and `ensures` clauses follow `-> ReturnType` before `{`, each on its own 4-space-indented line (`requires` clauses first, then `ensures` clauses). Reserve keywords `requires` and `ensures` (backtick-escape colliding user identifiers; legacy records re-export escaped). `result` is contextual inside `ensures` (like `value` inside `where`).

Predicate expressions support §6/§11 atoms plus:
- Prefix `!` (boolean negation, tighter than `*`/`/`).
- Derived integer comparisons lowered at parse/resolve time: `!=` (`!(a == b)`), `<=` (`!(b < a)`), `>` (`b < a`), `>=` (`!(a < b)`).
- Implication `==>` (right-associative, looser than `||`).
- `widen<T>(pred)` with contextual integer literal typing matching §10/§11.

Canonical export renders `not` as `!pred`, `implies` as `left ==> right`, `widen` as `widen<T>(pred)`, explicit integer suffixes, and parentheses around nested binary/implies operands so re-import reproduces the exact `Pred` tree, canonical bytes, hashes and manifest.

### 12.3 Obligations, evidence and statuses

Closed enums (JSON strings in `SCREAMING_SNAKE_CASE`):

- `Status`: `VERIFIED`, `DISPROVED`, `UNKNOWN`, `NOT_RUN`, `STALE`, `ASSUMED`
- `ObligationKind`: `PREDICATE_SAFETY`, `PRECONDITION_SAT`, `SAFETY`, `POSTCONDITION`

For a verified function `f`, generate deterministic obligations with stable IDs:
- `<fn_id>:requires:<i>:safety` (`PREDICATE_SAFETY`) for each `requires[i]` (checks no overflow/div-by-zero in the predicate itself under parameter refinements and preceding `requires` clauses).
- `<fn_id>:precondition_sat` (`PRECONDITION_SAT`) checks whether parameter refinements and all `requires` clauses are jointly satisfiable. If provably unsatisfiable, status is `DISPROVED` (vacuous precondition).
- `<fn_id>:safety` (`SAFETY`) checks body execution produces no arithmetic, division, conversion, refinement or callee-precondition fault for any input satisfying parameter refinements and `requires`.
- `<fn_id>:ensures:<i>:safety` (`PREDICATE_SAFETY`) for each `ensures[i]` under parameter refinements, `requires` and the executed `result`.
- `<fn_id>:ensures:<i>` (`POSTCONDITION`) checks `ensures[i]` holds for every input satisfying parameter refinements and `requires` (with safe execution).

Each `Evidence` record (`schema: 1`) carries `id`, `kind`, `function`, `index` (optional), `status`, `vacuous` (bool), `snapshot_hash`, `entity_revision`, `formula_hash` (SHA-256 over canonical obligation representation with domain `verent:obligation:1\0`), `verifier` (name and version, e.g. `verent-exact:1` or `z3:4.13.0`), `assumptions` (list of strings), `counterexample` (optional) and `detail`.

When `precondition_sat` is `DISPROVED`, dependent `safety` and `postcondition` obligations MUST set `vacuous: true`. A `DISPROVED` safety or postcondition obligation MUST carry a `Counterexample` (`function`, `args`, `observed`, `fault`, `expected`, `replayed`) with `replayed: true` confirmed by executing the M3 interpreter (`execute`) on the exact snapshot. Any solver counterexample that fails replay MUST downgrade to `UNKNOWN`.

`check_evidence(snapshot, evidence)` returns `STALE` whenever `evidence.snapshot_hash != snapshot.hash()`, `snapshot.revision(&evidence.function) != Some(evidence.entity_revision.as_str())`, or the freshly derived obligation `id`/`formula_hash` does not match `evidence`. Importing a program never trusts embedded or prior evidence.

### 12.4 Public API and CLI

Crate-root exports:
- `Status`, `ObligationKind`, `Evidence`, `Counterexample`, `VerifyReport`, `VerifyOptions`, `SolverOption`
- `verify_function(snapshot: &Snapshot, function: &str, options: &VerifyOptions) -> Result<VerifyReport, Diagnostic>`
- `check_evidence(snapshot: &Snapshot, evidence: &Evidence) -> Status`
- `replay_counterexample(snapshot: &Snapshot, counterexample: &Counterexample) -> Result<bool, Diagnostic>`
- `emit_smt2(snapshot: &Snapshot, function: &str, obligation_id: &str) -> Result<String, Diagnostic>`

CLI commands (all write JSON + one LF to stdout with explicit flush; setup failures emit `Diagnostic` JSON on stderr and exit 1):
```sh
verent verify SNAPSHOT.json MODULE.FUNCTION [--solver PATH] [--timeout-ms N]
verent replay SNAPSHOT.json EVIDENCE_OR_COUNTEREXAMPLE.json
verent check-evidence SNAPSHOT.json EVIDENCE_OR_REPORT.json
```

`verent verify` exits 0 only when every obligation is `VERIFIED` and non-vacuous; otherwise it still writes the full `VerifyReport` JSON to stdout and exits 1. `verent replay` exits 0 when the counterexample reproduces its recorded failure, else 1. `verent check-evidence` exits 0 when no evidence record is `STALE`, else 1.

`Verifier` backends per D021:
- `BuiltInOnly`: pure-Rust `verent-exact:1` (sound interval propagation + exact finite-domain enumeration up to `max_exact_domain`, default `65_536`).
- `SmtLib(PathBuf)`: pure-Rust `QF_BV` SMT-LIB 2 encoder invoking the external binary with `timeout_ms` (default `5_000`).
- `Auto` (default): tries `BuiltInOnly`, falls back to `z3` in `PATH` if present for `UNKNOWN` obligations, otherwise returns `UNKNOWN`.

Note: `verent-exact:1` treats `u8`..`u64` and `i8`..`i64` exact bit-width semantics with checked i128 arithmetic and truncation-toward-zero division. It MUST NOT claim `VERIFIED` unless either interval over-approximation proves the property unconditionally or every valid input tuple in the exact domain has been checked. Unsupported or inconclusive cases yield `UNKNOWN`.

### 12.5 M4 acceptance gates

1. Preserve all M1, M2 and M3 tests, hashes and CLI behaviours unchanged.
2. Schema 3 round trips: refined + contracted ADC example (`examples/adc_verified.vrn` + manifest) and counterexample/edge cases round-trip identically (program, IDs, bytes, hashes, manifest); schema 1/2 hashes unchanged; `requires`/`ensures` rejected as unescaped names and legacy records re-export escaped; depth 32/33 enforced on `Pred`.
3. Correct `adc_to_mv` with `ensures result <= 3300u32`, `ensures sample == 0u16 ==> result == 0u32`, `ensures sample == 4095u16 ==> result == 3300u32` achieves `VERIFIED` on all obligations with `vacuous: false`.
4. Constant-zero `adc_to_mv` body (`return 0u32;`) is well-typed but `DISPROVED` on `sample == 4095u16 ==> result == 3300u32` with a replayed counterexample (`sample = 4095`, `observed = 0`, `replayed = true`).
5. Vacuity tests: unsatisfiable `requires` (e.g. `sample < 10u16 && sample > 20u16` or `false`) produces `DISPROVED` on `precondition_sat` and `vacuous: true` on dependent obligations.
6. Stale-evidence tests: body edit, contract edit, referenced refined-type bound edit, callee change, and hash/revision mismatch all yield `STALE` from `check_evidence`.
7. SMT-LIB 2 adapter: `emit_smt2` emits valid `QF_BV` encoding with exact checked overflow/div-by-zero conditions; subprocess adapter verified with a mock solver script for `unsat`, `sat` (replayed → `DISPROVED`), `sat` (unreplayable → `UNKNOWN`), `unknown`, timeout (`UNKNOWN`), and missing binary (`UNKNOWN`).
8. Unbounded/large-domain obligations beyond interval proof and `max_exact_domain` return `UNKNOWN` (never falsely `VERIFIED`).
9. `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, debug and release `cargo test --offline --locked` all pass. No M5+ work.

## 13. Semantic agent interface (M5)

### 13.1 Scope and compatibility

M5 adds local semantic queries, budget-bounded context packages, typed edit operations, impact projection and the versioned API envelope (`api_version: 1`, refining §8) on top of validated immutable snapshots. No program schema changes occur: all schema 1, 2 and 3 canonical bytes, hashes and M1–M4 tests remain unchanged. Transactions, commit/abort, policy approval and persistent storage belong to M6.

### 13.2 Queries and context packaging

- `list_symbols`: filter by optional `module` (ID or name), `kind` (`module` | `type` | `function`), `name_prefix` and `name_contains`. Returns deterministic ID-sorted `SymbolSummary` entries (`id`, `kind`, `module` (null for modules), `name`, `revision`) without bodies.
- `describe`: returns the single canonical record (`Module` | `TypeDef` | `Function`) for `entity`, plus its `kind` and `revision`, without rendering the rest of the program.
- `dependencies`: takes `entity`, `direction` (`outgoing` | `incoming` | `both`) and optional `classes` (`Vec<EdgeKind>`). Returns deterministic sorted `Edge` lists derived from the snapshot.
- `get_context`: takes `entity`, `goal` (`inspect` | `edit` | `verify`), `budget_bytes` (default `4096`) and optional `continuation` (for deterministic paging).
  - Required material items (ordered): target entity, directly referenced `TypeDef` records (for parameter, let and return types), and directly called functions' **contract summaries** (`id`, `module`, `name`, `params`, `result`, `requires`, `ensures`, `revision` — no body).
  - Optional items (when budget allows): direct callers' summaries (`goal = edit | verify`), callee bodies (`goal = verify` only when explicitly requested? By default summarize callees by contract and record `summarized_contract_only` in `omitted`!).
  - Budget accounting measures compact UTF-8 JSON bytes of the serialized included items. Every excluded or summarized item MUST appear in `omitted` with `id`, `kind` and `reason` (`budget_exceeded` | `summarized_contract_only` | `depth_limit`).
  - Set `truncated: true` whenever any item is omitted due to budget. Set `blocked: true` whenever the target itself or any required material item (`TypeDef` or callee contract summary) is omitted due to budget. Provide a non-null opaque `continuation` string when budget truncation leaves remaining items so callers know the package is incomplete and can page forward.

### 13.3 Typed edit operations and impact projection

Closed tagged enum `EditOp` (`#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]`):

- `create_module`: `{id, name, imports}`
- `create_type`: `{id, module, name, repr, bounds?}`
- `create_function`: `{id, module, name, params, result, body, requires?, ensures?}`
- `rename`: `{entity, expected_entity_revision, new_name}` (module, type or function; preserves logical ID and all ID-based references)
- `replace_body`: `{entity, expected_entity_revision, body}` (function)
- `replace_contracts`: `{entity, expected_entity_revision, requires, ensures}` (function)
- `update_signature`: `{entity, expected_entity_revision, params, result}` (function)
- `update_bounds`: `{entity, expected_entity_revision, bounds}` (type; `null` clears bounds)
- `add_import`: `{module, expected_entity_revision, target_module}` (module)
- `remove_entity`: `{entity, expected_entity_revision}` (module, type or function; dangling references fail validation)

Edit rules:
- Every op targeting an existing entity MUST match `expected_entity_revision` against `snapshot.revision(entity)` or fail with diagnostic code `stale_revision`.
- Reject two ops targeting the same existing entity ID in one batch with `duplicate_edit`.
- Automatically recompute each record's schema (1/2/3) and root program schema before invoking `Snapshot::accept`.
- `apply_edits` never mutates the base snapshot; failed candidates return a `Diagnostic` and leave the base intact.

`impact(snapshot, operations)` projects the consequences without committing:
- Runs `apply_edits` to build the validated candidate (returns `Diagnostic` if rejected).
- Emits `ImpactReport` with `base_snapshot_hash`, `candidate_snapshot_hash`, `changes` (`EntityChange { id, kind, change_kind, old_revision, new_revision }`), `impacted_entities` (`ImpactedEntity { id, kind, relation, distance }` covering transitive reverse dependencies via `dependents` — including callers whose own local revision stayed unchanged after a callee rename or body edit!), and `invalidated_obligations` (sorted obligation IDs for changed entities and transitively impacted functions).

### 13.4 Versioned API envelope and CLI

Extending §8, requests and responses use closed JSON objects with `api_version: 1`:
- Request: `{ "api_version": 1, "op": "...", "snapshot": "<64-hex>", ... }` (reject unknown `api_version`, unknown/duplicate fields, trailing data, or `snapshot != loaded.hash()` with `stale_snapshot`).
- Supported `op` values: `list_symbols`, `describe`, `dependencies`, `get_context`, `impact`, `apply`.
- Response: `{ "api_version": 1, "snapshot": "<64-hex>", "entity": "<id>|null", "result": <object>|null, "diagnostics": [...] }`. Exactly one outcome: success has `result` non-null and `diagnostics: []`; failure has `result: null` and non-empty `diagnostics`.

Public Rust crate-root exports:
- Query/context: `SymbolKind`, `SymbolSummary`, `ListSymbolsFilter`, `EntityRecord`, `Direction`, `ContextGoal`, `ContextRequest`, `Omission`, `ContractSummary`, `ContextPackage`, `list_symbols`, `describe_entity`, `query_dependencies`, `get_context`
- Edit/impact: `EditOp`, `ChangeKind`, `EntityChange`, `ImpactedEntity`, `ImpactReport`, `apply_edits`, `analyze_impact`
- Envelope: `ApiRequest`, `ApiResponse`, `handle_api_json`

CLI commands (flush stdout explicitly; setup failures emit `Diagnostic` JSON on stderr and exit 1):
```sh
verent api SNAPSHOT.json REQUEST.json
verent apply SNAPSHOT.json OPERATIONS.json
```
`verent api` prints the closed `ApiResponse` JSON + LF to stdout (exits 0 on success, 1 when `diagnostics` is non-empty). `verent apply` accepts a JSON array of `EditOp` (or `{"operations":[...]}`) and prints canonical candidate snapshot JSON to stdout (exits 0 on success, 1 on diagnostic).

### 13.5 M5 acceptance gates

1. Preserve all M1–M4 tests, hashes and CLI behaviours unchanged.
2. Discovery, local `describe`, `dependencies`, `get_context`, `impact` and `apply` work without reading or replacing whole `.vrn` source files.
3. Context budgets: target, referenced `TypeDef`s and callee contract summaries included first; callees summarized by contract with `summarized_contract_only` omission; tight budgets set `truncated: true`, `blocked: true` when required material items don't fit, explicit `omitted` entries, and deterministic `continuation` paging that eventually visits remaining items with no silent drops.
4. Optimistic concurrency: stale `expected_entity_revision`, mismatched request `snapshot` hash, and duplicate same-entity edits in one batch fail closed (`stale_revision`, `stale_snapshot`, `duplicate_edit`).
5. Typed edits: every `EditOp` works, schema automatically upgrades/downgrades (1↔2↔3) cleanly, invalid edits (dangling refs, type errors, bad contracts, recursion) fail `Snapshot::accept` and leave the base snapshot untouched.
6. W7 fixture ([benchmarks/w7_refactor.json](../benchmarks/w7_refactor.json), `examples/w7_utility.{vrn,manifest.json}`): rename a shared utility called across multiple modules using `rename` — logical ID preserved, all caller local revisions unchanged, `impact` reports changed utility + unchanged callers as impacted + invalidated obligations, and source export/re-import with manifest reproduces the exact renamed snapshot.
7. Closed API envelope rejects wrong `api_version`, unknown fields, duplicate keys, trailing data, and malformed JSON; `verent api` and `verent apply` CLI tests pass.
8. `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, debug and release `cargo test --offline --locked` all pass. No M6+ work.

## 14. Transactions and governance (M6)

### 14.1 Scope and compatibility

M6 adds an in-memory transactional `Repository`, governance `Policy`, separate owner `Approval`, `SemanticDiff`, `ValidationRecord`, regression-test and counterexample replay, strict `commit`/`abort`, and the complete §10.1 ADC vertical-slice demo (`verent demo adc-slice`). Program schemas 1, 2 and 3, canonical bytes, hashes and all M1–M5 behaviours remain unchanged. No persistent database or multi-process service is included.

### 14.2 Policy, approvals and governance checks

- `PolicyMode`: `Strict` | `Exploratory`.
- `Policy`: `{ mode, allow_unknown, require_non_vacuous, protected_entities }`.
- `Approval`: `{ id, approver, base_snapshot_hash, candidate_snapshot_hash, approved_entities, rationale }`.

Governance rules under a strict repository policy:
- Changes requiring separate owner approval (`requires_approval`): `replace_contracts`, `update_signature`, `update_bounds`, `remove_entity`, or `rename` of an entity listed in `policy.protected_entities`.
- Policy weakening (`policy_weakened`): validating with a candidate policy weaker than the repository's base policy (e.g., `mode: Exploratory`, `allow_unknown: true` when base is `false`, or `require_non_vacuous: false` when base is `true`).
- Valid approval requirements: non-empty `approver != tx.author`, `base_snapshot_hash == tx.base_snapshot_hash`, `candidate_snapshot_hash == candidate.hash()`, and every entity in `requires_approval` included in `approved_entities`.
- Failure diagnostic codes: `self_approval_forbidden`, `approval_required`, `stale_approval`, `policy_mismatch`, `policy_weakened`, `verification_failed`, `verification_unknown`, `vacuous_contract`, `test_failed`, `stale_base`, `stale_validation`, `invalid_transaction_state`.

### 14.3 Transaction protocol

1. `Repository::new(initial, policy)` stores immutable accepted snapshots keyed by hash, ordered `history`, per-snapshot evidence map, `regression_tests: Vec<RegressionTest>` and `recorded_counterexamples: Vec<Counterexample>`.
2. `repo.begin(author)` opens an isolated `Transaction` bound to `repo.current_hash()`.
3. `tx.apply(op)` / `tx.apply_batch(ops)` appends typed `EditOp`s to the draft without touching the repository.
4. `repo.preview(&tx)` builds the detached candidate via `apply_edits` and returns a `SemanticDiff` (wrapping `ImpactReport`, plus `requires_approval`, `protected_changes`, `policy_weakened`).
5. `repo.validate(&mut tx, options, approval)` (and `validate_with_policy` for explicit policy overrides) freshly validates the candidate via `verify_function` on every changed and transitively impacted function, checks prior base evidence for staleness via `check_evidence`, executes all registered `RegressionTest`s via M3 `execute`, replays any `recorded_counterexamples` against the candidate, checks governance rules and approvals, and binds the resulting `ValidationRecord` (`verent:validation:1\0`) to `tx_id`, `base_snapshot_hash`, `candidate_snapshot_hash`, `policy_hash` and `approval_id`.
6. `repo.commit(&mut tx, validation_id, expected_base_hash)` rejects any non-open transaction (`invalid_transaction_state`), advanced base (`stale_base`), missing/mismatched/tampered validation ID or candidate hash (`stale_validation`), policy drift (`policy_mismatch`), or failed validation blockers. On success it appends the candidate to history, stores fresh evidence under the candidate hash, advances `current_hash` and marks `tx` `Committed`.
7. `repo.abort(&mut tx)` marks `tx` `Aborted`, clears its draft validation, and leaves repository state byte-for-byte unchanged.

### 14.4 Public API and CLI

Crate-root exports from `src/tx.rs`:
- `PolicyMode`, `Policy`, `Approval`, `RegressionTest`, `TestResult`, `CounterexampleReplay`, `SemanticDiff`, `ValidationRecord`, `TxStatus`, `Transaction`, `Repository`

CLI demo (preserving `verent demo add` untouched):
```sh
verent demo adc-slice
```
Demonstrates all 10 steps of draft §10.1 end to end: import verified ADC, query contract/types by ID, verify baseline, propose constant-zero body in a draft transaction, confirm type-check passes while verification fails with replayed counterexample (`4095 -> 0`, expected `3300`), confirm strict commit is rejected and abort leaves base intact, apply correct implementation in a new transaction, validate against contracts + endpoint tests + strict policy and commit, rename `adc_to_mv` to `sample_to_mv` with separate owner approval while preserving `fn_adc_to_mv` and caller edges, export `.vrn` + manifest, restore to a fresh `Snapshot`, and reproduce all `VERIFIED` obligations.

### 14.5 M6 acceptance gates

1. Preserve all M1–M5 tests, hashes and CLI behaviours unchanged.
2. Preview diff, strict validation and commit/abort lifecycle: valid body edit commits cleanly, advances history, preserves parent snapshot, and stores fresh candidate evidence.
3. Rejection gates: invalid edits, `DISPROVED` obligations, `UNKNOWN` obligations (under strict policy), vacuous contracts, failing regression tests, stale base (interleaved commit), stale/wrong `validation_id`, double-commit, commit-after-abort, and policy tampering all fail closed with base unchanged.
4. Governance gates: contract/signature/bounds/removal/protected-rename edits without approval fail with `approval_required`; self-approval (`approver == author`) fails with `self_approval_forbidden`; approval bound to wrong base/candidate fails with `stale_approval`; policy weakening (`allow_unknown: true`, `require_non_vacuous: false`, `Exploratory`) fails unless separately owner-approved; valid separate owner approval allows commit.
5. Evidence invalidation & regression replay: prior evidence becomes `STALE` after body/contract/bound/callee edits; recorded counterexample replays `true` against faulty candidate and `false` against repaired candidate.
6. Abort leaves base snapshot hash, canonical bytes, history and stored evidence unchanged.
7. Export/restore after commit reproduces canonical bytes, hashes, IDs and fresh `VERIFIED` obligations.
8. `verent demo adc-slice` succeeds (exit 0) demonstrating all 10 §10.1 steps.
9. `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, debug and release `cargo test --offline --locked` all pass. Stop after M6; M7 requires explicit approval.

## 15. Controlled experiment harness (M7)

### 15.1 Scope and scientific integrity

M7 delivers a reproducible paired benchmark harness (`src/bench.rs`), 10 frozen task variants across W1, W2 and W7 (`benchmarks/m7_variants.json`), separate hidden acceptance oracles (`benchmarks/oracles/m7_oracles.json`), raw JSONL attempt records (`reports/m7_raw.jsonl`), CLI commands (`verent bench`), and an analysis report (`reports/m7_report.md`) with an explicit proceed/redesign/stop decision. No program schema changes occur (schemas 1–3 and all M1–M6 behaviours remain unchanged).

Scripted offline runs measure real Verent engine behavior (context bytes, tool calls, entity-scope diffs, round-trip integrity, stale-evidence rejection, counterexample replay and elapsed time). They MUST be labeled `scripted-reference-workflow` and MUST NOT be presented as empirical live-LLM accuracy, real tokenizer counts or human-review measurements. External live-LLM runs can be summarized with the exact same scoring and reporting code via `verent bench summarize`.

### 15.2 Frozen task design

- 10 variants across W1 (4 variants), W2 (3 variants) and W7 (3 variants), including a multi-module 16+-definition context-heavy rename variant (`w7_large_context_rename`).
- 3 paired repetitions per variant (`pair_index` 0, 1, 2) with deterministic distinct seeds across both arms (`text` and `semantic`) = 60 attempts.
- Frozen per-attempt budget from §7: `max_time_secs = 1800` (30 minutes), `max_tokens = 32000` (estimated at `bytes.div_ceil(4)` when no external tokenizer count is supplied).
- Hidden oracles are stored in `benchmarks/oracles/m7_oracles.json` (separate from task briefs) and check observable execution outputs, contracts, logical ID preservation, unchanged caller local revisions, and exact entity edit scope.

### 15.3 Record schemas and metrics

- `Arm`: `text` | `semantic`.
- `FailureMode`: `invalid_edit` | `verification_failed` | `oracle_failed` | `budget_exceeded` | `tool_error`.
- `AttemptRecord`: `variant_id`, `task`, `arm`, `pair_index`, `seed`, `model_id`, `token_count_source` (`"estimated_bytes_div_4"` | `"provider_reported"`), `input_bytes`, `output_bytes`, `est_tokens`, `tool_calls`, `changed_entities`, `unrelated_edits`, `oracle_passed`, `round_trip_ok`, `stale_rejected`, `counterexample_replayed` (`Option<bool>`), `elapsed_ms`, `failure_mode` (`Option<FailureMode>`), `notes`.
- `BenchmarkSummary`: per-arm and paired deltas over **all** attempts (including failures!): denominators, accepted rate, median/min/max/IQR of `input_bytes`, `est_tokens`, `tool_calls`, `unrelated_edits`, `elapsed_ms`, round-trip integrity rate, stale-evidence rejection rate, counterexample replay rate, failure-mode breakdown, and raw comparison counts.

### 15.4 Public API and CLI

Crate-root exports from `src/bench.rs`:
- `Arm`, `FailureMode`, `AttemptRecord`, `ArmStats`, `BenchmarkSummary`, `run_pilot_benchmark`, `summarize_attempts`, `format_markdown_report`, `write_jsonl`, `read_jsonl`

CLI commands (flush stdout explicitly; setup failures emit `Diagnostic` JSON on stderr and exit 1):
```sh
verent bench run [--pairs N] [--out-jsonl PATH] [--out-report PATH]
verent bench summarize RUNS.jsonl [--out-report PATH]
```
`verent bench run` executes the frozen variants (default `pairs = 3`), optionally writes raw JSONL and Markdown report files (refusing to overwrite? Allow explicit `--overwrite` or write directly when flags passed — keep simple: write JSONL/Markdown to requested paths, or JSON summary to stdout when omitted). `verent bench summarize` reads JSONL attempt logs and emits the summary JSON (or Markdown report with `--out-report`).

### 15.5 M7 acceptance gates

1. Preserve all M1–M6 tests, hashes and CLI behaviours unchanged.
2. Frozen 10 variants in `benchmarks/m7_variants.json` and separated hidden oracles in `benchmarks/oracles/m7_oracles.json` validate and execute deterministically.
3. Paired `text` and `semantic` arms run across all 10 variants × 3 pairs (`60` attempts total) with identical starting snapshots, briefs, budgets, and oracles.
4. Summary statistics include **all** attempts (including failures), report exact denominators, medians, min/max, and IQR, and accurately track `unrelated_edits`, `round_trip_ok`, `stale_rejected`, and `counterexample_replayed`.
5. Deliberately injected failing attempts are classified accurately (`oracle_failed`, `verification_failed`, `budget_exceeded`) and never hidden from token/byte distributions.
6. Reproducible raw JSONL (`reports/m7_raw.jsonl`) and honest report (`reports/m7_report.md`) published with explicit `scripted-reference-workflow` labeling, failure-mode discussion, and an explicit proceed/redesign/stop decision.
7. `verent bench run` and `verent bench summarize` CLI tests pass (including JSONL round-trip).
8. `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, debug and release `cargo test --offline --locked` all pass. Stop after M7; M8 requires explicit approval and review of live-LLM evidence.

## 16. Practical language subset L1 (M8)

### 16.1 Additive schema 4 representation

Extending D015/D020 per D033, all schema 1, 2 and 3 records retain their exact bytes and hashes. A `TypeDef` with `l1: Some(_)` has record schema 4 (requires `repr: unit`, `bounds: None`; omitted when `None`). A `Function` whose body uses any L1 expression or `for_range` statement, or whose signature references a schema-4 L1 type, has record schema 4. Root `Program.schema` is the maximum record schema across all top-level entities (`1..=4`). Hash domains use the record's own schema (`verent:type:4\0`, `verent:function:4\0`, `verent:snapshot:4\0`).

```text
TypeDef   += l1:L1Type   // omitted when absent; requires repr:unit and bounds:null/absent
L1Type     = record({fields:[FieldDef]})
           | array({elem:TypeRef, len:Integer})
           | enum({variants:[VariantDef]})
FieldDef   = {name:Name, ty:TypeRef}
VariantDef = {name:Name, payload:TypeRef?}   // omitted when null

Expr      += array_lit({elem_ty:TypeRef, items:[Expr]})
           | index({array:Expr, index:Expr})
           | record_lit({ty:Id, fields:[FieldInit]})
           | field({record:Expr, field:Name})
           | variant({ty:Id, variant:Name, payload:Expr?})
           | match({scrutinee:Expr, arms:[MatchArm]})
FieldInit  = {field:Name, value:Expr}
MatchArm   = {variant:Name, binding:Binding?, body:Expr}

Stmt      += for_range({index:Binding, start:Expr, end:Expr, acc:Binding, init:Expr, invariant:Pred?, step:Expr})
```

Validation rules:
- `record`: non-empty `fields`, unique valid field names, resolved field types.
- `array`: `1 <= len <= 256` (`MAX_ARRAY_LEN`), resolved `elem` type.
- `enum`: non-empty `variants`, unique valid variant names, optional resolved payload type (unifies `Option<T>`, `Result<T, E>` and state-machine enums).
- `array_lit`: exact length `>= 1` (or matching expected type), every item matches `elem_ty` (underlying primitive or same named L1 type ID).
- `index`: `array` has an `array` type; `index` has an integer primitive type. Bounds `0 <= idx < len` are checked dynamically (fault `out_of_bounds`).
- `record_lit`: `ty` resolves to an accessible `record` type; exact field set with no missing, duplicate, or unknown fields; each value matches field type.
- `field`: `record` has a `record` type containing `field`.
- `variant`: `ty` resolves to an accessible `enum` type containing `variant`; payload presence matches `VariantDef.payload` and type.
- `match`: `scrutinee` has an `enum` type; `arms` MUST be **exhaustive** (cover every variant exactly once — reject missing, duplicate, or unknown variants); `binding` presence matches variant payload; all arm bodies share the same result type.
- `for_range`: `index` and `start`/`end` share an integer primitive type; `acc` and `init`/`step` share the same type; `index` and `acc` IDs are unique local bindings; `step` sees prior locals + `index` + `acc`; optional `invariant` is a `bool` `Pred` seeing `index`, `acc` and function params (NO `result`; referenced via `Pred::Param(id)`). Cap iterations at `MAX_LOOP_ITERS = 1_024` (fault `loop_limit` if `end - start > 1024` or `start > end`).
- Dependency edges: `TypeUse` includes L1 types referenced in `array_lit`, `record_lit`, `variant`, and `for_range` bindings; `match` arms contribute edges from every arm.
- Expression/statement depth limits (`MAX_EXPRESSION_DEPTH = 32`) apply recursively to all new expressions, match arms and loop sub-expressions/invariants.

### 16.2 Runtime and verifier semantics

- `Value` drops `Copy` (retains `Clone`) and gains `Array(Vec<Value>)`, `Record { ty: String, fields: Vec<(String, Value)> }`, and `Variant { ty: String, variant: String, payload: Option<Box<Value>> }`.
- Fault codes added: `out_of_bounds` (array index `< 0` or `>= len`), `invariant` (loop invariant false or faulting on entry/step), `loop_limit` (`start > end` or `end - start > 1024`).
- `for_range` charges step budget on loop entry and each iteration, checks `invariant` before the first iteration and after every step, and stores the final `acc` value in `acc.id`.
- `verify_function` / `emit_smt2`: for functions with schema-4 L1 types or expressions/loops, return explicit `Status::Unknown` (never falsely claim `VERIFIED`) with a clear detail message until formal L1 proof rules are implemented.

### 16.3 Source view (`.vrn`) for L1

Reserve new keywords: `record`, `array`, `enum`, `match`, `for`, `in`, `acc`, `invariant` (backtick-escape colliding user names; legacy records re-export escaped).

```text
type Header = record { magic: u16, version: u8, length: u16 };
type Window = array<u16, 4>;
type PacketResult = enum { Ok(u16), Err(u8) };

fn sum_window(win: Window) -> u32 {
    for i: u32 in 0u32..4u32 acc total: u32 = 0u32 invariant total <= 262140u32 {
        total + widen<u32>(win[i])
    }
    return total;
}
```
- Record literal: `Header { magic: 42u16, version: 1u8, length: 16u16 }` (supports module-qualified type name)
- Field access: `hdr.length`
- Array literal: `[10u16, 20u16, 30u16, 40u16]`
- Array index: `win[i]`
- Variant construction: `PacketResult::Ok(16u16)` or `UpdateState::Idle` (supports qualified `mod.Type::Variant`)
- Exhaustive match: `match res { Ok(v) => v, Err(e) => 0u16 }` (arms use variant names, optional `(binding: Type)` or inferred `(binding)` from variant payload!)

### 16.4 M8 acceptance gates (Phase M8a + M8b)

- **M8a (Core L1):** schema 4 kernel, checker, canonical bytes/hashes, depth limits, bounded evaluator with `out_of_bounds`/`invariant`/`loop_limit` faults, `.vrn` round trips (preserving M1–M7.1 schemas 1–3 and all 210 existing tests), honest `Status::Unknown` in verifier for L1, and independent `tests/m8_l1.rs`.
- **M8b (Workloads):** W3 (`examples/w3_packet.vrn`), W4 (`examples/w4_window.vrn`), W5 (`examples/w5_energy.vrn`), W6 (`examples/w6_fw_update.vrn`), W8 (public precondition change + caller repair governance workflow) and W9 (two-session persistent counterexample repair), with benchmark JSON files and independent `tests/m8_workloads.rs`. All debug & release tests, fmt, clippy and `demo add` hashes pass. Stop after M8; M9 requires explicit authorization.

## 17. Systems and embedded pilot (M9)

### 17.1 Scope and compatibility

M9 adds an orthogonal effects/ownership checker (`src/effects.rs`), a checked C11 backend (`src/backend_c.rs`), a simulated metrology/ring-buffer hardware adapter (`src/sim.rs`, W10), and CLI commands (`verent emit-c`, `verent demo m9-pilot`). Program schemas 1–4, canonical bytes, hashes and all 225 M1–M8 tests remain unchanged. No live embedded hardware, RTOS, DMA, or unsafe host execution is performed.

### 17.2 Effects, ownership and unverified target constraints

- `EffectKind`: `read_register(name)`, `write_register(name)`, `read_queue(name)`, `write_queue(name)`, `allocate`, `block`, `sleep`.
- `OwnershipMode`: `owned`, `borrow_shared`, `borrow_mut`.
- `FunctionEffects`: `{ function, effects, forbids, params_ownership }`.
- `check_effects(snapshot, profiles) -> Result<EffectReport, Diagnostic>`:
  - Computes transitive effects bottom-up over the acyclic call graph.
  - Rejects undeclared transitive effects (`undeclared_effect`), direct or transitive forbidden effects (`forbidden_effect`), and aliasing two arguments to the same `borrow_mut` parameter or mixing `borrow_mut` + `borrow_shared` of the same local binding at a call site (`borrow_alias`).
  - Always emits explicit `unverified_target_constraints` (`wcet`, `stack_budget`, `mmio_memory_ordering`, `dma_aliasing`, `interrupt_latency`) marked `UNKNOWN` / unverified.

### 17.3 Checked C11 backend (`src/backend_c.rs`)

- Public API: `emit_c(snapshot: &Snapshot) -> Result<String, Diagnostic>` and `emit_c_harness(snapshot: &Snapshot, function: &str) -> Result<String, Diagnostic>` (generates a standalone C11 program with a `main` driver taking scalar CLI args and printing JSON matching `verent run` output/fault codes).
- Supports schemas 1–4 scalar and L1 constructs (`u8..u64`, `i8..i64`, `bool`, `unit`, checked `add`/`sub`/`mul`/`div`, explicit `widen`/`convert`, refinement bounds checks, `if`, short-circuit `&&`/`||`, acyclic calls, `record`, `array`, `enum`, exhaustive `match`, `for_range` with `invariant` and `loop_limit`).
- Must avoid C undefined behavior (no signed integer overflow, no shift/div UB, no uninitialized reads) and compile cleanly under `cc -std=c11 -Wall -Wextra -Werror`.
- Emits an explicit header comment listing unverified target constraints (target ABI, endianness, MMIO volatility, WCET, stack depth).
- Fault code parity with `verent::execute`: `overflow`, `division_by_zero`, `conversion`, `refinement`, `out_of_bounds`, `invariant`, `loop_limit`.

### 17.4 Simulated metrology & W10 ring-buffer pilot (`src/sim.rs`)

- `RingBuffer<T>` (deterministic fixed-capacity FIFO supporting overwrite/drop-oldest or reject-when-full policy, W10).
- `SimHardware` / `run_metrology_pilot(snapshot: &Snapshot, samples: &[i128], ring_capacity: usize) -> Result<PilotReport, Diagnostic>`:
  - Validates the pipeline's `FunctionEffects` (forbids `allocate`, `block`, `sleep`).
  - Feeds deterministic 12-bit samples (plus out-of-range fault injection such as `4096`) through `metrology.adc_to_mv`, pushes valid millivolt outputs into the fixed-capacity ring buffer and output queue, records explicit `refinement` faults without corrupting buffer state, and emits explicit `unverified_target_constraints`.

### 17.5 CLI and M9 acceptance gates

```sh
verent emit-c SNAPSHOT.json [--harness MODULE.FUNCTION]
verent demo m9-pilot
```
1. Preserve all M1–M8 tests, hashes and CLI behaviours unchanged.
2. `check_effects` propagates transitive effects, rejects undeclared effects, forbidden effects (direct and transitive, e.g., interrupt forbidding `allocate`/`block`/`sleep`), and mutable borrow aliasing; always emits explicit `unverified_target_constraints`.
3. C11 backend compiles cleanly with `cc -std=c11 -Wall -Wextra -Werror` and matches `verent::execute` differentially across:
   - W1 ADC: all 4,096 inputs (`0..=4095`) plus `4096` `refinement` fault.
   - W2 counter: all 256×2 inputs (`next_saturating`, `next_wrapping`) plus unchecked `u8` add overflow at `255`.
   - W3 packet header validation (`validate_and_unwrap`), W4 sample window (`window_sum`, `window_avg`, `window_get` `out_of_bounds`), W5 energy accumulator (`accumulate_saturating`, `is_overflow`), W6 firmware state machine (all 25 `(state, event)` pairs).
   - Signed/unsigned arithmetic faults (`overflow`, `division_by_zero`, `i8` `MIN / -1`, `convert` range fault).
4. Simulated metrology + W10 ring-buffer pilot (`verent demo m9-pilot`) passes with deterministic outputs, explicit fault handling for `4096`, wrap-around verification, and explicit `unverified_target_constraints`.
5. `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, debug and release `cargo test --offline --locked` all pass. Stop after M9; M10 requires explicit authorization.

## 18. Advanced AI-native tooling (M10)

### 18.1 Scope and compatibility

M10 adds three orthogonal modules — requirement/decision graph & semantic compatibility checking (`src/req_graph.rs`), feasible proof certificates (`src/cert.rs`), and synthesis candidate ranking (`src/synth.rs`) — plus CLI commands (`verent compat`, `verent certify`, `verent verify-cert`, `verent demo m10-pilot`). Program schemas 1–4, canonical bytes, hashes and all 237 M1–M9 tests remain unchanged.

### 18.2 Requirement/decision graph and semantic compatibility (`src/req_graph.rs`)

- Types (all deriving `Debug, Clone, PartialEq, Eq, Serialize, Deserialize`):
  - `RequirementStatus`: `Active | Deprecated | Superseded` (snake_case serde).
  - `Requirement`: `{ id: String, title: String, statement: String, owner: String, targets: Vec<String>, status: RequirementStatus }`.
  - `Decision`: `{ id: String, title: String, rationale: String, requirements: Vec<String>, supersedes: Vec<String>, approver: Option<String> }`.
  - `RequirementGraph`: `{ schema: u32, requirements: Vec<Requirement>, decisions: Vec<Decision> }` (`schema == 1`) with `hash(&self) -> String` (SHA-256 hex over `"verent:req_graph:1\0"` followed by canonical sorted JSON).
  - `RequirementImpact`: `{ requirement_id: String, direct_targets: Vec<String>, transitive_dependents: Vec<String>, governing_decisions: Vec<String> }`.
  - `GovernedReqChangeReport`: `{ requirement_id: String, decision_id: String, impact: RequirementImpact, base_hash: String, candidate_hash: String, graph_hash: String, validation_id: String }`.
  - `CompatStatus`: `Compatible | Breaking | Unknown` (snake_case serde).
  - `EntityCompat`: `{ entity_id: String, name: String, kind: String, status: CompatStatus, reasons: Vec<String> }`.
  - `CompatReport`: `{ base_hash: String, candidate_hash: String, overall: CompatStatus, entities: Vec<EntityCompat> }`.
- Functions:
  - `validate_req_graph(graph: &RequirementGraph, snapshot: &Snapshot) -> Result<(), Diagnostic>`: rejects `schema != 1`, empty or duplicate requirement/decision IDs, empty `owner`, dangling `targets` (each must resolve to a function or type ID in `snapshot`), dangling `Decision.requirements`, dangling `Decision.supersedes`, and cycles in `supersedes`.
  - `impact_of_requirement(graph: &RequirementGraph, snapshot: &Snapshot, req_id: &str) -> Result<RequirementImpact, Diagnostic>`: validates graph, locates `req_id`, collects sorted `direct_targets`, transitive reverse dependents across `snapshot`, and sorted `governing_decisions` referencing `req_id`.
  - `governed_requirement_change(repo: &mut Repository, graph: &mut RequirementGraph, req_id: &str, new_statement: &str, decision: Decision, ops: Vec<EditOp>, approval: Option<Approval>, author: &str) -> Result<GovernedReqChangeReport, Diagnostic>`: requires `decision.requirements` to include `req_id`, requires `decision.approver` to be `Some(approver)` with `approver != author` (otherwise `approval_required` / `self_approval_forbidden`), validates and commits `ops` via strict `Transaction` on `repo` with `approval`, and updates `graph` (requirement `statement` + new `decision`) ONLY if commit succeeds (atomic rollback on any failure).
  - `check_compatibility(base: &Snapshot, candidate: &Snapshot) -> CompatReport`:
    - Removed function/type ID -> `Breaking` (`removed_entity`).
    - Renamed public symbol (same ID, different name) -> `Breaking` (`renamed_public_symbol`, also noting `id_preserved`).
    - Type `repr`/`l1` change or narrowed bounds -> `Breaking`; widened or unchanged bounds -> `Compatible`.
    - Function signature change (params/return) -> `Breaking` (`signature_changed`).
    - Contracts: identical -> `Compatible`; identical `requires` + strictly added `ensures` -> `Compatible` (`postcondition_strengthened`); identical `ensures` + strictly removed `requires` -> `Compatible` (`precondition_weakened`); removed `ensures` or added `requires` -> `Breaking`; other non-trivial contract edits -> `Unknown`.
    - Overall: `Breaking` if any entity is `Breaking`, else `Unknown` if any entity is `Unknown`, else `Compatible`.

### 18.3 Feasible proof certificates (`src/cert.rs`)

- Types (all deriving `Debug, Clone, PartialEq, Eq, Serialize, Deserialize`):
  - `CertKind`: `ExhaustiveFiniteDomain { domain_size: u64, checked_inputs: u64 } | IntervalSoundness | Unverified { reason: String }` (tagged/snake_case).
  - `ProofCertificate`: `{ schema: u32, certificate_id: String, snapshot_hash: String, function_id: String, entity_revision: String, obligation_id: String, obligation_kind: ObligationKind, formula_hash: String, verifier: String, status: Status, kind: CertKind, witness_digest: String }` (`schema == 1`).
  - `CertCheckResult`: `{ valid: bool, status: String, reason: Option<String> }` (`status` in `"VALID" | "STALE" | "TAMPERED" | "UNVERIFIED" | "FAILED"`).
- Functions:
  - `emit_certificates(snapshot: &Snapshot, function_id: &str, opts: &VerifyOptions) -> Result<Vec<ProofCertificate>, Diagnostic>`: runs `verify_function`, computes deterministic `witness_digest` (SHA-256 over `"verent:witness:1\0"` + canonical witness fields) and `certificate_id` (SHA-256 over `"verent:cert:1\0"` + canonical certificate fields excluding `certificate_id`); never marks `UNKNOWN` or `DISPROVED` obligations as `ExhaustiveFiniteDomain` or `VERIFIED`.
  - `verify_certificate(snapshot: &Snapshot, cert: &ProofCertificate) -> Result<CertCheckResult, Diagnostic>`: independently recomputes `certificate_id` (`TAMPERED` if mismatch), checks `snapshot_hash` / `entity_revision` / recomputed obligation `formula_hash` (`STALE` if mismatch), rejects `Unverified` or non-`VERIFIED` (`UNVERIFIED`), and independently re-verifies the obligation and `witness_digest` (`VALID` or `FAILED`).

### 18.4 Synthesis candidate ranking and verified optimisation (`src/synth.rs`)

- Types (all deriving `Debug, Clone, PartialEq, Serialize, Deserialize`):
  - `CandidateSpec`: `{ id: String, label: String, ops: Vec<EditOp> }`.
  - `CandidateMetrics`: `{ all_verified: bool, non_vacuous: bool, compatible: bool, certified_obligations: usize, total_obligations: usize, bench_inputs: usize, total_steps: u64, max_steps: u64, baseline_total_steps: u64, step_delta: i64, step_reduction_pct: f64, c11_differential_ok: Option<bool> }`.
  - `RankedCandidate`: `{ id: String, label: String, accepted: bool, rejection_reason: Option<String>, candidate_hash: Option<String>, metrics: CandidateMetrics, certificates: Vec<ProofCertificate> }`.
  - `SynthesisReport`: `{ base_hash: String, target_function: String, baseline_total_steps: u64, ranked: Vec<RankedCandidate>, winner_id: Option<String> }`.
- Functions:
  - `rank_candidates(base: &Snapshot, target_function: &str, candidates: &[CandidateSpec], bench_inputs: &[Vec<Value>], verify_opts: &VerifyOptions, check_c11: bool) -> Result<SynthesisReport, Diagnostic>`:
    - Measures `baseline_total_steps` on `base` over `bench_inputs`.
    - For each candidate: applies `ops` (`apply_edits`), runs `check_compatibility` (must not be `Breaking`), runs `verify_function` (all `VERIFIED`, `vacuous == false`), emits and verifies proof certificates (`emit_certificates` + `verify_certificate`, all `VALID`), checks exact value equivalence on every `bench_inputs` entry via `verent::execute`, and when `check_c11 == true` compiles and runs a differential C11 harness check via host `cc`.
    - Sorts deterministically: `accepted == true` first, then lowest `total_steps`, then lowest `max_steps`, then `id` lexicographically. Sets `winner_id` to top accepted candidate if any.

### 18.5 CLI and M10 acceptance gates

```sh
verent compat BASE.json CANDIDATE.json
verent certify SNAPSHOT.json MODULE.FUNCTION
verent verify-cert SNAPSHOT.json CERT.json
verent demo m10-pilot
```

`verent compat` prints the JSON `CompatReport` and exits `0` for valid snapshots (callers inspect `overall`). `verent certify` prints a JSON array of `ProofCertificate` records and exits `0`. `verent verify-cert` prints `CertCheckResult` and exits `0` iff `valid == true`.

1. Preserve all M1–M9 tests, hashes, schemas 1–4 and CLI behaviours unchanged.
2. `validate_req_graph`, `impact_of_requirement`, `governed_requirement_change` and `check_compatibility` satisfy all positive, negative, rollback and contract/bounds/signature/rename compatibility cases.
3. `emit_certificates` and `verify_certificate` produce deterministic finite-domain certificates, reject tampered (`TAMPERED`) and stale (`STALE`) certificates, and refuse to forge `Unverified` / L1 `UNKNOWN` obligations as `VALID`.
4. `rank_candidates` ranks an independently verified, compatible, certified, C11-differential-checked optimisation strictly ahead of the baseline with measured `step_reduction_pct > 0`, while rejecting faulty and contract-breaking candidates.
5. `verent demo m10-pilot` demonstrates both a governed requirement change across multiple functions and an independently verified optimisation with measured step reduction vs the previous version.
6. `cargo fmt --all -- --check`, `cargo build --offline --locked --all-targets`, `cargo clippy --offline --locked --all-targets -- -D warnings`, debug and release `cargo test --offline --locked` all pass. Stop after M10; do not commit without explicit approval.

## 19. Optional textual LLVM IR backend

### 19.1 Scope and compatibility

An optional textual LLVM IR backend (`src/backend_llvm.rs`) complements the C11 backend (`src/backend_c.rs`) with zero new Cargo dependencies. Program schemas 1–4, canonical bytes, hashes, `src/backend_c.rs`, and all 254 M1–M10/`H1` tests remain unchanged.

### 19.2 API and CLI

- Public API (re-exported in `src/lib.rs`):
  - `emit_llvm(snapshot: &Snapshot) -> Result<String, Diagnostic>`
  - `emit_llvm_harness(snapshot: &Snapshot, function: &str) -> Result<String, Diagnostic>`
- CLI:
  - `verent emit-llvm SNAPSHOT.json [--harness MODULE.FUNCTION]`
- `emit_llvm_harness` accepts scalar parameters only (returning `Diagnostic` code `"unsupported"` for L1 composite parameters, while printing L1 return values as JSON) and returns `"unknown_reference"` for unknown function targets.

### 19.3 IR contract and fault parity

- Uses modern opaque-pointer (`ptr`) textual LLVM IR validated by `llvm-as` and compilable with `clang -O1 -Wno-override-module` (tested against host LLVM `23.1.7`).
- Covers schemas 1–4 scalar and L1 constructs: `u8..u64`, `i8..i64`, `bool`, `unit`, checked `add`/`sub`/`mul`/`div`, explicit `widen`/`convert`, refinement bounds checks, `if`, short-circuit `&&`/`||`, acyclic calls, `record`, `array`, `enum`, exhaustive `match`, and bounded `for_range` with `invariant` and `loop_limit` (`MAX_LOOP_ITERS = 1_024`).
- Uses native LLVM overflow intrinsics (`@llvm.sadd.with.overflow.*`, `@llvm.ssub.with.overflow.*`, `@llvm.smul.with.overflow.*`, `@llvm.uadd.with.overflow.*`, `@llvm.usub.with.overflow.*`, `@llvm.umul.with.overflow.*`) rather than `__int128` extensions.
- Exports predictable C-linkable function names `@verent_fn_<sanitized_id>(ptr noalias %fault_slot, <params>...) -> <ret_ty>` with explicit fault codes written to `%fault_slot` (`0=ok`, `1=overflow`, `2=division_by_zero`, `3=conversion`, `4=refinement`, `5=out_of_bounds`, `6=invariant`, `7=loop_limit`), matching `verent::execute` and `src/backend_c.rs`.
- Uses `{ i32, <p0>, <p1>, ... }` struct layout for `Enum` (tag in field 0, optional payload slots following).
- Emits an explicit header comment listing `snapshot_hash` and all unverified target constraints (`wcet`, `stack_budget`, `mmio_memory_ordering`, `dma_aliasing`, `interrupt_latency`, target ABI/endianness).
- `emit_llvm_harness` prints JSON matching `emit_c_harness` (`{"value":...}` on stdout with exit `0`, `{"code":"...","function":"..."}` on stderr with exit `1`).
