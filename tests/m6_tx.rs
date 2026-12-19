//! Independent M6 transaction, governance, approval, evidence-invalidation, counterexample-replay,
//! and §10.1 ADC vertical-slice tests. Expectations derive strictly from `docs/SPECIFICATION.md` §14,
//! `docs/DECISIONS.md` D026, and `docs/AI_NATIVE_LANGUAGE_SPEC_v0.1.md` §10.1.

use serde_json::Value as Json;
use std::fs;
use std::path::Path;
use verent::{
    check_evidence, export_source, import_source, verify_function, Approval, EditOp, Expr, Op,
    Policy, PolicyMode, Pred, Primitive, RegressionTest, Repository, Snapshot, SolverOption,
    Status, Stmt, TxStatus, Value, VerifyOptions,
};

fn load_example(vrn: &str, manifest: &str) -> Snapshot {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(root.join(vrn)).expect("read example source");
    let man = fs::read(root.join(manifest)).expect("read example manifest");
    import_source(&src, Some(&man)).expect("import example snapshot")
}

fn dup(snap: &Snapshot) -> Snapshot {
    Snapshot::from_json(&snap.canonical_json()).expect("clone snapshot via canonical JSON")
}

fn load_source(src: &str) -> Snapshot {
    import_source(src, None).unwrap_or_else(|diag| {
        panic!(
            "valid M6 fixture rejected: {}",
            serde_json::to_string(&diag).unwrap()
        )
    })
}

fn strict_policy(protected: &[&str]) -> Policy {
    Policy {
        mode: PolicyMode::Strict,
        allow_unknown: false,
        require_non_vacuous: true,
        protected_entities: protected.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn built_in_opts() -> VerifyOptions {
    VerifyOptions {
        solver: SolverOption::BuiltInOnly,
        ..VerifyOptions::default()
    }
}

fn rev(snap: &Snapshot, id: &str) -> String {
    snap.revision(id)
        .unwrap_or_else(|| panic!("missing revision for {id}"))
        .to_string()
}

fn approval(
    id: &str,
    approver: &str,
    base_hash: &str,
    candidate_hash: &str,
    entities: &[&str],
) -> Approval {
    Approval {
        id: id.into(),
        approver: approver.into(),
        base_snapshot_hash: base_hash.into(),
        candidate_snapshot_hash: candidate_hash.into(),
        approved_entities: entities.iter().map(|s| (*s).to_string()).collect(),
        rationale: "independent owner review".into(),
    }
}

fn adc_body_equivalent_expr(sample_id: &str) -> Vec<Stmt> {
    // Equivalent scaling: `(widen<u32>(sample) * 3300u32) / 4095u32` via intermediate let binding.
    vec![
        Stmt::Let {
            binding: verent::Binding {
                id: "let_scaled".into(),
                name: "scaled".into(),
                ty: verent::TypeRef::Primitive(Primitive::U32),
            },
            value: Expr::Binary {
                op: Op::Mul,
                left: Box::new(Expr::Widen {
                    ty: Primitive::U32,
                    value: Box::new(Expr::Read(sample_id.into())),
                }),
                right: Box::new(Expr::Int {
                    ty: Primitive::U32,
                    value: "3300".into(),
                }),
            },
        },
        Stmt::Return(Expr::Binary {
            op: Op::Div,
            left: Box::new(Expr::Read("let_scaled".into())),
            right: Box::new(Expr::Int {
                ty: Primitive::U32,
                value: "4095".into(),
            }),
        }),
    ]
}

fn adc_const_zero_body() -> Vec<Stmt> {
    vec![Stmt::Return(Expr::Int {
        ty: Primitive::U32,
        value: "0".into(),
    })]
}

#[test]
fn valid_body_only_edit_previews_validates_commits_and_preserves_parent() {
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let base_hash = base.hash().to_string();
    let base_bytes = base.canonical_json();
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let sample_id = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    let mut repo = Repository::new(dup(&base), strict_policy(&[fn_id.as_str()]));
    repo.register_test(RegressionTest {
        id: "adc_endpoint_max".into(),
        function: fn_id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }],
        expected: Value::Int {
            ty: Primitive::U32,
            value: 3300,
        },
    });

    let mut tx = repo.begin("agent_alpha");
    assert_eq!(tx.status(), TxStatus::Open);
    tx.apply(EditOp::ReplaceBody {
        entity: fn_id.clone(),
        expected_entity_revision: rev(&base, &fn_id),
        body: adc_body_equivalent_expr(&sample_id),
    })
    .expect("apply body edit");

    let diff = repo.preview(&tx).expect("preview body-only edit");
    assert_eq!(diff.impact.base_snapshot_hash, base_hash);
    assert_ne!(diff.impact.candidate_snapshot_hash, base_hash);
    assert!(diff.requires_approval.is_empty(), "{diff:?}");
    assert!(!diff.policy_weakened, "{diff:?}");

    let validation = repo
        .validate(&mut tx, &built_in_opts(), None)
        .expect("validate body-only edit");
    assert!(validation.passed, "validation failed: {validation:?}");
    assert!(!validation.reports.is_empty());
    assert!(validation
        .reports
        .iter()
        .flat_map(|r| r.obligations.iter())
        .all(|ev| ev.status == Status::Verified && !ev.vacuous));
    assert_eq!(validation.test_results.len(), 1);
    assert!(validation.test_results[0].passed);

    let committed = repo
        .commit(&mut tx, &validation.id, &base_hash)
        .expect("commit valid body-only edit");
    assert_eq!(tx.status(), TxStatus::Committed);
    assert_eq!(repo.current_hash(), committed.hash());
    assert_eq!(repo.history().len(), 2);
    assert_eq!(repo.history()[0], base_hash);
    assert_eq!(repo.history()[1], committed.hash());

    // Parent snapshot remains retained and isolated.
    let retained = repo.get(&base_hash).expect("parent snapshot retained");
    assert_eq!(retained.canonical_json(), base_bytes);
    assert_eq!(base.canonical_json(), base_bytes);

    // Fresh candidate evidence is stored under candidate hash.
    let stored_ev = repo.evidence_for(committed.hash());
    assert!(!stored_ev.is_empty());
    assert!(stored_ev
        .iter()
        .all(|ev| ev.status == Status::Verified
            && check_evidence(&committed, ev) == Status::Verified));
}

