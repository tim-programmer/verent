# Verent M7 Paired Pilot Benchmark Report

> **Live LLM Trial Notice:** Token counts are provider-reported by the runner. Treat small sample sizes as directional pilot evidence; human code-review latency is not captured automatically.

## 1. Experiment Overview

- **Total attempts:** 22
- **Matched pairs:** 11
- **Model ID(s):** `gemini-4-hydrogen-tiered-high`
- **Token count source(s):** `provider_reported`
- **Decision:** `EVALUATED EXTERNAL LOGS (REVIEW AGAINST M7 SCORECARD)`

## 2. Overall Arm Comparison (All Attempts)

| Metric | Text Arm | Semantic Arm | Semantic vs Text |
|---|---|---|---|
| Accepted attempts | 11/11 (100.0%) | 11/11 (100.0%) | - |
| Input bytes (median [min..max], IQR) | 10230.0 [8017..21085], IQR 2928.0 | 17222.0 [15015..20384], IQR 2697.5 | +68.3% |
| Provider-reported tokens (in+out) | 23311.0 [19583..35169], IQR 4809.0 | 38766.0 [34354..46412], IQR 3218.0 | +66.3% |
| Tool calls (median [min..max], IQR) | 8.0 [6..10], IQR 2.5 | 10.0 [9..19], IQR 1.5 | - |
| Unrelated entity edits | 0 (0.000/attempt) | 0 (0.000/attempt) | - |
| Round-trip integrity | 11/11 | 11/11 | - |
| Stale evidence rejected | 11/11 | 11/11 | - |
| Counterexample replay | 3/3 | 3/3 | - |
| Elapsed ms (median [min..max], IQR) | 22000.0 [16000..30000], IQR 6000.0 | 34000.0 [26000..47000], IQR 5500.0 | - |

## 3. Per-Variant Median Input Bytes

| Variant | Text Input Bytes | Semantic Input Bytes | Delta |
|---|---|---|---|
| `w1_add_contract_and_verify` | 12707 | 20384 | +60.4% |
| `w1_rename_preserving_id` | 11370 | 15506 | +36.4% |
| `w1_repair_const_zero` | 10172 | 17842 | +75.4% |
| `w1_repair_wrong_divisor` | 9881 | 19172 | +94.0% |
| `w2_rename_saturating` | 10025 | 16222 | +61.8% |
| `w2_repair_unchecked_add` | 10230 | 19309 | +88.7% |
| `w2_repair_wrapping_policy` | 9861 | 17069 | +73.1% |
| `w7_large_context_rename` | 21085 | 17951 | -14.9% |
| `w7_rename_shared_utility` | 13055 | 17222 | +31.9% |
| `w7_replace_utility_body` | 8017 | 15015 | +87.3% |
| `w7_xlarge_267fn_rename` | 15817 | 15054 | -4.8% |

## 4. Failure-Mode Breakdown

No failures recorded across the scored attempts.

## 5. Unmeasured Aspects & Next Steps

- **Not measured in live LLM trial:** human code-review latency is not captured automatically by the harness; treat small sample sizes as directional pilot evidence.
- **Sample count check:** scored 22 raw attempt record(s) across 11 matched pair(s).
