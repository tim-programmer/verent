//! Independent M2 source and identity tests derived from specification §§2–4, 6, 10.
#[allow(dead_code)]
mod support;

use serde_json::{json, Value};
use std::collections::BTreeSet;
use support::*;
use verent::{
    export_source, import_source, Diagnostic, Expr, Op, Primitive, Program, Snapshot, Stmt,
};

fn accept(program: Program) -> Snapshot {
    Snapshot::accept(program).expect("valid independent fixture")
}

fn import(source: &str, manifest: Option<&[u8]>) -> Snapshot {
    import_source(source, manifest).unwrap_or_else(|err| {
        panic!("source rejected: {err}\nsource:\n{source}");
    })
}

fn rejects(source: &str, manifest: Option<&[u8]>) -> Diagnostic {
    let err = import_source(source, manifest).expect_err("invalid source or manifest accepted");
    assert!(!err.code.trim().is_empty());
    assert!(!err.path.trim().is_empty());
    assert!(!err.message.trim().is_empty());
    err
}

fn same_snapshot(actual: &Snapshot, expected: &Snapshot) {
    assert_eq!(actual.program(), expected.program());
    assert_eq!(actual.canonical_json(), expected.canonical_json());
    assert_eq!(actual.hash(), expected.hash());
    for (_, _, _, id) in expected_entries(expected.program()) {
        assert_eq!(actual.revision(&id), expected.revision(&id));
        assert_eq!(actual.dependencies(&id), expected.dependencies(&id));
        assert_eq!(actual.dependents(&id), expected.dependents(&id));
    }
}

type ManifestEntry = (String, String, String, String);

fn entry(kind: &str, owner: &str, name: &str, id: &str) -> ManifestEntry {
    (kind.into(), owner.into(), name.into(), id.into())
}

fn expected_entries(program: &Program) -> BTreeSet<ManifestEntry> {
    let mut entries = BTreeSet::new();
    for module in &program.modules {
        entries.insert(entry("module", "", &module.name, &module.id));
    }
    for ty in &program.types {
        entries.insert(entry("type", &ty.module, &ty.name, &ty.id));
    }
    for function in &program.functions {
        entries.insert(entry(
            "function",
            &function.module,
            &function.name,
            &function.id,
        ));
        for parameter in &function.params {
            entries.insert(entry("param", &function.id, &parameter.name, &parameter.id));
        }
        for stmt in &function.body {
            if let Stmt::Let { binding, .. } = stmt {
                entries.insert(entry("let", &function.id, &binding.name, &binding.id));
            }
        }
    }
    entries
}

fn check_manifest(bytes: &[u8], program: &Program) {
    let parsed: Value = serde_json::from_slice(bytes).expect("manifest JSON");
    let root = parsed.as_object().expect("closed manifest object");
    assert_eq!(root.len(), 2);
    assert_eq!(root["schema"], json!(1));
    let array = root["entries"].as_array().expect("entries array");
    let expected = expected_entries(program);
    assert_eq!(array.len(), expected.len());
    let actual: BTreeSet<_> = array
        .iter()
        .map(|value| {
            let record = value.as_object().expect("closed manifest entry");
            assert_eq!(record.len(), 4);
            let field = |key: &str| record[key].as_str().expect("entry string field");
            entry(field("kind"), field("owner"), field("name"), field("id"))
        })
        .collect();
    assert_eq!(actual, expected);
    // Independently derive exact canonical bytes in specified order. Each
    // permitted field value is ASCII and requires no JSON escape.
    let mut canonical_entries = Vec::new();
    let mut push = |kind: &str, owner: &str, name: &str, id: &str| {
        canonical_entries.push(format!(
            r#"{{"kind":"{kind}","owner":"{owner}","name":"{name}","id":"{id}"}}"#
        ));
    };
    for module in &program.modules {
        push("module", "", &module.name, &module.id);
    }
    for ty in &program.types {
        push("type", &ty.module, &ty.name, &ty.id);
    }
    for function in &program.functions {
        push("function", &function.module, &function.name, &function.id);
        for param in &function.params {
            push("param", &function.id, &param.name, &param.id);
        }
        for statement in &function.body {
            if let Stmt::Let { binding, .. } = statement {
                push("let", &function.id, &binding.name, &binding.id);
            }
        }
    }
    let canonical = format!(
        r#"{{"schema":1,"entries":[{}]}}"#,
        canonical_entries.join(",")
    );
    assert_eq!(
        bytes,
        canonical.as_bytes(),
        "canonical manifest field/entry order"
    );
}

fn roundtrip(snapshot: &Snapshot) -> (String, Vec<u8>) {
    let (source, manifest) = export_source(snapshot).expect("export valid snapshot");
    assert!(!source.contains('\r'));
    assert!(!source.contains('\t'));
    assert!(!source.contains("//"));
    if snapshot.program().modules.is_empty() {
        assert!(source.is_empty());
    } else {
        assert!(source.ends_with('\n'));
        assert!(!source.ends_with("\n\n"));
    }
    check_manifest(&manifest, snapshot.program());
    let restored = import(&source, Some(&manifest));
    same_snapshot(&restored, snapshot);
    assert_eq!(
        export_source(&restored).unwrap(),
        (source.clone(), manifest.clone())
    );
    (source, manifest)
}

