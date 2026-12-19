//! Independent M5 semantic query and budget-bounded context-packaging tests.
//! Expectations derive from `docs/SPECIFICATION.md` §13.2, §13.4 and D024.

use serde_json::Value as Json;
use std::collections::BTreeSet;
use verent::{
    describe_entity, get_context, import_source, list_symbols, query_dependencies, ContextGoal,
    ContextRequest, Direction, Edge, EdgeKind, ListSymbolsFilter, Snapshot, SymbolKind,
};

const MULTI_MOD_SRC: &str = r#"
module types_mod;

type Adc12 = u16 where 0 <= value <= 4095;
type Offset = u16;

module math_mod;
import types_mod;

fn helper(x: types_mod.Adc12) -> u32
    requires x <= 4095u16
    ensures result <= 4095u32
{
    let tmp: types_mod.Offset = 10u16;
    return widen<u32>(x) + widen<u32>(tmp);
}

fn target(sample: types_mod.Adc12, scale: types_mod.Offset) -> u32
    requires scale <= 100u16
    ensures result >= widen<u32>(sample)
{
    let base: u32 = helper(sample);
    return base + widen<u32>(scale);
}

module app_mod;
import math_mod;
import types_mod;

fn caller_a(v: types_mod.Adc12) -> u32 {
    return math_mod.target(v, 1u16);
}

fn caller_b(v: types_mod.Adc12) -> u32 {
    return math_mod.target(v, 2u16);
}
"#;

fn fixture() -> Snapshot {
    import_source(MULTI_MOD_SRC, None).unwrap_or_else(|diag| {
        panic!(
            "valid M5 query fixture rejected: {}",
            serde_json::to_string(&diag).unwrap()
        )
    })
}

fn id(snapshot: &Snapshot, module: &str, name: &str) -> String {
    snapshot
        .resolve(module, name)
        .unwrap_or_else(|| panic!("missing symbol {module}.{name}"))
        .to_string()
}

fn module_id(snapshot: &Snapshot, name: &str) -> String {
    snapshot
        .program()
        .modules
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("missing module {name}"))
        .id
        .clone()
}

fn sorted_edges(edges: &[Edge]) -> Vec<(String, String, EdgeKind)> {
    let mut out: Vec<_> = edges
        .iter()
        .map(|edge| (edge.source.clone(), edge.target.clone(), edge.kind))
        .collect();
    out.sort();
    out
}

fn collect_omission_reasons(pkg_json: &Json) -> Vec<(String, String)> {
    pkg_json["omitted"]
        .as_array()
        .expect("omitted array")
        .iter()
        .map(|item| {
            (
                item["id"].as_str().expect("omission id").to_string(),
                item["reason"]
                    .as_str()
                    .expect("omission reason")
                    .to_string(),
            )
        })
        .collect()
}

fn json_has_key(value: &Json, needle: &str) -> bool {
    match value {
        Json::Object(map) => {
            map.contains_key(needle) || map.values().any(|child| json_has_key(child, needle))
        }
        Json::Array(items) => items.iter().any(|child| json_has_key(child, needle)),
        _ => false,
    }
}

fn included_ids(pkg_json: &Json) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for key in ["target", "types", "callee_contracts", "caller_contracts"] {
        if let Some(val) = pkg_json.get(key) {
            collect_entity_ids(val, &mut ids);
        }
    }
    ids
}

fn collect_entity_ids(value: &Json, out: &mut BTreeSet<String>) {
    match value {
        Json::Object(map) => {
            if let Some(id_val) = map.get("id").and_then(Json::as_str) {
                out.insert(id_val.to_string());
            }
            for wrapper in ["module", "type", "function"] {
                if let Some(inner) = map.get(wrapper).filter(|v| v.is_object()) {
                    collect_entity_ids(inner, out);
                }
            }
        }
        Json::Array(items) => {
            for item in items {
                collect_entity_ids(item, out);
            }
        }
        _ => {}
    }
}

