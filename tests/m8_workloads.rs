//! Independent M8b workload acceptance tests covering W3–W6 and W8–W9 per
//! `docs/SPECIFICATION.md` §16.4 and `docs/AI_NATIVE_LANGUAGE_SPEC_v0.1.md` §9.

use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use verent::{
    check_evidence, execute, export_source, import_source, verify_function, Approval,
    Counterexample, EditOp, Policy, PolicyMode, Primitive, Repository, Snapshot, SolverOption,
    Status, Value, VerifyOptions,
};

fn root_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn load_example(vrn: &str, manifest: &str) -> Snapshot {
    let dir = root_dir().join("examples");
    let src = fs::read_to_string(dir.join(vrn)).unwrap_or_else(|e| panic!("read {vrn}: {e}"));
    let man = fs::read(dir.join(manifest)).unwrap_or_else(|e| panic!("read {manifest}: {e}"));
    import_source(&src, Some(&man)).unwrap_or_else(|d| {
        panic!(
            "import {vrn} failed: {}",
            serde_json::to_string(&d).unwrap()
        )
    })
}

fn dup(snap: &Snapshot) -> Snapshot {
    Snapshot::from_json(&snap.canonical_json()).expect("clone snapshot via canonical JSON")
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

fn strict_policy(protected: &[&str]) -> Policy {
    Policy {
        mode: PolicyMode::Strict,
        allow_unknown: false,
        require_non_vacuous: true,
        protected_entities: protected.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn round_trip_example(vrn: &str, manifest: &str) -> Snapshot {
    let dir = root_dir().join("examples");
    let src = fs::read_to_string(dir.join(vrn)).expect("read vrn");
    let man = fs::read(dir.join(manifest)).expect("read manifest");
    let snap = import_source(&src, Some(&man)).expect("import example");
    let (out_vrn, out_man) = export_source(&snap).expect("export example");
    assert_eq!(out_vrn, src, "{vrn} export mismatch");
    assert_eq!(out_man, man, "{manifest} export mismatch");
    let restored = import_source(&out_vrn, Some(&out_man)).expect("re-import example");
    assert_eq!(restored.canonical_json(), snap.canonical_json());
    assert_eq!(restored.hash(), snap.hash());
    snap
}

fn find_fn_id(snap: &Snapshot, name: &str) -> String {
    snap.program()
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing function `{name}`"))
        .id
        .clone()
}

fn u8_val(v: i128) -> Value {
    Value::Int {
        ty: Primitive::U8,
        value: v,
    }
}

fn u16_val(v: i128) -> Value {
    Value::Int {
        ty: Primitive::U16,
        value: v,
    }
}

fn u32_val(v: i128) -> Value {
    Value::Int {
        ty: Primitive::U32,
        value: v,
    }
}

#[test]
fn benchmarks_w3_to_w9_parse_as_valid_json() {
    let bench_dir = root_dir().join("benchmarks");
    let expected = [
        ("w3_packet.json", "W3"),
        ("w4_window.json", "W4"),
        ("w5_energy.json", "W5"),
        ("w6_fw_update.json", "W6"),
        ("w8_precondition_change.json", "W8"),
        ("w9_persistent_ce.json", "W9"),
    ];
    for (file, task) in expected {
        let path = bench_dir.join(file);
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("missing or unreadable {}: {e}", path.display()));
        let doc: Json =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON in {file}: {e}"));
        assert_eq!(doc["schema"], 1, "{file}");
        assert_eq!(doc["task"], task, "{file}");
    }
}

#[test]
fn w3_packet_header_validation_and_round_trip() {
    let snap = round_trip_example("w3_packet.vrn", "w3_packet.manifest.json");
    assert_eq!(snap.program().schema, 4);

    let validate_id = find_fn_id(&snap, "validate_header");
    let unwrap_id = find_fn_id(&snap, "validate_and_unwrap");

    // Valid headers (including boundaries 1 and 1024; magic == 4242, version == 1).
    let magic = 4242;
    let version = 1;
    for valid_len in [1, 512, 1024] {
        let args = [u16_val(magic), u8_val(version), u16_val(valid_len)];
        let res = execute(&snap, &validate_id, &args, 10_000)
            .expect("validate valid header")
            .value;
        match &res {
            Value::Variant {
                variant,
                payload: Some(inner),
                ..
            } => {
                assert_eq!(variant, "Ok", "len={valid_len}");
                assert_eq!(**inner, u16_val(valid_len));
            }
            other => panic!("expected Ok({valid_len}), got {other:?}"),
        }
        assert_eq!(
            execute(&snap, &unwrap_id, &args, 10_000).unwrap().value,
            u16_val(valid_len)
        );
    }

    // Invalid headers: bad magic -> Err(1), bad version -> Err(2), len 0 / 1025 -> Err(3).
    for (label, args, expected_err) in [
        ("bad_magic", [u16_val(9999), u8_val(1), u16_val(512)], 1),
        ("bad_version", [u16_val(4242), u8_val(2), u16_val(512)], 2),
        ("zero_length", [u16_val(4242), u8_val(1), u16_val(0)], 3),
        (
            "over_limit_length",
            [u16_val(4242), u8_val(1), u16_val(1025)],
            3,
        ),
    ] {
        let res = execute(&snap, &validate_id, &args, 10_000)
            .unwrap_or_else(|f| panic!("{label}: unexpected fault {f:?}"))
            .value;
        match &res {
            Value::Variant {
                variant,
                payload: Some(inner),
                ..
            } => {
                assert_eq!(variant, "Err", "{label}");
                assert_eq!(**inner, u8_val(expected_err), "{label}");
            }
            other => panic!("{label}: expected Err({expected_err}), got {other:?}"),
        }
        assert_eq!(
            execute(&snap, &unwrap_id, &args, 10_000).unwrap().value,
            u16_val(0),
            "{label}"
        );
    }

    // Verifier must honestly return Status::Unknown on L1 packet functions.
    let rep = verify_function(&snap, &validate_id, &built_in_opts()).unwrap();
    assert!(rep
        .obligations
        .iter()
        .all(|ob| ob.status == Status::Unknown));
}

#[test]
fn w4_sample_window_processing_and_bounds_faults() {
    let snap = round_trip_example("w4_window.vrn", "w4_window.manifest.json");
    assert_eq!(snap.program().schema, 4);

    let sum_id = find_fn_id(&snap, "window_sum");
    let avg_id = find_fn_id(&snap, "window_avg");
    let get_id = find_fn_id(&snap, "window_get");

    for (items, expected_sum, expected_avg) in [
        ([0, 0, 0, 0], 0, 0),
        ([10, 20, 30, 40], 100, 25),
        ([65_535, 65_535, 65_535, 65_535], 262_140, 65_535),
    ] {
        let args: Vec<Value> = items.into_iter().map(u16_val).collect();
        assert_eq!(
            execute(&snap, &sum_id, &args, 10_000)
                .expect("window_sum")
                .value,
            u32_val(expected_sum),
            "sum for {items:?}"
        );
        assert_eq!(
            execute(&snap, &avg_id, &args, 10_000)
                .expect("window_avg")
                .value,
            u32_val(expected_avg),
            "avg for {items:?}"
        );
    }

    let sample = [10, 20, 30, 40];
    for (idx, expected) in [(0, 10), (1, 20), (2, 30), (3, 40)] {
        let mut args: Vec<Value> = sample.into_iter().map(u16_val).collect();
        args.push(u32_val(idx));
        assert_eq!(
            execute(&snap, &get_id, &args, 10_000).unwrap().value,
            u16_val(expected)
        );
    }
    for oob_idx in [4, 99] {
        let mut args: Vec<Value> = sample.into_iter().map(u16_val).collect();
        args.push(u32_val(oob_idx));
        let fault = execute(&snap, &get_id, &args, 10_000).expect_err("OOB index must fault");
        assert_eq!(fault.code, "out_of_bounds", "idx={oob_idx}");
    }

    for id in [sum_id, avg_id, get_id] {
        let rep = verify_function(&snap, &id, &built_in_opts()).unwrap();
        assert!(rep
            .obligations
            .iter()
            .all(|ob| ob.status == Status::Unknown));
    }
}

#[test]
fn w5_energy_accumulator_overflow_policies_and_boundaries() {
    let snap = round_trip_example("w5_energy.vrn", "w5_energy.manifest.json");
    assert_eq!(snap.program().schema, 4);

    let checked_id = find_fn_id(&snap, "accumulate_checked");
    let sat_id = find_fn_id(&snap, "accumulate_saturating");
    let is_ovf_id = find_fn_id(&snap, "is_overflow");
    let max_u32 = u32::MAX as i128;

    // Safe cases including exact boundary (u32::MAX - 5, 5).
    for (a, b, sum) in [(0, 0, 0), (100, 250, 350), (max_u32 - 5, 5, max_u32)] {
        let res = execute(&snap, &checked_id, &[u32_val(a), u32_val(b)], 10_000)
            .unwrap()
            .value;
        match &res {
            Value::Variant {
                variant,
                payload: Some(inner),
                ..
            } => {
                assert_eq!(variant, "Total");
                assert_eq!(**inner, u32_val(sum));
            }
            other => panic!("expected Total({sum}) for ({a},{b}), got {other:?}"),
        }
        assert_eq!(
            execute(&snap, &sat_id, &[u32_val(a), u32_val(b)], 10_000)
                .unwrap()
                .value,
            u32_val(sum)
        );
        assert_eq!(
            execute(&snap, &is_ovf_id, &[u32_val(a), u32_val(b)], 10_000)
                .unwrap()
                .value,
            Value::Bool(false)
        );
    }

    // Overflow cases (no silent wrap!).
    for (a, b) in [(max_u32, 1), (max_u32 - 5, 6), (max_u32, max_u32)] {
        let res = execute(&snap, &checked_id, &[u32_val(a), u32_val(b)], 10_000)
            .unwrap()
            .value;
        assert!(
            matches!(
                &res,
                Value::Variant {
                    variant,
                    payload: None,
                    ..
                } if variant == "Overflow"
            ),
            "expected Overflow for ({a},{b}), got {res:?}"
        );
        assert_eq!(
            execute(&snap, &sat_id, &[u32_val(a), u32_val(b)], 10_000)
                .unwrap()
                .value,
            u32_val(max_u32)
        );
        assert_eq!(
            execute(&snap, &is_ovf_id, &[u32_val(a), u32_val(b)], 10_000)
                .unwrap()
                .value,
            Value::Bool(true)
        );
    }
}

#[test]
fn w6_firmware_update_state_machine_exhaustive_25_transitions() {
    let snap = round_trip_example("w6_fw_update.vrn", "w6_fw_update.manifest.json");
    assert_eq!(snap.program().schema, 4);

    let step_id = snap
        .program()
        .functions
        .iter()
        .find(|f| f.name == "step_code" || f.name == "transition_code" || f.name == "transition")
        .unwrap_or_else(|| panic!("missing W6 transition function"))
        .id
        .clone();

    let bench: Json = serde_json::from_str(
        &fs::read_to_string(root_dir().join("benchmarks/w6_fw_update.json")).unwrap(),
    )
    .unwrap();

    // Build exact legal transition table from benchmark oracle.
    let mut valid_map: BTreeMap<(i128, i128), i128> = BTreeMap::new();
    let table = bench["oracle"]["legal_transitions"]
        .as_array()
        .expect("legal_transitions array in benchmarks/w6_fw_update.json");
    assert_eq!(table.len(), 5, "expected 5 legal transitions in W6 oracle");
    for row in table {
        valid_map.insert(
            (
                row["state"].as_i64().unwrap() as i128,
                row["event"].as_i64().unwrap() as i128,
            ),
            row["next"].as_i64().unwrap() as i128,
        );
    }

    let mut valid_count = 0usize;
    let mut invalid_count = 0usize;
    for state in 0i128..=4 {
        for event in 0i128..=4 {
            let out = execute(&snap, &step_id, &[u8_val(state), u8_val(event)], 10_000)
                .unwrap_or_else(|f| panic!("state={state}, event={event} faulted: {f:?}"))
                .value;
            match valid_map.get(&(state, event)) {
                Some(&expected_next) => {
                    assert_eq!(
                        out,
                        u8_val(expected_next),
                        "valid transition ({state},{event})"
                    );
                    valid_count += 1;
                }
                None => {
                    assert_eq!(
                        out,
                        u8_val(255),
                        "invalid transition ({state},{event}) must reject with 255"
                    );
                    invalid_count += 1;
                }
            }
        }
    }
    assert_eq!(valid_count, 5);
    assert_eq!(invalid_count, 20);
}

#[test]
fn w8_public_precondition_change_and_caller_repair_governance() {
    let base_src = r#"
module m;

fn half_positive(x: u8) -> u8
    requires x >= 2u8
    ensures result >= 1u8
{
    return x / 2u8;
}

fn caller(v: u8) -> u8
    requires v >= 2u8
    ensures result >= 1u8
{
    return half_positive(v);
}
"#;
    let base = import_source(base_src, None).expect("valid W8 base");
    let base_hash = base.hash().to_string();
    let callee_id = base.resolve("m", "half_positive").unwrap().to_string();
    let caller_id = base.resolve("m", "caller").unwrap().to_string();

    // Baseline verification evidence for caller.
    let old_caller_ev = verify_function(&base, &caller_id, &built_in_opts())
        .unwrap()
        .obligations
        .into_iter()
        .find(|ev| ev.id == format!("{caller_id}:safety"))
        .expect("caller safety evidence");
    assert_eq!(check_evidence(&base, &old_caller_ev), Status::Verified);

    let mut repo = Repository::new(dup(&base), strict_policy(&[callee_id.as_str()]));
    repo.set_evidence(&base_hash, vec![old_caller_ev.clone()]);

    // Tighten callee precondition `x >= 2u8` -> `x >= 4u8` via ReplaceContractsVrn.
    let mut tx_tighten = repo.begin("agent_alpha");
    tx_tighten
        .apply(EditOp::ReplaceContractsVrn {
            entity: callee_id.clone(),
            expected_entity_revision: rev(&base, &callee_id),
            requires_vrn: vec!["x >= 4u8".into()],
            ensures_vrn: vec!["result >= 1u8".into()],
        })
        .unwrap();

    // Unapproved commit fails with `approval_required`.
    let val_none = repo
        .validate(&mut tx_tighten, &built_in_opts(), None)
        .unwrap();
    assert!(!val_none.passed);
    assert_eq!(
        repo.commit(&mut tx_tighten, &val_none.id, &base_hash)
            .expect_err("unapproved precondition tightening")
            .code,
        "approval_required"
    );

    // Self-approval fails with `self_approval_forbidden`.
    let diff = repo.preview(&tx_tighten).unwrap();
    let self_appr = Approval {
        id: "appr_self".into(),
        approver: "agent_alpha".into(),
        base_snapshot_hash: base_hash.clone(),
        candidate_snapshot_hash: diff.impact.candidate_snapshot_hash.clone(),
        approved_entities: vec![callee_id.clone()],
        rationale: "self-approve attempt".into(),
    };
    let val_self = repo
        .validate(&mut tx_tighten, &built_in_opts(), Some(self_appr))
        .unwrap();
    assert!(!val_self.passed);
    assert_eq!(
        repo.commit(&mut tx_tighten, &val_self.id, &base_hash)
            .expect_err("self-approval forbidden")
            .code,
        "self_approval_forbidden"
    );

    // Separate owner approval sees stale caller evidence; committing only callee fails strict
    // verification until caller is also repaired (caller violates tightened callee requires!).
    let owner_appr = Approval {
        id: "appr_owner".into(),
        approver: "owner_bob".into(),
        base_snapshot_hash: base_hash.clone(),
        candidate_snapshot_hash: diff.impact.candidate_snapshot_hash,
        approved_entities: vec![callee_id.clone()],
        rationale: "approved precondition tightening".into(),
    };
    let val_only_callee = repo
        .validate(&mut tx_tighten, &built_in_opts(), Some(owner_appr))
        .unwrap();
    assert_eq!(
        val_only_callee.evidence_status.get(&old_caller_ev.id),
        Some(&Status::Stale),
        "old caller evidence must be marked STALE"
    );
    assert!(
        !val_only_callee.passed,
        "unrepaired caller must fail tightened callee precondition"
    );
    repo.abort(&mut tx_tighten);

    // Jointly tighten callee AND repair caller precondition with separate owner approval.
    let mut tx_repair = repo.begin("agent_alpha");
    tx_repair
        .apply_batch(vec![
            EditOp::ReplaceContractsVrn {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                requires_vrn: vec!["x >= 4u8".into()],
                ensures_vrn: vec!["result >= 1u8".into()],
            },
            EditOp::ReplaceContractsVrn {
                entity: caller_id.clone(),
                expected_entity_revision: rev(&base, &caller_id),
                requires_vrn: vec!["v >= 4u8".into()],
                ensures_vrn: vec!["result >= 1u8".into()],
            },
        ])
        .unwrap();
    let repair_diff = repo.preview(&tx_repair).unwrap();
    let joint_appr = Approval {
        id: "appr_joint".into(),
        approver: "owner_bob".into(),
        base_snapshot_hash: base_hash.clone(),
        candidate_snapshot_hash: repair_diff.impact.candidate_snapshot_hash,
        approved_entities: vec![callee_id, caller_id.clone()],
        rationale: "approved tightening plus caller repair".into(),
    };
    let val_repair = repo
        .validate(&mut tx_repair, &built_in_opts(), Some(joint_appr))
        .unwrap();
    assert!(
        val_repair.passed,
        "repaired W8 batch failed: {val_repair:?}"
    );
    let committed = repo
        .commit(&mut tx_repair, &val_repair.id, &base_hash)
        .expect("commit repaired W8 batch");
    assert_eq!(check_evidence(&committed, &old_caller_ev), Status::Stale);
}

#[test]
fn w9_two_session_persistent_counterexample_repair() {
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let base_hash = base.hash().to_string();
    let fn_id = base.resolve("metrology", "adc_to_mv").unwrap().to_string();

    // Session 1: faulty constant-zero draft produces DISPROVED counterexample (4095 -> 0),
    // persisted as JSON.
    let persisted_ce_json = {
        let mut repo_s1 = Repository::new(dup(&base), strict_policy(&[]));
        let mut tx_fault = repo_s1.begin("session_1");
        tx_fault
            .apply(EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                body_vrn: "return 0u32;".into(),
            })
            .unwrap();
        let val_fault = repo_s1
            .validate(&mut tx_fault, &built_in_opts(), None)
            .unwrap();
        assert!(!val_fault.passed);
        let ce = val_fault
            .reports
            .iter()
            .flat_map(|r| r.obligations.iter())
            .find_map(|ob| ob.counterexample.clone())
            .expect("expected counterexample from constant-zero draft");
        assert!(ce.replayed);
        assert_eq!(ce.args, vec![u16_val(4095)]);
        assert_eq!(ce.observed, Some(u32_val(0)));
        repo_s1.abort(&mut tx_fault);
        serde_json::to_string(&ce).expect("serialize counterexample for session 2")
    };

    // Session 2: fresh Repository loads persisted counterexample JSON.
    let restored_ce: Counterexample =
        serde_json::from_str(&persisted_ce_json).expect("deserialize persisted counterexample");
    let mut repo_s2 = Repository::new(dup(&base), strict_policy(&[]));
    repo_s2.record_counterexample(restored_ce);

    // Attempt 1: incomplete repair (divisor 4096u32 yields 3299 != 3300 at sample 4095).
    let mut tx_bad_fix = repo_s2.begin("session_2");
    tx_bad_fix
        .apply(EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body_vrn: "return (widen<u32>(sample) * 3300u32) / 4096u32;".into(),
        })
        .unwrap();
    let val_bad_fix = repo_s2
        .validate(&mut tx_bad_fix, &built_in_opts(), None)
        .unwrap();
    assert!(!val_bad_fix.passed, "divisor 4096 must fail verification");
    assert_eq!(
        repo_s2
            .commit(&mut tx_bad_fix, &val_bad_fix.id, &base_hash)
            .expect_err("incomplete fix must be rejected")
            .code,
        "verification_failed"
    );
    repo_s2.abort(&mut tx_bad_fix);

    // Attempt 2: correct repair (divisor 4095u32) resolves persisted counterexample and commits.
    let mut tx_good_fix = repo_s2.begin("session_2");
    tx_good_fix
        .apply(EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body_vrn: "return (widen<u32>(sample) * 3300u32) / 4095u32;".into(),
        })
        .unwrap();
    let val_good_fix = repo_s2
        .validate(&mut tx_good_fix, &built_in_opts(), None)
        .unwrap();
    assert!(
        val_good_fix.passed,
        "divisor 4095 must pass: {val_good_fix:?}"
    );
    assert!(
        val_good_fix
            .counterexample_replays
            .iter()
            .all(|r| !r.still_fails),
        "persisted counterexample must no longer reproduce"
    );
    repo_s2
        .commit(&mut tx_good_fix, &val_good_fix.id, &base_hash)
        .expect("correct repair commits cleanly");
}