macro_rules! roundtrip_fixture {
    ($name:ident) => {
        #[test]
        fn $name() {
            roundtrip(&accept(support::$name()));
        }
    };
}
roundtrip_fixture!(empty);
roundtrip_fixture!(add);
roundtrip_fixture!(scalar_aliases);
roundtrip_fixture!(locals);
roundtrip_fixture!(qualified_calls);
roundtrip_fixture!(distinct_module_names);

fn body(snapshot: &Snapshot, module: &str, name: &str) -> Expr {
    let id = snapshot.resolve(module, name).expect("function resolve");
    let f = snapshot
        .program()
        .functions
        .iter()
        .find(|f| f.id == id)
        .unwrap();
    match f.body.last().unwrap() {
        Stmt::Return(expr) => expr.clone(),
        _ => panic!("expected return"),
    }
}

#[test]
fn add_renderer_matches_canonical_example_and_explicit_manifest() {
    let snapshot = accept(support::add());
    let (source, manifest) = roundtrip(&snapshot);
    assert_eq!(source, include_str!("../examples/add.vrn"));
    let expected = json!({"schema":1,"entries":[
        {"kind":"param","owner":"f_add","name":"b","id":"b"},
        {"kind":"function","owner":"m","name":"add","id":"f_add"},
        {"kind":"module","owner":"","name":"arithmetic","id":"m"},
        {"kind":"param","owner":"f_add","name":"a","id":"a"}
    ]});
    same_snapshot(
        &import(&source, Some(&serde_json::to_vec(&expected).unwrap())),
        &snapshot,
    );
    check_manifest(&manifest, snapshot.program());
}

#[test]
fn formatting_comments_escapes_and_repeated_standalone_imports_are_stable() {
    let original = include_str!("../examples/add.vrn");
    let formatted = " //header\r\nmodule\t`arithmetic` ; // module\r\nfn `add`( a : u32, \r\nb:u32) ->u32 {\nreturn a /* invalid */+ b;\n}";
    let formatted = formatted.replace("/* invalid */", "// trivia\n");
    let standalone = import(original, None);
    same_snapshot(&import(original, None), &standalone);
    same_snapshot(&import(&formatted, None), &standalone);
    let exported = roundtrip(&standalone);
    assert_eq!(exported.0, original);
    same_snapshot(&import(&formatted, Some(&exported.1)), &standalone);
    let comment_only = import("// comment without terminal LF", None);
    assert!(comment_only.program().modules.is_empty());
    same_snapshot(&import("\t \r\n", None), &comment_only);
}

#[test]
fn renderer_orders_declarations_by_stable_ids_and_uses_qualifiers() {
    let program = Program {
        schema: 1,
        modules: vec![
            module("zz", "Alpha", &["yy", "xx"]),
            module("yy", "Zulu", &[]),
            module("xx", "Middle", &[]),
        ],
        types: vec![
            alias("type_z", "zz", "A", Primitive::U32),
            alias("type_a", "zz", "Z", Primitive::U32),
            alias("type_ext", "xx", "External", Primitive::U32),
        ],
        functions: vec![
            function(
                "fn_z",
                "zz",
                "a",
                vec![],
                named("type_z"),
                vec![Stmt::Return(call("fn_a", vec![]))],
            ),
            function(
                "fn_a",
                "zz",
                "z",
                vec![],
                named("type_ext"),
                vec![Stmt::Return(call("fn_ext", vec![]))],
            ),
            function(
                "fn_ext",
                "xx",
                "external",
                vec![],
                named("type_ext"),
                vec![Stmt::Return(int(Primitive::U32, "1"))],
            ),
        ],
    };
    let (source, _) = roundtrip(&accept(program));
    let before = |first: &str, second: &str| {
        assert!(
            source.find(first).unwrap() < source.find(second).unwrap(),
            "order of {first} and {second}: {source}"
        );
    };
    before("module Middle;", "module Zulu;");
    before("module Zulu;", "module Alpha;");
    before("import Middle;", "import Zulu;");
    before("type Z =", "type A =");
    before("type A =", "fn z(");
    before("fn z(", "fn a(");
    assert!(source.contains("-> Middle.External"));
    assert!(source.contains("return Middle.external();"));
    assert!(source.contains("return z();"));
    assert!(source.contains("return 1u32;"));
    assert!(source.contains("    return "));
}

#[test]
fn all_reserved_identifiers_roundtrip_in_every_namespace() {
    let reserved = [
        "module", "import", "type", "fn", "let", "return", "u8", "u16", "u32", "u64", "i8", "i16",
        "i32", "i64", "bool", "unit", "true", "false",
    ];
    let mut program = support::empty();
    for (i, name) in reserved.iter().enumerate() {
        let next = (i + 1) % reserved.len();
        let other = reserved[next];
        let module_id = format!("m_{i}");
        let imported_id = format!("m_{next}");
        let alias_id = format!("t_{i}");
        let imported_alias = format!("t_{next}");
        let param_id = format!("p_{i}");
        let let_id = format!("l_{i}");
        let function_id = format!("f_{i}");
        program
            .modules
            .push(module(&module_id, name, &[&imported_id]));
        program
            .types
            .push(alias(&alias_id, &module_id, other, Primitive::Bool));
        program.functions.push(function(
            &function_id,
            &module_id,
            name,
            vec![binding(&param_id, name, named(&alias_id))],
            named(&imported_alias),
            vec![
                Stmt::Let {
                    binding: binding(&let_id, other, primitive(Primitive::Bool)),
                    value: read(&param_id),
                },
                Stmt::Return(read(&let_id)),
            ],
        ));
    }
    // Cross-module function call where both qualifier and callee are reserved.
    program.modules.push(module("client_m", "client", &["m_0"]));
    program.functions.push(function(
        "client_f",
        "client_m",
        "run",
        vec![],
        primitive(Primitive::Bool),
        vec![Stmt::Return(call("f_0", vec![Expr::Bool(true)]))],
    ));
    let snapshot = accept(program);
    let (source, _) = roundtrip(&snapshot);
    for (i, name) in reserved.iter().enumerate() {
        let other = reserved[(i + 1) % reserved.len()];
        for spelling in [
            format!("module `{name}`;"),
            format!("import `{name}`;"),
            format!("fn `{name}`("),
            format!("type `{name}` ="),
            format!("`{name}`: `{other}`"),
            format!("let `{name}`:"),
            format!("return `{name}`;"),
        ] {
            assert!(
                source.contains(&spelling),
                "missing escaped spelling {spelling}"
            );
        }
    }
    assert!(source.contains("return `module`.`module`(true);"));
}

