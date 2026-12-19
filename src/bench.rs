//! Deterministic paired benchmark harness and offline report generator (M7).
//!
//! Scripted runs exercise the real Verent engine across 10 frozen task variants
//! (`benchmarks/m7_variants.json`) and separated hidden oracles
//! (`benchmarks/oracles/m7_oracles.json`). Scripted runs are explicitly labeled
//! `scripted-reference-workflow` with byte-derived token estimates; external
//! live-LLM JSONL runs can be scored through `summarize_attempts` and
//! `verent bench summarize`.

use crate::api::handle_api_json;
use crate::edit::{apply_edits, EditOp};
use crate::evaluator::{execute, Value, MAX_STEPS};
use crate::model::{Binding, Diagnostic, Expr, Op, Pred, Primitive, Stmt, TypeRef};
use crate::snapshot::Snapshot;
use crate::text::{export_source, import_source};
use crate::verify::{
    check_evidence, replay_counterexample, verify_function, Status, VerifyOptions,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

const VARIANTS_JSON: &str = include_str!("../benchmarks/m7_variants.json");
const ORACLES_JSON: &str = include_str!("../benchmarks/oracles/m7_oracles.json");

const ADC_VRN: &str = include_str!("../examples/adc.vrn");
const ADC_MANIFEST: &[u8] = include_bytes!("../examples/adc.manifest.json");
const ADC_VERIFIED_VRN: &str = include_str!("../examples/adc_verified.vrn");
const ADC_VERIFIED_MANIFEST: &[u8] = include_bytes!("../examples/adc_verified.manifest.json");
const COUNTER_VRN: &str = include_str!("../examples/counter.vrn");
const COUNTER_MANIFEST: &[u8] = include_bytes!("../examples/counter.manifest.json");
const W7_VRN: &str = include_str!("../examples/w7_utility.vrn");
const W7_MANIFEST: &[u8] = include_bytes!("../examples/w7_utility.manifest.json");

pub const SCRIPTED_MODEL_ID: &str = "scripted-reference-workflow";
pub const EST_TOKEN_SOURCE: &str = "estimated_bytes_div_4";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    Text,
    Semantic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureMode {
    InvalidEdit,
    VerificationFailed,
    OracleFailed,
    BudgetExceeded,
    ToolError,
}

impl FailureMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::InvalidEdit => "invalid_edit",
            Self::VerificationFailed => "verification_failed",
            Self::OracleFailed => "oracle_failed",
            Self::BudgetExceeded => "budget_exceeded",
            Self::ToolError => "tool_error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptRecord {
    pub variant_id: String,
    pub task: String,
    pub arm: Arm,
    pub pair_index: usize,
    pub seed: u64,
    pub model_id: String,
    pub token_count_source: String,
    pub input_bytes: usize,
    pub output_bytes: usize,
    pub est_tokens: usize,
    pub tool_calls: usize,
    pub changed_entities: Vec<String>,
    pub unrelated_edits: usize,
    pub oracle_passed: bool,
    pub round_trip_ok: bool,
    pub stale_rejected: bool,
    pub counterexample_replayed: Option<bool>,
    pub elapsed_ms: u64,
    pub failure_mode: Option<FailureMode>,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DistributionStats {
    pub min: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub iqr: f64,
    pub max: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArmStats {
    pub arm: Arm,
    pub total_attempts: usize,
    pub accepted_attempts: usize,
    pub accepted_rate: f64,
    pub input_bytes: DistributionStats,
    pub est_tokens: DistributionStats,
    pub tool_calls: DistributionStats,
    pub unrelated_edits_total: usize,
    pub unrelated_edits_rate: f64,
    pub elapsed_ms: DistributionStats,
    pub round_trip_ok_count: usize,
    pub round_trip_total: usize,
    pub stale_rejected_count: usize,
    pub stale_total: usize,
    pub counterexample_replayed_count: usize,
    pub counterexample_total: usize,
    pub failures: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkSummary {
    pub schema: u32,
    pub total_attempts: usize,
    pub pairs_detected: usize,
    pub text: ArmStats,
    pub semantic: ArmStats,
    pub semantic_vs_text_median_input_byte_delta_pct: Option<f64>,
    pub semantic_vs_text_median_token_delta_pct: Option<f64>,
    pub per_variant_input_bytes: BTreeMap<String, (usize, usize)>,
    pub decision: String,
    pub caveat: String,
}

#[derive(Deserialize)]
struct VariantsFile {
    base_seeds: Vec<u64>,
    variants: Vec<VariantSpec>,
}

#[derive(Clone, Deserialize)]
struct VariantSpec {
    id: String,
    task: String,
    brief: String,
    authorized_entities: Vec<String>,
}

#[derive(Deserialize)]
struct OraclesFile {
    oracles: Vec<OracleSpec>,
}

#[derive(Clone, Deserialize)]
struct OracleSpec {
    variant_id: String,
    kind: String,
    function_id: String,
    expected_name: String,
    #[serde(default)]
    require_verified: bool,
    #[serde(default)]
    policy: Option<String>,
    #[serde(default)]
    unchanged_caller_ids: Vec<String>,
    #[serde(default)]
    expects_counterexample_replay: bool,
}

pub fn run_pilot_benchmark(pairs: usize) -> Result<Vec<AttemptRecord>, Diagnostic> {
    let variants_file: VariantsFile = serde_json::from_str(VARIANTS_JSON)
        .map_err(|e| Diagnostic::new("decode", "/variants", e.to_string(), None))?;
    let oracles_file: OraclesFile = serde_json::from_str(ORACLES_JSON)
        .map_err(|e| Diagnostic::new("decode", "/oracles", e.to_string(), None))?;

    let oracle_map: BTreeMap<_, _> = oracles_file
        .oracles
        .into_iter()
        .map(|o| (o.variant_id.clone(), o))
        .collect();

    let mut records = Vec::with_capacity(variants_file.variants.len() * pairs * 2);
    for pair_index in 0..pairs {
        let seed = variants_file
            .base_seeds
            .get(pair_index)
            .copied()
            .unwrap_or(1001 * (pair_index as u64 + 1));
        for variant in &variants_file.variants {
            let oracle = oracle_map.get(&variant.id).ok_or_else(|| {
                Diagnostic::new(
                    "unknown_reference",
                    "/oracles",
                    format!("missing oracle for variant {}", variant.id),
                    None,
                )
            })?;
            records.push(run_single_attempt(
                variant,
                oracle,
                Arm::Text,
                pair_index,
                seed,
            )?);
            records.push(run_single_attempt(
                variant,
                oracle,
                Arm::Semantic,
                pair_index,
                seed,
            )?);
        }
    }
    Ok(records)
}

pub fn summarize_attempts(attempts: &[AttemptRecord]) -> BenchmarkSummary {
    let text_attempts: Vec<&AttemptRecord> =
        attempts.iter().filter(|a| a.arm == Arm::Text).collect();
    let semantic_attempts: Vec<&AttemptRecord> =
        attempts.iter().filter(|a| a.arm == Arm::Semantic).collect();

    let text = compute_arm_stats(Arm::Text, &text_attempts);
    let semantic = compute_arm_stats(Arm::Semantic, &semantic_attempts);

    let text_pairs: BTreeSet<(&str, usize)> = text_attempts
        .iter()
        .map(|a| (a.variant_id.as_str(), a.pair_index))
        .collect();
    let semantic_pairs: BTreeSet<(&str, usize)> = semantic_attempts
        .iter()
        .map(|a| (a.variant_id.as_str(), a.pair_index))
        .collect();
    let pairs_detected = text_pairs.intersection(&semantic_pairs).count();

    let byte_delta_pct = if text.input_bytes.median > 0.0 {
        Some(
            ((semantic.input_bytes.median - text.input_bytes.median) / text.input_bytes.median)
                * 100.0,
        )
    } else {
        None
    };
    let token_delta_pct = if text.est_tokens.median > 0.0 {
        Some(
            ((semantic.est_tokens.median - text.est_tokens.median) / text.est_tokens.median)
                * 100.0,
        )
    } else {
        None
    };

    let mut by_variant: BTreeMap<String, (Vec<f64>, Vec<f64>)> = BTreeMap::new();
    for a in attempts {
        let entry = by_variant.entry(a.variant_id.clone()).or_default();
        match a.arm {
            Arm::Text => entry.0.push(a.input_bytes as f64),
            Arm::Semantic => entry.1.push(a.input_bytes as f64),
        }
    }
    let per_variant_input_bytes = by_variant
        .into_iter()
        .map(|(k, (t_vals, s_vals))| {
            let t_med = distribution(&t_vals).median.round() as usize;
            let s_med = distribution(&s_vals).median.round() as usize;
            (k, (t_med, s_med))
        })
        .collect();

    let only_scripted =
        !attempts.is_empty() && attempts.iter().all(|a| a.model_id == SCRIPTED_MODEL_ID);
    let decision = if only_scripted {
        "HOLD ON M8 (HARNESS READY; LIVE LLM TRIAL REQUIRED)".to_owned()
    } else {
        "EVALUATED EXTERNAL LOGS (REVIEW AGAINST M7 SCORECARD)".to_owned()
    };
    let caveat = "Scripted offline calibration runs measure real Verent engine behavior (context bytes, API calls, entity-scope diffs, round-trip integrity, stale-evidence rejection, counterexample replay), NOT live LLM task accuracy, real tokenizer counts, or human review time.".to_owned();

    BenchmarkSummary {
        schema: 1,
        total_attempts: attempts.len(),
        pairs_detected,
        text,
        semantic,
        semantic_vs_text_median_input_byte_delta_pct: byte_delta_pct,
        semantic_vs_text_median_token_delta_pct: token_delta_pct,
        per_variant_input_bytes,
        decision,
        caveat,
    }
}

pub fn format_markdown_report(summary: &BenchmarkSummary, attempts: &[AttemptRecord]) -> String {
    let all_provider_reported = !attempts.is_empty()
        && attempts
            .iter()
            .all(|a| a.token_count_source == "provider_reported");

    let mut out = String::new();
    out.push_str("# Verent M7 Paired Pilot Benchmark Report\n\n");
    if all_provider_reported {
        out.push_str("> **Live LLM Trial Notice:** Token counts are provider-reported by the runner. Treat small sample sizes as directional pilot evidence; human code-review latency is not captured automatically.\n\n");
    } else {
        out.push_str("> **Honesty Notice:** ");
        out.push_str(&summary.caveat);
        out.push_str("\n\n");
    }

    let model_ids: BTreeSet<&str> = attempts.iter().map(|a| a.model_id.as_str()).collect();
    let token_sources: BTreeSet<&str> = attempts
        .iter()
        .map(|a| a.token_count_source.as_str())
        .collect();
    let format_set = |set: BTreeSet<&str>| -> String {
        if set.is_empty() {
            "none".into()
        } else {
            set.into_iter()
                .map(|s| format!("`{s}`"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };

    let _ = writeln!(out, "## 1. Experiment Overview\n");
    let _ = writeln!(out, "- **Total attempts:** {}", summary.total_attempts);
    let _ = writeln!(out, "- **Matched pairs:** {}", summary.pairs_detected);
    let _ = writeln!(out, "- **Model ID(s):** {}", format_set(model_ids));
    let _ = writeln!(
        out,
        "- **Token count source(s):** {}",
        format_set(token_sources)
    );
    let _ = writeln!(out, "- **Decision:** `{}`\n", summary.decision);

    let _ = writeln!(out, "## 2. Overall Arm Comparison (All Attempts)\n");
    let _ = writeln!(
        out,
        "| Metric | Text Arm | Semantic Arm | Semantic vs Text |"
    );
    let _ = writeln!(out, "|---|---|---|---|");
    let t = &summary.text;
    let s = &summary.semantic;
    let byte_delta = summary
        .semantic_vs_text_median_input_byte_delta_pct
        .map(|d| format!("{d:+.1}%"))
        .unwrap_or_else(|| "n/a".into());
    let tok_delta = summary
        .semantic_vs_text_median_token_delta_pct
        .map(|d| format!("{d:+.1}%"))
        .unwrap_or_else(|| "n/a".into());
    let _ = writeln!(
        out,
        "| Accepted attempts | {}/{} ({:.1}%) | {}/{} ({:.1}%) | - |",
        t.accepted_attempts,
        t.total_attempts,
        t.accepted_rate * 100.0,
        s.accepted_attempts,
        s.total_attempts,
        s.accepted_rate * 100.0
    );
    let _ = writeln!(
        out,
        "| Input bytes (median [min..max], IQR) | {:.1} [{:.0}..{:.0}], IQR {:.1} | {:.1} [{:.0}..{:.0}], IQR {:.1} | {} |",
        t.input_bytes.median,
        t.input_bytes.min,
        t.input_bytes.max,
        t.input_bytes.iqr,
        s.input_bytes.median,
        s.input_bytes.min,
        s.input_bytes.max,
        s.input_bytes.iqr,
        byte_delta
    );
    let token_label = if all_provider_reported {
        "Provider-reported tokens (in+out)"
    } else {
        "Est. combined I/O tokens (`(input+output).div_ceil(4)`)"
    };
    let _ = writeln!(
        out,
        "| {} | {:.1} [{:.0}..{:.0}], IQR {:.1} | {:.1} [{:.0}..{:.0}], IQR {:.1} | {} |",
        token_label,
        t.est_tokens.median,
        t.est_tokens.min,
        t.est_tokens.max,
        t.est_tokens.iqr,
        s.est_tokens.median,
        s.est_tokens.min,
        s.est_tokens.max,
        s.est_tokens.iqr,
        tok_delta
    );
    let _ = writeln!(
        out,
        "| Tool calls (median [min..max], IQR) | {:.1} [{:.0}..{:.0}], IQR {:.1} | {:.1} [{:.0}..{:.0}], IQR {:.1} | - |",
        t.tool_calls.median,
        t.tool_calls.min,
        t.tool_calls.max,
        t.tool_calls.iqr,
        s.tool_calls.median,
        s.tool_calls.min,
        s.tool_calls.max,
        s.tool_calls.iqr
    );
    let _ = writeln!(
        out,
        "| Unrelated entity edits | {} ({:.3}/attempt) | {} ({:.3}/attempt) | - |",
        t.unrelated_edits_total,
        t.unrelated_edits_rate,
        s.unrelated_edits_total,
        s.unrelated_edits_rate
    );
    let _ = writeln!(
        out,
        "| Round-trip integrity | {}/{} | {}/{} | - |",
        t.round_trip_ok_count, t.round_trip_total, s.round_trip_ok_count, s.round_trip_total
    );
    let _ = writeln!(
        out,
        "| Stale evidence rejected | {}/{} | {}/{} | - |",
        t.stale_rejected_count, t.stale_total, s.stale_rejected_count, s.stale_total
    );
    let _ = writeln!(
        out,
        "| Counterexample replay | {}/{} | {}/{} | - |",
        t.counterexample_replayed_count,
        t.counterexample_total,
        s.counterexample_replayed_count,
        s.counterexample_total
    );
    let _ = writeln!(
        out,
        "| Elapsed ms (median [min..max], IQR) | {:.1} [{:.0}..{:.0}], IQR {:.1} | {:.1} [{:.0}..{:.0}], IQR {:.1} | - |\n",
        t.elapsed_ms.median,
        t.elapsed_ms.min,
        t.elapsed_ms.max,
        t.elapsed_ms.iqr,
        s.elapsed_ms.median,
        s.elapsed_ms.min,
        s.elapsed_ms.max,
        s.elapsed_ms.iqr
    );

    let _ = writeln!(out, "## 3. Per-Variant Median Input Bytes\n");
    let _ = writeln!(
        out,
        "| Variant | Text Input Bytes | Semantic Input Bytes | Delta |"
    );
    let _ = writeln!(out, "|---|---|---|---|");
    for (variant_id, (tb, sb)) in &summary.per_variant_input_bytes {
        let delta = if *tb > 0 {
            format!("{:+.1}%", ((*sb as f64 - *tb as f64) / *tb as f64) * 100.0)
        } else {
            "n/a".into()
        };
        let _ = writeln!(out, "| `{variant_id}` | {tb} | {sb} | {delta} |");
    }
    out.push('\n');

    let _ = writeln!(out, "## 4. Failure-Mode Breakdown\n");
    if t.failures.is_empty() && s.failures.is_empty() {
        out.push_str("No failures recorded across the scored attempts.\n\n");
    } else {
        let mut keys = BTreeSet::new();
        keys.extend(t.failures.keys().cloned());
        keys.extend(s.failures.keys().cloned());
        let _ = writeln!(out, "| Failure Mode | Text | Semantic |");
        let _ = writeln!(out, "|---|---|---|");
        for key in keys {
            let tc = t.failures.get(&key).copied().unwrap_or(0);
            let sc = s.failures.get(&key).copied().unwrap_or(0);
            let _ = writeln!(out, "| `{key}` | {tc} | {sc} |");
        }
        out.push('\n');
    }

    let _ = writeln!(out, "## 5. Unmeasured Aspects & Next Steps\n");
    if all_provider_reported {
        let _ = writeln!(
            out,
            "- **Not measured in live LLM trial:** human code-review latency is not captured automatically by the harness; treat small sample sizes as directional pilot evidence."
        );
    } else {
        let _ = writeln!(
            out,
            "- **Not measured in offline calibration:** live LLM task-completion accuracy, real model tokenizer counts, and human code-review latency."
        );
        let _ = writeln!(
            out,
            "- **Scoring live LLM trials:** export external paired JSONL logs matching `AttemptRecord` (`token_count_source: \"provider_reported\"` when real tokenizer counts are available) and run `verent bench summarize RUNS.jsonl --out-report REPORT.md`."
        );
    }
    let _ = writeln!(
        out,
        "- **Sample count check:** scored {} raw attempt record(s) across {} matched pair(s).",
        attempts.len(),
        summary.pairs_detected
    );
    out
}

pub fn write_w7_scale_fixture(out_dir: &Path) -> Result<serde_json::Value, Diagnostic> {
    let base = import_source(W7_VRN, Some(W7_MANIFEST))?;
    let snap = append_helper_modules(&base, 22, 12)?;
    let (vrn, manifest) = export_source(&snap)?;
    let snap_bytes = snap.canonical_json();

    std::fs::create_dir_all(out_dir)
        .map_err(|e| Diagnostic::new("io", &out_dir.display().to_string(), e.to_string(), None))?;
    let snap_path = out_dir.join("snapshot.json");
    let vrn_path = out_dir.join("program.vrn");
    let man_path = out_dir.join("program.manifest.json");
    std::fs::write(&snap_path, &snap_bytes).map_err(|e| {
        Diagnostic::new("io", &snap_path.display().to_string(), e.to_string(), None)
    })?;
    std::fs::write(&vrn_path, vrn.as_bytes())
        .map_err(|e| Diagnostic::new("io", &vrn_path.display().to_string(), e.to_string(), None))?;
    std::fs::write(&man_path, &manifest)
        .map_err(|e| Diagnostic::new("io", &man_path.display().to_string(), e.to_string(), None))?;

    Ok(serde_json::json!({
        "modules": snap.program().modules.len(),
        "functions": snap.program().functions.len(),
        "vrn_bytes": vrn.len(),
        "manifest_bytes": manifest.len(),
        "snapshot_bytes": snap_bytes.len(),
        "hash": snap.hash(),
    }))
}

fn append_helper_modules(
    base: &Snapshot,
    num_modules: usize,
    fns_per_module: usize,
) -> Result<Snapshot, Diagnostic> {
    let mut ops = Vec::with_capacity(num_modules * (fns_per_module + 1));
    for m in 0..num_modules {
        let mod_id = format!("mod_helper_{m:02}");
        ops.push(EditOp::CreateModule {
            id: mod_id.clone(),
            name: format!("helper_{m:02}"),
            imports: vec![],
        });
        for f in 0..fns_per_module {
            let fn_id = format!("fn_helper_{m:02}_{f:02}");
            let arg_id = format!("arg_helper_{m:02}_{f:02}");
            ops.push(EditOp::CreateFunction {
                id: fn_id,
                module: mod_id.clone(),
                name: format!("util_{m:02}_{f:02}"),
                params: vec![Binding {
                    id: arg_id.clone(),
                    name: "v".into(),
                    ty: TypeRef::Primitive(Primitive::U16),
                }],
                result: TypeRef::Primitive(Primitive::U16),
                body: vec![Stmt::Return(Expr::Binary {
                    op: Op::Div,
                    left: Box::new(Expr::Read(arg_id)),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U16,
                        value: format!("{}", f + 2),
                    }),
                })],
                requires: vec![],
                ensures: vec![],
            });
        }
    }
    apply_edits(base, &ops)
}

pub fn write_jsonl(path: &Path, attempts: &[AttemptRecord]) -> Result<(), Diagnostic> {
    let file = File::create(path)
        .map_err(|e| Diagnostic::new("io", &path.display().to_string(), e.to_string(), None))?;
    let mut writer = BufWriter::new(file);
    for rec in attempts {
        serde_json::to_writer(&mut writer, rec)
            .map_err(|e| Diagnostic::new("encode", "/", e.to_string(), None))?;
        writer
            .write_all(b"\n")
            .map_err(|e| Diagnostic::new("io", &path.display().to_string(), e.to_string(), None))?;
    }
    writer
        .flush()
        .map_err(|e| Diagnostic::new("io", &path.display().to_string(), e.to_string(), None))
}

pub fn read_jsonl(path: &Path) -> Result<Vec<AttemptRecord>, Diagnostic> {
    let file = File::open(path)
        .map_err(|e| Diagnostic::new("io", &path.display().to_string(), e.to_string(), None))?;
    let reader = BufReader::new(file);
    let mut records = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line
            .map_err(|e| Diagnostic::new("io", &path.display().to_string(), e.to_string(), None))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: AttemptRecord = serde_json::from_str(trimmed).map_err(|e| {
            Diagnostic::new(
                "decode",
                &format!("/lines/{}", idx + 1),
                format!("invalid AttemptRecord JSON on line {}: {e}", idx + 1),
                None,
            )
        })?;
        records.push(rec);
    }
    Ok(records)
}

fn compute_arm_stats(arm: Arm, records: &[&AttemptRecord]) -> ArmStats {
    let total_attempts = records.len();
    let accepted_attempts = records
        .iter()
        .filter(|r| {
            r.failure_mode.is_none() && r.oracle_passed && r.round_trip_ok && r.stale_rejected
        })
        .count();
    let accepted_rate = if total_attempts > 0 {
        accepted_attempts as f64 / total_attempts as f64
    } else {
        0.0
    };

    let input_bytes_vals: Vec<f64> = records.iter().map(|r| r.input_bytes as f64).collect();
    let est_tokens_vals: Vec<f64> = records.iter().map(|r| r.est_tokens as f64).collect();
    let tool_calls_vals: Vec<f64> = records.iter().map(|r| r.tool_calls as f64).collect();
    let elapsed_vals: Vec<f64> = records.iter().map(|r| r.elapsed_ms as f64).collect();

    let unrelated_edits_total: usize = records.iter().map(|r| r.unrelated_edits).sum();
    let unrelated_edits_rate = if total_attempts > 0 {
        unrelated_edits_total as f64 / total_attempts as f64
    } else {
        0.0
    };

    let round_trip_ok_count = records.iter().filter(|r| r.round_trip_ok).count();
    let stale_rejected_count = records.iter().filter(|r| r.stale_rejected).count();
    let ce_records: Vec<bool> = records
        .iter()
        .filter_map(|r| r.counterexample_replayed)
        .collect();
    let counterexample_replayed_count = ce_records.iter().filter(|&&b| b).count();

    let mut failures = BTreeMap::new();
    for r in records {
        if let Some(mode) = r.failure_mode {
            *failures.entry(mode.as_str().to_owned()).or_insert(0) += 1;
        }
    }

    ArmStats {
        arm,
        total_attempts,
        accepted_attempts,
        accepted_rate,
        input_bytes: distribution(&input_bytes_vals),
        est_tokens: distribution(&est_tokens_vals),
        tool_calls: distribution(&tool_calls_vals),
        unrelated_edits_total,
        unrelated_edits_rate,
        elapsed_ms: distribution(&elapsed_vals),
        round_trip_ok_count,
        round_trip_total: total_attempts,
        stale_rejected_count,
        stale_total: total_attempts,
        counterexample_replayed_count,
        counterexample_total: ce_records.len(),
        failures,
    }
}

/// Computes order statistics (`min`, `p25`, `median`, `p75`, `iqr`, `max`) using
/// sorted linear interpolation between adjacent order statistics (`pos = p * (n - 1)`),
/// which averages the two middle elements for even `n` at `p = 0.5`.
fn distribution(values: &[f64]) -> DistributionStats {
    if values.is_empty() {
        return DistributionStats {
            min: 0.0,
            p25: 0.0,
            median: 0.0,
            p75: 0.0,
            iqr: 0.0,
            max: 0.0,
        };
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let min = sorted[0];
    let max = *sorted.last().expect("non-empty");
    let p25 = percentile(&sorted, 0.25);
    let median = percentile(&sorted, 0.5);
    let p75 = percentile(&sorted, 0.75);
    DistributionStats {
        min,
        p25,
        median,
        p75,
        iqr: p75 - p25,
        max,
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let pos = p * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

fn run_single_attempt(
    variant: &VariantSpec,
    oracle: &OracleSpec,
    arm: Arm,
    pair_index: usize,
    seed: u64,
) -> Result<AttemptRecord, Diagnostic> {
    let started = Instant::now();
    let base = build_base_snapshot(&variant.id)?;
    let opts = VerifyOptions::default();

    let base_report = verify_function(&base, &oracle.function_id, &opts)?;
    let base_evidence = &base_report.obligations[0];

    let counterexample_replayed = if oracle.expects_counterexample_replay {
        let ce = base_report
            .obligations
            .iter()
            .find_map(|o| o.counterexample.as_ref());
        match ce {
            Some(ce) => Some(replay_counterexample(&base, ce)?),
            None => Some(false),
        }
    } else {
        None
    };

    let (candidate, input_bytes, output_bytes, tool_calls) = match arm {
        Arm::Text => execute_text_arm(&base, variant, oracle)?,
        Arm::Semantic => execute_semantic_arm(&base, variant, oracle)?,
    };

    let est_tokens = (input_bytes + output_bytes + 3) / 4;
    let changed_entities = diff_changed_entities(&base, &candidate);
    let authorized: BTreeSet<&str> = variant
        .authorized_entities
        .iter()
        .map(String::as_str)
        .collect();
    let unrelated_edits = changed_entities
        .iter()
        .filter(|id| !authorized.contains(id.as_str()))
        .count();

    let round_trip_ok = check_round_trip(&candidate)?;
    let stale_rejected = check_evidence(&candidate, base_evidence) == Status::Stale;
    let oracle_passed = check_hidden_oracle(&base, &candidate, oracle)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let failure_mode = if !oracle_passed {
        Some(FailureMode::OracleFailed)
    } else if !round_trip_ok || !stale_rejected {
        Some(FailureMode::VerificationFailed)
    } else {
        None
    };

    Ok(AttemptRecord {
        variant_id: variant.id.clone(),
        task: variant.task.clone(),
        arm,
        pair_index,
        seed,
        model_id: SCRIPTED_MODEL_ID.to_owned(),
        token_count_source: EST_TOKEN_SOURCE.to_owned(),
        input_bytes,
        output_bytes,
        est_tokens,
        tool_calls,
        changed_entities,
        unrelated_edits,
        oracle_passed,
        round_trip_ok,
        stale_rejected,
        counterexample_replayed,
        elapsed_ms,
        failure_mode,
        notes: format!("scripted {} reference workflow", variant.task),
    })
}

fn build_base_snapshot(variant_id: &str) -> Result<Snapshot, Diagnostic> {
    match variant_id {
        "w1_repair_const_zero" => {
            let snap = import_source(ADC_VERIFIED_VRN, Some(ADC_VERIFIED_MANIFEST))?;
            let rev = snap.revision("fn_adc_to_mv").expect("fn rev").to_owned();
            apply_edits(
                &snap,
                &[EditOp::ReplaceBody {
                    entity: "fn_adc_to_mv".into(),
                    expected_entity_revision: rev,
                    body: vec![Stmt::Return(Expr::Int {
                        ty: Primitive::U32,
                        value: "0".into(),
                    })],
                }],
            )
        }
        "w1_repair_wrong_divisor" => {
            let snap = import_source(ADC_VERIFIED_VRN, Some(ADC_VERIFIED_MANIFEST))?;
            let rev = snap.revision("fn_adc_to_mv").expect("fn rev").to_owned();
            apply_edits(
                &snap,
                &[EditOp::ReplaceBody {
                    entity: "fn_adc_to_mv".into(),
                    expected_entity_revision: rev,
                    body: vec![Stmt::Return(Expr::Binary {
                        op: Op::Div,
                        left: Box::new(Expr::Binary {
                            op: Op::Mul,
                            left: Box::new(Expr::Widen {
                                ty: Primitive::U32,
                                value: Box::new(Expr::Read("arg_sample".into())),
                            }),
                            right: Box::new(Expr::Int {
                                ty: Primitive::U32,
                                value: "3300".into(),
                            }),
                        }),
                        right: Box::new(Expr::Int {
                            ty: Primitive::U32,
                            value: "4096".into(),
                        }),
                    })],
                }],
            )
        }
        "w1_add_contract_and_verify" => import_source(ADC_VRN, Some(ADC_MANIFEST)),
        "w1_rename_preserving_id" => import_source(ADC_VERIFIED_VRN, Some(ADC_VERIFIED_MANIFEST)),
        "w2_repair_unchecked_add" => {
            let snap = import_source(COUNTER_VRN, Some(COUNTER_MANIFEST))?;
            let rev = snap
                .revision("fn_next_saturating")
                .expect("fn rev")
                .to_owned();
            apply_edits(
                &snap,
                &[EditOp::ReplaceBody {
                    entity: "fn_next_saturating".into(),
                    expected_entity_revision: rev,
                    body: vec![Stmt::Return(Expr::Binary {
                        op: Op::Add,
                        left: Box::new(Expr::Read("arg_saturating_current".into())),
                        right: Box::new(Expr::Int {
                            ty: Primitive::U8,
                            value: "1".into(),
                        }),
                    })],
                }],
            )
        }
        "w2_repair_wrapping_policy" => {
            let snap = import_source(COUNTER_VRN, Some(COUNTER_MANIFEST))?;
            let rev = snap
                .revision("fn_next_wrapping")
                .expect("fn rev")
                .to_owned();
            apply_edits(
                &snap,
                &[EditOp::ReplaceBody {
                    entity: "fn_next_wrapping".into(),
                    expected_entity_revision: rev,
                    body: vec![Stmt::Return(Expr::If {
                        condition: Box::new(Expr::Binary {
                            op: Op::Eq,
                            left: Box::new(Expr::Read("arg_wrapping_current".into())),
                            right: Box::new(Expr::Int {
                                ty: Primitive::U8,
                                value: "255".into(),
                            }),
                        }),
                        then_branch: Box::new(Expr::Int {
                            ty: Primitive::U8,
                            value: "255".into(),
                        }),
                        else_branch: Box::new(Expr::Binary {
                            op: Op::Add,
                            left: Box::new(Expr::Read("arg_wrapping_current".into())),
                            right: Box::new(Expr::Int {
                                ty: Primitive::U8,
                                value: "1".into(),
                            }),
                        }),
                    })],
                }],
            )
        }
        "w2_rename_saturating" => import_source(COUNTER_VRN, Some(COUNTER_MANIFEST)),
        "w7_rename_shared_utility" | "w7_replace_utility_body" => {
            import_source(W7_VRN, Some(W7_MANIFEST))
        }
        "w7_large_context_rename" => {
            let snap = import_source(W7_VRN, Some(W7_MANIFEST))?;
            append_helper_modules(&snap, 4, 4)
        }
        other => Err(Diagnostic::new(
            "unknown_reference",
            "/variant",
            format!("unknown benchmark variant {other}"),
            None,
        )),
    }
}

fn execute_text_arm(
    base: &Snapshot,
    variant: &VariantSpec,
    oracle: &OracleSpec,
) -> Result<(Snapshot, usize, usize, usize), Diagnostic> {
    let (base_vrn, base_manifest) = export_source(base)?;
    let input_bytes = variant.brief.len() + base_vrn.len() + base_manifest.len();

    let edited_vrn = match variant.id.as_str() {
        "w1_repair_const_zero" => base_vrn.replace(
            "return 0u32;",
            "return (widen<u32>(sample) * 3300u32) / 4095u32;",
        ),
        "w1_repair_wrong_divisor" => base_vrn.replace("/ 4096u32;", "/ 4095u32;"),
        "w1_add_contract_and_verify" => base_vrn.replace(
            "fn adc_to_mv(sample: Adc12) -> u32 {\n",
            "fn adc_to_mv(sample: Adc12) -> u32\n    ensures !(3300u32 < result)\n    ensures (sample == 0u16) ==> (result == 0u32)\n    ensures (sample == 4095u16) ==> (result == 3300u32)\n{\n",
        ),
        "w1_rename_preserving_id" => base_vrn.replace("fn adc_to_mv(", "fn sample_to_mv("),
        "w2_repair_unchecked_add" => base_vrn.replace(
            "return current + 1u8;",
            "return if current == 255u8 { 255u8 } else { current + 1u8 };",
        ),
        "w2_repair_wrapping_policy" => base_vrn.replace(
            "fn next_wrapping(current: u8) -> u8 {\n    return if current == 255u8 { 255u8 } else { current + 1u8 };\n}",
            "fn next_wrapping(current: u8) -> u8 {\n    return if current == 255u8 { 0u8 } else { current + 1u8 };\n}",
        ),
        "w2_rename_saturating" => base_vrn.replace("fn next_saturating(", "fn step_saturating("),
        "w7_rename_shared_utility" | "w7_large_context_rename" => base_vrn
            .replace("fn scale_u16(", "fn rescale_u16(")
            .replace("scaling.scale_u16(", "scaling.rescale_u16("),
        "w7_replace_utility_body" => base_vrn.replace("return x / 2u16;", "return x / 4u16;"),
        _ => unreachable!(),
    };

    let candidate = import_source(&edited_vrn, Some(&base_manifest))?;
    let (re_vrn, re_man) = export_source(&candidate)?;
    let _ = verify_function(&candidate, &oracle.function_id, &VerifyOptions::default())?;
    let output_bytes = edited_vrn.len() + base_manifest.len();
    let _ = (re_vrn, re_man);
    let mut tool_calls = 4; // export, import, verify, round-trip export
    if oracle.expects_counterexample_replay {
        tool_calls += 1;
    }
    Ok((candidate, input_bytes, output_bytes, tool_calls))
}

fn execute_semantic_arm(
    base: &Snapshot,
    variant: &VariantSpec,
    oracle: &OracleSpec,
) -> Result<(Snapshot, usize, usize, usize), Diagnostic> {
    let target_id = &oracle.function_id;
    let target_module = match base
        .program()
        .functions
        .binary_search_by(|f| f.id.as_str().cmp(target_id.as_str()))
    {
        Ok(idx) => base.program().functions[idx].module.clone(),
        Err(_) => {
            return Err(Diagnostic::new(
                "unknown_reference",
                "/function",
                "target missing",
                None,
            ))
        }
    };

    let list_req = serde_json::to_vec(&serde_json::json!({
        "api_version": 1,
        "op": "list_symbols",
        "snapshot": base.hash(),
        "filter": { "module": target_module, "kind": "function" }
    }))
    .expect("serializable");
    let list_resp = serde_json::to_vec(&handle_api_json(base, &list_req)).expect("serializable");

    let desc_req = serde_json::to_vec(&serde_json::json!({
        "api_version": 1,
        "op": "describe",
        "snapshot": base.hash(),
        "entity": target_id
    }))
    .expect("serializable");
    let desc_resp = serde_json::to_vec(&handle_api_json(base, &desc_req)).expect("serializable");

    let ctx_req = serde_json::to_vec(&serde_json::json!({
        "api_version": 1,
        "op": "get_context",
        "snapshot": base.hash(),
        "entity": target_id,
        "goal": "edit"
    }))
    .expect("serializable");
    let ctx_resp = serde_json::to_vec(&handle_api_json(base, &ctx_req)).expect("serializable");

    let ops = semantic_ops_for_variant(base, &variant.id)?;
    let impact_req = serde_json::to_vec(&serde_json::json!({
        "api_version": 1,
        "op": "impact",
        "snapshot": base.hash(),
        "operations": ops
    }))
    .expect("serializable");
    let impact_resp =
        serde_json::to_vec(&handle_api_json(base, &impact_req)).expect("serializable");

    let apply_req = serde_json::to_vec(&serde_json::json!({
        "api_version": 1,
        "op": "apply",
        "snapshot": base.hash(),
        "operations": ops
    }))
    .expect("serializable");
    let apply_resp_obj = handle_api_json(base, &apply_req);
    if !apply_resp_obj.diagnostics.is_empty() {
        return Err(apply_resp_obj.diagnostics[0].clone());
    }

    let candidate = apply_edits(base, &ops)?;
    let _ = verify_function(&candidate, &oracle.function_id, &VerifyOptions::default())?;

    let input_bytes = variant.brief.len()
        + list_resp.len()
        + desc_resp.len()
        + ctx_resp.len()
        + impact_resp.len();
    let output_bytes = apply_req.len();
    let mut tool_calls = 6; // list_symbols, describe, get_context, impact, apply, verify
    if oracle.expects_counterexample_replay {
        tool_calls += 1;
    }
    Ok((candidate, input_bytes, output_bytes, tool_calls))
}

fn semantic_ops_for_variant(base: &Snapshot, variant_id: &str) -> Result<Vec<EditOp>, Diagnostic> {
    let rev = |id: &str| base.revision(id).expect("entity rev").to_owned();
    Ok(match variant_id {
        "w1_repair_const_zero" | "w1_repair_wrong_divisor" => vec![EditOp::ReplaceBody {
            entity: "fn_adc_to_mv".into(),
            expected_entity_revision: rev("fn_adc_to_mv"),
            body: vec![Stmt::Return(Expr::Binary {
                op: Op::Div,
                left: Box::new(Expr::Binary {
                    op: Op::Mul,
                    left: Box::new(Expr::Widen {
                        ty: Primitive::U32,
                        value: Box::new(Expr::Read("arg_sample".into())),
                    }),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U32,
                        value: "3300".into(),
                    }),
                }),
                right: Box::new(Expr::Int {
                    ty: Primitive::U32,
                    value: "4095".into(),
                }),
            })],
        }],
        "w1_add_contract_and_verify" => vec![EditOp::ReplaceContracts {
            entity: "fn_adc_to_mv".into(),
            expected_entity_revision: rev("fn_adc_to_mv"),
            requires: vec![],
            ensures: vec![
                Pred::Not(Box::new(Pred::Binary {
                    op: Op::Lt,
                    left: Box::new(Pred::Int {
                        ty: Primitive::U32,
                        value: "3300".into(),
                    }),
                    right: Box::new(Pred::Result),
                })),
                Pred::Implies {
                    left: Box::new(Pred::Binary {
                        op: Op::Eq,
                        left: Box::new(Pred::Param("arg_sample".into())),
                        right: Box::new(Pred::Int {
                            ty: Primitive::U16,
                            value: "0".into(),
                        }),
                    }),
                    right: Box::new(Pred::Binary {
                        op: Op::Eq,
                        left: Box::new(Pred::Result),
                        right: Box::new(Pred::Int {
                            ty: Primitive::U32,
                            value: "0".into(),
                        }),
                    }),
                },
                Pred::Implies {
                    left: Box::new(Pred::Binary {
                        op: Op::Eq,
                        left: Box::new(Pred::Param("arg_sample".into())),
                        right: Box::new(Pred::Int {
                            ty: Primitive::U16,
                            value: "4095".into(),
                        }),
                    }),
                    right: Box::new(Pred::Binary {
                        op: Op::Eq,
                        left: Box::new(Pred::Result),
                        right: Box::new(Pred::Int {
                            ty: Primitive::U32,
                            value: "3300".into(),
                        }),
                    }),
                },
            ],
        }],
        "w1_rename_preserving_id" => vec![EditOp::Rename {
            entity: "fn_adc_to_mv".into(),
            expected_entity_revision: rev("fn_adc_to_mv"),
            new_name: "sample_to_mv".into(),
        }],
        "w2_repair_unchecked_add" => vec![EditOp::ReplaceBody {
            entity: "fn_next_saturating".into(),
            expected_entity_revision: rev("fn_next_saturating"),
            body: vec![Stmt::Return(Expr::If {
                condition: Box::new(Expr::Binary {
                    op: Op::Eq,
                    left: Box::new(Expr::Read("arg_saturating_current".into())),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U8,
                        value: "255".into(),
                    }),
                }),
                then_branch: Box::new(Expr::Int {
                    ty: Primitive::U8,
                    value: "255".into(),
                }),
                else_branch: Box::new(Expr::Binary {
                    op: Op::Add,
                    left: Box::new(Expr::Read("arg_saturating_current".into())),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U8,
                        value: "1".into(),
                    }),
                }),
            })],
        }],
        "w2_repair_wrapping_policy" => vec![EditOp::ReplaceBody {
            entity: "fn_next_wrapping".into(),
            expected_entity_revision: rev("fn_next_wrapping"),
            body: vec![Stmt::Return(Expr::If {
                condition: Box::new(Expr::Binary {
                    op: Op::Eq,
                    left: Box::new(Expr::Read("arg_wrapping_current".into())),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U8,
                        value: "255".into(),
                    }),
                }),
                then_branch: Box::new(Expr::Int {
                    ty: Primitive::U8,
                    value: "0".into(),
                }),
                else_branch: Box::new(Expr::Binary {
                    op: Op::Add,
                    left: Box::new(Expr::Read("arg_wrapping_current".into())),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U8,
                        value: "1".into(),
                    }),
                }),
            })],
        }],
        "w2_rename_saturating" => vec![EditOp::Rename {
            entity: "fn_next_saturating".into(),
            expected_entity_revision: rev("fn_next_saturating"),
            new_name: "step_saturating".into(),
        }],
        "w7_rename_shared_utility" | "w7_large_context_rename" => vec![EditOp::Rename {
            entity: "fn_scale_u16".into(),
            expected_entity_revision: rev("fn_scale_u16"),
            new_name: "rescale_u16".into(),
        }],
        "w7_replace_utility_body" => vec![EditOp::ReplaceBody {
            entity: "fn_scale_u16".into(),
            expected_entity_revision: rev("fn_scale_u16"),
            body: vec![Stmt::Return(Expr::Binary {
                op: Op::Div,
                left: Box::new(Expr::Read("arg_x".into())),
                right: Box::new(Expr::Int {
                    ty: Primitive::U16,
                    value: "4".into(),
                }),
            })],
        }],
        other => {
            return Err(Diagnostic::new(
                "unknown_reference",
                "/variant",
                format!("unknown benchmark variant {other}"),
                None,
            ))
        }
    })
}

