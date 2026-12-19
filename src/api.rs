//! Closed `api_version: 1` JSON envelope for semantic queries, context, impact, and edits (M5).

use crate::edit::{analyze_impact, apply_edits, EditOp};
use crate::model::{Diagnostic, EdgeKind};
use crate::query::{
    describe_entity, entity_kind, get_context, get_context_compact, list_symbols,
    query_dependencies, ContextGoal, ContextRequest, Direction, ListSymbolsFilter,
};
use crate::snapshot::{Snapshot, MAX_JSON_BYTES};
use crate::text::render_entity_vrn;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const API_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiRequest {
    pub api_version: u32,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<ListSymbolsFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classes: Option<Vec<EdgeKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<ContextGoal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operations: Option<Vec<EditOp>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiResponse {
    pub api_version: u32,
    pub snapshot: String,
    pub entity: Option<String>,
    pub result: Option<Value>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ApiResponse {
    fn ok(snapshot: &str, entity: Option<String>, result: Value) -> Self {
        Self {
            api_version: API_VERSION,
            snapshot: snapshot.to_owned(),
            entity,
            result: Some(result),
            diagnostics: Vec::new(),
        }
    }

    fn err(snapshot: &str, entity: Option<String>, diagnostic: Diagnostic) -> Self {
        Self {
            api_version: API_VERSION,
            snapshot: snapshot.to_owned(),
            entity,
            result: None,
            diagnostics: vec![diagnostic],
        }
    }
}

pub fn handle_api_json(snapshot: &Snapshot, bytes: &[u8]) -> ApiResponse {
    let snap_hash = snapshot.hash();
    if bytes.len() > MAX_JSON_BYTES {
        return ApiResponse::err(
            snap_hash,
            None,
            Diagnostic::new("resource_limit", "/", "API request exceeds 8 MiB", None),
        );
    }

    let wire: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(err) => {
            return ApiResponse::err(
                snap_hash,
                None,
                Diagnostic::new("decode", "/", err.to_string(), None),
            )
        }
    };
    let Value::Object(obj) = &wire else {
        return ApiResponse::err(
            snap_hash,
            None,
            Diagnostic::new("decode", "/", "API request must be a JSON object", None),
        );
    };

    let request: ApiRequest = match serde_json::from_slice(bytes) {
        Ok(req) => req,
        Err(err) => {
            return ApiResponse::err(
                snap_hash,
                None,
                Diagnostic::new("decode", "/", err.to_string(), None),
            )
        }
    };

    let entity_echo = request.entity.clone();

    if request.api_version != API_VERSION {
        return ApiResponse::err(
            snap_hash,
            entity_echo,
            Diagnostic::new(
                "schema",
                "/api_version",
                format!(
                    "unsupported api_version {}; expected {API_VERSION}",
                    request.api_version
                ),
                None,
            ),
        );
    }

    match &request.snapshot {
        Some(provided) if provided != snap_hash => {
            return ApiResponse::err(
                snap_hash,
                entity_echo,
                Diagnostic::new(
                    "stale_snapshot",
                    "/snapshot",
                    format!(
                        "request snapshot {provided} does not match loaded snapshot {snap_hash}"
                    ),
                    None,
                ),
            );
        }
        None if matches!(request.op.as_str(), "impact" | "apply") => {
            return ApiResponse::err(
                snap_hash,
                entity_echo,
                Diagnostic::new(
                    "stale_snapshot",
                    "/snapshot",
                    "snapshot hash is required for impact and apply operations",
                    None,
                ),
            );
        }
        _ => {}
    }

    match dispatch(snapshot, obj, request) {
        Ok((entity, result)) => ApiResponse::ok(snap_hash, entity, result),
        Err(diag) => ApiResponse::err(snap_hash, entity_echo, diag),
    }
}

pub fn schema_json() -> Value {
    serde_json::json!({
        "api_version": API_VERSION,
        "ops": {
            "schema": {
                "read_only": true,
                "snapshot_required": false,
                "required_fields": [],
                "optional_fields": ["snapshot"]
            },
            "list_symbols": {
                "read_only": true,
                "snapshot_required": false,
                "required_fields": [],
                "optional_fields": ["snapshot", "filter"]
            },
            "describe": {
                "read_only": true,
                "snapshot_required": false,
                "required_fields": ["entity"],
                "optional_fields": ["snapshot", "format"],
                "notes": "entity accepts logical ID or MODULE.MEMBER; format: \"json\" (default) or \"compact\""
            },
            "dependencies": {
                "read_only": true,
                "snapshot_required": false,
                "required_fields": ["entity", "direction"],
                "optional_fields": ["snapshot", "classes"]
            },
            "get_context": {
                "read_only": true,
                "snapshot_required": false,
                "required_fields": ["entity", "goal"],
                "optional_fields": ["snapshot", "budget_bytes", "continuation", "format"],
                "notes": "goal: \"inspect\" | \"edit\" | \"verify\"; format: \"json\" (default) or \"compact\""
            },
            "impact": {
                "read_only": true,
                "snapshot_required": true,
                "required_fields": ["snapshot", "operations"],
                "optional_fields": []
            },
            "apply": {
                "read_only": false,
                "snapshot_required": true,
                "required_fields": ["snapshot", "operations"],
                "optional_fields": []
            }
        },
        "edit_ops": {
            "replace_body_vrn": {
                "op": "replace_body_vrn",
                "entity": "<fn_id>",
                "expected_entity_revision": "<64-hex>",
                "body_vrn": "return (widen<u32>(sample) * 3300u32) / 4095u32;"
            },
            "replace_contracts_vrn": {
                "op": "replace_contracts_vrn",
                "entity": "<fn_id>",
                "expected_entity_revision": "<64-hex>",
                "requires_vrn": [],
                "ensures_vrn": ["result <= 3300u32", "(sample == 0u16) ==> (result == 0u32)"]
            },
            "rename": {
                "op": "rename",
                "entity": "<id>",
                "expected_entity_revision": "<64-hex>",
                "new_name": "<name>"
            },
            "create_module": { "op": "create_module", "id": "<id>", "name": "<name>", "imports": [] },
            "create_type": { "op": "create_type", "id": "<id>", "module": "<mod_id>", "name": "<name>", "repr": "u16", "bounds": { "min": "0", "max": "4095" } },
            "create_function": { "op": "create_function", "id": "<id>", "module": "<mod_id>", "name": "<name>", "params": [], "result": { "primitive": "u32" }, "body": [], "requires": [], "ensures": [] },
            "replace_body": { "op": "replace_body", "entity": "<fn_id>", "expected_entity_revision": "<64-hex>", "body": "<Vec<Stmt>>" },
            "replace_contracts": { "op": "replace_contracts", "entity": "<fn_id>", "expected_entity_revision": "<64-hex>", "requires": "<Vec<Pred>>", "ensures": "<Vec<Pred>>" },
            "update_signature": { "op": "update_signature", "entity": "<fn_id>", "expected_entity_revision": "<64-hex>", "params": "<Vec<Binding>>", "result": "<TypeRef>" },
            "update_bounds": { "op": "update_bounds", "entity": "<type_id>", "expected_entity_revision": "<64-hex>", "bounds": "{min,max} | null" },
            "add_import": { "op": "add_import", "module": "<mod_id>", "expected_entity_revision": "<64-hex>", "target_module": "<mod_id>" },
            "remove_entity": { "op": "remove_entity", "entity": "<id>", "expected_entity_revision": "<64-hex>" }
        },
        "expr_variants": [
            "read",
            "int",
            "bool",
            "unit",
            "binary",
            "call",
            "if",
            "widen",
            "convert",
            "array_lit",
            "index",
            "record_lit",
            "field",
            "variant",
            "match"
        ],
        "stmt_variants": ["let", "return", "for_range"],
        "pred_variants": ["param", "result", "int", "bool", "unit", "not", "implies", "binary", "widen"],
        "ops_binary": ["add", "sub", "mul", "div", "eq", "lt", "and", "or"],
        "primitives": ["u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "bool", "unit"],
        "vrn_syntax": {
            "conversions": "widen<u32>(x), convert<u8>(x)",
            "conditional": "if cond { then_expr } else { else_expr }",
            "contracts": "requires <pred>, ensures <pred> (contextual result in ensures)",
            "predicate_ops": "!p, a != b, a <= b, a > b, a >= b, p ==> q (right-assoc)",
            "cli_run_args": "unsuffixed decimal (e.g. 4095), true, false, ()",
            "l1_syntax": "record { f: T }, array<T, N>, enum { V, W(T) }, Type::Var(x), [a, b], x[i], match e { V => ... }, for i: u32 in 0..n acc s: T = init invariant pred { step }"
        }
    })
}

fn resolve_entity_ref(snapshot: &Snapshot, raw: &str) -> String {
    if entity_kind(snapshot, raw).is_some() {
        return raw.to_owned();
    }
    if let Some((module, member)) = raw.split_once('.') {
        if !module.is_empty() && !member.is_empty() && !member.contains('.') {
            if let Some(id) = snapshot.resolve(module, member) {
                return id.to_owned();
            }
        }
    }
    raw.to_owned()
}

fn is_compact_format(format: Option<&str>) -> Result<bool, Diagnostic> {
    match format {
        None | Some("json") => Ok(false),
        Some("compact") => Ok(true),
        Some(other) => Err(Diagnostic::new(
            "invalid_request",
            "/format",
            format!("unsupported format {other:?}; expected \"json\" or \"compact\""),
            None,
        )),
    }
}

fn dispatch(
    snapshot: &Snapshot,
    obj: &Map<String, Value>,
    req: ApiRequest,
) -> Result<(Option<String>, Value), Diagnostic> {
    match req.op.as_str() {
        "schema" => {
            check_allowed_fields(obj, &[])?;
            Ok((None, schema_json()))
        }
        "list_symbols" => {
            check_allowed_fields(obj, &["filter"])?;
            let filter = req.filter.unwrap_or_default();
            let symbols = list_symbols(snapshot, &filter);
            Ok((None, serde_json::json!({ "symbols": symbols })))
        }
        "describe" => {
            check_allowed_fields(obj, &["entity", "format"])?;
            let compact = is_compact_format(req.format.as_deref())?;
            let raw_entity = require_field(req.entity, "/entity", "missing entity ID")?;
            let entity = resolve_entity_ref(snapshot, &raw_entity);
            let record = describe_entity(snapshot, &entity)?;
            let kind = entity_kind(snapshot, &entity).expect("described entity kind");
            let revision = snapshot
                .revision(&entity)
                .expect("described entity revision");
            if compact {
                let vrn = render_entity_vrn(snapshot, &entity).expect("rendered entity");
                Ok((
                    Some(entity.clone()),
                    serde_json::json!({
                        "id": entity,
                        "kind": kind,
                        "revision": revision,
                        "vrn": vrn,
                    }),
                ))
            } else {
                Ok((
                    Some(entity.clone()),
                    serde_json::json!({
                        "id": entity,
                        "kind": kind,
                        "revision": revision,
                        "record": record,
                    }),
                ))
            }
        }
        "dependencies" => {
            check_allowed_fields(obj, &["entity", "direction", "classes"])?;
            let raw_entity = require_field(req.entity, "/entity", "missing entity ID")?;
            let entity = resolve_entity_ref(snapshot, &raw_entity);
            let direction = require_field(req.direction, "/direction", "missing direction")?;
            let edges = query_dependencies(snapshot, &entity, direction, req.classes.as_deref())?;
            Ok((
                Some(entity.clone()),
                serde_json::json!({
                    "entity": entity,
                    "direction": direction,
                    "edges": edges,
                }),
            ))
        }
        "get_context" => {
            check_allowed_fields(
                obj,
                &["entity", "goal", "budget_bytes", "continuation", "format"],
            )?;
            let compact = is_compact_format(req.format.as_deref())?;
            let raw_entity = require_field(req.entity, "/entity", "missing entity ID")?;
            let entity = resolve_entity_ref(snapshot, &raw_entity);
            let goal = require_field(req.goal, "/goal", "missing goal")?;
            let ctx_req = ContextRequest {
                entity: entity.clone(),
                goal,
                budget_bytes: req.budget_bytes,
                continuation: req.continuation,
            };
            let value = if compact {
                serde_json::to_value(get_context_compact(snapshot, &ctx_req)?)
            } else {
                serde_json::to_value(get_context(snapshot, &ctx_req)?)
            }
            .map_err(|e| Diagnostic::new("encode", "/", e.to_string(), None))?;
            Ok((Some(entity), value))
        }
        "impact" => {
            check_allowed_fields(obj, &["operations"])?;
            let operations = require_field(req.operations, "/operations", "missing operations")?;
            let report = analyze_impact(snapshot, &operations)?;
            let value = serde_json::to_value(report)
                .map_err(|e| Diagnostic::new("encode", "/", e.to_string(), None))?;
            Ok((None, value))
        }
        "apply" => {
            check_allowed_fields(obj, &["operations"])?;
            let operations = require_field(req.operations, "/operations", "missing operations")?;
            let candidate = apply_edits(snapshot, &operations)?;
            Ok((
                None,
                serde_json::json!({
                    "candidate_snapshot_hash": candidate.hash(),
                    "candidate_program": candidate.program(),
                }),
            ))
        }
        other => Err(Diagnostic::new(
            "invalid_request",
            "/op",
            format!("unknown API operation {other:?}"),
            None,
        )),
    }
}

fn check_allowed_fields(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), Diagnostic> {
    for key in obj.keys() {
        if !matches!(key.as_str(), "api_version" | "op" | "snapshot")
            && !allowed.contains(&key.as_str())
        {
            return Err(Diagnostic::new(
                "decode",
                &format!("/{key}"),
                format!("unexpected field {key:?} for operation"),
                None,
            ));
        }
    }
    Ok(())
}

fn require_field<T>(val: Option<T>, path: &str, msg: &str) -> Result<T, Diagnostic> {
    val.ok_or_else(|| Diagnostic::new("invalid_request", path, msg, None))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperationsWrapper {
    operations: Vec<EditOp>,
}

pub fn parse_operations_json(bytes: &[u8]) -> Result<Vec<EditOp>, Diagnostic> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(Diagnostic::new(
            "resource_limit",
            "/",
            "operations JSON exceeds 8 MiB",
            None,
        ));
    }
    let wire: Value = serde_json::from_slice(bytes)
        .map_err(|e| Diagnostic::new("decode", "/", e.to_string(), None))?;
    match wire {
        Value::Array(_) => serde_json::from_slice::<Vec<EditOp>>(bytes)
            .map_err(|e| Diagnostic::new("decode", "/", e.to_string(), None)),
        Value::Object(_) => serde_json::from_slice::<OperationsWrapper>(bytes)
            .map(|w| w.operations)
            .map_err(|e| Diagnostic::new("decode", "/", e.to_string(), None)),
        _ => Err(Diagnostic::new(
            "decode",
            "/",
            "operations input must be a JSON array or {\"operations\":[...]} object",
            None,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn api_envelope_handles_all_ops_and_rejects_bad_requests() {
        let snap = import_source("module m; fn f(x: u16) -> u16 { return x; }", None).unwrap();
        let fn_id = snap.resolve("m", "f").unwrap();
        let fn_rev = snap.revision(fn_id).unwrap();

        // list_symbols
        let req = serde_json::json!({
            "api_version": 1,
            "op": "list_symbols",
            "snapshot": snap.hash(),
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());
        assert_eq!(resp.result.unwrap()["symbols"].as_array().unwrap().len(), 2);

        // describe
        let req = serde_json::json!({
            "api_version": 1,
            "op": "describe",
            "snapshot": snap.hash(),
            "entity": fn_id,
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());
        assert_eq!(resp.entity.as_deref(), Some(fn_id));

        // dependencies
        let req = serde_json::json!({
            "api_version": 1,
            "op": "dependencies",
            "snapshot": snap.hash(),
            "entity": fn_id,
            "direction": "outgoing",
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());

        // get_context
        let req = serde_json::json!({
            "api_version": 1,
            "op": "get_context",
            "snapshot": snap.hash(),
            "entity": fn_id,
            "goal": "edit",
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());

        // impact + apply
        let ops = serde_json::json!([
            {
                "op": "rename",
                "entity": fn_id,
                "expected_entity_revision": fn_rev,
                "new_name": "g"
            }
        ]);
        let req = serde_json::json!({
            "api_version": 1,
            "op": "impact",
            "snapshot": snap.hash(),
            "operations": ops,
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());

        let req = serde_json::json!({
            "api_version": 1,
            "op": "apply",
            "snapshot": snap.hash(),
            "operations": ops,
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());
        assert_ne!(
            resp.result.unwrap()["candidate_snapshot_hash"]
                .as_str()
                .unwrap(),
            snap.hash()
        );

        // Wrong api_version
        let bad_ver = serde_json::json!({
            "api_version": 2,
            "op": "list_symbols",
            "snapshot": snap.hash(),
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&bad_ver).unwrap());
        assert!(resp.result.is_none());
        assert_eq!(resp.diagnostics[0].code, "schema");

        // Stale snapshot
        let bad_snap = serde_json::json!({
            "api_version": 1,
            "op": "list_symbols",
            "snapshot": "0".repeat(64),
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&bad_snap).unwrap());
        assert!(resp.result.is_none());
        assert_eq!(resp.diagnostics[0].code, "stale_snapshot");

        // Duplicate key
        let dup = format!(
            r#"{{"api_version":1,"api_version":1,"op":"list_symbols","snapshot":"{}"}}"#,
            snap.hash()
        );
        let resp = handle_api_json(&snap, dup.as_bytes());
        assert!(resp.result.is_none());
        assert_eq!(resp.diagnostics[0].code, "decode");

        // Trailing data
        let trail = format!(
            r#"{{"api_version":1,"op":"list_symbols","snapshot":"{}"}} trailing"#,
            snap.hash()
        );
        let resp = handle_api_json(&snap, trail.as_bytes());
        assert!(resp.result.is_none());
        assert_eq!(resp.diagnostics[0].code, "decode");

        // M7.1 ergonomics: read-only ops allow omitted snapshot & MODULE.MEMBER entity,
        // support format: "compact", and expose op: "schema".
        let req = serde_json::json!({ "api_version": 1, "op": "schema" });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());
        assert!(resp.result.unwrap()["edit_ops"]["replace_body_vrn"].is_object());

        let req = serde_json::json!({
            "api_version": 1,
            "op": "describe",
            "entity": "m.f",
            "format": "compact"
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());
        assert_eq!(resp.entity.as_deref(), Some(fn_id));
        assert!(resp.result.unwrap()["vrn"]
            .as_str()
            .unwrap()
            .contains("fn f("));

        let req = serde_json::json!({
            "api_version": 1,
            "op": "get_context",
            "entity": "m.f",
            "goal": "edit",
            "format": "compact"
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert!(resp.diagnostics.is_empty());
        assert!(resp.result.unwrap()["target_vrn"].is_string());

        // Mutating ops still require snapshot hash
        let req = serde_json::json!({
            "api_version": 1,
            "op": "apply",
            "operations": []
        });
        let resp = handle_api_json(&snap, &serde_json::to_vec(&req).unwrap());
        assert_eq!(resp.diagnostics[0].code, "stale_snapshot");
    }
}
