use crate::check::{self, Indexes};
use crate::model::*;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Write};

/// Maximum size in bytes of an input document or canonical snapshot.
pub const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of expression nodes on one root-to-leaf path.
pub const MAX_EXPRESSION_DEPTH: usize = 32;

/// Immutable, validated semantic content and its derived indexes.
#[derive(Debug)]
pub struct Snapshot {
    program: Program,
    canonical: Vec<u8>,
    hash: String,
    revisions: BTreeMap<String, String>,
    indexes: Indexes,
}

impl Snapshot {
    /// Validate a detached program and take ownership of the normalized data.
    pub fn accept(mut program: Program) -> Result<Self, Diagnostic> {
        check_depth(&mut program)?;
        // Validate submitted order so diagnostic paths identify the original
        // candidate. First enforce the byte budget since sorting cannot affect
        // the encoded size.
        encode(&program)?;
        let indexes = check::validate(&program)?;
        program.modules.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        program.types.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        program.functions.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        for module in &mut program.modules {
            module.imports.sort_unstable();
        }

        let canonical = encode(&program)?;
        let hash = digest("snapshot", program.schema, &canonical);
        let mut revisions = BTreeMap::new();
        for module in &program.modules {
            revisions.insert(
                module.id.clone(),
                digest("module", module.schema, &encode(module)?),
            );
        }
        for ty in &program.types {
            revisions.insert(ty.id.clone(), digest("type", ty.schema, &encode(ty)?));
        }
        for function in &program.functions {
            revisions.insert(
                function.id.clone(),
                digest("function", function.schema, &encode(function)?),
            );
        }
        Ok(Self {
            program,
            canonical,
            hash,
            revisions,
            indexes,
        })
    }

    /// Decode the closed version 1 JSON grammar and pass the same validation
    /// used for program construction. Formatting is insignificant.
    pub fn from_json(bytes: &[u8]) -> Result<Self, Diagnostic> {
        if bytes.len() > MAX_JSON_BYTES {
            return Err(resource_limit("input JSON exceeds 8 MiB"));
        }
        let wire: Value = serde_json::from_slice(bytes).map_err(decode_error)?;
        // Bound expression recursion before typed deserialization. serde_json
        // separately bounds overall JSON nesting, including malformed shapes.
        check_wire_depth(&wire)?;
        let mut program: Program = serde_json::from_slice(bytes).map_err(decode_error)?;
        check_depth(&mut program)?;
        // Derived Deserialize can accept alternate representations (including
        // arrays for structs and objects for unit variants). Inspect the value
        // against its intended wire shape. Decode from the original bytes above
        // so duplicate fields cannot be hidden by Value's map representation.
        let expected = serde_json::to_value(&program).map_err(decode_error)?;
        if wire != expected {
            return Err(Diagnostic::new(
                "decode",
                "/",
                "JSON does not match the closed version 1 record and variant shapes",
                None,
            ));
        }
        Self::accept(program)
    }

    /// Inspect accepted records by shared reference. Editing requires cloning
    /// the detached program and accepting a new snapshot.
    ///
    /// ```compile_fail
    /// use verent::Snapshot;
    /// fn edit_accepted(snapshot: &mut Snapshot) {
    ///     snapshot.program().modules.clear();
    /// }
    /// ```
    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn canonical_json(&self) -> Vec<u8> {
        self.canonical.clone()
    }

    pub fn hash(&self) -> &str {
        &self.hash
    }

    pub fn revision(&self, id: &str) -> Option<&str> {
        self.revisions.get(id).map(String::as_str)
    }

    pub fn resolve(&self, module_name: &str, member_name: &str) -> Option<&str> {
        self.indexes
            .names
            .get(module_name)?
            .get(member_name)
            .map(String::as_str)
    }

    pub fn dependencies(&self, id: &str) -> Vec<Edge> {
        self.indexes.forward.get(id).cloned().unwrap_or_default()
    }

    pub fn dependents(&self, id: &str) -> Vec<Edge> {
        self.indexes.reverse.get(id).cloned().unwrap_or_default()
    }
}

fn digest(kind: &str, schema: u32, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(format!("verent:{kind}:{schema}\0").as_bytes());
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}

fn decode_error(error: serde_json::Error) -> Diagnostic {
    Diagnostic::new("decode", "/", error.to_string(), None)
}

