//! Independent M5 typed edits, optimistic concurrency, impact analysis, and W7 tests.
//! Expectations derive from `docs/SPECIFICATION.md` §13.3, D024, and `benchmarks/w7_refactor.json`.

use serde_json::{json, Value as Json};
use std::fs;
use std::path::Path;
use verent::{
    analyze_impact, apply_edits, check_evidence, export_source, import_source, verify_function,
    Binding, Bounds, ChangeKind, EditOp, Expr, Op, Pred, Primitive, Snapshot, SolverOption, Status,
    Stmt, TypeRef, VerifyOptions,
};

const BASE_SRC: &str = r#"
module m;

type Plain = u16;

fn id_fn(x: Plain) -> Plain {
    return x;
}

fn dead_fn() -> u8 {
    return 1u8;
}
"#;

fn load(src: &str) -> Snapshot {
    import_source(src, None).unwrap_or_else(|diag| {
        panic!(
            "valid M5 edit fixture rejected: {}",
            serde_json::to_string(&diag).unwrap()
        )
    })
}

fn id(snap: &Snapshot, module: &str, name: &str) -> String {
    snap.resolve(module, name)
        .unwrap_or_else(|| panic!("missing {module}.{name}"))
        .to_string()
}

fn mod_id(snap: &Snapshot, name: &str) -> String {
    snap.program()
        .modules
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("missing module {name}"))
        .id
        .clone()
}

fn rev(snap: &Snapshot, entity: &str) -> String {
    snap.revision(entity)
        .unwrap_or_else(|| panic!("missing revision for {entity}"))
        .to_string()
}

fn load_example(vrn: &str, manifest: &str) -> Snapshot {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(root.join(vrn)).expect("read example vrn");
    let man = fs::read(root.join(manifest)).expect("read example manifest");
    import_source(&src, Some(&man)).expect("import example snapshot")
}