#[test]
fn abort_leaves_repository_unchanged_and_terminal_states_reject_reuse() {
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let base_hash = base.hash().to_string();
    let base_bytes = base.canonical_json();
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let sample_id = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    let mut repo = Repository::new(dup(&base), strict_policy(&[]));
    let history_before = repo.history().to_vec();

    // Abort after validate leaves repository untouched.
    let mut tx_abort = repo.begin("agent_alpha");
    tx_abort
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body: adc_body_equivalent_expr(&sample_id),
        })
        .unwrap();
    let val_abort = repo
        .validate(&mut tx_abort, &built_in_opts(), None)
        .unwrap();
    assert!(val_abort.passed);
    repo.abort(&mut tx_abort);
    assert_eq!(tx_abort.status(), TxStatus::Aborted);
    assert_eq!(repo.current_hash(), base_hash);
    assert_eq!(repo.get(&base_hash).unwrap().canonical_json(), base_bytes);
    assert_eq!(repo.history(), history_before.as_slice());

    // Commit after abort fails with `invalid_transaction_state`.
    let err_after_abort = repo
        .commit(&mut tx_abort, &val_abort.id, &base_hash)
        .expect_err("commit after abort must fail");
    assert_eq!(err_after_abort.code, "invalid_transaction_state");

    // Double commit fails with `invalid_transaction_state`.
    let mut tx_ok = repo.begin("agent_alpha");
    tx_ok
        .apply(EditOp::ReplaceBody {
            entity: fn_id,
            expected_entity_revision: rev(&base, base.resolve("metrology", "adc_to_mv").unwrap()),
            body: adc_body_equivalent_expr(&sample_id),
        })
        .unwrap();
    let val_ok = repo.validate(&mut tx_ok, &built_in_opts(), None).unwrap();
    assert!(val_ok.passed);
    repo.commit(&mut tx_ok, &val_ok.id, &base_hash)
        .expect("first commit succeeds");
    let err_double = repo
        .commit(&mut tx_ok, &val_ok.id, &base_hash)
        .expect_err("double commit must fail");
    assert_eq!(err_double.code, "invalid_transaction_state");
}

