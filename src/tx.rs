//! In-memory transactional repository, governance policy, owner approvals,
//! semantic diffs, validation records, and strict commit/abort (M6).

use crate::edit::{analyze_impact, apply_edits, EditOp, ImpactReport};
use crate::evaluator::{execute, Fault, Value, MAX_STEPS};
use crate::model::Diagnostic;
use crate::query::{entity_kind, SymbolKind};
use crate::snapshot::Snapshot;
use crate::verify::{
    check_evidence, replay_counterexample, verify_function, Counterexample, Evidence,
    ObligationKind, Status, VerifyOptions, VerifyReport,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyMode {
    Strict,
    Exploratory,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub mode: PolicyMode,
    pub allow_unknown: bool,
    pub require_non_vacuous: bool,
    pub protected_entities: Vec<String>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            mode: PolicyMode::Strict,
            allow_unknown: false,
            require_non_vacuous: true,
            protected_entities: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub approver: String,
    pub base_snapshot_hash: String,
    pub candidate_snapshot_hash: String,
    pub approved_entities: Vec<String>,
    pub rationale: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionTest {
    pub id: String,
    pub function: String,
    pub args: Vec<Value>,
    pub expected: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub id: String,
    pub passed: bool,
    pub observed: Option<Value>,
    pub fault: Option<Fault>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterexampleReplay {
    pub function: String,
    pub args: Vec<Value>,
    pub still_fails: bool,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticDiff {
    pub impact: ImpactReport,
    pub requires_approval: Vec<String>,
    pub protected_changes: Vec<String>,
    pub policy_weakened: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationRecord {
    pub id: String,
    pub tx_id: String,
    pub base_snapshot_hash: String,
    pub candidate_snapshot_hash: String,
    pub policy: Policy,
    pub policy_hash: String,
    pub diff: SemanticDiff,
    pub reports: Vec<VerifyReport>,
    pub test_results: Vec<TestResult>,
    pub counterexample_replays: Vec<CounterexampleReplay>,
    pub approval: Option<Approval>,
    pub evidence_status: BTreeMap<String, Status>,
    pub passed: bool,
    pub blockers: Vec<Diagnostic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxStatus {
    Open,
    Committed,
    Aborted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    id: String,
    author: String,
    base_snapshot_hash: String,
    operations: Vec<EditOp>,
    status: TxStatus,
    last_validation: Option<ValidationRecord>,
}

impl Transaction {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn author(&self) -> &str {
        &self.author
    }

    pub fn base_snapshot_hash(&self) -> &str {
        &self.base_snapshot_hash
    }

    pub fn operations(&self) -> &[EditOp] {
        &self.operations
    }

    pub fn status(&self) -> TxStatus {
        self.status
    }

    pub fn last_validation(&self) -> Option<&ValidationRecord> {
        self.last_validation.as_ref()
    }

    pub fn apply(&mut self, op: EditOp) -> Result<(), Diagnostic> {
        if self.status != TxStatus::Open {
            return Err(Diagnostic::new(
                "invalid_transaction_state",
                "/tx/status",
                "cannot modify a closed transaction",
                Some(&self.id),
            ));
        }
        self.operations.push(op);
        self.last_validation = None;
        Ok(())
    }

    pub fn apply_batch(&mut self, ops: Vec<EditOp>) -> Result<(), Diagnostic> {
        if self.status != TxStatus::Open {
            return Err(Diagnostic::new(
                "invalid_transaction_state",
                "/tx/status",
                "cannot modify a closed transaction",
                Some(&self.id),
            ));
        }
        self.operations.extend(ops);
        self.last_validation = None;
        Ok(())
    }
}

pub struct Repository {
    snapshots: BTreeMap<String, Snapshot>,
    history: Vec<String>,
    current_hash: String,
    policy: Policy,
    evidence: BTreeMap<String, Vec<Evidence>>,
    regression_tests: Vec<RegressionTest>,
    recorded_counterexamples: Vec<Counterexample>,
    next_tx: usize,
}

impl Repository {
    pub fn new(initial: Snapshot, policy: Policy) -> Self {
        let hash = initial.hash().to_owned();
        let mut snapshots = BTreeMap::new();
        snapshots.insert(hash.clone(), initial);
        Self {
            snapshots,
            history: vec![hash.clone()],
            current_hash: hash,
            policy,
            evidence: BTreeMap::new(),
            regression_tests: Vec::new(),
            recorded_counterexamples: Vec::new(),
            next_tx: 0,
        }
    }

    pub fn current(&self) -> &Snapshot {
        &self.snapshots[&self.current_hash]
    }

    pub fn current_hash(&self) -> &str {
        &self.current_hash
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn get(&self, hash: &str) -> Option<&Snapshot> {
        self.snapshots.get(hash)
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn evidence_for(&self, hash: &str) -> &[Evidence] {
        self.evidence.get(hash).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn set_evidence(&mut self, hash: &str, evidence: Vec<Evidence>) {
        self.evidence.insert(hash.to_owned(), evidence);
    }

    pub fn register_test(&mut self, test: RegressionTest) {
        self.regression_tests.push(test);
    }

    pub fn record_counterexample(&mut self, ce: Counterexample) {
        self.recorded_counterexamples.push(ce);
    }

    pub fn begin(&mut self, author: impl Into<String>) -> Transaction {
        self.next_tx += 1;
        Transaction {
            id: format!("tx_{}", self.next_tx),
            author: author.into(),
            base_snapshot_hash: self.current_hash.clone(),
            operations: Vec::new(),
            status: TxStatus::Open,
            last_validation: None,
        }
    }

    pub fn preview(&self, tx: &Transaction) -> Result<SemanticDiff, Diagnostic> {
        let base = self.snapshots.get(&tx.base_snapshot_hash).ok_or_else(|| {
            Diagnostic::new(
                "stale_base",
                "/tx/base_snapshot_hash",
                format!("unknown base snapshot {}", tx.base_snapshot_hash),
                Some(&tx.id),
            )
        })?;
        let impact = analyze_impact(base, &tx.operations)?;
        let (requires_approval, protected_changes, _) =
            analyze_governance(&self.policy, &self.policy, &tx.operations);
        Ok(SemanticDiff {
            impact,
            requires_approval,
            protected_changes,
            policy_weakened: false,
        })
    }

    pub fn validate(
        &self,
        tx: &mut Transaction,
        options: &VerifyOptions,
        approval: Option<Approval>,
    ) -> Result<ValidationRecord, Diagnostic> {
        self.validate_with_policy(tx, &self.policy, options, approval)
    }

    pub fn validate_with_policy(
        &self,
        tx: &mut Transaction,
        policy: &Policy,
        options: &VerifyOptions,
        approval: Option<Approval>,
    ) -> Result<ValidationRecord, Diagnostic> {
        if tx.status != TxStatus::Open {
            return Err(Diagnostic::new(
                "invalid_transaction_state",
                "/tx/status",
                "cannot validate a closed transaction",
                Some(&tx.id),
            ));
        }
        let base = self.snapshots.get(&tx.base_snapshot_hash).ok_or_else(|| {
            Diagnostic::new(
                "stale_base",
                "/tx/base_snapshot_hash",
                format!("unknown base snapshot {}", tx.base_snapshot_hash),
                Some(&tx.id),
            )
        })?;

        let candidate = apply_edits(base, &tx.operations)?;
        let impact = analyze_impact(base, &tx.operations)?;
        let (requires_approval, protected_changes, policy_weakened) =
            analyze_governance(&self.policy, policy, &tx.operations);
        let diff = SemanticDiff {
            impact,
            requires_approval,
            protected_changes,
            policy_weakened,
        };

        let mut blockers = Vec::new();
        if !diff.requires_approval.is_empty() || diff.policy_weakened {
            check_approval(
                tx,
                &candidate,
                &diff.requires_approval,
                diff.policy_weakened,
                approval.as_ref(),
                &mut blockers,
            );
        }

        // Collect all changed or transitively impacted functions present in `candidate`.
        let mut target_fns = BTreeSet::new();
        for ch in &diff.impact.changes {
            if ch.kind == SymbolKind::Function && entity_kind(&candidate, &ch.id).is_some() {
                target_fns.insert(ch.id.clone());
            }
        }
        for imp in &diff.impact.impacted_entities {
            if imp.kind == SymbolKind::Function && entity_kind(&candidate, &imp.id).is_some() {
                target_fns.insert(imp.id.clone());
            }
        }

        let mut reports = Vec::with_capacity(target_fns.len());
        for fn_id in &target_fns {
            reports.push(verify_function(&candidate, fn_id, options)?);
        }

        let mut evidence_status = BTreeMap::new();
        for ev in self.evidence_for(&tx.base_snapshot_hash) {
            evidence_status.insert(ev.id.clone(), check_evidence(&candidate, ev));
        }

        let mut test_results = Vec::new();
        for test in &self.regression_tests {
            if entity_kind(&candidate, &test.function) != Some(SymbolKind::Function) {
                continue;
            }
            let result = match execute(&candidate, &test.function, &test.args, MAX_STEPS) {
                Ok(exec) => {
                    let passed = exec.value == test.expected;
                    let detail = if passed {
                        "regression test passed".into()
                    } else {
                        format!("expected {:?}, observed {:?}", test.expected, exec.value)
                    };
                    TestResult {
                        id: test.id.clone(),
                        passed,
                        observed: Some(exec.value),
                        fault: None,
                        detail,
                    }
                }
                Err(fault) => TestResult {
                    id: test.id.clone(),
                    passed: false,
                    observed: None,
                    fault: Some(fault.clone()),
                    detail: format!("execution faulted ({}): {}", fault.code, fault.message),
                },
            };
            test_results.push(result);
        }

        let mut counterexample_replays = Vec::new();
        for ce in &self.recorded_counterexamples {
            if entity_kind(&candidate, &ce.function) != Some(SymbolKind::Function) {
                continue;
            }
            let still_fails = replay_counterexample(&candidate, ce)?;
            counterexample_replays.push(CounterexampleReplay {
                function: ce.function.clone(),
                args: ce.args.clone(),
                still_fails,
                detail: if still_fails {
                    "recorded counterexample still reproduces failure".into()
                } else {
                    "recorded counterexample no longer reproduces failure".into()
                },
            });
        }

        if policy.mode == PolicyMode::Strict {
            let mut has_disproved = false;
            let mut has_unknown = false;
            let mut has_vacuous = false;
            for report in &reports {
                for ob in &report.obligations {
                    if ob.vacuous
                        || (ob.kind == ObligationKind::PreconditionSat
                            && ob.status == Status::Disproved)
                    {
                        has_vacuous = true;
                    }
                    if ob.kind != ObligationKind::PreconditionSat && ob.status == Status::Disproved
                    {
                        has_disproved = true;
                    }
                    if ob.status == Status::Unknown {
                        has_unknown = true;
                    }
                }
            }
            if has_disproved {
                blockers.push(Diagnostic::new(
                    "verification_failed",
                    "/validation/reports",
                    "one or more obligations were disproved",
                    Some(&tx.id),
                ));
            }
            if has_unknown && !policy.allow_unknown {
                blockers.push(Diagnostic::new(
                    "verification_unknown",
                    "/validation/reports",
                    "one or more obligations returned UNKNOWN under strict policy",
                    Some(&tx.id),
                ));
            }
            if has_vacuous && policy.require_non_vacuous {
                blockers.push(Diagnostic::new(
                    "vacuous_contract",
                    "/validation/reports",
                    "vacuous contract detected under strict policy",
                    Some(&tx.id),
                ));
            }
            if let Some(failed) = test_results.iter().find(|t| !t.passed) {
                blockers.push(Diagnostic::new(
                    "test_failed",
                    "/validation/test_results",
                    format!("regression test {} failed: {}", failed.id, failed.detail),
                    Some(&failed.id),
                ));
            }
            if !has_disproved
                && counterexample_replays
                    .iter()
                    .any(|r| r.still_fails && target_fns.contains(&r.function))
            {
                blockers.push(Diagnostic::new(
                    "verification_failed",
                    "/validation/counterexample_replays",
                    "recorded counterexample still reproduces failure",
                    Some(&tx.id),
                ));
            }
        }

        let policy_hash = hash_policy(policy);
        let candidate_hash = candidate.hash().to_owned();
        let passed = blockers.is_empty();
        let id = compute_validation_id(
            &tx.id,
            &tx.base_snapshot_hash,
            &candidate_hash,
            &policy_hash,
            passed,
            approval.as_ref().map(|a| a.id.as_str()),
        );

        let record = ValidationRecord {
            id,
            tx_id: tx.id.clone(),
            base_snapshot_hash: tx.base_snapshot_hash.clone(),
            candidate_snapshot_hash: candidate_hash,
            policy: policy.clone(),
            policy_hash,
            diff,
            reports,
            test_results,
            counterexample_replays,
            approval,
            evidence_status,
            passed,
            blockers,
        };
        tx.last_validation = Some(record.clone());
        Ok(record)
    }

    pub fn commit(
        &mut self,
        tx: &mut Transaction,
        validation_id: &str,
        expected_base_hash: &str,
    ) -> Result<Snapshot, Diagnostic> {
        if tx.status != TxStatus::Open {
            return Err(Diagnostic::new(
                "invalid_transaction_state",
                "/tx/status",
                "cannot commit a closed transaction",
                Some(&tx.id),
            ));
        }
        if self.current_hash != tx.base_snapshot_hash || self.current_hash != expected_base_hash {
            return Err(Diagnostic::new(
                "stale_base",
                "/tx/base_snapshot_hash",
                format!(
                    "repository head {} does not match transaction base {} and expected {}",
                    self.current_hash, tx.base_snapshot_hash, expected_base_hash
                ),
                Some(&tx.id),
            ));
        }
        let Some(validation) = tx.last_validation.clone() else {
            return Err(Diagnostic::new(
                "stale_validation",
                "/tx/last_validation",
                "transaction has no active validation record",
                Some(&tx.id),
            ));
        };
        if validation.id != validation_id
            || validation.tx_id != tx.id
            || validation.base_snapshot_hash != tx.base_snapshot_hash
        {
            return Err(Diagnostic::new(
                "stale_validation",
                "/tx/last_validation",
                "validation record does not match transaction or validation ID",
                Some(&tx.id),
            ));
        }
        let expected_id = compute_validation_id(
            &validation.tx_id,
            &validation.base_snapshot_hash,
            &validation.candidate_snapshot_hash,
            &validation.policy_hash,
            validation.passed,
            validation.approval.as_ref().map(|a| a.id.as_str()),
        );
        if validation.id != expected_id || validation.policy_hash != hash_policy(&validation.policy)
        {
            return Err(Diagnostic::new(
                "stale_validation",
                "/tx/last_validation",
                "validation record hash or policy binding is inconsistent",
                Some(&tx.id),
            ));
        }

        let candidate = apply_edits(self.current(), &tx.operations)?;
        if candidate.hash() != validation.candidate_snapshot_hash {
            return Err(Diagnostic::new(
                "stale_validation",
                "/tx/last_validation",
                "validation candidate hash no longer matches transaction operations",
                Some(&tx.id),
            ));
        }

        let repo_policy_hash = hash_policy(&self.policy);
        if validation.policy_hash != repo_policy_hash {
            let mut approval_blockers = Vec::new();
            if validation.diff.policy_weakened {
                check_approval(
                    tx,
                    &candidate,
                    &validation.diff.requires_approval,
                    true,
                    validation.approval.as_ref(),
                    &mut approval_blockers,
                );
            }
            if !validation.diff.policy_weakened {
                return Err(Diagnostic::new(
                    "policy_mismatch",
                    "/validation/policy",
                    "validation policy differs from repository policy without valid owner approval",
                    Some(&tx.id),
                ));
            }
            if let Some(blocker) = approval_blockers.into_iter().next() {
                return Err(blocker);
            }
        }

        if !validation.passed || !validation.blockers.is_empty() {
            return Err(validation.blockers.first().cloned().unwrap_or_else(|| {
                Diagnostic::new(
                    "verification_failed",
                    "/validation",
                    "validation failed",
                    Some(&tx.id),
                )
            }));
        }

        let candidate_hash = candidate.hash().to_owned();
        let fresh_evidence: Vec<Evidence> = validation
            .reports
            .iter()
            .flat_map(|r| r.obligations.iter().cloned())
            .collect();
        let returned = Snapshot::accept(candidate.program().clone())?;
        self.snapshots.insert(candidate_hash.clone(), candidate);
        self.history.push(candidate_hash.clone());
        self.evidence.insert(candidate_hash.clone(), fresh_evidence);
        self.current_hash = candidate_hash;
        tx.status = TxStatus::Committed;
        Ok(returned)
    }

    pub fn abort(&self, tx: &mut Transaction) {
        tx.status = TxStatus::Aborted;
        tx.last_validation = None;
    }
}

fn analyze_governance(
    repo_policy: &Policy,
    candidate_policy: &Policy,
    ops: &[EditOp],
) -> (Vec<String>, Vec<String>, bool) {
    let protected: BTreeSet<&str> = repo_policy
        .protected_entities
        .iter()
        .map(String::as_str)
        .collect();
    let mut requires_approval = BTreeSet::new();
    let mut protected_changes = BTreeSet::new();

    for op in ops {
        match op {
            EditOp::ReplaceContracts { entity, .. }
            | EditOp::ReplaceContractsVrn { entity, .. }
            | EditOp::UpdateSignature { entity, .. }
            | EditOp::UpdateBounds { entity, .. }
            | EditOp::RemoveEntity { entity, .. } => {
                requires_approval.insert(entity.clone());
                if protected.contains(entity.as_str()) {
                    protected_changes.insert(entity.clone());
                }
            }
            EditOp::Rename { entity, .. } => {
                if protected.contains(entity.as_str()) {
                    requires_approval.insert(entity.clone());
                    protected_changes.insert(entity.clone());
                }
            }
            EditOp::ReplaceBody { entity, .. } | EditOp::ReplaceBodyVrn { entity, .. } => {
                if protected.contains(entity.as_str()) {
                    protected_changes.insert(entity.clone());
                }
            }
            EditOp::AddImport { module, .. } => {
                if protected.contains(module.as_str()) {
                    protected_changes.insert(module.clone());
                }
            }
            EditOp::CreateModule { id, .. }
            | EditOp::CreateType { id, .. }
            | EditOp::CreateFunction { id, .. } => {
                if protected.contains(id.as_str()) {
                    protected_changes.insert(id.clone());
                }
            }
        }
    }

    let policy_weakened = repo_policy.mode == PolicyMode::Strict
        && (candidate_policy.mode == PolicyMode::Exploratory
            || (!repo_policy.allow_unknown && candidate_policy.allow_unknown)
            || (repo_policy.require_non_vacuous && !candidate_policy.require_non_vacuous)
            || repo_policy
                .protected_entities
                .iter()
                .any(|e| !candidate_policy.protected_entities.contains(e)));

    (
        requires_approval.into_iter().collect(),
        protected_changes.into_iter().collect(),
        policy_weakened,
    )
}

fn check_approval(
    tx: &Transaction,
    candidate: &Snapshot,
    requires_approval: &[String],
    policy_weakened: bool,
    approval: Option<&Approval>,
    blockers: &mut Vec<Diagnostic>,
) {
    let Some(app) = approval else {
        let code = if policy_weakened && requires_approval.is_empty() {
            "policy_weakened"
        } else {
            "approval_required"
        };
        let msg = if policy_weakened && requires_approval.is_empty() {
            "weakening repository policy requires separate owner approval"
        } else {
            "protected or contract/signature/bounds/removal edit requires separate owner approval"
        };
        blockers.push(Diagnostic::new(code, "/approval", msg, Some(&tx.id)));
        return;
    };

    if app.approver.trim().is_empty() || app.approver == tx.author {
        blockers.push(Diagnostic::new(
            "self_approval_forbidden",
            "/approval/approver",
            "approver must be non-empty and distinct from transaction author",
            Some(&tx.id),
        ));
        return;
    }

    if app.base_snapshot_hash != tx.base_snapshot_hash
        || app.candidate_snapshot_hash != candidate.hash()
    {
        blockers.push(Diagnostic::new(
            "stale_approval",
            "/approval",
            "approval snapshot hashes do not match transaction base and candidate",
            Some(&tx.id),
        ));
        return;
    }

    if let Some(missing) = requires_approval
        .iter()
        .find(|id| !app.approved_entities.contains(id))
    {
        blockers.push(Diagnostic::new(
            "approval_required",
            "/approval/approved_entities",
            format!("approval does not cover required entity {missing}"),
            Some(missing),
        ));
    }
}

fn hash_policy(policy: &Policy) -> String {
    let bytes = serde_json::to_vec(policy).expect("serializable policy");
    let mut hash = Sha256::new();
    hash.update(b"verent:policy:1\0");
    hash.update(&bytes);
    format!("{:x}", hash.finalize())
}

fn compute_validation_id(
    tx_id: &str,
    base_snapshot_hash: &str,
    candidate_snapshot_hash: &str,
    policy_hash: &str,
    passed: bool,
    approval_id: Option<&str>,
) -> String {
    #[derive(Serialize)]
    struct ValidationKey<'a> {
        tx_id: &'a str,
        base_snapshot_hash: &'a str,
        candidate_snapshot_hash: &'a str,
        policy_hash: &'a str,
        passed: bool,
        approval_id: Option<&'a str>,
    }
    let key = ValidationKey {
        tx_id,
        base_snapshot_hash,
        candidate_snapshot_hash,
        policy_hash,
        passed,
        approval_id,
    };
    let bytes = serde_json::to_vec(&key).expect("serializable validation key");
    let mut hash = Sha256::new();
    hash.update(b"verent:validation:1\0");
    hash.update(&bytes);
    format!("{:x}", hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{import_source, Expr, Primitive, Stmt};

    fn adc_snapshot() -> Snapshot {
        import_source(
            include_str!("../examples/adc_verified.vrn"),
            Some(include_bytes!("../examples/adc_verified.manifest.json")),
        )
        .unwrap()
    }

    #[test]
    fn strict_transaction_lifecycle_rejects_bad_commits_and_accepts_repaired() {
        let base = adc_snapshot();
        let base_hash = base.hash().to_owned();
        let rev = base.revision("fn_adc_to_mv").unwrap().to_owned();
        let mut repo = Repository::new(base, Policy::default());
        repo.register_test(RegressionTest {
            id: "endpoint_4095".into(),
            function: "fn_adc_to_mv".into(),
            args: vec![Value::Int {
                ty: Primitive::U16,
                value: 4095,
            }],
            expected: Value::Int {
                ty: Primitive::U32,
                value: 3300,
            },
        });

        let mut tx_bad = repo.begin("agent_a");
        tx_bad
            .apply(EditOp::ReplaceBody {
                entity: "fn_adc_to_mv".into(),
                expected_entity_revision: rev.clone(),
                body: vec![Stmt::Return(Expr::Int {
                    ty: Primitive::U32,
                    value: "0".into(),
                })],
            })
            .unwrap();
        let val_bad = repo
            .validate(&mut tx_bad, &VerifyOptions::default(), None)
            .unwrap();
        assert!(!val_bad.passed);
        assert!(val_bad
            .blockers
            .iter()
            .any(|b| b.code == "verification_failed"));
        let err = repo
            .commit(&mut tx_bad, &val_bad.id, &base_hash)
            .unwrap_err();
        assert_eq!(err.code, "verification_failed");
        repo.abort(&mut tx_bad);
        assert_eq!(tx_bad.status(), TxStatus::Aborted);
        assert_eq!(repo.current_hash(), base_hash);
        assert_eq!(repo.history().len(), 1);

        // New body returning `(widen<u32>(sample) * 3300u32) / 4095u32` via an explicit let
        let mut tx_good = repo.begin("agent_a");
        tx_good
            .apply(EditOp::ReplaceBody {
                entity: "fn_adc_to_mv".into(),
                expected_entity_revision: rev,
                body: vec![
                    Stmt::Let {
                        binding: crate::Binding {
                            id: "scaled".into(),
                            name: "scaled".into(),
                            ty: crate::TypeRef::Primitive(Primitive::U32),
                        },
                        value: Expr::Binary {
                            op: crate::Op::Mul,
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
                        op: crate::Op::Div,
                        left: Box::new(Expr::Read("scaled".into())),
                        right: Box::new(Expr::Int {
                            ty: Primitive::U32,
                            value: "4095".into(),
                        }),
                    }),
                ],
            })
            .unwrap();
        let val_good = repo
            .validate(&mut tx_good, &VerifyOptions::default(), None)
            .unwrap();
        assert!(val_good.passed);
        let committed = repo.commit(&mut tx_good, &val_good.id, &base_hash).unwrap();
        assert_eq!(tx_good.status(), TxStatus::Committed);
        assert_eq!(repo.history().len(), 2);
        assert_eq!(repo.current_hash(), committed.hash());
        assert!(!repo.evidence_for(committed.hash()).is_empty());
    }

    #[test]
    fn governance_blocks_self_approval_and_allows_separate_owner_approval() {
        let base = adc_snapshot();
        let base_hash = base.hash().to_owned();
        let rev = base.revision("fn_adc_to_mv").unwrap().to_owned();
        let mut repo = Repository::new(
            base,
            Policy {
                protected_entities: vec!["fn_adc_to_mv".into()],
                ..Policy::default()
            },
        );
        let mut tx = repo.begin("author_1");
        tx.apply(EditOp::Rename {
            entity: "fn_adc_to_mv".into(),
            expected_entity_revision: rev,
            new_name: "sample_to_mv".into(),
        })
        .unwrap();
        let diff = repo.preview(&tx).unwrap();
        assert_eq!(diff.requires_approval, vec!["fn_adc_to_mv".to_owned()]);

        // Missing approval
        let v1 = repo
            .validate(&mut tx, &VerifyOptions::default(), None)
            .unwrap();
        assert!(!v1.passed);
        assert_eq!(v1.blockers[0].code, "approval_required");

        // Self-approval forbidden
        let self_app = Approval {
            id: "app_1".into(),
            approver: "author_1".into(),
            base_snapshot_hash: base_hash.clone(),
            candidate_snapshot_hash: diff.impact.candidate_snapshot_hash.clone(),
            approved_entities: vec!["fn_adc_to_mv".into()],
            rationale: "self".into(),
        };
        let v2 = repo
            .validate(&mut tx, &VerifyOptions::default(), Some(self_app))
            .unwrap();
        assert!(!v2.passed);
        assert_eq!(v2.blockers[0].code, "self_approval_forbidden");

        // Valid separate owner approval
        let owner_app = Approval {
            id: "app_2".into(),
            approver: "owner_2".into(),
            base_snapshot_hash: base_hash.clone(),
            candidate_snapshot_hash: diff.impact.candidate_snapshot_hash,
            approved_entities: vec!["fn_adc_to_mv".into()],
            rationale: "approved rename".into(),
        };
        let v3 = repo
            .validate(&mut tx, &VerifyOptions::default(), Some(owner_app))
            .unwrap();
        assert!(v3.passed);
        let committed = repo.commit(&mut tx, &v3.id, &base_hash).unwrap();
        assert_eq!(
            committed.resolve("metrology", "sample_to_mv"),
            Some("fn_adc_to_mv")
        );

        // Shrinking protected_entities weakens strict policy
        let repo_policy = Policy {
            protected_entities: vec!["fn_adc_to_mv".into()],
            ..Policy::default()
        };
        let shrunk_policy = Policy::default();
        let (_, _, weakened) = analyze_governance(&repo_policy, &shrunk_policy, &[]);
        assert!(weakened);
    }
}