#[test]
fn intrinsic_and_same_spelling_named_types_remain_distinct() {
    let source = "module m; type `u32` = i32; fn f(x:u32, y:`u32`)->`u32` { return y + -1; }";
    let snapshot = import(source, None);
    let function = &snapshot.program().functions[0];
    let type_id = snapshot.resolve("m", "u32").unwrap();
    assert_eq!(function.params[0].ty, primitive(Primitive::U32));
    assert_eq!(function.params[1].ty, named(type_id));
    assert_eq!(function.result, named(type_id));
    assert_eq!(
        body(&snapshot, "m", "f"),
        binary(
            Op::Add,
            read(&function.params[1].id),
            int(Primitive::I32, "-1")
        )
    );
    let (rendered, _) = roundtrip(&snapshot);
    assert!(rendered.contains("x: u32, y: `u32`"));
    assert!(rendered.contains("-> `u32`"));
    assert!(rendered.contains("-1i32"));
}

#[test]
fn parser_precedence_and_associativity_match_independent_expression_trees() {
    let u = |value| int(Primitive::U32, value);
    let t = Expr::Bool(true);
    let f = Expr::Bool(false);
    let cases = [
        (
            "1 + 2 * 3 - 4 / 5",
            binary(
                Op::Sub,
                binary(Op::Add, u("1"), binary(Op::Mul, u("2"), u("3"))),
                binary(Op::Div, u("4"), u("5")),
            ),
            "u32",
        ),
        (
            "1 - 2 - 3",
            binary(Op::Sub, binary(Op::Sub, u("1"), u("2")), u("3")),
            "u32",
        ),
        (
            "1 / (2 / 3)",
            binary(Op::Div, u("1"), binary(Op::Div, u("2"), u("3"))),
            "u32",
        ),
        (
            "(1 + 2) * 3",
            binary(Op::Mul, binary(Op::Add, u("1"), u("2")), u("3")),
            "u32",
        ),
        (
            "1u32 < 2 == true || false && true",
            binary(
                Op::Or,
                binary(Op::Eq, binary(Op::Lt, u("1"), u("2")), t.clone()),
                binary(Op::And, f.clone(), t.clone()),
            ),
            "bool",
        ),
        (
            "true && false && true",
            binary(Op::And, binary(Op::And, t.clone(), f.clone()), t.clone()),
            "bool",
        ),
        (
            "(true == false) == true",
            binary(Op::Eq, binary(Op::Eq, t.clone(), f.clone()), t.clone()),
            "bool",
        ),
        (
            "true == (false == true)",
            binary(Op::Eq, t.clone(), binary(Op::Eq, f, t)),
            "bool",
        ),
    ];
    for (text, expected, ty) in cases {
        let source = format!("module m; fn f()->{ty} {{ return {text}; }}");
        let snapshot = import(&source, None);
        assert_eq!(body(&snapshot, "m", "f"), expected, "source {text}");
        roundtrip(&snapshot);
    }
}

#[test]
fn all_well_typed_parent_child_operator_pairs_preserve_exact_tree() {
    // Every ordered nesting of two operators in either operand with each
    // admissible scalar primitive; no random seed or evaluation involved.
    let types = [
        Primitive::U8,
        Primitive::U16,
        Primitive::U32,
        Primitive::U64,
        Primitive::I8,
        Primitive::I16,
        Primitive::I32,
        Primitive::I64,
        Primitive::Bool,
        Primitive::Unit,
    ];
    let operators = [
        Op::Add,
        Op::Sub,
        Op::Mul,
        Op::Div,
        Op::Lt,
        Op::Eq,
        Op::And,
        Op::Or,
    ];
    fn result(op: Op, operand: Primitive) -> Option<Primitive> {
        let integer = !matches!(operand, Primitive::Bool | Primitive::Unit);
        match op {
            Op::Add | Op::Sub | Op::Mul | Op::Div if integer => Some(operand),
            Op::Lt if integer => Some(Primitive::Bool),
            Op::Eq => Some(Primitive::Bool),
            Op::And | Op::Or if operand == Primitive::Bool => Some(Primitive::Bool),
            _ => None,
        }
    }
    fn literal(ty: Primitive, other: bool) -> Expr {
        match ty {
            Primitive::Bool => Expr::Bool(other),
            Primitive::Unit => Expr::Unit,
            _ => int(ty, if other { "2" } else { "1" }),
        }
    }
    let mut program = support::empty();
    program.modules.push(module("m", "math", &[]));
    for ty in types {
        for inner_op in operators {
            let Some(inner_ty) = result(inner_op, ty) else {
                continue;
            };
            let inner = binary(inner_op, literal(ty, false), literal(ty, true));
            for outer_op in operators {
                let Some(output_ty) = result(outer_op, inner_ty) else {
                    continue;
                };
                for on_left in [false, true] {
                    let sibling = literal(inner_ty, true);
                    let expr = if on_left {
                        binary(outer_op, inner.clone(), sibling)
                    } else {
                        binary(outer_op, sibling, inner.clone())
                    };
                    let id = format!("f_{}", program.functions.len());
                    program.functions.push(function(
                        &id,
                        "m",
                        &id,
                        vec![],
                        primitive(output_ty),
                        vec![Stmt::Return(expr)],
                    ));
                }
            }
        }
    }
    assert!(program.functions.len() > 200);
    roundtrip(&accept(program));
}

