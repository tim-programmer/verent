//! Deterministic semantic queries and budget-bounded context packaging (M5).

use crate::model::*;
use crate::snapshot::Snapshot;
use crate::text::{render_contract_summary_vrn, render_entity_vrn};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const DEFAULT_CONTEXT_BUDGET_BYTES: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Module,
    Type,
    Function,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolSummary {
    pub id: String,
    pub kind: SymbolKind,
    pub module: Option<String>,
    pub name: String,
    pub revision: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListSymbolsFilter {
    #[serde(default)]
    pub module: Option<String>,
    #[serde(default)]
    pub kind: Option<SymbolKind>,
    #[serde(default)]
    pub name_prefix: Option<String>,
    #[serde(default)]
    pub name_contains: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityRecord {
    Module(Module),
    Type(TypeDef),
    Function(Function),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Outgoing,
    Incoming,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextGoal {
    Inspect,
    Edit,
    Verify,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextRequest {
    pub entity: String,
    pub goal: ContextGoal,
    #[serde(default)]
    pub budget_bytes: Option<usize>,
    #[serde(default)]
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Omission {
    pub id: String,
    pub kind: SymbolKind,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractSummary {
    pub id: String,
    pub module: String,
    pub name: String,
    pub params: Vec<Binding>,
    pub result: TypeRef,
    pub requires: Vec<Pred>,
    pub ensures: Vec<Pred>,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPackage {
    pub snapshot_hash: String,
    pub entity: String,
    pub goal: ContextGoal,
    pub budget_bytes: usize,
    pub bytes_used: usize,
    pub truncated: bool,
    pub blocked: bool,
    pub target: Option<EntityRecord>,
    pub types: Vec<TypeDef>,
    pub callee_contracts: Vec<ContractSummary>,
    pub caller_contracts: Vec<ContractSummary>,
    pub omitted: Vec<Omission>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CompactSymbol {
    pub id: String,
    pub revision: String,
    pub vrn: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CompactContextPackage {
    pub snapshot_hash: String,
    pub entity: String,
    pub goal: ContextGoal,
    pub budget_bytes: usize,
    pub bytes_used: usize,
    pub truncated: bool,
    pub blocked: bool,
    pub target_vrn: Option<String>,
    pub types_vrn: Vec<CompactSymbol>,
    pub callee_vrn_summaries: Vec<CompactSymbol>,
    pub caller_vrn_summaries: Vec<CompactSymbol>,
    pub omitted: Vec<Omission>,
    pub continuation: Option<String>,
}

pub fn list_symbols(snapshot: &Snapshot, filter: &ListSymbolsFilter) -> Vec<SymbolSummary> {
    let program = snapshot.program();
    let module_filter_id = filter.module.as_deref().and_then(|spec| {
        program
            .modules
            .iter()
            .find(|m| m.id == spec || m.name == spec)
            .map(|m| m.id.as_str())
    });

    // If a module filter was supplied and matches no module in the program,
    // no symbols can match.
    if filter.module.is_some() && module_filter_id.is_none() {
        return Vec::new();
    }

    let matches_name = |name: &str| {
        if let Some(prefix) = &filter.name_prefix {
            if !name.starts_with(prefix.as_str()) {
                return false;
            }
        }
        if let Some(sub) = &filter.name_contains {
            if !name.contains(sub.as_str()) {
                return false;
            }
        }
        true
    };

    let mut out = Vec::new();

    if filter.kind.is_none() || filter.kind == Some(SymbolKind::Module) {
        for m in &program.modules {
            if let Some(mod_id) = module_filter_id {
                if m.id != mod_id {
                    continue;
                }
            }
            if matches_name(&m.name) {
                out.push(SymbolSummary {
                    id: m.id.clone(),
                    kind: SymbolKind::Module,
                    module: None,
                    name: m.name.clone(),
                    revision: snapshot.revision(&m.id).unwrap_or("").to_owned(),
                });
            }
        }
    }

    if filter.kind.is_none() || filter.kind == Some(SymbolKind::Type) {
        for t in &program.types {
            if let Some(mod_id) = module_filter_id {
                if t.module != mod_id {
                    continue;
                }
            }
            if matches_name(&t.name) {
                out.push(SymbolSummary {
                    id: t.id.clone(),
                    kind: SymbolKind::Type,
                    module: Some(t.module.clone()),
                    name: t.name.clone(),
                    revision: snapshot.revision(&t.id).unwrap_or("").to_owned(),
                });
            }
        }
    }

    if filter.kind.is_none() || filter.kind == Some(SymbolKind::Function) {
        for f in &program.functions {
            if let Some(mod_id) = module_filter_id {
                if f.module != mod_id {
                    continue;
                }
            }
            if matches_name(&f.name) {
                out.push(SymbolSummary {
                    id: f.id.clone(),
                    kind: SymbolKind::Function,
                    module: Some(f.module.clone()),
                    name: f.name.clone(),
                    revision: snapshot.revision(&f.id).unwrap_or("").to_owned(),
                });
            }
        }
    }

    out.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn describe_entity(snapshot: &Snapshot, entity: &str) -> Result<EntityRecord, Diagnostic> {
    let program = snapshot.program();
    if let Ok(idx) = program
        .modules
        .binary_search_by(|m| m.id.as_str().cmp(entity))
    {
        return Ok(EntityRecord::Module(program.modules[idx].clone()));
    }
    if let Ok(idx) = program
        .types
        .binary_search_by(|t| t.id.as_str().cmp(entity))
    {
        return Ok(EntityRecord::Type(program.types[idx].clone()));
    }
    if let Ok(idx) = program
        .functions
        .binary_search_by(|f| f.id.as_str().cmp(entity))
    {
        return Ok(EntityRecord::Function(program.functions[idx].clone()));
    }
    if is_binding(program, entity) {
        return Err(Diagnostic::new(
            "wrong_kind",
            "/entity",
            format!(
                "entity {entity} is a local binding, not a top-level module, type, or function"
            ),
            Some(entity),
        ));
    }
    Err(Diagnostic::new(
        "unknown_reference",
        "/entity",
        format!("unknown entity ID {entity}"),
        Some(entity),
    ))
}

pub fn query_dependencies(
    snapshot: &Snapshot,
    entity: &str,
    direction: Direction,
    classes: Option<&[EdgeKind]>,
) -> Result<Vec<Edge>, Diagnostic> {
    if !entity_exists(snapshot, entity) {
        return Err(Diagnostic::new(
            "unknown_reference",
            "/entity",
            format!("unknown entity ID {entity}"),
            Some(entity),
        ));
    }
    let mut edges = BTreeSet::new();
    if matches!(direction, Direction::Outgoing | Direction::Both) {
        for edge in snapshot.dependencies(entity) {
            if classes.map_or(true, |c| c.contains(&edge.kind)) {
                edges.insert(edge);
            }
        }
    }
    if matches!(direction, Direction::Incoming | Direction::Both) {
        for edge in snapshot.dependents(entity) {
            if classes.map_or(true, |c| c.contains(&edge.kind)) {
                edges.insert(edge);
            }
        }
    }
    Ok(edges.into_iter().collect())
}

pub fn get_context(
    snapshot: &Snapshot,
    request: &ContextRequest,
) -> Result<ContextPackage, Diagnostic> {
    let target = describe_entity(snapshot, &request.entity)?;
    let budget_bytes = request.budget_bytes.unwrap_or(DEFAULT_CONTEXT_BUDGET_BYTES);
    let items = build_context_items(snapshot, &target, request.goal);

    let start_idx = match &request.continuation {
        None => 0,
        Some(token) => parse_continuation(token, items.len(), &request.entity)?,
    };

    let mut package = ContextPackage {
        snapshot_hash: snapshot.hash().to_owned(),
        entity: request.entity.clone(),
        goal: request.goal,
        budget_bytes,
        bytes_used: 0,
        truncated: false,
        blocked: false,
        target: None,
        types: Vec::new(),
        callee_contracts: Vec::new(),
        caller_contracts: Vec::new(),
        omitted: Vec::new(),
        continuation: None,
    };

    for (offset, entry) in items.iter().enumerate().skip(start_idx) {
        let item_bytes = entry.json_len();
        if package.bytes_used.saturating_add(item_bytes) <= budget_bytes {
            package.bytes_used += item_bytes;
            match &entry.item {
                ContextItem::Target(rec) => {
                    package.target = Some(rec.clone());
                }
                ContextItem::Type(td) => {
                    package.types.push(td.clone());
                }
                ContextItem::CalleeContract(summary) => {
                    package.omitted.push(Omission {
                        id: summary.id.clone(),
                        kind: SymbolKind::Function,
                        reason: "summarized_contract_only".into(),
                    });
                    package.callee_contracts.push(summary.clone());
                }
                ContextItem::CallerContract(summary) => {
                    package.omitted.push(Omission {
                        id: summary.id.clone(),
                        kind: SymbolKind::Function,
                        reason: "summarized_contract_only".into(),
                    });
                    package.caller_contracts.push(summary.clone());
                }
            }
        } else {
            package.truncated = true;
            package.continuation = Some(format!("offset:{offset}"));
            for remaining in &items[offset..] {
                if remaining.required {
                    package.blocked = true;
                }
                package.omitted.push(Omission {
                    id: remaining.item.id().to_owned(),
                    kind: remaining.item.kind(),
                    reason: "budget_exceeded".into(),
                });
            }
            break;
        }
    }

    Ok(package)
}

pub(crate) fn get_context_compact(
    snapshot: &Snapshot,
    request: &ContextRequest,
) -> Result<CompactContextPackage, Diagnostic> {
    let target = describe_entity(snapshot, &request.entity)?;
    let budget_bytes = request.budget_bytes.unwrap_or(DEFAULT_CONTEXT_BUDGET_BYTES);
    let items = build_context_items(snapshot, &target, request.goal);

    let start_idx = match &request.continuation {
        None => 0,
        Some(token) => parse_continuation(token, items.len(), &request.entity)?,
    };

    let mut package = CompactContextPackage {
        snapshot_hash: snapshot.hash().to_owned(),
        entity: request.entity.clone(),
        goal: request.goal,
        budget_bytes,
        bytes_used: 0,
        truncated: false,
        blocked: false,
        target_vrn: None,
        types_vrn: Vec::new(),
        callee_vrn_summaries: Vec::new(),
        caller_vrn_summaries: Vec::new(),
        omitted: Vec::new(),
        continuation: None,
    };

    for (offset, entry) in items.iter().enumerate().skip(start_idx) {
        enum CompactPrepared {
            Target(String),
            Type(CompactSymbol),
            Callee(CompactSymbol),
            Caller(CompactSymbol),
        }
        let (prepared, item_bytes) = match &entry.item {
            ContextItem::Target(_) => {
                let vrn = render_entity_vrn(snapshot, entry.item.id()).unwrap_or_default();
                let bytes = serde_json::to_vec(&vrn).expect("serializable").len();
                (CompactPrepared::Target(vrn), bytes)
            }
            ContextItem::Type(td) => {
                let sym = CompactSymbol {
                    id: td.id.clone(),
                    revision: snapshot.revision(&td.id).unwrap_or("").to_owned(),
                    vrn: render_entity_vrn(snapshot, &td.id).unwrap_or_default(),
                };
                let bytes = serde_json::to_vec(&sym).expect("serializable").len();
                (CompactPrepared::Type(sym), bytes)
            }
            ContextItem::CalleeContract(summary) => {
                let sym = CompactSymbol {
                    id: summary.id.clone(),
                    revision: summary.revision.clone(),
                    vrn: render_contract_summary_vrn(snapshot, summary),
                };
                let bytes = serde_json::to_vec(&sym).expect("serializable").len();
                (CompactPrepared::Callee(sym), bytes)
            }
            ContextItem::CallerContract(summary) => {
                let sym = CompactSymbol {
                    id: summary.id.clone(),
                    revision: summary.revision.clone(),
                    vrn: render_contract_summary_vrn(snapshot, summary),
                };
                let bytes = serde_json::to_vec(&sym).expect("serializable").len();
                (CompactPrepared::Caller(sym), bytes)
            }
        };

        if package.bytes_used.saturating_add(item_bytes) <= budget_bytes {
            package.bytes_used += item_bytes;
            match prepared {
                CompactPrepared::Target(vrn) => package.target_vrn = Some(vrn),
                CompactPrepared::Type(sym) => package.types_vrn.push(sym),
                CompactPrepared::Callee(sym) => {
                    package.omitted.push(Omission {
                        id: sym.id.clone(),
                        kind: SymbolKind::Function,
                        reason: "summarized_contract_only".into(),
                    });
                    package.callee_vrn_summaries.push(sym);
                }
                CompactPrepared::Caller(sym) => {
                    package.omitted.push(Omission {
                        id: sym.id.clone(),
                        kind: SymbolKind::Function,
                        reason: "summarized_contract_only".into(),
                    });
                    package.caller_vrn_summaries.push(sym);
                }
            }
        } else {
            package.truncated = true;
            package.continuation = Some(format!("offset:{offset}"));
            for remaining in &items[offset..] {
                if remaining.required {
                    package.blocked = true;
                }
                package.omitted.push(Omission {
                    id: remaining.item.id().to_owned(),
                    kind: remaining.item.kind(),
                    reason: "budget_exceeded".into(),
                });
            }
            break;
        }
    }

    Ok(package)
}

enum ContextItem {
    Target(EntityRecord),
    Type(TypeDef),
    CalleeContract(ContractSummary),
    CallerContract(ContractSummary),
}

impl ContextItem {
    fn id(&self) -> &str {
        match self {
            Self::Target(EntityRecord::Module(m)) => &m.id,
            Self::Target(EntityRecord::Type(t)) | Self::Type(t) => &t.id,
            Self::Target(EntityRecord::Function(f)) => &f.id,
            Self::CalleeContract(c) | Self::CallerContract(c) => &c.id,
        }
    }

    fn kind(&self) -> SymbolKind {
        match self {
            Self::Target(EntityRecord::Module(_)) => SymbolKind::Module,
            Self::Target(EntityRecord::Type(_)) | Self::Type(_) => SymbolKind::Type,
            Self::Target(EntityRecord::Function(_))
            | Self::CalleeContract(_)
            | Self::CallerContract(_) => SymbolKind::Function,
        }
    }
}

struct PlannedItem {
    item: ContextItem,
    required: bool,
}

impl PlannedItem {
    fn json_len(&self) -> usize {
        match &self.item {
            ContextItem::Target(rec) => serde_json::to_vec(rec).expect("serializable").len(),
            ContextItem::Type(td) => serde_json::to_vec(td).expect("serializable").len(),
            ContextItem::CalleeContract(c) | ContextItem::CallerContract(c) => {
                serde_json::to_vec(c).expect("serializable").len()
            }
        }
    }
}

fn build_context_items(
    snapshot: &Snapshot,
    target: &EntityRecord,
    goal: ContextGoal,
) -> Vec<PlannedItem> {
    let program = snapshot.program();
    let mut items = vec![PlannedItem {
        item: ContextItem::Target(target.clone()),
        required: true,
    }];

    match target {
        EntityRecord::Function(func) => {
            let mut type_ids = BTreeSet::new();
            let mut callee_ids = BTreeSet::new();
            for edge in snapshot.dependencies(&func.id) {
                match edge.kind {
                    EdgeKind::TypeUse => {
                        type_ids.insert(edge.target);
                    }
                    EdgeKind::Call => {
                        callee_ids.insert(edge.target);
                    }
                    _ => {}
                }
            }
            for tid in type_ids {
                if let Ok(idx) = program.types.binary_search_by(|t| t.id.as_str().cmp(&tid)) {
                    items.push(PlannedItem {
                        item: ContextItem::Type(program.types[idx].clone()),
                        required: true,
                    });
                }
            }
            for cid in callee_ids {
                if let Some(summary) = contract_summary(snapshot, &cid) {
                    items.push(PlannedItem {
                        item: ContextItem::CalleeContract(summary),
                        required: true,
                    });
                }
            }
            if matches!(goal, ContextGoal::Edit | ContextGoal::Verify) {
                let mut caller_ids = BTreeSet::new();
                for edge in snapshot.dependents(&func.id) {
                    if edge.kind == EdgeKind::Call {
                        caller_ids.insert(edge.source);
                    }
                }
                for caller_id in caller_ids {
                    if let Some(summary) = contract_summary(snapshot, &caller_id) {
                        items.push(PlannedItem {
                            item: ContextItem::CallerContract(summary),
                            required: false,
                        });
                    }
                }
            }
        }
        EntityRecord::Type(td) => {
            if matches!(goal, ContextGoal::Edit | ContextGoal::Verify) {
                let mut user_ids = BTreeSet::new();
                for edge in snapshot.dependents(&td.id) {
                    if edge.kind == EdgeKind::TypeUse {
                        user_ids.insert(edge.source);
                    }
                }
                for user_id in user_ids {
                    if let Some(summary) = contract_summary(snapshot, &user_id) {
                        items.push(PlannedItem {
                            item: ContextItem::CallerContract(summary),
                            required: false,
                        });
                    }
                }
            }
        }
        EntityRecord::Module(m) => {
            if matches!(goal, ContextGoal::Edit | ContextGoal::Verify) {
                for td in &program.types {
                    if td.module == m.id {
                        items.push(PlannedItem {
                            item: ContextItem::Type(td.clone()),
                            required: false,
                        });
                    }
                }
                for f in &program.functions {
                    if f.module == m.id {
                        if let Some(summary) = contract_summary(snapshot, &f.id) {
                            items.push(PlannedItem {
                                item: ContextItem::CallerContract(summary),
                                required: false,
                            });
                        }
                    }
                }
            }
        }
    }

    items
}

fn contract_summary(snapshot: &Snapshot, fn_id: &str) -> Option<ContractSummary> {
    let functions = &snapshot.program().functions;
    let idx = functions
        .binary_search_by(|f| f.id.as_str().cmp(fn_id))
        .ok()?;
    let f = &functions[idx];
    Some(ContractSummary {
        id: f.id.clone(),
        module: f.module.clone(),
        name: f.name.clone(),
        params: f.params.clone(),
        result: f.result.clone(),
        requires: f.requires.clone(),
        ensures: f.ensures.clone(),
        revision: snapshot.revision(&f.id).unwrap_or("").to_owned(),
    })
}

fn parse_continuation(token: &str, max_items: usize, entity: &str) -> Result<usize, Diagnostic> {
    let Some(raw_idx) = token.strip_prefix("offset:") else {
        return Err(Diagnostic::new(
            "invalid_request",
            "/continuation",
            format!("invalid continuation token {token:?}"),
            Some(entity),
        ));
    };
    let idx: usize = raw_idx.parse().map_err(|_| {
        Diagnostic::new(
            "invalid_request",
            "/continuation",
            format!("invalid continuation offset {token:?}"),
            Some(entity),
        )
    })?;
    if idx > max_items {
        return Err(Diagnostic::new(
            "invalid_request",
            "/continuation",
            format!("continuation offset {idx} out of range (max {max_items})"),
            Some(entity),
        ));
    }
    Ok(idx)
}

pub(crate) fn entity_kind(snapshot: &Snapshot, id: &str) -> Option<SymbolKind> {
    let program = snapshot.program();
    if program
        .modules
        .binary_search_by(|m| m.id.as_str().cmp(id))
        .is_ok()
    {
        return Some(SymbolKind::Module);
    }
    if program
        .types
        .binary_search_by(|t| t.id.as_str().cmp(id))
        .is_ok()
    {
        return Some(SymbolKind::Type);
    }
    if program
        .functions
        .binary_search_by(|f| f.id.as_str().cmp(id))
        .is_ok()
    {
        return Some(SymbolKind::Function);
    }
    None
}

fn expr_has_binding(root: &Expr, id: &str) -> bool {
    let mut stack = vec![root];
    while let Some(expr) = stack.pop() {
        match expr {
            Expr::Read(_) | Expr::Int { .. } | Expr::Bool(_) | Expr::Unit => {}
            Expr::Binary { left, right, .. }
            | Expr::Index {
                array: left,
                index: right,
            } => {
                stack.push(left);
                stack.push(right);
            }
            Expr::Call { args, .. } | Expr::ArrayLit { items: args, .. } => {
                stack.extend(args.iter());
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                stack.push(condition);
                stack.push(then_branch);
                stack.push(else_branch);
            }
            Expr::Widen { value, .. }
            | Expr::Convert { value, .. }
            | Expr::Field { record: value, .. } => stack.push(value),
            Expr::RecordLit { fields, .. } => {
                for f in fields {
                    stack.push(&f.value);
                }
            }
            Expr::Variant {
                payload: Some(p), ..
            } => stack.push(p),
            Expr::Variant { payload: None, .. } => {}
            Expr::Match { scrutinee, arms } => {
                stack.push(scrutinee);
                for arm in arms {
                    if arm.binding.as_ref().is_some_and(|b| b.id == id) {
                        return true;
                    }
                    stack.push(&arm.body);
                }
            }
        }
    }
    false
}

fn is_binding(program: &Program, id: &str) -> bool {
    program.functions.iter().any(|f| {
        f.params.iter().any(|p| p.id == id)
            || f.body.iter().any(|stmt| match stmt {
                Stmt::Let { binding, value } => binding.id == id || expr_has_binding(value, id),
                Stmt::ForRange {
                    index,
                    start,
                    end,
                    acc,
                    init,
                    step,
                    ..
                } => {
                    index.id == id
                        || acc.id == id
                        || expr_has_binding(start, id)
                        || expr_has_binding(end, id)
                        || expr_has_binding(init, id)
                        || expr_has_binding(step, id)
                }
                Stmt::Return(expr) => expr_has_binding(expr, id),
            })
    })
}

fn entity_exists(snapshot: &Snapshot, id: &str) -> bool {
    entity_kind(snapshot, id).is_some() || is_binding(snapshot.program(), id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    fn sample_snapshot() -> Snapshot {
        import_source(
            "module scaling;
type Gain = u16 where 1 <= value <= 10;
fn scale_u16(x: u16, g: Gain) -> u32
    ensures result >= 0u32
{
    return widen<u32>(x) * widen<u32>(g);
}

module sensor_a;
import scaling;
fn read_a(raw: u16, g: scaling.Gain) -> u32 {
    return scaling.scale_u16(raw, g);
}",
            None,
        )
        .unwrap()
    }

    #[test]
    fn list_and_describe_symbols_deterministically() {
        let snap = sample_snapshot();
        let all = list_symbols(&snap, &ListSymbolsFilter::default());
        assert_eq!(all.len(), 5);
        assert!(all.windows(2).all(|w| w[0].id < w[1].id));

        let scaling_fns = list_symbols(
            &snap,
            &ListSymbolsFilter {
                module: Some("scaling".into()),
                kind: Some(SymbolKind::Function),
                ..ListSymbolsFilter::default()
            },
        );
        assert_eq!(scaling_fns.len(), 1);
        assert_eq!(scaling_fns[0].name, "scale_u16");

        let rec = describe_entity(&snap, &scaling_fns[0].id).unwrap();
        assert!(matches!(rec, EntityRecord::Function(_)));
    }

    #[test]
    fn context_packaging_summarizes_callees_and_pages_under_tight_budget() {
        let snap = sample_snapshot();
        let read_a_id = snap.resolve("sensor_a", "read_a").unwrap();
        let scale_id = snap.resolve("scaling", "scale_u16").unwrap();

        let full = get_context(
            &snap,
            &ContextRequest {
                entity: read_a_id.into(),
                goal: ContextGoal::Edit,
                budget_bytes: None,
                continuation: None,
            },
        )
        .unwrap();
        assert!(!full.truncated);
        assert!(!full.blocked);
        assert_eq!(full.continuation, None);
        assert_eq!(full.types.len(), 1);
        assert_eq!(full.callee_contracts.len(), 1);
        assert_eq!(full.callee_contracts[0].id, scale_id);
        assert!(full
            .omitted
            .iter()
            .any(|o| o.id == scale_id && o.reason == "summarized_contract_only"));

        // Choose a budget that fits the target function record (~350 bytes) but
        // cannot fit all required dependencies in one page.
        let target_bytes = serde_json::to_vec(&full.target.unwrap()).unwrap().len();
        let tight = get_context(
            &snap,
            &ContextRequest {
                entity: read_a_id.into(),
                goal: ContextGoal::Edit,
                budget_bytes: Some(target_bytes + 10),
                continuation: None,
            },
        )
        .unwrap();
        assert!(tight.truncated);
        assert!(tight.blocked);
        assert!(tight.target.is_some());
        assert!(tight.types.is_empty());
        assert!(tight.omitted.iter().any(|o| o.reason == "budget_exceeded"));
        let next = tight.continuation.expect("continuation");

        // Second page fetches remaining dependencies under a generous budget.
        let rest = get_context(
            &snap,
            &ContextRequest {
                entity: read_a_id.into(),
                goal: ContextGoal::Edit,
                budget_bytes: Some(4096),
                continuation: Some(next),
            },
        )
        .unwrap();
        assert!(!rest.truncated);
        assert!(!rest.blocked);
        assert_eq!(rest.continuation, None);
        assert!(rest.target.is_none());
        assert_eq!(rest.types.len(), 1);
        assert_eq!(rest.callee_contracts.len(), 1);
    }
}
