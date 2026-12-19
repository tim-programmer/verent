//! Independent M4 schema-3 contract, validation, keyword, and round-trip tests.
//! Expectations derive strictly from `docs/SPECIFICATION.md` §§2–4, §10–§12 and D020.

use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use verent::{
    export_source, import_source, Binding, Diagnostic, Expr, Function, Module, Op, Pred, Primitive,
    Program, Snapshot, Stmt, TypeDef, TypeRef,
};

const M1_ADD_SNAPSHOT_HASH: &str =
    "7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093";
const M1_ADD_FUNCTION_HASH: &str =
    "88f582293359c4ef3b2f94ee97789a48c77cefe7ffc26d9286ea6621cec057f9";

fn sha256_domain(domain: &[u8], payload: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(payload);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn accept(program: Program) -> Snapshot {
    Snapshot::accept(program).unwrap_or_else(|diag| {
        panic!(
            "valid M4 program rejected: {}",
            serde_json::to_string(&diag).unwrap()
        )
    })
}

fn reject_program(program: Program, label: &str) -> Diagnostic {
    match Snapshot::accept(program) {
        Ok(snapshot) => panic!(
            "expected accept failure for {label}, got {}",
            String::from_utf8_lossy(&snapshot.canonical_json())
        ),
        Err(diag) => diag,
    }
}

fn reject_json(bytes: &[u8], label: &str) -> Diagnostic {
    match Snapshot::from_json(bytes) {
        Ok(snapshot) => panic!(
            "expected JSON decode failure for {label}, got {}",
            String::from_utf8_lossy(&snapshot.canonical_json())
        ),
        Err(diag) => diag,
    }
}

fn reject_source(source: &str, label: &str) -> Diagnostic {
    match import_source(source, None) {
        Ok(snapshot) => panic!(
            "expected source import failure for {label}, got {}",
            String::from_utf8_lossy(&snapshot.canonical_json())
        ),
        Err(diag) => diag,
    }
}

fn module(id: &str, name: &str, imports: &[&str]) -> Module {
    Module {
        schema: 1,
        id: id.into(),
        name: name.into(),
        imports: imports.iter().map(|entry| (*entry).into()).collect(),
    }
}

fn alias(id: &str, module_id: &str, name: &str, repr: Primitive) -> TypeDef {
    TypeDef {
        schema: 1,
        id: id.into(),
        module: module_id.into(),
        name: name.into(),
        repr,
        bounds: None,
        l1: None,
    }
}

fn binding(id: &str, name: &str, ty: TypeRef) -> Binding {
    Binding {
        id: id.into(),
        name: name.into(),
        ty,
    }
}

#[allow(clippy::too_many_arguments)]
fn function(
    schema: u32,
    id: &str,
    module_id: &str,
    name: &str,
    params: Vec<Binding>,
    result: TypeRef,
    body: Vec<Stmt>,
    requires: Vec<Pred>,
    ensures: Vec<Pred>,
) -> Function {
    Function {
        schema,
        id: id.into(),
        module: module_id.into(),
        name: name.into(),
        params,
        result,
        body,
        requires,
        ensures,
    }
}

fn p_int(ty: Primitive, value: &str) -> Pred {
    Pred::Int {
        ty,
        value: value.into(),
    }
}

fn p_bin(op: Op, left: Pred, right: Pred) -> Pred {
    Pred::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn p_not(inner: Pred) -> Pred {
    Pred::Not(Box::new(inner))
}

fn p_implies(left: Pred, right: Pred) -> Pred {
    Pred::Implies {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn p_widen(ty: Primitive, value: Pred) -> Pred {
    Pred::Widen {
        ty,
        value: Box::new(value),
    }
}

fn e_int(ty: Primitive, value: &str) -> Expr {
    Expr::Int {
        ty,
        value: value.into(),
    }
}

fn e_bin(op: Op, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn example_text(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn example_bytes(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name);
    fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn round_trip_snapshot(snapshot: &Snapshot, label: &str) -> (String, Vec<u8>, Snapshot) {
    let (text, manifest) = export_source(snapshot).unwrap_or_else(|diag| {
        panic!(
            "export failed for {label}: {}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    let manifest_json: Json = serde_json::from_slice(&manifest).expect("manifest JSON");
    assert_eq!(
        manifest_json["schema"], 1,
        "manifest schema must remain 1 for {label}"
    );
    let restored = import_source(&text, Some(&manifest)).unwrap_or_else(|diag| {
        panic!(
            "re-import failed for {label}: {}\nsource:\n{text}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    assert_eq!(
        restored.program(),
        snapshot.program(),
        "program mismatch for {label}"
    );
    assert_eq!(
        restored.canonical_json(),
        snapshot.canonical_json(),
        "canonical bytes mismatch for {label}"
    );
    assert_eq!(
        restored.hash(),
        snapshot.hash(),
        "snapshot hash mismatch for {label}"
    );
    for m in &snapshot.program().modules {
        assert_eq!(
            restored.revision(&m.id),
            snapshot.revision(&m.id),
            "module revision mismatch for {label}/{}",
            m.id
        );
    }
    for t in &snapshot.program().types {
        assert_eq!(
            restored.revision(&t.id),
            snapshot.revision(&t.id),
            "type revision mismatch for {label}/{}",
            t.id
        );
    }
    for f in &snapshot.program().functions {
        assert_eq!(
            restored.revision(&f.id),
            snapshot.revision(&f.id),
            "function revision mismatch for {label}/{}",
            f.id
        );
    }
    let decoded = Snapshot::from_json(&snapshot.canonical_json()).unwrap_or_else(|diag| {
        panic!(
            "from_json failed for {label}: {}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    assert_eq!(decoded.canonical_json(), snapshot.canonical_json());
    assert_eq!(decoded.hash(), snapshot.hash());

    let (re_text, re_manifest) = export_source(&restored).expect("re-export");
    assert_eq!(re_text, text, "non-deterministic source export for {label}");
    assert_eq!(
        re_manifest, manifest,
        "non-deterministic manifest export for {label}"
    );
    (text, manifest, restored)
}

fn round_trip_source(source: &str, label: &str) -> (Snapshot, String, Vec<u8>) {
    let first = import_source(source, None).unwrap_or_else(|diag| {
        panic!(
            "standalone import failed for {label}: {}\nsource:\n{source}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    let (text, manifest, restored) = round_trip_snapshot(&first, label);
    let standalone_a = import_source(&text, None).expect("standalone re-import A");
    let standalone_b = import_source(&text, None).expect("standalone re-import B");
    assert_eq!(
        standalone_a.canonical_json(),
        standalone_b.canonical_json(),
        "standalone non-determinism for {label}"
    );
    assert_eq!(
        standalone_a.canonical_json(),
        restored.canonical_json(),
        "standalone vs manifest canonical mismatch for {label}"
    );
    (first, text, manifest)
}

fn extract_raw_objects_in_array<'a>(canonical: &'a str, key: &str) -> Vec<&'a str> {
    let needle = format!("\"{key}\":[");
    let start_arr = canonical
        .find(&needle)
        .unwrap_or_else(|| panic!("missing array {key} in {canonical}"))
        + needle.len();
    let bytes = canonical.as_bytes();
    let mut items = Vec::new();
    let mut i = start_arr;
    let mut in_string = false;
    let mut escape = false;
    let mut obj_start: Option<usize> = None;
    let mut depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    obj_start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    let start = obj_start.take().expect("object start");
                    items.push(&canonical[start..=i]);
                }
            }
            b']' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    items
}

fn assert_function_and_snapshot_hashes(snapshot: &Snapshot, label: &str) {
    let wire = snapshot.canonical_json();
    let wire = std::str::from_utf8(&wire).expect("UTF-8 canonical JSON");
    assert!(!wire.ends_with('\n'), "canonical JSON must omit final LF");
    let root: Json = serde_json::from_str(wire).expect("valid canonical JSON");
    let root_schema = root["schema"].as_u64().expect("root schema");
    let expected_root_domain = format!("verent:snapshot:{root_schema}\0");
    assert_eq!(
        snapshot.hash(),
        sha256_domain(expected_root_domain.as_bytes(), wire.as_bytes()),
        "root domain hash mismatch for {label}"
    );

    for raw_module in extract_raw_objects_in_array(wire, "modules") {
        let module_json: Json = serde_json::from_str(raw_module).unwrap();
        let id = module_json["id"].as_str().expect("module id");
        assert_eq!(
            snapshot.revision(id),
            Some(sha256_domain(b"verent:module:1\0", raw_module.as_bytes()).as_str()),
            "module revision hash mismatch for {label}/{id}"
        );
    }

    for raw_type in extract_raw_objects_in_array(wire, "types") {
        let type_json: Json = serde_json::from_str(raw_type).unwrap();
        let id = type_json["id"].as_str().expect("type id");
        let schema = type_json["schema"].as_u64().expect("type schema");
        let domain = format!("verent:type:{schema}\0");
        assert_eq!(
            snapshot.revision(id),
            Some(sha256_domain(domain.as_bytes(), raw_type.as_bytes()).as_str()),
            "type revision hash mismatch for {label}/{id}"
        );
    }

    for raw_fn in extract_raw_objects_in_array(wire, "functions") {
        let fn_json: Json = serde_json::from_str(raw_fn).unwrap();
        let id = fn_json["id"].as_str().expect("function id");
        let schema = fn_json["schema"].as_u64().expect("function schema");
        let domain = format!("verent:function:{schema}\0");
        assert_eq!(
            snapshot.revision(id),
            Some(sha256_domain(domain.as_bytes(), raw_fn.as_bytes()).as_str()),
            "function revision hash mismatch for {label}/{id}"
        );
    }
}

fn object_keys_in_wire_order(raw: &str) -> Vec<String> {
    assert!(raw.starts_with('{'), "expected object start in {raw}");
    let bytes = raw.as_bytes();
    let mut keys = Vec::new();
    let mut i = 1;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    let mut expect_key = true;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => {
                if depth == 0 && expect_key {
                    let start = i + 1;
                    let mut end = start;
                    while bytes[end] != b'"' {
                        if bytes[end] == b'\\' {
                            end += 1;
                        }
                        end += 1;
                    }
                    keys.push(String::from_utf8(bytes[start..end].to_vec()).unwrap());
                    expect_key = false;
                    i = end + 1;
                    continue;
                }
                in_string = true;
            }
            b'{' | b'[' => depth += 1,
            b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b']' => depth -= 1,
            b',' if depth == 0 => expect_key = true,
            _ => {}
        }
        i += 1;
    }
    keys
}

fn extract_first_function_raw(canonical: &str) -> &str {
    let key_idx = canonical
        .find("\"functions\":[{")
        .expect("functions array with element");
    let start = key_idx + "\"functions\":[".len();
    let bytes = canonical.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &canonical[start..=start + offset];
                }
            }
            _ => {}
        }
    }
    panic!("unterminated function JSON object in {canonical}");
}

#[test]
fn adc_verified_example_round_trips_with_and_without_manifest() {
    let source = example_text("adc_verified.vrn");
    let manifest = example_bytes("adc_verified.manifest.json");
    let manifest_json: Json = serde_json::from_slice(&manifest).expect("manifest JSON");
    assert_eq!(manifest_json["schema"], 1);

    let with_manifest = import_source(&source, Some(&manifest)).unwrap_or_else(|diag| {
        panic!(
            "adc_verified import with manifest failed: {}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    assert_eq!(with_manifest.program().schema, 3);
    assert_function_and_snapshot_hashes(&with_manifest, "adc_verified_manifest");

    let (exported_text, exported_manifest, restored) =
        round_trip_snapshot(&with_manifest, "adc_verified_manifest");
    assert_eq!(exported_manifest, manifest);
    assert!(exported_text.ends_with('\n'));
    assert!(!exported_text.ends_with("\n\n"));
    for line in exported_text.lines() {
        if line.trim_start().starts_with("requires ") || line.trim_start().starts_with("ensures ") {
            assert!(
                line.starts_with("    ") && !line.starts_with("     "),
                "contract clauses must be 4-space indented: {line:?}"
            );
        }
    }
    assert_eq!(restored.hash(), with_manifest.hash());

    let (standalone, standalone_text, _) = round_trip_source(&source, "adc_verified_standalone");
    assert_eq!(standalone.program().schema, 3);
    assert_eq!(standalone_text, exported_text);
    assert_function_and_snapshot_hashes(&standalone, "adc_verified_standalone");

    let wire = with_manifest.canonical_json();
    let wire = std::str::from_utf8(&wire).unwrap();
    let fn_raw = extract_first_function_raw(wire);
    let keys = object_keys_in_wire_order(fn_raw);
    assert!(
        keys.starts_with(&[
            "schema".to_string(),
            "id".to_string(),
            "module".to_string(),
            "name".to_string(),
            "params".to_string(),
            "result".to_string(),
            "body".to_string(),
        ]),
        "unexpected function field order: {keys:?}"
    );
    let trailing = &keys[7..];
    assert!(
        trailing == ["ensures"] || trailing == ["requires", "ensures"],
        "unexpected trailing contract fields: {keys:?}"
    );
}

#[test]
fn inline_contracts_operators_lowering_precedence_and_mixed_schemas_round_trip() {
    let src = r#"
// Formatting and comments must not alter canonical output or hashes.
module m;

type Plain = u16;
type Small = u16 where 0 <= value <= 100;

fn plain(x: Plain) -> Plain {
    return x;
}

fn uses_if(flag: bool, a: Small) -> u16 {
    return if flag { a } else { 0 };
}

fn req_only(a: u16, b: u16) -> u16
    requires a != b
    requires a <= b
    requires b > a
    requires b >= a
{
    return b - a;
}

fn ens_only(a: bool, b: bool, c: bool) -> bool
    ensures result == (!a || b)
    ensures a ==> b ==> c
    ensures !!a || b ==> c || false
    ensures () == ()
    ensures (() != ()) == false
{
    return a;
}

fn both(x: Small, y: u32) -> u32
    requires !(widen<u32>(x) > y)
    requires widen<u16>(x) <= 100
    ensures result <= widen<u32>(100u16) + y
    ensures x == 0 ==> result == y
{
    return widen<u32>(x) + y;
}
"#;

    let (snapshot, exported, _) = round_trip_source(src, "inline_contracts_mixed");
    assert_eq!(snapshot.program().schema, 3);
    assert_function_and_snapshot_hashes(&snapshot, "inline_contracts_mixed");

    let wire = snapshot.canonical_json();
    let wire = std::str::from_utf8(&wire).unwrap();
    let root: Json = serde_json::from_str(wire).unwrap();

    let by_name = |collection: &str, name: &str| -> &Json {
        root[collection]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("missing {collection}.{name}"))
    };
    let raw_fn_by_name = |name: &str| -> &str {
        extract_raw_objects_in_array(wire, "functions")
            .into_iter()
            .find(|raw| serde_json::from_str::<Json>(raw).unwrap()["name"] == name)
            .unwrap_or_else(|| panic!("missing raw function {name}"))
    };

    // Uncontracted entities preserve schema 1 or schema 2.
    assert_eq!(by_name("types", "Plain")["schema"], 1);
    assert_eq!(by_name("types", "Small")["schema"], 2);
    assert_eq!(by_name("functions", "plain")["schema"], 1);
    assert!(by_name("functions", "plain").get("requires").is_none());
    assert!(by_name("functions", "plain").get("ensures").is_none());
    assert_eq!(by_name("functions", "uses_if")["schema"], 2);
    assert!(by_name("functions", "uses_if").get("requires").is_none());
    assert!(by_name("functions", "uses_if").get("ensures").is_none());

    // Contracted functions use schema 3 and omit whichever list is empty.
    let req_only = by_name("functions", "req_only");
    assert_eq!(req_only["schema"], 3);
    assert_eq!(
        object_keys_in_wire_order(raw_fn_by_name("req_only")),
        vec!["schema", "id", "module", "name", "params", "result", "body", "requires"]
    );
    let req_only_id = req_only["id"].as_str().unwrap();
    let req_only_fn = snapshot
        .program()
        .functions
        .iter()
        .find(|f| f.id == req_only_id)
        .unwrap();
    let a = Pred::Param(req_only_fn.params[0].id.clone());
    let b = Pred::Param(req_only_fn.params[1].id.clone());
    // Derived comparisons lowered to canonical Pred:
    // != => !(a == b), <= => !(b < a), > => b < a, >= => !(a < b).
    assert_eq!(
        req_only_fn.requires,
        vec![
            p_not(p_bin(Op::Eq, a.clone(), b.clone())),
            p_not(p_bin(Op::Lt, b.clone(), a.clone())),
            p_bin(Op::Lt, a.clone(), b.clone()),
            p_not(p_bin(Op::Lt, b, a)),
        ]
    );

    let ens_only = by_name("functions", "ens_only");
    assert_eq!(ens_only["schema"], 3);
    assert_eq!(
        object_keys_in_wire_order(raw_fn_by_name("ens_only")),
        vec!["schema", "id", "module", "name", "params", "result", "body", "ensures"]
    );
    let ens_only_id = ens_only["id"].as_str().unwrap();
    let ens_only_fn = snapshot
        .program()
        .functions
        .iter()
        .find(|f| f.id == ens_only_id)
        .unwrap();
    let pa = Pred::Param(ens_only_fn.params[0].id.clone());
    let pb = Pred::Param(ens_only_fn.params[1].id.clone());
    let pc = Pred::Param(ens_only_fn.params[2].id.clone());
    // `a ==> b ==> c` is right-associative.
    assert_eq!(
        ens_only_fn.ensures[1],
        p_implies(pa.clone(), p_implies(pb.clone(), pc.clone()))
    );
    // `!!a || b ==> c || false` groups `||` tighter than `==>`.
    assert_eq!(
        ens_only_fn.ensures[2],
        p_implies(
            p_bin(Op::Or, p_not(p_not(pa)), pb),
            p_bin(Op::Or, pc, Pred::Bool(false)),
        )
    );
    assert_eq!(
        ens_only_fn.ensures[3],
        p_bin(Op::Eq, Pred::Unit, Pred::Unit)
    );
    assert_eq!(
        ens_only_fn.ensures[4],
        p_bin(
            Op::Eq,
            p_not(p_bin(Op::Eq, Pred::Unit, Pred::Unit)),
            Pred::Bool(false),
        )
    );

    // Export preserves `requires` before `ensures`, renders `!`, `==>`, `widen<T>(...)`,
    // and explicit suffixes.
    let both = by_name("functions", "both");
    assert_eq!(both["schema"], 3);
    assert_eq!(
        object_keys_in_wire_order(raw_fn_by_name("both")),
        vec!["schema", "id", "module", "name", "params", "result", "body", "requires", "ensures"]
    );
    let contract_lines: String = exported
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("requires ") || trimmed.starts_with("ensures ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(contract_lines.contains("==>"));
    assert!(contract_lines.contains("widen<u32>("));
    assert!(contract_lines.contains("widen<u16>("));
    assert!(contract_lines.contains('!'));
    assert!(contract_lines.contains("0u16"));
    assert!(contract_lines.contains("100u16"));
    assert!(!contract_lines.contains("!="));
    assert!(!contract_lines.contains("<="));
    // Note: `>` appears only in `widen<T>` and `==>` on contract lines, never as a bare comparison.
    let sanitized = contract_lines
        .replace("==>", "")
        .replace("widen<u32>", "")
        .replace("widen<u16>", "");
    assert!(
        !sanitized.contains(">=") && !sanitized.contains('>'),
        "canonical export must lower derived `>`/`>=`:\n{contract_lines}"
    );
}

#[test]
fn canonical_wire_field_order_and_domain_hashes_for_schema_3_program() {
    let program = Program {
        schema: 3,
        modules: vec![module("m", "math", &[])],
        types: vec![],
        functions: vec![function(
            3,
            "f",
            "m",
            "id_fn",
            vec![binding("p", "x", TypeRef::Primitive(Primitive::U8))],
            TypeRef::Primitive(Primitive::U8),
            vec![Stmt::Return(Expr::Read("p".into()))],
            vec![p_bin(
                Op::Lt,
                Pred::Param("p".into()),
                p_int(Primitive::U8, "10"),
            )],
            vec![p_implies(
                p_bin(Op::Eq, Pred::Param("p".into()), p_int(Primitive::U8, "0")),
                p_bin(Op::Eq, Pred::Result, p_int(Primitive::U8, "0")),
            )],
        )],
    };
    let snapshot = accept(program);
    let expected_fn = r#"{"schema":3,"id":"f","module":"m","name":"id_fn","params":[{"id":"p","name":"x","ty":{"primitive":"u8"}}],"result":{"primitive":"u8"},"body":[{"return":{"read":"p"}}],"requires":[{"binary":{"op":"lt","left":{"param":"p"},"right":{"int":{"ty":"u8","value":"10"}}}}],"ensures":[{"implies":{"left":{"binary":{"op":"eq","left":{"param":"p"},"right":{"int":{"ty":"u8","value":"0"}}}},"right":{"binary":{"op":"eq","left":"result","right":{"int":{"ty":"u8","value":"0"}}}}}}]}"#;
    let expected_root = format!(
        r#"{{"schema":3,"modules":[{{"schema":1,"id":"m","name":"math","imports":[]}}],"types":[],"functions":[{expected_fn}]}}"#
    );
    assert_eq!(
        std::str::from_utf8(&snapshot.canonical_json()).unwrap(),
        expected_root
    );
    assert_eq!(
        snapshot.hash(),
        sha256_domain(b"verent:snapshot:3\0", expected_root.as_bytes())
    );
    assert_eq!(
        snapshot.revision("f"),
        Some(sha256_domain(b"verent:function:3\0", expected_fn.as_bytes()).as_str())
    );
    assert_eq!(
        snapshot.revision("m"),
        Some(
            sha256_domain(
                b"verent:module:1\0",
                br#"{"schema":1,"id":"m","name":"math","imports":[]}"#
            )
            .as_str()
        )
    );
}

#[test]
fn detached_contract_edit_leaves_original_snapshot_isolated() {
    let original_program = Program {
        schema: 3,
        modules: vec![module("m", "math", &[])],
        types: vec![],
        functions: vec![function(
            3,
            "f",
            "m",
            "inc",
            vec![binding("x", "x", TypeRef::Primitive(Primitive::U8))],
            TypeRef::Primitive(Primitive::U8),
            vec![Stmt::Return(e_bin(
                Op::Add,
                Expr::Read("x".into()),
                e_int(Primitive::U8, "1"),
            ))],
            vec![p_bin(
                Op::Lt,
                Pred::Param("x".into()),
                p_int(Primitive::U8, "255"),
            )],
            vec![p_bin(Op::Lt, Pred::Param("x".into()), Pred::Result)],
        )],
    };
    let original = accept(original_program);
    let orig_bytes = original.canonical_json();
    let orig_hash = original.hash().to_string();
    let orig_rev = original.revision("f").unwrap().to_string();

    let mut edited_program = original.program().clone();
    edited_program.functions[0].ensures.clear();
    let edited = accept(edited_program);

    assert_ne!(edited.hash(), orig_hash);
    assert_ne!(edited.revision("f").unwrap(), orig_rev);
    assert_eq!(original.canonical_json(), orig_bytes);
    assert_eq!(original.hash(), orig_hash);
    assert_eq!(original.revision("f"), Some(orig_rev.as_str()));
    assert_eq!(original.program().functions[0].ensures.len(), 1);
}

#[test]
fn schema_1_and_schema_2_snapshots_preserve_exact_bytes_and_hashes() {
    // M1 baseline add program from docs/STATUS.md §3.
    let m1_add = Program {
        schema: 1,
        modules: vec![module("mod_arithmetic", "arithmetic", &[])],
        types: vec![],
        functions: vec![function(
            1,
            "fn_add",
            "mod_arithmetic",
            "add",
            vec![
                binding("arg_a", "a", TypeRef::Primitive(Primitive::U32)),
                binding("arg_b", "b", TypeRef::Primitive(Primitive::U32)),
            ],
            TypeRef::Primitive(Primitive::U32),
            vec![Stmt::Return(e_bin(
                Op::Add,
                Expr::Read("arg_a".into()),
                Expr::Read("arg_b".into()),
            ))],
            vec![],
            vec![],
        )],
    };
    let m1_snapshot = accept(m1_add);
    assert_eq!(m1_snapshot.program().schema, 1);
    assert_eq!(m1_snapshot.hash(), M1_ADD_SNAPSHOT_HASH);
    assert_eq!(m1_snapshot.revision("fn_add"), Some(M1_ADD_FUNCTION_HASH));
    let m1_wire = m1_snapshot.canonical_json();
    let m1_wire = std::str::from_utf8(&m1_wire).unwrap();
    assert!(!m1_wire.contains("requires"));
    assert!(!m1_wire.contains("ensures"));

    // M2 checked-in add example.
    let m2_src = example_text("add.vrn");
    let m2_manifest = example_bytes("add.manifest.json");
    let m2_snapshot = import_source(&m2_src, Some(&m2_manifest)).expect("M2 add example");
    assert_eq!(m2_snapshot.program().schema, 1);
    assert_function_and_snapshot_hashes(&m2_snapshot, "m2_add");
    assert!(!std::str::from_utf8(&m2_snapshot.canonical_json())
        .unwrap()
        .contains("requires"));

    // M3 checked-in adc and counter examples stay schema 2 with no contract keys.
    for (vrn, manifest_file) in [
        ("adc.vrn", "adc.manifest.json"),
        ("counter.vrn", "counter.manifest.json"),
    ] {
        let snap = import_source(&example_text(vrn), Some(&example_bytes(manifest_file)))
            .unwrap_or_else(|d| panic!("import {vrn} failed: {d:?}"));
        assert_eq!(snap.program().schema, 2, "{vrn} must stay schema 2");
        let wire = snap.canonical_json();
        let wire = std::str::from_utf8(&wire).unwrap();
        assert!(!wire.contains("requires"), "{vrn} must omit requires");
        assert!(!wire.contains("ensures"), "{vrn} must omit ensures");
        assert_function_and_snapshot_hashes(&snap, vrn);
        round_trip_snapshot(&snap, vrn);
    }
}

#[test]
fn inconsistent_schemas_and_explicit_empty_contract_arrays_are_rejected() {
    let base_fn_json = |schema: u32, extra: serde_json::Map<String, Json>| {
        let mut obj = json!({
            "schema": schema,
            "id": "f",
            "module": "m",
            "name": "f",
            "params": [{"id": "x", "name": "x", "ty": {"primitive": "u8"}}],
            "result": {"primitive": "u8"},
            "body": [{"return": {"read": "x"}}]
        });
        obj.as_object_mut().unwrap().extend(extra);
        obj
    };
    let wrap = |root_schema: u32, fn_json: Json| {
        json!({
            "schema": root_schema,
            "modules": [{"schema": 1, "id": "m", "name": "m", "imports": []}],
            "types": [],
            "functions": [fn_json]
        })
    };

    // Program-level & JSON-level schema mismatches.
    let base = |root_schema: u32, fn_schema: u32, req: Vec<Pred>, ens: Vec<Pred>| Program {
        schema: root_schema,
        modules: vec![module("m", "m", &[])],
        types: vec![],
        functions: vec![function(
            fn_schema,
            "f",
            "m",
            "f",
            vec![binding("x", "x", TypeRef::Primitive(Primitive::U8))],
            TypeRef::Primitive(Primitive::U8),
            vec![Stmt::Return(Expr::Read("x".into()))],
            req,
            ens,
        )],
    };

    let req_true = vec![Pred::Bool(true)];
    let ens_true = vec![Pred::Bool(true)];
    for (label, prog) in [
        (
            "schema1_fn_with_requires",
            base(1, 1, req_true.clone(), vec![]),
        ),
        (
            "schema2_fn_with_requires",
            base(2, 2, req_true.clone(), vec![]),
        ),
        (
            "schema2_fn_with_ensures",
            base(2, 2, vec![], ens_true.clone()),
        ),
        ("schema3_fn_without_contracts", base(3, 3, vec![], vec![])),
        (
            "root_schema1_with_schema3_fn",
            base(1, 3, req_true.clone(), vec![]),
        ),
        ("root_schema2_with_schema3_fn", base(2, 3, req_true, vec![])),
        ("root_schema3_with_schema1_fn", base(3, 1, vec![], vec![])),
        ("root_schema3_with_schema2_fn", base(3, 2, vec![], vec![])),
        ("schema4_rejected", base(4, 4, vec![], ens_true)),
    ] {
        let bytes = serde_json::to_vec(&prog).unwrap();
        reject_program(prog, label);
        reject_json(&bytes, label);
    }

    // Explicit empty contract arrays in JSON violate closed canonical schema rules.
    let mut empty_req = serde_json::Map::new();
    empty_req.insert("requires".into(), json!([]));
    let mut empty_ens = serde_json::Map::new();
    empty_ens.insert("ensures".into(), json!([]));
    let mut empty_both = serde_json::Map::new();
    empty_both.insert("requires".into(), json!([]));
    empty_both.insert("ensures".into(), json!([]));
    let mut empty_req_nonempty_ens = serde_json::Map::new();
    empty_req_nonempty_ens.insert("requires".into(), json!([]));
    empty_req_nonempty_ens.insert("ensures".into(), json!([{"bool": true}]));
    let mut nonempty_req_empty_ens = serde_json::Map::new();
    nonempty_req_empty_ens.insert("requires".into(), json!([{"bool": true}]));
    nonempty_req_empty_ens.insert("ensures".into(), json!([]));

    for (label, doc) in [
        (
            "schema1_explicit_empty_requires",
            wrap(1, base_fn_json(1, empty_req.clone())),
        ),
        (
            "schema2_explicit_empty_requires",
            wrap(2, base_fn_json(2, empty_req)),
        ),
        (
            "schema2_explicit_empty_ensures",
            wrap(2, base_fn_json(2, empty_ens)),
        ),
        (
            "schema3_explicit_empty_both",
            wrap(3, base_fn_json(3, empty_both)),
        ),
        (
            "schema3_explicit_empty_requires_with_ensures",
            wrap(3, base_fn_json(3, empty_req_nonempty_ens)),
        ),
        (
            "schema3_nonempty_requires_with_explicit_empty_ensures",
            wrap(3, base_fn_json(3, nonempty_req_empty_ens)),
        ),
    ] {
        let bytes = serde_json::to_vec(&doc).unwrap();
        reject_json(&bytes, label);
    }
}

#[test]
fn requires_and_ensures_keywords_escaped_in_all_namespaces_and_legacy_reexport() {
    for kw in ["requires", "ensures"] {
        // Rejected unescaped in every namespace.
        let unescaped = [
            ("module", format!("module {kw};")),
            ("type", format!("module m;\ntype {kw} = u8;")),
            (
                "function",
                format!("module m;\nfn {kw}() -> u8 {{\n    return 0u8;\n}}"),
            ),
            (
                "param",
                format!("module m;\nfn f({kw}: u8) -> u8 {{\n    return {kw};\n}}"),
            ),
            (
                "let",
                format!(
                    "module m;\nfn f() -> u8 {{\n    let {kw}: u8 = 0u8;\n    return {kw};\n}}"
                ),
            ),
        ];
        for (ns, src) in unescaped {
            reject_source(&src, &format!("{kw}_unescaped_{ns}"));
        }

        // Backtick-escaped accepted and round-tripped in every namespace.
        let escaped_src = format!(
            "module `{kw}`;\n\ntype T = u8;\n\nfn f(p: T) -> T\n    requires p == p\n{{\n    let x: T = p;\n    return x;\n}}\n"
        );
        let (_, exported, _) = round_trip_source(&escaped_src, &format!("{kw}_escaped_module"));
        assert!(exported.contains(&format!("module `{kw}`;")));

        let all_member_src = format!(
            "module m;\ntype `{kw}` = u8;\nfn f(p: `{kw}`) -> `{kw}` {{\n    return p;\n}}\n"
        );
        let (_, exp_t, _) = round_trip_source(&all_member_src, &format!("{kw}_escaped_type"));
        assert!(exp_t.contains(&format!("type `{kw}` = u8;")));

        let fn_src = format!("module m;\nfn `{kw}`() -> u8 {{\n    return 0u8;\n}}\n");
        let (_, exp_f, _) = round_trip_source(&fn_src, &format!("{kw}_escaped_fn"));
        assert!(exp_f.contains(&format!("fn `{kw}`()")));

        let local_src = format!(
            "module m;\nfn f(`{kw}`: u8) -> u8 {{\n    let x: u8 = `{kw}`;\n    return x;\n}}\n"
        );
        let (_, exp_p, _) = round_trip_source(&local_src, &format!("{kw}_escaped_param"));
        assert!(exp_p.contains(&format!("(`{kw}`: u8)")));

        let let_src = format!(
            "module m;\nfn f() -> u8 {{\n    let `{kw}`: u8 = 0u8;\n    return `{kw}`;\n}}\n"
        );
        let (_, exp_l, _) = round_trip_source(&let_src, &format!("{kw}_escaped_let"));
        assert!(exp_l.contains(&format!("let `{kw}`: u8 = 0u8;")));

        // Legacy schema 1 records using `requires` / `ensures` stay valid in kernel and
        // re-export backtick-escaped.
        let legacy = accept(Program {
            schema: 1,
            modules: vec![module("m_kw", kw, &[])],
            types: vec![alias("t_kw", "m_kw", kw, Primitive::U8)],
            functions: vec![function(
                1,
                "f_kw",
                "m_kw",
                "holder",
                vec![binding("p_kw", kw, TypeRef::Named("t_kw".into()))],
                TypeRef::Named("t_kw".into()),
                vec![Stmt::Return(Expr::Read("p_kw".into()))],
                vec![],
                vec![],
            )],
        });
        assert_eq!(legacy.program().schema, 1);
        let (legacy_text, legacy_manifest, _) =
            round_trip_snapshot(&legacy, &format!("legacy_{kw}"));
        assert!(legacy_text.contains(&format!("module `{kw}`;")));
        assert!(legacy_text.contains(&format!("type `{kw}` = u8;")));
        assert!(legacy_text.contains(&format!("`{kw}`: `{kw}`")));
        let manifest_json: Json = serde_json::from_slice(&legacy_manifest).unwrap();
        let entries = manifest_json["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["name"] == kw));
    }

    // `result` is contextual in `ensures`, rejected in `requires`, and usable as an ordinary name
    // outside `ensures`.
    let result_as_name = r#"
module result;

type result_t = u8;

fn other(result: result_t) -> result_t {
    return result;
}
"#;
    round_trip_source(result_as_name, "result_outside_ensures");

    reject_source(
        "module m;\nfn f(x: u8) -> u8\n    requires result == x\n{\n    return x;\n}\n",
        "result_in_requires_source",
    );
    reject_program(
        Program {
            schema: 3,
            modules: vec![module("m", "m", &[])],
            types: vec![],
            functions: vec![function(
                3,
                "f",
                "m",
                "f",
                vec![binding("x", "x", TypeRef::Primitive(Primitive::U8))],
                TypeRef::Primitive(Primitive::U8),
                vec![Stmt::Return(Expr::Read("x".into()))],
                vec![p_bin(Op::Eq, Pred::Result, Pred::Param("x".into()))],
                vec![],
            )],
        },
        "result_in_requires_program",
    );
}

#[test]
fn predicate_validation_rejects_bad_scopes_types_widenings_and_disallowed_forms() {
    let base_fn = |req: Vec<Pred>, ens: Vec<Pred>| Program {
        schema: 3,
        modules: vec![module("m", "m", &[])],
        types: vec![],
        functions: vec![
            function(
                1,
                "other",
                "m",
                "other",
                vec![binding("other_p", "p", TypeRef::Primitive(Primitive::U8))],
                TypeRef::Primitive(Primitive::U8),
                vec![Stmt::Return(Expr::Read("other_p".into()))],
                vec![],
                vec![],
            ),
            function(
                3,
                "f",
                "m",
                "f",
                vec![
                    binding("x", "x", TypeRef::Primitive(Primitive::U8)),
                    binding("flag", "flag", TypeRef::Primitive(Primitive::Bool)),
                ],
                TypeRef::Primitive(Primitive::U16),
                vec![
                    Stmt::Let {
                        binding: binding("loc", "loc", TypeRef::Primitive(Primitive::U8)),
                        value: Expr::Read("x".into()),
                    },
                    Stmt::Return(Expr::Widen {
                        ty: Primitive::U16,
                        value: Box::new(Expr::Read("loc".into())),
                    }),
                ],
                req,
                ens,
            ),
        ],
    };

    for (label, prog) in [
        (
            "param_refs_local_let",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    Pred::Param("loc".into()),
                    p_int(Primitive::U8, "0"),
                )],
                vec![],
            ),
        ),
        (
            "param_refs_other_function_param",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    Pred::Param("other_p".into()),
                    p_int(Primitive::U8, "0"),
                )],
                vec![],
            ),
        ),
        (
            "param_refs_unknown_id",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    Pred::Param("missing".into()),
                    p_int(Primitive::U8, "0"),
                )],
                vec![],
            ),
        ),
        (
            "non_bool_requires_int",
            base_fn(vec![p_int(Primitive::U8, "1")], vec![]),
        ),
        ("non_bool_requires_unit", base_fn(vec![Pred::Unit], vec![])),
        (
            "non_bool_ensures_result",
            base_fn(vec![], vec![Pred::Result]),
        ),
        (
            "not_on_int",
            base_fn(vec![p_not(p_int(Primitive::U8, "1"))], vec![]),
        ),
        ("not_on_unit", base_fn(vec![p_not(Pred::Unit)], vec![])),
        (
            "implies_non_bool_left",
            base_fn(
                vec![p_implies(p_int(Primitive::U8, "1"), Pred::Bool(true))],
                vec![],
            ),
        ),
        (
            "implies_non_bool_right",
            base_fn(
                vec![p_implies(Pred::Bool(true), p_int(Primitive::U8, "1"))],
                vec![],
            ),
        ),
        (
            "widen_narrowing_u16_to_u8",
            base_fn(
                vec![],
                vec![p_bin(
                    Op::Eq,
                    p_widen(Primitive::U8, Pred::Result),
                    p_int(Primitive::U8, "0"),
                )],
            ),
        ),
        (
            "widen_i8_to_u8",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    p_widen(Primitive::U8, p_int(Primitive::I8, "0")),
                    p_int(Primitive::U8, "0"),
                )],
                vec![],
            ),
        ),
        (
            "widen_u8_to_i8",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    p_widen(Primitive::I8, Pred::Param("x".into())),
                    p_int(Primitive::I8, "0"),
                )],
                vec![],
            ),
        ),
        (
            "widen_i64_to_u64",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    p_widen(Primitive::U64, p_int(Primitive::I64, "0")),
                    p_int(Primitive::U64, "0"),
                )],
                vec![],
            ),
        ),
        (
            "widen_bool",
            base_fn(
                vec![p_widen(Primitive::Bool, Pred::Param("flag".into()))],
                vec![],
            ),
        ),
        (
            "binary_eq_mismatch_u8_u16",
            base_fn(
                vec![],
                vec![p_bin(Op::Eq, Pred::Param("x".into()), Pred::Result)],
            ),
        ),
        (
            "binary_lt_bool",
            base_fn(
                vec![p_bin(Op::Lt, Pred::Param("flag".into()), Pred::Bool(true))],
                vec![],
            ),
        ),
        (
            "invalid_literal_leading_zero",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    Pred::Param("x".into()),
                    p_int(Primitive::U8, "01"),
                )],
                vec![],
            ),
        ),
        (
            "invalid_literal_overflow",
            base_fn(
                vec![p_bin(
                    Op::Eq,
                    Pred::Param("x".into()),
                    p_int(Primitive::U8, "256"),
                )],
                vec![],
            ),
        ),
    ] {
        let bytes = serde_json::to_vec(&prog).unwrap();
        reject_program(prog, label);
        reject_json(&bytes, label);
    }

    // Source-level disallowed forms in predicates.
    for (label, src) in [
        (
            "call_in_requires",
            "module m;\nfn g() -> bool { return true; }\nfn f() -> bool\n    requires g()\n{\n    return true;\n}\n",
        ),
        (
            "if_in_requires",
            "module m;\nfn f(c: bool) -> bool\n    requires if c { true } else { false }\n{\n    return c;\n}\n",
        ),
        (
            "convert_in_ensures",
            "module m;\nfn f(x: u16) -> u16\n    ensures convert<u8>(result) == 0u8\n{\n    return x;\n}\n",
        ),
        (
            "unsuffixed_literal_in_widen",
            "module m;\nfn f() -> bool\n    requires widen<u32>(0) == 0u32\n{\n    return true;\n}\n",
        ),
        (
            "ensures_before_requires",
            "module m;\nfn f(x: u8) -> u8\n    ensures result == x\n    requires x < 10u8\n{\n    return x;\n}\n",
        ),
        (
            "chained_derived_comparison",
            "module m;\nfn f(a: u8, b: u8, c: u8) -> u8\n    requires a <= b <= c\n{\n    return a;\n}\n",
        ),
        (
            "chained_eq_ne",
            "module m;\nfn f(a: u8, b: u8, c: u8) -> u8\n    requires a == b != c\n{\n    return a;\n}\n",
        ),
    ] {
        reject_source(src, label);
    }
}

