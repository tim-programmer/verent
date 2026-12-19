# Verent

**Designed for machines. Readable by humans.**

Verent 0.1.0 · repository and CLI `verent` · source extension `.vrn`

Verent is a programming system for AI authors and human reviewers. Its Rust kernel works directly with a structured program. References use stable logical IDs so a caller can survive a callee rename without a source rewrite.

**M0 through M10 are accepted (complete M0–M10 roadmap, plus hardening pass `H1` and optional LLVM IR backend).** Verent includes the scalar and L1 semantic kernel (schemas 1–4: `record`, `array`, unified `enum`, exhaustive `match`, pure bounded `for_range` with invariants), reversible `.vrn` + manifest projection, bounded checked interpreter, `requires`/`ensures` verifier (`verent-exact:1` + pluggable `QF_BV` SMT-LIB 2 adapter, honest `UNKNOWN` for L1), compact semantic agent interface (`verent schema`, `api_version: 1`, `replace_body_vrn`/`replace_contracts_vrn`), in-memory transactional repository with governance and owner approvals, the §10.1 ADC vertical slice, the M7 paired benchmark harness + live trial reports, workloads W1–W10, sidecar effect/ownership checking, dual code-generation backends (checked C11 via `verent emit-c` and optional textual LLVM IR via `verent emit-llvm`), simulated metrology pilot (`verent demo m9-pilot`), requirement/decision graph & semantic compatibility (`verent compat`), feasible proof certificates (`verent certify`, `verent verify-cert`), and verified synthesis candidate ranking (`verent demo m10-pilot`). See [current results and limitations](docs/STATUS.md).

## 1. Build and test

Use Rust 1.72.1 or a compatible stable toolchain with Cargo. The first build needs the locked crates available in the Cargo cache or access to the registry. Run from the repository root.

```sh
cargo build --locked --all-targets
cargo test --locked
cargo run --locked -- --version
cargo run --locked -- demo add
```

With cached dependencies add `--offline` after the Cargo subcommand. Formatting and lint checks use `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`.

## 2. Round-trip a Verent program

From the repository root after building, try the checked-in [source](examples/add.vrn) and its [identity manifest](examples/add.manifest.json). This Bash example writes only to a new temporary directory.

```sh
work=$(mktemp -d)
./target/debug/verent import examples/add.vrn examples/add.manifest.json > "$work/original.json"
./target/debug/verent inspect "$work/original.json"
./target/debug/verent export "$work/original.json" "$work/add.vrn" "$work/ids.json"
./target/debug/verent import "$work/add.vrn" "$work/ids.json" > "$work/restored.json"
cmp "$work/original.json" "$work/restored.json"
```

A silent `cmp` with exit code zero means the snapshots are byte-identical. Inspection should show `fn_add` and a snapshot hash beginning `7411ee1a`. Export requires two new destination paths.

To try a rename in the same shell, change the function name and import with the same IDs.

```sh
sed 's/fn add(/fn sum(/' "$work/add.vrn" > "$work/sum.vrn"
./target/debug/verent import "$work/sum.vrn" "$work/ids.json" > "$work/renamed.json"
./target/debug/verent inspect "$work/renamed.json"
```

