#[path = "../examples/adc_slice/demo.rs"]
mod adc_slice_demo;
#[path = "../examples/add/demo.rs"]
mod demo;
mod run_args;
mod verify_cli;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use verent::{
    apply_edits, check_compatibility, emit_c, emit_c_harness, emit_certificates, emit_llvm,
    emit_llvm_harness, execute, export_source, format_markdown_report, governed_requirement_change,
    handle_api_json, import_source, parse_operations_json, rank_candidates, read_jsonl,
    run_metrology_pilot, run_pilot_benchmark, schema_json, summarize_attempts, verify_certificate,
    write_jsonl, write_w7_scale_fixture, Approval, CandidateSpec, Decision, Diagnostic, EditOp,
    Fault, Policy, Primitive, ProofCertificate, Repository, Requirement, RequirementGraph,
    RequirementStatus, Snapshot, Value, VerifyOptions, MAX_JSON_BYTES, MAX_MANIFEST_BYTES,
    MAX_SOURCE_BYTES,
};

/// A command failure: setup diagnostics or evaluator faults, both reported
/// as JSON on stderr with a nonzero exit status.
enum Failure {
    Diagnostic(Diagnostic),
    Fault(Fault),
}

impl From<Diagnostic> for Failure {
    fn from(error: Diagnostic) -> Self {
        Self::Diagnostic(error)
    }
}

fn help() {
    println!("Verent {}", env!("CARGO_PKG_VERSION"));
    println!("Designed for machines. Readable by humans.");
    println!();
    println!("Usage:");
    println!("  verent demo add        Demonstrate the scalar semantic kernel");
    println!("  verent demo adc-slice  Demonstrate the M0-M6 ADC vertical slice");
    println!("  verent demo m9-pilot   Demonstrate the M9 metrology & W10 ring-buffer pilot");
    println!(
        "  verent demo m10-pilot  Demonstrate M10 governed requirements & verified optimisation"
    );
    println!("  verent import SOURCE.vrn [MANIFEST.json]");
    println!("  verent export SNAPSHOT.json SOURCE.vrn MANIFEST.json");
    println!("  verent inspect SNAPSHOT.json");
    println!("  verent run SNAPSHOT.json MODULE.FUNCTION [--steps N] [ARG ...]");
    println!("      Execute a function; ARG is a decimal, true, false or ().");
    println!(
        "      Default {} steps, capped at {}.",
        run_args::DEFAULT_STEPS,
        verent::MAX_STEPS
    );
    println!("  verent verify SNAPSHOT.json MODULE.FUNCTION [--solver PATH] [--timeout-ms N]");
    println!("  verent replay SNAPSHOT.json EVIDENCE_OR_COUNTEREXAMPLE.json");
    println!("  verent check-evidence SNAPSHOT.json EVIDENCE_OR_REPORT.json");
    println!("  verent api SNAPSHOT.json REQUEST.json");
    println!("  verent apply SNAPSHOT.json OPERATIONS.json");
    println!("  verent schema");
    println!("  verent bench run [--pairs N] [--out-jsonl PATH] [--out-report PATH]");
    println!("  verent bench summarize RUNS.jsonl [--out-report PATH]");
    println!("  verent bench scale-fixture OUT_DIR");
    println!("  verent emit-c SNAPSHOT.json [--harness MODULE.FUNCTION]");
    println!("  verent emit-llvm SNAPSHOT.json [--harness MODULE.FUNCTION]");
    println!("  verent compat BASE.json CANDIDATE.json");
    println!("  verent certify SNAPSHOT.json MODULE.FUNCTION");
    println!("  verent verify-cert SNAPSHOT.json CERT.json");
    println!("  verent --version");
    println!("  verent --help");
}

fn diagnostic(code: &str, path: impl AsRef<Path>, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        path: path.as_ref().to_string_lossy().into_owned(),
        message: message.into(),
        entity: None,
    }
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, Diagnostic> {
    let file = File::open(path).map_err(|err| diagnostic("io", path, err.to_string()))?;
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| diagnostic("io", path, err.to_string()))?;
    if bytes.len() > limit {
        return Err(diagnostic(
            "resource_limit",
            path,
            format!("input exceeds {limit} bytes"),
        ));
    }
    Ok(bytes)
}

