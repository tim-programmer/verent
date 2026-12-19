# Verent M7 Paired Pilot Benchmark Report

> **Honesty Notice:** Scripted offline calibration runs measure real Verent engine behavior (context bytes, API calls, entity-scope diffs, round-trip integrity, stale-evidence rejection, counterexample replay), NOT live LLM task accuracy, real tokenizer counts, or human review time.

## 1. Experiment Overview

- **Total attempts:** 20
- **Matched pairs:** 10
- **Model ID(s):** `gemini-4-hydrogen-tiered-high`
- **Token count source(s):** `provider_reported`
- **Decision:** `EVALUATED EXTERNAL LOGS (REVIEW AGAINST M7 SCORECARD)`

## 2. Overall Arm Comparison (All Attempts)

| Metric | Text Arm | Semantic Arm | Semantic vs Text |
|---|---|---|---|
| Accepted attempts | 10/10 (100.0%) | 10/10 (100.0%) | - |
| Input bytes (median [min..max], IQR) | 8350.0 [6420..16967], IQR 3984.8 | 11961.5 [8396..15845], IQR 2248.8 | +43.3% |
| Est. combined I/O tokens (`(input+output).div_ceil(4)`) | 24332.5 [14195..62440], IQR 4661.0 | 38813.0 [21512..45059], IQR 10336.8 | +59.5% |
| Tool calls (median [min..max], IQR) | 7.5 [5..24], IQR 2.5 | 10.0 [6..13], IQR 3.8 | - |
| Unrelated entity edits | 0 (0.000/attempt) | 0 (0.000/attempt) | - |
| Round-trip integrity | 10/10 | 10/10 | - |
| Stale evidence rejected | 10/10 | 10/10 | - |
| Counterexample replay | 3/3 | 3/3 | - |
| Elapsed ms (median [min..max], IQR) | 17000.0 [13000..71000], IQR 9750.0 | 38500.0 [26000..48000], IQR 13000.0 | - |

## 3. Per-Variant Median Input Bytes

| Variant | Text Input Bytes | Semantic Input Bytes | Delta |
|---|---|---|---|
| `w1_add_contract_and_verify` | 10952 | 13019 | +18.9% |
| `w1_rename_preserving_id` | 6429 | 10626 | +65.3% |
| `w1_repair_const_zero` | 16967 | 15845 | -6.6% |
| `w1_repair_wrong_divisor` | 6420 | 8396 | +30.8% |
| `w2_rename_saturating` | 6579 | 10842 | +64.8% |
| `w2_repair_unchecked_add` | 8572 | 12642 | +47.5% |
| `w2_repair_wrapping_policy` | 6596 | 11281 | +71.0% |
| `w7_large_context_rename` | 11011 | 14289 | +29.8% |
| `w7_rename_shared_utility` | 9416 | 12658 | +34.4% |
| `w7_replace_utility_body` | 8128 | 10241 | +26.0% |

## 4. Failure-Mode Breakdown

No failures recorded across the scored attempts.

## 5. Unmeasured Aspects & Next Steps

- **Not measured in offline calibration:** live LLM task-completion accuracy, real model tokenizer counts, and human code-review latency.
- **Scoring live LLM trials:** export external paired JSONL logs matching `AttemptRecord` (`token_count_source: "provider_reported"` when real tokenizer counts are available) and run `verent bench summarize RUNS.jsonl --out-report REPORT.md`.
- **Sample count check:** scored 20 raw attempt record(s) across 10 matched pair(s).
