//! Independent M10 requirement/decision graph, governed multi-function change,
//! and semantic compatibility tests. Derived strictly from `docs/SPECIFICATION.md` §18.2,
//! §18.5, and `docs/DECISIONS.md` D035.

use serde_json::Value as Json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{
    apply_edits, check_compatibility, governed_requirement_change, impact_of_requirement,
    import_source, validate_req_graph, Approval, Bounds, CompatStatus, Decision, EditOp, Policy,
    Primitive, Repository, Requirement, RequirementGraph, RequirementStatus, Snapshot,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m10-rc-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create temp dir: {e}"),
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

fn load_src(src: &str) -> Snapshot {
    import_source(src, None).unwrap_or_else(|d| {
        panic!(
            "valid fixture rejected: {}\nsource:\n{src}",
            serde_json::to_string(&d).unwrap()
        )
    })
}

fn id_of(snap: &Snapshot, module: &str, name: &str) -> String {
    snap.resolve(module, name)
        .unwrap_or_else(|| panic!("missing {module}.{name}"))
        .to_string()
}

fn rev_of(snap: &Snapshot, id: &str) -> String {
    snap.revision(id)
        .unwrap_or_else(|| panic!("missing revision for {id}"))
        .to_string()
}

fn multi_fn_fixture() -> Snapshot {
    load_src(
        r#"
module core;

type Sample = u16 where 0 <= value <= 100;

fn scale(x: Sample) -> u16
    requires x <= 100u16
    ensures result <= 200u16
{
    return x * 2u16;
}

fn bias(x: Sample) -> u16
    requires x <= 100u16
    ensures result <= 210u16
{
    return scale(x) + 10u16;
}

module app;
import core;

fn report(x: core.Sample) -> u16
    requires x <= 100u16
    ensures result <= 210u16
{
    return core.bias(x);
}
"#,
    )
}

fn base_graph(snap: &Snapshot) -> RequirementGraph {
    let sample_id = id_of(snap, "core", "Sample");
    let scale_id = id_of(snap, "core", "scale");
    let bias_id = id_of(snap, "core", "bias");
    let report_id = id_of(snap, "app", "report");
    RequirementGraph {
        schema: 1,
        requirements: vec![
            Requirement {
                id: "REQ-SCALE".into(),
                title: "Bounded scaling".into(),
                statement: "scale maps Sample (0..=100) into 0..=200".into(),
                owner: "owner_alice".into(),
                targets: vec![sample_id, scale_id],
                status: RequirementStatus::Active,
            },
            Requirement {
                id: "REQ-REPORT".into(),
                title: "Bounded report".into(),
                statement: "report preserves bounded bias output".into(),
                owner: "owner_bob".into(),
                targets: vec![bias_id, report_id],
                status: RequirementStatus::Active,
            },
        ],
        decisions: vec![
            Decision {
                id: "DEC-1".into(),
                title: "Initial scaling bound".into(),
                rationale: "Keep 16-bit headroom".into(),
                requirements: vec!["REQ-SCALE".into()],
                supersedes: vec![],
                approver: Some("owner_alice".into()),
            },
            Decision {
                id: "DEC-2".into(),
                title: "Bias reporting contract".into(),
                rationale: "Expose +10 offset safely".into(),
                requirements: vec!["REQ-SCALE".into(), "REQ-REPORT".into()],
                supersedes: vec!["DEC-1".into()],
                approver: Some("owner_bob".into()),
            },
        ],
    }
}

#[test]
fn req_graph_validation_rules_and_order_independent_hash() {
    let snap = multi_fn_fixture();
    let valid = base_graph(&snap);
    validate_req_graph(&valid, &snap).expect("valid requirement graph");

    // Hash determinism across Vec reordering (requirements, decisions, targets, supersedes).
    let mut reordered = valid.clone();
    reordered.requirements.reverse();
    reordered.decisions.reverse();
    for r in &mut reordered.requirements {
        r.targets.reverse();
    }
    for d in &mut reordered.decisions {
        d.requirements.reverse();
    }
    assert_eq!(
        valid.hash(),
        reordered.hash(),
        "RequirementGraph::hash must be deterministic and order-independent"
    );
    assert_eq!(valid.hash().len(), 64, "SHA-256 hex digest length");

    // Schema != 1 rejected.
    let mut bad_schema = valid.clone();
    bad_schema.schema = 2;
    assert!(validate_req_graph(&bad_schema, &snap).is_err());

    // Empty requirement ID rejected.
    let mut empty_req = valid.clone();
    empty_req.requirements[0].id = String::new();
    assert!(validate_req_graph(&empty_req, &snap).is_err());

    // Duplicate requirement ID rejected.
    let mut dup_req = valid.clone();
    dup_req.requirements[1].id = dup_req.requirements[0].id.clone();
    assert!(validate_req_graph(&dup_req, &snap).is_err());

    // Empty decision ID rejected.
    let mut empty_dec = valid.clone();
    empty_dec.decisions[0].id = String::new();
    assert!(validate_req_graph(&empty_dec, &snap).is_err());

    // Duplicate decision ID rejected.
    let mut dup_dec = valid.clone();
    dup_dec.decisions[1].id = dup_dec.decisions[0].id.clone();
    assert!(validate_req_graph(&dup_dec, &snap).is_err());

    // Empty owner rejected.
    let mut empty_owner = valid.clone();
    empty_owner.requirements[0].owner = String::new();
    assert!(validate_req_graph(&empty_owner, &snap).is_err());

    // Dangling target rejected.
    let mut bad_target = valid.clone();
    bad_target.requirements[0]
        .targets
        .push("fn_does_not_exist".into());
    assert!(validate_req_graph(&bad_target, &snap).is_err());

    // Dangling Decision.requirements rejected.
    let mut bad_dec_req = valid.clone();
    bad_dec_req.decisions[0]
        .requirements
        .push("REQ-MISSING".into());
    assert!(validate_req_graph(&bad_dec_req, &snap).is_err());

    // Dangling Decision.supersedes rejected.
    let mut bad_sup = valid.clone();
    bad_sup.decisions[1].supersedes.push("DEC-MISSING".into());
    assert!(validate_req_graph(&bad_sup, &snap).is_err());

    // Cycle in Decision.supersedes rejected (DEC-1 -> DEC-2 -> DEC-1).
    let mut cyc = valid.clone();
    cyc.decisions[0].supersedes.push("DEC-2".into());
    assert!(validate_req_graph(&cyc, &snap).is_err());

    // Self-cycle rejected (DEC-1 -> DEC-1).
    let mut self_cyc = valid;
    self_cyc.decisions[0].supersedes.push("DEC-1".into());
    assert!(validate_req_graph(&self_cyc, &snap).is_err());
}

#[test]
fn impact_of_requirement_collects_direct_transitive_and_decisions() {
    let snap = multi_fn_fixture();
    let graph = base_graph(&snap);
    let sample_id = id_of(&snap, "core", "Sample");
    let scale_id = id_of(&snap, "core", "scale");
    let bias_id = id_of(&snap, "core", "bias");
    let report_id = id_of(&snap, "app", "report");

    let impact = impact_of_requirement(&graph, &snap, "REQ-SCALE").expect("impact for REQ-SCALE");
    assert_eq!(impact.requirement_id, "REQ-SCALE");
    assert!(impact.direct_targets.contains(&sample_id));
    assert!(impact.direct_targets.contains(&scale_id));
    assert!(
        impact.transitive_dependents.contains(&bias_id),
        "bias calls scale: {:?}",
        impact.transitive_dependents
    );
    assert!(
        impact.transitive_dependents.contains(&report_id),
        "report transitively depends on scale via bias: {:?}",
        impact.transitive_dependents
    );
    assert_eq!(
        impact.governing_decisions,
        vec!["DEC-1".to_string(), "DEC-2".to_string()]
    );

    // Unknown requirement ID rejected.
    assert!(impact_of_requirement(&graph, &snap, "REQ-UNKNOWN").is_err());
}

#[test]
fn governed_requirement_change_enforces_approval_and_atomic_rollback() {
    let snap = multi_fn_fixture();
    let scale_id = id_of(&snap, "core", "scale");
    let bias_id = id_of(&snap, "core", "bias");
    let report_id = id_of(&snap, "app", "report");

    let ops = vec![
        EditOp::ReplaceContractsVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&snap, &scale_id),
            requires_vrn: vec!["x <= 100u16".into()],
            ensures_vrn: vec!["result <= 200u16".into(), "result >= 0u16".into()],
        },
        EditOp::ReplaceContractsVrn {
            entity: bias_id.clone(),
            expected_entity_revision: rev_of(&snap, &bias_id),
            requires_vrn: vec!["x <= 100u16".into()],
            ensures_vrn: vec!["result <= 210u16".into(), "result >= 10u16".into()],
        },
    ];
    let candidate = apply_edits(&snap, &ops).expect("candidate edits must apply");
    let base_hash = snap.hash().to_owned();
    let cand_hash = candidate.hash().to_owned();
    let valid_approval = Approval {
        id: "APR-M10".into(),
        approver: "owner_alice".into(),
        base_snapshot_hash: base_hash.clone(),
        candidate_snapshot_hash: cand_hash.clone(),
        approved_entities: vec![scale_id.clone(), bias_id.clone(), report_id],
        rationale: "Tighten non-negativity guarantees across scale and bias".into(),
    };
    let good_decision = Decision {
        id: "DEC-3".into(),
        title: "Strengthen lower bounds".into(),
        rationale: "Explicitly document >=0 and >=10".into(),
        requirements: vec!["REQ-SCALE".into()],
        supersedes: vec!["DEC-2".into()],
        approver: Some("owner_alice".into()),
    };

    // 1. Missing req_id in decision.requirements rejected with rollback.
    {
        let mut repo = Repository::new(
            Snapshot::from_json(&snap.canonical_json()).unwrap(),
            Policy::default(),
        );
        let mut graph = base_graph(&snap);
        let orig_hash = repo.current_hash().to_owned();
        let orig_hist = repo.history().to_vec();
        let orig_graph = graph.clone();
        let mut wrong_dec = good_decision.clone();
        wrong_dec.requirements = vec!["REQ-REPORT".into()];
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-SCALE",
            "updated",
            wrong_dec,
            ops.clone(),
            Some(valid_approval.clone()),
            "agent_worker",
        )
        .expect_err("missing req_id in decision.requirements must fail");
        assert!(!err.code.is_empty());
        assert_eq!(repo.current_hash(), orig_hash);
        assert_eq!(repo.history(), orig_hist.as_slice());
        assert_eq!(graph, orig_graph);
    }

    // 2. Missing decision.approver rejected with `approval_required` and rollback.
    {
        let mut repo = Repository::new(
            Snapshot::from_json(&snap.canonical_json()).unwrap(),
            Policy::default(),
        );
        let mut graph = base_graph(&snap);
        let orig_graph = graph.clone();
        let mut no_apr_dec = good_decision.clone();
        no_apr_dec.approver = None;
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-SCALE",
            "updated",
            no_apr_dec,
            ops.clone(),
            Some(valid_approval.clone()),
            "agent_worker",
        )
        .expect_err("missing decision.approver must fail");
        assert_eq!(err.code, "approval_required");
        assert_eq!(repo.current_hash(), base_hash);
        assert_eq!(repo.history().len(), 1);
        assert_eq!(graph, orig_graph);
    }

    // 3. Self-approval rejected with `self_approval_forbidden` and rollback.
    {
        let mut repo = Repository::new(
            Snapshot::from_json(&snap.canonical_json()).unwrap(),
            Policy::default(),
        );
        let mut graph = base_graph(&snap);
        let orig_graph = graph.clone();
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-SCALE",
            "updated",
            good_decision.clone(),
            ops.clone(),
            Some(valid_approval.clone()),
            "owner_alice",
        )
        .expect_err("self-approval must fail");
        assert_eq!(err.code, "self_approval_forbidden");
        assert_eq!(repo.current_hash(), base_hash);
        assert_eq!(repo.history().len(), 1);
        assert_eq!(graph, orig_graph);
    }

    // 4. Missing Approval object on contract edit rejected with atomic rollback.
    {
        let mut repo = Repository::new(
            Snapshot::from_json(&snap.canonical_json()).unwrap(),
            Policy::default(),
        );
        let mut graph = base_graph(&snap);
        let orig_graph = graph.clone();
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-SCALE",
            "updated",
            good_decision.clone(),
            ops.clone(),
            None,
            "agent_worker",
        )
        .expect_err("missing Approval on contract edit must fail");
        assert!(!err.code.is_empty());
        assert_eq!(repo.current_hash(), base_hash);
        assert_eq!(repo.history().len(), 1);
        assert_eq!(graph, orig_graph);
    }

    // 5. Failing verification op rolls back both repo and graph.
    {
        let mut repo = Repository::new(
            Snapshot::from_json(&snap.canonical_json()).unwrap(),
            Policy::default(),
        );
        let mut graph = base_graph(&snap);
        let orig_graph = graph.clone();
        let bad_ops = vec![EditOp::ReplaceBodyVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&snap, &scale_id),
            body_vrn: "return 999u16;".into(),
        }];
        let bad_cand = apply_edits(&snap, &bad_ops).unwrap();
        let bad_apr = Approval {
            candidate_snapshot_hash: bad_cand.hash().to_owned(),
            ..valid_approval.clone()
        };
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-SCALE",
            "updated",
            good_decision.clone(),
            bad_ops,
            Some(bad_apr),
            "agent_worker",
        )
        .expect_err("failing verification must fail commit and roll back");
        assert!(!err.code.is_empty());
        assert_eq!(repo.current_hash(), base_hash);
        assert_eq!(repo.history().len(), 1);
        assert_eq!(graph, orig_graph);
    }

    // 6. Valid separate owner approval updating multiple functions succeeds atomically.
    {
        let mut repo = Repository::new(
            Snapshot::from_json(&snap.canonical_json()).unwrap(),
            Policy::default(),
        );
        let mut graph = base_graph(&snap);
        let orig_graph_hash = graph.hash();
        let new_stmt = "scale maps 0..=100 to 0..=200 and bias maps to 10..=210";
        let report = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-SCALE",
            new_stmt,
            good_decision,
            ops,
            Some(valid_approval),
            "agent_worker",
        )
        .expect("governed multi-function change must succeed");
        assert_eq!(report.requirement_id, "REQ-SCALE");
        assert_eq!(report.decision_id, "DEC-3");
        assert_eq!(report.base_hash, base_hash);
        assert_eq!(report.candidate_hash, cand_hash);
        assert_eq!(repo.current_hash(), cand_hash);
        assert_eq!(repo.history().len(), 2);
        assert_ne!(report.graph_hash, orig_graph_hash);
        assert_eq!(graph.hash(), report.graph_hash);
        assert!(!report.validation_id.is_empty());
        assert_eq!(
            graph
                .requirements
                .iter()
                .find(|r| r.id == "REQ-SCALE")
                .unwrap()
                .statement,
            new_stmt
        );
        assert!(graph.decisions.iter().any(|d| d.id == "DEC-3"));
        validate_req_graph(&graph, repo.current()).expect("updated graph stays valid");
    }
}

