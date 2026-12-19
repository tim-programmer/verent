//! Synthesis candidate ranking and independently verified optimisation (M10).

use crate::backend_c::emit_c_harness;
use crate::cert::{emit_certificates, verify_certificate, ProofCertificate};
use crate::edit::{apply_edits, EditOp};
use crate::evaluator::{execute, Value, MAX_STEPS};
use crate::model::Diagnostic;
use crate::req_graph::{check_compatibility, CompatStatus};
use crate::snapshot::Snapshot;
use crate::verify::{verify_function, Status, VerifyOptions};
use serde::{Deserialize, Serialize};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static C11_SEQ: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateSpec {
    pub id: String,
    pub label: String,
    pub ops: Vec<EditOp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateMetrics {
    pub all_verified: bool,
    pub non_vacuous: bool,
    pub compatible: bool,
    pub certified_obligations: usize,
    pub total_obligations: usize,
    pub bench_inputs: usize,
    pub total_steps: u64,
    pub max_steps: u64,
    pub baseline_total_steps: u64,
    pub step_delta: i64,
    pub step_reduction_pct: f64,
    pub c11_differential_ok: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankedCandidate {
    pub id: String,
    pub label: String,
    pub accepted: bool,
    pub rejection_reason: Option<String>,
    pub candidate_hash: Option<String>,
    pub metrics: CandidateMetrics,
    pub certificates: Vec<ProofCertificate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SynthesisReport {
    pub base_hash: String,
    pub target_function: String,
    pub baseline_total_steps: u64,
    pub ranked: Vec<RankedCandidate>,
    pub winner_id: Option<String>,
}

fn resolve_target_id(snapshot: &Snapshot, target: &str) -> Result<String, Diagnostic> {
    let functions = &snapshot.program().functions;
    if functions
        .binary_search_by(|f| f.id.as_str().cmp(target))
        .is_ok()
    {
        return Ok(target.to_owned());
    }
    if let Some((module, member)) = target.split_once('.') {
        if let Some(id) = snapshot.resolve(module, member) {
            if functions
                .binary_search_by(|f| f.id.as_str().cmp(id))
                .is_ok()
            {
                return Ok(id.to_owned());
            }
        }
    }
    Err(Diagnostic::new(
        "unknown_reference",
        "/synth/target_function",
        format!("unknown target function {target:?}"),
        Some(target),
    ))
}

#[derive(Deserialize)]
struct HarnessOutput {
    value: Value,
}

fn format_scalar_arg(val: &Value) -> Result<String, String> {
    match val {
        Value::Int { value, .. } => Ok(value.to_string()),
        Value::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
        Value::Unit => Ok("()".into()),
        Value::Array(_) | Value::Record { .. } | Value::Variant { .. } => {
            Err("C11 harness differential check requires scalar inputs".into())
        }
    }
}

fn run_c11_differential(
    snapshot: &Snapshot,
    fn_id: &str,
    bench_inputs: &[Vec<Value>],
    expected_outputs: &[Value],
) -> Result<(), String> {
    let c_src = emit_c_harness(snapshot, fn_id).map_err(|d| d.message)?;
    let seq = C11_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("verent_synth_{}_{}", std::process::id(), seq));
    std::fs::create_dir_all(&dir).map_err(|e| format!("temp dir creation failed: {e}"))?;
    let c_path = dir.join("harness.c");
    let exe_path = dir.join("harness");

    let result = (|| {
        std::fs::write(&c_path, c_src).map_err(|e| format!("write C harness failed: {e}"))?;
        let compile = Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-O1"])
            .arg(&c_path)
            .arg("-o")
            .arg(&exe_path)
            .output()
            .map_err(|e| format!("failed to invoke cc: {e}"))?;
        if !compile.status.success() {
            return Err(format!(
                "C11 compile failed: {}",
                String::from_utf8_lossy(&compile.stderr).trim()
            ));
        }
        for (idx, (args, expected)) in bench_inputs.iter().zip(expected_outputs).enumerate() {
            let cli_args: Vec<String> = args
                .iter()
                .map(format_scalar_arg)
                .collect::<Result<Vec<_>, _>>()?;
            let out = Command::new(&exe_path)
                .args(&cli_args)
                .output()
                .map_err(|e| format!("failed to execute C11 harness: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "C11 harness failed on benchmark input {idx}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let parsed: HarnessOutput = serde_json::from_slice(&out.stdout)
                .map_err(|e| format!("failed to parse C11 harness output on input {idx}: {e}"))?;
            if &parsed.value != expected {
                return Err(format!(
                    "C11 differential mismatch on input {idx}: expected {expected:?}, got {:?}",
                    parsed.value
                ));
            }
        }
        Ok(())
    })();

    let _ = std::fs::remove_dir_all(&dir);
    result
}

pub fn rank_candidates(
    base: &Snapshot,
    target_function: &str,
    candidates: &[CandidateSpec],
    bench_inputs: &[Vec<Value>],
    verify_opts: &VerifyOptions,
    check_c11: bool,
) -> Result<SynthesisReport, Diagnostic> {
    let fn_id = resolve_target_id(base, target_function)?;

    let mut baseline_outputs = Vec::with_capacity(bench_inputs.len());
    let mut baseline_total_steps = 0u64;
    for (idx, args) in bench_inputs.iter().enumerate() {
        let exec = execute(base, &fn_id, args, MAX_STEPS).map_err(|fault| {
            Diagnostic::new(
                "baseline_fault",
                &format!("/synth/bench_inputs/{idx}"),
                format!(
                    "baseline execution faulted ({}): {}",
                    fault.code, fault.message
                ),
                Some(&fn_id),
            )
        })?;
        baseline_total_steps = baseline_total_steps.saturating_add(exec.steps);
        baseline_outputs.push(exec.value);
    }

    let mut ranked = Vec::with_capacity(candidates.len());

    for cand in candidates {
        let candidate_snap = match apply_edits(base, &cand.ops) {
            Ok(snap) => snap,
            Err(err) => {
                ranked.push(RankedCandidate {
                    id: cand.id.clone(),
                    label: cand.label.clone(),
                    accepted: false,
                    rejection_reason: Some(format!("edit failed ({}): {}", err.code, err.message)),
                    candidate_hash: None,
                    metrics: CandidateMetrics {
                        all_verified: false,
                        non_vacuous: false,
                        compatible: false,
                        certified_obligations: 0,
                        total_obligations: 0,
                        bench_inputs: bench_inputs.len(),
                        total_steps: 0,
                        max_steps: 0,
                        baseline_total_steps,
                        step_delta: 0,
                        step_reduction_pct: 0.0,
                        c11_differential_ok: if check_c11 { Some(false) } else { None },
                    },
                    certificates: Vec::new(),
                });
                continue;
            }
        };

        let compat = check_compatibility(base, &candidate_snap);
        let compatible = compat.overall != CompatStatus::Breaking;

        let verify_report = match verify_function(&candidate_snap, &fn_id, verify_opts) {
            Ok(r) => r,
            Err(err) => {
                ranked.push(RankedCandidate {
                    id: cand.id.clone(),
                    label: cand.label.clone(),
                    accepted: false,
                    rejection_reason: Some(format!(
                        "verification failed ({}): {}",
                        err.code, err.message
                    )),
                    candidate_hash: Some(candidate_snap.hash().to_owned()),
                    metrics: CandidateMetrics {
                        all_verified: false,
                        non_vacuous: false,
                        compatible,
                        certified_obligations: 0,
                        total_obligations: 0,
                        bench_inputs: bench_inputs.len(),
                        total_steps: 0,
                        max_steps: 0,
                        baseline_total_steps,
                        step_delta: 0,
                        step_reduction_pct: 0.0,
                        c11_differential_ok: if check_c11 { Some(false) } else { None },
                    },
                    certificates: Vec::new(),
                });
                continue;
            }
        };

        let total_obligations = verify_report.obligations.len();
        let all_verified = verify_report
            .obligations
            .iter()
            .all(|o| o.status == Status::Verified);
        let non_vacuous = verify_report.obligations.iter().all(|o| !o.vacuous);

        let certificates = emit_certificates(&candidate_snap, &fn_id, verify_opts)?;
        let mut certified_obligations = 0usize;
        let mut cert_failure = None;
        for cert in &certificates {
            let check = verify_certificate(&candidate_snap, cert)?;
            if check.valid {
                certified_obligations += 1;
            } else if cert_failure.is_none() {
                cert_failure = Some(format!(
                    "certificate {} status {}: {}",
                    cert.obligation_id,
                    check.status,
                    check.reason.unwrap_or_default()
                ));
            }
        }

        let mut total_steps = 0u64;
        let mut max_steps = 0u64;
        let mut equiv_failure = None;
        for (idx, (args, expected)) in bench_inputs.iter().zip(&baseline_outputs).enumerate() {
            match execute(&candidate_snap, &fn_id, args, MAX_STEPS) {
                Ok(exec) => {
                    if &exec.value != expected && equiv_failure.is_none() {
                        equiv_failure = Some(format!(
                            "output mismatch on benchmark input {idx}: expected {expected:?}, got {:?}",
                            exec.value
                        ));
                    }
                    total_steps = total_steps.saturating_add(exec.steps);
                    max_steps = max_steps.max(exec.steps);
                }
                Err(fault) => {
                    if equiv_failure.is_none() {
                        equiv_failure = Some(format!(
                            "execution faulted on benchmark input {idx} ({}): {}",
                            fault.code, fault.message
                        ));
                    }
                }
            }
        }

        let (c11_differential_ok, c11_failure) = if check_c11 {
            if equiv_failure.is_none() {
                match run_c11_differential(&candidate_snap, &fn_id, bench_inputs, &baseline_outputs)
                {
                    Ok(()) => (Some(true), None),
                    Err(msg) => (Some(false), Some(msg)),
                }
            } else {
                (Some(false), None)
            }
        } else {
            (None, None)
        };

        let mut rejection_reason = None;
        if !compatible {
            let breaking_details: Vec<String> = compat
                .entities
                .iter()
                .filter(|e| e.status == CompatStatus::Breaking)
                .map(|e| format!("{} ({})", e.entity_id, e.reasons.join(", ")))
                .collect();
            rejection_reason = Some(format!(
                "breaking compatibility change: {}",
                breaking_details.join("; ")
            ));
        } else if !all_verified || !non_vacuous {
            rejection_reason =
                Some("candidate obligations are not all non-vacuously VERIFIED".into());
        } else if certified_obligations != total_obligations {
            rejection_reason =
                cert_failure.or_else(|| Some("certificate validation failed".into()));
        } else if let Some(msg) = equiv_failure {
            rejection_reason = Some(msg);
        } else if let Some(msg) = c11_failure {
            rejection_reason = Some(msg);
        }

        let accepted = rejection_reason.is_none();
        let step_delta = (total_steps as i64).saturating_sub(baseline_total_steps as i64);
        let step_reduction_pct = if baseline_total_steps > 0 {
            ((baseline_total_steps as f64) - (total_steps as f64)) * 100.0
                / (baseline_total_steps as f64)
        } else {
            0.0
        };

        ranked.push(RankedCandidate {
            id: cand.id.clone(),
            label: cand.label.clone(),
            accepted,
            rejection_reason,
            candidate_hash: Some(candidate_snap.hash().to_owned()),
            metrics: CandidateMetrics {
                all_verified,
                non_vacuous,
                compatible,
                certified_obligations,
                total_obligations,
                bench_inputs: bench_inputs.len(),
                total_steps,
                max_steps,
                baseline_total_steps,
                step_delta,
                step_reduction_pct,
                c11_differential_ok,
            },
            certificates,
        });
    }

    ranked.sort_by(|a, b| {
        (!a.accepted)
            .cmp(&!b.accepted)
            .then_with(|| a.metrics.total_steps.cmp(&b.metrics.total_steps))
            .then_with(|| a.metrics.max_steps.cmp(&b.metrics.max_steps))
            .then_with(|| a.id.cmp(&b.id))
    });

    let winner_id = ranked.iter().find(|c| c.accepted).map(|c| c.id.clone());

    Ok(SynthesisReport {
        base_hash: base.hash().to_owned(),
        target_function: fn_id,
        baseline_total_steps,
        ranked,
        winner_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;
    use crate::model::Primitive;

    #[test]
    fn rank_candidates_prefers_verified_faster_optimisation_and_rejects_faulty() {
        let src = "module math;
type Small = u16 where 0 <= value <= 100;
fn compute(x: Small) -> u32
    ensures result == widen<u32>(x) * 2u32
{
    let a: u32 = widen<u32>(x);
    let b: u32 = widen<u32>(x);
    return a + b;
}";
        let base = import_source(src, None).unwrap();
        let fn_id = base.resolve("math", "compute").unwrap().to_owned();
        let fn_rev = base.revision(&fn_id).unwrap().to_owned();

        let candidates = vec![
            CandidateSpec {
                id: "cand_faulty".into(),
                label: "constant zero".into(),
                ops: vec![EditOp::ReplaceBodyVrn {
                    entity: fn_id.clone(),
                    expected_entity_revision: fn_rev.clone(),
                    body_vrn: "return 0u32;".into(),
                }],
            },
            CandidateSpec {
                id: "cand_breaking_contract".into(),
                label: "removed ensures".into(),
                ops: vec![EditOp::ReplaceContractsVrn {
                    entity: fn_id.clone(),
                    expected_entity_revision: fn_rev.clone(),
                    requires_vrn: vec![],
                    ensures_vrn: vec![],
                }],
            },
            CandidateSpec {
                id: "cand_baseline".into(),
                label: "unchanged body".into(),
                ops: vec![],
            },
            CandidateSpec {
                id: "cand_optimized".into(),
                label: "direct multiply by 2".into(),
                ops: vec![EditOp::ReplaceBodyVrn {
                    entity: fn_id.clone(),
                    expected_entity_revision: fn_rev,
                    body_vrn: "return widen<u32>(x) * 2u32;".into(),
                }],
            },
        ];

        let bench_inputs: Vec<Vec<Value>> = [0, 1, 25, 50, 100]
            .into_iter()
            .map(|v| {
                vec![Value::Int {
                    ty: Primitive::U16,
                    value: v,
                }]
            })
            .collect();

        let report = rank_candidates(
            &base,
            &fn_id,
            &candidates,
            &bench_inputs,
            &VerifyOptions::default(),
            true,
        )
        .unwrap();

        assert_eq!(report.winner_id.as_deref(), Some("cand_optimized"));
        assert_eq!(report.ranked[0].id, "cand_optimized");
        assert!(report.ranked[0].accepted);
        assert!(report.ranked[0].metrics.step_reduction_pct > 0.0);
        assert_eq!(report.ranked[0].metrics.c11_differential_ok, Some(true));
        assert_eq!(
            report.ranked[0].metrics.certified_obligations,
            report.ranked[0].metrics.total_obligations
        );

        let faulty = report
            .ranked
            .iter()
            .find(|c| c.id == "cand_faulty")
            .unwrap();
        assert!(!faulty.accepted);

        let breaking = report
            .ranked
            .iter()
            .find(|c| c.id == "cand_breaking_contract")
            .unwrap();
        assert!(!breaking.accepted);
        assert!(breaking
            .rejection_reason
            .as_deref()
            .unwrap_or("")
            .contains("breaking"));
    }
}
