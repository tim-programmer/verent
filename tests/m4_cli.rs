//! Independent M4 CLI acceptance tests for `verent verify`, `verent replay`, and
//! `verent check-evidence`. Expectations derive from `docs/SPECIFICATION.md` §12.4–§12.5.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::import_source;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m4-cli-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, bytes).expect("write scratch file");
        path
    }

    #[cfg(unix)]
    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.write(name, body.as_bytes());
        let mut perms = fs::metadata(&path).expect("stat script").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod +x script");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(args)
        .output()
        .expect("launch verent binary")
}

fn parse_stdout_json_single_lf(output: &Output, label: &str) -> Value {
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr for {label}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.ends_with(b"\n") && !output.stdout.ends_with(b"\n\n"),
        "expected single trailing LF on stdout for {label}: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON stdout for {label}: {err}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn assert_diagnostic(output: Output, label: &str) -> Value {
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit code 1 for {label}, got {:?}",
        output.status.code()
    );
    assert!(
        output.stdout.is_empty(),
        "expected empty stdout on setup error for {label}: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        output.stderr.ends_with(b"\n"),
        "expected trailing LF on stderr diagnostic for {label}: {:?}",
        output.stderr
    );
    let value: Value = serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "expected Diagnostic JSON on stderr for {label}: {err}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let obj = value.as_object().expect("diagnostic must be JSON object");
    assert_eq!(
        obj.len(),
        4,
        "unexpected diagnostic fields for {label}: {value}"
    );
    assert!(value["code"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(value["path"].as_str().is_some_and(|s| s.starts_with('/')));
    assert!(value["message"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(value.get("entity").is_some());
    value
}

fn json_contains_status(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(s) => s == needle,
        Value::Array(items) => items.iter().any(|item| json_contains_status(item, needle)),
        Value::Object(map) => map.values().any(|v| json_contains_status(v, needle)),
        _ => false,
    }
}

fn write_snapshot_from_source(scratch: &Scratch, name: &str, src: &str) -> PathBuf {
    let snap = import_source(src, None).expect("valid CLI fixture source");
    scratch.write(name, &snap.canonical_json())
}

fn adc_verified_example_bytes() -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(root.join("adc_verified.vrn")).expect("read adc_verified.vrn");
    let manifest = fs::read(root.join("adc_verified.manifest.json")).expect("read manifest");
    import_source(&src, Some(&manifest))
        .expect("import adc_verified")
        .canonical_json()
}

const ADC_CONST_ZERO_SRC: &str = r#"
module metrology;

type Adc12 = u16 where 0 <= value <= 4095;

fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures sample == 0u16 ==> result == 0u32
    ensures sample == 4095u16 ==> result == 3300u32
{
    return 0u32;
}
"#;

const ADC_BOUND_EDITED_SRC: &str = r#"
module metrology;

type Adc12 = u16 where 0 <= value <= 4094;

fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures sample == 0u16 ==> result == 0u32
    ensures sample == 4095u16 ==> result == 3300u32
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}
"#;