#[test]
fn rejection_gates_fail_closed_for_disproved_unknown_vacuous_test_stale_and_invalid_edits() {
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let adc_hash = adc.hash().to_string();
    let fn_id = adc
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let sample_id = adc
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    // 1. DISPROVED contract (constant-zero body) -> `verification_failed`.
    let mut repo = Repository::new(dup(&adc), strict_policy(&[]));
    let mut tx_zero = repo.begin("agent_alpha");
    tx_zero
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&adc, &fn_id),
            body: adc_const_zero_body(),
        })
        .unwrap();
    let val_zero = repo.validate(&mut tx_zero, &built_in_opts(), None).unwrap();
    assert!(!val_zero.passed);
    let err_zero = repo
        .commit(&mut tx_zero, &val_zero.id, &adc_hash)
        .expect_err("disproved draft must not commit");
    assert_eq!(err_zero.code, "verification_failed");
    assert_eq!(repo.current_hash(), adc_hash);

    // 2. UNKNOWN obligation under strict policy -> `verification_unknown`.
    let unknown_base = load_source(
        r#"
module m;
fn roundtrip(x: u64) -> u64
    requires x <= 100000u64
    ensures result == x
{
    return x;
}
"#,
    );
    let unk_hash = unknown_base.hash().to_string();
    let unk_fn = unknown_base.resolve("m", "roundtrip").unwrap().to_string();
    let unk_param = unknown_base
        .program()
        .functions
        .iter()
        .find(|f| f.id == unk_fn)
        .unwrap()
        .params[0]
        .id
        .clone();
    let mut unk_repo = Repository::new(dup(&unknown_base), strict_policy(&[]));
    let mut tx_unk = unk_repo.begin("agent_alpha");
    tx_unk
        .apply(EditOp::ReplaceBody {
            entity: unk_fn.clone(),
            expected_entity_revision: rev(&unknown_base, &unk_fn),
            body: vec![Stmt::Return(Expr::Binary {
                op: Op::Sub,
                left: Box::new(Expr::Binary {
                    op: Op::Add,
                    left: Box::new(Expr::Read(unk_param)),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U64,
                        value: "1".into(),
                    }),
                }),
                right: Box::new(Expr::Int {
                    ty: Primitive::U64,
                    value: "1".into(),
                }),
            })],
        })
        .unwrap();
    let val_unk = unk_repo
        .validate(&mut tx_unk, &built_in_opts(), None)
        .unwrap();
    assert!(!val_unk.passed);
    let err_unk = unk_repo
        .commit(&mut tx_unk, &val_unk.id, &unk_hash)
        .expect_err("UNKNOWN must fail strict commit");
    assert_eq!(err_unk.code, "verification_unknown");
    assert_eq!(unk_repo.current_hash(), unk_hash);

    // 3. Vacuous contract (`requires false`) under strict policy -> `vacuous_contract`.
    let vac_base =
        load_source("module m;\nfn f(x: u8) -> u8\n    requires true\n{\n    return x;\n}\n");
    let vac_hash = vac_base.hash().to_string();
    let vac_fn = vac_base.resolve("m", "f").unwrap().to_string();
    let mut vac_repo = Repository::new(dup(&vac_base), strict_policy(&[]));
    let mut tx_vac = vac_repo.begin("agent_alpha");
    tx_vac
        .apply(EditOp::ReplaceContracts {
            entity: vac_fn.clone(),
            expected_entity_revision: rev(&vac_base, &vac_fn),
            requires: vec![Pred::Bool(false)],
            ensures: vec![],
        })
        .unwrap();
    let vac_diff = vac_repo.preview(&tx_vac).unwrap();
    let vac_approval = approval(
        "appr_vac",
        "owner_bob",
        &vac_hash,
        &vac_diff.impact.candidate_snapshot_hash,
        &[&vac_fn],
    );
    let val_vac = vac_repo
        .validate(&mut tx_vac, &built_in_opts(), Some(vac_approval))
        .unwrap();
    assert!(!val_vac.passed);
    let err_vac = vac_repo
        .commit(&mut tx_vac, &val_vac.id, &vac_hash)
        .expect_err("vacuous contract must fail strict commit");
    assert_eq!(err_vac.code, "vacuous_contract");
    assert_eq!(vac_repo.current_hash(), vac_hash);

    // 4. Failing RegressionTest -> `test_failed`.
    let mut test_repo = Repository::new(dup(&adc), strict_policy(&[]));
    test_repo.register_test(RegressionTest {
        id: "bad_expectation".into(),
        function: fn_id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }],
        expected: Value::Int {
            ty: Primitive::U32,
            value: 1234,
        },
    });
    let mut tx_test = test_repo.begin("agent_alpha");
    tx_test
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&adc, &fn_id),
            body: adc_body_equivalent_expr(&sample_id),
        })
        .unwrap();
    let val_test = test_repo
        .validate(&mut tx_test, &built_in_opts(), None)
        .unwrap();
    assert!(!val_test.passed);
    assert!(!val_test.test_results[0].passed);
    let err_test = test_repo
        .commit(&mut tx_test, &val_test.id, &adc_hash)
        .expect_err("failing regression test must block commit");
    assert_eq!(err_test.code, "test_failed");

    // 5. Stale base (interleaved commit).
    let mut conc_repo = Repository::new(dup(&adc), strict_policy(&[]));
    let mut tx1 = conc_repo.begin("agent_1");
    let mut tx2 = conc_repo.begin("agent_2");
    tx1.apply(EditOp::ReplaceBody {
        entity: fn_id.clone(),
        expected_entity_revision: rev(&adc, &fn_id),
        body: adc_body_equivalent_expr(&sample_id),
    })
    .unwrap();
    tx2.apply(EditOp::ReplaceBody {
        entity: fn_id.clone(),
        expected_entity_revision: rev(&adc, &fn_id),
        body: adc_body_equivalent_expr(&sample_id),
    })
    .unwrap();
    let val1 = conc_repo
        .validate(&mut tx1, &built_in_opts(), None)
        .unwrap();
    let val2 = conc_repo
        .validate(&mut tx2, &built_in_opts(), None)
        .unwrap();
    conc_repo
        .commit(&mut tx1, &val1.id, &adc_hash)
        .expect("tx1 commits first");
    let err_stale_base = conc_repo
        .commit(&mut tx2, &val2.id, &adc_hash)
        .expect_err("tx2 must fail stale_base");
    assert_eq!(err_stale_base.code, "stale_base");

    // 6. Wrong validation_id and mutating tx after validate -> `stale_validation`.
    let mut sv_repo = Repository::new(dup(&adc), strict_policy(&[]));
    let mut tx_sv = sv_repo.begin("agent_alpha");
    tx_sv
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&adc, &fn_id),
            body: adc_body_equivalent_expr(&sample_id),
        })
        .unwrap();
    let val_sv = sv_repo
        .validate(&mut tx_sv, &built_in_opts(), None)
        .unwrap();
    assert_eq!(
        sv_repo
            .commit(&mut tx_sv, "wrong_validation_id", &adc_hash)
            .expect_err("wrong validation_id")
            .code,
        "stale_validation"
    );
    tx_sv
        .apply(EditOp::CreateModule {
            id: "mod_extra".into(),
            name: "extra".into(),
            imports: vec![],
        })
        .unwrap();
    assert_eq!(
        sv_repo
            .commit(&mut tx_sv, &val_sv.id, &adc_hash)
            .expect_err("mutating tx after validate must invalidate validation")
            .code,
        "stale_validation"
    );

    // 7. Invalid edit (type error) fails preview/validate and leaves base intact.
    let mut bad_repo = Repository::new(dup(&adc), strict_policy(&[]));
    let mut tx_bad = bad_repo.begin("agent_alpha");
    tx_bad
        .apply(EditOp::ReplaceBody {
            entity: fn_id,
            expected_entity_revision: rev(&adc, adc.resolve("metrology", "adc_to_mv").unwrap()),
            body: vec![Stmt::Return(Expr::Bool(true))],
        })
        .unwrap();
    assert!(bad_repo.preview(&tx_bad).is_err());
    assert!(bad_repo
        .validate(&mut tx_bad, &built_in_opts(), None)
        .is_err());
    assert_eq!(bad_repo.current_hash(), adc_hash);
}