fn read_snapshot(path: &Path) -> Result<Snapshot, Diagnostic> {
    Snapshot::from_json(&read(path, MAX_JSON_BYTES)?)
}

fn import(path: &Path, manifest: Option<&Path>) -> Result<(), Diagnostic> {
    let bytes = read(path, MAX_SOURCE_BYTES)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|err| diagnostic("decode", path, format!("source is not UTF-8: {err}")))?;
    let manifest = manifest
        .map(|path| read(path, MAX_MANIFEST_BYTES))
        .transpose()?;
    let snapshot = import_source(source, manifest.as_deref())?;
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&snapshot.canonical_json())
        .and_then(|()| stdout.flush())
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))
}

fn create(path: &Path) -> Result<File, Diagnostic> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| diagnostic("io", path, err.to_string()))
}

fn write(path: &Path, file: &mut File, bytes: &[u8]) -> Result<(), Diagnostic> {
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|err| diagnostic("io", path, err.to_string()))
}

fn export(snapshot: &Path, source: &Path, manifest: &Path) -> Result<(), Diagnostic> {
    let (text, identities) = export_source(&read_snapshot(snapshot)?)?;
    // Reserve both destinations atomically one at a time, never opening an
    // existing file for writing. If the second reservation fails, roll back
    // the newly created source before returning.
    let mut source_file = create(source)?;
    let mut manifest_file = match create(manifest) {
        Ok(file) => file,
        Err(err) => {
            drop(source_file);
            return Err(cleanup(source, err));
        }
    };
    let outcome = write(source, &mut source_file, text.as_bytes())
        .and_then(|()| write(manifest, &mut manifest_file, &identities));
    drop(source_file);
    drop(manifest_file);
    outcome.map_err(|err| cleanup(manifest, cleanup(source, err)))
}

fn cleanup(path: &Path, mut error: Diagnostic) -> Diagnostic {
    if let Err(cleanup) = fs::remove_file(path) {
        error.message.push_str(&format!(
            "; failed to remove newly created {}: {cleanup}",
            path.display()
        ));
    }
    error
}

fn write_json_line(value: &impl serde::Serialize) -> Result<(), Diagnostic> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))?;
    writeln!(stdout)
        .and_then(|()| stdout.flush())
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))
}

fn inspect(path: &Path) -> Result<(), Diagnostic> {
    let snapshot = read_snapshot(path)?;
    #[derive(serde::Serialize)]
    struct Inspection<'a> {
        hash: &'a str,
        program: &'a verent::Program,
    }
    let value = Inspection {
        hash: snapshot.hash(),
        program: snapshot.program(),
    };
    write_json_line(&value)
}

fn run_function(path: &Path, args: &[OsString]) -> Result<(), Failure> {
    let invocation = run_args::parse_invocation(args)?;
    let snapshot = read_snapshot(path)?;
    let function = run_args::resolve(&snapshot, invocation.module, invocation.function)?;
    let values = run_args::arguments(&snapshot, function, invocation.args)?;
    let execution =
        execute(&snapshot, &function.id, &values, invocation.steps).map_err(Failure::Fault)?;
    write_json_line(&execution)?;
    Ok(())
}

fn verify_cmd(path: &Path, args: &[OsString]) -> Result<bool, Diagnostic> {
    let snapshot = read_snapshot(path)?;
    let (report, ok) = verify_cli::run_verify(&snapshot, args)?;
    write_json_line(&report)?;
    Ok(ok)
}

fn replay_cmd(snapshot_path: &Path, input_path: &Path) -> Result<bool, Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let bytes = read(input_path, MAX_JSON_BYTES)?;
    let (output, confirmed) = verify_cli::run_replay(&snapshot, &bytes)?;
    write_json_line(&output)?;
    Ok(confirmed)
}