fn resource_limit(message: &str) -> Diagnostic {
    Diagnostic::new("resource_limit", "/", message, None)
}

struct LimitedBytes(Vec<u8>);

impl Write for LimitedBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_JSON_BYTES - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "canonical JSON exceeds 8 MiB",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(record: &impl Serialize) -> Result<Vec<u8>, Diagnostic> {
    let mut output = LimitedBytes(Vec::new());
    serde_json::to_writer(&mut output, record).map_err(|error| {
        if error.is_io() {
            resource_limit("canonical JSON exceeds 8 MiB")
        } else {
            Diagnostic::new("encode", "/", error.to_string(), None)
        }
    })?;
    Ok(output.0)
}

fn check_wire_depth(wire: &Value) -> Result<(), Diagnostic> {
    let mut stack = vec![(wire, 0)];
    while let Some((value, depth)) = stack.pop() {
        match value {
            Value::Object(fields) => {
                // These variants account for every recursive
                // expression nesting site, irrespective of other wire shapes.
                let depth = depth
                    + usize::from(
                        [
                            "binary",
                            "call",
                            "if",
                            "widen",
                            "convert",
                            "not",
                            "implies",
                            "array_lit",
                            "index",
                            "record_lit",
                            "field",
                            "variant",
                            "match",
                        ]
                        .iter()
                        .any(|&key| fields.contains_key(key)),
                    );
                if depth > MAX_EXPRESSION_DEPTH {
                    return Err(resource_limit("expression nesting exceeds 32 nodes"));
                }
                stack.extend(fields.values().map(|value| (value, depth)));
            }
            Value::Array(elements) => stack.extend(elements.iter().map(|value| (value, depth))),
            _ => {}
        }
    }
    Ok(())
}

fn check_depth(program: &mut Program) -> Result<(), Diagnostic> {
    if let Some(id) = over_depth(program) {
        // Detached Rust values may have arbitrarily deep trees. Reject them
        // before recursive serialization/checking and dismantle iteratively
        // so dropping such a rejected value cannot overflow the call stack.
        drain_expressions(program);
        return Err(Diagnostic::new(
            "resource_limit",
            "/functions",
            "expression nesting exceeds 32 nodes",
            Some(&id),
        ));
    }
    Ok(())
}

fn pred_over_depth(pred: &Pred) -> bool {
    let mut stack = vec![(pred, 1)];
    while let Some((pred, depth)) = stack.pop() {
        if depth > MAX_EXPRESSION_DEPTH {
            return true;
        }
        match pred {
            Pred::Not(inner) => stack.push((inner, depth + 1)),
            Pred::Implies { left, right } | Pred::Binary { left, right, .. } => {
                stack.push((left, depth + 1));
                stack.push((right, depth + 1));
            }
            Pred::Widen { value, .. } => stack.push((value, depth + 1)),
            Pred::Param(_) | Pred::Result | Pred::Int { .. } | Pred::Bool(_) | Pred::Unit => {}
        }
    }
    false
}

fn expr_over_depth(root: &Expr) -> bool {
    let mut stack = vec![(root, 1)];
    while let Some((expr, depth)) = stack.pop() {
        if depth > MAX_EXPRESSION_DEPTH {
            return true;
        }
        match expr {
            Expr::Binary { left, right, .. } => {
                stack.push((left, depth + 1));
                stack.push((right, depth + 1));
            }
            Expr::Call { args, .. } => stack.extend(args.iter().map(|arg| (arg, depth + 1))),
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                stack.push((condition, depth + 1));
                stack.push((then_branch, depth + 1));
                stack.push((else_branch, depth + 1));
            }
            Expr::Widen { value, .. } | Expr::Convert { value, .. } => {
                stack.push((value, depth + 1))
            }
            Expr::ArrayLit { items, .. } => {
                stack.extend(items.iter().map(|item| (item, depth + 1)))
            }
            Expr::Index { array, index } => {
                stack.push((array, depth + 1));
                stack.push((index, depth + 1));
            }
            Expr::RecordLit { fields, .. } => {
                stack.extend(fields.iter().map(|f| (&f.value, depth + 1)))
            }
            Expr::Field { record, .. } => stack.push((record, depth + 1)),
            Expr::Variant {
                payload: Some(payload),
                ..
            } => stack.push((payload, depth + 1)),
            Expr::Match { scrutinee, arms } => {
                stack.push((scrutinee, depth + 1));
                stack.extend(arms.iter().map(|arm| (arm.body.as_ref(), depth + 1)));
            }
            Expr::Read(_)
            | Expr::Int { .. }
            | Expr::Bool(_)
            | Expr::Unit
            | Expr::Variant { payload: None, .. } => {}
        }
    }
    false
}