#[test]
fn integer_context_propagates_bidirectionally_and_through_calls() {
    // Each body is tested against independently constructed typed expressions.
    // Forward function/type declaration resolution matters for f's return and call args.
    let source = "
        module m;
        fn f()->Amount {
            let local:Amount = 1 + (2 * 3);
            return combine(1 + (2 * 3), 4 + local);
        }
        fn compare()->bool { return (1 + 2) < (3 + 4i16); }
        fn compare_left()->bool { return (1i16 + 2) == (3 + 4); }
        fn compare_call()->bool { return 1 == constant(); }
        fn constant()->i16 { return -2; }
        fn combine(a:Amount,b:Amount)->Amount { return a+b; }
        type Amount = i16;
    ";
    let snapshot = import(source, None);
    let n = |value| int(Primitive::I16, value);
    let f_id = snapshot.resolve("m", "f").unwrap();
    let f = snapshot
        .program()
        .functions
        .iter()
        .find(|f| f.id == f_id)
        .unwrap();
    let Stmt::Let { binding, value } = &f.body[0] else {
        panic!("let");
    };
    let inner = binary(Op::Add, n("1"), binary(Op::Mul, n("2"), n("3")));
    assert_eq!(*value, inner);
    assert_eq!(
        body(&snapshot, "m", "f"),
        call(
            snapshot.resolve("m", "combine").unwrap(),
            vec![inner, binary(Op::Add, n("4"), read(&binding.id))]
        )
    );
    let left = binary(Op::Add, n("1"), n("2"));
    let right = binary(Op::Add, n("3"), n("4"));
    assert_eq!(
        body(&snapshot, "m", "compare"),
        binary(Op::Lt, left.clone(), right.clone())
    );
    assert_eq!(
        body(&snapshot, "m", "compare_left"),
        binary(Op::Eq, left, right)
    );
    assert_eq!(
        body(&snapshot, "m", "compare_call"),
        binary(
            Op::Eq,
            n("1"),
            call(snapshot.resolve("m", "constant").unwrap(), vec![])
        )
    );
    let (rendered, _) = roundtrip(&snapshot);
    assert!(rendered.contains("-2i16"));
}

#[test]
fn literal_widths_and_extreme_values_roundtrip_in_source() {
    for (tag, ty, bits, signed) in [
        ("u8", Primitive::U8, 8, false),
        ("u16", Primitive::U16, 16, false),
        ("u32", Primitive::U32, 32, false),
        ("u64", Primitive::U64, 64, false),
        ("i8", Primitive::I8, 8, true),
        ("i16", Primitive::I16, 16, true),
        ("i32", Primitive::I32, 32, true),
        ("i64", Primitive::I64, 64, true),
    ] {
        let (min, max) = if signed {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        };
        for v in [min, max, 0] {
            for suffix in ["", tag] {
                let source = format!("module m; fn f()->{tag} {{ return {v}{suffix}; }}");
                let snapshot = import(&source, None);
                assert_eq!(body(&snapshot, "m", "f"), int(ty, &v.to_string()));
                assert!(roundtrip(&snapshot)
                    .0
                    .contains(&format!("return {v}{tag};")));
            }
        }
        for v in [min - 1, max + 1] {
            for suffix in ["", tag] {
                rejects(
                    &format!("module m; fn f()->{tag} {{ return {v}{suffix}; }}"),
                    None,
                );
            }
        }
    }
    let snapshot = import("module m; fn f()->i8 { return 1--2; }", None);
    assert_eq!(
        body(&snapshot, "m", "f"),
        binary(Op::Sub, int(Primitive::I8, "1"), int(Primitive::I8, "-2"))
    );
    roundtrip(&snapshot);
}

const ORIGINAL_QUALIFIED: &str = "
    module arithmetic;
    type Count=u32;
    type Other=u32;
    fn add(a:Count,b:u32)->Other {
        let first:Count=a;
        let second:u32=first;
        return second+second;
    }
    module auxiliary;
    type Count=bool;
    module client;
    import arithmetic;
    import auxiliary;
    fn add()->arithmetic.Other { return arithmetic.add(1u32,2u32); }
";

