//! Independent M5 `api_version: 1` envelope and CLI tests (`verent api`, `verent apply`).
//! Expectations derive from `docs/SPECIFICATION.md` §13.4–§13.5, D024, and `benchmarks/w7_refactor.json`.

use serde_json::{json, Value as Json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{handle_api_json, import_source, ApiResponse, Snapshot};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m5-cli-{}-{}",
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

fn parse_stdout_json_single_lf(output: &Output, label: &str) -> Json {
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

fn assert_success_envelope(resp: &ApiResponse, expected_snapshot: &str, label: &str) -> Json {
    assert_eq!(resp.api_version, 1, "{label}");
    assert_eq!(resp.snapshot, expected_snapshot, "{label}");
    assert!(
        resp.diagnostics.is_empty(),
        "{label}: {:?}",
        resp.diagnostics
    );
    resp.result
        .clone()
        .unwrap_or_else(|| panic!("{label}: expected non-null result"))
}

fn assert_error_envelope(resp: &ApiResponse, label: &str) -> String {
    assert_eq!(resp.api_version, 1, "{label}");
    assert!(
        resp.result.is_none(),
        "{label}: failure response must have null result: {:?}",
        resp.result
    );
    assert!(
        !resp.diagnostics.is_empty(),
        "{label}: failure response must have diagnostics"
    );
    resp.diagnostics[0].code.clone()
}

fn w7_snapshot() -> Snapshot {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(root.join("w7_utility.vrn")).expect("read w7_utility.vrn");
    let man = fs::read(root.join("w7_utility.manifest.json")).expect("read w7 manifest");
    import_source(&src, Some(&man)).expect("import W7 snapshot")
}

#[test]
fn handle_api_json_covers_all_six_ops_and_closed_envelope_contract() {
    let snap = w7_snapshot();
    let hash = snap.hash().to_string();
    let target_id = "fn_scale_u16";
    let target_rev = snap
        .revision(target_id)
        .expect("fn_scale_u16 rev")
        .to_string();

    // 1. list_symbols
    let list_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "list_symbols",
        "snapshot": hash,
    }))
    .unwrap();
    let list_resp = handle_api_json(&snap, &list_req);
    let list_res = assert_success_envelope(&list_resp, &hash, "list_symbols");
    assert!(list_res.to_string().contains("fn_scale_u16"));

    // 2. describe
    let desc_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "describe",
        "snapshot": hash,
        "entity": target_id,
    }))
    .unwrap();
    let desc_resp = handle_api_json(&snap, &desc_req);
    assert_eq!(desc_resp.entity.as_deref(), Some(target_id));
    let desc_res = assert_success_envelope(&desc_resp, &hash, "describe");
    assert_eq!(desc_res["kind"], "function");
    assert_eq!(desc_res["revision"], target_rev);

    // 3. dependencies
    let dep_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "dependencies",
        "snapshot": hash,
        "entity": target_id,
        "direction": "incoming",
    }))
    .unwrap();
    let dep_resp = handle_api_json(&snap, &dep_req);
    let dep_res = assert_success_envelope(&dep_resp, &hash, "dependencies");
    let dep_str = dep_res.to_string();
    assert!(dep_str.contains("fn_read_a"));
    assert!(dep_str.contains("fn_read_b"));

    // 4. get_context
    let ctx_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "get_context",
        "snapshot": hash,
        "entity": target_id,
        "goal": "edit",
        "budget_bytes": 16384,
    }))
    .unwrap();
    let ctx_resp = handle_api_json(&snap, &ctx_req);
    let ctx_res = assert_success_envelope(&ctx_resp, &hash, "get_context");
    assert_eq!(ctx_res["truncated"], false);
    assert_eq!(ctx_res["blocked"], false);

    let ops = json!([{
        "op": "rename",
        "entity": target_id,
        "expected_entity_revision": target_rev,
        "new_name": "rescale_u16"
    }]);

    // 5. impact
    let impact_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "impact",
        "snapshot": hash,
        "operations": ops,
    }))
    .unwrap();
    let impact_resp = handle_api_json(&snap, &impact_req);
    let impact_res = assert_success_envelope(&impact_resp, &hash, "impact");
    assert_eq!(impact_res["base_snapshot_hash"], hash);
    assert_ne!(impact_res["candidate_snapshot_hash"], hash);
    assert!(impact_res.to_string().contains("fn_read_a"));

    // 6. apply
    let apply_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "apply",
        "snapshot": hash,
        "operations": ops,
    }))
    .unwrap();
    let apply_resp = handle_api_json(&snap, &apply_req);
    let apply_res = assert_success_envelope(&apply_resp, &hash, "apply");
    let apply_str = apply_res.to_string();
    assert!(apply_str.contains("rescale_u16"));
    // Base snapshot remains untouched.
    assert_eq!(snap.resolve("scaling", "scale_u16"), Some(target_id));
}