#[test]
fn cli_verify_adc_verified_exits_zero_with_all_verified_non_vacuous_report() {
    let scratch = Scratch::new();
    let snap_path = scratch.write("adc_verified.json", &adc_verified_example_bytes());
    let output = run_cli(&["verify", snap_path.to_str().unwrap(), "metrology.adc_to_mv"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = parse_stdout_json_single_lf(&output, "verify adc_verified");
    let obligations = report["obligations"]
        .as_array()
        .expect("VerifyReport obligations array");
    assert!(!obligations.is_empty());
    for ob in obligations {
        assert_eq!(ob["schema"], 1);
        assert_eq!(ob["status"], "VERIFIED", "obligation: {ob}");
        assert_eq!(ob["vacuous"], false, "obligation: {ob}");
        assert_eq!(ob["verifier"], "verent-exact:1", "obligation: {ob}");
    }
}

#[test]
fn cli_verify_constant_zero_exits_one_and_emits_replayed_counterexample() {
    let scratch = Scratch::new();
    let snap_path = write_snapshot_from_source(&scratch, "adc_zero.json", ADC_CONST_ZERO_SRC);
    let output = run_cli(&["verify", snap_path.to_str().unwrap(), "metrology.adc_to_mv"]);
    assert_eq!(output.status.code(), Some(1));
    let report = parse_stdout_json_single_lf(&output, "verify adc_zero");
    let obligations = report["obligations"].as_array().expect("obligations array");
    let disproved = obligations
        .iter()
        .find(|ob| ob["status"] == "DISPROVED")
        .expect("expected DISPROVED obligation in report");
    assert_eq!(disproved["kind"], "POSTCONDITION");
    assert_eq!(disproved["vacuous"], false);
    let ce = &disproved["counterexample"];
    assert_eq!(ce["replayed"], true);
    assert_eq!(ce["args"], json!([{"int": {"ty": "u16", "value": "4095"}}]));
    assert_eq!(ce["observed"], json!({"int": {"ty": "u32", "value": "0"}}));
    assert!(ce["fault"].is_null());
}

#[test]
fn cli_verify_vacuous_function_exits_one_with_vacuous_flags() {
    let scratch = Scratch::new();
    let src = "module m;\nfn f(x: u8) -> u8\n    requires false\n    ensures result == x\n{\n    return x;\n}\n";
    let snap_path = write_snapshot_from_source(&scratch, "vacuous.json", src);
    let output = run_cli(&["verify", snap_path.to_str().unwrap(), "m.f"]);
    assert_eq!(output.status.code(), Some(1));
    let report = parse_stdout_json_single_lf(&output, "verify vacuous");
    let obligations = report["obligations"].as_array().expect("obligations array");
    let pre = obligations
        .iter()
        .find(|ob| ob["kind"] == "PRECONDITION_SAT")
        .expect("precondition_sat");
    assert_eq!(pre["status"], "DISPROVED");
    assert!(
        obligations
            .iter()
            .any(|ob| ob["kind"] == "POSTCONDITION" && ob["vacuous"] == true),
        "dependent postcondition must be vacuous: {report}"
    );
}

#[test]
fn cli_replay_accepts_evidence_and_counterexample_and_rejects_tampered() {
    let scratch = Scratch::new();
    let snap_path = write_snapshot_from_source(&scratch, "adc_zero.json", ADC_CONST_ZERO_SRC);
    let verify_out = run_cli(&["verify", snap_path.to_str().unwrap(), "metrology.adc_to_mv"]);
    let report = parse_stdout_json_single_lf(&verify_out, "verify for replay");
    let obligations = report["obligations"].as_array().unwrap();
    let disproved = obligations
        .iter()
        .find(|ob| ob["status"] == "DISPROVED")
        .expect("disproved evidence")
        .clone();

    // Confirmed failure via Evidence JSON -> exit 0.
    let ev_path = scratch.write("evidence.json", &serde_json::to_vec(&disproved).unwrap());
    let ok_ev = run_cli(&[
        "replay",
        snap_path.to_str().unwrap(),
        ev_path.to_str().unwrap(),
    ]);
    assert_eq!(
        ok_ev.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_ev.stderr)
    );
    parse_stdout_json_single_lf(&ok_ev, "replay valid evidence");

    // Confirmed failure via bare Counterexample JSON -> exit 0.
    let ce = disproved["counterexample"].clone();
    let ce_path = scratch.write("counterexample.json", &serde_json::to_vec(&ce).unwrap());
    let ok_ce = run_cli(&[
        "replay",
        snap_path.to_str().unwrap(),
        ce_path.to_str().unwrap(),
    ]);
    assert_eq!(
        ok_ce.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_ce.stderr)
    );
    parse_stdout_json_single_lf(&ok_ce, "replay valid counterexample");

    // Tampered non-failing counterexample (sample = 0, observed = 0) -> exit 1.
    let mut non_failing = ce.clone();
    non_failing["args"] = json!([{"int": {"ty": "u16", "value": "0"}}]);
    let nf_path = scratch.write(
        "non_failing.json",
        &serde_json::to_vec(&non_failing).unwrap(),
    );
    let fail_nf = run_cli(&[
        "replay",
        snap_path.to_str().unwrap(),
        nf_path.to_str().unwrap(),
    ]);
    assert_eq!(fail_nf.status.code(), Some(1));

    // Tampered wrong observed value (sample = 4095, observed = 3300) -> exit 1.
    let mut wrong_obs = ce;
    wrong_obs["observed"] = json!({"int": {"ty": "u32", "value": "3300"}});
    let wo_path = scratch.write("wrong_obs.json", &serde_json::to_vec(&wrong_obs).unwrap());
    let fail_wo = run_cli(&[
        "replay",
        snap_path.to_str().unwrap(),
        wo_path.to_str().unwrap(),
    ]);
    assert_eq!(fail_wo.status.code(), Some(1));
}