#[test]
fn governance_approvals_self_approval_stale_approval_and_policy_weakening() {
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let base_hash = base.hash().to_string();
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let type_id = base
        .resolve("metrology", "Adc12")
        .expect("type_adc12")
        .to_string();
    let sample_id = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    let protected_cases = [
        (
            "replace_contracts",
            EditOp::ReplaceContracts {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                requires: vec![Pred::Bool(true)],
                ensures: base
                    .program()
                    .functions
                    .iter()
                    .find(|f| f.id == fn_id)
                    .unwrap()
                    .ensures
                    .clone(),
            },
            fn_id.clone(),
        ),
        (
            "update_signature",
            EditOp::UpdateSignature {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                params: vec![verent::Binding {
                    id: sample_id.clone(),
                    name: "raw_sample".into(),
                    ty: verent::TypeRef::Named(type_id.clone()),
                }],
                result: verent::TypeRef::Primitive(Primitive::U32),
            },
            fn_id.clone(),
        ),
        (
            "update_bounds",
            EditOp::UpdateBounds {
                entity: type_id.clone(),
                expected_entity_revision: rev(&base, &type_id),
                bounds: Some(verent::Bounds {
                    min: "0".into(),
                    max: "4095".into(),
                }),
            },
            type_id.clone(),
        ),
        (
            "protected_rename",
            EditOp::Rename {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                new_name: "sample_to_mv".into(),
            },
            fn_id.clone(),
        ),
    ];

    for (label, op, affected_id) in protected_cases {
        let mut repo = Repository::new(dup(&base), strict_policy(&[fn_id.as_str()]));
        let mut tx = repo.begin("agent_alpha");
        tx.apply(op).unwrap();
        let diff = repo.preview(&tx).unwrap();
        assert!(
            diff.requires_approval.contains(&affected_id),
            "{label}: expected {affected_id} in requires_approval: {:?}",
            diff.requires_approval
        );

        // Missing approval -> approval_required.
        let val_none = repo.validate(&mut tx, &built_in_opts(), None).unwrap();
        assert!(!val_none.passed, "{label}");
        assert_eq!(
            repo.commit(&mut tx, &val_none.id, &base_hash)
                .expect_err(label)
                .code,
            "approval_required",
            "{label}"
        );

        // Self-approval -> self_approval_forbidden.
        let self_appr = approval(
            "appr_self",
            "agent_alpha",
            &base_hash,
            &diff.impact.candidate_snapshot_hash,
            &[&affected_id],
        );
        let val_self = repo
            .validate(&mut tx, &built_in_opts(), Some(self_appr))
            .unwrap();
        assert!(!val_self.passed, "{label}");
        assert_eq!(
            repo.commit(&mut tx, &val_self.id, &base_hash)
                .expect_err(label)
                .code,
            "self_approval_forbidden",
            "{label}"
        );

        // Empty approver -> self_approval_forbidden or approval_required.
        let empty_appr = approval(
            "appr_empty",
            "",
            &base_hash,
            &diff.impact.candidate_snapshot_hash,
            &[&affected_id],
        );
        let val_empty = repo
            .validate(&mut tx, &built_in_opts(), Some(empty_appr))
            .unwrap();
        assert!(!val_empty.passed, "{label}");
        let empty_code = repo
            .commit(&mut tx, &val_empty.id, &base_hash)
            .expect_err(label)
            .code;
        assert!(
            empty_code == "self_approval_forbidden" || empty_code == "approval_required",
            "{label}: unexpected code {empty_code}"
        );

        // Wrong candidate hash -> stale_approval.
        let stale_appr = approval(
            "appr_stale",
            "owner_bob",
            &base_hash,
            &"0".repeat(64),
            &[&affected_id],
        );
        let val_stale = repo
            .validate(&mut tx, &built_in_opts(), Some(stale_appr))
            .unwrap();
        assert!(!val_stale.passed, "{label}");
        assert_eq!(
            repo.commit(&mut tx, &val_stale.id, &base_hash)
                .expect_err(label)
                .code,
            "stale_approval",
            "{label}"
        );

        // Missing affected entity -> approval_required.
        let partial_appr = approval(
            "appr_partial",
            "owner_bob",
            &base_hash,
            &diff.impact.candidate_snapshot_hash,
            &[],
        );
        let val_partial = repo
            .validate(&mut tx, &built_in_opts(), Some(partial_appr))
            .unwrap();
        assert!(!val_partial.passed, "{label}");
        assert_eq!(
            repo.commit(&mut tx, &val_partial.id, &base_hash)
                .expect_err(label)
                .code,
            "approval_required",
            "{label}"
        );

        // Valid separate owner approval succeeds.
        let good_appr = approval(
            "appr_ok",
            "owner_bob",
            &base_hash,
            &diff.impact.candidate_snapshot_hash,
            &[&affected_id],
        );
        let val_ok = repo
            .validate(&mut tx, &built_in_opts(), Some(good_appr))
            .unwrap();
        assert!(val_ok.passed, "{label}: {val_ok:?}");
        repo.commit(&mut tx, &val_ok.id, &base_hash)
            .unwrap_or_else(|e| panic!("{label} valid approval failed: {e:?}"));
    }

    // `remove_entity` on an unreferenced function also requires approval.
    let dead_base = load_source("module m;\nfn dead() -> u8 { return 0u8; }\n");
    let dead_hash = dead_base.hash().to_string();
    let dead_id = dead_base.resolve("m", "dead").unwrap().to_string();
    let mut dead_repo = Repository::new(dup(&dead_base), strict_policy(&[]));
    let mut tx_rm = dead_repo.begin("agent_alpha");
    tx_rm
        .apply(EditOp::RemoveEntity {
            entity: dead_id.clone(),
            expected_entity_revision: rev(&dead_base, &dead_id),
        })
        .unwrap();
    let val_rm = dead_repo
        .validate(&mut tx_rm, &built_in_opts(), None)
        .unwrap();
    assert!(!val_rm.passed);
    assert_eq!(
        dead_repo
            .commit(&mut tx_rm, &val_rm.id, &dead_hash)
            .expect_err("remove_entity without approval")
            .code,
        "approval_required"
    );

    // Policy weakening (`Exploratory`, `allow_unknown: true`, `require_non_vacuous: false`)
    // fails without separate owner approval.
    for (label, weak_policy) in [
        (
            "exploratory",
            Policy {
                mode: PolicyMode::Exploratory,
                ..strict_policy(&[])
            },
        ),
        (
            "allow_unknown",
            Policy {
                allow_unknown: true,
                ..strict_policy(&[])
            },
        ),
        (
            "allow_vacuous",
            Policy {
                require_non_vacuous: false,
                ..strict_policy(&[])
            },
        ),
    ] {
        let mut pol_repo = Repository::new(dup(&base), strict_policy(&[]));
        let mut tx_pol = pol_repo.begin("agent_alpha");
        tx_pol
            .apply(EditOp::ReplaceBody {
                entity: fn_id.clone(),
                expected_entity_revision: rev(&base, &fn_id),
                body: adc_body_equivalent_expr(&sample_id),
            })
            .unwrap();
        let val_weak = pol_repo
            .validate_with_policy(&mut tx_pol, &weak_policy, &built_in_opts(), None)
            .unwrap();
        assert!(
            !val_weak.passed,
            "{label} weakening must not pass unapproved"
        );
        let code = pol_repo
            .commit(&mut tx_pol, &val_weak.id, &base_hash)
            .expect_err(label)
            .code;
        assert!(
            code == "policy_weakened" || code == "policy_mismatch" || code == "approval_required",
            "{label}: unexpected code {code}"
        );

        // With valid separate owner approval bound to exact base & candidate hashes, D027 allows commit.
        let pol_diff = pol_repo.preview(&tx_pol).unwrap();
        let owner_appr = approval(
            "appr_weak",
            "owner_bob",
            &base_hash,
            &pol_diff.impact.candidate_snapshot_hash,
            &[&fn_id],
        );
        let val_weak_ok = pol_repo
            .validate_with_policy(
                &mut tx_pol,
                &weak_policy,
                &built_in_opts(),
                Some(owner_appr),
            )
            .unwrap();
        assert!(
            val_weak_ok.passed,
            "{label} approved weakening should pass: {val_weak_ok:?}"
        );
        pol_repo
            .commit(&mut tx_pol, &val_weak_ok.id, &base_hash)
            .unwrap_or_else(|e| panic!("{label} approved weakening commit failed: {e:?}"));
    }
}

