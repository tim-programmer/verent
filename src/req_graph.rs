//! Requirement/decision graph, governed requirement changes, and semantic compatibility (M10).

use crate::edit::{apply_edits, EditOp};
use crate::model::{Diagnostic, EdgeKind, Function, TypeDef};
use crate::query::{entity_kind, SymbolKind};
use crate::snapshot::Snapshot;
use crate::tx::{Approval, Repository};
use crate::verify::VerifyOptions;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementStatus {
    Active,
    Deprecated,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub id: String,
    pub title: String,
    pub statement: String,
    pub owner: String,
    #[serde(default)]
    pub targets: Vec<String>,
    pub status: RequirementStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub id: String,
    pub title: String,
    pub rationale: String,
    #[serde(default)]
    pub requirements: Vec<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub approver: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequirementGraph {
    pub schema: u32,
    #[serde(default)]
    pub requirements: Vec<Requirement>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
}

impl RequirementGraph {
    pub fn hash(&self) -> String {
        let mut canonical = self.clone();
        for req in &mut canonical.requirements {
            req.targets.sort();
            req.targets.dedup();
        }
        canonical.requirements.sort_by(|a, b| a.id.cmp(&b.id));
        for dec in &mut canonical.decisions {
            dec.requirements.sort();
            dec.requirements.dedup();
            dec.supersedes.sort();
            dec.supersedes.dedup();
        }
        canonical.decisions.sort_by(|a, b| a.id.cmp(&b.id));

        let bytes = serde_json::to_vec(&canonical).expect("serializable requirement graph");
        let mut hasher = Sha256::new();
        hasher.update(b"verent:req_graph:1\0");
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementImpact {
    pub requirement_id: String,
    pub direct_targets: Vec<String>,
    pub transitive_dependents: Vec<String>,
    pub governing_decisions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernedReqChangeReport {
    pub requirement_id: String,
    pub decision_id: String,
    pub impact: RequirementImpact,
    pub base_hash: String,
    pub candidate_hash: String,
    pub graph_hash: String,
    pub validation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatStatus {
    Compatible,
    Breaking,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityCompat {
    pub entity_id: String,
    pub name: String,
    pub kind: String,
    pub status: CompatStatus,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatReport {
    pub base_hash: String,
    pub candidate_hash: String,
    pub overall: CompatStatus,
    pub entities: Vec<EntityCompat>,
}

pub fn validate_req_graph(graph: &RequirementGraph, snapshot: &Snapshot) -> Result<(), Diagnostic> {
    if graph.schema != 1 {
        return Err(Diagnostic::new(
            "schema",
            "/schema",
            format!("unsupported requirement graph schema {}", graph.schema),
            None,
        ));
    }

    let mut req_ids = BTreeSet::new();
    for (i, req) in graph.requirements.iter().enumerate() {
        let path = format!("/requirements/{i}");
        if req.id.trim().is_empty() {
            return Err(Diagnostic::new(
                "invalid_id",
                &format!("{path}/id"),
                "requirement ID must not be empty",
                None,
            ));
        }
        if !req_ids.insert(req.id.as_str()) {
            return Err(Diagnostic::new(
                "duplicate_id",
                &format!("{path}/id"),
                format!("duplicate requirement ID {}", req.id),
                Some(&req.id),
            ));
        }
        if req.owner.trim().is_empty() {
            return Err(Diagnostic::new(
                "invalid_requirement",
                &format!("{path}/owner"),
                format!("requirement {} must declare a non-empty owner", req.id),
                Some(&req.id),
            ));
        }
        for (t_idx, target) in req.targets.iter().enumerate() {
            let valid = matches!(
                entity_kind(snapshot, target),
                Some(SymbolKind::Function | SymbolKind::Type)
            );
            if !valid {
                return Err(Diagnostic::new(
                    "unknown_reference",
                    &format!("{path}/targets/{t_idx}"),
                    format!(
                        "requirement {} target {target:?} must identify a function or type in snapshot",
                        req.id
                    ),
                    Some(&req.id),
                ));
            }
        }
    }

    let mut dec_ids = BTreeSet::new();
    for (i, dec) in graph.decisions.iter().enumerate() {
        let path = format!("/decisions/{i}");
        if dec.id.trim().is_empty() {
            return Err(Diagnostic::new(
                "invalid_id",
                &format!("{path}/id"),
                "decision ID must not be empty",
                None,
            ));
        }
        if !dec_ids.insert(dec.id.as_str()) {
            return Err(Diagnostic::new(
                "duplicate_id",
                &format!("{path}/id"),
                format!("duplicate decision ID {}", dec.id),
                Some(&dec.id),
            ));
        }
        for (r_idx, req_id) in dec.requirements.iter().enumerate() {
            if !req_ids.contains(req_id.as_str()) {
                return Err(Diagnostic::new(
                    "unknown_reference",
                    &format!("{path}/requirements/{r_idx}"),
                    format!(
                        "decision {} references unknown requirement {req_id:?}",
                        dec.id
                    ),
                    Some(&dec.id),
                ));
            }
        }
    }

    // Validate supersedes references and check acyclicity via Kahn's algorithm.
    let mut in_degree: BTreeMap<&str, usize> =
        graph.decisions.iter().map(|d| (d.id.as_str(), 0)).collect();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (i, dec) in graph.decisions.iter().enumerate() {
        let path = format!("/decisions/{i}/supersedes");
        let mut seen = BTreeSet::new();
        for (s_idx, sup) in dec.supersedes.iter().enumerate() {
            if !dec_ids.contains(sup.as_str()) {
                return Err(Diagnostic::new(
                    "unknown_reference",
                    &format!("{path}/{s_idx}"),
                    format!("decision {} supersedes unknown decision {sup:?}", dec.id),
                    Some(&dec.id),
                ));
            }
            if sup == &dec.id {
                return Err(Diagnostic::new(
                    "cycle",
                    &format!("{path}/{s_idx}"),
                    format!("decision {} cannot supersede itself", dec.id),
                    Some(&dec.id),
                ));
            }
            if seen.insert(sup.as_str()) {
                *in_degree.get_mut(dec.id.as_str()).expect("decision") += 1;
                dependents
                    .entry(dec_ids.get(sup.as_str()).expect("decision"))
                    .or_default()
                    .push(dec.id.as_str());
            }
        }
    }

    let mut ready: VecDeque<&str> = in_degree
        .iter()
        .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
        .collect();
    let mut visited = 0usize;
    while let Some(id) = ready.pop_front() {
        visited += 1;
        if let Some(children) = dependents.get(id) {
            for child in children {
                let deg = in_degree.get_mut(child).expect("decision");
                *deg -= 1;
                if *deg == 0 {
                    ready.push_back(child);
                }
            }
        }
    }
    if visited != graph.decisions.len() {
        return Err(Diagnostic::new(
            "cycle",
            "/decisions",
            "decision supersedes graph must be acyclic",
            None,
        ));
    }

    Ok(())
}

pub fn impact_of_requirement(
    graph: &RequirementGraph,
    snapshot: &Snapshot,
    req_id: &str,
) -> Result<RequirementImpact, Diagnostic> {
    validate_req_graph(graph, snapshot)?;
    let req = graph
        .requirements
        .iter()
        .find(|r| r.id == req_id)
        .ok_or_else(|| {
            Diagnostic::new(
                "unknown_reference",
                "/requirement",
                format!("unknown requirement ID {req_id:?}"),
                Some(req_id),
            )
        })?;

    let direct_set: BTreeSet<String> = req.targets.iter().cloned().collect();
    let mut visited: BTreeSet<String> = direct_set.clone();
    let mut queue: VecDeque<String> = direct_set.iter().cloned().collect();
    let mut transitive = BTreeSet::new();

    while let Some(id) = queue.pop_front() {
        for edge in snapshot.dependents(&id) {
            if !matches!(edge.kind, EdgeKind::Call | EdgeKind::TypeUse) {
                continue;
            }
            if !matches!(
                entity_kind(snapshot, &edge.source),
                Some(SymbolKind::Function | SymbolKind::Type)
            ) {
                continue;
            }
            if visited.insert(edge.source.clone()) {
                transitive.insert(edge.source.clone());
                queue.push_back(edge.source);
            }
        }
    }

    let governing_decisions: Vec<String> = graph
        .decisions
        .iter()
        .filter(|d| d.requirements.iter().any(|r| r == req_id))
        .map(|d| d.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    Ok(RequirementImpact {
        requirement_id: req_id.to_owned(),
        direct_targets: direct_set.into_iter().collect(),
        transitive_dependents: transitive.into_iter().collect(),
        governing_decisions,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn governed_requirement_change(
    repo: &mut Repository,
    graph: &mut RequirementGraph,
    req_id: &str,
    new_statement: &str,
    decision: Decision,
    ops: Vec<EditOp>,
    approval: Option<Approval>,
    author: &str,
) -> Result<GovernedReqChangeReport, Diagnostic> {
    validate_req_graph(graph, repo.current())?;
    let req_idx = graph
        .requirements
        .iter()
        .position(|r| r.id == req_id)
        .ok_or_else(|| {
            Diagnostic::new(
                "unknown_reference",
                "/requirement",
                format!("unknown requirement ID {req_id:?}"),
                Some(req_id),
            )
        })?;

    if new_statement.trim().is_empty() {
        return Err(Diagnostic::new(
            "invalid_requirement",
            "/requirement/statement",
            "updated requirement statement must not be empty",
            Some(req_id),
        ));
    }
    if !decision.requirements.iter().any(|r| r == req_id) {
        return Err(Diagnostic::new(
            "invalid_decision",
            "/decision/requirements",
            format!(
                "decision {} must reference requirement {req_id:?}",
                decision.id
            ),
            Some(&decision.id),
        ));
    }
    let approver = decision
        .approver
        .as_deref()
        .filter(|a| !a.trim().is_empty())
        .ok_or_else(|| {
            Diagnostic::new(
                "approval_required",
                "/decision/approver",
                "governed requirement change requires a decision approver",
                Some(&decision.id),
            )
        })?;
    if approver == author {
        return Err(Diagnostic::new(
            "self_approval_forbidden",
            "/decision/approver",
            format!("author {author:?} cannot approve own requirement decision"),
            Some(&decision.id),
        ));
    }
    if let Some(ref app) = approval {
        if app.approver != approver {
            return Err(Diagnostic::new(
                "approval_mismatch",
                "/approval/approver",
                format!(
                    "approval approver {:?} does not match decision approver {:?}",
                    app.approver, approver
                ),
                Some(&decision.id),
            ));
        }
    }

    let mut candidate_graph = graph.clone();
    candidate_graph.requirements[req_idx].statement = new_statement.to_owned();
    let decision_id = decision.id.clone();
    candidate_graph.decisions.push(decision);

    let base_hash = repo.current_hash().to_owned();
    let mut tx = repo.begin(author);
    if let Err(err) = tx.apply_batch(ops) {
        repo.abort(&mut tx);
        return Err(err);
    }
    let candidate_preview = match apply_edits(repo.current(), tx.operations()) {
        Ok(snap) => snap,
        Err(err) => {
            repo.abort(&mut tx);
            return Err(err);
        }
    };
    if let Err(err) = validate_req_graph(&candidate_graph, &candidate_preview) {
        repo.abort(&mut tx);
        return Err(err);
    }

    let validation = match repo.validate(&mut tx, &VerifyOptions::default(), approval) {
        Ok(val) => val,
        Err(err) => {
            repo.abort(&mut tx);
            return Err(err);
        }
    };
    if !validation.passed || !validation.blockers.is_empty() {
        let blocker = validation.blockers.into_iter().next().unwrap_or_else(|| {
            Diagnostic::new(
                "verification_failed",
                "/tx/validate",
                "governed requirement change failed validation",
                Some(req_id),
            )
        });
        repo.abort(&mut tx);
        return Err(blocker);
    }

    let candidate = match repo.commit(&mut tx, &validation.id, &base_hash) {
        Ok(snap) => snap,
        Err(err) => {
            repo.abort(&mut tx);
            return Err(err);
        }
    };

    let impact = impact_of_requirement(&candidate_graph, &candidate, req_id)?;
    let graph_hash = candidate_graph.hash();
    let candidate_hash = candidate.hash().to_owned();
    *graph = candidate_graph;

    Ok(GovernedReqChangeReport {
        requirement_id: req_id.to_owned(),
        decision_id,
        impact,
        base_hash,
        candidate_hash,
        graph_hash,
        validation_id: validation.id,
    })
}

pub fn check_compatibility(base: &Snapshot, candidate: &Snapshot) -> CompatReport {
    let base_types: BTreeMap<&str, &TypeDef> = base
        .program()
        .types
        .iter()
        .map(|t| (t.id.as_str(), t))
        .collect();
    let cand_types: BTreeMap<&str, &TypeDef> = candidate
        .program()
        .types
        .iter()
        .map(|t| (t.id.as_str(), t))
        .collect();
    let base_funcs: BTreeMap<&str, &Function> = base
        .program()
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f))
        .collect();
    let cand_funcs: BTreeMap<&str, &Function> = candidate
        .program()
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f))
        .collect();

    let mut entities = Vec::new();

    let all_type_ids: BTreeSet<&str> = base_types
        .keys()
        .chain(cand_types.keys())
        .copied()
        .collect();
    for id in all_type_ids {
        match (base_types.get(id), cand_types.get(id)) {
            (Some(b), None) => entities.push(EntityCompat {
                entity_id: id.to_owned(),
                name: b.name.clone(),
                kind: "type".into(),
                status: CompatStatus::Breaking,
                reasons: vec!["removed_entity".into()],
            }),
            (None, Some(c)) => entities.push(EntityCompat {
                entity_id: id.to_owned(),
                name: c.name.clone(),
                kind: "type".into(),
                status: CompatStatus::Compatible,
                reasons: vec!["added_entity".into()],
            }),
            (Some(b), Some(c)) => {
                entities.push(compare_type_compat(b, c));
            }
            (None, None) => unreachable!(),
        }
    }

    let all_func_ids: BTreeSet<&str> = base_funcs
        .keys()
        .chain(cand_funcs.keys())
        .copied()
        .collect();
    for id in all_func_ids {
        match (base_funcs.get(id), cand_funcs.get(id)) {
            (Some(b), None) => entities.push(EntityCompat {
                entity_id: id.to_owned(),
                name: b.name.clone(),
                kind: "function".into(),
                status: CompatStatus::Breaking,
                reasons: vec!["removed_entity".into()],
            }),
            (None, Some(c)) => entities.push(EntityCompat {
                entity_id: id.to_owned(),
                name: c.name.clone(),
                kind: "function".into(),
                status: CompatStatus::Compatible,
                reasons: vec!["added_entity".into()],
            }),
            (Some(b), Some(c)) => {
                entities.push(compare_function_compat(b, c));
            }
            (None, None) => unreachable!(),
        }
    }

    entities.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    let overall = if entities.iter().any(|e| e.status == CompatStatus::Breaking) {
        CompatStatus::Breaking
    } else if entities.iter().any(|e| e.status == CompatStatus::Unknown) {
        CompatStatus::Unknown
    } else {
        CompatStatus::Compatible
    };

    CompatReport {
        base_hash: base.hash().to_owned(),
        candidate_hash: candidate.hash().to_owned(),
        overall,
        entities,
    }
}

fn combine_status(a: CompatStatus, b: CompatStatus) -> CompatStatus {
    match (a, b) {
        (CompatStatus::Breaking, _) | (_, CompatStatus::Breaking) => CompatStatus::Breaking,
        (CompatStatus::Unknown, _) | (_, CompatStatus::Unknown) => CompatStatus::Unknown,
        (CompatStatus::Compatible, CompatStatus::Compatible) => CompatStatus::Compatible,
    }
}

fn compare_type_compat(b: &TypeDef, c: &TypeDef) -> EntityCompat {
    let mut status = CompatStatus::Compatible;
    let mut reasons = Vec::new();
    if b.name != c.name {
        status = combine_status(status, CompatStatus::Breaking);
        reasons.push("renamed_public_symbol".into());
        reasons.push("id_preserved".into());
    }
    if b.repr != c.repr || b.l1 != c.l1 {
        status = combine_status(status, CompatStatus::Breaking);
        reasons.push("type_representation_changed".into());
    } else {
        let (pmin, pmax) = b.repr.integer_bounds().unwrap_or((i128::MIN, i128::MAX));
        let (bmin, bmax) = match &b.bounds {
            Some(bounds) => (
                bounds.min.parse::<i128>().unwrap_or(pmin),
                bounds.max.parse::<i128>().unwrap_or(pmax),
            ),
            None => (pmin, pmax),
        };
        let (cmin, cmax) = match &c.bounds {
            Some(bounds) => (
                bounds.min.parse::<i128>().unwrap_or(pmin),
                bounds.max.parse::<i128>().unwrap_or(pmax),
            ),
            None => (pmin, pmax),
        };
        if cmin > bmin || cmax < bmax {
            status = combine_status(status, CompatStatus::Breaking);
            reasons.push("bounds_narrowed".into());
        } else if cmin < bmin || cmax > bmax {
            reasons.push("bounds_widened".into());
        }
    }
    if reasons.is_empty() {
        reasons.push("unchanged".into());
    }
    EntityCompat {
        entity_id: b.id.clone(),
        name: c.name.clone(),
        kind: "type".into(),
        status,
        reasons,
    }
}

fn compare_function_compat(b: &Function, c: &Function) -> EntityCompat {
    let mut status = CompatStatus::Compatible;
    let mut reasons = Vec::new();
    if b.name != c.name {
        status = combine_status(status, CompatStatus::Breaking);
        reasons.push("renamed_public_symbol".into());
        reasons.push("id_preserved".into());
    }
    let sig_changed = b.params.len() != c.params.len()
        || b.result != c.result
        || b.params
            .iter()
            .zip(&c.params)
            .any(|(bp, cp)| bp.ty != cp.ty);
    if sig_changed {
        status = combine_status(status, CompatStatus::Breaking);
        reasons.push("signature_changed".into());
    }

    let req_eq = b.requires == c.requires;
    let ens_eq = b.ensures == c.ensures;
    if !(req_eq && ens_eq) {
        let base_req_subset = b.requires.iter().all(|r| c.requires.contains(r));
        let cand_req_subset = c.requires.iter().all(|r| b.requires.contains(r));
        let base_ens_subset = b.ensures.iter().all(|e| c.ensures.contains(e));
        let cand_ens_subset = c.ensures.iter().all(|e| b.ensures.contains(e));
        let req_same_set = base_req_subset && cand_req_subset;
        let ens_same_set = base_ens_subset && cand_ens_subset;

        if req_same_set && ens_same_set {
            reasons.push("contract_reordered".into());
        } else if req_same_set && base_ens_subset && !ens_same_set {
            reasons.push("postcondition_strengthened".into());
        } else if ens_same_set && cand_req_subset && !req_same_set {
            reasons.push("precondition_weakened".into());
        } else if req_same_set && cand_ens_subset && !ens_same_set {
            status = combine_status(status, CompatStatus::Breaking);
            reasons.push("postcondition_weakened".into());
        } else if ens_same_set && base_req_subset && !req_same_set {
            status = combine_status(status, CompatStatus::Breaking);
            reasons.push("precondition_strengthened".into());
        } else {
            status = combine_status(status, CompatStatus::Unknown);
            reasons.push("contract_modified".into());
        }
    }

    if reasons.is_empty() {
        reasons.push("unchanged".into());
    }
    EntityCompat {
        entity_id: b.id.clone(),
        name: c.name.clone(),
        kind: "function".into(),
        status,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Bounds;
    use crate::tx::Policy;
    use crate::{import_source, Pred};

    #[test]
    fn req_graph_validation_impact_and_atomic_rollback() {
        let src = "module core;
fn helper(x: u16) -> u32
    requires x <= 100u16
    ensures result <= 100u32
{
    return widen<u32>(x);
}

fn caller(x: u16) -> u32
    requires x <= 50u16
    ensures result <= 100u32
{
    return helper(x);
}";
        let base = import_source(src, None).unwrap();
        let helper_id = base.resolve("core", "helper").unwrap().to_owned();
        let caller_id = base.resolve("core", "caller").unwrap().to_owned();
        let helper_rev = base.revision(&helper_id).unwrap().to_owned();

        let mut graph = RequirementGraph {
            schema: 1,
            requirements: vec![Requirement {
                id: "REQ-1".into(),
                title: "Bounded helper input".into(),
                statement: "helper accepts 0..=100".into(),
                owner: "alice".into(),
                targets: vec![helper_id.clone()],
                status: RequirementStatus::Active,
            }],
            decisions: vec![Decision {
                id: "DEC-1".into(),
                title: "Initial bound".into(),
                rationale: "Safety".into(),
                requirements: vec!["REQ-1".into()],
                supersedes: vec![],
                approver: Some("alice".into()),
            }],
        };
        validate_req_graph(&graph, &base).unwrap();

        let impact = impact_of_requirement(&graph, &base, "REQ-1").unwrap();
        assert_eq!(impact.direct_targets, vec![helper_id.clone()]);
        assert_eq!(impact.transitive_dependents, vec![caller_id.clone()]);
        assert_eq!(impact.governing_decisions, vec!["DEC-1".to_owned()]);

        // Cycle in supersedes rejected
        let mut cyclic = graph.clone();
        cyclic.decisions.push(Decision {
            id: "DEC-2".into(),
            title: "Cycle".into(),
            rationale: "Bad".into(),
            requirements: vec!["REQ-1".into()],
            supersedes: vec!["DEC-1".into()],
            approver: Some("alice".into()),
        });
        cyclic.decisions[0].supersedes.push("DEC-2".into());
        assert_eq!(
            validate_req_graph(&cyclic, &base).unwrap_err().code,
            "cycle"
        );

        // Self-approval fails atomically without mutating repo or graph
        let mut repo = Repository::new(base, Policy::default());
        let pre_hash = repo.current_hash().to_owned();
        let pre_graph_hash = graph.hash();
        let ops = vec![EditOp::ReplaceContractsVrn {
            entity: helper_id.clone(),
            expected_entity_revision: helper_rev.clone(),
            requires_vrn: vec!["x <= 200u16".into()],
            ensures_vrn: vec!["result <= 200u32".into()],
        }];
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-1",
            "helper accepts 0..=200",
            Decision {
                id: "DEC-2".into(),
                title: "Widen".into(),
                rationale: "Allow 200".into(),
                requirements: vec!["REQ-1".into()],
                supersedes: vec!["DEC-1".into()],
                approver: Some("bob".into()),
            },
            ops.clone(),
            None,
            "bob",
        )
        .unwrap_err();
        assert_eq!(err.code, "self_approval_forbidden");
        assert_eq!(repo.current_hash(), pre_hash);
        assert_eq!(graph.hash(), pre_graph_hash);

        // Approval approver mismatch fails before touching repo or graph
        let candidate_preview = apply_edits(repo.current(), &ops).unwrap();
        let mismatched_approval = Approval {
            id: "APP-MISMATCH".into(),
            approver: "charlie".into(),
            base_snapshot_hash: pre_hash.clone(),
            candidate_snapshot_hash: candidate_preview.hash().to_owned(),
            approved_entities: vec![helper_id.clone()],
            rationale: "Wrong approver".into(),
        };
        let err = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-1",
            "helper accepts 0..=200",
            Decision {
                id: "DEC-2".into(),
                title: "Widen".into(),
                rationale: "Allow 200".into(),
                requirements: vec!["REQ-1".into()],
                supersedes: vec!["DEC-1".into()],
                approver: Some("alice".into()),
            },
            ops.clone(),
            Some(mismatched_approval),
            "bob",
        )
        .unwrap_err();
        assert_eq!(err.code, "approval_mismatch");
        assert_eq!(repo.current_hash(), pre_hash);
        assert_eq!(graph.hash(), pre_graph_hash);

        // Separate owner approval succeeds and updates both repo and graph
        let approval = Approval {
            id: "APP-1".into(),
            approver: "alice".into(),
            base_snapshot_hash: pre_hash.clone(),
            candidate_snapshot_hash: candidate_preview.hash().to_owned(),
            approved_entities: vec![helper_id.clone()],
            rationale: "Owner sign-off".into(),
        };
        let report = governed_requirement_change(
            &mut repo,
            &mut graph,
            "REQ-1",
            "helper accepts 0..=200",
            Decision {
                id: "DEC-2".into(),
                title: "Widen".into(),
                rationale: "Allow 200".into(),
                requirements: vec!["REQ-1".into()],
                supersedes: vec!["DEC-1".into()],
                approver: Some("alice".into()),
            },
            ops,
            Some(approval),
            "bob",
        )
        .unwrap();
        assert_eq!(report.base_hash, pre_hash);
        assert_eq!(report.candidate_hash, repo.current_hash());
        assert_eq!(graph.requirements[0].statement, "helper accepts 0..=200");
        assert_eq!(report.impact.transitive_dependents, vec![caller_id]);
    }

    #[test]
    fn compatibility_covers_rename_bounds_signature_and_contracts() {
        let src = "module m;
type Bounded = u16 where 0 <= value <= 100;
fn f(x: Bounded) -> u32
    requires x >= 10u16
    ensures result <= 100u32
{
    return widen<u32>(x);
}";
        let base = import_source(src, None).unwrap();
        let t_id = base.resolve("m", "Bounded").unwrap().to_owned();
        let f_id = base.resolve("m", "f").unwrap().to_owned();
        let t_rev = base.revision(&t_id).unwrap().to_owned();
        let f_rev = base.revision(&f_id).unwrap().to_owned();

        // Rename -> Breaking (with id_preserved)
        let renamed = apply_edits(
            &base,
            &[EditOp::Rename {
                entity: f_id.clone(),
                expected_entity_revision: f_rev.clone(),
                new_name: "g".into(),
            }],
        )
        .unwrap();
        let compat = check_compatibility(&base, &renamed);
        assert_eq!(compat.overall, CompatStatus::Breaking);
        let fe = compat
            .entities
            .iter()
            .find(|e| e.entity_id == f_id)
            .unwrap();
        assert!(fe.reasons.contains(&"renamed_public_symbol".to_string()));
        assert!(fe.reasons.contains(&"id_preserved".to_string()));

        // Widened bounds -> Compatible
        let widened_bounds = apply_edits(
            &base,
            &[EditOp::UpdateBounds {
                entity: t_id.clone(),
                expected_entity_revision: t_rev.clone(),
                bounds: Some(Bounds {
                    min: "0".into(),
                    max: "200".into(),
                }),
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &widened_bounds).overall,
            CompatStatus::Compatible
        );

        // Narrowed bounds -> Breaking
        let narrowed_bounds = apply_edits(
            &base,
            &[EditOp::UpdateBounds {
                entity: t_id.clone(),
                expected_entity_revision: t_rev,
                bounds: Some(Bounds {
                    min: "0".into(),
                    max: "50".into(),
                }),
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &narrowed_bounds).overall,
            CompatStatus::Breaking
        );

        // Postcondition strengthened -> Compatible
        let strengthened_ens = apply_edits(
            &base,
            &[EditOp::ReplaceContractsVrn {
                entity: f_id.clone(),
                expected_entity_revision: f_rev.clone(),
                requires_vrn: vec!["x >= 10u16".into()],
                ensures_vrn: vec!["result <= 100u32".into(), "result >= 10u32".into()],
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &strengthened_ens).overall,
            CompatStatus::Compatible
        );

        // Precondition strengthened (added requires) -> Breaking
        let added_req = apply_edits(
            &base,
            &[EditOp::ReplaceContractsVrn {
                entity: f_id.clone(),
                expected_entity_revision: f_rev.clone(),
                requires_vrn: vec!["x >= 10u16".into(), "x <= 50u16".into()],
                ensures_vrn: vec!["result <= 100u32".into()],
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &added_req).overall,
            CompatStatus::Breaking
        );

        // Precondition weakened (removed requires) -> Compatible
        let weakened_req = apply_edits(
            &base,
            &[EditOp::ReplaceContracts {
                entity: f_id.clone(),
                expected_entity_revision: f_rev.clone(),
                requires: vec![],
                ensures: base.program().functions[0].ensures.clone(),
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &weakened_req).overall,
            CompatStatus::Compatible
        );

        // Replaced requires non-trivially -> Unknown
        let unknown_req = apply_edits(
            &base,
            &[EditOp::ReplaceContracts {
                entity: f_id.clone(),
                expected_entity_revision: f_rev.clone(),
                requires: vec![Pred::Bool(true)],
                ensures: base.program().functions[0].ensures.clone(),
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &unknown_req).overall,
            CompatStatus::Unknown
        );

        // Strict removal of ensures -> Breaking
        let removed_ens = apply_edits(
            &base,
            &[EditOp::ReplaceContractsVrn {
                entity: f_id.clone(),
                expected_entity_revision: f_rev.clone(),
                requires_vrn: vec!["x >= 10u16".into()],
                ensures_vrn: vec![],
            }],
        )
        .unwrap();
        assert_eq!(
            check_compatibility(&base, &removed_ens).overall,
            CompatStatus::Breaking
        );

        // Non-trivial replacement of ensures -> Unknown (contract_modified)
        let replaced_ens = apply_edits(
            &base,
            &[EditOp::ReplaceContractsVrn {
                entity: f_id.clone(),
                expected_entity_revision: f_rev,
                requires_vrn: vec!["x >= 10u16".into()],
                ensures_vrn: vec!["result == widen<u32>(x)".into()],
            }],
        )
        .unwrap();
        let compat_ens = check_compatibility(&base, &replaced_ens);
        assert_eq!(compat_ens.overall, CompatStatus::Unknown);
        let fe = compat_ens
            .entities
            .iter()
            .find(|e| e.entity_id == f_id)
            .unwrap();
        assert!(fe.reasons.contains(&"contract_modified".to_string()));

        // Reordered contract predicates -> Compatible (contract_reordered)
        let reordered_src = "module m;
type Bounded = u16 where 0 <= value <= 100;
fn f(x: Bounded) -> u32
    requires x >= 10u16 && x <= 100u16
    ensures result <= 100u32
    ensures result >= 10u32
{
    return widen<u32>(x);
}";
        let reordered_base = import_source(reordered_src, None).unwrap();
        let rf_id = reordered_base.resolve("m", "f").unwrap().to_owned();
        let rf_rev = reordered_base.revision(&rf_id).unwrap().to_owned();
        let reordered = apply_edits(
            &reordered_base,
            &[EditOp::ReplaceContractsVrn {
                entity: rf_id.clone(),
                expected_entity_revision: rf_rev,
                requires_vrn: vec!["x >= 10u16 && x <= 100u16".into()],
                ensures_vrn: vec!["result >= 10u32".into(), "result <= 100u32".into()],
            }],
        )
        .unwrap();
        let compat_reordered = check_compatibility(&reordered_base, &reordered);
        assert_eq!(compat_reordered.overall, CompatStatus::Compatible);
        let rfe = compat_reordered
            .entities
            .iter()
            .find(|e| e.entity_id == rf_id)
            .unwrap();
        assert!(rfe.reasons.contains(&"contract_reordered".to_string()));
    }
}
