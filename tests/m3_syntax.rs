//! Independent M3 representation, schema-versioning, and source round-trip tests (§11.1, D015–D016).
#[allow(dead_code)]
mod support;

use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use support::*;
use verent::{
    export_source, import_source, Bounds, Edge, EdgeKind, Expr, Primitive, Program, Snapshot, Stmt,
    TypeDef,
};

fn sha256_domain(domain: &[u8], payload: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(payload);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn accept(program: Program) -> Snapshot {
    Snapshot::accept(program).unwrap_or_else(|diag| {
        panic!(
            "valid M3 program rejected: {}",
            serde_json::to_string(&diag).unwrap()
        )
    })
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
        "manifest schema must stay 1 for {label}"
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
        "hash mismatch for {label}"
    );
    for m in &snapshot.program().modules {
        assert_eq!(
            restored.revision(&m.id),
            snapshot.revision(&m.id),
            "module revision mismatch for {label}/{}/{}",
            m.id,
            m.name
        );
    }
    for t in &snapshot.program().types {
        assert_eq!(
            restored.revision(&t.id),
            snapshot.revision(&t.id),
            "type revision mismatch for {label}/{}/{}",
            t.id,
            t.name
        );
    }
    for f in &snapshot.program().functions {
        assert_eq!(
            restored.revision(&f.id),
            snapshot.revision(&f.id),
            "function revision mismatch for {label}/{}/{}",
            f.id,
            f.name
        );
    }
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
            "import failed for {label}: {}\nsource:\n{source}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    let (text, manifest, restored) = round_trip_snapshot(&first, label);
    // Standalone re-import of exported canonical text (without manifest) must agree too.
    let standalone_a = import_source(&text, None).expect("standalone import A");
    let standalone_b = import_source(&text, None).expect("standalone import B");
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

const INTEGER_TYPES: [(&str, Primitive, u32, bool); 8] = [
    ("u8", Primitive::U8, 8, false),
    ("u16", Primitive::U16, 16, false),
    ("u32", Primitive::U32, 32, false),
    ("u64", Primitive::U64, 64, false),
    ("i8", Primitive::I8, 8, true),
    ("i16", Primitive::I16, 16, true),
    ("i32", Primitive::I32, 32, true),
    ("i64", Primitive::I64, 64, true),
];

fn limits(bits: u32, signed: bool) -> (i128, i128) {
    if signed {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    } else {
        (0, (1i128 << bits) - 1)
    }
}

fn refined_type(
    id: &str,
    module_id: &str,
    name: &str,
    repr: Primitive,
    min: &str,
    max: &str,
) -> TypeDef {
    TypeDef {
        schema: 2,
        id: id.into(),
        module: module_id.into(),
        name: name.into(),
        repr,
        bounds: Some(Bounds {
            min: min.into(),
            max: max.into(),
        }),
        l1: None,
    }
}

fn if_expr(cond: Expr, then_branch: Expr, else_branch: Expr) -> Expr {
    Expr::If {
        condition: Box::new(cond),
        then_branch: Box::new(then_branch),
        else_branch: Box::new(else_branch),
    }
}

fn widen_expr(ty: Primitive, value: Expr) -> Expr {
    Expr::Widen {
        ty,
        value: Box::new(value),
    }
}

fn convert_expr(ty: Primitive, value: Expr) -> Expr {
    Expr::Convert {
        ty,
        value: Box::new(value),
    }
}

#[test]
fn refined_types_source_and_snapshot_round_trip_with_explicit_closed_intervals() {
    let input = "\
module m;

type LowerU16 = u16 where value <= 4095;
type LowerI8 = i8 where value <= 10;
type Signed = i16 where -10 <= value <= 20;
type WideU64 = u64 where 0 <= value <= 18446744073709551615;
type WideI64 = i64 where -9223372036854775808 <= value <= 9223372036854775807;
type ZeroI32 = i32 where 0 <= value <= 0;
type MaxU8 = u8 where 255 <= value <= 255;

fn pass(a: LowerU16, b: Signed) -> LowerU16 {
    let c: LowerI8 = -128i8;
    return a;
}
";
    let (snap, rendered, _) = round_trip_source(input, "refined_types");
    // Lower-bound-omitted forms render as explicit closed unsuffixed intervals.
    for expected in [
        "type LowerU16 = u16 where 0 <= value <= 4095;",
        "type LowerI8 = i8 where -128 <= value <= 10;",
        "type Signed = i16 where -10 <= value <= 20;",
        "type WideU64 = u64 where 0 <= value <= 18446744073709551615;",
        "type WideI64 = i64 where -9223372036854775808 <= value <= 9223372036854775807;",
        "type ZeroI32 = i32 where 0 <= value <= 0;",
        "type MaxU8 = u8 where 255 <= value <= 255;",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in:\n{rendered}"
        );
    }
    // Comments and formatting variants preserve canonical bytes and hash.
    let reformatted = format!("// header comment\n{}", input.replace('\n', "\r\n  "));
    let again = import_source(&reformatted, None).expect("reformatted import");
    assert_eq!(again.canonical_json(), snap.canonical_json());
    assert_eq!(again.hash(), snap.hash());

    // Canonical TypeDef JSON puts `bounds` as the final field after `repr`.
    let raw = String::from_utf8(snap.canonical_json()).unwrap();
    assert!(
        raw.contains(r#""name":"LowerU16","repr":"u16","bounds":{"min":"0","max":"4095"}"#),
        "unexpected canonical bounds ordering: {raw}"
    );
}

#[test]
fn if_widen_convert_and_combined_round_trips_preserve_context_and_dead_branch_edges() {
    let input = "\
module base;

type Sample = u16 where 0 <= value <= 4095;

fn helper(x: u32) -> u32 {
    return x;
}

module app;
import base;

fn nested_if(a: bool, b: bool, c: bool, dead: u16) -> u16 {
    return if if a { b } else { c } { if b { 1 } else { 2u16 } } else { if c { 3u16 } else { dead } };
}

fn context_from_then(c: bool) -> u16 {
    return if c { 1u16 } else { 2 };
}

fn context_from_else(c: bool) -> u16 {
    return if c { 1 } else { 2u16 };
}

fn context_from_enclosing(c: bool) -> i32 {
    let x: i32 = if c { -5 } else { 10 };
    return 1 + if c { -3 } else { 4 };
}

fn dead_branch_deps(s: base.Sample, other: u32) -> u32 {
    return if true { widen<u32>(s) } else { base.helper(other) };
}

fn conv_mix(flag: bool, s: base.Sample, w: u64) -> u8 {
    let widened: u32 = widen<u32>(s);
    let narrowed: u32 = convert<u32>(w);
    return if flag { convert<u8>(widened) } else { convert<u8>(widen<u64>(narrowed)) };
}

fn unit_and_bool_if(flag: bool) -> bool {
    let u: unit = if flag { () } else { () };
    return if flag { true } else { u == () };
}

fn identity_widen_and_eq_context(x: u8) -> bool {
    return widen<u32>(widen<u8>(x)) == 1;
}
";
    let (snap, _, _) = round_trip_source(input, "combined_m3");

    // Constant condition `if true { widen<u32>(s) } else { base.helper(other) }`
    // must still record type_use, read (both params), and call edges for the dead branch.
    let dead_fn = snap.resolve("app", "dead_branch_deps").unwrap();
    let sample_ty = snap.resolve("base", "Sample").unwrap();
    let helper_fn = snap.resolve("base", "helper").unwrap();
    let other_param = snap
        .program()
        .functions
        .iter()
        .find(|f| f.id == dead_fn)
        .unwrap()
        .params[1]
        .id
        .as_str();
    let deps: BTreeSet<Edge> = snap.dependencies(dead_fn).iter().cloned().collect();
    for expected_edge in [
        Edge {
            source: dead_fn.into(),
            target: sample_ty.into(),
            kind: EdgeKind::TypeUse,
        },
        Edge {
            source: dead_fn.into(),
            target: helper_fn.into(),
            kind: EdgeKind::Call,
        },
        Edge {
            source: dead_fn.into(),
            target: other_param.into(),
            kind: EdgeKind::Read,
        },
    ] {
        assert!(
            deps.contains(&expected_edge),
            "missing edge {expected_edge:?} in {deps:?}"
        );
    }
    assert!(snap
        .dependents(sample_ty)
        .iter()
        .any(|e| e.source == dead_fn && e.kind == EdgeKind::TypeUse));
    assert!(snap
        .dependents(helper_fn)
        .iter()
        .any(|e| e.source == dead_fn && e.kind == EdgeKind::Call));

    // Direct Program (snapshot -> source -> snapshot) round trip with custom unsorted IDs.
    let mut custom = Program {
        schema: 2,
        modules: vec![module("z_mod", "client", &[]), module("a_mod", "core", &[])],
        types: vec![refined_type(
            "t_pct",
            "a_mod",
            "Percent",
            Primitive::U8,
            "0",
            "100",
        )],
        functions: vec![function(
            "fn_calc",
            "a_mod",
            "calc",
            vec![
                binding("p_flag", "flag", primitive(Primitive::Bool)),
                binding("p_val", "val", named("t_pct")),
            ],
            primitive(Primitive::U16),
            vec![Stmt::Return(if_expr(
                read("p_flag"),
                widen_expr(Primitive::U16, read("p_val")),
                convert_expr(Primitive::U16, int(Primitive::U32, "42")),
            ))],
        )],
    };
    custom.functions[0].schema = 2;
    let custom_snap = accept(custom);
    let (_, _, restored) = round_trip_snapshot(&custom_snap, "custom_snapshot_round_trip");
    assert_eq!(restored.resolve("core", "calc"), Some("fn_calc"));
    assert_eq!(restored.resolve("core", "Percent"), Some("t_pct"));
}

#[test]
fn schema_versioning_domain_hashes_and_m1_m2_backward_compatibility() {
    // Unchanged M1/M2 `add` fixture retains exact schema 1 bytes, no `bounds`, and original hashes.
    let add_snap = accept(add());
    assert_eq!(add_snap.program().schema, 1);
    assert!(add_snap.program().modules.iter().all(|m| m.schema == 1));
    assert!(add_snap.program().functions.iter().all(|f| f.schema == 1));
    let add_alias_snap = accept(scalar_aliases());
    assert_eq!(add_alias_snap.program().schema, 1);
    let alias_json = String::from_utf8(add_alias_snap.canonical_json()).unwrap();
    assert!(!alias_json.contains("bounds"));
    let add_src = include_str!("../examples/add.vrn");
    let add_manifest = include_bytes!("../examples/add.manifest.json");
    let demo_add = import_source(add_src, Some(add_manifest)).expect("examples/add.vrn");
    assert_eq!(
        demo_add.hash(),
        "7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093"
    );
    assert_eq!(
        demo_add.revision("fn_add"),
        Some("88f582293359c4ef3b2f94ee97789a48c77cefe7ffc26d9286ea6621cec057f9")
    );
    round_trip_snapshot(&add_snap, "m1_add");
    round_trip_snapshot(&add_alias_snap, "m1_scalar_aliases");
    round_trip_snapshot(&accept(qualified_calls()), "m1_qualified_calls");

    // Case 1: refined type + plain alias + function that only references the refined type by ID.
    let refined_only = Program {
        schema: 2,
        modules: vec![module("m", "m", &[])],
        types: vec![
            alias("t_plain", "m", "Plain", Primitive::U16),
            refined_type("t_ref", "m", "Bounded", Primitive::U16, "1", "10"),
        ],
        functions: vec![function(
            "f_ref",
            "m",
            "id_ref",
            vec![binding("p_x", "x", named("t_ref"))],
            named("t_ref"),
            vec![Stmt::Return(read("p_x"))],
        )],
    };
    let snap = accept(refined_only);
    assert_eq!(snap.program().schema, 2);
    assert_eq!(snap.program().modules[0].schema, 1);
    assert_eq!(snap.program().types[0].schema, 1);
    assert_eq!(snap.program().types[1].schema, 2);
    // Function referring to a refined type by ID retains schema 1 (§11.1).
    assert_eq!(snap.program().functions[0].schema, 1);

    // Independent SHA-256 verification over explicit canonical field-order bytes and versioned domains.
    let mod_bytes = br#"{"schema":1,"id":"m","name":"m","imports":[]}"#;
    let plain_bytes = br#"{"schema":1,"id":"t_plain","module":"m","name":"Plain","repr":"u16"}"#;
    let ref_bytes = br#"{"schema":2,"id":"t_ref","module":"m","name":"Bounded","repr":"u16","bounds":{"min":"1","max":"10"}}"#;
    let fn_bytes = br#"{"schema":1,"id":"f_ref","module":"m","name":"id_ref","params":[{"id":"p_x","name":"x","ty":{"named":"t_ref"}}],"result":{"named":"t_ref"},"body":[{"return":{"read":"p_x"}}]}"#;
    let full_expected = format!(
        r#"{{"schema":2,"modules":[{}],"types":[{},{}],"functions":[{}]}}"#,
        std::str::from_utf8(mod_bytes).unwrap(),
        std::str::from_utf8(plain_bytes).unwrap(),
        std::str::from_utf8(ref_bytes).unwrap(),
        std::str::from_utf8(fn_bytes).unwrap(),
    );
    assert_eq!(
        std::str::from_utf8(&snap.canonical_json()).unwrap(),
        full_expected
    );
    assert_eq!(
        snap.hash(),
        sha256_domain(b"verent:snapshot:2\0", full_expected.as_bytes())
    );
    assert_eq!(
        snap.revision("m"),
        Some(sha256_domain(b"verent:module:1\0", mod_bytes).as_str())
    );
    assert_eq!(
        snap.revision("t_plain"),
        Some(sha256_domain(b"verent:type:1\0", plain_bytes).as_str())
    );
    assert_eq!(
        snap.revision("t_ref"),
        Some(sha256_domain(b"verent:type:2\0", ref_bytes).as_str())
    );
    assert_eq!(
        snap.revision("f_ref"),
        Some(sha256_domain(b"verent:function:1\0", fn_bytes).as_str())
    );
    // Changing bounds updates type revision and snapshot hash while keeping caller revision stable (D015).
    let mut edited = snap.program().clone();
    edited.types[1].bounds = Some(Bounds {
        min: "1".into(),
        max: "20".into(),
    });
    let edited_snap = accept(edited);
    assert_ne!(edited_snap.hash(), snap.hash());
    assert_ne!(edited_snap.revision("t_ref"), snap.revision("t_ref"));
    assert_eq!(edited_snap.revision("f_ref"), snap.revision("f_ref"));
    assert_eq!(edited_snap.revision("t_plain"), snap.revision("t_plain"));

    // Case 2: each new expression kind independently upgrades only its owning function & root to schema 2.
    for (expr, label) in [
        (
            if_expr(
                Expr::Bool(true),
                int(Primitive::U8, "1"),
                int(Primitive::U8, "2"),
            ),
            "if",
        ),
        (widen_expr(Primitive::U16, int(Primitive::U8, "1")), "widen"),
        (
            convert_expr(Primitive::U16, int(Primitive::U8, "1")),
            "convert",
        ),
    ] {
        let result_ty = if label == "if" {
            Primitive::U8
        } else {
            Primitive::U16
        };
        let mut f_new = function(
            "f_new",
            "m",
            "with_new",
            vec![],
            primitive(result_ty),
            vec![Stmt::Return(expr)],
        );
        f_new.schema = 2;
        let f_plain = function(
            "f_plain",
            "m",
            "plain",
            vec![],
            primitive(Primitive::U8),
            vec![Stmt::Return(int(Primitive::U8, "0"))],
        );
        let prog_snap = accept(Program {
            schema: 2,
            modules: vec![module("m", "m", &[])],
            types: vec![],
            functions: vec![f_new, f_plain],
        });
        assert_eq!(prog_snap.program().schema, 2, "{label}");
        assert_eq!(prog_snap.program().modules[0].schema, 1, "{label}");
        let by_id = |fid: &str| {
            prog_snap
                .program()
                .functions
                .iter()
                .find(|f| f.id == fid)
                .unwrap()
        };
        assert_eq!(by_id("f_new").schema, 2, "{label}");
        assert_eq!(by_id("f_plain").schema, 1, "{label}");
        let expected_f_new = match label {
            "if" => {
                r#"{"schema":2,"id":"f_new","module":"m","name":"with_new","params":[],"result":{"primitive":"u8"},"body":[{"return":{"if":{"condition":{"bool":true},"then_branch":{"int":{"ty":"u8","value":"1"}},"else_branch":{"int":{"ty":"u8","value":"2"}}}}}]}"#
            }
            "widen" => {
                r#"{"schema":2,"id":"f_new","module":"m","name":"with_new","params":[],"result":{"primitive":"u16"},"body":[{"return":{"widen":{"ty":"u16","value":{"int":{"ty":"u8","value":"1"}}}}}]}"#
            }
            "convert" => {
                r#"{"schema":2,"id":"f_new","module":"m","name":"with_new","params":[],"result":{"primitive":"u16"},"body":[{"return":{"convert":{"ty":"u16","value":{"int":{"ty":"u8","value":"1"}}}}}]}"#
            }
            _ => unreachable!(),
        };
        assert_eq!(
            prog_snap.revision("f_new"),
            Some(sha256_domain(b"verent:function:2\0", expected_f_new.as_bytes()).as_str()),
            "{label} function:2 domain hash"
        );
    }

    // Inconsistent schema versions must be rejected via both accept() and from_json().
    let base_refined = Program {
        schema: 2,
        modules: vec![module("m", "m", &[])],
        types: vec![refined_type("t", "m", "T", Primitive::U8, "0", "10")],
        functions: vec![],
    };
    let mut bad_root_1_type_2 = base_refined.clone();
    bad_root_1_type_2.schema = 1;
    let mut bad_root_1_type_1 = base_refined.clone();
    bad_root_1_type_1.schema = 1;
    bad_root_1_type_1.types[0].schema = 1;
    let mut bad_type_1_with_bounds = base_refined.clone();
    bad_type_1_with_bounds.types[0].schema = 1;
    let mut bad_type_2_no_bounds = base_refined;
    bad_type_2_no_bounds.types[0].bounds = None;

    let mut bad_root_2_only_1 = add();
    bad_root_2_only_1.schema = 2;
    let mut bad_module_2 = add();
    bad_module_2.schema = 2;
    bad_module_2.modules[0].schema = 2;
    let mut bad_fn_2_plain = add();
    bad_fn_2_plain.schema = 2;
    bad_fn_2_plain.functions[0].schema = 2;

    let mut fn_with_if = one_function(
        primitive(Primitive::U8),
        if_expr(
            Expr::Bool(true),
            int(Primitive::U8, "1"),
            int(Primitive::U8, "2"),
        ),
    );
    fn_with_if.schema = 1; // schema 1 root and fn containing `if`
    let mut fn_with_if_root_1_fn_2 = fn_with_if.clone();
    fn_with_if_root_1_fn_2.functions[0].schema = 2;
    let mut fn_with_if_root_2_fn_1 = fn_with_if.clone();
    fn_with_if_root_2_fn_1.schema = 2;

    let mut fn_with_widen = one_function(
        primitive(Primitive::U16),
        widen_expr(Primitive::U16, int(Primitive::U8, "1")),
    );
    fn_with_widen.schema = 2; // fn still 1
    let mut fn_with_convert = one_function(
        primitive(Primitive::U8),
        convert_expr(Primitive::U8, int(Primitive::U16, "1")),
    );
    fn_with_convert.schema = 2; // fn still 1

    let mut unsupported_3 = add();
    unsupported_3.schema = 3;

    for (label, program) in [
        ("root 1 with type 2", bad_root_1_type_2),
        ("root 1 with type 1+bounds", bad_root_1_type_1),
        ("root 2 with type 1+bounds", bad_type_1_with_bounds),
        ("type 2 without bounds", bad_type_2_no_bounds),
        ("root 2 with only schema 1 records", bad_root_2_only_1),
        ("module schema 2", bad_module_2),
        ("fn 2 without new expr", bad_fn_2_plain),
        ("root 1 fn 1 with if", fn_with_if),
        ("root 1 fn 2 with if", fn_with_if_root_1_fn_2),
        ("root 2 fn 1 with if", fn_with_if_root_2_fn_1),
        ("root 2 fn 1 with widen", fn_with_widen),
        ("root 2 fn 1 with convert", fn_with_convert),
        ("root schema 3", unsupported_3),
    ] {
        let json = serde_json::to_vec(&program).unwrap();
        assert!(
            Snapshot::accept(program).is_err(),
            "accept() should reject {label}"
        );
        assert!(
            Snapshot::from_json(&json).is_err(),
            "from_json() should reject {label}"
        );
    }

    // Explicit `"bounds":null` must be rejected (field must be omitted when absent).
    let null_bounds = br#"{"schema":1,"modules":[{"schema":1,"id":"m","name":"m","imports":[]}],"types":[{"schema":1,"id":"t","module":"m","name":"T","repr":"u8","bounds":null}],"functions":[]}"#;
    assert!(Snapshot::from_json(null_bounds).is_err());
}

#[test]
fn new_keywords_require_backticks_and_value_remains_contextual() {
    let keywords = ["if", "else", "where", "widen", "convert"];
    for kw in keywords {
        for bad in [
            format!("module {kw};"),
            format!("module m; type {kw} = u8;"),
            format!("module m; fn {kw}() -> u8 {{ return 1u8; }}"),
            format!("module m; fn f({kw}: u8) -> u8 {{ return {kw}; }}"),
            format!("module m; fn f() -> u8 {{ let {kw}: u8 = 1u8; return {kw}; }}"),
        ] {
            assert!(
                import_source(&bad, None).is_err(),
                "unescaped keyword `{kw}` should fail: {bad}"
            );
        }
    }

    // Backtick-escaped use in all five namespaces + cross-module call.
    let escaped = "\
module `if`;

type `where` = u16 where 0 <= value <= 10;

fn `else`(`widen`: `where`) -> `where` {
    let `convert`: `where` = `widen`;
    return `convert`;
}

module `convert`;
import `if`;

fn call_it(x: `if`.`where`) -> `if`.`where` {
    return `if`.`else`(x);
}
";
    let (_, _, manifest) = round_trip_source(escaped, "escaped_new_keywords");
    let manifest_json: Json = serde_json::from_slice(&manifest).unwrap();
    let names: BTreeSet<&str> = manifest_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    for kw in keywords {
        assert!(
            names.contains(kw),
            "manifest should store unescaped `{kw}`: {names:?}"
        );
    }

    // Pre-M3 schema-1 records carrying names that became keywords remain schema 1
    // and re-export with backticks, round-tripping identically.
    let legacy = accept(Program {
        schema: 1,
        modules: vec![module("m_legacy", "if", &[])],
        types: vec![alias("t_legacy", "m_legacy", "where", Primitive::U8)],
        functions: vec![function(
            "f_legacy",
            "m_legacy",
            "else",
            vec![binding("p_legacy", "widen", named("t_legacy"))],
            named("t_legacy"),
            vec![
                Stmt::Let {
                    binding: binding("l_legacy", "convert", named("t_legacy")),
                    value: read("p_legacy"),
                },
                Stmt::Return(read("l_legacy")),
            ],
        )],
    });
    assert_eq!(legacy.program().schema, 1);
    let (legacy_src, _, _) = round_trip_snapshot(&legacy, "legacy_keyword_names");
    for escaped_kw in ["`if`", "`else`", "`where`", "`widen`", "`convert`"] {
        assert!(
            legacy_src.contains(escaped_kw),
            "legacy re-export must escape {escaped_kw}:\n{legacy_src}"
        );
    }

    // `value` remains contextual and usable unescaped in every namespace.
    let contextual = "\
module value;

type value = u16 where 0 <= value <= 10;

fn run(value: value) -> value {
    return value;
}

fn make() -> value {
    let value: value = 5u16;
    return value;
}
";
    round_trip_source(contextual, "contextual_value");
}

#[test]
fn depth_limits_apply_to_if_widen_and_convert() {
    // Chain of 31 nested `widen` / `convert` / `if` wrappers over leaf `1u8` = 32 nodes (accepted).
    let mut at_limit = int(Primitive::U8, "1");
    for i in 0..31 {
        at_limit = if i % 2 == 0 {
            widen_expr(Primitive::U8, at_limit)
        } else {
            convert_expr(Primitive::U8, at_limit)
        };
    }
    let mut ok_prog = one_function(primitive(Primitive::U8), at_limit.clone());
    ok_prog.schema = 2;
    ok_prog.functions[0].schema = 2;
    let ok_snap = accept(ok_prog);
    round_trip_snapshot(&ok_snap, "depth_32_conversions");

    let mut over_prog = one_function(
        primitive(Primitive::U8),
        widen_expr(Primitive::U8, at_limit),
    );
    over_prog.schema = 2;
    over_prog.functions[0].schema = 2;
    assert!(Snapshot::accept(over_prog).is_err(), "depth 33 must fail");

    let mut ok_if = int(Primitive::U8, "1");
    for _ in 0..31 {
        ok_if = if_expr(Expr::Bool(true), ok_if, int(Primitive::U8, "0"));
    }
    let mut ok_if_prog = one_function(primitive(Primitive::U8), ok_if.clone());
    ok_if_prog.schema = 2;
    ok_if_prog.functions[0].schema = 2;
    let ok_if_snap = accept(ok_if_prog);
    round_trip_snapshot(&ok_if_snap, "depth_32_if");

    let mut over_if_prog = one_function(
        primitive(Primitive::U8),
        if_expr(Expr::Bool(true), ok_if, int(Primitive::U8, "0")),
    );
    over_if_prog.schema = 2;
    over_if_prog.functions[0].schema = 2;
    assert!(
        Snapshot::accept(over_if_prog).is_err(),
        "if depth 33 must fail"
    );
}

#[test]
fn negative_bounds_if_widen_convert_and_ambiguous_literals_rejected() {
    // Source-level negative cases.
    for bad_source in [
        // min > max
        "module m; type T = u16 where 10 <= value <= 5;",
        "module m; type T = i16 where -2 <= value <= -5;",
        "module m; type T = i8 where 1 <= value <= 0;",
        // non-canonical or suffixed bounds
        "module m; type T = u16 where 00 <= value <= 10;",
        "module m; type T = u16 where 01 <= value <= 10;",
        "module m; type T = u16 where +0 <= value <= 10;",
        "module m; type T = i16 where -0 <= value <= 10;",
        "module m; type T = u16 where value <= 4095u16;",
        "module m; type T = u16 where 0u16 <= value <= 4095u16;",
        // out-of-repr bounds
        "module m; type T = u8 where 0 <= value <= 256;",
        "module m; type T = i8 where -129 <= value <= 0;",
        "module m; type T = i8 where 0 <= value <= 128;",
        "module m; type T = u16 where -1 <= value <= 10;",
        // bounds on non-integer repr
        "module m; type T = bool where 0 <= value <= 1;",
        "module m; type T = unit where 0 <= value <= 0;",
        // malformed where clauses
        "module m; type T = u16 where 0 <= x <= 10;",
        "module m; type T = u16 where value < 10;",
        "module m; type T = u16 where 10 <= value;",
        "module m; type T = u16 where 10 >= value >= 0;",
        // if condition / branches / syntax
        "module m; fn f() -> u8 { return if 1u8 { 1u8 } else { 2u8 }; }",
        "module m; fn f() -> u8 { return if () { 1u8 } else { 2u8 }; }",
        "module m; fn f() -> u8 { return if true { 1u8 } else { 2u16 }; }",
        "module m; fn f() -> bool { return if true { true } else { () }; }",
        "module m; fn f() -> u8 { return if true { 1u8 } else { true }; }",
        "module m; fn f() -> u16 { return if true { 1u8 } else { 2 }; }",
        "module m; fn f() -> u8 { return if true { 1u8 } else { absent }; }",
        "module m; fn f() -> u8 { return if true { 1u8 } else { true + 1u8 }; }",
        "module m; fn f() -> u8 { return if true { 1u8 }; }",
        // ambiguous unsuffixed literals in if / widen / convert
        "module m; fn f(c: bool) -> bool { return (if c { 1 } else { 2 }) == 3; }",
        "module m; fn f() -> u32 { return widen<u32>(1); }",
        "module m; fn f() -> u8 { return convert<u8>(1); }",
        // non-integer widen/convert, alias target, wrong arity
        "module m; fn f(x: bool) -> u32 { return widen<u32>(x); }",
        "module m; fn f(x: unit) -> u32 { return convert<u32>(x); }",
        "module m; fn f(x: u8) -> bool { return widen<bool>(x); }",
        "module m; fn f(x: u8) -> unit { return convert<unit>(x); }",
        "module m; type A = u16; fn f(x: u8) -> u16 { return widen<A>(x); }",
        "module m; type A = u8; fn f(x: u16) -> u8 { return convert<A>(x); }",
        "module m; fn f(x: u8) -> u16 { return widen<u16>(); }",
        "module m; fn f(x: u8) -> u16 { return widen<u16>(x, x); }",
        "module m; fn f(x: u16) -> u8 { return convert<u8>(); }",
        "module m; fn f(x: u16) -> u8 { return convert<u8>(x, x); }",
    ] {
        assert!(
            import_source(bad_source, None).is_err(),
            "source unexpectedly accepted: {bad_source}"
        );
    }

    // All 38 non-containing `widen` pairs (64 ordered pairs minus 26 inclusive-containing)
    // must be rejected via both source import and direct Snapshot::accept.
    let mut rejected_widens = 0usize;
    for (src_tag, src_ty, src_bits, src_signed) in INTEGER_TYPES {
        let (src_min, src_max) = limits(src_bits, src_signed);
        for (dst_tag, dst_ty, dst_bits, dst_signed) in INTEGER_TYPES {
            let (dst_min, dst_max) = limits(dst_bits, dst_signed);
            if src_min >= dst_min && src_max <= dst_max {
                continue;
            }
            rejected_widens += 1;
            let src =
                format!("module m; fn f(x:{src_tag})->{dst_tag} {{ return widen<{dst_tag}>(x); }}");
            assert!(
                import_source(&src, None).is_err(),
                "non-widening source accepted: {src_tag} -> {dst_tag}"
            );
            let mut direct = one_function(primitive(dst_ty), widen_expr(dst_ty, int(src_ty, "0")));
            direct.schema = 2;
            direct.functions[0].schema = 2;
            assert!(
                Snapshot::accept(direct).is_err(),
                "non-widening API program accepted: {src_tag} -> {dst_tag}"
            );
        }
    }
    assert_eq!(rejected_widens, 38);

    // Direct API / JSON bounds validation (non-canonical strings, min > max, non-integer repr, closed JSON).
    for (repr, min, max) in [
        (Primitive::U8, "10", "5"),
        (Primitive::U8, "01", "5"),
        (Primitive::U8, "+0", "5"),
        (Primitive::I8, "-0", "5"),
        (Primitive::U8, "00", "5"),
        (Primitive::U8, "0", "256"),
        (Primitive::U8, "-1", "5"),
        (Primitive::Bool, "0", "1"),
        (Primitive::Unit, "0", "0"),
    ] {
        let bad = Program {
            schema: 2,
            modules: vec![module("m", "m", &[])],
            types: vec![refined_type("t", "m", "T", repr, min, max)],
            functions: vec![],
        };
        assert!(
            Snapshot::accept(bad).is_err(),
            "accepted invalid bounds ({repr:?}, {min}, {max})"
        );
    }

    for bad_bounds_json in [
        json!({"min": "0"}),
        json!({"max": "10"}),
        json!({"min": "0", "max": "10", "extra": 1}),
    ] {
        let candidate = json!({
            "schema": 2,
            "modules": [{"schema": 1, "id": "m", "name": "m", "imports": []}],
            "types": [{"schema": 2, "id": "t", "module": "m", "name": "T", "repr": "u8", "bounds": bad_bounds_json}],
            "functions": []
        });
        assert!(
            Snapshot::from_json(&serde_json::to_vec(&candidate).unwrap()).is_err(),
            "accepted malformed bounds JSON: {bad_bounds_json}"
        );
    }
}