#[test]
fn cli_check_evidence_distinguishes_fresh_from_stale_for_evidence_and_report() {
    let scratch = Scratch::new();
    let fresh_snap = scratch.write("adc_verified.json", &adc_verified_example_bytes());
    let edited_body_snap =
        write_snapshot_from_source(&scratch, "adc_zero.json", ADC_CONST_ZERO_SRC);
    let edited_bound_snap =
        write_snapshot_from_source(&scratch, "adc_bound.json", ADC_BOUND_EDITED_SRC);

    let verify_out = run_cli(&[
        "verify",
        fresh_snap.to_str().unwrap(),
        "metrology.adc_to_mv",
    ]);
    assert_eq!(verify_out.status.code(), Some(0));
    let report = parse_stdout_json_single_lf(&verify_out, "verify for check-evidence");
    let report_path = scratch.write("report.json", &verify_out.stdout);
    let one_ev = report["obligations"].as_array().unwrap()[0].clone();
    let ev_path = scratch.write("evidence.json", &serde_json::to_vec(&one_ev).unwrap());

    // Fresh full report -> exit 0, no STALE.
    let fresh_rep = run_cli(&[
        "check-evidence",
        fresh_snap.to_str().unwrap(),
        report_path.to_str().unwrap(),
    ]);
    assert_eq!(fresh_rep.status.code(), Some(0));
    let fresh_rep_json = parse_stdout_json_single_lf(&fresh_rep, "check-evidence fresh report");
    assert!(!json_contains_status(&fresh_rep_json, "STALE"));

    // Fresh single evidence -> exit 0, no STALE.
    let fresh_ev = run_cli(&[
        "check-evidence",
        fresh_snap.to_str().unwrap(),
        ev_path.to_str().unwrap(),
    ]);
    assert_eq!(fresh_ev.status.code(), Some(0));
    let fresh_ev_json = parse_stdout_json_single_lf(&fresh_ev, "check-evidence fresh evidence");
    assert!(!json_contains_status(&fresh_ev_json, "STALE"));

    // Edited body -> exit 1, STALE.
    let stale_body = run_cli(&[
        "check-evidence",
        edited_body_snap.to_str().unwrap(),
        report_path.to_str().unwrap(),
    ]);
    assert_eq!(stale_body.status.code(), Some(1));
    let stale_body_json = parse_stdout_json_single_lf(&stale_body, "check-evidence stale body");
    assert!(json_contains_status(&stale_body_json, "STALE"));

    // Edited refined bound -> exit 1, STALE.
    let stale_bound = run_cli(&[
        "check-evidence",
        edited_bound_snap.to_str().unwrap(),
        ev_path.to_str().unwrap(),
    ]);
    assert_eq!(stale_bound.status.code(), Some(1));
    let stale_bound_json = parse_stdout_json_single_lf(&stale_bound, "check-evidence stale bound");
    assert!(json_contains_status(&stale_bound_json, "STALE"));
}