#[test]
fn all_edit_ops_work_and_auto_adjust_schemas_across_1_2_3() {
    let base = load(BASE_SRC);
    let base_bytes = base.canonical_json();
    let base_hash = base.hash().to_string();
    let m_id = mod_id(&base, "m");
    let plain_id = id(&base, "m", "Plain");
    let id_fn_id = id(&base, "m", "id_fn");
    let dead_fn_id = id(&base, "m", "dead_fn");
    let param_x_id = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == id_fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    assert_eq!(base.program().schema, 1);

    // 1. CreateModule + CreateType (with bounds -> schema 2) + CreateFunction (with contracts ->
    // schema 3) + AddImport + RemoveEntity (unreferenced dead_fn) in one batch.
    let created = apply_edits(
        &base,
        &[
            EditOp::CreateModule {
                id: "mod_extra".into(),
                name: "extra".into(),
                imports: vec![],
            },
            EditOp::CreateType {
                id: "ty_pct".into(),
                module: "mod_extra".into(),
                name: "Pct".into(),
                repr: Primitive::U8,
                bounds: Some(Bounds {
                    min: "0".into(),
                    max: "100".into(),
                }),
                l1: None,
            },
            EditOp::CreateFunction {
                id: "fn_zero".into(),
                module: "mod_extra".into(),
                name: "zero".into(),
                params: vec![],
                result: TypeRef::Named("ty_pct".into()),
                body: vec![Stmt::Return(Expr::Int {
                    ty: Primitive::U8,
                    value: "0".into(),
                })],
                requires: vec![],
                ensures: vec![Pred::Binary {
                    op: Op::Eq,
                    left: Box::new(Pred::Result),
                    right: Box::new(Pred::Int {
                        ty: Primitive::U8,
                        value: "0".into(),
                    }),
                }],
            },
            EditOp::AddImport {
                module: m_id.clone(),
                expected_entity_revision: rev(&base, &m_id),
                target_module: "mod_extra".into(),
            },
            EditOp::RemoveEntity {
                entity: dead_fn_id.clone(),
                expected_entity_revision: rev(&base, &dead_fn_id),
            },
        ],
    )
    .expect("multi-op create/import/remove batch");
    assert_eq!(created.program().schema, 3);
    assert!(created.resolve("extra", "zero").is_some());
    assert!(created.resolve("m", "dead_fn").is_none());
    assert_eq!(
        created
            .program()
            .types
            .iter()
            .find(|t| t.id == "ty_pct")
            .unwrap()
            .schema,
        2
    );
    assert_eq!(
        created
            .program()
            .functions
            .iter()
            .find(|f| f.id == "fn_zero")
            .unwrap()
            .schema,
        3
    );

    // Base snapshot remains completely untouched.
    assert_eq!(base.canonical_json(), base_bytes);
    assert_eq!(base.hash(), base_hash);
    assert!(base.resolve("m", "dead_fn").is_some());

    // 2. Rename module, type, and function (preserving logical IDs).
    let renamed = apply_edits(
        &base,
        &[
            EditOp::Rename {
                entity: m_id.clone(),
                expected_entity_revision: rev(&base, &m_id),
                new_name: "math".into(),
            },
            EditOp::Rename {
                entity: plain_id.clone(),
                expected_entity_revision: rev(&base, &plain_id),
                new_name: "Sample".into(),
            },
            EditOp::Rename {
                entity: id_fn_id.clone(),
                expected_entity_revision: rev(&base, &id_fn_id),
                new_name: "identity".into(),
            },
        ],
    )
    .expect("rename module/type/fn");
    assert_eq!(renamed.resolve("math", "identity"), Some(id_fn_id.as_str()));
    assert_eq!(renamed.resolve("math", "Sample"), Some(plain_id.as_str()));

    // 3. Schema upgrades & downgrades: 1 -> 2 (ReplaceBody with `if`) -> 3 (ReplaceContracts) ->
    // 2 (clear contracts) -> 1 (restore plain body).
    let s2 = apply_edits(
        &base,
        &[EditOp::ReplaceBody {
            entity: id_fn_id.clone(),
            expected_entity_revision: rev(&base, &id_fn_id),
            body: vec![Stmt::Return(Expr::If {
                condition: Box::new(Expr::Bool(true)),
                then_branch: Box::new(Expr::Read(param_x_id.clone())),
                else_branch: Box::new(Expr::Int {
                    ty: Primitive::U16,
                    value: "0".into(),
                }),
            })],
        }],
    )
    .expect("upgrade 1->2");
    assert_eq!(s2.program().schema, 2);
    assert_eq!(
        s2.program()
            .functions
            .iter()
            .find(|f| f.id == id_fn_id)
            .unwrap()
            .schema,
        2
    );

    let s3 = apply_edits(
        &s2,
        &[EditOp::ReplaceContracts {
            entity: id_fn_id.clone(),
            expected_entity_revision: rev(&s2, &id_fn_id),
            requires: vec![Pred::Bool(true)],
            ensures: vec![Pred::Binary {
                op: Op::Eq,
                left: Box::new(Pred::Result),
                right: Box::new(Pred::Param(param_x_id.clone())),
            }],
        }],
    )
    .expect("upgrade 2->3");
    assert_eq!(s3.program().schema, 3);
    assert_eq!(
        s3.program()
            .functions
            .iter()
            .find(|f| f.id == id_fn_id)
            .unwrap()
            .schema,
        3
    );

    let s2_again = apply_edits(
        &s3,
        &[EditOp::ReplaceContracts {
            entity: id_fn_id.clone(),
            expected_entity_revision: rev(&s3, &id_fn_id),
            requires: vec![],
            ensures: vec![],
        }],
    )
    .expect("downgrade 3->2");
    assert_eq!(s2_again.program().schema, 2);
    assert_eq!(s2_again.canonical_json(), s2.canonical_json());
    assert_eq!(s2_again.hash(), s2.hash());

    let s1_again = apply_edits(
        &s2_again,
        &[EditOp::ReplaceBody {
            entity: id_fn_id.clone(),
            expected_entity_revision: rev(&s2_again, &id_fn_id),
            body: vec![Stmt::Return(Expr::Read(param_x_id))],
        }],
    )
    .expect("downgrade 2->1");
    assert_eq!(s1_again.program().schema, 1);
    assert_eq!(s1_again.canonical_json(), base_bytes);
    assert_eq!(s1_again.hash(), base_hash);

    // 4. UpdateBounds set (1 -> 2) and clear (2 -> 1).
    let bounded = apply_edits(
        &base,
        &[EditOp::UpdateBounds {
            entity: plain_id.clone(),
            expected_entity_revision: rev(&base, &plain_id),
            bounds: Some(Bounds {
                min: "0".into(),
                max: "4095".into(),
            }),
        }],
    )
    .expect("set bounds");
    assert_eq!(bounded.program().schema, 2);
    let unbounded = apply_edits(
        &bounded,
        &[EditOp::UpdateBounds {
            entity: plain_id.clone(),
            expected_entity_revision: rev(&bounded, &plain_id),
            bounds: None,
        }],
    )
    .expect("clear bounds");
    assert_eq!(unbounded.program().schema, 1);
    assert_eq!(unbounded.hash(), base_hash);

    // 5. UpdateSignature + ReplaceBody changing parameter and return types together.
    let updated_sig = apply_edits(
        &base,
        &[EditOp::UpdateSignature {
            entity: dead_fn_id.clone(),
            expected_entity_revision: rev(&base, &dead_fn_id),
            params: vec![Binding {
                id: "new_p".into(),
                name: "v".into(),
                ty: TypeRef::Primitive(Primitive::U8),
            }],
            result: TypeRef::Primitive(Primitive::U8),
        }],
    )
    .expect("update signature");
    let dead_after = updated_sig
        .program()
        .functions
        .iter()
        .find(|f| f.id == dead_fn_id)
        .unwrap();
    assert_eq!(dead_after.params.len(), 1);
    assert_eq!(dead_after.params[0].id, "new_p");

    // 6. EditOp JSON wire shape supports closed tagged enum and optional fields omitted.
    let create_type_op: EditOp = serde_json::from_value(json!({
        "op": "create_type",
        "id": "ty_raw",
        "module": m_id,
        "name": "Raw",
        "repr": "u32"
    }))
    .expect("deserialize create_type without bounds");
    assert!(apply_edits(&base, &[create_type_op]).is_ok());

    let create_fn_op: EditOp = serde_json::from_value(json!({
        "op": "create_function",
        "id": "fn_raw",
        "module": m_id,
        "name": "raw",
        "params": [],
        "result": {"primitive": "bool"},
        "body": [{"return": {"bool": true}}]
    }))
    .expect("deserialize create_function without contracts");
    assert!(apply_edits(&base, &[create_fn_op]).is_ok());

    assert!(serde_json::from_value::<EditOp>(json!({
        "op": "rename",
        "entity": id_fn_id,
        "expected_entity_revision": rev(&base, &id_fn_id),
        "new_name": "ok",
        "extra": true
    }))
    .is_err());
}

