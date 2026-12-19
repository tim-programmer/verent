//! Typed semantic edit operations, optimistic concurrency, and impact projection (M5).

use crate::model::*;
use crate::query::{entity_kind, SymbolKind};
use crate::snapshot::Snapshot;
use crate::text::{parse_function_body_vrn, parse_function_contracts_vrn};
use crate::verify::obligations_for_function;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditOp {
    CreateModule {
        id: String,
        name: String,
        #[serde(default)]
        imports: Vec<String>,
    },
    CreateType {
        id: String,
        module: String,
        name: String,
        repr: Primitive,
        #[serde(default)]
        bounds: Option<Bounds>,
        #[serde(default)]
        l1: Option<L1Type>,
    },
    CreateFunction {
        id: String,
        module: String,
        name: String,
        params: Vec<Binding>,
        result: TypeRef,
        body: Vec<Stmt>,
        #[serde(default)]
        requires: Vec<Pred>,
        #[serde(default)]
        ensures: Vec<Pred>,
    },
    Rename {
        entity: String,
        expected_entity_revision: String,
        new_name: String,
    },
    ReplaceBody {
        entity: String,
        expected_entity_revision: String,
        body: Vec<Stmt>,
    },
    ReplaceBodyVrn {
        entity: String,
        expected_entity_revision: String,
        body_vrn: String,
    },
    ReplaceContracts {
        entity: String,
        expected_entity_revision: String,
        requires: Vec<Pred>,
        ensures: Vec<Pred>,
    },
    ReplaceContractsVrn {
        entity: String,
        expected_entity_revision: String,
        #[serde(default)]
        requires_vrn: Vec<String>,
        #[serde(default)]
        ensures_vrn: Vec<String>,
    },
    UpdateSignature {
        entity: String,
        expected_entity_revision: String,
        params: Vec<Binding>,
        result: TypeRef,
    },
    UpdateBounds {
        entity: String,
        expected_entity_revision: String,
        bounds: Option<Bounds>,
    },
    AddImport {
        module: String,
        expected_entity_revision: String,
        target_module: String,
    },
    RemoveEntity {
        entity: String,
        expected_entity_revision: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Renamed,
    BodyChanged,
    ContractChanged,
    SignatureChanged,
    BoundsChanged,
    ImportsChanged,
    Modified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityChange {
    pub id: String,
    pub kind: SymbolKind,
    pub change_kind: ChangeKind,
    pub old_revision: Option<String>,
    pub new_revision: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactedEntity {
    pub id: String,
    pub kind: SymbolKind,
    pub relation: String,
    pub distance: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    pub base_snapshot_hash: String,
    pub candidate_snapshot_hash: String,
    pub changes: Vec<EntityChange>,
    pub impacted_entities: Vec<ImpactedEntity>,
    pub invalidated_obligations: Vec<String>,
}

pub fn apply_edits(snapshot: &Snapshot, operations: &[EditOp]) -> Result<Snapshot, Diagnostic> {
    let mut program = snapshot.program().clone();
    let mut edited_existing = BTreeSet::new();

    for (index, op) in operations.iter().enumerate() {
        let path = format!("/operations/{index}");
        match op {
            EditOp::CreateModule { id, name, imports } => {
                program.modules.push(Module {
                    schema: 1,
                    id: id.clone(),
                    name: name.clone(),
                    imports: imports.clone(),
                });
            }
            EditOp::CreateType {
                id,
                module,
                name,
                repr,
                bounds,
                l1,
            } => {
                program.types.push(TypeDef {
                    schema: if l1.is_some() {
                        4
                    } else if bounds.is_some() {
                        2
                    } else {
                        1
                    },
                    id: id.clone(),
                    module: module.clone(),
                    name: name.clone(),
                    repr: *repr,
                    bounds: bounds.clone(),
                    l1: l1.clone(),
                });
            }
            EditOp::CreateFunction {
                id,
                module,
                name,
                params,
                result,
                body,
                requires,
                ensures,
            } => {
                let mut function = Function {
                    schema: 1,
                    id: id.clone(),
                    module: module.clone(),
                    name: name.clone(),
                    params: params.clone(),
                    result: result.clone(),
                    body: body.clone(),
                    requires: requires.clone(),
                    ensures: ensures.clone(),
                };
                function.schema = function.expected_schema();
                program.functions.push(function);
            }
            EditOp::Rename {
                entity,
                expected_entity_revision,
                new_name,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                if let Some(m) = program.modules.iter_mut().find(|m| &m.id == entity) {
                    m.name = new_name.clone();
                } else if let Some(t) = program.types.iter_mut().find(|t| &t.id == entity) {
                    t.name = new_name.clone();
                } else if let Some(f) = program.functions.iter_mut().find(|f| &f.id == entity) {
                    f.name = new_name.clone();
                } else {
                    return Err(wrong_top_level_kind(
                        entity,
                        "module, type, or function",
                        &path,
                    ));
                }
            }
            EditOp::ReplaceBody {
                entity,
                expected_entity_revision,
                body,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let Some(f) = program.functions.iter_mut().find(|f| &f.id == entity) else {
                    return Err(wrong_top_level_kind(entity, "function", &path));
                };
                f.body = body.clone();
            }
            EditOp::ReplaceBodyVrn {
                entity,
                expected_entity_revision,
                body_vrn,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let body = parse_function_body_vrn(snapshot, entity, body_vrn)?;
                let Some(f) = program.functions.iter_mut().find(|f| &f.id == entity) else {
                    return Err(wrong_top_level_kind(entity, "function", &path));
                };
                f.body = body;
            }
            EditOp::ReplaceContracts {
                entity,
                expected_entity_revision,
                requires,
                ensures,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let Some(f) = program.functions.iter_mut().find(|f| &f.id == entity) else {
                    return Err(wrong_top_level_kind(entity, "function", &path));
                };
                f.requires = requires.clone();
                f.ensures = ensures.clone();
            }
            EditOp::ReplaceContractsVrn {
                entity,
                expected_entity_revision,
                requires_vrn,
                ensures_vrn,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let (requires, ensures) =
                    parse_function_contracts_vrn(snapshot, entity, requires_vrn, ensures_vrn)?;
                let Some(f) = program.functions.iter_mut().find(|f| &f.id == entity) else {
                    return Err(wrong_top_level_kind(entity, "function", &path));
                };
                f.requires = requires;
                f.ensures = ensures;
            }
            EditOp::UpdateSignature {
                entity,
                expected_entity_revision,
                params,
                result,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let Some(f) = program.functions.iter_mut().find(|f| &f.id == entity) else {
                    return Err(wrong_top_level_kind(entity, "function", &path));
                };
                f.params = params.clone();
                f.result = result.clone();
            }
            EditOp::UpdateBounds {
                entity,
                expected_entity_revision,
                bounds,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let Some(t) = program.types.iter_mut().find(|t| &t.id == entity) else {
                    return Err(wrong_top_level_kind(entity, "type", &path));
                };
                t.bounds = bounds.clone();
            }
            EditOp::AddImport {
                module,
                expected_entity_revision,
                target_module,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    module,
                    expected_entity_revision,
                    &path,
                )?;
                let Some(m) = program.modules.iter_mut().find(|m| &m.id == module) else {
                    return Err(wrong_top_level_kind(module, "module", &path));
                };
                m.imports.push(target_module.clone());
            }
            EditOp::RemoveEntity {
                entity,
                expected_entity_revision,
            } => {
                check_existing_revision(
                    snapshot,
                    &mut edited_existing,
                    entity,
                    expected_entity_revision,
                    &path,
                )?;
                let before = program.modules.len() + program.types.len() + program.functions.len();
                program.modules.retain(|m| &m.id != entity);
                program.types.retain(|t| &t.id != entity);
                program.functions.retain(|f| &f.id != entity);
                let after = program.modules.len() + program.types.len() + program.functions.len();
                if before == after {
                    return Err(wrong_top_level_kind(
                        entity,
                        "module, type, or function",
                        &path,
                    ));
                }
            }
        }
    }

    recompute_schemas(&mut program);
    Snapshot::accept(program)
}

pub fn analyze_impact(
    snapshot: &Snapshot,
    operations: &[EditOp],
) -> Result<ImpactReport, Diagnostic> {
    let candidate = apply_edits(snapshot, operations)?;
    let op_kinds = collect_op_change_kinds(operations);

    let mut all_ids = BTreeSet::new();
    for m in &snapshot.program().modules {
        all_ids.insert(m.id.as_str());
    }
    for t in &snapshot.program().types {
        all_ids.insert(t.id.as_str());
    }
    for f in &snapshot.program().functions {
        all_ids.insert(f.id.as_str());
    }
    for m in &candidate.program().modules {
        all_ids.insert(m.id.as_str());
    }
    for t in &candidate.program().types {
        all_ids.insert(t.id.as_str());
    }
    for f in &candidate.program().functions {
        all_ids.insert(f.id.as_str());
    }

    let mut changes = Vec::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let mut impacted_entities = Vec::new();

    for id in all_ids {
        let old_rev = snapshot.revision(id).map(str::to_owned);
        let new_rev = candidate.revision(id).map(str::to_owned);
        if old_rev == new_rev {
            continue;
        }
        let kind = entity_kind(&candidate, id)
            .or_else(|| entity_kind(snapshot, id))
            .expect("top-level entity kind");
        let change_kind = match (&old_rev, &new_rev) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Removed,
            _ => op_kinds.get(id).copied().unwrap_or(ChangeKind::Modified),
        };
        changes.push(EntityChange {
            id: id.to_owned(),
            kind,
            change_kind,
            old_revision: old_rev,
            new_revision: new_rev,
        });
        if visited.insert(id.to_owned()) {
            impacted_entities.push(ImpactedEntity {
                id: id.to_owned(),
                kind,
                relation: change_kind_str(change_kind).into(),
                distance: 0,
            });
            queue.push_back((id.to_owned(), 0usize));
        }
    }

    while let Some((curr_id, dist)) = queue.pop_front() {
        let mut reverse_edges = BTreeMap::new();
        for edge in snapshot
            .dependents(&curr_id)
            .into_iter()
            .chain(candidate.dependents(&curr_id))
        {
            if matches!(
                edge.kind,
                EdgeKind::Call | EdgeKind::TypeUse | EdgeKind::Import | EdgeKind::Membership
            ) {
                reverse_edges.entry(edge.source).or_insert(edge.kind);
            }
        }
        for (source_id, edge_kind) in reverse_edges {
            if visited.contains(&source_id) {
                continue;
            }
            let Some(kind) =
                entity_kind(&candidate, &source_id).or_else(|| entity_kind(snapshot, &source_id))
            else {
                continue;
            };
            visited.insert(source_id.clone());
            impacted_entities.push(ImpactedEntity {
                id: source_id.clone(),
                kind,
                relation: edge_kind_str(edge_kind).into(),
                distance: dist + 1,
            });
            queue.push_back((source_id, dist + 1));
        }
    }

    impacted_entities.sort_unstable_by(|a, b| a.distance.cmp(&b.distance).then(a.id.cmp(&b.id)));

    let mut affected_fn_ids = BTreeSet::new();
    for ch in &changes {
        if ch.kind == SymbolKind::Function {
            affected_fn_ids.insert(ch.id.as_str());
        }
    }
    for imp in &impacted_entities {
        if imp.kind == SymbolKind::Function {
            affected_fn_ids.insert(imp.id.as_str());
        }
    }

    let mut invalidated = BTreeSet::new();
    for fn_id in affected_fn_ids {
        if let Ok(idx) = snapshot
            .program()
            .functions
            .binary_search_by(|f| f.id.as_str().cmp(fn_id))
        {
            for spec in obligations_for_function(&snapshot.program().functions[idx]) {
                invalidated.insert(spec.id);
            }
        }
        if let Ok(idx) = candidate
            .program()
            .functions
            .binary_search_by(|f| f.id.as_str().cmp(fn_id))
        {
            for spec in obligations_for_function(&candidate.program().functions[idx]) {
                invalidated.insert(spec.id);
            }
        }
    }

    Ok(ImpactReport {
        base_snapshot_hash: snapshot.hash().to_owned(),
        candidate_snapshot_hash: candidate.hash().to_owned(),
        changes,
        impacted_entities,
        invalidated_obligations: invalidated.into_iter().collect(),
    })
}

fn check_existing_revision(
    snapshot: &Snapshot,
    edited_existing: &mut BTreeSet<String>,
    entity: &str,
    expected_revision: &str,
    path: &str,
) -> Result<(), Diagnostic> {
    let Some(actual) = snapshot.revision(entity) else {
        return Err(Diagnostic::new(
            "unknown_reference",
            path,
            format!("unknown entity ID {entity}"),
            Some(entity),
        ));
    };
    if !edited_existing.insert(entity.to_owned()) {
        return Err(Diagnostic::new(
            "duplicate_edit",
            path,
            format!("multiple edits target existing entity {entity}"),
            Some(entity),
        ));
    }
    if actual != expected_revision {
        return Err(Diagnostic::new(
            "stale_revision",
            path,
            format!(
                "stale entity revision for {entity}: expected {expected_revision}, actual {actual}"
            ),
            Some(entity),
        ));
    }
    Ok(())
}

fn wrong_top_level_kind(entity: &str, expected: &str, path: &str) -> Diagnostic {
    Diagnostic::new(
        "wrong_kind",
        path,
        format!("entity {entity} must be a {expected}"),
        Some(entity),
    )
}

fn recompute_schemas(program: &mut Program) {
    for ty in &mut program.types {
        ty.schema = ty.expected_schema();
    }
    let l1_types: BTreeSet<&str> = program
        .types
        .iter()
        .filter(|ty| ty.l1.is_some())
        .map(|ty| ty.id.as_str())
        .collect();
    for f in &mut program.functions {
        f.schema = crate::check::function_expected_schema(f, &l1_types);
    }
    program.schema = program
        .types
        .iter()
        .map(|ty| ty.schema)
        .chain(program.functions.iter().map(|f| f.schema))
        .max()
        .unwrap_or(1);
}

fn collect_op_change_kinds(operations: &[EditOp]) -> BTreeMap<&str, ChangeKind> {
    let mut map = BTreeMap::new();
    for op in operations {
        match op {
            EditOp::CreateModule { id, .. }
            | EditOp::CreateType { id, .. }
            | EditOp::CreateFunction { id, .. } => {
                map.insert(id.as_str(), ChangeKind::Added);
            }
            EditOp::Rename { entity, .. } => {
                map.insert(entity.as_str(), ChangeKind::Renamed);
            }
            EditOp::ReplaceBody { entity, .. } | EditOp::ReplaceBodyVrn { entity, .. } => {
                map.insert(entity.as_str(), ChangeKind::BodyChanged);
            }
            EditOp::ReplaceContracts { entity, .. }
            | EditOp::ReplaceContractsVrn { entity, .. } => {
                map.insert(entity.as_str(), ChangeKind::ContractChanged);
            }
            EditOp::UpdateSignature { entity, .. } => {
                map.insert(entity.as_str(), ChangeKind::SignatureChanged);
            }
            EditOp::UpdateBounds { entity, .. } => {
                map.insert(entity.as_str(), ChangeKind::BoundsChanged);
            }
            EditOp::AddImport { module, .. } => {
                map.insert(module.as_str(), ChangeKind::ImportsChanged);
            }
            EditOp::RemoveEntity { entity, .. } => {
                map.insert(entity.as_str(), ChangeKind::Removed);
            }
        }
    }
    map
}

fn change_kind_str(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "added",
        ChangeKind::Removed => "removed",
        ChangeKind::Renamed => "renamed",
        ChangeKind::BodyChanged => "body_changed",
        ChangeKind::ContractChanged => "contract_changed",
        ChangeKind::SignatureChanged => "signature_changed",
        ChangeKind::BoundsChanged => "bounds_changed",
        ChangeKind::ImportsChanged => "imports_changed",
        ChangeKind::Modified => "modified",
    }
}