#[cfg(unix)]
#[test]
fn cli_verify_accepts_solver_and_timeout_flags() {
    let scratch = Scratch::new();
    let src = r#"
module m;
fn roundtrip(x: u64) -> u64
    requires x <= 100000u64
    ensures result == x
{
    return (x + 1u64) - 1u64;
}
"#;
    let snap_path = write_snapshot_from_source(&scratch, "large.json", src);
    let mock_unknown = scratch.write_script("unknown_solver.sh", "#!/bin/sh\necho unknown\n");

    let out = run_cli(&[
        "verify",
        snap_path.to_str().unwrap(),
        "m.roundtrip",
        "--solver",
        mock_unknown.to_str().unwrap(),
        "--timeout-ms",
        "500",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let report = parse_stdout_json_single_lf(&out, "verify with mock unknown solver");
    assert!(json_contains_status(&report, "UNKNOWN"));

    let missing_solver = scratch.path("nonexistent_solver");
    let miss_out = run_cli(&[
        "verify",
        snap_path.to_str().unwrap(),
        "m.roundtrip",
        "--solver",
        missing_solver.to_str().unwrap(),
        "--timeout-ms",
        "500",
    ]);
    assert_eq!(miss_out.status.code(), Some(1));
    let miss_report = parse_stdout_json_single_lf(&miss_out, "verify with missing solver");
    assert!(json_contains_status(&miss_report, "UNKNOWN"));
}

#[test]
fn cli_m4_setup_errors_exit_one_with_diagnostic_json_on_stderr() {
    let scratch = Scratch::new();
    let snap_path = scratch.write("adc_verified.json", &adc_verified_example_bytes());
    let bad_json = scratch.write("malformed.json", b"{not json");
    let missing = scratch.path("missing.json");

    let snap = snap_path.to_str().unwrap();
    let bad = bad_json.to_str().unwrap();
    let miss = missing.to_str().unwrap();

    for (label, args) in [
        ("verify_missing_args", vec!["verify"]),
        (
            "verify_missing_snapshot",
            vec!["verify", miss, "metrology.adc_to_mv"],
        ),
        (
            "verify_malformed_snapshot",
            vec!["verify", bad, "metrology.adc_to_mv"],
        ),
        (
            "verify_unknown_function",
            vec!["verify", snap, "metrology.no_such_fn"],
        ),
        (
            "verify_bad_target_syntax",
            vec!["verify", snap, "not_qualified"],
        ),
        (
            "verify_missing_solver_arg",
            vec!["verify", snap, "metrology.adc_to_mv", "--solver"],
        ),
        (
            "verify_missing_timeout_arg",
            vec!["verify", snap, "metrology.adc_to_mv", "--timeout-ms"],
        ),
        (
            "verify_non_numeric_timeout",
            vec!["verify", snap, "metrology.adc_to_mv", "--timeout-ms", "abc"],
        ),
        (
            "verify_negative_timeout",
            vec!["verify", snap, "metrology.adc_to_mv", "--timeout-ms", "-5"],
        ),
        (
            "verify_unknown_flag",
            vec!["verify", snap, "metrology.adc_to_mv", "--bogus"],
        ),
        (
            "verify_extra_arg",
            vec!["verify", snap, "metrology.adc_to_mv", "extra"],
        ),
        ("replay_missing_args", vec!["replay", snap]),
        ("replay_missing_snapshot", vec!["replay", miss, bad]),
        ("replay_missing_input", vec!["replay", snap, miss]),
        ("replay_malformed_snapshot", vec!["replay", bad, snap]),
        ("replay_malformed_input", vec!["replay", snap, bad]),
        ("check_missing_args", vec!["check-evidence", snap]),
        ("check_missing_snapshot", vec!["check-evidence", miss, bad]),
        ("check_missing_input", vec!["check-evidence", snap, miss]),
        (
            "check_malformed_snapshot",
            vec!["check-evidence", bad, snap],
        ),
        ("check_malformed_input", vec!["check-evidence", snap, bad]),
    ] {
        assert_diagnostic(run_cli(&args), label);
    }
}
