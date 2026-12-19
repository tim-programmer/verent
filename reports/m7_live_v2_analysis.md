# Verent M7.1 Live LLM Re-Trial Analysis

Recorded 2026-12-19, Pacific/Auckland. Raw data: [m7_live_v2_raw.jsonl](m7_live_v2_raw.jsonl) · Auto-summary: [m7_live_v2_report.md](m7_live_v2_report.md) · Baseline M7 v1: [m7_live_analysis.md](m7_live_analysis.md).

> **Model & Scope Notice:** 22 live isolated Antigravity subagent runs (10 frozen variants + 267-function `w7_xlarge_267fn_rename`, × **1 pair** × 2 arms) executed on `gemini-4-hydrogen-tiered-high` with **real provider-reported uncached tokens** (`input_tokens + output_tokens`; cache-read tokens logged in `notes`). No Wave 1 sandbox relocation occurred in v2. Treat `pairs = 1` on a single model as **directional pilot evidence**.

## 1. Overall Results (M7.1 v2, n=11 pairs)

| Metric | Text Arm (n=11) | Semantic Arm (n=11) | Semantic vs Text |
|---|---|---|---|
| Accepted attempts | **11/11** (100.0%) | **11/11** (100.0%) | Equal |
| Unrelated entity edits | **0** | **0** | Equal |
| Round-trip / stale rejection / CE replay | **11/11 · 11/11 · 3/3** | **11/11 · 11/11 · 3/3** | Equal |
| Provider-reported tokens (median [min..max]) | **23,311.0** [19,583..35,169] | **38,766.0** [34,354..46,412] | **+66.3% worse** |
| Tool-output / context bytes (median [min..max]) | **10,230.0** [8,017..21,085] | **17,222.0** [15,015..20,384] | **+68.3% worse** |
| Tool calls (median [min..max]) | **8.0** [6..10] | **10.0** [9..19] | +2.0 calls |
| Wall time ms (median [min..max]) | **22,000** [16,000..30,000] | **34,000** [26,000..47,000] | **+54.5% slower** |
| Protocol checks (`cheat` / `outws`) | **0 violations** | **0 violations** | Clean |

## 2. Per-Variant Comparison (Input Bytes & Uncached Tokens)

| Variant | Text Bytes | Semantic Bytes | Bytes Δ | Text Tokens | Semantic Tokens | Text Retries | Semantic Retries |
|---|---:|---:|---:|---:|---:|---:|---:|
| `w1_repair_const_zero` | 10,172 | 17,842 | +75.4% | **22,362** | 37,259 | 0 | 1 |
| `w1_repair_wrong_divisor` | 9,881 | 19,172 | +94.0% | **19,583** | 40,001 | 0 | 1 |
| `w1_add_contract_and_verify` | 12,707 | 20,384 | +60.4% | **26,278** | 41,570 | 0 | 2 |
| `w1_rename_preserving_id` | 11,370 | 15,506 | +36.4% | **22,591** | 37,870 | 0 | 1 |
| `w2_repair_unchecked_add` | 10,230 | 19,309 | +88.7% | **22,967** | 39,506 | 0 | 1 |
| `w2_repair_wrapping_policy` | 9,861 | 17,069 | +73.1% | **23,311** | 46,412 | 0 | 1 |
| `w2_rename_saturating` | 10,025 | 16,222 | +61.8% | **23,600** | 36,654 | 0 | 1 |
| `w7_rename_shared_utility` | 13,055 | 17,222 | +31.9% | **28,964** | 38,251 | 0 | 2 |
| `w7_replace_utility_body` | 8,017 | 15,015 | +87.3% | **22,311** | 41,564 | 1 | 1 |
| `w7_large_context_rename` | 21,085 | **17,951** | **-14.9%** | **28,293** | 34,354 | 0 | 1 |
| `w7_xlarge_267fn_rename` | 15,817 | **15,054** | **-4.8%** | **35,169** | 38,766 | 0 | 1 |

## 3. Before (M7 v1) vs After (M7.1 v2)

- **Biggest clear win — `verent schema` on unfamiliar syntax:** `w1_repair_const_zero` [text] dropped from **62,440 → 22,362 tokens (-64.2%)**, **24 → 7 tool calls**, **71s → 21s**, and **4 → 0 retries**.
- **Compact `.vrn` edits worked cleanly on first use:** Every semantic run completed cleanly using `replace_body_vrn`, `replace_contracts_vrn`, or `rename` (`11/11` accepted, `0` unrelated edits).
- **Context-byte crossover confirmed on both multi-module W7 tasks:** Semantic beat Text on `input_bytes` for `w7_large_context_rename` (**-14.9%**) and `w7_xlarge_267fn_rename` (**-4.8%** — where Text used `grep`/`sed` rather than reading the entire 45.7 KB manifest + 15.3 KB `.vrn`).
- **Disclosed experimental confound in v2:** Unlike M7 v1, the M7.1 semantic prompt omitted `"api_version":1`. **All 11/11 semantic runs** hit `missing field api_version` on their very first `verent api` call (burning 1 extra round trip each; `verent schema` itself is `3,369 B`). That confound prevents treating the v1→v2 token delta on semantic runs as a clean apples-to-apples comparison.
- **Persistent structural friction:** Even after discounting that 1 extra `api_version` retry, assembling JSON envelopes (`api_version: 1`) + calling `inspect` for a hash + writing `ops.json` for `verent apply` creates more turn overhead than editing a text file directly with `edit_file` / `grep` / `sed`.

## 4. Explicit Decision (`D032`)

> **Decision: `DO NOT EXPAND TO M8 ON CURRENT JSON-ENVELOPE CLI ALONE — EVALUATE ONE-CALL SEMANTIC CLI VERBS OR KEEP DUAL TEXT+SEMANTIC SURFACE`.**

1. The **hybrid model** (`.vrn` syntax for humans & LLM authoring, backed by Verent's logical-ID semantic kernel, verifier, counterexample replay, and strict transactions) proved strong on both arms: **42/42 live attempts across v1+v2 passed 100%** with `0` unrelated edits, `100%` round-trip integrity, and `100%` stale-evidence rejection.
2. **H1 (JSON API beats text on tokens for LLM agents)** was **not supported** on either v1 or v2 at L0–267-function scales when Text agents have `grep`/`sed` and `verent schema`.
3. **Practical engineering takeaway:** keep `.vrn` as a first-class editing surface alongside the semantic kernel (not replaced by raw JSON AST envelopes). If pursuing semantic-arm token wins further, replace multi-step JSON envelope assembly with concise one-call CLI verbs (e.g., `verent rename`, `verent edit-body`, `verent edit-contracts`) and default `api_version` when unambiguous.
4. **Still unmeasured:** human review latency, `pairs = 3` multi-model replication (beyond `gemini-4-hydrogen-tiered-high`), and clean v2 re-run without the `api_version` prompt omission.
