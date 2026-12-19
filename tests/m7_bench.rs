//! Independent M7 benchmark harness, statistical integrity, JSONL round-trip, report honesty,
//! and CLI tests. Expectations derive strictly from `docs/SPECIFICATION.md` §15, D028,
//! `benchmarks/m7_variants.json`, and `benchmarks/oracles/m7_oracles.json`.

use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{
    format_markdown_report, read_jsonl, run_pilot_benchmark, summarize_attempts, write_jsonl, Arm,
    AttemptRecord, FailureMode,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m7-bench-{}-{}",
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

fn assert_diagnostic_stderr(output: Output, label: &str) -> Json {
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit 1 for {label}, got {:?}",
        output.status.code()
    );
    assert!(
        output.stdout.is_empty(),
        "expected empty stdout for {label}: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        output.stderr.ends_with(b"\n"),
        "expected LF on stderr diagnostic for {label}"
    );
    let value: Json = serde_json::from_slice(&output.stderr).expect("Diagnostic JSON on stderr");
    assert_eq!(value.as_object().expect("diagnostic object").len(), 4);
    assert!(value["code"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(value["path"].as_str().is_some_and(|s| s.starts_with('/')));
    assert!(value["message"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(value.get("entity").is_some());
    value
}

#[allow(clippy::too_many_arguments)]
fn make_attempt(
    variant_id: &str,
    arm: Arm,
    pair_index: usize,
    input_bytes: usize,
    tool_calls: usize,
    unrelated_edits: usize,
    oracle_passed: bool,
    round_trip_ok: bool,
    stale_rejected: bool,
    counterexample_replayed: Option<bool>,
    failure_mode: Option<FailureMode>,
) -> AttemptRecord {
    AttemptRecord {
        variant_id: variant_id.into(),
        task: "W1".into(),
        arm,
        pair_index,
        seed: 1000 + pair_index as u64,
        model_id: "scripted-reference-workflow".into(),
        token_count_source: "estimated_bytes_div_4".into(),
        input_bytes,
        output_bytes: 100,
        est_tokens: (input_bytes + 3) / 4,
        tool_calls,
        changed_entities: vec!["fn_adc_to_mv".into()],
        unrelated_edits,
        oracle_passed,
        round_trip_ok,
        stale_rejected,
        counterexample_replayed,
        elapsed_ms: 10,
        failure_mode,
        notes: "synthetic test record".into(),
    }
}

fn as_f64(value: &Json) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_u64().map(|n| n as f64))
        .unwrap_or_else(|| panic!("expected numeric JSON value, got {value}"))
}

#[test]
fn frozen_variants_and_hidden_oracles_match_and_separate_visibility() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("benchmarks");
    let variants_doc: Json = serde_json::from_str(
        &fs::read_to_string(root.join("m7_variants.json")).expect("read m7_variants.json"),
    )
    .expect("parse m7_variants.json");
    let oracles_doc: Json = serde_json::from_str(
        &fs::read_to_string(root.join("oracles").join("m7_oracles.json"))
            .expect("read m7_oracles.json"),
    )
    .expect("parse m7_oracles.json");

    assert_eq!(variants_doc["schema"], 1);
    assert_eq!(variants_doc["budget"]["max_time_secs"], 1800);
    assert_eq!(variants_doc["budget"]["max_tokens"], 32000);
    assert_eq!(variants_doc["default_pairs"], 3);

    let variants = variants_doc["variants"].as_array().expect("variants array");
    assert_eq!(variants.len(), 10);

    let mut task_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut variant_ids = BTreeSet::new();
    for variant in variants {
        let id = variant["id"].as_str().expect("variant id");
        let task = variant["task"].as_str().expect("variant task");
        assert!(variant_ids.insert(id.to_string()), "duplicate variant {id}");
        *task_counts.entry(task).or_default() += 1;
        // Variants file must not embed hidden oracle assertions.
        assert!(variant.get("oracle").is_none());
        assert!(variant.get("oracles").is_none());
        assert!(variant.get("expected_name").is_none());
    }
    assert_eq!(task_counts.get("W1"), Some(&4));
    assert_eq!(task_counts.get("W2"), Some(&3));
    assert_eq!(task_counts.get("W7"), Some(&3));

    assert_eq!(oracles_doc["schema"], 1);
    let visibility = oracles_doc["visibility"]
        .as_str()
        .expect("oracle visibility")
        .to_ascii_lowercase();
    assert!(visibility.contains("hidden"));

    let oracles = oracles_doc["oracles"].as_array().expect("oracles array");
    assert_eq!(oracles.len(), 10);
    let oracle_ids: BTreeSet<String> = oracles
        .iter()
        .map(|o| {
            o["variant_id"]
                .as_str()
                .expect("oracle variant_id")
                .to_string()
        })
        .collect();
    assert_eq!(oracle_ids, variant_ids);
}

#[test]
fn run_pilot_benchmark_produces_60_paired_deterministic_reference_attempts() {
    let run_a = run_pilot_benchmark(3).expect("pilot benchmark run A");
    let run_b = run_pilot_benchmark(3).expect("pilot benchmark run B");
    assert_eq!(run_a.len(), 60);
    assert_eq!(run_b.len(), 60);

    // Deterministic seeds and structural metrics across repeat runs.
    for (a, b) in run_a.iter().zip(&run_b) {
        assert_eq!(a.variant_id, b.variant_id);
        assert_eq!(a.arm, b.arm);
        assert_eq!(a.pair_index, b.pair_index);
        assert_eq!(a.seed, b.seed);
        assert_eq!(a.input_bytes, b.input_bytes);
        assert_eq!(a.output_bytes, b.output_bytes);
        assert_eq!(a.est_tokens, b.est_tokens);
        assert_eq!(a.tool_calls, b.tool_calls);
        assert_eq!(a.unrelated_edits, b.unrelated_edits);
        assert_eq!(a.oracle_passed, b.oracle_passed);
        assert_eq!(a.round_trip_ok, b.round_trip_ok);
        assert_eq!(a.stale_rejected, b.stale_rejected);
        assert_eq!(a.counterexample_replayed, b.counterexample_replayed);
        assert_eq!(a.failure_mode, b.failure_mode);
    }

    let mut text_keys = BTreeSet::new();
    let mut sem_keys = BTreeSet::new();
    let mut text_seeds: BTreeMap<(String, usize), u64> = BTreeMap::new();
    let mut sem_seeds: BTreeMap<(String, usize), u64> = BTreeMap::new();

    for rec in &run_a {
        assert_eq!(rec.model_id, "scripted-reference-workflow");
        assert_eq!(rec.token_count_source, "estimated_bytes_div_4");
        assert!(rec.oracle_passed, "failed oracle: {rec:?}");
        assert!(rec.round_trip_ok, "failed round trip: {rec:?}");
        assert!(rec.stale_rejected, "failed stale rejection: {rec:?}");
        assert_eq!(
            rec.unrelated_edits, 0,
            "unexpected unrelated edits: {rec:?}"
        );
        assert!(rec.failure_mode.is_none(), "unexpected failure: {rec:?}");
        assert!(
            rec.est_tokens <= 32_000,
            "exceeded 32k token budget: {rec:?}"
        );

        let key = (rec.variant_id.clone(), rec.pair_index);
        match rec.arm {
            Arm::Text => {
                assert!(text_keys.insert(key.clone()));
                text_seeds.insert(key, rec.seed);
            }
            Arm::Semantic => {
                assert!(sem_keys.insert(key.clone()));
                sem_seeds.insert(key, rec.seed);
            }
        }
    }
    assert_eq!(text_keys.len(), 30);
    assert_eq!(text_keys, sem_keys);
    assert_eq!(text_seeds, sem_seeds, "paired arms must share seeds");

    // On `w7_large_context_rename`, semantic context packaging MUST use strictly fewer input
    // bytes than full-file text export/edit.
    let large_text_bytes = run_a
        .iter()
        .find(|r| r.variant_id == "w7_large_context_rename" && r.arm == Arm::Text)
        .expect("large text")
        .input_bytes;
    let large_sem_bytes = run_a
        .iter()
        .find(|r| r.variant_id == "w7_large_context_rename" && r.arm == Arm::Semantic)
        .expect("large semantic")
        .input_bytes;
    assert!(
        large_sem_bytes < large_text_bytes,
        "expected semantic input_bytes ({large_sem_bytes}) < text ({large_text_bytes}) on w7_large_context_rename"
    );
}

#[test]
fn summarize_attempts_computes_exact_stats_and_includes_all_failures() {
    // Odd count (n = 5) on Text arm:
    // input_bytes = [100, 200, 300, 400, 1000] -> min=100, median=300, max=1000,
    // Q1=200 (or 150 exclusive), Q3=400 (or 700 exclusive).
    // Includes 1 OracleFailed and 1 VerificationFailed (neither dropped!).
    // Even count (n = 4) on Semantic arm:
    // input_bytes = [10, 20, 30, 200000] (includes BudgetExceeded, InvalidEdit, ToolError!).
    // min=10, median=25, max=200000.
    let attempts = vec![
        make_attempt(
            "v1",
            Arm::Text,
            0,
            100,
            2,
            0,
            true,
            true,
            true,
            Some(true),
            None,
        ),
        make_attempt("v2", Arm::Text, 0, 200, 4, 1, true, true, true, None, None),
        make_attempt(
            "v3",
            Arm::Text,
            0,
            300,
            6,
            0,
            true,
            false,
            true,
            Some(false),
            None,
        ),
        make_attempt(
            "v4",
            Arm::Text,
            0,
            400,
            8,
            2,
            false,
            true,
            false,
            None,
            Some(FailureMode::OracleFailed),
        ),
        make_attempt(
            "v5",
            Arm::Text,
            0,
            1000,
            10,
            0,
            false,
            false,
            true,
            Some(true),
            Some(FailureMode::VerificationFailed),
        ),
        make_attempt(
            "v1",
            Arm::Semantic,
            0,
            10,
            1,
            0,
            true,
            true,
            true,
            Some(true),
            None,
        ),
        make_attempt(
            "v2",
            Arm::Semantic,
            0,
            20,
            2,
            0,
            false,
            true,
            true,
            None,
            Some(FailureMode::InvalidEdit),
        ),
        make_attempt(
            "v3",
            Arm::Semantic,
            0,
            30,
            3,
            0,
            false,
            true,
            true,
            None,
            Some(FailureMode::ToolError),
        ),
        make_attempt(
            "v4",
            Arm::Semantic,
            0,
            200_000,
            4,
            0,
            false,
            false,
            false,
            None,
            Some(FailureMode::BudgetExceeded),
        ),
    ];

    let summary = summarize_attempts(&attempts);
    let sj = serde_json::to_value(&summary).expect("serialize BenchmarkSummary");
    let text = &sj["text"];
    let sem = &sj["semantic"];

    assert_eq!(text["total_attempts"], 5);
    // Strict acceptance requires failure_mode.is_none() && oracle_passed && round_trip_ok && stale_rejected.
    // v3 has round_trip_ok == false, so only v1 and v2 are accepted (2/5 = 0.4).
    assert_eq!(text["accepted_attempts"], 2);
    assert!((as_f64(&text["accepted_rate"]) - 0.4).abs() < 1e-6);
    assert_eq!(text["round_trip_ok_count"], 3);
    assert_eq!(text["round_trip_total"], 5);
    assert_eq!(text["stale_rejected_count"], 4);
    assert_eq!(text["stale_total"], 5);
    assert_eq!(text["counterexample_replayed_count"], 2);
    assert_eq!(text["counterexample_total"], 3);

    // Exact R-7 quantiles on [100, 200, 300, 400, 1000]:
    // h(0.25)=1.0 -> 200.0, h(0.50)=2.0 -> 300.0, h(0.75)=3.0 -> 400.0, iqr=200.0.
    assert_eq!(as_f64(&text["input_bytes"]["min"]), 100.0);
    assert_eq!(as_f64(&text["input_bytes"]["p25"]), 200.0);
    assert_eq!(as_f64(&text["input_bytes"]["median"]), 300.0);
    assert_eq!(as_f64(&text["input_bytes"]["p75"]), 400.0);
    assert_eq!(as_f64(&text["input_bytes"]["iqr"]), 200.0);
    assert_eq!(as_f64(&text["input_bytes"]["max"]), 1000.0);

    assert_eq!(text["failures"]["oracle_failed"], 1);
    assert_eq!(text["failures"]["verification_failed"], 1);

    // Semantic arm keeps ALL 4 attempts (including 200_000-byte BudgetExceeded!).
    // Exact R-7 quantiles on [10, 20, 30, 200_000]:
    // h(0.25)=0.75 -> 17.5, h(0.50)=1.5 -> 25.0, h(0.75)=2.25 -> 50_022.5, iqr=50_005.0.
    assert_eq!(sem["total_attempts"], 4);
    assert_eq!(sem["accepted_attempts"], 1);
    assert!((as_f64(&sem["accepted_rate"]) - 0.25).abs() < 1e-6);
    assert_eq!(as_f64(&sem["input_bytes"]["min"]), 10.0);
    assert!((as_f64(&sem["input_bytes"]["p25"]) - 17.5).abs() < 1e-9);
    assert_eq!(as_f64(&sem["input_bytes"]["median"]), 25.0);
    assert!((as_f64(&sem["input_bytes"]["p75"]) - 50_022.5).abs() < 1e-9);
    assert!((as_f64(&sem["input_bytes"]["iqr"]) - 50_005.0).abs() < 1e-9);
    assert_eq!(as_f64(&sem["input_bytes"]["max"]), 200_000.0);

    assert_eq!(sem["failures"]["invalid_edit"], 1);
    assert_eq!(sem["failures"]["tool_error"], 1);
    assert_eq!(sem["failures"]["budget_exceeded"], 1);

    // Report honesty & required sections.
    let md = format_markdown_report(&summary, &attempts);
    assert!(md.contains("scripted-reference-workflow"));
    let lower = md.to_ascii_lowercase();
    assert!(lower.contains("estimate"));
    assert!(lower.contains("not measured") || lower.contains("live llm"));
    assert!(lower.contains("failure"));
    assert!(
        lower.contains("proceed")
            || lower.contains("redesign")
            || lower.contains("stop")
            || lower.contains("hold")
    );
    assert!(lower.contains("decision"));
}

#[test]
fn jsonl_round_trips_deterministically_and_rejects_malformed_lines() {
    let scratch = Scratch::new();
    let records = run_pilot_benchmark(1).expect("pilot 1 pair");
    assert_eq!(records.len(), 20);

    let p1 = scratch.path("r1.jsonl");
    let p2 = scratch.path("r2.jsonl");
    write_jsonl(&p1, &records).expect("write JSONL 1");
    write_jsonl(&p2, &records).expect("write JSONL 2");
    assert_eq!(fs::read(&p1).unwrap(), fs::read(&p2).unwrap());

    let loaded = read_jsonl(&p1).expect("read JSONL");
    assert_eq!(loaded, records);

    // Reject malformed line, unknown enum value, missing field.
    let bad_json = scratch.write("bad.jsonl", b"{not valid json}\n");
    assert!(read_jsonl(&bad_json).is_err());

    let bad_arm = scratch.write(
        "bad_arm.jsonl",
        serde_json::to_string(&json!({
            "variant_id": "v",
            "task": "W1",
            "arm": "quantum",
            "pair_index": 0,
            "seed": 1,
            "model_id": "m",
            "token_count_source": "estimated_bytes_div_4",
            "input_bytes": 1,
            "output_bytes": 1,
            "est_tokens": 1,
            "tool_calls": 1,
            "changed_entities": [],
            "unrelated_edits": 0,
            "oracle_passed": true,
            "round_trip_ok": true,
            "stale_rejected": true,
            "counterexample_replayed": null,
            "elapsed_ms": 0,
            "failure_mode": null,
            "notes": ""
        }))
        .unwrap()
        .as_bytes(),
    );
    assert!(read_jsonl(&bad_arm).is_err());
}

#[test]
fn cli_bench_run_and_summarize_round_trip_and_reject_bad_inputs() {
    let scratch = Scratch::new();
    let out_jsonl = scratch.path("runs.jsonl");
    let out_report = scratch.path("report.md");

    let run_out = run_cli(&[
        "bench",
        "run",
        "--pairs",
        "3",
        "--out-jsonl",
        out_jsonl.to_str().unwrap(),
        "--out-report",
        out_report.to_str().unwrap(),
    ]);
    assert_eq!(
        run_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(run_out.stderr.is_empty());

    let records = read_jsonl(&out_jsonl).expect("read CLI JSONL");
    assert_eq!(records.len(), 60);
    let report_md = fs::read_to_string(&out_report).expect("read CLI report.md");
    assert!(report_md.contains("scripted-reference-workflow"));
    assert!(report_md.to_ascii_lowercase().contains("decision"));

    // Summarize JSONL to stdout JSON.
    let sum_json_out = run_cli(&["bench", "summarize", out_jsonl.to_str().unwrap()]);
    assert_eq!(
        sum_json_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&sum_json_out.stderr)
    );
    assert!(sum_json_out.stdout.ends_with(b"\n"));
    let sum_json: Json =
        serde_json::from_slice(&sum_json_out.stdout).expect("summary JSON on stdout");
    assert_eq!(sum_json["text"]["total_attempts"], 30);
    assert_eq!(sum_json["semantic"]["total_attempts"], 30);

    // Summarize JSONL to Markdown report.
    let sum_md_path = scratch.path("sum_report.md");
    let sum_md_out = run_cli(&[
        "bench",
        "summarize",
        out_jsonl.to_str().unwrap(),
        "--out-report",
        sum_md_path.to_str().unwrap(),
    ]);
    assert_eq!(sum_md_out.status.code(), Some(0));
    assert_eq!(fs::read_to_string(&sum_md_path).unwrap(), report_md);

    // Negative CLI cases exit 1 with Diagnostic JSON on stderr.
    let missing = scratch.path("missing.jsonl");
    let bad = scratch.write("bad.jsonl", b"{not json\n");
    assert_diagnostic_stderr(run_cli(&["bench"]), "bench missing subcommand");
    assert_diagnostic_stderr(run_cli(&["bench", "bogus"]), "bench unknown subcommand");
    assert_diagnostic_stderr(
        run_cli(&["bench", "run", "--pairs", "0"]),
        "bench pairs zero",
    );
    assert_diagnostic_stderr(
        run_cli(&["bench", "run", "--pairs", "abc"]),
        "bench pairs non-numeric",
    );
    assert_diagnostic_stderr(
        run_cli(&["bench", "run", "--out-jsonl"]),
        "bench missing out-jsonl value",
    );
    assert_diagnostic_stderr(
        run_cli(&["bench", "summarize", missing.to_str().unwrap()]),
        "bench summarize missing file",
    );
    assert_diagnostic_stderr(
        run_cli(&["bench", "summarize", bad.to_str().unwrap()]),
        "bench summarize malformed jsonl",
    );
}
