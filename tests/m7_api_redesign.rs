//! Independent M7.1 semantic API ergonomics, compact `.vrn` edit/view, discoverable schema,
//! scale-fixture, and live-trial report-banner tests. Expectations derive from `docs/DECISIONS.md`
//! D031 (without inspecting `src/`).

use serde_json::{json, Value as Json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{
    apply_edits, format_markdown_report, handle_api_json, import_source, summarize_attempts,
    verify_function, Arm, AttemptRecord, EditOp, Snapshot, SolverOption, Status, VerifyOptions,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m7-1-{}-{}",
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

fn load_example(vrn: &str, manifest: &str) -> Snapshot {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(root.join(vrn)).expect("read example vrn");
    let man = fs::read(root.join(manifest)).expect("read example manifest");
    import_source(&src, Some(&man)).expect("import example snapshot")
}

fn rev(snap: &Snapshot, id: &str) -> String {
    snap.revision(id)
        .unwrap_or_else(|| panic!("missing revision for {id}"))
        .to_string()
}

fn built_in_opts() -> VerifyOptions {
    VerifyOptions {
        solver: SolverOption::BuiltInOnly,
        ..VerifyOptions::default()
    }
}

fn api_call(snap: &Snapshot, req: &Json) -> verent::ApiResponse {
    let bytes = serde_json::to_vec(req).expect("encode api request");
    handle_api_json(snap, &bytes)
}

#[test]
fn replace_body_vrn_and_replace_contracts_vrn_preserve_ids_verify_and_adjust_schemas() {
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let orig_fn = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap();
    let orig_param_id = orig_fn.params[0].id.clone();
    let orig_ensures = orig_fn.ensures.clone();
    assert_eq!(orig_param_id, "arg_sample");

    // 1. Replace body with constant zero, then repair via ReplaceBodyVrn.
    let zero_snap = apply_edits(
        &base,
        &[EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body_vrn: "return 0u32;".into(),
        }],
    )
    .expect("const zero via replace_body_vrn");
    let zero_rep = verify_function(&zero_snap, &fn_id, &built_in_opts()).expect("verify zero");
    assert!(zero_rep
        .obligations
        .iter()
        .any(|ev| ev.status == Status::Disproved));

    let repaired = apply_edits(
        &zero_snap,
        &[EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&zero_snap, &fn_id),
            body_vrn: "return (widen<u32>(sample) * 3300u32) / 4095u32;".into(),
        }],
    )
    .expect("repair via replace_body_vrn");
    let rep_fn = repaired
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap();
    assert_eq!(rep_fn.params[0].id, orig_param_id);
    assert_eq!(rep_fn.ensures, orig_ensures);
    let rep_verify = verify_function(&repaired, &fn_id, &built_in_opts()).expect("verify repair");
    assert_eq!(rep_verify.obligations.len(), 8);
    assert!(rep_verify
        .obligations
        .iter()
        .all(|ev| ev.status == Status::Verified && !ev.vacuous));

    // 2. Body with `let` bindings preserves fn/param IDs and assigns unique non-colliding local IDs.
    let with_lets = apply_edits(
        &base,
        &[EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body_vrn: "let scaled: u32 = widen<u32>(sample) * 3300u32; let mv: u32 = scaled / 4095u32; return mv;".into(),
        }],
    )
    .expect("replace_body_vrn with lets");
    let let_fn = with_lets
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap();
    assert_eq!(let_fn.params[0].id, orig_param_id);
    assert_eq!(let_fn.body.len(), 3);
    assert!(verify_function(&with_lets, &fn_id, &built_in_opts())
        .unwrap()
        .obligations
        .iter()
        .all(|ev| ev.status == Status::Verified && !ev.vacuous));

    // 3. ReplaceContractsVrn upgrades schema 1 -> 3 and clearing downgrades 3 -> 1.
    let plain = import_source(
        "module m;\nfn f(x: u16) -> u32 {\n    return widen<u32>(x);\n}\n",
        None,
    )
    .expect("plain fn");
    assert_eq!(plain.program().schema, 2); // widen uses schema 2
    let p_id = plain.resolve("m", "f").unwrap().to_string();
    let p_param_id = plain
        .program()
        .functions
        .iter()
        .find(|f| f.id == p_id)
        .unwrap()
        .params[0]
        .id
        .clone();
    let contracted = apply_edits(
        &plain,
        &[EditOp::ReplaceContractsVrn {
            entity: p_id.clone(),
            expected_entity_revision: rev(&plain, &p_id),
            requires_vrn: vec!["x != 65535u16".into()],
            ensures_vrn: vec![
                "result <= 65534u32".into(),
                "x == 0u16 ==> result == widen<u32>(0u16)".into(),
            ],
        }],
    )
    .expect("replace_contracts_vrn upgrade");
    assert_eq!(contracted.program().schema, 3);
    let c_fn = contracted
        .program()
        .functions
        .iter()
        .find(|f| f.id == p_id)
        .unwrap();
    assert_eq!(c_fn.params[0].id, p_param_id);
    assert_eq!(c_fn.requires.len(), 1);
    assert_eq!(c_fn.ensures.len(), 2);

    let cleared = apply_edits(
        &contracted,
        &[EditOp::ReplaceContractsVrn {
            entity: p_id.clone(),
            expected_entity_revision: rev(&contracted, &p_id),
            requires_vrn: vec![],
            ensures_vrn: vec![],
        }],
    )
    .expect("clear contracts downgrade 3->2");
    assert_eq!(cleared.program().schema, 2);
    assert_eq!(cleared.hash(), plain.hash());

    // Schema 1 -> 3 -> 1 transition with pure M1 body.
    let s1 = import_source("module m;\nfn g(x: u16) -> u16 {\n    return x;\n}\n", None).unwrap();
    assert_eq!(s1.program().schema, 1);
    let g_id = s1.resolve("m", "g").unwrap().to_string();
    let s3 = apply_edits(
        &s1,
        &[EditOp::ReplaceContractsVrn {
            entity: g_id.clone(),
            expected_entity_revision: rev(&s1, &g_id),
            requires_vrn: vec!["x <= 10u16".into()],
            ensures_vrn: vec!["result <= 10u16".into()],
        }],
    )
    .expect("1->3 via replace_contracts_vrn");
    assert_eq!(s3.program().schema, 3);
    let s1_again = apply_edits(
        &s3,
        &[EditOp::ReplaceContractsVrn {
            entity: g_id,
            expected_entity_revision: rev(&s3, s3.resolve("m", "g").unwrap()),
            requires_vrn: vec![],
            ensures_vrn: vec![],
        }],
    )
    .expect("3->1 via replace_contracts_vrn");
    assert_eq!(s1_again.program().schema, 1);
    assert_eq!(s1_again.hash(), s1.hash());

    // 4. JSON wire deserialization works via tagged `EditOp`.
    let op_json = json!({
        "op": "replace_body_vrn",
        "entity": fn_id,
        "expected_entity_revision": rev(&base, &fn_id),
        "body_vrn": "return 0u32;"
    });
    let op: EditOp = serde_json::from_value(op_json).expect("deserialize replace_body_vrn");
    assert!(apply_edits(&base, &[op]).is_ok());

    // 5. Negative cases fail closed and leave base untouched.
    let base_bytes = base.canonical_json();
    let base_hash = base.hash().to_string();
    let cases = [
        (
            "stale_revision",
            EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: "0".repeat(64),
                body_vrn: "return 0u32;".into(),
            },
            Some("stale_revision"),
        ),
        (
            "syntax_error",
            EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                body_vrn: "return ((1u32;".into(),
            },
            Some("syntax"),
        ),
        (
            "type_mismatch",
            EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                body_vrn: "return true;".into(),
            },
            Some("type_mismatch"),
        ),
        (
            "missing_return",
            EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                body_vrn: "let x: u32 = 1u32;".into(),
            },
            None,
        ),
        (
            "result_in_requires",
            EditOp::ReplaceContractsVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                requires_vrn: vec!["result <= 10u32".into()],
                ensures_vrn: vec![],
            },
            None,
        ),
        (
            "unknown_entity",
            EditOp::ReplaceBodyVrn {
                entity: "missing_fn".into(),
                expected_entity_revision: "0".repeat(64),
                body_vrn: "return 0u32;".into(),
            },
            None,
        ),
    ];
    for (label, op, expected_code) in cases {
        let err = apply_edits(&base, &[op]).expect_err(&format!("{label} must fail"));
        if let Some(code) = expected_code {
            assert_eq!(err.code, code, "{label}: {err:?}");
        }
        assert_eq!(base.canonical_json(), base_bytes, "{label} mutated base");
        assert_eq!(base.hash(), base_hash, "{label} mutated base hash");
    }
}