#[test]
fn list_symbols_supports_all_filters_is_id_sorted_and_omits_bodies() {
    let snap = fixture();
    let math_mod_id = module_id(&snap, "math_mod");
    let types_mod_id = module_id(&snap, "types_mod");

    // Empty filter lists all 3 modules + 2 types + 4 functions = 9 symbols.
    let all = list_symbols(&snap, &ListSymbolsFilter::default());
    assert_eq!(all.len(), 9);
    let ids: Vec<&str> = all.iter().map(|sym| sym.id.as_str()).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted, "list_symbols must be sorted by ascending ID");

    for sym in &all {
        assert_eq!(
            Some(sym.revision.as_str()),
            snap.revision(&sym.id),
            "revision mismatch for {}",
            sym.id
        );
        let serialized = serde_json::to_value(sym).expect("serialize SymbolSummary");
        assert!(
            !json_has_key(&serialized, "body"),
            "SymbolSummary must omit body: {serialized}"
        );
        if sym.kind == SymbolKind::Module {
            assert!(sym.module.is_none(), "module summary has null module");
        } else {
            assert!(sym.module.is_some(), "member summary has owning module ID");
        }
    }

    // Filter by module ID vs module name yields identical results.
    let by_id = list_symbols(
        &snap,
        &ListSymbolsFilter {
            module: Some(math_mod_id),
            ..ListSymbolsFilter::default()
        },
    );
    let by_name = list_symbols(
        &snap,
        &ListSymbolsFilter {
            module: Some("math_mod".into()),
            ..ListSymbolsFilter::default()
        },
    );
    assert_eq!(by_id, by_name);
    // Module filter matches the module itself plus its members (3 total); adding `kind: Function`
    // narrows to the 2 functions.
    assert_eq!(by_id.len(), 3);
    assert!(by_id
        .iter()
        .any(|s| s.kind == SymbolKind::Module && s.name == "math_mod"));
    assert_eq!(
        by_id
            .iter()
            .filter(|s| s.kind == SymbolKind::Function)
            .count(),
        2
    );
    let math_fns = list_symbols(
        &snap,
        &ListSymbolsFilter {
            module: Some("math_mod".into()),
            kind: Some(SymbolKind::Function),
            ..ListSymbolsFilter::default()
        },
    );
    assert_eq!(math_fns.len(), 2);
    assert!(math_fns.iter().all(|s| s.kind == SymbolKind::Function));

    // Filter by SymbolKind.
    let types_only = list_symbols(
        &snap,
        &ListSymbolsFilter {
            kind: Some(SymbolKind::Type),
            ..ListSymbolsFilter::default()
        },
    );
    assert_eq!(types_only.len(), 2);
    assert!(types_only
        .iter()
        .all(|s| s.module.as_deref() == Some(types_mod_id.as_str())));

    let mods_only = list_symbols(
        &snap,
        &ListSymbolsFilter {
            kind: Some(SymbolKind::Module),
            ..ListSymbolsFilter::default()
        },
    );
    assert_eq!(mods_only.len(), 3);

    // Filter by name_prefix and name_contains.
    let callers = list_symbols(
        &snap,
        &ListSymbolsFilter {
            name_prefix: Some("caller_".into()),
            ..ListSymbolsFilter::default()
        },
    );
    assert_eq!(callers.len(), 2);

    let contains_adc = list_symbols(
        &snap,
        &ListSymbolsFilter {
            name_contains: Some("dc1".into()),
            ..ListSymbolsFilter::default()
        },
    );
    assert_eq!(contains_adc.len(), 1);
    assert_eq!(contains_adc[0].name, "Adc12");

    // Combined filter.
    let combined = list_symbols(
        &snap,
        &ListSymbolsFilter {
            module: Some("app_mod".into()),
            kind: Some(SymbolKind::Function),
            name_prefix: Some("caller".into()),
            name_contains: Some("_b".into()),
        },
    );
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].name, "caller_b");

    // Unmatched filter returns empty list.
    let none = list_symbols(
        &snap,
        &ListSymbolsFilter {
            module: Some("no_such_module".into()),
            ..ListSymbolsFilter::default()
        },
    );
    assert!(none.is_empty());
}