#[test]
fn predicate_depth_limit_32_accepted_and_33_rejected() {
    let make_not_chain = |depth: usize| {
        let mut pred = Pred::Bool(true);
        for _ in 1..depth {
            pred = p_not(pred);
        }
        pred
    };
    let make_implies_chain = |depth: usize| {
        let mut pred = Pred::Bool(true);
        for _ in 1..depth {
            pred = p_implies(Pred::Bool(true), pred);
        }
        pred
    };
    let make_widen_chain = |depth: usize| {
        let mut pred = p_int(Primitive::U8, "0");
        for _ in 1..depth {
            pred = p_widen(Primitive::U8, pred);
        }
        pred
    };
    let wrap = |requires: Vec<Pred>, ensures: Vec<Pred>| Program {
        schema: 3,
        modules: vec![module("m", "m", &[])],
        types: vec![],
        functions: vec![function(
            3,
            "f",
            "m",
            "f",
            vec![],
            TypeRef::Primitive(Primitive::Bool),
            vec![Stmt::Return(Expr::Bool(true))],
            requires,
            ensures,
        )],
    };

    // Depth 32 accepted for not, implies, and widen (eq adds 1 root node, so widen chain is 31).
    let ok_not = wrap(vec![make_not_chain(32)], vec![]);
    assert!(Snapshot::from_json(&serde_json::to_vec(&ok_not).unwrap()).is_ok());
    accept(ok_not);

    let ok_implies = wrap(vec![], vec![make_implies_chain(32)]);
    assert!(Snapshot::from_json(&serde_json::to_vec(&ok_implies).unwrap()).is_ok());
    accept(ok_implies);

    let ok_widen = wrap(
        vec![p_bin(
            Op::Eq,
            make_widen_chain(31),
            p_int(Primitive::U8, "0"),
        )],
        vec![],
    );
    assert!(Snapshot::from_json(&serde_json::to_vec(&ok_widen).unwrap()).is_ok());
    accept(ok_widen);

    // Depth 33 rejected via both accept and from_json.
    for (label, prog) in [
        (
            "not_depth_33_requires",
            wrap(vec![make_not_chain(33)], vec![]),
        ),
        (
            "not_depth_33_ensures",
            wrap(vec![], vec![make_not_chain(33)]),
        ),
        (
            "implies_depth_33_ensures",
            wrap(vec![], vec![make_implies_chain(33)]),
        ),
        (
            "widen_depth_33_requires",
            wrap(
                vec![p_bin(
                    Op::Eq,
                    make_widen_chain(32),
                    p_int(Primitive::U8, "0"),
                )],
                vec![],
            ),
        ),
    ] {
        let bytes = serde_json::to_vec(&prog).unwrap();
        let diag_accept = reject_program(prog, label);
        let diag_json = reject_json(&bytes, label);
        assert_eq!(
            diag_accept.code, "resource_limit",
            "{label}: {diag_accept:?}"
        );
        assert_eq!(diag_json.code, "resource_limit", "{label}: {diag_json:?}");
    }
}