fn check_evidence_cmd(snapshot_path: &Path, input_path: &Path) -> Result<bool, Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let bytes = read(input_path, MAX_JSON_BYTES)?;
    let (output, fresh) = verify_cli::run_check_evidence(&snapshot, &bytes)?;
    write_json_line(&output)?;
    Ok(fresh)
}

fn read_input_or_stdin(path: &Path, limit: usize) -> Result<Vec<u8>, Diagnostic> {
    if path == Path::new("-") {
        let mut bytes = Vec::new();
        io::stdin()
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| diagnostic("io", "/stdin", err.to_string()))?;
        if bytes.len() > limit {
            return Err(diagnostic(
                "resource_limit",
                "/stdin",
                format!("input exceeds {limit} bytes"),
            ));
        }
        Ok(bytes)
    } else {
        read(path, limit)
    }
}

fn api_cmd(snapshot_path: &Path, request_path: &Path) -> Result<bool, Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let bytes = read_input_or_stdin(request_path, MAX_JSON_BYTES)?;
    let response = handle_api_json(&snapshot, &bytes);
    let ok = response.diagnostics.is_empty();
    write_json_line(&response)?;
    Ok(ok)
}

fn apply_cmd(snapshot_path: &Path, ops_path: &Path) -> Result<(), Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let bytes = read_input_or_stdin(ops_path, MAX_JSON_BYTES)?;
    let ops = parse_operations_json(&bytes)?;
    let candidate = apply_edits(&snapshot, &ops)?;
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&candidate.canonical_json())
        .and_then(|()| stdout.flush())
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))
}

fn ensure_parent(path: &Path) -> Result<(), Diagnostic> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| diagnostic("io", path, err.to_string()))?;
        }
    }
    Ok(())
}

fn bench_run_cmd(args: &[OsString]) -> Result<(), Diagnostic> {
    let mut pairs: usize = 3;
    let mut out_jsonl: Option<PathBuf> = None;
    let mut out_report: Option<PathBuf> = None;
    let mut seen_pairs = false;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i]
            .to_str()
            .ok_or_else(|| diagnostic("decode", "/bench", "argument is not UTF-8"))?;
        match flag {
            "--pairs" => {
                if seen_pairs {
                    return Err(diagnostic(
                        "usage",
                        "/bench/pairs",
                        "duplicate --pairs flag",
                    ));
                }
                let val = args.get(i + 1).and_then(|v| v.to_str()).ok_or_else(|| {
                    diagnostic("usage", "/bench/pairs", "--pairs requires a value")
                })?;
                pairs = val
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0 && !val.starts_with('0') && !val.starts_with('+'))
                    .ok_or_else(|| {
                        diagnostic(
                            "usage",
                            "/bench/pairs",
                            "--pairs must be a positive canonical integer",
                        )
                    })?;
                seen_pairs = true;
                i += 2;
            }
            "--out-jsonl" => {
                if out_jsonl.is_some() {
                    return Err(diagnostic(
                        "usage",
                        "/bench/out_jsonl",
                        "duplicate --out-jsonl flag",
                    ));
                }
                let val = args.get(i + 1).filter(|v| !v.is_empty()).ok_or_else(|| {
                    diagnostic("usage", "/bench/out_jsonl", "--out-jsonl requires a path")
                })?;
                out_jsonl = Some(PathBuf::from(val));
                i += 2;
            }
            "--out-report" => {
                if out_report.is_some() {
                    return Err(diagnostic(
                        "usage",
                        "/bench/out_report",
                        "duplicate --out-report flag",
                    ));
                }
                let val = args.get(i + 1).filter(|v| !v.is_empty()).ok_or_else(|| {
                    diagnostic("usage", "/bench/out_report", "--out-report requires a path")
                })?;
                out_report = Some(PathBuf::from(val));
                i += 2;
            }
            other => {
                return Err(diagnostic(
                    "usage",
                    "/bench",
                    format!("unexpected argument {other:?}"),
                ));
            }
        }
    }

    let attempts = run_pilot_benchmark(pairs)?;
    let summary = summarize_attempts(&attempts);
    if let Some(path) = &out_jsonl {
        ensure_parent(path)?;
        write_jsonl(path, &attempts)?;
    }
    if let Some(path) = &out_report {
        ensure_parent(path)?;
        let report = format_markdown_report(&summary, &attempts);
        fs::write(path, report).map_err(|err| diagnostic("io", path, err.to_string()))?;
    }
    write_json_line(&summary)
}

