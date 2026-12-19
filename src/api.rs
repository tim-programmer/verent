//! Closed `api_version: 1` JSON envelope for semantic queries, context, impact, and edits (M5).

use crate::edit::{analyze_impact, apply_edits, EditOp};
use crate::model::{Diagnostic, EdgeKind};
use crate::query::{
    describe_entity, entity_kind, get_context, list_symbols, query_dependencies, ContextGoal,
    ContextRequest, Direction, ListSymbolsFilter,
};
use crate::snapshot::{Snapshot, MAX_JSON_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const API_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiRequest {
    pub api_version: u32,
    pub op: String,
    pub snapshot: String,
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

    if request.snapshot != snap_hash {
        return ApiResponse::err(
            snap_hash,
            entity_echo,
            Diagnostic::new(
                "stale_snapshot",
                "/snapshot",
                format!(
                    "request snapshot {} does not match loaded snapshot {snap_hash}",
                    request.snapshot
                ),
                None,
            ),
        );
    }

    match dispatch(snapshot, obj, request) {
        Ok((entity, result)) => ApiResponse::ok(snap_hash, entity, result),
        Err(diag) => ApiResponse::err(snap_hash, entity_echo, diag),
    }
}

fn dispatch(
    snapshot: &Snapshot,
    obj: &Map<String, Value>,
    req: ApiRequest,
) -> Result<(Option<String>, Value), Diagnostic> {
    match req.op.as_str() {
        "list_symbols" => {
            check_allowed_fields(obj, &["filter"])?;
            let filter = req.filter.unwrap_or_default();
            let symbols = list_symbols(snapshot, &filter);
            Ok((None, serde_json::json!({ "symbols": symbols })))
        }
        "describe" => {
            check_allowed_fields(obj, &["entity"])?;
            let entity = require_field(req.entity, "/entity", "missing entity ID")?;
            let record = describe_entity(snapshot, &entity)?;
            let kind = entity_kind(snapshot, &entity).expect("described entity kind");
            let revision = snapshot
                .revision(&entity)
                .expect("described entity revision");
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
        "dependencies" => {
            check_allowed_fields(obj, &["entity", "direction", "classes"])?;
            let entity = require_field(req.entity, "/entity", "missing entity ID")?;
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
            check_allowed_fields(obj, &["entity", "goal", "budget_bytes", "continuation"])?;
            let entity = require_field(req.entity, "/entity", "missing entity ID")?;
            let goal = require_field(req.goal, "/goal", "missing goal")?;
            let package = get_context(
                snapshot,
                &ContextRequest {
                    entity: entity.clone(),
                    goal,
                    budget_bytes: req.budget_bytes,
                    continuation: req.continuation,
                },
            )?;
            let value = serde_json::to_value(package)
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
    }
}