#[test]
fn optimistic_concurrency_and_invalid_edits_fail_closed_without_mutating_base() {
    let base = load(
        r#"
module m;

type T = u16;

fn callee(x: T) -> T {
    return x;
}

fn caller(x: T) -> T {
    return callee(x);
}
"#,
    );
    let base_bytes = base.canonical_json();
    let base_hash = base.hash().to_string();
    let m_id = mod_id(&base, "m");
    let t_id = id(&base, "m", "T");
    let callee_id = id(&base, "m", "callee");
    let caller_id = id(&base, "m", "caller");
    let callee_param = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == callee_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    // Stale revision.
    let stale = apply_edits(
        &base,
        &[EditOp::Rename {
            entity: callee_id.clone(),
            expected_entity_revision: "0".repeat(64),
            new_name: "renamed".into(),
        }],
    )
    .expect_err("stale revision must fail");
    assert_eq!(stale.code, "stale_revision");

    // Duplicate edit targeting the same existing entity ID in one batch.
    let dup = apply_edits(
        &base,
        &[
            EditOp::Rename {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                new_name: "renamed".into(),
            },
            EditOp::ReplaceBody {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                body: vec![Stmt::Return(Expr::Read(callee_param.clone()))],
            },
        ],
    )
    .expect_err("duplicate edit must fail");
    assert_eq!(dup.code, "duplicate_edit");

    // Unknown entity.
    let missing = apply_edits(
        &base,
        &[EditOp::Rename {
            entity: "missing_entity".into(),
            expected_entity_revision: "0".repeat(64),
            new_name: "x".into(),
        }],
    )
    .expect_err("unknown entity must fail");
    assert!(!missing.code.is_empty());

    // Invalid candidates rejected by Snapshot::accept: dangling ref, type mismatch, bad contract,
    // recursion, removing referenced type/function, self-import.
    let bad_batches = [
        (
            "dangling_type_ref",
            vec![EditOp::UpdateSignature {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                params: vec![Binding {
                    id: callee_param.clone(),
                    name: "x".into(),
                    ty: TypeRef::Named("nonexistent_type".into()),
                }],
                result: TypeRef::Named(t_id.clone()),
            }],
        ),
        (
            "type_mismatch_body",
            vec![EditOp::ReplaceBody {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                body: vec![Stmt::Return(Expr::Bool(true))],
            }],
        ),
        (
            "bad_contract_result_in_requires",
            vec![EditOp::ReplaceContracts {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                requires: vec![Pred::Binary {
                    op: Op::Eq,
                    left: Box::new(Pred::Result),
                    right: Box::new(Pred::Param(callee_param)),
                }],
                ensures: vec![],
            }],
        ),
        (
            "recursion_introduced",
            vec![EditOp::ReplaceBody {
                entity: callee_id.clone(),
                expected_entity_revision: rev(&base, &callee_id),
                body: vec![Stmt::Return(Expr::Call {
                    function: caller_id,
                    args: vec![Expr::Int {
                        ty: Primitive::U16,
                        value: "0".into(),
                    }],
                })],
            }],
        ),
        (
            "remove_referenced_type",
            vec![EditOp::RemoveEntity {
                entity: t_id,
                expected_entity_revision: rev(&base, &id(&base, "m", "T")),
            }],
        ),
        (
            "remove_referenced_callee",
            vec![EditOp::RemoveEntity {
                entity: callee_id,
                expected_entity_revision: rev(&base, &id(&base, "m", "callee")),
            }],
        ),
        (
            "self_import",
            vec![EditOp::AddImport {
                module: m_id.clone(),
                expected_entity_revision: rev(&base, &m_id),
                target_module: m_id,
            }],
        ),
    ];

    for (label, batch) in bad_batches {
        assert!(
            apply_edits(&base, &batch).is_err(),
            "{label} must be rejected"
        );
        assert!(
            analyze_impact(&base, &batch).is_err(),
            "impact must reject {label}"
        );
        assert_eq!(base.canonical_json(), base_bytes, "{label} mutated base");
        assert_eq!(base.hash(), base_hash, "{label} mutated base hash");
    }
}