fn bench_summarize_cmd(args: &[OsString]) -> Result<(), Diagnostic> {
    let (runs_path, rest) = args
        .split_first()
        .ok_or_else(|| diagnostic("usage", "/bench/runs", "missing RUNS.jsonl path"))?;
    let mut out_report: Option<PathBuf> = None;
    match rest {
        [] => {}
        [flag, val] if flag == "--out-report" && !val.is_empty() => {
            out_report = Some(PathBuf::from(val));
        }
        _ => {
            return Err(diagnostic(
                "usage",
                "/bench/summarize",
                "expected RUNS.jsonl [--out-report PATH]",
            ));
        }
    }
    let attempts = read_jsonl(Path::new(runs_path))?;
    let summary = summarize_attempts(&attempts);
    if let Some(path) = &out_report {
        ensure_parent(path)?;
        let report = format_markdown_report(&summary, &attempts);
        fs::write(path, report).map_err(|err| diagnostic("io", path, err.to_string()))?;
    }
    write_json_line(&summary)
}

fn emit_target_cmd(
    snapshot_path: &Path,
    args: &[OsString],
    op_path: &str,
    emit_module: fn(&Snapshot) -> Result<String, Diagnostic>,
    emit_harness: fn(&Snapshot, &str) -> Result<String, Diagnostic>,
) -> Result<(), Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let source = match args {
        [] => emit_module(&snapshot)?,
        [flag, target] if flag == "--harness" => {
            let target_str = target
                .to_str()
                .ok_or_else(|| diagnostic("decode", op_path, "target is not UTF-8"))?;
            emit_harness(&snapshot, target_str)?
        }
        _ => {
            return Err(diagnostic(
                "usage",
                op_path,
                "expected SNAPSHOT.json [--harness MODULE.FUNCTION]",
            ));
        }
    };
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(source.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))
}

fn demo_m9_pilot() -> Result<(), Diagnostic> {
    let src = include_str!("../examples/adc_verified.vrn");
    let manifest = include_bytes!("../examples/adc_verified.manifest.json");
    let snap = import_source(src, Some(manifest))?;
    let samples = [0, 1024, 2048, 4096, 4095, 512];
    let report = run_metrology_pilot(&snap, &samples, 3)?;
    println!("Verent M9 simulated metrology & W10 ring-buffer pilot");
    println!("Snapshot hash: {}", report.snapshot_hash);
    println!("Samples: {:?}", samples);
    println!("Outputs (queue): {:?}", report.queue_contents);
    println!(
        "Ring buffer (cap=3, drop_oldest): {:?}",
        report.ring_contents
    );
    println!(
        "Dropped: {}, Faults: {}",
        report.dropped_count, report.fault_count
    );
    for outcome in &report.outcomes {
        if let Some(code) = &outcome.fault_code {
            println!("Fault: sample {} -> {}", outcome.sample, code);
        }
    }
    for c in &report.unverified_target_constraints {
        println!(
            "Unverified target constraint [{}]: {} ({})",
            c.status, c.name, c.detail
        );
    }
    Ok(())
}

fn parse_module_function<'a>(
    target: &'a str,
    path: &str,
) -> Result<(&'a str, &'a str), Diagnostic> {
    target
        .split_once('.')
        .filter(|(m, f)| !m.is_empty() && !f.is_empty() && !f.contains('.'))
        .ok_or_else(|| {
            diagnostic(
                "usage",
                path,
                "expected a qualified name of the form MODULE.FUNCTION",
            )
        })
}

fn compat_cmd(base_path: &Path, candidate_path: &Path) -> Result<(), Diagnostic> {
    let base = read_snapshot(base_path)?;
    let candidate = read_snapshot(candidate_path)?;
    let report = check_compatibility(&base, &candidate);
    write_json_line(&report)
}