#[test]
fn standalone_identity_is_deterministic_for_set_reordering() {
    let reordered = "
        module client;
        import auxiliary;
        import arithmetic;
        fn add()->arithmetic.Other { return arithmetic.add(1,2); }
        module arithmetic;
        fn add(a:Count,b:u32)->Other {
            let first:Count=a;
            let second:u32=first;
            return second+second;
        }
        type Other=u32;
        type Count=u32;
        module auxiliary;
        type Count=bool;
    ";
    let standalone = import(ORIGINAL_QUALIFIED, None);
    same_snapshot(&import(reordered, None), &standalone);
    let expected = [
        entry("module", "", "arithmetic", "id_1"),
        entry("module", "", "auxiliary", "id_2"),
        entry("module", "", "client", "id_3"),
        entry("type", "id_1", "Count", "id_4"),
        entry("type", "id_1", "Other", "id_5"),
        entry("function", "id_1", "add", "id_6"),
        entry("param", "id_6", "a", "id_7"),
        entry("param", "id_6", "b", "id_8"),
        entry("let", "id_6", "first", "id_9"),
        entry("let", "id_6", "second", "id_10"),
        entry("type", "id_2", "Count", "id_11"),
        entry("function", "id_3", "add", "id_12"),
    ];
    assert_eq!(
        expected_entries(standalone.program()),
        expected.into_iter().collect()
    );
    roundtrip(&standalone);
}

#[test]
fn manifest_matches_exact_names_then_owner_local_renames_across_all_kinds() {
    let original = accept(support::distinct_module_names());
    let (_, manifest) = roundtrip(&original);
    same_snapshot(&import(ORIGINAL_QUALIFIED, Some(&manifest)), &original);
    let changed_source = "
        module client;
        import math;
        import auxiliary;
        fn execute()->math.Other { return math.sum(1,2); }
        module auxiliary;
        type Flag=bool;
        module math;
        fn sum(b:u32, sample:Amount)->Other {
            let earlier:Amount=sample;
            let second:u32=earlier;
            return second+second;
        }
        type Other=u32;
        type Amount=u32;
    ";
    let mut changed_program = original.program().clone();
    changed_program
        .modules
        .iter_mut()
        .find(|m| m.id == "m")
        .unwrap()
        .name = "math".into();
    changed_program
        .types
        .iter_mut()
        .find(|t| t.id == "t")
        .unwrap()
        .name = "Amount".into();
    changed_program
        .types
        .iter_mut()
        .find(|t| t.id == "t_aux")
        .unwrap()
        .name = "Flag".into();
    let f = changed_program
        .functions
        .iter_mut()
        .find(|f| f.id == "f_add")
        .unwrap();
    f.name = "sum".into();
    f.params[0].name = "sample".into();
    f.params.swap(0, 1);
    if let Stmt::Let { binding, .. } = &mut f.body[0] {
        binding.name = "earlier".into();
    }
    changed_program
        .functions
        .iter_mut()
        .find(|f| f.id == "f_call")
        .unwrap()
        .name = "execute".into();
    let expected = accept(changed_program);
    let changed = import(changed_source, Some(&manifest));
    same_snapshot(&changed, &expected);
    assert_ne!(changed.hash(), original.hash());
    assert_eq!(changed.resolve("client", "execute"), Some("f_call"));
    assert_eq!(changed.resolve("math", "sum"), Some("f_add"));
    assert_eq!(changed.resolve("auxiliary", "Flag"), Some("t_aux"));
    assert_eq!(original.resolve("arithmetic", "add"), Some("f_add"));
    assert_eq!(original.resolve("client", "add"), Some("f_call"));
    assert_eq!(original.resolve("math", "sum"), None);
    let (source, updated_manifest) = roundtrip(&changed);
    assert!(source.contains("fn sum(b: u32, sample: Amount)"));
    assert_ne!(updated_manifest, manifest);
    same_snapshot(&import(ORIGINAL_QUALIFIED, Some(&manifest)), &original);
}

#[test]
fn manifest_parameter_and_let_reordering_tracks_names_not_positions() {
    let source = "
        module m;
        fn f(a:u32,b:u32)->u32 {
            let x:u32=a;
            let y:u32=b;
            return x-y;
        }
    ";
    let original = import(source, None);
    let (_, manifest) = roundtrip(&original);
    let reordered = "
        module m;
        fn f(b:u32,a:u32)->u32 {
            let y:u32=b;
            let x:u32=a;
            return x-y;
        }
    ";
    let mut expected = original.program().clone();
    expected.functions[0].params.swap(0, 1);
    expected.functions[0].body.swap(0, 1);
    let expected = accept(expected);
    let changed = import(reordered, Some(&manifest));
    same_snapshot(&changed, &expected);
    assert_ne!(changed.hash(), original.hash());
    assert_eq!(
        changed.dependencies(&expected.program().functions[0].id),
        original.dependencies(&expected.program().functions[0].id)
    );
    roundtrip(&changed);
}

#[test]
fn exact_manifest_matches_have_priority_over_single_rename() {
    let original = accept(support::add());
    let (_, manifest) = roundtrip(&original);
    // Exact b keeps b's ID at the first position. New c gets the remaining
    // entry a. It cannot capture b based on parameter order.
    let changed = import(
        "module arithmetic; fn add(b:u32,c:u32)->u32 { return c+b; }",
        Some(&manifest),
    );
    let params = &changed.program().functions[0].params;
    assert_eq!((&params[0].name[..], &params[0].id[..]), ("b", "b"));
    assert_eq!((&params[1].name[..], &params[1].id[..]), ("c", "a"));
    assert_eq!(
        body(&changed, "arithmetic", "add"),
        binary(Op::Add, read("a"), read("b"))
    );
}

