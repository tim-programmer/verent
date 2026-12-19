use verent::{
    describe_entity, export_source, get_context, import_source, query_dependencies,
    replay_counterexample, verify_function, Approval, Binding, ContextGoal, ContextRequest,
    Direction, EdgeKind, EditOp, EntityRecord, Expr, Op, Policy, Primitive, RegressionTest,
    Repository, Status, Stmt, TypeRef, VerifyOptions,
};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Import verified ADC conversion function and its endpoint requirements.
    let base = import_source(
        include_str!("../adc_verified.vrn"),
        Some(include_bytes!("../adc_verified.manifest.json")),
    )?;
    let fn_id = base
        .resolve("metrology", "adc_to_mv")
        .ok_or("missing metrology.adc_to_mv")?
        .to_owned();
    assert_eq!(fn_id, "fn_adc_to_mv");
    println!("Verent M0-M6 ADC vertical slice demonstration");
    println!("1. Imported snapshot hash: {}", base.hash());
    println!("   Logical function ID: {fn_id}");

    // 2. Query public contract and referenced types by logical ID.
    let EntityRecord::Function(fn_rec) = describe_entity(&base, &fn_id)? else {
        return Err("expected function record".into());
    };
    let ctx = get_context(
        &base,
        &ContextRequest {
            entity: fn_id.clone(),
            goal: ContextGoal::Edit,
            budget_bytes: None,
            continuation: None,
        },
    )?;
    assert!(!ctx.blocked && !ctx.truncated);
    assert_eq!(ctx.types.len(), 1);
    println!(
        "2. Queried contract ({} ensures) and type {} ({} bytes used)",
        fn_rec.ensures.len(),
        ctx.types[0].id,
        ctx.bytes_used
    );

    // 3. Verify baseline and initialize strict repository with endpoint tests.
    let verify_opts = VerifyOptions::default();
    let baseline = verify_function(&base, &fn_id, &verify_opts)?;
    assert_eq!(baseline.obligations.len(), 8);
    assert!(baseline
        .obligations
        .iter()
        .all(|o| o.status == Status::Verified && !o.vacuous));
    println!(
        "3. Baseline verified: {} obligations VERIFIED (non-vacuous)",
        baseline.obligations.len()
    );

    let base_hash = base.hash().to_owned();
    let fn_rev = base
        .revision(&fn_id)
        .ok_or("missing fn revision")?
        .to_owned();
    let mut repo = Repository::new(
        base,
        Policy {
            protected_entities: vec![fn_id.clone()],
            ..Policy::default()
        },
    );
    repo.set_evidence(&base_hash, baseline.obligations);
    repo.register_test(RegressionTest {
        id: "adc_endpoint_0".into(),
        function: fn_id.clone(),
        args: vec![verent::Value::Int {
            ty: Primitive::U16,
            value: 0,
        }],
        expected: verent::Value::Int {
            ty: Primitive::U32,
            value: 0,
        },
    });
    repo.register_test(RegressionTest {
        id: "adc_endpoint_4095".into(),
        function: fn_id.clone(),
        args: vec![verent::Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }],
        expected: verent::Value::Int {
            ty: Primitive::U32,
            value: 3300,
        },
    });

    // 4-6. Draft constant-zero body, confirm type-check succeeds while verification
    // disproves endpoint contract with replayed counterexample, reject commit, and abort.
    let mut tx_bad = repo.begin("ai_agent");
    tx_bad.apply(EditOp::ReplaceBody {
        entity: fn_id.clone(),
        expected_entity_revision: fn_rev.clone(),
        body: vec![Stmt::Return(Expr::Int {
            ty: Primitive::U32,
            value: "0".into(),
        })],
    })?;
    let diff_bad = repo.preview(&tx_bad)?;
    let val_bad = repo.validate(&mut tx_bad, &verify_opts, None)?;
    assert!(!val_bad.passed);
    let post2 = val_bad.reports[0]
        .obligations
        .iter()
        .find(|o| o.id == "fn_adc_to_mv:ensures:2")
        .ok_or("missing ensures:2 obligation")?;
    assert_eq!(post2.status, Status::Disproved);
    let ce = post2
        .counterexample
        .clone()
        .ok_or("expected endpoint counterexample")?;
    assert!(ce.replayed);
    assert_eq!(
        ce.args,
        vec![verent::Value::Int {
            ty: Primitive::U16,
            value: 4095
        }]
    );
    assert_eq!(
        ce.observed,
        Some(verent::Value::Int {
            ty: Primitive::U32,
            value: 0
        })
    );
    assert!(replay_counterexample(repo.current(), &ce).map(|b| !b)?);
    repo.record_counterexample(ce.clone());

    let commit_err = repo
        .commit(&mut tx_bad, &val_bad.id, &base_hash)
        .expect_err("strict commit must reject disproved body");
    repo.abort(&mut tx_bad);
    assert_eq!(repo.current_hash(), base_hash);
    assert_eq!(repo.history().len(), 1);
    println!(
        "4-6. Constant-zero draft DISPROVED on {} (4095 -> 0, expected 3300); diff changed {} entity; strict commit rejected ({}); aborted cleanly",
        post2.id,
        diff_bad.impact.changes.len(),
        commit_err.code
    );

    // 7-8. Apply correct implementation with explicit let binding, validate against
    // contracts + endpoint tests + recorded counterexample replay, and commit.
    let mut tx_fix = repo.begin("ai_agent");
    tx_fix.apply(EditOp::ReplaceBody {
        entity: fn_id.clone(),
        expected_entity_revision: fn_rev,
        body: vec![
            Stmt::Let {
                binding: Binding {
                    id: "var_scaled".into(),
                    name: "scaled".into(),
                    ty: TypeRef::Primitive(Primitive::U32),
                },
                value: Expr::Binary {
                    op: Op::Mul,
                    left: Box::new(Expr::Widen {
                        ty: Primitive::U32,
                        value: Box::new(Expr::Read("arg_sample".into())),
                    }),
                    right: Box::new(Expr::Int {
                        ty: Primitive::U32,
                        value: "3300".into(),
                    }),
                },
            },
            Stmt::Return(Expr::Binary {
                op: Op::Div,
                left: Box::new(Expr::Read("var_scaled".into())),
                right: Box::new(Expr::Int {
                    ty: Primitive::U32,
                    value: "4095".into(),
                }),
            }),
        ],
    })?;
    let val_fix = repo.validate(&mut tx_fix, &verify_opts, None)?;
    assert!(val_fix.passed);
    assert!(val_fix.test_results.iter().all(|t| t.passed));
    assert!(val_fix
        .counterexample_replays
        .iter()
        .all(|r| !r.still_fails));
    let fixed_snap = repo.commit(&mut tx_fix, &val_fix.id, &base_hash)?;
    println!(
        "7-8. Repaired body validated (counterexample resolved, {} tests passed) and committed: {}",
        val_fix.test_results.len(),
        fixed_snap.hash()
    );

    // 9. Rename protected adc_to_mv -> sample_to_mv with separate owner approval.
    let mut tx_rename = repo.begin("ai_agent");
    let fixed_rev = fixed_snap
        .revision(&fn_id)
        .ok_or("missing fixed fn revision")?
        .to_owned();
    tx_rename.apply(EditOp::Rename {
        entity: fn_id.clone(),
        expected_entity_revision: fixed_rev,
        new_name: "sample_to_mv".into(),
    })?;
    let diff_rename = repo.preview(&tx_rename)?;
    assert_eq!(diff_rename.requires_approval, vec![fn_id.clone()]);
    let approval = Approval {
        id: "app_adc_rename_1".into(),
        approver: "owner_lead".into(),
        base_snapshot_hash: fixed_snap.hash().to_owned(),
        candidate_snapshot_hash: diff_rename.impact.candidate_snapshot_hash.clone(),
        approved_entities: vec![fn_id.clone()],
        rationale: "Approved public function rename while preserving logical ID".into(),
    };
    let val_rename = repo.validate(&mut tx_rename, &verify_opts, Some(approval))?;
    assert!(val_rename.passed);
    let renamed_snap = repo.commit(&mut tx_rename, &val_rename.id, fixed_snap.hash())?;
    let deps = query_dependencies(&renamed_snap, &fn_id, Direction::Outgoing, None)?;
    assert!(deps
        .iter()
        .any(|e| e.target == "type_adc12" && e.kind == EdgeKind::TypeUse));
    println!(
        "9. Renamed metrology.adc_to_mv -> metrology.sample_to_mv with owner approval; logical ID {fn_id} & TypeUse edge preserved; history len = {}",
        repo.history().len()
    );

    // 10. Export readable source + manifest, restore to fresh Snapshot, and reproduce VERIFIED evidence.
    let (vrn_text, manifest_bytes) = export_source(&renamed_snap)?;
    let restored = import_source(&vrn_text, Some(&manifest_bytes))?;
    assert_eq!(restored.canonical_json(), renamed_snap.canonical_json());
    assert_eq!(restored.hash(), renamed_snap.hash());
    let restored_report = verify_function(&restored, &fn_id, &verify_opts)?;
    assert!(restored_report
        .obligations
        .iter()
        .all(|o| o.status == Status::Verified && !o.vacuous));
    println!(
        "10. Exported & restored snapshot {}: all {} obligations VERIFIED",
        restored.hash(),
        restored_report.obligations.len()
    );

    Ok(())
}