fn certify_cmd(snapshot_path: &Path, target: &str) -> Result<(), Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let (module, function) = parse_module_function(target, "/certify/function")?;
    let func = run_args::resolve(&snapshot, module, function)?;
    let certs = emit_certificates(&snapshot, &func.id, &VerifyOptions::default())?;
    write_json_line(&certs)
}

fn verify_cert_cmd(snapshot_path: &Path, cert_path: &Path) -> Result<bool, Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let bytes = read(cert_path, MAX_JSON_BYTES)?;
    let cert: ProofCertificate = serde_json::from_slice(&bytes)
        .map_err(|err| diagnostic("decode", cert_path, err.to_string()))?;
    let result = verify_certificate(&snapshot, &cert)?;
    let valid = result.valid;
    write_json_line(&result)?;
    Ok(valid)
}

fn demo_m10_pilot() -> Result<(), Diagnostic> {
    let req_src = "module telemetry;
type Reading = u16 where 0 <= value <= 4095;
fn scale_reading(raw: Reading) -> u32
    requires raw <= 1000u16
    ensures result <= 3300u32
{
    return (widen<u32>(raw) * 3300u32) / 4095u32;
}
fn read_mv(sample: Reading) -> u32
    requires sample <= 1000u16
    ensures result <= 3300u32
{
    return scale_reading(sample);
}";
    let base_snap = import_source(req_src, None)?;
    let scale_id = base_snap
        .resolve("telemetry", "scale_reading")
        .expect("scale_reading")
        .to_owned();
    let caller_id = base_snap
        .resolve("telemetry", "read_mv")
        .expect("read_mv")
        .to_owned();
    let scale_rev = base_snap.revision(&scale_id).expect("rev").to_owned();

    let mut graph = RequirementGraph {
        schema: 1,
        requirements: vec![Requirement {
            id: "REQ-ADC-RANGE".into(),
            title: "Telemetry scaling input range".into(),
            statement: "telemetry.scale_reading accepts 0..=1000".into(),
            owner: "lead_eng".into(),
            targets: vec![scale_id.clone()],
            status: RequirementStatus::Active,
        }],
        decisions: vec![Decision {
            id: "DEC-001".into(),
            title: "Initial telemetry ceiling".into(),
            rationale: "Calibrated low-range mode".into(),
            requirements: vec!["REQ-ADC-RANGE".into()],
            supersedes: vec![],
            approver: Some("lead_eng".into()),
        }],
    };

    let mut repo = Repository::new(base_snap, Policy::default());
    let ops = vec![EditOp::ReplaceContractsVrn {
        entity: scale_id.clone(),
        expected_entity_revision: scale_rev,
        requires_vrn: vec!["raw <= 2000u16".into()],
        ensures_vrn: vec!["result <= 3300u32".into()],
    }];

    // 1. Unapproved / self-approved change fails atomically without mutating repo or graph.
    let unapproved_err = governed_requirement_change(
        &mut repo,
        &mut graph,
        "REQ-ADC-RANGE",
        "telemetry.scale_reading accepts 0..=2000",
        Decision {
            id: "DEC-002".into(),
            title: "Expand telemetry ceiling".into(),
            rationale: "High-range mode".into(),
            requirements: vec!["REQ-ADC-RANGE".into()],
            supersedes: vec!["DEC-001".into()],
            approver: None,
        },
        ops.clone(),
        None,
        "dev_agent",
    )
    .expect_err("unapproved change must reject");

    // 2. Approved governed requirement change commits atomically and propagates impact.
    let preview = apply_edits(repo.current(), &ops)?;
    let approval = Approval {
        id: "APP-002".into(),
        approver: "lead_eng".into(),
        base_snapshot_hash: repo.current_hash().to_owned(),
        candidate_snapshot_hash: preview.hash().to_owned(),
        approved_entities: vec![scale_id.clone()],
        rationale: "Verified compatibility with caller telemetry.read_mv".into(),
    };
    let req_report = governed_requirement_change(
        &mut repo,
        &mut graph,
        "REQ-ADC-RANGE",
        "telemetry.scale_reading accepts 0..=2000",
        Decision {
            id: "DEC-002".into(),
            title: "Expand telemetry ceiling".into(),
            rationale: "High-range mode".into(),
            requirements: vec!["REQ-ADC-RANGE".into()],
            supersedes: vec!["DEC-001".into()],
            approver: Some("lead_eng".into()),
        },
        ops,
        Some(approval),
        "dev_agent",
    )?;

    // 3. Verified optimisation with differential C11 checking and certificate validation.
    let opt_src = "module math;
type Small = u16 where 0 <= value <= 100;
fn compute(x: Small) -> u32
    ensures result == widen<u32>(x) * 2u32
{
    let a: u32 = widen<u32>(x);
    let b: u32 = widen<u32>(x);
    return a + b;
}";
    let opt_base = import_source(opt_src, None)?;
    let compute_id = opt_base
        .resolve("math", "compute")
        .expect("compute")
        .to_owned();
    let compute_rev = opt_base.revision(&compute_id).expect("rev").to_owned();

    let candidates = vec![
        CandidateSpec {
            id: "cand_faulty".into(),
            label: "constant zero".into(),
            ops: vec![EditOp::ReplaceBodyVrn {
                entity: compute_id.clone(),
                expected_entity_revision: compute_rev.clone(),
                body_vrn: "return 0u32;".into(),
            }],
        },
        CandidateSpec {
            id: "cand_breaking".into(),
            label: "contract-weakening edit".into(),
            ops: vec![EditOp::ReplaceContractsVrn {
                entity: compute_id.clone(),
                expected_entity_revision: compute_rev.clone(),
                requires_vrn: vec![],
                ensures_vrn: vec!["result <= 200u32".into()],
            }],
        },
        CandidateSpec {
            id: "cand_baseline".into(),
            label: "baseline".into(),
            ops: vec![],
        },
        CandidateSpec {
            id: "cand_optimized".into(),
            label: "single multiply".into(),
            ops: vec![EditOp::ReplaceBodyVrn {
                entity: compute_id.clone(),
                expected_entity_revision: compute_rev,
                body_vrn: "return widen<u32>(x) * 2u32;".into(),
            }],
        },
    ];
    let bench_inputs: Vec<Vec<Value>> = [0, 10, 25, 50, 100]
        .into_iter()
        .map(|v| {
            vec![Value::Int {
                ty: Primitive::U16,
                value: v,
            }]
        })
        .collect();
    let synth = rank_candidates(
        &opt_base,
        &compute_id,
        &candidates,
        &bench_inputs,
        &VerifyOptions::default(),
        true,
    )?;
    let winner = synth
        .ranked
        .first()
        .filter(|c| c.accepted)
        .expect("accepted optimization winner");

    println!("Verent M10 governed requirements & verified optimisation pilot");
    println!(
        "Governed req change: unapproved rejected ({}), approved committed {} -> {}",
        unapproved_err.code, req_report.base_hash, req_report.candidate_hash
    );
    println!(
        "Requirement {} graph_hash={}, direct_targets={:?}, transitive_dependents={:?} (caller={})",
        req_report.requirement_id,
        req_report.graph_hash,
        req_report.impact.direct_targets,
        req_report.impact.transitive_dependents,
        caller_id
    );
    println!(
        "Synthesis winner: {} | baseline_steps={} -> winner_steps={} (reduction={:.2}%), certs={}/{}, c11_differential_ok={:?}",
        winner.id,
        synth.baseline_total_steps,
        winner.metrics.total_steps,
        winner.metrics.step_reduction_pct,
        winner.metrics.certified_obligations,
        winner.metrics.total_obligations,
        winner.metrics.c11_differential_ok
    );
    Ok(())
}

