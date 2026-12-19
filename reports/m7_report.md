# Verent M7 Paired Pilot Benchmark Report

> **Honesty Notice:** Scripted offline calibration runs measure real Verent engine behavior (context bytes, API calls, entity-scope diffs, round-trip integrity, stale-evidence rejection, counterexample replay), NOT live LLM task accuracy, real tokenizer counts, or human review time.

## 1. Experiment Overview

- **Total attempts:** 60
- **Matched pairs:** 30
- **Model ID(s):** `scripted-reference-workflow`
- **Token count source(s):** `estimated_bytes_div_4`
- **Decision:** `HOLD ON M8 (HARNESS READY; LIVE LLM TRIAL REQUIRED)`

## 2. Overall Arm Comparison (All Attempts)

| Metric | Text Arm | Semantic Arm | Semantic vs Text |
|---|---|---|---|
| Accepted attempts | 30/30 (100.0%) | 30/30 (100.0%) | - |
| Input bytes (median [min..max], IQR) | 750.5 [574..4753], IQR 322.0 | 3326.0 [2762..4005], IQR 622.0 | +343.2% |
| Est. combined I/O tokens (`(input+output).div_ceil(4)`) | 359.5 [298..2344], IQR 161.0 | 921.0 [837..1123], IQR 147.0 | +156.2% |
| Tool calls (median [min..max], IQR) | 4.0 [4..5], IQR 1.0 | 6.0 [6..7], IQR 1.0 | - |
| Unrelated entity edits | 0 (0.000/attempt) | 0 (0.000/attempt) | - |
| Round-trip integrity | 30/30 | 30/30 | - |
| Stale evidence rejected | 30/30 | 30/30 | - |
| Counterexample replay | 9/9 | 9/9 | - |
| Elapsed ms (median [min..max], IQR) | 53.5 [3..297], IQR 278.8 | 54.5 [4..299], IQR 279.8 | - |

## 3. Per-Variant Median Input Bytes

| Variant | Text Input Bytes | Semantic Input Bytes | Delta |
|---|---|---|---|
| `w1_add_contract_and_verify` | 574 | 2991 | +421.1% |
| `w1_rename_preserving_id` | 700 | 3992 | +470.3% |
| `w1_repair_const_zero` | 709 | 3706 | +422.7% |
| `w1_repair_wrong_divisor` | 703 | 4005 | +469.7% |
| `w2_rename_saturating` | 784 | 3135 | +299.9% |
| `w2_repair_unchecked_add` | 740 | 2762 | +273.2% |
| `w2_repair_wrapping_policy` | 761 | 3084 | +305.3% |
| `w7_large_context_rename` | 4753 | 3363 | -29.2% |
| `w7_rename_shared_utility` | 1025 | 3319 | +223.8% |
| `w7_replace_utility_body` | 1029 | 3333 | +223.9% |

## 4. Failure-Mode Breakdown

No failures recorded across the scored attempts.

## 5. Unmeasured Aspects & Next Steps

- **Not measured in offline calibration:** live LLM task-completion accuracy, real model tokenizer counts, and human code-review latency.
- **Scoring live LLM trials:** export external paired JSONL logs matching `AttemptRecord` (`token_count_source: "provider_reported"` when real tokenizer counts are available) and run `verent bench summarize RUNS.jsonl --out-report REPORT.md`.
- **Sample count check:** scored 60 raw attempt record(s) across 30 matched pair(s).