#[test]
fn describe_entity_returns_single_record_with_kind_and_revision() {
    let snap = fixture();
    let mod_id = module_id(&snap, "math_mod");
    let adc_id = id(&snap, "types_mod", "Adc12");
    let offset_id = id(&snap, "types_mod", "Offset");
    let target_id = id(&snap, "math_mod", "target");
    let caller_a_id = id(&snap, "app_mod", "caller_a");

    // Module.
    let m_json = serde_json::to_value(describe_entity(&snap, &mod_id).expect("describe module"))
        .expect("module json");
    assert_eq!(m_json["module"]["id"], mod_id);
    assert_eq!(m_json["module"]["name"], "math_mod");
    assert!(!m_json.to_string().contains("caller_a"));

    // Refined type (with bounds) vs transparent alias (without bounds).
    let adc_json = serde_json::to_value(describe_entity(&snap, &adc_id).expect("describe Adc12"))
        .expect("Adc12 json");
    assert_eq!(adc_json["type"]["id"], adc_id);
    assert!(json_has_key(&adc_json["type"], "bounds"));

    let off_json =
        serde_json::to_value(describe_entity(&snap, &offset_id).expect("describe Offset"))
            .expect("Offset json");
    assert_eq!(off_json["type"]["id"], offset_id);
    assert!(!json_has_key(&off_json["type"], "bounds"));

    // Contracted function (with requires/ensures/body) vs uncontracted function.
    let fn_json =
        serde_json::to_value(describe_entity(&snap, &target_id).expect("describe target"))
            .expect("target json");
    assert_eq!(fn_json["function"]["id"], target_id);
    assert!(json_has_key(&fn_json["function"], "body"));
    assert!(json_has_key(&fn_json["function"], "requires"));
    assert!(json_has_key(&fn_json["function"], "ensures"));
    assert!(!fn_json.to_string().contains("caller_b"));

    let uncontracted =
        serde_json::to_value(describe_entity(&snap, &caller_a_id).expect("describe caller_a"))
            .expect("caller_a json");
    assert_eq!(uncontracted["function"]["id"], caller_a_id);
    assert!(!json_has_key(&uncontracted["function"], "requires"));
    assert!(!json_has_key(&uncontracted["function"], "ensures"));

    // Unknown ID yields diagnostic.
    let err = describe_entity(&snap, "no_such_id").expect_err("unknown entity must fail");
    assert_eq!(err.code, "unknown_reference");
}

#[test]
fn query_dependencies_supports_directions_edge_classes_and_unknown_error() {
    let snap = fixture();
    let target_id = id(&snap, "math_mod", "target");
    let helper_id = id(&snap, "math_mod", "helper");
    let caller_a_id = id(&snap, "app_mod", "caller_a");
    let caller_b_id = id(&snap, "app_mod", "caller_b");

    let out = query_dependencies(&snap, &target_id, Direction::Outgoing, None).expect("outgoing");
    assert_eq!(
        sorted_edges(&out),
        sorted_edges(&snap.dependencies(&target_id))
    );

    let inc = query_dependencies(&snap, &target_id, Direction::Incoming, None).expect("incoming");
    assert_eq!(
        sorted_edges(&inc),
        sorted_edges(&snap.dependents(&target_id))
    );
    assert!(inc
        .iter()
        .any(|e| e.source == caller_a_id && e.kind == EdgeKind::Call));
    assert!(inc
        .iter()
        .any(|e| e.source == caller_b_id && e.kind == EdgeKind::Call));

    let both = query_dependencies(&snap, &target_id, Direction::Both, None).expect("both");
    let mut expected_both = sorted_edges(&snap.dependencies(&target_id));
    expected_both.extend(sorted_edges(&snap.dependents(&target_id)));
    expected_both.sort();
    expected_both.dedup();
    assert_eq!(sorted_edges(&both), expected_both);

    // Filter by EdgeKind classes.
    let calls_out = query_dependencies(
        &snap,
        &target_id,
        Direction::Outgoing,
        Some(&[EdgeKind::Call]),
    )
    .expect("call edges");
    assert_eq!(calls_out.len(), 1);
    assert_eq!(calls_out[0].target, helper_id);
    assert_eq!(calls_out[0].kind, EdgeKind::Call);

    let types_out = query_dependencies(
        &snap,
        &target_id,
        Direction::Outgoing,
        Some(&[EdgeKind::TypeUse]),
    )
    .expect("type_use edges");
    assert_eq!(types_out.len(), 2);
    assert!(types_out.iter().all(|e| e.kind == EdgeKind::TypeUse));

    let empty_filter = query_dependencies(&snap, &target_id, Direction::Both, Some(&[]))
        .expect("empty class filter");
    assert!(empty_filter.is_empty());

    let err = query_dependencies(&snap, "missing_entity", Direction::Both, None)
        .expect_err("unknown entity must fail");
    assert_eq!(err.code, "unknown_reference");
}