fn run(args: &[OsString]) -> Result<bool, Failure> {
    match args {
        [] => help(),
        [flag] if flag == "--help" => help(),
        [flag] if flag == "--version" => println!("verent {}", env!("CARGO_PKG_VERSION")),
        [command, example] if command == "demo" && example == "add" => {
            demo::run().map_err(|err| diagnostic("demo", "/", err.to_string()))?;
        }
        [command, example] if command == "demo" && example == "adc-slice" => {
            adc_slice_demo::run().map_err(|err| diagnostic("demo", "/", err.to_string()))?;
        }
        [command, example] if command == "demo" && example == "m9-pilot" => {
            demo_m9_pilot()?;
        }
        [command, example] if command == "demo" && example == "m10-pilot" => {
            demo_m10_pilot()?;
        }
        [command, snapshot, rest @ ..] if command == "emit-c" => {
            emit_target_cmd(Path::new(snapshot), rest, "/emit_c", emit_c, emit_c_harness)?;
        }
        [command, snapshot, rest @ ..] if command == "emit-llvm" => {
            emit_target_cmd(
                Path::new(snapshot),
                rest,
                "/emit_llvm",
                emit_llvm,
                emit_llvm_harness,
            )?;
        }
        [command, base, candidate] if command == "compat" => {
            compat_cmd(Path::new(base), Path::new(candidate))?;
        }
        [command, snapshot, target] if command == "certify" => {
            let target_str = target
                .to_str()
                .ok_or_else(|| diagnostic("decode", "/certify", "target is not UTF-8"))?;
            certify_cmd(Path::new(snapshot), target_str)?;
        }
        [command, snapshot, cert] if command == "verify-cert" => {
            return Ok(verify_cert_cmd(Path::new(snapshot), Path::new(cert))?);
        }
        [command, source] if command == "import" => import(Path::new(source), None)?,
        [command, source, manifest] if command == "import" => {
            import(Path::new(source), Some(Path::new(manifest)))?
        }
        [command, snapshot, source, manifest] if command == "export" => {
            export(Path::new(snapshot), Path::new(source), Path::new(manifest))?
        }
        [command, snapshot] if command == "inspect" => inspect(Path::new(snapshot))?,
        [command, snapshot, rest @ ..] if command == "run" => {
            run_function(Path::new(snapshot), rest)?
        }
        [command, snapshot, rest @ ..] if command == "verify" => {
            return Ok(verify_cmd(Path::new(snapshot), rest)?);
        }
        [command, snapshot, evidence] if command == "replay" => {
            return Ok(replay_cmd(Path::new(snapshot), Path::new(evidence))?);
        }
        [command, snapshot, evidence] if command == "check-evidence" => {
            return Ok(check_evidence_cmd(
                Path::new(snapshot),
                Path::new(evidence),
            )?);
        }
        [command, snapshot, request] if command == "api" => {
            return Ok(api_cmd(Path::new(snapshot), Path::new(request))?);
        }
        [command, snapshot, ops] if command == "apply" => {
            apply_cmd(Path::new(snapshot), Path::new(ops))?;
        }
        [command] if command == "schema" => {
            write_json_line(&schema_json())?;
        }
        [command, sub, rest @ ..] if command == "bench" && sub == "run" => {
            bench_run_cmd(rest)?;
        }
        [command, sub, rest @ ..] if command == "bench" && sub == "summarize" => {
            bench_summarize_cmd(rest)?;
        }
        [command, sub, out_dir] if command == "bench" && sub == "scale-fixture" => {
            let summary = write_w7_scale_fixture(Path::new(out_dir))?;
            write_json_line(&summary)?;
        }
        _ => {
            return Err(Failure::Diagnostic(diagnostic(
                "usage",
                "/",
                "Unknown arguments. Run verent --help for usage.",
            )))
        }
    }
    Ok(true)
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match run(&args) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(failure) => {
            let mut stderr = io::stderr().lock();
            let _ = match failure {
                Failure::Diagnostic(error) => serde_json::to_writer(&mut stderr, &error),
                Failure::Fault(fault) => serde_json::to_writer(&mut stderr, &fault),
            };
            let _ = writeln!(stderr);
            std::process::ExitCode::FAILURE
        }
    }
}