#[test]
fn evidence_invalidation_counterexample_replay_and_full_adc_vertical_slice() {
    // 1. Import verified ADC (§10.1 steps 1–2).
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let base_hash = base.hash().to_string();
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let sample_id = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    // Baseline verification evidence.
    let base_report = verify_function(&base, &fn_id, &built_in_opts()).unwrap();
    let base_ev = base_report
        .obligations
        .iter()
        .find(|e| e.id == format!("{fn_id}:ensures:2"))
        .unwrap()
        .clone();
    assert_eq!(check_evidence(&base, &base_ev), Status::Verified);

    let mut repo = Repository::new(dup(&base), strict_policy(&[fn_id.as_str()]));
    repo.register_test(RegressionTest {
        id: "endpoint_0".into(),
        function: fn_id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 0,
        }],
        expected: Value::Int {
            ty: Primitive::U32,
            value: 0,
        },
    });
    repo.register_test(RegressionTest {
        id: "endpoint_4095".into(),
        function: fn_id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }],
        expected: Value::Int {
            ty: Primitive::U32,
            value: 3300,
        },
    });

    // 2. Propose constant-zero draft (§10.1 steps 4–6).
    let mut tx_bad = repo.begin("agent_alpha");
    tx_bad
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body: adc_const_zero_body(),
        })
        .unwrap();
    let bad_val = repo.validate(&mut tx_bad, &built_in_opts(), None).unwrap();
    assert!(!bad_val.passed);
    let ce = bad_val
        .reports
        .iter()
        .flat_map(|r| r.obligations.iter())
        .find_map(|ob| ob.counterexample.clone())
        .expect("replayed counterexample 4095 -> 0");
    assert!(ce.replayed);
    assert_eq!(
        ce.args,
        vec![Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }]
    );
    assert_eq!(
        ce.observed,
        Some(Value::Int {
            ty: Primitive::U32,
            value: 0,
        })
    );

    // Record counterexample so future candidates replay it.
    repo.record_counterexample(ce);

    // Confirm recorded counterexample replays `still_fails == true` against faulty draft.
    let bad_replays: Vec<Json> = bad_val
        .counterexample_replays
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect();
    assert!(bad_replays.is_empty()); // recorded after bad_val
    let mut tx_bad2 = repo.begin("agent_alpha");
    tx_bad2
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body: adc_const_zero_body(),
        })
        .unwrap();
    let bad_val2 = repo.validate(&mut tx_bad2, &built_in_opts(), None).unwrap();
    assert!(bad_val2
        .counterexample_replays
        .iter()
        .any(|r| r.still_fails));
    assert!(repo.commit(&mut tx_bad2, &bad_val2.id, &base_hash).is_err());
    repo.abort(&mut tx_bad);
    repo.abort(&mut tx_bad2);
    assert_eq!(repo.current_hash(), base_hash);

    // 3. Propose repaired implementation (§10.1 steps 7–8).
    let mut tx_fix = repo.begin("agent_alpha");
    tx_fix
        .apply(EditOp::ReplaceBody {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&base, &fn_id),
            body: adc_body_equivalent_expr(&sample_id),
        })
        .unwrap();
    let fix_val = repo.validate(&mut tx_fix, &built_in_opts(), None).unwrap();
    assert!(fix_val.passed, "repaired ADC must pass: {fix_val:?}");
    assert!(
        fix_val
            .counterexample_replays
            .iter()
            .all(|r| !r.still_fails),
        "repaired ADC must clear recorded counterexample"
    );
    let fixed = repo
        .commit(&mut tx_fix, &fix_val.id, &base_hash)
        .expect("commit repaired ADC");
    assert_eq!(check_evidence(&fixed, &base_ev), Status::Stale);

    // 4. Rename `adc_to_mv` -> `sample_to_mv` with separate owner approval (§10.1 step 9).
    let fixed_hash = fixed.hash().to_string();
    let mut tx_ren = repo.begin("agent_alpha");
    tx_ren
        .apply(EditOp::Rename {
            entity: fn_id.clone(),
            expected_entity_revision: rev(&fixed, &fn_id),
            new_name: "sample_to_mv".into(),
        })
        .unwrap();
    let ren_diff = repo.preview(&tx_ren).unwrap();
    let ren_appr = approval(
        "appr_rename",
        "owner_bob",
        &fixed_hash,
        &ren_diff.impact.candidate_snapshot_hash,
        &[&fn_id],
    );
    let ren_val = repo
        .validate(&mut tx_ren, &built_in_opts(), Some(ren_appr))
        .unwrap();
    assert!(ren_val.passed, "{ren_val:?}");
    let renamed = repo
        .commit(&mut tx_ren, &ren_val.id, &fixed_hash)
        .expect("commit approved rename");
    assert_eq!(
        renamed.resolve("metrology", "sample_to_mv"),
        Some(fn_id.as_str())
    );
    assert!(renamed.resolve("metrology", "adc_to_mv").is_none());

    // 5. Export `.vrn` + manifest, restore fresh Snapshot, verify hashes & obligations (§10.1 step 10).
    let (vrn, manifest) = export_source(&renamed).expect("export renamed ADC");
    let restored = import_source(&vrn, Some(&manifest)).expect("restore renamed ADC");
    assert_eq!(restored.canonical_json(), renamed.canonical_json());
    assert_eq!(restored.hash(), renamed.hash());
    let restored_report = verify_function(&restored, &fn_id, &built_in_opts()).unwrap();
    assert!(restored_report
        .obligations
        .iter()
        .all(|ev| ev.status == Status::Verified && !ev.vacuous));

    // Confirm prior base evidence is STALE after contract edit, bound edit, and callee edit too.
    let contract_changed = load_source(
        r#"
module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3301u32
    ensures sample == 0u16 ==> result == 0u32
    ensures sample == 4095u16 ==> result == 3300u32
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}
"#,
    );
    assert_eq!(check_evidence(&contract_changed, &base_ev), Status::Stale);

    let bound_changed = load_source(
        r#"
module metrology;
type Adc12 = u16 where 0 <= value <= 4094;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures sample == 0u16 ==> result == 0u32
    ensures sample == 4095u16 ==> result == 3300u32
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}
"#,
    );
    assert_eq!(check_evidence(&bound_changed, &base_ev), Status::Stale);

    let callee_base = load_source(
        "module m;\nfn helper(x: u8) -> u8 { return x; }\nfn caller(x: u8) -> u8 ensures result == x { return helper(x); }\n",
    );
    let caller_id = callee_base.resolve("m", "caller").unwrap().to_string();
    let helper_id = callee_base.resolve("m", "helper").unwrap().to_string();
    let caller_ev = verify_function(&callee_base, &caller_id, &built_in_opts())
        .unwrap()
        .obligations
        .into_iter()
        .find(|ev| ev.id == format!("{caller_id}:ensures:0"))
        .unwrap();
    let mut callee_repo = Repository::new(dup(&callee_base), strict_policy(&[]));
    callee_repo.set_evidence(callee_base.hash(), vec![caller_ev.clone()]);
    let mut tx_callee = callee_repo.begin("agent_alpha");
    tx_callee
        .apply(EditOp::ReplaceBody {
            entity: helper_id.clone(),
            expected_entity_revision: rev(&callee_base, &helper_id),
            body: vec![Stmt::Return(Expr::Int {
                ty: Primitive::U8,
                value: "0".into(),
            })],
        })
        .unwrap();
    let callee_cand = callee_repo
        .preview(&tx_callee)
        .unwrap()
        .impact
        .candidate_snapshot_hash;
    assert_ne!(callee_cand, callee_base.hash());
    let callee_val = callee_repo
        .validate(&mut tx_callee, &built_in_opts(), None)
        .unwrap();
    assert!(!callee_val.passed);
    assert_eq!(
        callee_val.evidence_status.get(&caller_ev.id),
        Some(&Status::Stale),
        "prior caller evidence must be marked STALE in ValidationRecord: {:?}",
        callee_val.evidence_status
    );
}