fn over_depth(program: &Program) -> Option<String> {
    for function in &program.functions {
        if function.requires.iter().any(pred_over_depth)
            || function.ensures.iter().any(pred_over_depth)
        {
            return Some(function.id.clone());
        }
        for stmt in &function.body {
            let over = match stmt {
                Stmt::Let { value, .. } | Stmt::Return(value) => expr_over_depth(value),
                Stmt::ForRange {
                    start,
                    end,
                    init,
                    invariant,
                    step,
                    ..
                } => {
                    expr_over_depth(start)
                        || expr_over_depth(end)
                        || expr_over_depth(init)
                        || expr_over_depth(step)
                        || invariant.as_ref().is_some_and(pred_over_depth)
                }
            };
            if over {
                return Some(function.id.clone());
            }
        }
    }
    None
}

fn drain_preds(preds: Vec<Pred>) {
    let mut stack = preds;
    while let Some(pred) = stack.pop() {
        match pred {
            Pred::Not(inner) => stack.push(*inner),
            Pred::Implies { left, right } | Pred::Binary { left, right, .. } => {
                stack.push(*left);
                stack.push(*right);
            }
            Pred::Widen { value, .. } => stack.push(*value),
            Pred::Param(_) | Pred::Result | Pred::Int { .. } | Pred::Bool(_) | Pred::Unit => {}
        }
    }
}

