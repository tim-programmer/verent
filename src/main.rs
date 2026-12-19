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
    apply_edits, emit_c, emit_c_harness, execute, export_source, format_markdown_report,
    handle_api_json, import_source, parse_operations_json, read_jsonl, run_metrology_pilot,
    run_pilot_benchmark, schema_json, summarize_attempts, write_jsonl, write_w7_scale_fixture,
    Diagnostic, Fault, Snapshot, MAX_JSON_BYTES, MAX_MANIFEST_BYTES, MAX_SOURCE_BYTES,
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

fn emit_c_cmd(snapshot_path: &Path, args: &[OsString]) -> Result<(), Diagnostic> {
    let snapshot = read_snapshot(snapshot_path)?;
    let source = match args {
        [] => emit_c(&snapshot)?,
        [flag, target] if flag == "--harness" => {
            let target_str = target
                .to_str()
                .ok_or_else(|| diagnostic("decode", "/emit_c", "target is not UTF-8"))?;
            emit_c_harness(&snapshot, target_str)?
        }
        _ => {
            return Err(diagnostic(
                "usage",
                "/emit_c",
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
        [command, snapshot, rest @ ..] if command == "emit-c" => {
            emit_c_cmd(Path::new(snapshot), rest)?;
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