#[test]
fn dropping_protected_entity_weakens_policy_and_blocks_strict_commit() {
    let base = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let base_hash = base.hash().to_string();
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .expect("fn_adc_to_mv")
        .to_string();
    let sample_id = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == fn_id)
        .unwrap()
        .params[0]
        .id
        .clone();

    let mut repo = Repository::new(dup(&base), strict_policy(&[fn_id.as_str()]));
    let mut tx = repo.begin("agent_alpha");
    tx.apply(EditOp::ReplaceBody {
        entity: fn_id.clone(),
        expected_entity_revision: rev(&base, &fn_id),
        body: adc_body_equivalent_expr(&sample_id),
    })
    .unwrap();

    // Dropping an entry from `protected_entities` under PolicyMode::Strict weakens the policy.
    let weaker = strict_policy(&[]);
    let val = repo
        .validate_with_policy(&mut tx, &weaker, &built_in_opts(), None)
        .expect("validate with weakened protected_entities");
    assert!(
        val.diff.policy_weakened,
        "dropping protected entity must set policy_weakened: {:?}",
        val.diff
    );
    assert!(
        !val.passed,
        "unapproved policy weakening must fail validation"
    );
    let err = repo
        .commit(&mut tx, &val.id, &base_hash)
        .expect_err("unapproved protected_entities drop must block strict commit");
    assert_eq!(err.code, "policy_weakened", "{err:?}");
    assert_eq!(repo.current_hash(), base_hash);
    assert_eq!(repo.history().len(), 1);
}