#[test]
fn impact_reports_transitive_reverse_dependencies_and_sorted_obligations() {
    let base = load(
        r#"
module m;

fn leaf(x: u8) -> u8 {
    return x;
}

fn mid(x: u8) -> u8 {
    return leaf(x);
}

fn top(x: u8) -> u8 {
    return mid(x);
}
"#,
    );
    let leaf_id = id(&base, "m", "leaf");
    let mid_id = id(&base, "m", "mid");
    let top_id = id(&base, "m", "top");

    let report = analyze_impact(
        &base,
        &[EditOp::Rename {
            entity: leaf_id.clone(),
            expected_entity_revision: rev(&base, &leaf_id),
            new_name: "leaf_renamed".into(),
        }],
    )
    .expect("transitive impact");

    assert_eq!(report.base_snapshot_hash, base.hash());
    assert_ne!(report.candidate_snapshot_hash, base.hash());
    assert!(report
        .changes
        .iter()
        .any(|c| c.id == leaf_id && c.change_kind == ChangeKind::Renamed));

    let impacted_ids: Vec<&str> = report
        .impacted_entities
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    assert!(impacted_ids.contains(&leaf_id.as_str()));
    assert!(impacted_ids.contains(&mid_id.as_str()));
    assert!(impacted_ids.contains(&top_id.as_str()));

    let mid_entry = report
        .impacted_entities
        .iter()
        .find(|e| e.id == mid_id)
        .unwrap();
    let top_entry = report
        .impacted_entities
        .iter()
        .find(|e| e.id == top_id)
        .unwrap();
    assert_eq!(mid_entry.distance, 1);
    assert_eq!(top_entry.distance, 2);

    let mut sorted_ob = report.invalidated_obligations.clone();
    sorted_ob.sort();
    assert_eq!(
        report.invalidated_obligations, sorted_ob,
        "invalidated_obligations must be sorted"
    );
    for expected in [
        format!("{leaf_id}:safety"),
        format!("{mid_id}:safety"),
        format!("{top_id}:safety"),
    ] {
        assert!(
            report.invalidated_obligations.contains(&expected),
            "missing {expected} in {:?}",
            report.invalidated_obligations
        );
    }
}