#[test]
fn check_compatibility_classifies_all_semantic_changes() {
    let base = multi_fn_fixture();
    let sample_id = id_of(&base, "core", "Sample");
    let scale_id = id_of(&base, "core", "scale");
    let bias_id = id_of(&base, "core", "bias");

    // 1. Identical snapshots -> Compatible.
    let same = check_compatibility(&base, &base);
    assert_eq!(same.overall, CompatStatus::Compatible);
    assert_eq!(same.base_hash, base.hash());
    assert_eq!(same.candidate_hash, base.hash());

    // 2. Body-only edit -> Compatible.
    let body_cand = apply_edits(
        &base,
        &[EditOp::ReplaceBodyVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            body_vrn: "return x + x;".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        check_compatibility(&base, &body_cand).overall,
        CompatStatus::Compatible
    );

    // 3. Postcondition strengthened (same requires, strictly added ensures) -> Compatible.
    let post_strong = apply_edits(
        &base,
        &[EditOp::ReplaceContractsVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            requires_vrn: vec!["x <= 100u16".into()],
            ensures_vrn: vec!["result <= 200u16".into(), "result >= 0u16".into()],
        }],
    )
    .unwrap();
    let rep_ps = check_compatibility(&base, &post_strong);
    assert_eq!(rep_ps.overall, CompatStatus::Compatible);
    let ps_ent = rep_ps
        .entities
        .iter()
        .find(|e| e.entity_id == scale_id)
        .unwrap();
    assert!(
        ps_ent
            .reasons
            .iter()
            .any(|r| r.contains("postcondition_strengthened")),
        "reasons: {:?}",
        ps_ent.reasons
    );

    // 4. Precondition weakened (same ensures, strictly removed requires) -> Compatible.
    let pre_weak = apply_edits(
        &base,
        &[EditOp::ReplaceContractsVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            requires_vrn: vec![],
            ensures_vrn: vec!["result <= 200u16".into()],
        }],
    )
    .unwrap();
    let rep_pw = check_compatibility(&base, &pre_weak);
    assert_eq!(rep_pw.overall, CompatStatus::Compatible);
    let pw_ent = rep_pw
        .entities
        .iter()
        .find(|e| e.entity_id == scale_id)
        .unwrap();
    assert!(
        pw_ent
            .reasons
            .iter()
            .any(|r| r.contains("precondition_weakened")),
        "reasons: {:?}",
        pw_ent.reasons
    );

    // 5. Removed ensures -> Breaking.
    let post_weak = apply_edits(
        &base,
        &[EditOp::ReplaceContractsVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            requires_vrn: vec!["x <= 100u16".into()],
            ensures_vrn: vec![],
        }],
    )
    .unwrap();
    assert_eq!(
        check_compatibility(&base, &post_weak).overall,
        CompatStatus::Breaking
    );

    // 6. Added requires -> Breaking.
    let pre_strong = apply_edits(
        &base,
        &[EditOp::ReplaceContractsVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            requires_vrn: vec!["x <= 100u16".into(), "x >= 1u16".into()],
            ensures_vrn: vec!["result <= 200u16".into()],
        }],
    )
    .unwrap();
    assert_eq!(
        check_compatibility(&base, &pre_strong).overall,
        CompatStatus::Breaking
    );

    // 7. Non-trivial contract edit -> Unknown.
    let nontrivial = apply_edits(
        &base,
        &[EditOp::ReplaceContractsVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            requires_vrn: vec!["x <= 100u16".into()],
            ensures_vrn: vec!["result == x * 2u16".into()],
        }],
    )
    .unwrap();
    assert_eq!(
        check_compatibility(&base, &nontrivial).overall,
        CompatStatus::Unknown
    );

    // 8. Type bounds narrowed -> Breaking; widened -> Compatible.
    let narrowed = apply_edits(
        &base,
        &[EditOp::UpdateBounds {
            entity: sample_id.clone(),
            expected_entity_revision: rev_of(&base, &sample_id),
            bounds: Some(Bounds {
                min: "0".into(),
                max: "50".into(),
            }),
        }],
    )
    .unwrap();
    assert_eq!(
        check_compatibility(&base, &narrowed).overall,
        CompatStatus::Breaking
    );

    let widened = apply_edits(
        &base,
        &[EditOp::UpdateBounds {
            entity: sample_id.clone(),
            expected_entity_revision: rev_of(&base, &sample_id),
            bounds: Some(Bounds {
                min: "0".into(),
                max: "200".into(),
            }),
        }],
    )
    .unwrap();
    assert_eq!(
        check_compatibility(&base, &widened).overall,
        CompatStatus::Compatible
    );

    // 9. Type repr change -> Breaking.
    let repr_base = load_src("module t;\ntype Num = u16;\n");
    let repr_cand = load_src("module t;\ntype Num = u32;\n");
    assert_eq!(id_of(&repr_base, "t", "Num"), id_of(&repr_cand, "t", "Num"));
    assert_eq!(
        check_compatibility(&repr_base, &repr_cand).overall,
        CompatStatus::Breaking
    );

    // 10. Type L1 change -> Breaking.
    let l1_base = load_src("module t;\ntype Pair = record { a: u8, b: u8 };\n");
    let l1_cand = load_src("module t;\ntype Pair = record { a: u8, b: u16 };\n");
    assert_eq!(id_of(&l1_base, "t", "Pair"), id_of(&l1_cand, "t", "Pair"));
    assert_eq!(
        check_compatibility(&l1_base, &l1_cand).overall,
        CompatStatus::Breaking
    );

    // 11. Function signature change -> Breaking (`signature_changed`).
    let scale_fn = base
        .program()
        .functions
        .iter()
        .find(|f| f.id == scale_id)
        .unwrap();
    let mut new_params = scale_fn.params.clone();
    new_params[0].ty = verent::TypeRef::Primitive(Primitive::U16);
    let sig_cand = apply_edits(
        &base,
        &[EditOp::UpdateSignature {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            params: new_params,
            result: verent::TypeRef::Primitive(Primitive::U16),
        }],
    )
    .unwrap();
    let rep_sig = check_compatibility(&base, &sig_cand);
    assert_eq!(rep_sig.overall, CompatStatus::Breaking);
    let sig_ent = rep_sig
        .entities
        .iter()
        .find(|e| e.entity_id == scale_id)
        .unwrap();
    assert!(
        sig_ent
            .reasons
            .iter()
            .any(|r| r.contains("signature_changed")),
        "reasons: {:?}",
        sig_ent.reasons
    );

    // 12. Removed entity -> Breaking (`removed_entity`).
    let report_id = id_of(&base, "app", "report");
    let rem_cand = apply_edits(
        &base,
        &[
            EditOp::RemoveEntity {
                entity: report_id.clone(),
                expected_entity_revision: rev_of(&base, &report_id),
            },
            EditOp::RemoveEntity {
                entity: bias_id,
                expected_entity_revision: rev_of(&base, &id_of(&base, "core", "bias")),
            },
        ],
    )
    .unwrap();
    let rep_rem = check_compatibility(&base, &rem_cand);
    assert_eq!(rep_rem.overall, CompatStatus::Breaking);
    let rem_ent = rep_rem
        .entities
        .iter()
        .find(|e| e.entity_id == report_id)
        .unwrap();
    assert!(
        rem_ent.reasons.iter().any(|r| r.contains("removed_entity")),
        "reasons: {:?}",
        rem_ent.reasons
    );

    // 13. Renamed public symbol (same ID, different name) -> Breaking (`renamed_public_symbol`, `id_preserved`).
    let ren_cand = apply_edits(
        &base,
        &[EditOp::Rename {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            new_name: "rescale".into(),
        }],
    )
    .unwrap();
    let rep_ren = check_compatibility(&base, &ren_cand);
    assert_eq!(rep_ren.overall, CompatStatus::Breaking);
    let ren_ent = rep_ren
        .entities
        .iter()
        .find(|e| e.entity_id == scale_id)
        .unwrap();
    assert!(
        ren_ent
            .reasons
            .iter()
            .any(|r| r.contains("renamed_public_symbol")),
        "reasons: {:?}",
        ren_ent.reasons
    );
    assert!(
        ren_ent.reasons.iter().any(|r| r.contains("id_preserved")),
        "reasons: {:?}",
        ren_ent.reasons
    );
}

