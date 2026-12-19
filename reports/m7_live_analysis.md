# Verent M7 Live LLM Trial Analysis

Recorded 2026-12-19, Pacific/Auckland. Raw data: [m7_live_raw.jsonl](m7_live_raw.jsonl) · Auto-summary: [m7_live_report.md](m7_live_report.md).

> **Model & Scope Notice:** 20 live isolated Antigravity subagent runs (10 frozen variants × **1 pair** × 2 arms) executed on `gemini-4-hydrogen-tiered-high` (selected via Antigravity `flash` tier). Token counts are **real provider-reported tokens** (`input_tokens + output_tokens`, uncached; cache-read tokens are logged per row in `notes`). Because `pairs = 1` (below §7's planned `3` pairs per variant) and tokens include Antigravity system-prompt overhead (~7k/turn), treat these findings as **directional pilot evidence**, not statistically definitive proof.

## 1. Overall Results (Real Provider-Reported Tokens)

| Metric | Text Arm (n=10) | Semantic Arm (n=10) | Semantic vs Text |
|---|---|---|---|
| Accepted attempts | **10/10** (100.0%) | **10/10** (100.0%) | Equal |
| Unrelated entity edits | **0** | **0** | Equal |
| Round-trip integrity | **10/10** | **10/10** | Equal |
| Stale-evidence rejection | **10/10** | **10/10** | Equal |
| Counterexample replay | **3/3** | **3/3** | Equal |
| Uncached tokens (`in+out`, median [min..max]) | **24,332.5** [14,195..62,440] | **38,813.0** [21,512..45,059] | **+59.5% worse** |
| Tool-output / context bytes (median [min..max]) | **8,350.0** [6,420..16,967] | **11,961.5** [8,396..15,845] | **+43.3% worse** |
| Tool calls (median [min..max]) | **7.5** [5..24] | **10.0** [6..13] | +2.5 calls |
| Wall time ms (median [min..max]) | **17,000** [13,000..71,000] | **38,500** [26,000..48,000] | **+126.5% slower** |
| Syntax / API decode retries (runs affected) | **2/10** runs (5 errors) | **9/10** runs (20 errors) | **4× more errors** |
| Exceeded §7 32,000-token budget | **1/10** (`w1_repair_const_zero`) | **6/10** | Worse |

## 2. Per-Variant Comparison

| Variant | Text Tokens | Semantic Tokens | Winner | Text Retries | Semantic Retries |
|---|---|---|---|---|---|
| `w1_repair_const_zero` | 62,440 | **41,937** | **Semantic** (-32.8%) | 4 | 4 |
| `w1_repair_wrong_divisor` | **15,489** | 21,512 | Text | 0 | 0 |
| `w1_add_contract_and_verify` | **26,305** | 40,465 | Text | 0 | 3 |
| `w1_rename_preserving_id` | **14,195** | 27,182 | Text | 0 | 1 |
| `w2_repair_unchecked_add` | **29,405** | 43,317 | Text | 1 | 4 |
| `w2_repair_wrapping_policy` | **23,381** | 42,014 | Text | 0 | 3 |
| `w2_rename_saturating` | **23,901** | 37,161 | Text | 0 | 1 |
| `w7_rename_shared_utility` | **27,583** | 45,059 | Text | 0 | 1 |
| `w7_replace_utility_body` | **22,343** | 31,871 | Text | 0 | 1 |
| `w7_large_context_rename` | **24,764** | 31,587 | Text | 0 | 1 |

## 3. Root-Cause Findings (Why Text Beat Semantic 9–1)

1. **Undiscoverable JSON schemas caused 9/10 semantic runs to burn retries.**
   - Every single semantic run except `w1_repair_wrong_divisor` hit 1–4 `decode` errors guessing the exact `api_version: 1` envelope or `EditOp` / `Expr` / `Pred` variants.
   - In `w1_add_contract_and_verify`, the model intentionally sent `"unknown_expr"` and `"unknown_field"` just to read serde's error message enumerating valid `Pred` variants.
2. **Verbose JSON AST editing costs more turns and tokens than `.vrn` text — even on `w7_large_context_rename`.**
   - `program.vrn` for `w7_large_context_rename` was only `1,199` bytes (`program.manifest.json`: `3,418` bytes). The semantic arm's extra round trips (`inspect` → `list_symbols` → `describe` → `apply` → `verify`) plus retry overhead consumed `31,587` tokens vs `24,764` for Text.
3. **Both arms suffered unfamiliar Verent syntax guesses.**
   - On `w1_repair_const_zero`, Text burned 4 retries guessing `sample as u32` and `u32(sample)` before finding `widen<u32>(sample)`. Both arms also occasionally passed `0u8` / `255u8` to `verent run` (which requires unsuffixed decimals).
4. **Honest methodological caveats.**
   - Wave 1 (the 4 `W1` variants) initially received parent-scratch paths hidden by the subagent sandbox and were relocated to `/tmp/verent_m7_live/`. Scored counts exclude pre-relocation probes (raw totals are preserved in `m7_live_raw.jsonl` `notes`).
   - `w7_large_context_rename` (16 extra helper functions, 1.2 KB `.vrn`) is still too small to showcase O1 context savings over multi-thousand-line repositories.
   - `pairs = 1` on a single model (`gemini-4-hydrogen-tiered-high`); human review time was **not measured**.
   - All 20 subagents passed protocol checks (`cheat=False`, `outws=False`).
   - Note: `verent bench summarize` prints its default offline-calibration banner in [m7_live_report.md](m7_live_report.md) even when `token_count_source` is `provider_reported`.

## 4. Explicit M7 Decision

> **Decision: `REDESIGN SEMANTIC API SURFACE BEFORE M8` (do NOT expand to L1/M8 yet).**

The **semantic kernel, verification engine, counterexample replay, governance, and round-trip guarantees** performed flawlessly (`10/10` accepted, `0` unrelated edits, `100%` stale rejection). However, the hypothesis **H1 (semantic queries/edits reduce tokens vs text)** was **falsified** on the current raw-JSON API surface at L0 repository sizes (`+59.5%` tokens, `+126.5%` latency, `9/10` runs hitting schema-discovery retries).

### Recommended Redesign Before Proceeding to M8 (or Re-Running M7 at `pairs = 3`)
1. **Add compact `.vrn` body/contract views and edits inside `verent api` / `EditOp`** (e.g., `replace_body_vrn`, `replace_contracts_vrn`, and compact rendered text inside `get_context`), keeping IDs and structured authority underneath.
2. **Add `verent schema` / `op: "schema"`** so agents can discover exact closed schemas in one call instead of probing serde errors.
3. **Allow `verent api` to accept a module/function name or ID** directly without a separate `inspect` hash step when exploring read-only, while keeping hash pinning for commits/mutations.
4. **Add a much larger W7 scale variant** (e.g., 200+ functions across 20 modules, ~50 KB `.vrn`) to measure where local context extraction genuinely overtakes full-file reads.
5. **Update `format_markdown_report`** so `provider_reported` runs do not display the `"Scripted offline calibration"` notice banner.