#[test]
fn contract_json_closed_decoding_rejects_duplicates_unknown_fields_and_bad_variants() {
    let valid_doc = r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"bool":true}]}]}"#;
    let ok = Snapshot::from_json(valid_doc.as_bytes()).expect("valid schema 3 JSON");
    assert_eq!(ok.program().schema, 3);

    // Input member order is insignificant; canonical output restores §12.1 order.
    let reordered = r#"{"functions":[{"requires":[{"bool":true}],"body":[{"return":{"bool":true}}],"result":{"primitive":"bool"},"params":[],"name":"f","module":"m","id":"f","schema":3}],"types":[],"modules":[{"imports":[],"name":"m","id":"m","schema":1}],"schema":3}"#;
    let from_reordered = Snapshot::from_json(reordered.as_bytes()).expect("reordered valid JSON");
    assert_eq!(from_reordered.canonical_json(), ok.canonical_json());
    assert_eq!(from_reordered.hash(), ok.hash());

    let bad_json_cases = [
        (
            "duplicate_requires_field",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"bool":true}],"requires":[{"bool":false}]}]}"#,
        ),
        (
            "unknown_field_in_implies",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"implies":{"left":{"bool":true},"right":{"bool":true},"extra":1}}]}]}"#,
        ),
        (
            "unknown_field_on_function",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"bool":true}],"invariants":[]}]}"#,
        ),
        (
            "call_variant_in_pred",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"call":{"function":"f","args":[]}}]}]}"#,
        ),
        (
            "if_variant_in_pred",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"if":{"condition":{"bool":true},"then_branch":{"bool":true},"else_branch":{"bool":false}}}]}]}"#,
        ),
        (
            "convert_variant_in_pred",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"convert":{"ty":"u8","value":{"int":{"ty":"u16","value":"0"}}}}]}]}"#,
        ),
        (
            "null_requires",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":null,"ensures":[{"bool":true}]}]}"#,
        ),
        (
            "trailing_garbage",
            r#"{"schema":3,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[],"functions":[{"schema":3,"id":"f","module":"m","name":"f","params":[],"result":{"primitive":"bool"},"body":[{"return":{"bool":true}}],"requires":[{"bool":true}]}]} true"#,
        ),
    ];

    for (label, raw) in bad_json_cases {
        reject_json(raw.as_bytes(), label);
    }
}