fn edge_kind_str(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Membership => "membership",
        EdgeKind::Import => "import",
        EdgeKind::TypeUse => "type_use",
        EdgeKind::Call => "call",
        EdgeKind::Read => "read",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{export_source, import_source};

    #[test]
    fn rename_preserves_id_and_caller_revisions_while_impact_reports_callers() {
        let base = import_source(
            "module scaling;
fn scale_u16(x: u16) -> u16 {
    return x / 2u16;
}

module sensor_a;
import scaling;
fn read_a(raw: u16) -> u16 {
    return scaling.scale_u16(raw);
}",
            None,
        )
        .unwrap();
        let scale_id = base.resolve("scaling", "scale_u16").unwrap().to_owned();
        let read_a_id = base.resolve("sensor_a", "read_a").unwrap().to_owned();
        let scale_rev = base.revision(&scale_id).unwrap().to_owned();
        let read_a_rev = base.revision(&read_a_id).unwrap().to_owned();

        let ops = vec![EditOp::Rename {
            entity: scale_id.clone(),
            expected_entity_revision: scale_rev.clone(),
            new_name: "rescale_u16".into(),
        }];
        let report = analyze_impact(&base, &ops).unwrap();
        assert_ne!(report.base_snapshot_hash, report.candidate_snapshot_hash);
        assert_eq!(report.changes.len(), 1);
        assert_eq!(report.changes[0].id, scale_id);
        assert_eq!(report.changes[0].change_kind, ChangeKind::Renamed);
        assert!(report
            .impacted_entities
            .iter()
            .any(|i| i.id == read_a_id && i.distance == 1 && i.relation == "call"));
        assert!(report
            .invalidated_obligations
            .contains(&format!("{scale_id}:safety")));
        assert!(report
            .invalidated_obligations
            .contains(&format!("{read_a_id}:safety")));

        let candidate = apply_edits(&base, &ops).unwrap();
        assert_eq!(candidate.revision(&read_a_id), Some(read_a_rev.as_str()));
        assert_ne!(candidate.revision(&scale_id), Some(scale_rev.as_str()));
        assert_eq!(
            candidate.resolve("scaling", "rescale_u16"),
            Some(scale_id.as_str())
        );

        let (vrn, manifest) = export_source(&candidate).unwrap();
        let reimported = import_source(&vrn, Some(&manifest)).unwrap();
        assert_eq!(reimported.hash(), candidate.hash());
    }

    #[test]
    fn optimistic_concurrency_and_schema_transitions() {
        let base = import_source(
            "module m;
type T = u16;
fn f(x: T) -> u16 {
    return x;
}",
            None,
        )
        .unwrap();
        assert_eq!(base.program().schema, 1);
        let f_id = base.resolve("m", "f").unwrap().to_owned();
        let t_id = base.resolve("m", "T").unwrap().to_owned();
        let f_rev = base.revision(&f_id).unwrap().to_owned();
        let t_rev = base.revision(&t_id).unwrap().to_owned();

        // Stale revision rejected
        let err = apply_edits(
            &base,
            &[EditOp::Rename {
                entity: f_id.clone(),
                expected_entity_revision: "0".repeat(64),
                new_name: "g".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(err.code, "stale_revision");

        // Duplicate edit on same existing entity rejected
        let err = apply_edits(
            &base,
            &[
                EditOp::Rename {
                    entity: f_id.clone(),
                    expected_entity_revision: f_rev.clone(),
                    new_name: "g".into(),
                },
                EditOp::ReplaceBody {
                    entity: f_id.clone(),
                    expected_entity_revision: f_rev.clone(),
                    body: vec![Stmt::Return(Expr::Int {
                        ty: Primitive::U16,
                        value: "0".into(),
                    })],
                },
            ],
        )
        .unwrap_err();
        assert_eq!(err.code, "duplicate_edit");

        // Upgrade schema 1 -> 2 via UpdateBounds, then 2 -> 3 via ReplaceContracts,
        // then back down to 1!
        let s2 = apply_edits(
            &base,
            &[EditOp::UpdateBounds {
                entity: t_id.clone(),
                expected_entity_revision: t_rev,
                bounds: Some(Bounds {
                    min: "0".into(),
                    max: "100".into(),
                }),
            }],
        )
        .unwrap();
        assert_eq!(s2.program().schema, 2);

        let s3 = apply_edits(
            &s2,
            &[EditOp::ReplaceContracts {
                entity: f_id.clone(),
                expected_entity_revision: s2.revision(&f_id).unwrap().to_owned(),
                requires: vec![],
                ensures: vec![Pred::Bool(true)],
            }],
        )
        .unwrap();
        assert_eq!(s3.program().schema, 3);

        let s1 = apply_edits(
            &s3,
            &[
                EditOp::UpdateBounds {
                    entity: t_id.clone(),
                    expected_entity_revision: s3.revision(&t_id).unwrap().to_owned(),
                    bounds: None,
                },
                EditOp::ReplaceContracts {
                    entity: f_id.clone(),
                    expected_entity_revision: s3.revision(&f_id).unwrap().to_owned(),
                    requires: vec![],
                    ensures: vec![],
                },
            ],
        )
        .unwrap();
        assert_eq!(s1.program().schema, 1);
        assert_eq!(s1.hash(), base.hash());
    }

    #[test]
    fn replace_body_and_contracts_vrn_update_schemas_and_preserve_ids() {
        let base = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32 {
    return 0u32;
}",
            None,
        )
        .unwrap();
        let fn_id = base.resolve("metrology", "adc_to_mv").unwrap().to_owned();
        let rev = base.revision(&fn_id).unwrap().to_owned();

        let repaired = apply_edits(
            &base,
            &[EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev,
                body_vrn: "return (widen<u32>(sample) * 3300u32) / 4095u32;".into(),
            }],
        )
        .unwrap();
        assert_eq!(repaired.program().schema, 2);

        let rev2 = repaired.revision(&fn_id).unwrap().to_owned();
        let contracted = apply_edits(
            &repaired,
            &[EditOp::ReplaceContractsVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev2,
                requires_vrn: vec![],
                ensures_vrn: vec![
                    "result <= 3300u32".into(),
                    "(sample == 0u16) ==> (result == 0u32)".into(),
                    "(sample == 4095u16) ==> (result == 3300u32)".into(),
                ],
            }],
        )
        .unwrap();
        assert_eq!(contracted.program().schema, 3);
        let impact = analyze_impact(
            &repaired,
            &[EditOp::ReplaceContractsVrn {
                entity: fn_id.clone(),
                expected_entity_revision: repaired.revision(&fn_id).unwrap().to_owned(),
                requires_vrn: vec![],
                ensures_vrn: vec!["result <= 3300u32".into()],
            }],
        )
        .unwrap();
        assert_eq!(impact.changes[0].change_kind, ChangeKind::ContractChanged);
    }
}