fn diff_changed_entities(base: &Snapshot, candidate: &Snapshot) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for m in &base.program().modules {
        ids.insert(m.id.as_str());
    }
    for t in &base.program().types {
        ids.insert(t.id.as_str());
    }
    for f in &base.program().functions {
        ids.insert(f.id.as_str());
    }
    for m in &candidate.program().modules {
        ids.insert(m.id.as_str());
    }
    for t in &candidate.program().types {
        ids.insert(t.id.as_str());
    }
    for f in &candidate.program().functions {
        ids.insert(f.id.as_str());
    }
    ids.into_iter()
        .filter(|id| base.revision(id) != candidate.revision(id))
        .map(str::to_owned)
        .collect()
}

fn check_round_trip(candidate: &Snapshot) -> Result<bool, Diagnostic> {
    let (vrn, manifest) = export_source(candidate)?;
    let restored = import_source(&vrn, Some(&manifest))?;
    Ok(restored.canonical_json() == candidate.canonical_json()
        && restored.hash() == candidate.hash())
}

fn check_hidden_oracle(
    base: &Snapshot,
    candidate: &Snapshot,
    oracle: &OracleSpec,
) -> Result<bool, Diagnostic> {
    let Some(func) = candidate
        .program()
        .functions
        .iter()
        .find(|f| f.id == oracle.function_id)
    else {
        return Ok(false);
    };
    if func.name != oracle.expected_name {
        return Ok(false);
    }

    if oracle.require_verified {
        let rep = verify_function(candidate, &oracle.function_id, &VerifyOptions::default())?;
        if !rep
            .obligations
            .iter()
            .all(|o| o.status == Status::Verified && !o.vacuous)
        {
            return Ok(false);
        }
    }

    match oracle.kind.as_str() {
        "adc_full_sweep_and_contracts" | "rename_and_adc_sweep" => {
            if func.ensures.len() < 3 {
                return Ok(false);
            }
            for sample in 0..=4095i128 {
                let expected = (sample * 3300) / 4095;
                let exec = execute(
                    candidate,
                    &oracle.function_id,
                    &[Value::Int {
                        ty: Primitive::U16,
                        value: sample,
                    }],
                    MAX_STEPS,
                );
                match exec {
                    Ok(res)
                        if res.value
                            == Value::Int {
                                ty: Primitive::U32,
                                value: expected,
                            } => {}
                    _ => return Ok(false),
                }
            }
            Ok(true)
        }
        "counter_full_sweep" | "rename_and_counter_sweep" => {
            let saturating = oracle.policy.as_deref() == Some("saturating");
            for current in 0..=255i128 {
                let expected = if current == 255 {
                    if saturating {
                        255
                    } else {
                        0
                    }
                } else {
                    current + 1
                };
                let exec = execute(
                    candidate,
                    &oracle.function_id,
                    &[Value::Int {
                        ty: Primitive::U8,
                        value: current,
                    }],
                    MAX_STEPS,
                );
                match exec {
                    Ok(res)
                        if res.value
                            == Value::Int {
                                ty: Primitive::U8,
                                value: expected,
                            } => {}
                    _ => return Ok(false),
                }
            }
            Ok(true)
        }
        "w7_rename_oracle" | "w7_body_div4_oracle" => {
            for caller_id in &oracle.unchanged_caller_ids {
                if base.revision(caller_id) != candidate.revision(caller_id) {
                    return Ok(false);
                }
            }
            let (input, exp_a, exp_b) = if oracle.kind == "w7_rename_oracle" {
                (10i128, 5i128, 6i128)
            } else {
                (20i128, 5i128, 6i128)
            };
            let ra = execute(
                candidate,
                "fn_read_a",
                &[Value::Int {
                    ty: Primitive::U16,
                    value: input,
                }],
                MAX_STEPS,
            );
            let rb = execute(
                candidate,
                "fn_read_b",
                &[Value::Int {
                    ty: Primitive::U16,
                    value: input,
                }],
                MAX_STEPS,
            );
            Ok(matches!(
                ra,
                Ok(e) if e.value == Value::Int { ty: Primitive::U16, value: exp_a }
            ) && matches!(
                rb,
                Ok(e) if e.value == Value::Int { ty: Primitive::U16, value: exp_b }
            ))
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(
        variant_id: &str,
        arm: Arm,
        pair_index: usize,
        input_bytes: usize,
        failure_mode: Option<FailureMode>,
    ) -> AttemptRecord {
        AttemptRecord {
            variant_id: variant_id.into(),
            task: "W1".into(),
            arm,
            pair_index,
            seed: 1001,
            model_id: SCRIPTED_MODEL_ID.into(),
            token_count_source: EST_TOKEN_SOURCE.into(),
            input_bytes,
            output_bytes: 100,
            est_tokens: (input_bytes + 100 + 3) / 4,
            tool_calls: 4,
            changed_entities: vec!["fn_adc_to_mv".into()],
            unrelated_edits: usize::from(failure_mode.is_some()),
            oracle_passed: failure_mode.is_none(),
            round_trip_ok: true,
            stale_rejected: true,
            counterexample_replayed: None,
            elapsed_ms: 10,
            failure_mode,
            notes: "test".into(),
        }
    }

    #[test]
    fn distributions_and_failures_are_computed_across_all_attempts() {
        let attempts = vec![
            sample_record("v1", Arm::Text, 0, 100, None),
            sample_record("v1", Arm::Text, 1, 200, Some(FailureMode::OracleFailed)),
            sample_record("v1", Arm::Text, 2, 300, None),
            sample_record("v1", Arm::Text, 3, 400, Some(FailureMode::BudgetExceeded)),
            sample_record("v1", Arm::Semantic, 0, 50, None),
            sample_record("v1", Arm::Semantic, 1, 70, None),
            sample_record("v1", Arm::Semantic, 2, 90, None),
            sample_record("v1", Arm::Semantic, 3, 110, None),
        ];

        let summary = summarize_attempts(&attempts);
        assert_eq!(summary.total_attempts, 8);
        assert_eq!(summary.pairs_detected, 4);
        assert_eq!(summary.text.accepted_attempts, 2);
        // Failures (200, 400) remain included in distributions!
        assert_eq!(summary.text.input_bytes.min, 100.0);
        assert_eq!(summary.text.input_bytes.median, 250.0);
        assert_eq!(summary.text.input_bytes.max, 400.0);
        assert_eq!(summary.text.input_bytes.p25, 175.0);
        assert_eq!(summary.text.input_bytes.p75, 325.0);
        assert_eq!(summary.text.input_bytes.iqr, 150.0);
        assert_eq!(summary.text.failures.get("oracle_failed"), Some(&1));
        assert_eq!(summary.text.failures.get("budget_exceeded"), Some(&1));
        assert_eq!(summary.text.unrelated_edits_total, 2);

        let report = format_markdown_report(&summary, &attempts);
        assert!(report.contains("HOLD ON M8"));
        assert!(report.contains("oracle_failed"));
    }

    #[test]
    fn jsonl_round_trip_and_malformed_rejection() {
        let dir = std::env::temp_dir().join(format!("verent_bench_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("runs.jsonl");
        let records = vec![
            sample_record("v1", Arm::Text, 0, 120, None),
            sample_record(
                "v1",
                Arm::Semantic,
                0,
                60,
                Some(FailureMode::VerificationFailed),
            ),
        ];
        write_jsonl(&path, &records).unwrap();
        let loaded = read_jsonl(&path).unwrap();
        assert_eq!(loaded, records);

        let bad_path = dir.join("bad.jsonl");
        std::fs::write(&bad_path, "{not valid json}\n").unwrap();
        assert_eq!(read_jsonl(&bad_path).unwrap_err().code, "decode");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_reported_banner_and_scale_fixture() {
        let mut live_rec = sample_record("v1", Arm::Text, 0, 100, None);
        live_rec.model_id = "gemini-test".into();
        live_rec.token_count_source = "provider_reported".into();
        let mut live_sem = sample_record("v1", Arm::Semantic, 0, 80, None);
        live_sem.model_id = "gemini-test".into();
        live_sem.token_count_source = "provider_reported".into();
        let live_attempts = vec![live_rec, live_sem];
        let summary = summarize_attempts(&live_attempts);
        let md = format_markdown_report(&summary, &live_attempts);
        assert!(md.contains("Live LLM Trial Notice:"));
        assert!(md.contains("Provider-reported tokens (in+out)"));
        assert!(!md.contains("Est. combined I/O tokens"));

        let dir = std::env::temp_dir().join(format!("verent_scale_test_{}", std::process::id()));
        let info = write_w7_scale_fixture(&dir).unwrap();
        assert_eq!(info["modules"], 25);
        assert_eq!(info["functions"], 267);
        assert!(dir.join("snapshot.json").is_file());
        assert!(dir.join("program.vrn").is_file());
        assert!(dir.join("program.manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