#[test]
fn w7_shared_utility_rename_preserves_ids_caller_revs_impact_and_manifest_round_trip() {
    let oracle_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("benchmarks")
        .join("w7_refactor.json");
    let oracle: Json =
        serde_json::from_str(&fs::read_to_string(oracle_path).expect("read w7_refactor.json"))
            .expect("parse w7_refactor.json");
    let target_mod = oracle["target"]["module"].as_str().unwrap();
    let target_name = oracle["target"]["function"].as_str().unwrap();
    let target_id = oracle["target"]["id"].as_str().unwrap();
    let new_name = oracle["target"]["new_name"].as_str().unwrap();

    let base = load_example("w7_utility.vrn", "w7_utility.manifest.json");
    let base_bytes = base.canonical_json();
    let base_hash = base.hash().to_string();
    assert_eq!(base.resolve(target_mod, target_name), Some(target_id));

    let caller_ids: Vec<&str> = oracle["oracle"]["caller_revisions_unchanged"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let old_caller_revs: Vec<String> = caller_ids.iter().map(|cid| rev(&base, cid)).collect();
    let old_target_rev = rev(&base, target_id);

    // Collect pre-refactor verification evidence for `fn_scale_u16`.
    let verify_opts = VerifyOptions {
        solver: SolverOption::BuiltInOnly,
        ..VerifyOptions::default()
    };
    let old_report =
        verify_function(&base, target_id, &verify_opts).expect("verify base fn_scale_u16");
    let old_safety_ev = old_report
        .obligations
        .iter()
        .find(|ev| ev.id == format!("{target_id}:safety"))
        .expect("fn_scale_u16:safety evidence")
        .clone();

    let ops = vec![EditOp::Rename {
        entity: target_id.into(),
        expected_entity_revision: old_target_rev.clone(),
        new_name: new_name.into(),
    }];

    let impact = analyze_impact(&base, &ops).expect("W7 impact analysis");
    let candidate = apply_edits(&base, &ops).expect("W7 rename apply");

    // Oracle checks.
    assert_eq!(candidate.hash(), impact.candidate_snapshot_hash);
    assert_eq!(base.hash(), impact.base_snapshot_hash);
    assert_eq!(base.canonical_json(), base_bytes);
    assert_eq!(base.hash(), base_hash);

    assert_eq!(candidate.resolve(target_mod, new_name), Some(target_id));
    assert!(candidate.resolve(target_mod, target_name).is_none());
    assert_ne!(rev(&candidate, target_id), old_target_rev);

    for (cid, old_rev) in caller_ids.iter().zip(old_caller_revs.iter()) {
        assert_eq!(
            rev(&candidate, cid),
            *old_rev,
            "caller {cid} local revision must remain unchanged"
        );
    }

    assert!(impact.changes.iter().any(|change| {
        change.id == target_id
            && change.change_kind == ChangeKind::Renamed
            && change.old_revision.as_deref() == Some(old_target_rev.as_str())
            && change.new_revision.as_deref() == candidate.revision(target_id)
    }));

    for required_id in oracle["oracle"]["impacted_entities_include"]
        .as_array()
        .unwrap()
    {
        let required = required_id.as_str().unwrap();
        assert!(
            impact.impacted_entities.iter().any(|e| e.id == required),
            "impacted_entities missing {required}: {:?}",
            impact.impacted_entities
        );
    }
    for required_ob in oracle["oracle"]["invalidated_obligations_include"]
        .as_array()
        .unwrap()
    {
        let required = required_ob.as_str().unwrap();
        assert!(
            impact.invalidated_obligations.iter().any(|o| o == required),
            "invalidated_obligations missing {required}: {:?}",
            impact.invalidated_obligations
        );
    }

    // Export candidate + manifest and re-import to exact renamed snapshot.
    let (vrn, manifest) = export_source(&candidate).expect("export renamed W7");
    let reimported = import_source(&vrn, Some(&manifest)).expect("re-import renamed W7");
    assert_eq!(reimported.canonical_json(), candidate.canonical_json());
    assert_eq!(reimported.hash(), candidate.hash());

    // Old evidence against renamed snapshot MUST be STALE.
    assert_eq!(check_evidence(&candidate, &old_safety_ev), Status::Stale);
}