#[test]
fn cli_verent_compat_reports_compatible_and_breaking_json() {
    let scratch = Scratch::new();
    let base = multi_fn_fixture();
    let scale_id = id_of(&base, "core", "scale");
    let compat_cand = apply_edits(
        &base,
        &[EditOp::ReplaceBodyVrn {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            body_vrn: "return x + x;".into(),
        }],
    )
    .unwrap();
    let break_cand = apply_edits(
        &base,
        &[EditOp::Rename {
            entity: scale_id.clone(),
            expected_entity_revision: rev_of(&base, &scale_id),
            new_name: "rescale".into(),
        }],
    )
    .unwrap();

    let base_p = scratch.path("base.json");
    let compat_p = scratch.path("compat.json");
    let break_p = scratch.path("break.json");
    fs::write(&base_p, base.canonical_json()).unwrap();
    fs::write(&compat_p, compat_cand.canonical_json()).unwrap();
    fs::write(&break_p, break_cand.canonical_json()).unwrap();

    let out_ok = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "compat",
            base_p.to_str().unwrap(),
            compat_p.to_str().unwrap(),
        ])
        .output()
        .expect("run verent compat (compatible)");
    assert_eq!(
        out_ok.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
    assert!(out_ok.stderr.is_empty());
    let ok_json: Json = serde_json::from_slice(&out_ok.stdout).expect("compat JSON");
    assert_eq!(ok_json["overall"], "compatible");
    assert_eq!(ok_json["base_hash"], base.hash());
    assert_eq!(ok_json["candidate_hash"], compat_cand.hash());

    let out_brk = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "compat",
            base_p.to_str().unwrap(),
            break_p.to_str().unwrap(),
        ])
        .output()
        .expect("run verent compat (breaking)");
    let brk_json: Json = serde_json::from_slice(&out_brk.stdout).expect("breaking compat JSON");
    assert_eq!(brk_json["overall"], "breaking");
    assert_eq!(brk_json["base_hash"], base.hash());
    assert_eq!(brk_json["candidate_hash"], break_cand.hash());
}