#[test]
fn handle_api_json_rejects_malformed_envelopes_wrong_versions_and_stale_snapshot() {
    let snap = w7_snapshot();
    let hash = snap.hash();

    let stale_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "list_symbols",
        "snapshot": "0".repeat(64),
    }))
    .unwrap();
    let stale_resp = handle_api_json(&snap, &stale_req);
    assert_eq!(
        assert_error_envelope(&stale_resp, "stale_snapshot"),
        "stale_snapshot"
    );

    let bad_cases = [
        (
            "api_version_0",
            format!(r#"{{"api_version":0,"op":"list_symbols","snapshot":"{hash}"}}"#),
        ),
        (
            "api_version_2",
            format!(r#"{{"api_version":2,"op":"list_symbols","snapshot":"{hash}"}}"#),
        ),
        (
            "unknown_op",
            format!(r#"{{"api_version":1,"op":"commit","snapshot":"{hash}"}}"#),
        ),
        (
            "unknown_field",
            format!(r#"{{"api_version":1,"op":"list_symbols","snapshot":"{hash}","extra":true}}"#),
        ),
        (
            "duplicate_key",
            format!(
                r#"{{"api_version":1,"op":"list_symbols","op":"list_symbols","snapshot":"{hash}"}}"#
            ),
        ),
        (
            "trailing_data",
            format!(r#"{{"api_version":1,"op":"list_symbols","snapshot":"{hash}"}} true"#),
        ),
        ("malformed_json", "{not json".to_string()),
    ];

    for (label, raw) in bad_cases {
        let resp = handle_api_json(&snap, raw.as_bytes());
        assert_error_envelope(&resp, label);
    }

    let bad_utf8 = handle_api_json(&snap, &[0xff, 0xfe]);
    assert_error_envelope(&bad_utf8, "invalid_utf8");
}

#[test]
fn cli_w7_end_to_end_api_apply_export_import_workflow() {
    let scratch = Scratch::new();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let w7_vrn = examples.join("w7_utility.vrn");
    let w7_man = examples.join("w7_utility.manifest.json");

    // 1. Import W7 snapshot.
    let import_out = run_cli(&["import", w7_vrn.to_str().unwrap(), w7_man.to_str().unwrap()]);
    assert_eq!(import_out.status.code(), Some(0));
    let base_snap = Snapshot::from_json(&import_out.stdout).expect("imported W7 snapshot");
    let base_hash = base_snap.hash().to_string();
    let base_path = scratch.write("base.json", &base_snap.canonical_json());
    let base_disk_before = fs::read(&base_path).unwrap();
    let target_id = "fn_scale_u16";
    let target_rev = base_snap.revision(target_id).unwrap().to_string();

    // 2. api list_symbols -> describe -> get_context -> impact.
    for (name, body) in [
        (
            "req_list.json",
            json!({"api_version": 1, "op": "list_symbols", "snapshot": base_hash}),
        ),
        (
            "req_describe.json",
            json!({"api_version": 1, "op": "describe", "snapshot": base_hash, "entity": target_id}),
        ),
        (
            "req_context.json",
            json!({
                "api_version": 1,
                "op": "get_context",
                "snapshot": base_hash,
                "entity": target_id,
                "goal": "edit",
                "budget_bytes": 16384
            }),
        ),
        (
            "req_impact.json",
            json!({
                "api_version": 1,
                "op": "impact",
                "snapshot": base_hash,
                "operations": [{
                    "op": "rename",
                    "entity": target_id,
                    "expected_entity_revision": target_rev,
                    "new_name": "rescale_u16"
                }]
            }),
        ),
    ] {
        let req_path = scratch.write(name, &serde_json::to_vec(&body).unwrap());
        let out = run_cli(&[
            "api",
            base_path.to_str().unwrap(),
            req_path.to_str().unwrap(),
        ]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{name} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let json = parse_stdout_json_single_lf(&out, name);
        assert_eq!(json["api_version"], 1);
        assert_eq!(json["snapshot"], base_hash);
        assert!(json["result"].is_object());
        assert_eq!(json["diagnostics"], json!([]));
    }

    // 3. `verent api` failure exits 1 with closed ApiResponse JSON on stdout.
    let bad_req_path = scratch.write(
        "req_stale.json",
        &serde_json::to_vec(&json!({
            "api_version": 1,
            "op": "list_symbols",
            "snapshot": "0".repeat(64)
        }))
        .unwrap(),
    );
    let stale_out = run_cli(&[
        "api",
        base_path.to_str().unwrap(),
        bad_req_path.to_str().unwrap(),
    ]);
    assert_eq!(stale_out.status.code(), Some(1));
    let stale_json = parse_stdout_json_single_lf(&stale_out, "api stale_snapshot");
    assert!(stale_json["result"].is_null());
    assert_eq!(stale_json["diagnostics"][0]["code"], "stale_snapshot");

    // 4. `verent apply` accepts both bare array and `{"operations":[...]}`.
    let bare_ops = json!([{
        "op": "rename",
        "entity": target_id,
        "expected_entity_revision": target_rev,
        "new_name": "rescale_u16"
    }]);
    let wrapped_ops = json!({"operations": bare_ops});
    let bare_path = scratch.write("ops_bare.json", &serde_json::to_vec(&bare_ops).unwrap());
    let wrapped_path = scratch.write(
        "ops_wrapped.json",
        &serde_json::to_vec(&wrapped_ops).unwrap(),
    );

    let apply_bare = run_cli(&[
        "apply",
        base_path.to_str().unwrap(),
        bare_path.to_str().unwrap(),
    ]);
    assert_eq!(
        apply_bare.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&apply_bare.stderr)
    );
    let apply_wrapped = run_cli(&[
        "apply",
        base_path.to_str().unwrap(),
        wrapped_path.to_str().unwrap(),
    ]);
    assert_eq!(
        apply_wrapped.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&apply_wrapped.stderr)
    );

    let cand_bare = Snapshot::from_json(&apply_bare.stdout).expect("candidate bare");
    let cand_wrapped = Snapshot::from_json(&apply_wrapped.stdout).expect("candidate wrapped");
    assert_eq!(cand_bare.canonical_json(), cand_wrapped.canonical_json());
    assert_eq!(cand_bare.resolve("scaling", "rescale_u16"), Some(target_id));
    assert_eq!(
        cand_bare.revision("fn_read_a"),
        base_snap.revision("fn_read_a")
    );
    assert_eq!(
        cand_bare.revision("fn_read_b"),
        base_snap.revision("fn_read_b")
    );
    assert_eq!(fs::read(&base_path).unwrap(), base_disk_before);

    // 5. Export candidate + manifest and re-import reproduces exact snapshot bytes and hash.
    let cand_path = scratch.write("candidate.json", &cand_bare.canonical_json());
    let out_vrn = scratch.path("renamed.vrn");
    let out_man = scratch.path("renamed.manifest.json");
    let exp_out = run_cli(&[
        "export",
        cand_path.to_str().unwrap(),
        out_vrn.to_str().unwrap(),
        out_man.to_str().unwrap(),
    ]);
    assert_eq!(exp_out.status.code(), Some(0));

    let reimp_out = run_cli(&[
        "import",
        out_vrn.to_str().unwrap(),
        out_man.to_str().unwrap(),
    ]);
    assert_eq!(reimp_out.status.code(), Some(0));
    let reimp = Snapshot::from_json(&reimp_out.stdout).expect("reimported W7");
    assert_eq!(reimp.canonical_json(), cand_bare.canonical_json());
    assert_eq!(reimp.hash(), cand_bare.hash());

    // 6. Stale revision and malformed setup errors on `verent apply` / `verent api`.
    let stale_ops = scratch.write(
        "ops_stale.json",
        &serde_json::to_vec(&json!([{
            "op": "rename",
            "entity": target_id,
            "expected_entity_revision": "0".repeat(64),
            "new_name": "rescale_u16"
        }]))
        .unwrap(),
    );
    let diag_stale = assert_diagnostic_stderr(
        run_cli(&[
            "apply",
            base_path.to_str().unwrap(),
            stale_ops.to_str().unwrap(),
        ]),
        "apply stale_revision",
    );
    assert_eq!(diag_stale["code"], "stale_revision");

    let missing = scratch.path("missing.json");
    let bad_json = scratch.write("bad.json", b"{not json");
    assert_diagnostic_stderr(
        run_cli(&["api", base_path.to_str().unwrap()]),
        "api missing args",
    );
    assert_diagnostic_stderr(
        run_cli(&[
            "api",
            missing.to_str().unwrap(),
            bare_path.to_str().unwrap(),
        ]),
        "api missing snapshot",
    );
    assert_diagnostic_stderr(
        run_cli(&[
            "api",
            base_path.to_str().unwrap(),
            missing.to_str().unwrap(),
        ]),
        "api missing request",
    );
    assert_diagnostic_stderr(
        run_cli(&[
            "api",
            bad_json.to_str().unwrap(),
            bare_path.to_str().unwrap(),
        ]),
        "api bad snapshot",
    );
    assert_diagnostic_stderr(
        run_cli(&["apply", base_path.to_str().unwrap()]),
        "apply missing args",
    );
    assert_diagnostic_stderr(
        run_cli(&[
            "apply",
            base_path.to_str().unwrap(),
            bad_json.to_str().unwrap(),
        ]),
        "apply bad ops json",
    );
}

#[test]
fn list_symbols_nested_filter_and_api_stdin_regression() {
    let snap = w7_snapshot();
    let hash = snap.hash().to_string();
    let scratch = Scratch::new();
    let snap_path = scratch.write("w7.json", &snap.canonical_json());

    // D025: nested `filter` object is accepted; flat filter fields are rejected with `decode`.
    let nested_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "list_symbols",
        "snapshot": hash,
        "filter": {"kind": "function"},
    }))
    .unwrap();
    let nested_resp = handle_api_json(&snap, &nested_req);
    let nested_res = assert_success_envelope(&nested_resp, &hash, "nested filter");
    let ids: Vec<&str> = nested_res["symbols"]
        .as_array()
        .expect("symbols array")
        .iter()
        .map(|item| item["id"].as_str().expect("symbol id"))
        .collect();
    assert_eq!(ids, vec!["fn_read_a", "fn_read_b", "fn_scale_u16"]);

    let flat_req = serde_json::to_vec(&json!({
        "api_version": 1,
        "op": "list_symbols",
        "snapshot": hash,
        "kind": "function",
    }))
    .unwrap();
    let flat_resp = handle_api_json(&snap, &flat_req);
    assert_eq!(
        assert_error_envelope(&flat_resp, "flat filter rejected"),
        "decode"
    );

    // `verent api SNAPSHOT.json -` reads request JSON from stdin.
    let run_stdin = |payload: &[u8]| -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_verent"))
            .args(["api", snap_path.to_str().unwrap(), "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn verent api stdin");
        child
            .stdin
            .as_mut()
            .expect("stdin pipe")
            .write_all(payload)
            .expect("write stdin request");
        child.wait_with_output().expect("wait verent api stdin")
    };

    let ok_out = run_stdin(&nested_req);
    assert_eq!(
        ok_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let ok_json = parse_stdout_json_single_lf(&ok_out, "api stdin nested filter");
    assert_eq!(ok_json["result"]["symbols"].as_array().unwrap().len(), 3);
    assert_eq!(ok_json["diagnostics"], json!([]));

    let bad_out = run_stdin(&flat_req);
    assert_eq!(bad_out.status.code(), Some(1));
    let bad_json = parse_stdout_json_single_lf(&bad_out, "api stdin flat filter");
    assert!(bad_json["result"].is_null());
    assert_eq!(bad_json["diagnostics"][0]["code"], "decode");
}