#[test]
fn exact_name_swaps_change_content_under_existing_ids() {
    let original = import(
        "module m; fn x()->u8 { return 1; } fn y()->u8 { return 2; }",
        None,
    );
    let (_, manifest) = roundtrip(&original);
    let changed = import(
        "module m; fn y()->u8 { return 1; } fn x()->u8 { return 2; }",
        Some(&manifest),
    );
    assert_eq!(changed.resolve("m", "x"), original.resolve("m", "x"));
    assert_eq!(changed.resolve("m", "y"), original.resolve("m", "y"));
    assert_eq!(body(&changed, "m", "x"), int(Primitive::U8, "2"));
    assert_eq!(body(&changed, "m", "y"), int(Primitive::U8, "1"));
    assert_ne!(changed.hash(), original.hash());
    roundtrip(&changed);
}

#[test]
fn ambiguous_renames_require_explicit_manifest_names() {
    let original = accept(support::add());
    let (_, manifest) = roundtrip(&original);
    let source = "module arithmetic; fn add(x:u32,y:u32)->u32 { return x+y; }";
    rejects(source, Some(&manifest));
    let mut modified: Value = serde_json::from_slice(&manifest).unwrap();
    for entry in modified["entries"].as_array_mut().unwrap() {
        match entry["id"].as_str().unwrap() {
            "a" => entry["name"] = json!("x"),
            "b" => entry["name"] = json!("y"),
            _ => {}
        }
    }
    modified["entries"].as_array_mut().unwrap().reverse();
    let changed = import(source, Some(&serde_json::to_vec_pretty(&modified).unwrap()));
    assert_eq!(changed.program().functions[0].params[0].id, "a");
    assert_eq!(changed.program().functions[0].params[1].id, "b");
    assert_eq!(changed.program().functions[0].params[0].name, "x");
    assert_eq!(changed.program().functions[0].params[1].name, "y");
    assert_ne!(changed.hash(), original.hash());
    roundtrip(&changed);
}

#[test]
fn manifest_closed_set_rejects_add_remove_move_and_kind_changes() {
    let original_source =
        "module m; type T=u32; fn a(x:u32)->u32 { return x; } fn b()->u32 { return 0; } module n;";
    let original = import(original_source, None);
    let (_, manifest) = roundtrip(&original);
    for source in [
        // Added function; missing function; moved function to another owner.
        "module m; type T=u32; fn a(x:u32)->u32 { return x; } fn b()->u32 { return 0; } fn c()->u32 { return 0; } module n;",
        "module m; type T=u32; fn a(x:u32)->u32 { return x; } module n;",
        "module m; type T=u32; fn a(x:u32)->u32 { return x; } module n; fn b()->u32 { return 0; }",
        // Two renamed modules or functions within the same group.
        "module x; type T=u32; fn a(x:u32)->u32 { return x; } fn b()->u32 { return 0; } module y;",
        "module m; type T=u32; fn c(x:u32)->u32 { return x; } fn d()->u32 { return 0; } module n;",
        // Turn a parameter into a local or a type into a function.
        "module m; type T=u32; fn a()->u32 { let x:u32=0; return x; } fn b()->u32 { return 0; } module n;",
        "module m; fn T()->u32 { return 1; } fn a(x:u32)->u32 { return x; } fn b()->u32 { return 0; } module n;",
        // Duplicate exact names cannot match one manifest identity twice.
        "module m; type T=u32; fn a(x:u32)->u32 { return x; } fn a()->u32 { return 0; } module n;",
    ] {
        // The first six cases are valid standalone; ensure rejection comes
        // from identity matching rather than unrelated syntax/type errors.
        if !source.contains("fn a()->u32 { return 0; }") {
            import(source, None);
        }
        rejects(source, Some(&manifest));
    }
}