#[test]
fn compact_format_on_describe_and_get_context_is_smaller_and_omits_raw_ast() {
    let snap = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let fn_id = "fn_adc_to_mv";

    let desc_full = api_call(
        &snap,
        &json!({
            "api_version": 1,
            "op": "describe",
            "entity": fn_id
        }),
    );
    assert!(
        desc_full.diagnostics.is_empty(),
        "{:?}",
        desc_full.diagnostics
    );
    let desc_full_bytes = serde_json::to_vec(desc_full.result.as_ref().unwrap())
        .unwrap()
        .len();

    let desc_compact = api_call(
        &snap,
        &json!({
            "api_version": 1,
            "op": "describe",
            "entity": fn_id,
            "format": "compact"
        }),
    );
    assert!(
        desc_compact.diagnostics.is_empty(),
        "{:?}",
        desc_compact.diagnostics
    );
    let c_res = desc_compact.result.as_ref().unwrap();
    let c_bytes = serde_json::to_vec(c_res).unwrap().len();
    assert_eq!(c_res["id"], fn_id);
    assert_eq!(c_res["kind"], "function");
    assert_eq!(c_res["revision"], rev(&snap, fn_id));
    assert!(
        c_res["vrn"]
            .as_str()
            .is_some_and(|s| s.contains("adc_to_mv")),
        "missing compact vrn text: {c_res}"
    );
    assert!(
        c_res.get("record").is_none(),
        "compact describe must omit raw JSON AST record: {c_res}"
    );
    assert!(
        c_bytes < desc_full_bytes,
        "expected compact describe ({c_bytes}) < full ({desc_full_bytes})"
    );

    // `get_context` with `format: "compact"`.
    let w7 = load_example("w7_utility.vrn", "w7_utility.manifest.json");
    let ctx_full = api_call(
        &w7,
        &json!({
            "api_version": 1,
            "op": "get_context",
            "entity": "fn_scale_u16",
            "goal": "edit",
            "budget_bytes": 16384
        }),
    );
    assert!(
        ctx_full.diagnostics.is_empty(),
        "{:?}",
        ctx_full.diagnostics
    );
    let ctx_full_bytes = serde_json::to_vec(ctx_full.result.as_ref().unwrap())
        .unwrap()
        .len();

    let ctx_compact = api_call(
        &w7,
        &json!({
            "api_version": 1,
            "op": "get_context",
            "entity": "fn_scale_u16",
            "goal": "edit",
            "budget_bytes": 16384,
            "format": "compact"
        }),
    );
    assert!(
        ctx_compact.diagnostics.is_empty(),
        "{:?}",
        ctx_compact.diagnostics
    );
    let cc = ctx_compact.result.as_ref().unwrap();
    let cc_bytes = serde_json::to_vec(cc).unwrap().len();
    assert!(cc.get("omitted").is_some());
    assert!(cc.get("truncated").is_some());
    assert!(cc.get("blocked").is_some());
    assert!(
        cc_bytes < ctx_full_bytes,
        "expected compact get_context ({cc_bytes}) < full ({ctx_full_bytes})"
    );
}