#[test]
fn governed_change_rejects_approver_mismatch_and_compat_detects_reordered_contracts() {
    // 1. decision.approver != approval.approver rejected with `approval_mismatch` and full rollback.
    let snap = multi_fn_fixture();
    let scale_id = id_of(&snap, "core", "scale");
    let base_hash = snap.hash().to_owned();
    let ops = vec![EditOp::ReplaceContractsVrn {
        entity: scale_id.clone(),
        expected_entity_revision: rev_of(&snap, &scale_id),
        requires_vrn: vec!["x <= 100u16".into()],
        ensures_vrn: vec!["result <= 200u16".into(), "result >= 0u16".into()],
    }];
    let cand = apply_edits(&snap, &ops).expect("candidate edits apply");
    let mismatch_approval = Approval {
        id: "APR-MISMATCH".into(),
        approver: "owner_bob".into(),
        base_snapshot_hash: base_hash.clone(),
        candidate_snapshot_hash: cand.hash().to_owned(),
        approved_entities: vec![scale_id.clone()],
        rationale: "Different approver than decision".into(),
    };
    let decision = Decision {
        id: "DEC-MISMATCH".into(),
        title: "Mismatched approvers".into(),
        rationale: "Must fail closed".into(),
        requirements: vec!["REQ-SCALE".into()],
        supersedes: vec!["DEC-2".into()],
        approver: Some("owner_alice".into()),
    };
    let mut repo = Repository::new(
        Snapshot::from_json(&snap.canonical_json()).unwrap(),
        Policy::default(),
    );
    let mut graph = base_graph(&snap);
    let orig_hist = repo.history().to_vec();
    let orig_graph = graph.clone();
    let err = governed_requirement_change(
        &mut repo,
        &mut graph,
        "REQ-SCALE",
        "should not commit",
        decision,
        ops,
        Some(mismatch_approval),
        "agent_worker",
    )
    .expect_err("decision.approver != approval.approver must fail");
    assert_eq!(err.code, "approval_mismatch", "{err:?}");
    assert_eq!(repo.current_hash(), base_hash);
    assert_eq!(repo.history(), orig_hist.as_slice());
    assert_eq!(graph, orig_graph);

    // 2. Reordered identical ensures / requires -> Compatible with `contract_reordered`.
    let reorder_base = load_src(
        r#"
module r;

fn clamp_check(x: u16) -> u16
    requires x <= 100u16
    requires x >= 10u16
    ensures result <= 200u16
    ensures result >= 20u16
{
    return x * 2u16;
}
"#,
    );
    let fn_id = id_of(&reorder_base, "r", "clamp_check");
    let fn_rev = rev_of(&reorder_base, &fn_id);

    for (label, reqs, enss) in [
        (
            "ensures_only",
            vec!["x <= 100u16".into(), "x >= 10u16".into()],
            vec!["result >= 20u16".into(), "result <= 200u16".into()],
        ),
        (
            "requires_only",
            vec!["x >= 10u16".into(), "x <= 100u16".into()],
            vec!["result <= 200u16".into(), "result >= 20u16".into()],
        ),
        (
            "both",
            vec!["x >= 10u16".into(), "x <= 100u16".into()],
            vec!["result >= 20u16".into(), "result <= 200u16".into()],
        ),
    ] {
        let cand = apply_edits(
            &reorder_base,
            &[EditOp::ReplaceContractsVrn {
                entity: fn_id.clone(),
                expected_entity_revision: fn_rev.clone(),
                requires_vrn: reqs,
                ensures_vrn: enss,
            }],
        )
        .expect("reordered contracts apply");
        let rep = check_compatibility(&reorder_base, &cand);
        assert_eq!(rep.overall, CompatStatus::Compatible, "{label}: {rep:?}");
        let ent = rep.entities.iter().find(|e| e.entity_id == fn_id).unwrap();
        assert!(
            ent.reasons.iter().any(|r| r == "contract_reordered"),
            "{label}: expected contract_reordered, got {:?}",
            ent.reasons
        );
        assert!(
            !ent.reasons
                .iter()
                .any(|r| r == "postcondition_strengthened" || r == "precondition_weakened"),
            "{label}: unexpected misleading reason {:?}",
            ent.reasons
        );
    }
}