#[test]
fn manifest_duplicate_or_malformed_entries_never_fall_back_to_standalone() {
    let original = accept(support::locals());
    let (source, manifest) = roundtrip(&original);
    let base: Value = serde_json::from_slice(&manifest).unwrap();
    let index = |id: &str| {
        base["entries"]
            .as_array()
            .unwrap()
            .iter()
            .position(|e| e["id"] == id)
            .unwrap()
    };
    let mut cases = Vec::new();
    for (field, value) in [
        ("schema", json!(2)),
        ("schema", json!("1")),
        ("schema", json!(1.0)),
        ("entries", json!(null)),
        ("hash", json!("untrusted")),
        ("verified", json!(true)),
    ] {
        let mut candidate = base.clone();
        candidate[field] = value;
        cases.push(candidate);
    }
    for (id, field, value) in [
        ("a", "id", json!("m")), // cross-kind duplicate
        ("a", "id", json!("invalid-id")),
        ("a", "id", json!(7)),
        ("a", "name", json!("é")),
        ("a", "name", json!("b")),  // duplicate param name
        ("a", "owner", json!("m")), // module is not a function
        ("a", "owner", json!("absent")),
        ("a", "kind", json!("binding")),
        ("a", "kind", json!("let")),    // cannot silently convert kind
        ("m", "owner", json!("m")),     // nonempty module owner
        ("t", "owner", json!("f_add")), // function is not a module
        ("t", "name", json!("add")),    // cross-kind duplicate member name
        ("first", "name", json!("a")),  // cross-kind duplicate local name
        ("a", "extra", json!(true)),
    ] {
        let mut candidate = base.clone();
        candidate["entries"][index(id)][field] = value;
        cases.push(candidate);
    }
    let mut missing_entry = base.clone();
    missing_entry["entries"]
        .as_array_mut()
        .unwrap()
        .remove(index("a"));
    cases.push(missing_entry);
    let mut duplicate_entry = base.clone();
    duplicate_entry["entries"]
        .as_array_mut()
        .unwrap()
        .push(base["entries"][index("a")].clone());
    cases.push(duplicate_entry);
    let mut unused = base.clone();
    unused["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"module","owner":"","name":"unused","id":"unused"}));
    cases.push(unused);
    let mut missing_root = base.clone();
    missing_root.as_object_mut().unwrap().remove("schema");
    cases.push(missing_root);
    let mut missing_field = base.clone();
    missing_field["entries"][index("a")]
        .as_object_mut()
        .unwrap()
        .remove("id");
    cases.push(missing_field);
    let mut tuple_record = base.clone();
    tuple_record["entries"][index("a")] = json!(["param", "f_add", "a", "a"]);
    cases.push(tuple_record);
    cases.push(json!([1, base["entries"]]));
    for invalid in cases {
        rejects(&source, Some(&serde_json::to_vec(&invalid).unwrap()));
    }
    for bytes in [
        b"".as_slice(),
        b"{",
        b"\xff",
        b"null",
        br#"{"schema":1,"entries":[],"entries":[]}"#,
        br#"{"schema":1,"schema":1,"entries":[]}"#,
    ] {
        rejects(&source, Some(bytes));
    }
    // Duplicate keys with otherwise exactly matching entries must also fail,
    // including duplicate keys spelled with equivalent JSON escapes.
    let original_manifest = String::from_utf8(serde_json::to_vec(&base).unwrap()).unwrap();
    let duplicate = original_manifest.replacen(r#""id":"a""#, r#""id":"a","\u0069d":"a""#, 1);
    assert_ne!(duplicate, original_manifest);
    rejects(&source, Some(duplicate.as_bytes()));
    let mut trailing = manifest.clone();
    trailing.extend_from_slice(b"{}");
    rejects(&source, Some(&trailing));

    let mut permuted = base;
    permuted["entries"].as_array_mut().unwrap().reverse();
    same_snapshot(
        &import(
            &source,
            Some(&serde_json::to_vec_pretty(&permuted).unwrap()),
        ),
        &original,
    );
}

#[test]
fn malformed_source_and_non_associative_operators_are_rejected() {
    // All complete expressions in the first group would otherwise have the
    // same result type; lexical/grammar errors must be detected independently.
    for (ty, expr) in [
        ("u8", "01"),
        ("i8", "-0"),
        ("u8", "+1"),
        ("i8", "-01"),
        ("u8", "1 u8"),
        ("u8", "1u16"),
        ("u8", "1u8foo"),
        ("u8", "1.0"),
        ("u8", "1e0"),
        ("u8", "0x1"),
        ("u8", "1_0"),
        ("u8", "1bool"),
        ("i8", "-(1)"),
        ("i8", "--1"),
        ("bool", "!true"),
        ("bool", "true == true == true"),
        ("bool", "1u32 < 2u32 < 3u32"),
        ("u32", "1+"),
        ("u32", "*1"),
        ("u32", "1 2"),
        ("u32", "(1"),
        ("u32", "1)"),
        ("u32", "1 /* comment */"),
        ("u32", "١"),
        ("u32", "−1"),
        ("u32", "1\u{00a0}"),
    ] {
        let source = format!("module m; fn f()->{ty} {{ return {expr}; }}");
        rejects(&source, None);
    }
    for source in [
        "fn f()->u32 { return 1; }",
        "module m",
        "module m; import ;",
        "module m; type T = u32",
        "module m; type T = i128;",
        "module m; fn f(a:u32,)->u32 { return 1; }",
        "module m; fn f()->u32 { return 1 }",
        "module m; fn f()->u32 { return 1; ",
        "module m; fn f()->u32 { return 1; } trailing",
        "module m; fn f()->u32 { }",
        "module m; fn f()->u32 { return 1; let x:u32=2; }",
        "module m; fn f()->u32 { return 1; return 2; }",
        "module m; fn f()->u32 { let x:u32=1; }",
        "module 9name;",
        "module naïve;",
        "module `bad-name`;",
        "module ``;",
        "module `m;",
        "module `two words`;",
        "module true;",
        "module fn;",
        "module u32;",
        "module m; type bool=u32;",
        "module m; fn return()->u32 { return 1; }",
        "module m; fn f(let:u32)->u32 { return let; }",
        "module m; fn f()->u32 { let type:u32=1; return type; }",
        "module m; fn f()->u32 { return g(1,); } fn g(x:u32)->u32 { return x; }",
    ] {
        rejects(source, None);
    }
}

#[test]
fn syntax_diagnostics_locate_submitted_line_and_column() {
    let source = "// π comment\r\nmodule m;\nfn f()->u32 {\n    return @;\n}\n";
    let diagnostic = rejects(source, None);
    assert_eq!(diagnostic.code, "syntax");
    assert_eq!(diagnostic.path, "/source/4/12");
    let other = rejects("module m;\nfn f()->u32 { return 1 }\n", None);
    assert_eq!(other.code, "syntax");
    assert!(
        other.path.starts_with("/source/2/"),
        "missing source location: {other:?}"
    );
}

#[test]
fn unsuffixed_integer_ambiguity_and_conflicting_widths_are_rejected() {
    for expr in [
        "1 < 2",
        "1 == 2",
        "(1 + 2) < (3 + 4)",
        "true && (1 == 2)",
        "1u8 + 2u16 == 3",
        "1u8 < 2u16",
        "(1u16+2) == (3+4u32)",
        "1 == true",
        "() == 1",
    ] {
        rejects(
            &format!("module m; fn f()->bool {{ return {expr}; }}"),
            None,
        );
    }
    rejects("module m; type T=u8; fn f()->T { return 2u16; }", None);
    rejects("module m; fn f()->u16 { return 1u8 + 2; }", None);
    rejects("module m; fn f(x:u8)->u32 { return x + 1; }", None);
    rejects("module m; fn f()->bool { return 1; }", None);
    // Distinct integer subtrees in a boolean expression need not share widths.
    let snapshot = import(
        "module m; fn f()->bool { return 1 < 2u8 && 3u16 < 4; }",
        None,
    );
    assert_eq!(
        body(&snapshot, "m", "f"),
        binary(
            Op::And,
            binary(Op::Lt, int(Primitive::U8, "1"), int(Primitive::U8, "2")),
            binary(Op::Lt, int(Primitive::U16, "3"), int(Primitive::U16, "4"))
        )
    );
    roundtrip(&snapshot);
}

#[test]
fn source_import_enforces_m1_scope_type_and_graph_rules() {
    for source in [
        "module m; module m;",
        "module m; type T=u32; fn T()->T { return 1; }",
        "module m; fn f(a:u32,a:u32)->u32 { return a; }",
        "module m; fn f(a:u32)->u32 { let a:u32=a; return a; }",
        "module m; fn f()->u32 { let x:u32=x; return x; }",
        "module m; fn f()->u32 { let x:u32=y; let y:u32=1; return x; }",
        "module m; fn f()->u32 { return unknown; }",
        "module m; fn f(x:u32)->u32 { return x; } fn g()->u32 { return x; }",
        "module m; fn f()->Missing { return 1; }",
        "module m; fn f()->g { return 1; } fn g()->u32 { return 0; }",
        "module m; type T=u32; fn f()->u32 { return T(); }",
        "module m; fn f()->u32 { return g(); }",
        "module m; fn f()->u32 { return f(); }",
        "module m; fn f()->u32 { return g(); } fn g()->u32 { return f(); }",
        "module m; fn f()->u32 { return g(); } fn g(x:u32)->u32 { return x; }",
        "module m; fn f()->u32 { return g(true,1); } fn g(x:u32,y:bool)->u32 { return x; }",
        "module m; fn f()->u32 { let n:u32=true; return n; }",
        "module m; fn f()->u32 { return true; }",
        "module m; fn f()->bool { return true + false; }",
        "module m; import m;",
        "module m; import absent;",
        "module m; import n; import n; module n;",
        "module m; fn f()->u32 { return n.g(); } module n; fn g()->u32 { return 0; }",
        "module m; fn f()->n.T { return 0; } module n; type T=u32;",
        "module m; import n; fn f()->u32 { return g(); } module n; fn g()->u32 { return 0; }",
        "module m; import n; fn f()->u32 { return o.g(); } module n; import o; module o; fn g()->u32 { return 0; }",
    ] {
        rejects(source, None);
    }
    let legal = "
        module m; import n;
        fn f()->n.T { return n.g(1); }
        module n; import m;
        fn g(x:T)->T { return x; }
        type T=u32;
    ";
    let snapshot = import(legal, None);
    roundtrip(&snapshot);
    // These potential runtime faults are still accepted as typed candidates.
    roundtrip(&import("module m; fn f()->u8 { return 255u8+1; } fn g()->i8 { return -128 / -1; } fn h()->u8 { return 1/0; }",None));
}

#[test]
fn grouping_and_expression_depth_limits_are_independent() {
    // Exactly 64 explicit grouping parentheses are permitted around a
    // depth-1 leaf or depth-2 binary expression. Pratt-parser RHS recursion
    // is an implementation detail and cannot consume the grouping budget.
    for expr in ["1", "1+2"] {
        let grouped = format!(
            "module m; fn f()->u32 {{ return {}{expr}{}; }}",
            "(".repeat(64),
            ")".repeat(64)
        );
        roundtrip(&import(&grouped, None));
        let excess = format!(
            "module m; fn f()->u32 {{ return {}{expr}{}; }}",
            "(".repeat(65),
            ")".repeat(65)
        );
        rejects(&excess, None);
    }
    for count in [32usize, 33] {
        let expr = vec!["1"; count].join("+");
        let source = format!("module m; fn f()->u32 {{ return {expr}; }}");
        if count == 32 {
            roundtrip(&import(&source, None));
        } else {
            rejects(&source, None);
        }

        let expr = format!("{}1{}", "1+(".repeat(count - 1), ")".repeat(count - 1));
        let source = format!("module m; fn f()->u32 {{ return {expr}; }}");
        if count == 32 {
            roundtrip(&import(&source, None));
        } else {
            rejects(&source, None);
        }

        let expr = format!("{}1{}", "id(".repeat(count - 1), ")".repeat(count - 1));
        let source =
            format!("module m; fn f()->u32 {{ return {expr}; }} fn id(x:u32)->u32 {{ return x; }}");
        if count == 32 {
            roundtrip(&import(&source, None));
        } else {
            rejects(&source, None);
        }
    }
}

#[test]
fn long_malformed_source_chains_fail_without_panicking() {
    for expr in [
        format!("{}1{}", "(".repeat(20_000), ")".repeat(20_000)),
        vec!["1"; 20_000].join("+"),
        format!("{}1", "id(".repeat(20_000)),
        "1+".repeat(20_000),
    ] {
        rejects(&format!("module m; fn f()->u32 {{ return {expr}; }}"), None);
    }
}