#[test]
fn discoverable_schema_and_read_only_api_ergonomics() {
    let w7 = load_example("w7_utility.vrn", "w7_utility.manifest.json");
    let hash = w7.hash().to_string();

    // 1. CLI `verent schema`.
    let cli_out = run_cli(&["schema"]);
    assert_eq!(
        cli_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    assert!(cli_out.stderr.is_empty());
    assert!(cli_out.stdout.ends_with(b"\n"));
    let cli_text = String::from_utf8(cli_out.stdout).expect("UTF-8 schema output");
    let cli_json: Json = serde_json::from_str(&cli_text).expect("valid schema JSON");
    assert_eq!(cli_json["api_version"], 1);
    for needle in [
        "replace_body_vrn",
        "replace_contracts_vrn",
        "widen",
        "requires",
        "ensures",
        "vrn_syntax",
        "cli_run_args",
        "unsuffixed decimal",
    ] {
        assert!(
            cli_text.contains(needle),
            "verent schema missing `{needle}`:\n{cli_text}"
        );
    }

    // 2. API `op: "schema"` without `snapshot`.
    let api_schema = api_call(&w7, &json!({"api_version": 1, "op": "schema"}));
    assert!(
        api_schema.diagnostics.is_empty(),
        "{:?}",
        api_schema.diagnostics
    );
    let schema_text = serde_json::to_string(api_schema.result.as_ref().unwrap()).unwrap();
    assert_eq!(api_schema.result.as_ref().unwrap()["api_version"], 1);
    for needle in [
        "replace_body_vrn",
        "replace_contracts_vrn",
        "widen",
        "requires",
        "ensures",
    ] {
        assert!(
            schema_text.contains(needle),
            "api schema missing `{needle}`"
        );
    }

    // 3. Read-only ops succeed without `snapshot`, reject wrong explicit `snapshot`.
    for req in [
        json!({"api_version": 1, "op": "list_symbols"}),
        json!({"api_version": 1, "op": "describe", "entity": "fn_scale_u16"}),
        json!({"api_version": 1, "op": "dependencies", "entity": "fn_scale_u16", "direction": "incoming"}),
        json!({"api_version": 1, "op": "get_context", "entity": "fn_scale_u16", "goal": "inspect"}),
    ] {
        let resp = api_call(&w7, &req);
        assert!(resp.diagnostics.is_empty(), "{req}: {:?}", resp.diagnostics);
        assert_eq!(resp.snapshot, hash, "{req}");

        let mut stale = req.clone();
        stale["snapshot"] = json!("0".repeat(64));
        let stale_resp = api_call(&w7, &stale);
        assert_eq!(
            stale_resp.diagnostics[0].code, "stale_snapshot",
            "{stale}: {:?}",
            stale_resp.diagnostics
        );
    }

    let stale_schema = api_call(
        &w7,
        &json!({"api_version": 1, "op": "schema", "snapshot": "0".repeat(64)}),
    );
    assert_eq!(stale_schema.diagnostics[0].code, "stale_snapshot");

    // 4. `impact` and `apply` still REQUIRE exact matching `snapshot` hash.
    let ops = json!([{
        "op": "rename",
        "entity": "fn_scale_u16",
        "expected_entity_revision": rev(&w7, "fn_scale_u16"),
        "new_name": "rescale_u16"
    }]);
    for op_name in ["impact", "apply"] {
        let missing = api_call(
            &w7,
            &json!({"api_version": 1, "op": op_name, "operations": ops}),
        );
        assert!(missing.result.is_none(), "{op_name} must require snapshot");
        assert!(
            !missing.diagnostics.is_empty(),
            "{op_name} must emit diagnostic"
        );
    }

    // 5. `describe` / `dependencies` / `get_context` accept both ID and `MODULE.MEMBER` name.
    for (op, extra) in [
        ("describe", json!({})),
        ("dependencies", json!({"direction": "incoming"})),
        ("get_context", json!({"goal": "inspect"})),
    ] {
        let mut by_id = json!({"api_version": 1, "op": op, "entity": "fn_scale_u16"});
        let mut by_name = json!({"api_version": 1, "op": op, "entity": "scaling.scale_u16"});
        if let Some(map) = extra.as_object() {
            for (k, v) in map {
                by_id[k] = v.clone();
                by_name[k] = v.clone();
            }
        }
        let r_id = api_call(&w7, &by_id);
        let r_name = api_call(&w7, &by_name);
        assert!(
            r_id.diagnostics.is_empty(),
            "{op} id: {:?}",
            r_id.diagnostics
        );
        assert!(
            r_name.diagnostics.is_empty(),
            "{op} name: {:?}",
            r_name.diagnostics
        );
        assert_eq!(r_id.entity.as_deref(), Some("fn_scale_u16"));
        assert_eq!(r_name.entity.as_deref(), Some("fn_scale_u16"));
        assert_eq!(r_id.result, r_name.result, "{op} id vs name mismatch");
    }
}

#[test]
fn bench_scale_fixture_produces_large_valid_repo_where_compact_api_is_under_25_percent() {
    let scratch = Scratch::new();
    let out_dir = scratch.path("scale_out");
    let out = run_cli(&["bench", "scale-fixture", out_dir.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let vrn_path = out_dir.join("program.vrn");
    let manifest_path = out_dir.join("program.manifest.json");
    let snap_path = out_dir.join("snapshot.json");
    assert!(vrn_path.is_file(), "missing program.vrn");
    assert!(manifest_path.is_file(), "missing program.manifest.json");
    assert!(snap_path.is_file(), "missing snapshot.json");

    let vrn_bytes = fs::read(&vrn_path).unwrap().len();
    let man_bytes = fs::read(&manifest_path).unwrap().len();
    assert!(vrn_bytes >= 15_000, ".vrn too small: {vrn_bytes}");
    assert!(man_bytes >= 40_000, ".manifest.json too small: {man_bytes}");

    let inspect = run_cli(&["inspect", snap_path.to_str().unwrap()]);
    assert_eq!(
        inspect.status.code(),
        Some(0),
        "inspect failed: {}",
        String::from_utf8_lossy(&inspect.stderr)
    );

    let snap = Snapshot::from_json(&fs::read(&snap_path).unwrap()).expect("valid scale snapshot");
    let fns = api_call(
        &snap,
        &json!({"api_version": 1, "op": "list_symbols", "filter": {"kind": "function"}}),
    );
    assert!(fns.diagnostics.is_empty());
    let fn_list = fns.result.as_ref().unwrap()["symbols"].as_array().unwrap();
    assert_eq!(
        snap.program().modules.len(),
        25,
        "expected 25 modules in scale fixture"
    );
    assert_eq!(
        fn_list.len(),
        267,
        "expected 267 functions in scale fixture, got {}",
        fn_list.len()
    );

    // Compact describe + apply rename payload must be strictly < 25% of (.vrn + .manifest.json).
    let target_id = if snap.resolve("scaling", "scale_u16").is_some() {
        "fn_scale_u16".to_string()
    } else {
        fn_list[0]["id"].as_str().unwrap().to_string()
    };
    let desc = api_call(
        &snap,
        &json!({"api_version": 1, "op": "describe", "entity": target_id, "format": "compact"}),
    );
    assert!(desc.diagnostics.is_empty(), "{:?}", desc.diagnostics);
    let desc_bytes = serde_json::to_vec(desc.result.as_ref().unwrap())
        .unwrap()
        .len();

    let apply_req = json!({
        "api_version": 1,
        "op": "apply",
        "snapshot": snap.hash(),
        "operations": [{
            "op": "rename",
            "entity": target_id,
            "expected_entity_revision": rev(&snap, &target_id),
            "new_name": "renamed_target"
        }]
    });
    let apply_bytes = serde_json::to_vec(&apply_req).unwrap().len();
    let semantic_bytes = desc_bytes + apply_bytes;
    let text_bytes = vrn_bytes + man_bytes;
    assert!(
        semantic_bytes * 4 < text_bytes,
        "expected compact describe+apply ({semantic_bytes}) < 25% of text+manifest ({text_bytes})"
    );
}

#[test]
fn markdown_report_switches_banner_between_provider_reported_and_offline_calibration() {
    let make_record = |model_id: &str, token_source: &str, arm: Arm| AttemptRecord {
        variant_id: "w1_repair_const_zero".into(),
        task: "W1".into(),
        arm,
        pair_index: 0,
        seed: 1001,
        model_id: model_id.into(),
        token_count_source: token_source.into(),
        input_bytes: 1200,
        output_bytes: 400,
        est_tokens: (1200 + 400 + 3) / 4,
        tool_calls: 3,
        changed_entities: vec!["fn_adc_to_mv".into()],
        unrelated_edits: 0,
        oracle_passed: true,
        round_trip_ok: true,
        stale_rejected: true,
        counterexample_replayed: Some(true),
        elapsed_ms: 1500,
        failure_mode: None,
        notes: String::new(),
    };

    // 1. Live provider-reported logs.
    let live = vec![
        make_record(
            "gemini-4-hydrogen-tiered-high",
            "provider_reported",
            Arm::Text,
        ),
        make_record(
            "gemini-4-hydrogen-tiered-high",
            "provider_reported",
            Arm::Semantic,
        ),
    ];
    let live_summary = summarize_attempts(&live);
    let live_md = format_markdown_report(&live_summary, &live);
    assert!(
        !live_md.contains("Scripted offline calibration"),
        "live report must not carry offline banner:\n{live_md}"
    );
    assert!(
        !live_md.contains("Est. combined I/O tokens"),
        "live report must not label provider tokens as estimates:\n{live_md}"
    );
    assert!(
        live_md.contains("Provider-reported"),
        "live report must contain `Provider-reported`:\n{live_md}"
    );
    assert!(
        live_md.contains("gemini-4-hydrogen-tiered-high"),
        "live report must name model ID:\n{live_md}"
    );

    // 2. Offline calibration logs retain existing offline banner.
    let offline = vec![
        make_record(
            "scripted-reference-workflow",
            "estimated_bytes_div_4",
            Arm::Text,
        ),
        make_record(
            "scripted-reference-workflow",
            "estimated_bytes_div_4",
            Arm::Semantic,
        ),
    ];
    let off_summary = summarize_attempts(&offline);
    let off_md = format_markdown_report(&off_summary, &offline);
    assert!(off_md.contains("Scripted offline calibration"));
    assert!(off_md.contains("Est. combined I/O tokens"));
    assert!(off_md.contains("scripted-reference-workflow"));
    assert!(off_md.contains("estimated_bytes_div_4"));

    // 3. Mixed sources retain the conservative offline-calibration banner.
    let mixed = vec![
        make_record(
            "gemini-4-hydrogen-tiered-high",
            "provider_reported",
            Arm::Text,
        ),
        make_record(
            "scripted-reference-workflow",
            "estimated_bytes_div_4",
            Arm::Semantic,
        ),
    ];
    let mixed_summary = summarize_attempts(&mixed);
    let mixed_md = format_markdown_report(&mixed_summary, &mixed);
    assert!(mixed_md.contains("Scripted offline calibration"));
    assert!(mixed_md.contains("Est. combined I/O tokens"));
}

#[test]
fn schema_json_includes_l1_syntax_and_preserves_scalar_keys() {
    let schema = verent::schema_json();
    assert_eq!(schema["api_version"], 1);

    // Existing scalar keys preserved.
    for key in [
        "ops",
        "edit_ops",
        "pred_variants",
        "ops_binary",
        "primitives",
        "vrn_syntax",
    ] {
        assert!(schema.get(key).is_some(), "missing top-level key `{key}`");
    }
    let vrn = schema["vrn_syntax"]
        .as_object()
        .expect("vrn_syntax must be an object");
    for key in [
        "conversions",
        "conditional",
        "contracts",
        "predicate_ops",
        "cli_run_args",
        "l1_syntax",
    ] {
        assert!(
            vrn.get(key)
                .and_then(Json::as_str)
                .is_some_and(|s| !s.is_empty()),
            "vrn_syntax missing non-empty `{key}`: {vrn:?}"
        );
    }

    // L1 expr_variants and stmt_variants.
    let exprs: Vec<&str> = schema["expr_variants"]
        .as_array()
        .expect("expr_variants array")
        .iter()
        .map(|v| v.as_str().expect("string expr variant"))
        .collect();
    for v in [
        "read",
        "int",
        "bool",
        "unit",
        "binary",
        "call",
        "if",
        "widen",
        "convert",
        "array_lit",
        "index",
        "record_lit",
        "field",
        "variant",
        "match",
    ] {
        assert!(exprs.contains(&v), "expr_variants missing `{v}`: {exprs:?}");
    }

    let stmts: Vec<&str> = schema["stmt_variants"]
        .as_array()
        .expect("stmt_variants array")
        .iter()
        .map(|v| v.as_str().expect("string stmt variant"))
        .collect();
    for v in ["let", "return", "for_range"] {
        assert!(stmts.contains(&v), "stmt_variants missing `{v}`: {stmts:?}");
    }
}