#[test]
fn get_context_respects_budgets_summarizes_callees_pages_and_is_deterministic() {
    let snap = fixture();
    let target_id = id(&snap, "math_mod", "target");
    let adc_id = id(&snap, "types_mod", "Adc12");
    let offset_id = id(&snap, "types_mod", "Offset");
    let helper_id = id(&snap, "math_mod", "helper");
    let caller_a_id = id(&snap, "app_mod", "caller_a");
    let caller_b_id = id(&snap, "app_mod", "caller_b");

    // 1. Generous budget for `Verify`: includes target, referenced TypeDefs, callee contract
    // summary (no callee body!), and direct caller summaries.
    let req_full = ContextRequest {
        entity: target_id.clone(),
        goal: ContextGoal::Verify,
        budget_bytes: Some(16_384),
        continuation: None,
    };
    let pkg_a = get_context(&snap, &req_full).expect("generous context A");
    let pkg_b = get_context(&snap, &req_full).expect("generous context B");
    let json_a = serde_json::to_value(&pkg_a).expect("pkg_a json");
    let json_b = serde_json::to_value(&pkg_b).expect("pkg_b json");
    assert_eq!(json_a, json_b, "get_context must be deterministic");
    assert!(!pkg_a.truncated);
    assert!(!pkg_a.blocked);
    assert!(pkg_a.continuation.is_none());

    let ids = included_ids(&json_a);
    assert!(ids.contains(&target_id), "missing target: {json_a}");
    assert!(ids.contains(&adc_id), "missing Adc12: {json_a}");
    assert!(ids.contains(&offset_id), "missing Offset: {json_a}");
    assert!(ids.contains(&helper_id), "missing callee summary: {json_a}");
    assert!(ids.contains(&caller_a_id), "missing caller_a: {json_a}");
    assert!(ids.contains(&caller_b_id), "missing caller_b: {json_a}");

    // Callee is contract-only: no body in callee_contracts + explicit `summarized_contract_only`.
    let callees = json_a["callee_contracts"]
        .as_array()
        .expect("callee_contracts array");
    assert_eq!(callees.len(), 1);
    assert!(
        !json_has_key(&callees[0], "body"),
        "callee summary must omit body: {}",
        callees[0]
    );
    let callers = json_a["caller_contracts"]
        .as_array()
        .expect("caller_contracts array");
    assert_eq!(callers.len(), 2);
    for caller in callers {
        assert!(
            !json_has_key(caller, "body"),
            "caller summary must omit body: {caller}"
        );
    }
    let omissions = collect_omission_reasons(&json_a);
    assert!(
        omissions
            .iter()
            .any(|(oid, reason)| oid == &helper_id && reason == "summarized_contract_only"),
        "expected summarized_contract_only for callee {helper_id}, got {omissions:?}"
    );

    // 2. `Edit` goal also includes callers when budget allows.
    let pkg_edit = get_context(
        &snap,
        &ContextRequest {
            entity: target_id.clone(),
            goal: ContextGoal::Edit,
            budget_bytes: Some(16_384),
            continuation: None,
        },
    )
    .expect("edit context");
    let edit_ids = included_ids(&serde_json::to_value(&pkg_edit).unwrap());
    assert!(edit_ids.contains(&caller_a_id));
    assert!(edit_ids.contains(&caller_b_id));

    // 3. Tight budget: even target does not fit -> truncated, blocked, target budget_exceeded,
    // continuation Some.
    let pkg_tiny = get_context(
        &snap,
        &ContextRequest {
            entity: target_id.clone(),
            goal: ContextGoal::Verify,
            budget_bytes: Some(16),
            continuation: None,
        },
    )
    .expect("tiny context");
    let tiny_json = serde_json::to_value(&pkg_tiny).unwrap();
    assert!(pkg_tiny.truncated, "{tiny_json}");
    assert!(pkg_tiny.blocked, "{tiny_json}");
    assert!(pkg_tiny.continuation.is_some(), "{tiny_json}");
    let tiny_omissions = collect_omission_reasons(&tiny_json);
    assert!(
        tiny_omissions
            .iter()
            .any(|(oid, reason)| oid == &target_id && reason == "budget_exceeded"),
        "tiny budget must omit target with budget_exceeded: {tiny_omissions:?}"
    );

    // 4. Medium budget fitting target alone (not required TypeDefs/callee summary):
    // blocked == true, truncated == true, continuation == Some.
    let target_desc = serde_json::to_vec(&describe_entity(&snap, &target_id).unwrap()).unwrap();
    let target_only_budget = target_desc.len() + 64;
    let pkg_med = get_context(
        &snap,
        &ContextRequest {
            entity: target_id.clone(),
            goal: ContextGoal::Verify,
            budget_bytes: Some(target_only_budget),
            continuation: None,
        },
    )
    .expect("medium context");
    let med_json = serde_json::to_value(&pkg_med).unwrap();
    assert!(pkg_med.truncated, "{med_json}");
    assert!(pkg_med.blocked, "{med_json}");
    assert!(pkg_med.continuation.is_some(), "{med_json}");
    let med_omissions = collect_omission_reasons(&med_json);
    assert!(
        med_omissions.iter().any(|(_, r)| r == "budget_exceeded"),
        "medium budget must record budget_exceeded omissions: {med_omissions:?}"
    );

    // 5. Paging via continuation deterministically visits all remaining items without silent drops
    // and terminates with continuation: None.
    let mut visited = BTreeSet::new();
    let mut token = None;
    let mut pages = 0usize;
    loop {
        let page = get_context(
            &snap,
            &ContextRequest {
                entity: target_id.clone(),
                goal: ContextGoal::Verify,
                budget_bytes: Some(target_only_budget),
                continuation: token.clone(),
            },
        )
        .unwrap_or_else(|d| panic!("page {pages} failed with token {token:?}: {d:?}"));
        let page_json = serde_json::to_value(&page).unwrap();
        visited.extend(included_ids(&page_json));
        pages += 1;
        assert!(
            pages <= 20,
            "continuation paging must terminate without looping"
        );
        match page.continuation {
            Some(next) => {
                assert_ne!(
                    Some(next.as_str()),
                    token.as_deref(),
                    "continuation token must advance"
                );
                token = Some(next);
            }
            None => break,
        }
    }
    assert!(
        pages >= 2,
        "expected multiple pages at budget {target_only_budget}"
    );
    for expected in [
        &target_id,
        &adc_id,
        &offset_id,
        &helper_id,
        &caller_a_id,
        &caller_b_id,
    ] {
        assert!(
            visited.contains(expected),
            "paged context silently dropped {expected}; visited {visited:?}"
        );
    }

    // 6. Malformed continuation token returns diagnostic error.
    let bad_tok = get_context(
        &snap,
        &ContextRequest {
            entity: target_id,
            goal: ContextGoal::Inspect,
            budget_bytes: Some(4096),
            continuation: Some("not-a-valid-token!!!".into()),
        },
    )
    .expect_err("invalid continuation must fail");
    assert!(!bad_tok.code.is_empty());

    // 7. Unknown target returns diagnostic error.
    let bad_entity = get_context(
        &snap,
        &ContextRequest {
            entity: "missing_target".into(),
            goal: ContextGoal::Inspect,
            budget_bytes: Some(4096),
            continuation: None,
        },
    )
    .expect_err("unknown target must fail");
    assert_eq!(bad_entity.code, "unknown_reference");
}