The name becomes `sum`, the ID remains `fn_add` and the hash starts with `9bc9f75c`. Keep source and manifest together for continued edits. Importing without a manifest starts a separate program with newly allocated local IDs. One unmatched name per owner and kind is treated as a rename. For several simultaneous renames, update the corresponding manifest names explicitly. The [source contract](docs/SPECIFICATION.md#10-human-readable-view-v1-m2) explains ambiguous cases. No source command executes the program.

## 3. Try the semantic model

After building, run `./target/debug/verent demo add` directly, or use `cargo run --locked --example add`. [add.vrn](examples/add.vrn) shows the canonical human-readable spelling. The demo reads no source file.

[The demo](examples/add/demo.rs) constructs this function as Rust records, resolves names and binding IDs, prints the representation, restores it, then renames the function in a detached copy.

```text
fn add(a: u32, b: u32) -> u32 {
    return a + b;
}
```

Compare the logical ID, function revision and snapshot hash before and after the rename. The original snapshot remains available. The example itself never executes addition. Use the separate `run` command to evaluate a snapshot with arithmetic checks.

For library use, pass a `Program` to `verent::Snapshot::accept` or bytes to `Snapshot::from_json`. Inspect the returned snapshot through `program()`, `resolve`, `revision`, `dependencies` and `dependents`. Persist `canonical_json()`. A rejected candidate returns a serializable `Diagnostic`.

## 4. Run a function

Use the built `verent` executable to import [ADC scaling](examples/adc.vrn) and [the sequence counter](examples/counter.vrn) as two independent programs. The interpreter uses the parameter types in each checked snapshot. Supply plain decimal arguments without type suffixes.

```sh
run_dir=$(mktemp -d)
./target/debug/verent import examples/adc.vrn > "$run_dir/adc.json"
./target/debug/verent run "$run_dir/adc.json" metrology.adc_to_mv 4095
./target/debug/verent import examples/counter.vrn > "$run_dir/counter.json"
./target/debug/verent run "$run_dir/counter.json" sequence.next_saturating 255
./target/debug/verent run "$run_dir/counter.json" sequence.next_wrapping 255
```

The ADC endpoint gives 3300 mV. At the counter limit, saturation produces 255 and the explicit wrap policy produces 0. Ordinary arithmetic checks overflow. For example, this command intentionally fails because the ADC input must be between 0 and 4095.

```sh
./target/debug/verent run "$run_dir/adc.json" metrology.adc_to_mv 4096
```

Success writes a typed JSON value and step count to stdout. Faults exit nonzero and write JSON to stderr. Supply `--steps N` after the qualified name to limit the entire call tree. The ADC example takes eight steps, so `--steps 7` stops it. A successful evaluation covers only that input. See the [execution rules](docs/SPECIFICATION.md#11-execution-and-safety-m3) for numeric behaviour and resource limits.

## 5. Verify contracts

Import [the verified ADC example](examples/adc_verified.vrn) and verify its safety, non-vacuity and postconditions.

```sh
verify_dir=$(mktemp -d)
./target/debug/verent import examples/adc_verified.vrn examples/adc_verified.manifest.json > "$verify_dir/adc_verified.json"
./target/debug/verent verify "$verify_dir/adc_verified.json" metrology.adc_to_mv > "$verify_dir/report.json"
./target/debug/verent check-evidence "$verify_dir/adc_verified.json" "$verify_dir/report.json"
```

`verent verify` writes a `VerifyReport` JSON document to stdout and exits 0 only when every obligation is `VERIFIED` and non-vacuous. Use `verent replay` to confirm a recorded counterexample against a snapshot, and pass `--solver PATH` or `--timeout-ms N` to configure an external SMT-LIB 2 solver. See the [contract and verifier rules](docs/SPECIFICATION.md#12-contracts-and-verifier-m4).

## 6. Query and edit semantically (W7)

Import [the multi-module W7 utility fixture](examples/w7_utility.vrn) with its [manifest](examples/w7_utility.manifest.json), then discover symbols via `verent api` without reading the `.vrn` file.

```sh
m5_dir=$(mktemp -d)
./target/debug/verent import examples/w7_utility.vrn examples/w7_utility.manifest.json > "$m5_dir/w7.json"
hash=$(./target/debug/verent inspect "$m5_dir/w7.json" | python3 -c "import json,sys; print(json.load(sys.stdin)['hash'])")
printf '{"api_version":1,"op":"list_symbols","snapshot":"%s","filter":{"kind":"function"}}\n' "$hash" \
  | ./target/debug/verent api "$m5_dir/w7.json" -
```

Use `describe`, `dependencies`, `get_context`, `impact` and `apply` in the same `api_version: 1` envelope (pass `"format":"compact"` on `describe`/`get_context` for concise `.vrn` views, or run `verent schema` to discover all operations and syntax), or run `verent apply SNAPSHOT.json OPERATIONS.json` to emit a validated candidate snapshot (including `replace_body_vrn` and `replace_contracts_vrn`). See the [M5 interface specification](docs/SPECIFICATION.md#13-semantic-agent-interface-m5) and [D031](docs/DECISIONS.md#d031--m71-semantic-api-ergonomics-and-compact-vrn-edit-surface).

## 7. Run the complete M0–M6 vertical slice

Run the 10-step ADC workflow from the [original design §10.1](docs/AI_NATIVE_LANGUAGE_SPEC_v0.1.md#101-first-vertical-slice-m0m6-demonstration) directly through the CLI:

```sh
cargo run --offline --locked -- demo adc-slice
```

This imports `examples/adc_verified.vrn`, queries its contract and types by ID, verifies the baseline, rejects and aborts a constant-zero draft (`4095 -> 0`, expected `3300`), commits the repaired implementation with regression tests, renames `adc_to_mv` to `sample_to_mv` with separate owner approval while preserving `fn_adc_to_mv`, exports `.vrn` + manifest, restores a fresh `Snapshot`, and reproduces all 8 `VERIFIED` obligations.

## 8. Run or summarize the M7 benchmark harness

Re-run the 60-attempt paired offline calibration or score external live-LLM JSONL logs:

```sh
cargo run --offline --locked -- bench summarize reports/m7_raw.jsonl
```

See [reports/m7_report.md](reports/m7_report.md) for the scripted offline calibration, [reports/m7_live_analysis.md](reports/m7_live_analysis.md) for the M7 live pilot, and [reports/m7_live_v2_analysis.md](reports/m7_live_v2_analysis.md) for the M7.1 live re-trial including the 267-function W7 scale fixture (`42/42` live runs accepted across v1+v2; M8 held pending authorization). Human review latency remains unmeasured.

## 9. Run L1 workloads (W3–W6)

All four L1 examples round-trip byte-for-byte with and without manifests: [W3 packet validation](examples/w3_packet.vrn), [W4 sample window](examples/w4_window.vrn), [W5 energy accumulator](examples/w5_energy.vrn), and [W6 firmware update state machine](examples/w6_fw_update.vrn).

```sh
l1_dir=$(mktemp -d)
./target/debug/verent import examples/w4_window.vrn examples/w4_window.manifest.json > "$l1_dir/w4.json"
./target/debug/verent run "$l1_dir/w4.json" window.window_sum 10 20 30 40
./target/debug/verent import examples/w6_fw_update.vrn examples/w6_fw_update.manifest.json > "$l1_dir/w6.json"
./target/debug/verent run "$l1_dir/w6.json" fw_update.step_code 0 0
```

See [SPECIFICATION §16](docs/SPECIFICATION.md#16-practical-language-subset-l1-m8) for schema-4 L1 syntax, bounds and honest `UNKNOWN` verification status.

## 10. Systems and embedded pilot (M9)

Run the simulated metrology + W10 ring-buffer pilot (effect-checked, fault-injecting `4096`, listing explicit `UNKNOWN` target constraints):

```sh
cargo run --offline --locked -- demo m9-pilot
```

Emit checked C11 (`-std=c11 -Wall -Wextra -Werror`) or optional textual LLVM IR (opaque `ptr`, native overflow intrinsics, `clang -O1 -Wno-override-module`) with an optional scalar JSON CLI harness:

```sh
m9_dir=$(mktemp -d)
./target/debug/verent import examples/adc_verified.vrn examples/adc_verified.manifest.json > "$m9_dir/adc.json"
./target/debug/verent emit-c "$m9_dir/adc.json" --harness metrology.adc_to_mv > "$m9_dir/adc.c"
cc -std=c11 -Wall -Wextra -Werror -O1 "$m9_dir/adc.c" -o "$m9_dir/adc_bin"
"$m9_dir/adc_bin" 4095
./target/debug/verent emit-llvm "$m9_dir/adc.json" --harness metrology.adc_to_mv > "$m9_dir/adc.ll"
clang -O1 -Wno-override-module "$m9_dir/adc.ll" -o "$m9_dir/adc_llvm_bin"
"$m9_dir/adc_llvm_bin" 4095
```

See [SPECIFICATION §17](docs/SPECIFICATION.md#17-systems-and-embedded-pilot-m9), [§19](docs/SPECIFICATION.md#19-optional-textual-llvm-ir-backend), [D034](docs/DECISIONS.md#d034--m9-effectsownership-model-c11-backend-and-simulated-metrology-pilot), and [D036](docs/DECISIONS.md#d036--dual-code-generation-backends-c11-and-optional-textual-llvm-ir).

## 11. Advanced AI-native tooling (M10)

Run the governed requirement-change and verified-optimisation pilot:

```sh
cargo run --offline --locked -- demo m10-pilot
```

Compare two snapshots for semantic compatibility or emit and independently check a proof certificate:

```sh
./target/debug/verent compat base.json candidate.json
./target/debug/verent certify adc.json metrology.adc_to_mv > certs.json
python3 -c "import json; print(json.dumps(json.load(open('certs.json'))[0], indent=2))" > cert0.json
./target/debug/verent verify-cert adc.json cert0.json
```

See [SPECIFICATION §18](docs/SPECIFICATION.md#18-advanced-ai-native-tooling-m10) and [D035](docs/DECISIONS.md#d035--m10-requirement-graph-compatibility-checks-proof-certificates-and-candidate-ranking).

## 12. Project memory

- [Specification and wire format](docs/SPECIFICATION.md)
- [Architecture and trust boundary](docs/ARCHITECTURE.md)
- [Design decisions](docs/DECISIONS.md)
- [Milestone roadmap](docs/ROADMAP.md)
- [Session status and evidence](docs/STATUS.md)
- [Original v0.1 design](docs/AI_NATIVE_LANGUAGE_SPEC_v0.1.md)
- [Agent workflow](AGENTS.md)