fn drain_expressions(program: &mut Program) {
    let mut stack = Vec::new();
    for function in &mut program.functions {
        drain_preds(std::mem::take(&mut function.requires));
        drain_preds(std::mem::take(&mut function.ensures));
        for stmt in std::mem::take(&mut function.body) {
            match stmt {
                Stmt::Let { value, .. } | Stmt::Return(value) => stack.push(value),
                Stmt::ForRange {
                    start,
                    end,
                    init,
                    invariant,
                    step,
                    ..
                } => {
                    stack.push(start);
                    stack.push(end);
                    stack.push(init);
                    stack.push(step);
                    if let Some(inv) = invariant {
                        drain_preds(vec![inv]);
                    }
                }
            }
            while let Some(expr) = stack.pop() {
                match expr {
                    Expr::Binary { left, right, .. } => {
                        stack.push(*left);
                        stack.push(*right);
                    }
                    Expr::Call { args, .. } => stack.extend(args),
                    Expr::If {
                        condition,
                        then_branch,
                        else_branch,
                    } => {
                        stack.push(*condition);
                        stack.push(*then_branch);
                        stack.push(*else_branch);
                    }
                    Expr::Widen { value, .. } | Expr::Convert { value, .. } => stack.push(*value),
                    Expr::ArrayLit { items, .. } => stack.extend(items),
                    Expr::Index { array, index } => {
                        stack.push(*array);
                        stack.push(*index);
                    }
                    Expr::RecordLit { fields, .. } => {
                        stack.extend(fields.into_iter().map(|f| f.value));
                    }
                    Expr::Field { record, .. } => stack.push(*record),
                    Expr::Variant {
                        payload: Some(payload),
                        ..
                    } => stack.push(*payload),
                    Expr::Match { scrutinee, arms } => {
                        stack.push(*scrutinee);
                        stack.extend(arms.into_iter().map(|arm| *arm.body));
                    }
                    Expr::Read(_)
                    | Expr::Int { .. }
                    | Expr::Bool(_)
                    | Expr::Unit
                    | Expr::Variant { payload: None, .. } => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_json_record_shapes() {
        for bytes in [
            br#"[1,[],[],[]]"#.as_slice(),
            br#"{"schema":1,"modules":[],"types":[],"functions":[],"schema":1}"#,
            br#"{"schema":1,"modules":[],"types":[],"functions":[],"trusted":true}"#,
            br#"{"schema":1,"modules":[[1,"m","m",[]]],"types":[],"functions":[]}"#,
        ] {
            assert!(Snapshot::from_json(bytes).is_err());
        }
    }

    fn nested_calls(depth: usize) -> Program {
        let mut expr = Expr::Read("arg".into());
        for _ in 1..depth {
            expr = Expr::Call {
                function: "identity".into(),
                args: vec![expr],
            };
        }
        let ty = TypeRef::Primitive(Primitive::U32);
        Program {
            schema: 1,
            modules: vec![Module {
                schema: 1,
                id: "m".into(),
                name: "m".into(),
                imports: vec![],
            }],
            types: vec![],
            functions: vec![
                Function {
                    schema: 1,
                    id: "identity".into(),
                    module: "m".into(),
                    name: "identity".into(),
                    params: vec![Binding {
                        id: "identity_arg".into(),
                        name: "x".into(),
                        ty: ty.clone(),
                    }],
                    result: ty.clone(),
                    body: vec![Stmt::Return(Expr::Read("identity_arg".into()))],
                    requires: vec![],
                    ensures: vec![],
                },
                Function {
                    schema: 1,
                    id: "nested".into(),
                    module: "m".into(),
                    name: "nested".into(),
                    params: vec![Binding {
                        id: "arg".into(),
                        name: "arg".into(),
                        ty: ty.clone(),
                    }],
                    result: ty,
                    body: vec![Stmt::Return(expr)],
                    requires: vec![],
                    ensures: vec![],
                },
            ],
        }
    }

    #[test]
    fn maximum_depth_calls_round_trip() {
        let snapshot = Snapshot::accept(nested_calls(MAX_EXPRESSION_DEPTH)).unwrap();
        let decoded = Snapshot::from_json(&snapshot.canonical_json()).unwrap();
        assert_eq!(snapshot.hash(), decoded.hash());
        assert_eq!(snapshot.program(), decoded.program());
    }

    #[test]
    fn excessive_expression_depth_rejected() {
        let diagnostic = Snapshot::accept(nested_calls(50_000)).unwrap_err();
        assert_eq!(diagnostic.code, "resource_limit");

        let bytes = serde_json::to_vec(&nested_calls(MAX_EXPRESSION_DEPTH + 1)).unwrap();
        assert!(Snapshot::from_json(&bytes).is_err());

        // Too deep even to be a well-formed JSON wire document.
        let bytes = serde_json::to_vec(&nested_calls(50)).unwrap();
        assert!(Snapshot::from_json(&bytes).is_err());
    }

    fn nested_pred_not(depth: usize) -> Program {
        let mut pred = Pred::Bool(true);
        for _ in 1..depth {
            pred = Pred::Not(Box::new(pred));
        }
        let ty = TypeRef::Primitive(Primitive::Bool);
        Program {
            schema: 3,
            modules: vec![Module {
                schema: 1,
                id: "m".into(),
                name: "m".into(),
                imports: vec![],
            }],
            types: vec![],
            functions: vec![Function {
                schema: 3,
                id: "f".into(),
                module: "m".into(),
                name: "f".into(),
                params: vec![],
                result: ty,
                body: vec![Stmt::Return(Expr::Bool(true))],
                requires: vec![pred],
                ensures: vec![],
            }],
        }
    }

    #[test]
    fn pred_depth_limits_and_closed_wire_empty_arrays() {
        let ok = Snapshot::accept(nested_pred_not(MAX_EXPRESSION_DEPTH)).unwrap();
        assert_eq!(ok.program().schema, 3);
        let round = Snapshot::from_json(&ok.canonical_json()).unwrap();
        assert_eq!(ok.hash(), round.hash());

        let err = Snapshot::accept(nested_pred_not(50_000)).unwrap_err();
        assert_eq!(err.code, "resource_limit");

        let too_deep_json = serde_json::to_vec(&nested_pred_not(MAX_EXPRESSION_DEPTH + 1)).unwrap();
        assert_eq!(
            Snapshot::from_json(&too_deep_json).unwrap_err().code,
            "resource_limit"
        );

        let explicit_empty = br#"{"schema":1,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":1,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[]}]}"#;
        assert_eq!(
            Snapshot::from_json(explicit_empty).unwrap_err().code,
            "decode"
        );
    }
}
